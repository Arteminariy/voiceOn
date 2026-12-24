//! Пять локальных слотов. Файлы отправляются только по явной команде.
mod media;
mod overlay;
mod sound;
pub mod transfer;
mod ui;
mod video;

use crate::{
    config::Config,
    net,
    session::Session,
    soundpad::{import, preview::LocalPad},
};
use eframe::egui;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering, mpsc},
    time::Instant,
};

struct Slot {
    bytes: Arc<Vec<u8>>,
    thumb: egui::TextureHandle,
}

enum Change {
    Media { name: Option<String>, thumb: egui::ColorImage, duration: Option<u8> },
    Sound(String),
}

struct Imported {
    bytes: Vec<u8>,
    change: Change,
}
type Job = (usize, Result<Imported, String>);

fn slot_path(i: usize) -> Result<PathBuf, String> {
    Ok(dirs::data_dir().ok_or("Нет папки данных")?.join("voiceon").join("memes").join(format!("slot_{i}.img")))
}

fn store(i: usize, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let path = slot_path(i)?;
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    tmp.write_all(bytes).map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

// Копируем старые привязки до того, как пользователь сможет изменить саундпад.
pub fn migrate(cfg: &mut Config, sounds: &crate::soundpad::Soundpad) {
    let mut changed = false;
    for (i, sc) in cfg.memepad.slots.iter_mut().enumerate() {
        let Some(n) = sc.sound else { continue };
        let Some(clip) = sounds.slots.get(n).and_then(Option::as_ref) else {
            sc.sound = None;
            changed = true;
            continue;
        };
        let result = slot_path(i)
            .and_then(|path| media::read(&path, sound::MAX_PACKET_BYTES))
            .and_then(|bytes| store(i, &sound::pack(sound::split(&bytes)?.0, &clip.samples)));
        if let Err(e) = result {
            crate::log::info(&format!("Мемпад: не перенесён звук {i}: {e}"));
            continue;
        }
        sc.sound = None;
        sc.sound_name = clip.name.clone();
        sc.muted = !cfg.soundpad.enabled;
        changed = true;
    }
    if changed {
        let _ = cfg.save();
    }
}

fn load(i: usize, path: Option<PathBuf>) -> Result<Imported, String> {
    let name = path.as_ref().map(|p| p.file_name().unwrap_or_default().to_string_lossy().to_string());
    let mut duration = None;
    let bytes = match path {
        Some(path) => {
            if let Some(format) = video::format(&path) {
                let (visual, audio) = video::import(&path, format)?;
                let ms = image_webp::WebPDecoder::new(std::io::Cursor::new(&visual))
                    .map_err(|e| e.to_string())?
                    .loop_duration();
                let audio_ms = audio.len() as u64 * 1000 / crate::mixer::SAMPLE_RATE as u64;
                let ms = ms.max(audio_ms);
                duration = Some(if ms == 0 {
                    media::MAX_TENTHS
                } else {
                    ms.div_ceil(100).min(media::MAX_TENTHS as u64) as u8
                });
                sound::pack(&visual, &audio)
            } else {
                media::import(&path)?
            }
        }
        None => media::read(&slot_path(i)?, sound::MAX_PACKET_BYTES)?,
    };
    let (visual, _) = sound::split(&bytes)?;
    let image = media::Player::new(visual)?.image;
    let thumb = image::DynamicImage::ImageRgba8(image).thumbnail(144, 144).into_rgba8();
    let thumb =
        egui::ColorImage::from_rgba_unmultiplied([thumb.width() as usize, thumb.height() as usize], &thumb);
    Ok(Imported { bytes, change: Change::Media { name, thumb, duration } })
}

#[derive(Default)]
pub struct Memepad {
    pub open: bool,
    slots: [Option<Slot>; 5],
    loaded: bool,
    pending: Option<mpsc::Receiver<Job>>,
    local: Option<LocalPad>,
    edit: Option<usize>,
    target: u32,
    preview: Option<overlay::Handle>,
    preview_request: Option<usize>,
    keys: [u8; 5],
    listener: Option<(overlay::Handle, mpsc::Receiver<usize>)>,
    notice: Option<(String, Instant)>,
}

impl Memepad {
    fn message(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now()));
    }

    fn import(&mut self, ctx: &egui::Context, i: usize) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Мемы", &["png", "jpg", "jpeg", "gif", "webp", "mp4", "webm", "mov"])
            .pick_file()
        else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = load(i, Some(path)).and_then(|item| {
                store(i, &item.bytes)?;
                Ok(item)
            });
            let _ = tx.send((i, result));
            ctx.request_repaint();
        });
    }

    fn change_sound(&mut self, ctx: &egui::Context, i: usize, remove: bool) {
        let Some(slot) = &self.slots[i] else { return };
        let path = if remove {
            None
        } else {
            let Some(path) =
                rfd::FileDialog::new().add_filter("Звук мема", &["mp3", "wav", "ogg", "flac"]).pick_file()
            else {
                return;
            };
            Some(path)
        };
        let name = path.as_ref().and_then(|p| p.file_name()).unwrap_or_default().to_string_lossy().to_string();
        let data = slot.bytes.clone();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let samples = if let Some(path) = path {
                    let samples = import::prepare_clip(&import::decode(&path)?, 0.0, 5.0);
                    if samples.is_empty() {
                        return Err("Звук короче 0,1 с".into());
                    }
                    samples
                } else {
                    Vec::new()
                };
                let bytes = sound::pack(sound::split(&data)?.0, &samples);
                store(i, &bytes)?;
                Ok(Imported { bytes, change: Change::Sound(name) })
            })();
            let _ = tx.send((i, result));
            ctx.request_repaint();
        });
    }

    fn finish(
        &mut self,
        ctx: &egui::Context,
        cfg: &mut Config,
        i: usize,
        result: Result<Imported, String>,
    ) -> Result<(), String> {
        let Imported { bytes, change } = result?;
        let sc = &mut cfg.memepad.slots[i];
        match change {
            Change::Media { name, thumb, duration } => {
                self.slots[i] = Some(Slot {
                    bytes: Arc::new(bytes),
                    thumb: ctx.load_texture(format!("meme_{i}"), thumb, Default::default()),
                });
                let Some(name) = name else { return Ok(()) };
                sc.name = name;
                sc.sound_name.clear();
                if let Some(duration) = duration {
                    sc.style.tenths = duration;
                    if let Some(slot) = &self.slots[i]
                        && !sound::split(&slot.bytes)?.1.is_empty()
                    {
                        sc.sound_name = "Звук видео".into();
                    }
                }
                self.edit = Some(i);
            }
            Change::Sound(name) => {
                sc.sound_name = name;
                if let Some(slot) = &mut self.slots[i] {
                    slot.bytes = Arc::new(bytes);
                }
            }
        }
        sc.sound = None;
        sc.muted = false;
        cfg.save()
    }

    pub fn tick(&mut self, ctx: &egui::Context, cfg: &mut Config, session: Option<&Session>) {
        let visible = cfg.memepad.enabled && cfg.memepad.show_button;
        if let Some(s) = session {
            if self.local.take().is_some() {
                self.preview = None;
            }
            s.meme_pad.set_gain(cfg.memepad.volume);
            if s.shared.controls.deafened.load(Ordering::Relaxed) {
                s.meme_pad.stop_all();
            }
            s.memes.settings.enabled.store(cfg.memepad.enabled, Ordering::Relaxed);
            s.memes.settings.cooldown.store(cfg.memepad.cooldown, Ordering::Relaxed);
        } else {
            self.target = 0;
            if let Some(local) = &self.local {
                local.pad.set_gain(cfg.memepad.volume);
                if local.idle_for().as_secs() >= 10 {
                    self.local = None;
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_secs(1));
                }
            }
        }
        if !visible {
            self.open = false;
            self.edit = None;
            self.preview = None;
        }
        if visible && !self.loaded {
            self.loaded = true;
            let stored: Vec<_> = cfg
                .memepad
                .slots
                .iter()
                .enumerate()
                .filter(|(_, slot)| !slot.name.is_empty())
                .map(|(i, _)| i)
                .collect();
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                for i in stored {
                    let _ = tx.send((i, load(i, None)));
                    ctx.request_repaint();
                }
            });
        }
        if let Some(rx) = self.pending.take() {
            loop {
                match rx.try_recv() {
                    Ok((i, result)) => {
                        if let Err(e) = self.finish(ctx, cfg, i, result) {
                            self.message(e);
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        self.pending = Some(rx);
                        ctx.request_repaint_after(std::time::Duration::from_millis(100));
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
        let keys = std::array::from_fn(|i| {
            if visible && self.edit.is_none() && session.is_some() && self.slots[i].is_some() {
                cfg.memepad.slots[i].key
            } else {
                0
            }
        });
        if keys != self.keys {
            self.listener = None;
            self.keys = keys;
            if keys != [0; 5] {
                let (tx, rx) = mpsc::sync_channel(5);
                let ctx = ctx.clone();
                let handle = overlay::hotkeys(keys, move |i| {
                    let _ = tx.try_send(i);
                    ctx.request_repaint();
                });
                self.listener = Some((handle, rx));
            }
        }
        if let Some((_, rx)) = &self.listener
            && let Ok(i) = rx.try_recv()
            && self.edit.is_none()
        {
            self.send(i, self.target, false, session, cfg);
        }
    }

    /// Один путь для кнопки глаза, контекстного меню и просмотра до звонка.
    pub fn preview_requested(&mut self, cfg: &Config, session: Option<&Session>) {
        let Some(i) = self.preview_request.take() else { return };
        let Some(slot) = &self.slots[i] else { return };
        let sc = &cfg.memepad.slots[i];
        self.preview = None;
        let output = if sc.muted || sound::split(&slot.bytes).is_ok_and(|(_, pcm)| pcm.is_empty()) {
            None
        } else if let Some(s) = session {
            (!s.shared.controls.deafened.load(Ordering::Relaxed)).then(|| sound::Output {
                pad: s.meme_pad.clone(),
                channel: sound::PREVIEW,
                gain: 1.0,
            })
        } else {
            if self.local.is_none() {
                match LocalPad::start(cfg.output_device.as_deref()) {
                    Ok(local) => self.local = Some(local),
                    Err(e) => crate::log::info(&format!("Мемпад: {e}")),
                }
            }
            self.local.as_ref().map(|local| {
                local.pad.set_gain(cfg.memepad.volume);
                sound::Output { pad: local.pad.clone(), channel: sound::PREVIEW, gain: 1.0 }
            })
        };
        self.preview = Some(overlay::show(slot.bytes.clone(), sc.style, output));
    }

    fn send(&mut self, i: usize, target: u32, preload: bool, session: Option<&Session>, cfg: &Config) {
        let Some(slot) = &self.slots[i] else { return };
        let sc = &cfg.memepad.slots[i];
        let Some(s) = session else {
            self.preview_request = Some(i);
            return;
        };
        if !s.shared.controls.connected.load(Ordering::Relaxed) {
            self.message("Нет связи с сервером");
            return;
        }
        if !s.shared.controls.meme_relay.load(Ordering::Relaxed) {
            self.message("Для мемпада обнови сервер до 0.6.0");
            return;
        }
        if target != 0 && s.shared.state.lock().unwrap().nick_of(target).is_none() {
            self.message("Участник вышел · выбери получателя");
            return;
        }
        let audible = target == 0 && !sc.muted && !s.shared.controls.deafened.load(Ordering::Relaxed);
        let data = sound::outgoing(slot.bytes.clone(), audible, sc.style.tenths);
        let cmd = transfer::SendImage { data, target, style: (!preload).then_some(sc.style) };
        if s.memes.tx.try_send(cmd).is_err() {
            self.message("Очередь занята");
            return;
        }
        if !preload
            && audible
            && let Ok((_, pcm)) = sound::split(&slot.bytes)
        {
            sound::Output { pad: s.meme_pad.clone(), channel: sound::SENT, gain: 1.0 }.play(pcm, sc.style.tenths);
        }
        self.message(if preload { "Предзагрузка запрошена" } else { "Отправлено" });
    }

    fn roulette(&mut self, session: Option<&Session>, cfg: &Config) {
        let filled: Vec<_> = (0..5).filter(|i| self.slots[*i].is_some()).collect();
        if filled.is_empty() {
            return;
        }
        let i = filled[net::random_u32() as usize % filled.len()];
        let mut target = 0;
        if let Some(s) = session {
            let st = s.shared.state.lock().unwrap();
            let peers: Vec<_> = st.roster.iter().filter(|e| e.session_id != st.my_session).collect();
            if peers.is_empty() {
                self.message("В комнате пока никого нет");
                return;
            }
            target = peers[net::random_u32() as usize % peers.len()].session_id;
        }
        self.send(i, target, false, session, cfg);
    }
}
