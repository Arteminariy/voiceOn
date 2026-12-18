//! Пять локальных слотов. Файлы отправляются только по явной команде.
mod media;
mod overlay;
pub mod transfer;
mod ui;

use crate::{config::Config, net, session::Session, soundpad::Soundpad};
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

type Imported = Result<(Vec<u8>, egui::ColorImage), String>;

fn slot_path(i: usize) -> Result<PathBuf, String> {
    Ok(dirs::data_dir().ok_or("Нет папки данных")?.join("voiceon").join("memes").join(format!("slot_{i}.img")))
}

fn load(i: usize, path: Option<PathBuf>) -> Imported {
    let bytes = match path {
        Some(path) => media::import(&path)?,
        None => media::load(&slot_path(i)?)?,
    };
    let frames = media::decode(&bytes)?;
    let thumb =
        image::DynamicImage::ImageRgba8(frames.into_iter().next().unwrap().0).thumbnail(144, 144).into_rgba8();
    Ok((
        bytes,
        egui::ColorImage::from_rgba_unmultiplied([thumb.width() as usize, thumb.height() as usize], &thumb),
    ))
}

#[derive(Default)]
pub struct Memepad {
    pub open: bool,
    slots: [Option<Slot>; 5],
    loaded: bool,
    pending: Option<mpsc::Receiver<(usize, Option<String>, Imported)>>,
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
        let Some(path) =
            rfd::FileDialog::new().add_filter("Изображения", &["png", "jpg", "jpeg", "gif", "webp"]).pick_file()
        else {
            return;
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = load(i, Some(path));
            let _ = tx.send((i, Some(name), result));
            ctx.request_repaint();
        });
    }

    fn finish(
        &mut self,
        ctx: &egui::Context,
        cfg: &mut Config,
        i: usize,
        name: Option<String>,
        result: Imported,
    ) -> Result<(), String> {
        let (bytes, thumb) = result?;
        if let Some(name) = name {
            let path = slot_path(i)?;
            std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
            cfg.memepad.slots[i].name = name;
            cfg.save()?;
            self.edit = Some(i);
        }
        self.slots[i] = Some(Slot {
            bytes: Arc::new(bytes),
            thumb: ctx.load_texture(format!("meme_{i}"), thumb, Default::default()),
        });
        Ok(())
    }

    pub fn tick(&mut self, ctx: &egui::Context, cfg: &mut Config, session: Option<&Session>, sounds: &Soundpad) {
        let visible = cfg.memepad.enabled && cfg.memepad.show_button;
        if let Some(s) = session {
            s.memes.settings.enabled.store(cfg.memepad.enabled, Ordering::Relaxed);
            s.memes.settings.cooldown.store(cfg.memepad.cooldown, Ordering::Relaxed);
        } else {
            self.target = 0;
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
                    let _ = tx.send((i, None, load(i, None)));
                    ctx.request_repaint();
                }
            });
        }
        if let Some(rx) = self.pending.take() {
            loop {
                match rx.try_recv() {
                    Ok((i, name, result)) => {
                        if let Err(e) = self.finish(ctx, cfg, i, name, result) {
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
            self.send(i, self.target, false, session, cfg, sounds);
        }
    }

    /// Один путь для кнопки глаза, контекстного меню и просмотра до звонка.
    pub fn preview_requested(&mut self, cfg: &Config, session: Option<&Session>, sounds: &mut Soundpad) {
        let Some(i) = self.preview_request.take() else { return };
        let Some(slot) = &self.slots[i] else { return };
        let sc = &cfg.memepad.slots[i];
        let shared = session.map(|s| s.shared.as_ref());
        sounds.preview_meme(cfg, shared, sc.sound, sc.style.tenths);
        self.preview = Some(overlay::show(slot.bytes.clone(), sc.style));
    }

    fn send(
        &mut self,
        i: usize,
        target: u32,
        preload: bool,
        session: Option<&Session>,
        cfg: &Config,
        sounds: &Soundpad,
    ) {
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
        let cmd = transfer::SendImage { data: slot.bytes.clone(), target, style: (!preload).then_some(sc.style) };
        if s.memes.tx.try_send(cmd).is_err() {
            self.message("Очередь занята");
            return;
        }
        // Саундпад передаётся по общему голосовому каналу. Личные мемы всегда тихие.
        if !preload
            && target == 0
            && cfg.soundpad.enabled
            && let Some(n) = sc.sound
        {
            sounds.play(&s.shared, n, Some(sc.style.tenths));
        }
        self.message(if preload { "Предзагрузка запрошена" } else { "Отправлено" });
    }

    fn roulette(&mut self, session: Option<&Session>, cfg: &Config, sounds: &Soundpad) {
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
        self.send(i, target, false, session, cfg, sounds);
    }
}
