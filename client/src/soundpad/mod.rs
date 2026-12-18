//! Модуль «Саундпад»: импорт, хранение и проигрывание звуков.

pub mod import;
pub mod preview;
pub mod ui;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use voiceon_core::net::Shared;

use crate::config::Config;
use crate::modules::Module;
use crate::soundpad::preview::LocalPad;

/// Слотов ровно столько — решение из спеки.
pub const SLOT_COUNT: usize = 5;
/// «Слот» предпрослушивания в диалоге обрезки — вне нумерации настоящих слотов.
pub const PREVIEW_SLOT: usize = usize::MAX;
const MEME_PREVIEW_SLOT: usize = usize::MAX - 1;

fn meme_samples(tenths: u8) -> usize {
    tenths.clamp(1, 50) as usize * crate::mixer::SAMPLE_RATE as usize / 10
}

pub struct Slot {
    pub name: String,
    pub samples: Arc<Vec<f32>>,
}

/// Открытый диалог обрезки; логика — в ui (задача 9 плана).
pub struct TrimState {
    pub source: Arc<Vec<f32>>,
    pub cursor: f32,
    pub playing: bool,
    pub peaks: Vec<(f32, f32)>,
    pub name: String,
    pub start: f32,
    pub end: f32,
    pub target_slot: usize,
    pub busy: bool,
    pub error: Option<String>,
    /// Канал фонового декода: один ответ — (сэмплы 48 кГц моно, пики волны).
    pub rx: Option<std::sync::mpsc::Receiver<Result<(Vec<f32>, Vec<(f32, f32)>), String>>>,
}

pub struct Soundpad {
    pub slots: [Option<Slot>; SLOT_COUNT],
    pub drawer_open: bool,
    pub trim: Option<TrimState>,
    /// Локальный проигрыватель (экран входа, предпрослушивание); ленивый, сбрасывается в простое.
    pub local: Option<LocalPad>,
}

impl Default for Soundpad {
    fn default() -> Soundpad {
        Soundpad { slots: std::array::from_fn(|_| None), drawer_open: false, trim: None, local: None }
    }
}

impl Soundpad {
    /// Читает слоты из конфига, грузит `slot_N.wav` из dir; битые и лишние пропускает.
    pub fn load(cfg: &Config, dir: &Path) -> Soundpad {
        let mut slots: [Option<Slot>; SLOT_COUNT] = std::array::from_fn(|_| None);
        for sc in &cfg.soundpad.slots {
            if sc.slot >= SLOT_COUNT {
                continue;
            }
            let path = dir.join(format!("slot_{}.wav", sc.slot));
            match import::load_wav(&path) {
                Ok(samples) if !samples.is_empty() => {
                    slots[sc.slot] = Some(Slot { name: sc.name.clone(), samples: Arc::new(samples) });
                }
                _ => {
                    crate::log::info(&format!("саундпад: слот {} пропущен ({})", sc.slot, path.display()));
                }
            }
        }
        Soundpad { slots, drawer_open: false, trim: None, local: None }
    }

    pub fn remove(&mut self, cfg: &mut Config, dir: &Path, slot: usize) {
        if slot >= SLOT_COUNT {
            return;
        }
        self.slots[slot] = None;
        let _ = std::fs::remove_file(dir.join(format!("slot_{slot}.wav")));
        cfg.soundpad.slots.retain(|s| s.slot != slot);
        let _ = cfg.save();
    }

    /// Завершает диалог обрезки: режет source из `trim`, нормализует, пишет WAV, обновляет слот.
    pub fn import_into(&mut self, cfg: &mut Config, dir: &Path, slot: usize, name: String) -> Result<(), String> {
        if slot >= SLOT_COUNT {
            return Err("нет такого слота".into());
        }
        let Some(trim) = &self.trim else {
            return Err("нет открытого импорта".into());
        };
        let clip = import::prepare_clip(&trim.source, trim.start, trim.end);
        if clip.is_empty() {
            return Err("пустой кусок".into());
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        import::save_wav(&clip, &dir.join(format!("slot_{slot}.wav")))?;
        self.slots[slot] = Some(Slot { name: name.clone(), samples: Arc::new(clip) });
        cfg.soundpad.slots.retain(|s| s.slot != slot);
        cfg.soundpad.slots.push(crate::config::SlotConfig { slot, name });
        cfg.save()
    }

    /// Эфир + локальный мониторинг (в звонке); при дефене и без слота — no-op.
    pub fn play(&self, shared: &Shared, slot: usize, meme_tenths: Option<u8>) {
        if shared.controls.deafened.load(Ordering::Relaxed) {
            return;
        }
        if let Some(s) = self.slots.get(slot).and_then(|s| s.as_ref()) {
            let end = meme_tenths.map_or(s.samples.len(), meme_samples);
            shared.pad.play_until(slot, s.samples.clone(), end);
        }
    }

    /// Отдельный канал мониторинга, чтобы повторный просмотр заменял звук.
    /// При длинной привязке предпрослушивание заканчивается вместе с картинкой.
    pub fn preview_meme(&mut self, cfg: &Config, shared: Option<&Shared>, slot: Option<usize>, tenths: u8) {
        let samples = slot.and_then(|i| self.slots.get(i)?.as_ref()).map(|s| s.samples.clone());
        let pad = if let Some(sh) = shared {
            &sh.pad
        } else {
            if self.local.is_none() && (samples.is_none() || !cfg.soundpad.enabled) {
                return;
            }
            let Some(local) = self.local_output(cfg) else { return };
            &local.pad
        };
        if cfg.soundpad.enabled && !shared.is_some_and(|s| s.controls.deafened.load(Ordering::Relaxed))
            && let Some(samples) = samples
        {
            pad.preview(MEME_PREVIEW_SLOT, samples, 0, meme_samples(tenths));
        } else {
            pad.stop_slot(MEME_PREVIEW_SLOT);
        }
    }

    fn local_output(&mut self, cfg: &Config) -> Option<&LocalPad> {
        if self.local.is_none() {
            match LocalPad::start(cfg.output_device.as_deref()) {
                Ok(l) => self.local = Some(l),
                Err(e) => {
                    crate::log::info(&format!("саундпад: {e}"));
                    return None;
                }
            }
        }
        let local = self.local.as_ref().unwrap();
        local.pad.set_gain(cfg.soundpad.volume);
        Some(local)
    }

    /// Только локально (экран входа): инстанс в локальном проигрывателе.
    /// Наложение и лимит 4 на слот — те же, что в эфире.
    pub fn play_local(&mut self, cfg: &Config, slot: usize) {
        let Some(s) = self.slots.get(slot).and_then(|s| s.as_ref()) else { return };
        let samples = s.samples.clone();
        if let Some(local) = self.local_output(cfg) {
            local.pad.play(slot, samples);
        }
    }

    /// Играет ли что-нибудь: в звонке — эфир, плюс локальный проигрыватель (предпрослушивание).
    pub fn any_active(&self, shared: Option<&Shared>) -> bool {
        shared.is_some_and(|s| s.pad.any_active()) || self.local.as_ref().is_some_and(|l| l.pad.any_active())
    }

    pub fn stop_preview(&self) {
        if let Some(l) = &self.local {
            l.pad.stop_slot(PREVIEW_SLOT);
        }
    }

    /// Закрывает диалог обрезки (любым путём) и глушит его прослушивание.
    pub fn close_trim(&mut self) {
        self.stop_preview();
        self.trim = None;
    }

    /// Глушит всё: очереди ядра (в звонке) и локальный проигрыватель.
    pub fn stop_all(&mut self, shared: Option<&Shared>) {
        if let Some(sh) = shared {
            sh.pad.stop_all();
        }
        if let Some(l) = &self.local {
            l.pad.stop_all();
        }
    }
}

impl Module for Soundpad {
    fn id(&self) -> &'static str {
        "soundpad"
    }

