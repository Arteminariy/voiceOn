//! Отдельное окно ОС без фокуса и области ввода. Живёт независимо от UI и трея.
#[cfg(target_os = "linux")]
#[path = "x11.rs"]
mod platform;
#[cfg(windows)]
#[path = "win.rs"]
mod platform;

use super::{media, sound};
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
pub(crate) use platform::Window;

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
    ["Counter-Strike 2", "cs2", "cs2.exe", "steam_app_730"].iter().any(|id| name.eq_ignore_ascii_case(id))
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

pub struct Handle(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>, Option<sound::Output>);
impl Drop for Handle {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        if let Some(out) = &self.2 {
            out.pad.stop_slot(out.channel);
        }
        if let Some(t) = self.1.take() {
            let _ = t.join();
        }
    }
}

pub fn show(bytes: Arc<Vec<u8>>, style: MemeStyle, output: Option<sound::Output>) -> Handle {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let audio = output.clone();
    std::thread::spawn(move || {
        if let Err(e) = run(bytes, style, &flag, audio) {
            crate::log::info(&format!("Мемпад: {e}"));
        }
    });
    Handle(stop, None, output)
}

// Масштабирование ближайшим соседом и предумножение BGRA за один проход.
// Переиспользуем буфер экрана и копируем повторяющиеся строки.
fn render(image: &image::RgbaImage, width: u32, height: u32, opacity: u8, pixels: &mut Vec<u8>) {
    let stride = width as usize * 4;
    pixels.resize(stride * height as usize, 0);
    let columns: Vec<_> = (0..width).map(|x| ((2 * x + 1) * image.width() / (2 * width)) as usize * 4).collect();
    let mut previous = None;
    for y in 0..height {
        let row = (2 * y + 1) * image.height() / (2 * height);
        let start = y as usize * stride;
        if previous == Some(row) {
            pixels.copy_within(start - stride..start, start);
            continue;
        }
        previous = Some(row);
        let src = &image.as_raw()[row as usize * image.width() as usize * 4..];
        for (dst, &x) in pixels[start..start + stride].chunks_exact_mut(4).zip(&columns) {
            let a = src[x + 3] as u32 * opacity as u32 / 255;
            let channel = |value: u8| (value as u32 * a / 255) as u8;
            dst.copy_from_slice(&[channel(src[x + 2]), channel(src[x + 1]), channel(src[x]), a as u8]);
        }
    }
}

#[test]
fn scaled_pixels_are_premultiplied_bgra() {
    let frame = image::RgbaImage::from_raw(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 128]).unwrap();
    let mut pixels = vec![];
    render(&frame, 4, 2, 128, &mut pixels);
    assert_eq!(pixels, [0, 0, 128, 128, 0, 0, 128, 128, 64, 0, 0, 64, 64, 0, 0, 64].repeat(2));
}

fn run(bytes: Arc<Vec<u8>>, s: MemeStyle, stop: &AtomicBool, output: Option<sound::Output>) -> Result<()> {
    let (visual, pcm) = sound::split(&bytes)?;
    let mut player = media::Player::new(visual)?;
    let (mut window, (left, top, sw, sh)) = platform::Window::new()?;
    let (w, h) = player.image.dimensions();
    let scale = (sw as f32 / w as f32).min(sh as f32 / h as f32) * s.size.clamp(10, 100) as f32 / 100.0;
    let pos = if s.position == 5 { crate::net::random_u32() % 5 } else { s.position as u32 };
    let duration = s.tenths.clamp(1, media::MAX_TENTHS) as u32 * 100;
    let mut start = Instant::now();
    let mut previous = None;
    let mut pixels = Vec::new();
    loop {
        let ms = start.elapsed().as_millis() as u32;
        if stop.load(Ordering::Relaxed) || ms >= duration {
            break;
        }
        while ms >= player.until {
            if stop.load(Ordering::Relaxed) || start.elapsed().as_millis() >= duration as u128 {
                return Ok(());
            }
            player.advance(true)?;
        }
        let progress = (ms as f32 / 250.0).min(1.0);
        let zoom = if s.effect == 2 { 0.6 + 0.4 * progress } else { 1.0 };
        let alpha = if s.effect == 1 { progress.min((duration - ms) as f32 / 200.0) } else { 1.0 };
        let shake = if s.effect == 3 { ((ms / 45) % 3) as i32 * 8 - 8 } else { 0 };
        let width = ((w as f32 * scale * zoom).round() as u32).clamp(1, sw);
        let height = ((h as f32 * scale * zoom).round() as u32).clamp(1, sh);
        let opacity = (alpha * s.opacity.clamp(10, 100) as f32 * 2.55).round() as u8;
        let key = (player.until, width, height, opacity, shake);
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
            render(&player.image, width, height, opacity, &mut pixels);
            if stop.load(Ordering::Relaxed)
                || (previous.is_some() && start.elapsed().as_millis() >= duration as u128)
            {
                break;
            }
            window.draw((left + x + shake, top + y - shake, width, height), &pixels)?;
            if previous.is_none() {
                start = Instant::now();
                if let Some(out) = &output
                    && !stop.load(Ordering::Relaxed)
                {
                    out.play(pcm, s.tenths);
                }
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
    Handle(stop, Some(thread), None)
}

#[test]
#[ignore = "Нужен виртуальный дисплей"]
fn preview_starts_monitor_with_first_frame_and_stops_on_close() {
    let mut image = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(32, 32).write_to(&mut image, image::ImageFormat::Png).unwrap();
    let data = sound::pack(image.get_ref(), &[0.25; 4800]);
    let pad = Arc::new(voiceon_core::pad::Pad::new());
    let output = sound::Output { pad: pad.clone(), channel: sound::PREVIEW, gain: 1.0 };
    let handle = show(Arc::new(data), MemeStyle { size: 10, ..Default::default() }, Some(output));
    let now = Instant::now();
    while !pad.any_active() && now.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(pad.slot_active(sound::PREVIEW));
    assert!(!pad.mix_tx(&mut [0.0; 480], false));
    drop(handle);
    assert!(!pad.any_active());
}
