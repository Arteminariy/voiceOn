//! Offer (показ или предзагрузка) → запрос недостающих блоков → данные.
//! Повторы команд идемпотентны. Кэш ограничен, хранится только до выхода из звонка.
use super::{media, overlay, sound};
use crate::{
    config::MemeStyle,
    net::{self, Link, Shared},
};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use voiceon_proto::Kind;

const BLOCK: usize = 1024;
// Старый WANT содержит ровно 256 байт (2 МиБ). Большие файлы
// запрашиваем страницами с однобайтным номером перед битовой картой.
const PAGE: usize = 256;
const PAGE_BYTES: usize = PAGE * 8 * BLOCK;
const MASK: usize = sound::MAX_PACKET_BYTES.div_ceil(PAGE_BYTES) * PAGE;
// Пять полных слотов с запасом на повторные запросы и потери.
const LIFETIME: Duration = Duration::from_secs(180);
const MEMORY_BUDGET: usize = 5 * sound::MAX_PACKET_BYTES;
const OFFER: u8 = 1;
const WANT: u8 = 2;
const DATA: u8 = 3;
type Id = [u8; 16];

fn digest(bytes: &[u8]) -> Id {
    Sha256::digest(bytes)[..16].try_into().unwrap()
}

fn packet(target: u32, kind: u8, id: Id) -> Vec<u8> {
    let mut p = target.to_be_bytes().to_vec();
    p.push(kind);
    p.extend(id);
    p
}

pub struct SendImage {
    pub target: u32,
    pub data: Arc<Vec<u8>>,
    pub style: Option<MemeStyle>,
}

#[derive(Default)]
pub struct Settings {
    pub enabled: AtomicBool,
    pub cooldown: AtomicU8,
    output: Option<(Arc<Shared>, Arc<voiceon_core::pad::Pad>)>,
}

pub struct Transfer {
    pub tx: mpsc::SyncSender<SendImage>,
    pub settings: Arc<Settings>,
    thread: Option<std::thread::JoinHandle<()>>,
    done: Arc<AtomicBool>,
}

impl Transfer {
    pub fn spawn(link: Arc<Link>, shared: Arc<Shared>, output: Arc<voiceon_core::pad::Pad>) -> Self {
        let (sink, rx) = mpsc::sync_channel(256);
        *shared.memes.lock().unwrap() = Some(sink);
        let (tx, commands) = mpsc::sync_channel(10);
        let settings = Arc::new(Settings { output: Some((shared.clone(), output)), ..Default::default() });
        let done = Arc::new(AtomicBool::new(false));
        let (cfg, quit) = (settings.clone(), done.clone());
        let thread = std::thread::spawn(move || {
            let mut state = Room::default();
            let mut session = link.session_id();
            while !quit.load(Ordering::Relaxed) && !shared.stop.load(Ordering::Relaxed) {
                let active =
                    cfg.enabled.load(Ordering::Relaxed) && shared.controls.connected.load(Ordering::Relaxed);
                if session != link.session_id() || !active {
                    state = Room::default();
                    session = link.session_id();
                    while commands.try_recv().is_ok() {}
                    for _ in rx.try_iter().take(256) {}
                    std::thread::sleep(Duration::from_millis(40));
                    continue;
                }
                if let Ok(cmd) = commands.try_recv() {
                    state.offer(cmd, &link);
                }
                let timeout = if state.uploads.iter().any(|u| u.pending != [0; MASK]) { 3 } else { 25 };
                if let Ok((from, p)) = rx.recv_timeout(Duration::from_millis(timeout))
                    && shared.state.lock().unwrap().nick_of(from).is_some()
                {
                    state.receive(from, &p, &link, &cfg);
                }
                state.tick(&link);
            }
        });
        Self { tx, settings, thread: Some(thread), done }
    }
}
impl Drop for Transfer {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Upload {
    target: u32,
    id: Id,
    bytes: Arc<Vec<u8>>,
    pending: [u8; MASK],
    created: Instant,
}

struct Download {
    from: u32,
    id: Id,
    bytes: Vec<u8>,
    missing: [u8; MASK],
    show: Option<MemeStyle>,
    created: Instant,
    requested: Option<Instant>,
}

impl Download {
    fn new(from: u32, id: Id, len: usize) -> Self {
        let mut missing = [0; MASK];
        for i in 0..len.div_ceil(BLOCK) {
            missing[i / 8] |= 1 << (i % 8);
        }
        Self { from, id, bytes: vec![0; len], missing, show: None, created: Instant::now(), requested: None }
    }

