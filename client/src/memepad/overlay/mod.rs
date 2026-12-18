//! Отдельное окно ОС без фокуса и области ввода. Живёт независимо от UI и трея.
#[cfg(target_os = "linux")]
#[path = "x11.rs"]
mod platform;
#[cfg(windows)]
#[path = "win.rs"]
mod platform;

use super::media;
use crate::config::MemeStyle;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Bounds = (i32, i32, u32, u32);

// Обход от верхних окон к нижним. При одинаковом приоритете оставляем первое.
#[derive(Default)]
struct FullscreenTarget {
    bounds: Option<Bounds>,
    priority: (bool, bool),
}

impl FullscreenTarget {
    fn consider(&mut self, bounds: Bounds, cs2: bool, active: bool) {
        let priority = (cs2, active);
        if self.bounds.is_none() || priority > self.priority {
            self.bounds = Some(bounds);
            self.priority = priority;
        }
    }
}

fn is_cs2(name: &str) -> bool {
    let name = name.trim();
    ["Counter-Strike 2", "cs2", "cs2.exe", "steam_app_730"]
        .iter()
        .any(|id| name.eq_ignore_ascii_case(id))
}

#[test]
fn fullscreen_cs2_beats_active_fullscreen_and_stack_order_breaks_ties() {
    let left = (-1920, 0, 1920, 1080);
    let right = (0, 0, 2560, 1440);
    let mut target = FullscreenTarget::default();
    assert_eq!(target.bounds, None);
    target.consider(left, false, false);
    target.consider(right, false, false);
    assert_eq!(target.bounds, Some(left));
    target.consider(right, false, true);
    assert_eq!(target.bounds, Some(right));
    target.consider(left, is_cs2("Counter-Strike 2"), false);
    target.consider(right, is_cs2("Counter-Strike 2 - YouTube"), true);
    assert_eq!(target.bounds, Some(left));
}

pub struct Handle(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);
impl Drop for Handle {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        if let Some(t) = self.1.take() {
            let _ = t.join();
        }
    }
}

pub fn show(bytes: Arc<Vec<u8>>, style: MemeStyle) -> Handle {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::spawn(move || {
        if let Err(e) = run(bytes, style, &flag) {
            crate::log::info(&format!("Мемпад: {e}"));
        }
    });
    Handle(stop, None)
}

fn run(bytes: Arc<Vec<u8>>, s: MemeStyle, stop: &AtomicBool) -> Result<()> {
    let frames = media::decode(&bytes)?;
    let (mut window, (left, top, sw, sh)) = platform::Window::new()?;
    let (w, h) = frames[0].0.dimensions();
    let scale = (sw as f32 / w as f32).min(sh as f32 / h as f32) * s.size.clamp(10, 100) as f32 / 100.0;
    let pos = if s.position == 5 { crate::net::random_u32() % 5 } else { s.position as u32 };
    let total = frames.iter().map(|(_, ms)| ms).sum::<u32>();
    let duration = s.tenths.clamp(1, 50) as u32 * 100;
    let mut start = Instant::now();
    let mut previous = None;
    loop {
        let ms = start.elapsed().as_millis() as u32;
        if stop.load(Ordering::Relaxed) || ms >= duration {
            break;
        }
        let mut t = ms % total;
        let index = frames
            .iter()
            .position(|(_, delay)| {
                if t < *delay {
                    true
                } else {
                    t -= delay;
                    false
                }
            })
            .unwrap_or(0);
        let progress = (ms as f32 / 250.0).min(1.0);
        let zoom = if s.effect == 2 { 0.6 + 0.4 * progress } else { 1.0 };
        let alpha = if s.effect == 1 { progress.min((duration - ms) as f32 / 200.0) } else { 1.0 };
        let shake = if s.effect == 3 { ((ms / 45) % 3) as i32 * 8 - 8 } else { 0 };
        let width = ((w as f32 * scale * zoom).round() as u32).clamp(1, sw);
        let height = ((h as f32 * scale * zoom).round() as u32).clamp(1, sh);
        let opacity = (alpha * s.opacity.clamp(10, 100) as f32 * 2.55).round() as u8;
        let key = (index, width, height, opacity, shake);
        if previous != Some(key) {
            let dx = (sw - width) as i32;
            let dy = (sh - height) as i32;
            let (x, y) = match pos {
                1 => (0, 0),
                2 => (dx, 0),
                3 => (0, dy),
                4 => (dx, dy),
                _ => (dx / 2, dy / 2),
            };
            let mut pixels =
                image::imageops::resize(&frames[index].0, width, height, image::imageops::FilterType::Nearest)
                    .into_raw();
            // Оба бэкенда принимают BGRA с предумноженной альфой.
            for p in pixels.chunks_exact_mut(4) {
                let a = p[3] as u32 * opacity as u32 / 255;
                p.swap(0, 2);
                for c in &mut p[..3] {
                    *c = (*c as u32 * a / 255) as u8;
                }
                p[3] = a as u8;
            }
            if stop.load(Ordering::Relaxed)
                || (previous.is_some() && start.elapsed().as_millis() >= duration as u128)
            {
                break;
            }
            window.draw((left + x + shake, top + y - shake, width, height), &pixels)?;
            if previous.is_none() {
                start = Instant::now();
            }
            previous = Some(key);
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    Ok(())
}

/// Регистрируем только явно назначенные клавиши и только на время звонка.
pub fn hotkeys(keys: [u8; 5], notify: impl Fn(usize) + Send + 'static) -> Handle {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::spawn(move || {
        if let Err(e) = platform::keys(keys, &flag, notify) {
            crate::log::info(&format!("Мемпад: {e}"));
        }
    });
    Handle(stop, Some(thread))
}