    fn enabled(cfg: &Config) -> bool {
        cfg.soundpad.enabled
    }

    fn set_enabled(cfg: &mut Config, on: bool) {
        cfg.soundpad.enabled = on;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("voiceon-test-{}-{}", name, std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn meme_duration_limits_both_queues_without_looping_or_trimming_the_slot() {
        let mut sounds = Soundpad::default();
        let shared = Shared::new(Default::default(), 0.6, Arc::new(|| {}));
        for (slot, len) in [(0, 480_000), (1, 1234)] {
            sounds.slots[slot] = Some(Slot { name: "clip".into(), samples: Arc::new(vec![0.25; len]) });
        }
        for (slot, limit, expected) in [(0, Some(20), 96_000), (0, None, 480_000), (1, Some(20), 1234)] {
            sounds.play(&shared, slot, limit);
            let mut tx = vec![0.0; expected + 1];
            let mut monitor = tx.clone();
            assert!(shared.pad.mix_tx(&mut tx, false));
            shared.pad.mix_monitor(&mut monitor, false);
            assert_eq!(tx, monitor);
            assert!(tx[..expected].iter().all(|&s| s == 0.25));
            assert_eq!(tx[expected], 0.0);
            assert!(!shared.pad.any_active());
        }
    }

    #[test]
    fn meme_preview_is_local_restarts_and_respects_deafen() {
        let mut cfg = Config::default();
        cfg.soundpad.enabled = true;
        let mut sounds = Soundpad::default();
        sounds.slots[2] = Some(Slot { name: "shutter".into(), samples: Arc::new(vec![0.25; 9600]) });
        let shared = Shared::new(Default::default(), 0.6, Arc::new(|| {}));
        let mut preview = |slot| sounds.preview_meme(&cfg, Some(&shared), slot, 1);
        preview(Some(2));
        preview(Some(2));
        let mut out = [0.0; 4800];
        assert!(!shared.pad.mix_tx(&mut out, false));
        shared.pad.mix_monitor(&mut out, false);
        assert!(out.iter().all(|&sample| sample == 0.25));
        assert!(!shared.pad.any_active());
        preview(Some(2));
        preview(None);
        assert!(!shared.pad.any_active());
        shared.controls.deafened.store(true, Ordering::Relaxed);
        preview(Some(2));
        assert!(!shared.pad.any_active());
    }

    #[test]
    fn load_skips_missing_and_garbage_slots() {
        let d = tmpdir("load");
        import::save_wav(&vec![0.1f32; 960], &d.join("slot_0.wav")).unwrap();
        std::fs::write(d.join("slot_1.wav"), b"musor").unwrap();
        let mut cfg = Config::default();
        cfg.soundpad.slots = vec![
            crate::config::SlotConfig { slot: 0, name: "а".into() },
            crate::config::SlotConfig { slot: 1, name: "б".into() },
            crate::config::SlotConfig { slot: 2, name: "нет файла".into() },
        ];
        let pad = Soundpad::load(&cfg, &d);
        assert!(pad.slots[0].is_some());
        assert_eq!(pad.slots[0].as_ref().unwrap().name, "а");
        assert!(pad.slots[1].is_none());
        assert!(pad.slots[2].is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn module_flag_roundtrip() {
        let mut cfg = Config::default();
        assert!(!Soundpad::enabled(&cfg));
        Soundpad::set_enabled(&mut cfg, true);
        assert!(Soundpad::enabled(&cfg));
        assert!(cfg.soundpad.enabled);
    }
}