    fn put(&mut self, i: usize, data: &[u8]) -> bool {
        let start = i * BLOCK;
        if start >= self.bytes.len() || data.len() != (self.bytes.len() - start).min(BLOCK) {
            return false;
        }
        self.bytes[start..start + data.len()].copy_from_slice(data);
        self.missing[i / 8] &= !(1 << (i % 8));
        self.missing == [0; MASK]
    }
}

#[derive(Default)]
struct Room {
    uploads: VecDeque<Upload>,
    downloads: VecDeque<Download>,
    cache: VecDeque<(Id, Arc<Vec<u8>>)>,
    seen: VecDeque<(u32, u32)>,
    next_show: Option<Instant>,
    next_send: Option<Instant>,
    overlay: Option<overlay::Handle>,
}

impl Room {
    fn offer(&mut self, cmd: SendImage, link: &Link) {
        let SendImage { target, data, style } = cmd;
        let id = digest(&data);
        self.uploads.retain(|u| u.id != id || u.target != target);
        if self.uploads.len() >= 10 {
            self.uploads.pop_front();
        }
        let mut p = packet(target, OFFER, id);
        p.extend((data.len() as u32).to_be_bytes());
        p.extend(net::random_u32().to_be_bytes());
        if let Some(s) = style {
            p.extend([s.tenths, s.size, s.opacity, s.position, s.effect]);
        }
        self.uploads.push_back(Upload { target, id, bytes: data, pending: [0; MASK], created: Instant::now() });
        for _ in 0..3 {
            link.send(Kind::Meme, &p);
        }
    }

    fn show(&mut self, from: u32, bytes: Arc<Vec<u8>>, style: MemeStyle, cfg: &Settings) {
        let now = Instant::now();
        if self.next_show.is_some_and(|t| t > now) {
            return;
        }
        self.next_show = Some(
            now + Duration::from_millis(style.tenths as u64 * 100)
                + Duration::from_secs(cfg.cooldown.load(Ordering::Relaxed).clamp(1, 60) as u64),
        );
        let Some((shared, pad)) = &cfg.output else { return };
        let output = if shared.controls.deafened.load(Ordering::Relaxed) {
            None
        } else {
            let state = shared.state.lock().unwrap();
            let gain = state.nick_of(from).and_then(|n| state.volumes.get(n)).copied().unwrap_or(1.0);
            Some(sound::Output { pad: pad.clone(), channel: sound::INCOMING, gain })
        };
        self.overlay = None;
        self.overlay = Some(overlay::show(bytes, style, output));
    }

