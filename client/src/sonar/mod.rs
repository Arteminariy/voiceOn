//! РЛС. Оверлей и ручной сигнал независимы от локальной проверки файлов.
mod display;
mod game;
mod hud;
mod media;
mod scan;
mod sound;
mod ui;
mod visible;

use crate::{config::Config, session::Session, soundpad::preview::LocalPad};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use voiceon_core::pad::Pad;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // Отступы в процентах ширины и высоты. Сторона в процентах высоты.
    left: f32,
    top: f32,
    size: f32,
    square: bool,
    auto_hud: bool,
    #[serde(skip)]
    auto_ping: bool,
    tone: u8,
    period: f32,
    opacity: u8,
    key: u8,
    volume: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            left: 0.8,
            top: 1.5,
            size: 27.,
            square: false,
            auto_hud: true,
            auto_ping: false,
            tone: 1,
            period: 2.5,
            opacity: 70,
            key: 0,
            volume: 40,
        }
    }
}
impl Settings {
    fn set_geometry(&mut self, source: Self) {
        self.left = source.left;
        self.top = source.top;
        self.size = source.size;
        self.square = source.square;
    }
    fn sanitize(&mut self) {
        fn limit(v: &mut f32, min: f32, max: f32) {
            *v = if v.is_finite() { v.clamp(min, max) } else { min };
        }
        limit(&mut self.left, 0., 100.);
        limit(&mut self.top, 0., 100.);
        limit(&mut self.size, 5., 65.);
        limit(&mut self.period, 1., 6.);
        self.opacity = self.opacity.clamp(10, 100);
        self.key = self.key.min(11);
        self.volume = self.volume.min(100);
        self.tone = self.tone.min(sound::NAMES.len() as u8 - 1);
    }
    fn bounds(&self, w: u32, h: u32) -> (u32, u32, u32) {
        let n = ((self.size * h as f32 / 100.).round() as u32).max(1).min(w).min(h);
        let x = ((self.left * w as f32 / 100.).round() as u32).min(w - n);
        let y = ((self.top * h as f32 / 100.).round() as u32).min(h - n);
        (x, y, n)
    }
}

const SLOT: usize = usize::MAX - 1;

fn play(pad: &Pad, volume: u8, tone: u8, send: bool) {
    if volume == 0 {
        return;
    }
    let mut samples = sound::synth(tone);
    for v in &mut samples {
        *v *= volume as f32 / 100.;
    }
    let samples = Arc::new(samples);
    if send {
        pad.play(SLOT, samples);
    } else {
        pad.preview(SLOT, samples.clone(), 0, samples.len());
    }
}

#[derive(Default)]
pub struct Sonar {
    screen: Option<display::Screen>,
    expanded: bool,
    monitor: Option<display::Placement>,
    pending: Arc<AtomicBool>,
    broadcast: bool,
    contact: Arc<AtomicBool>,
    game: Option<game::Game>,
    local: Option<LocalPad>,
    last_ping: Option<Instant>,
    error: Option<String>,
    lab: ui::Lab,
}

impl Sonar {
    fn start(&mut self, ctx: &egui::Context, settings: Settings) {
        self.screen = None;
        self.monitor = None;
        self.error = None;
        self.pending = Default::default();
        self.contact = Default::default();
        let contact = self.contact.clone();
        let pending = self.pending.clone();
        let repaint = ctx.clone();
        self.screen = Some(display::Screen::start(settings, ctx.clone(), move |kind| {
            let flag = if kind == 1 { &contact } else { &pending };
            flag.store(true, Ordering::Relaxed);
            repaint.request_repaint();
        }));
    }

    fn emit(&mut self, cfg: &Config, session: Option<&Session>, live: bool) {
        if self.last_ping.is_some_and(|t| t.elapsed() < Duration::from_millis(220)) {
            return;
        }
        self.last_ping = Some(Instant::now());
        if live
            && self.monitor.is_some()
            && let Some(s) = &self.screen
        {
            s.flash.store(true, Ordering::Relaxed);
        }
        if cfg.sonar.volume == 0 {
            return;
        }
        if let Some(s) = session {
            let controls = &s.shared.controls;
            if controls.deafened.load(Ordering::Relaxed) {
                return;
            }
            let send = live && self.broadcast && controls.connected.load(Ordering::Relaxed);
            play(&s.shared.pad, cfg.sonar.volume, cfg.sonar.tone, send);
        } else {
            if self.local.is_none() {
                match LocalPad::start(cfg.output_device.as_deref()) {
                    Ok(pad) => self.local = Some(pad),
                    Err(e) => self.error = Some(e),
                }
            }
            if let Some(local) = &self.local {
                play(&local.pad, cfg.sonar.volume, cfg.sonar.tone, false);
            }
        }
    }

    pub fn tick(&mut self, cfg: &Config, session: Option<&Session>) {
        if session.is_none() {
            self.broadcast = false;
        }
        if session.is_some() || self.local.as_ref().is_some_and(|p| p.idle_for() > Duration::from_secs(3)) {
            self.local = None;
        }
        if let Some(e) = self.game.as_mut().and_then(game::Game::error) {
            self.game = None;
            self.error = Some(e);
        }
        if let Some(s) = &self.screen {
            for result in s.status.try_iter() {
                match result {
                    Ok(state) => self.monitor = state,
                    Err(e) => {
                        self.error = Some(e);
                        self.screen = None;
                        self.game = None;
                        self.broadcast = false;
                        return;
                    }
                }
            }
            let hit = self.contact.swap(false, Ordering::Relaxed) && cfg.sonar.auto_ping;
            let manual = self.pending.swap(false, Ordering::Relaxed);
            if hit && self.monitor.is_some()
                && !session.is_some_and(|s| s.shared.controls.deafened.load(Ordering::Relaxed))
                && let Some(game) = &mut self.game
            {
                game.hit(cfg.sonar, Instant::now());
            }
            if (hit || manual) && self.monitor.is_some() {
                self.emit(cfg, session, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calibration_survives_resolution_change_and_bounds() {
        let mut cfg = Settings { left: 5., top: 10., size: 25., ..Default::default() };
        assert_eq!(cfg.bounds(1920, 1080), (96, 108, 270));
        assert_eq!(cfg.bounds(2560, 1440), (128, 144, 360));
        cfg.left = 99.;
        cfg.top = 100.;
        assert_eq!(cfg.bounds(1920, 1080), (1650, 810, 270));
        cfg.size = f32::NAN;
        cfg.sanitize();
        assert_eq!(cfg.bounds(1920, 1080).2, 54);
    }
    #[test]
    fn preview_and_broadcast_are_separate() {
        let pad = Pad::new();
        let mut samples = [0.; 480];
        play(&pad, 40, 1, false);
        assert!(!pad.mix_tx(&mut samples, false));
        pad.mix_monitor(&mut samples, false);
        assert!(samples.iter().any(|v| v.abs() > 0.05));
        play(&pad, 40, 1, true);
        assert!(pad.mix_tx(&mut samples, false));
    }
}