    fn receive(&mut self, from: u32, p: &[u8], link: &Link, cfg: &Settings) {
        if p.len() < 21 {
            return;
        }
        let target = u32::from_be_bytes(p[..4].try_into().unwrap());
        if target != 0 && target != link.session_id() {
            return;
        }
        let id: Id = p[5..21].try_into().unwrap();
        let body = &p[21..];
        match p[4] {
            OFFER if matches!(body.len(), 8 | 13) => {
                let len = u32::from_be_bytes(body[..4].try_into().unwrap()) as usize;
                if !(1..=sound::MAX_PACKET_BYTES).contains(&len) {
                    return;
                }
                let event = (from, u32::from_be_bytes(body[4..8].try_into().unwrap()));
                if self.seen.contains(&event) {
                    return;
                }
                if self.seen.len() >= 128 {
                    self.seen.pop_front();
                }
                self.seen.push_back(event);
                let style = (body.len() == 13).then(|| MemeStyle {
                    tenths: body[8].clamp(1, media::MAX_TENTHS),
                    size: body[9].clamp(10, 100),
                    opacity: body[10].clamp(10, 100),
                    position: body[11].min(5),
                    effect: body[12].min(3),
                });
                if let Some((_, bytes)) = self.cache.iter().find(|(k, _)| *k == id) {
                    if let Some(s) = style {
                        self.show(from, bytes.clone(), s, cfg);
                    }
                    return;
                }
                if let Some(d) = self.downloads.iter_mut().find(|d| d.id == id && d.from == from) {
                    if style.is_some() {
                        d.show = style;
                    }
                    return;
                }
                if self.downloads.len() >= 10
                    || self.downloads.iter().map(|d| d.bytes.len()).sum::<usize>() + len > MEMORY_BUDGET
                {
                    return;
                }
                let mut d = Download::new(from, id, len);
                d.show = style;
                self.downloads.push_back(d);
            }
            WANT => {
                let (page, mask) = match body.len() {
                    PAGE => (0, body),
                    n if n == PAGE + 1 => (body[0] as usize, &body[1..]),
                    _ => return,
                };
                if let Some(u) =
                    self.uploads.iter_mut().find(|u| u.id == id && (u.target == 0 || u.target == from))
                    && page * PAGE_BYTES < u.bytes.len()
                {
                    for (dst, src) in u.pending[page * PAGE..].iter_mut().zip(mask) {
                        *dst |= src;
                    }
                }
            }
            DATA if body.len() > 2 => {
                let Some(idx) = self.downloads.iter().position(|d| d.id == id && d.from == from) else {
                    return;
                };
                let i = u16::from_be_bytes([body[0], body[1]]) as usize;
                if self.downloads[idx].put(i, &body[2..]) {
                    let d = self.downloads.remove(idx).unwrap();
                    if digest(&d.bytes) != id || sound::split(&d.bytes).is_err() {
                        return;
                    }
                    let bytes = Arc::new(d.bytes);
                    while self.cache.len() >= 16
                        || self.cache.iter().map(|(_, b)| b.len()).sum::<usize>() + bytes.len() > MEMORY_BUDGET
                    {
                        self.cache.pop_front();
                    }
                    self.cache.push_back((id, bytes.clone()));
                    if let Some(s) = d.show {
                        self.show(from, bytes, s, cfg);
                    }
                }
            }
            _ => {}
        }
    }

    fn tick(&mut self, link: &Link) {
        let now = Instant::now();
        self.downloads.retain(|d| d.created.elapsed() < LIFETIME);
        for d in &mut self.downloads {
            if d.requested.is_none_or(|t| t.elapsed() >= Duration::from_millis(450)) {
                for (page, mask) in d.missing.chunks_exact(PAGE).enumerate() {
                    if mask == [0; PAGE] {
                        continue;
                    }
                    let mut p = packet(d.from, WANT, d.id);
                    if d.bytes.len() > PAGE_BYTES {
                        p.push(page as u8);
                    }
                    p.extend(mask);
                    link.send(Kind::Meme, &p);
                }
                d.requested = Some(now);
            }
        }
        if self.next_send.is_some_and(|t| t > now) {
            return;
        }
        self.uploads.retain(|u| u.created.elapsed() < LIFETIME + Duration::from_secs(5));
        // Не более четырёх датаграмм за 6 мс. Голос проходит между пачками.
        for _ in 0..4 {
            let Some(u) = self.uploads.iter_mut().rev().find(|u| u.pending != [0; MASK]) else {
                break;
            };
            let j = u.pending.iter().position(|b| *b != 0).unwrap();
            let i = j * 8 + u.pending[j].trailing_zeros() as usize;
            u.pending[j] &= u.pending[j] - 1;
            let start = i * BLOCK;
            if start >= u.bytes.len() {
                u.pending = [0; MASK];
                continue;
            }
            let mut p = packet(u.target, DATA, u.id);
            p.extend((i as u16).to_be_bytes());
            p.extend(&u.bytes[start..u.bytes.len().min(start + BLOCK)]);
            link.send(Kind::Meme, &p);
            self.next_send = Some(now + Duration::from_millis(6));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reorder_duplicates_loss_and_bounds() {
        let mut d = Download::new(1, [0; 16], BLOCK + 3);
        assert!(!d.put(2, &[0; 3]));
        assert!(!d.put(1, &[1; 4]));
        assert!(!d.put(1, &[1; 3]));
        assert!(!d.put(1, &[1; 3]));
        assert_eq!(d.missing[0], 1);
        assert!(d.put(0, &[2; BLOCK]));
        assert_eq!(d.bytes[BLOCK..], [1; 3]);
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;
    use std::net::UdpSocket;
    use voiceon_proto::{Crypto, MAX_PACKET};

    #[test]
    fn preload_via_encrypted_packets_then_cached_trigger() {
        roundtrip(BLOCK * 2 + 9);
    }

    #[test]
    fn large_transfer_retries_each_page_including_partial_last_block() {
        roundtrip(sound::MAX_PACKET_BYTES);
    }

    fn roundtrip(len: usize) {
        let wire = UdpSocket::bind("127.0.0.1:0").unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let crypto = Crypto::from_key([7; 32]);
        let sender = Link::new(crypto.clone(), wire.local_addr().unwrap()).unwrap();
        let receiver = Link::new(crypto.clone(), wire.local_addr().unwrap()).unwrap();
        let cfg = Settings::default();
        let (mut a, mut b) = (Room::default(), Room::default());
        let data = if len == sound::MAX_PACKET_BYTES {
            Arc::new(sound::pack(&vec![42; media::MAX_BYTES], &vec![0.1; media::MAX_SAMPLES]))
        } else {
            Arc::new(vec![42; len])
        };
        let read = || {
            let mut packet = [0; MAX_PACKET];
            let n = wire.recv(&mut packet).unwrap();
            let (h, p) = crypto.open(&packet[..n]).unwrap();
            assert_eq!(h.kind, Kind::Meme);
            (h.session_id, p)
        };
        let send = |a: &mut Room, b: &mut Room, style| {
            a.offer(SendImage { target: receiver.session_id(), data: data.clone(), style }, &sender);
            for _ in 0..3 {
                let (from, p) = read();
                b.receive(from, &p, &receiver, &cfg);
            }
        };
        send(&mut a, &mut b, None);
        assert_eq!(b.downloads.len(), 1);
        let pages = len.div_ceil(PAGE_BYTES);
        let mut missing = 0;
        // Эмулируем потерю последнего блока каждой страницы большого файла.
        for (i, chunk) in data.chunks(BLOCK).enumerate() {
            if pages == 1 || ((i + 1) * BLOCK).is_multiple_of(PAGE_BYTES) || (i + 1) * BLOCK >= len {
                missing += 1;
            } else {
                assert!(!b.downloads[0].put(i, chunk));
            }
        }
        b.tick(&receiver);
        for page in 0..pages {
            let (from, p) = read();
            assert_eq!(p.len(), 21 + PAGE + usize::from(pages > 1));
            if pages > 1 {
                assert_eq!(p[21] as usize, page);
            }
            a.receive(from, &p, &sender, &cfg);
        }
        for i in 0..missing {
            if i % 4 == 0 {
                a.next_send = None;
                a.tick(&sender);
            }
            let (from, p) = read();
            b.receive(from, &p, &receiver, &cfg);
        }
        assert_eq!(b.cache[0].1, data);
        assert!(b.next_show.is_none());
        send(&mut a, &mut b, Some(MemeStyle::default()));
        assert!(b.downloads.is_empty());
        let deadline = b.next_show.unwrap();
        send(&mut a, &mut b, Some(MemeStyle::default()));
        assert_eq!(b.next_show, Some(deadline));
    }
}
