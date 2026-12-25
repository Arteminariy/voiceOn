use super::{
    Settings,
    scan::{Point, Sweep},
    visible::{Frame, Radar},
};
use crate::memepad::overlay;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

/// Сетка и полярные координаты постоянны, пересчитываем только при изменении размера.
struct Cell {
    phase: u8,
    base: u8,
    radius: u8,
}
pub(super) struct Scope {
    cells: Vec<Cell>,
    pub pixels: Vec<u8>,
}
impl Scope {
    pub fn new(size: u32, square: bool) -> Self {
        let n = size as f32;
        let mut cells = Vec::with_capacity((size * size) as usize);
        for i in 0..size * size {
            let x = (2. * (i % size) as f32 + 1.) / n - 1.;
            let y = (2. * (i / size) as f32 + 1.) / n - 1.;
            let r = x.hypot(y);
            let edge = if square { x.abs().max(y.abs()) } else { r };
            let phase = Point(x, y).angle().rem_euclid(1.);
            let marks = if (phase * 12.).round() == (phase * 60.).round() / 5. { 0.067 } else { 0.032 };
            let tick = r > 1. - marks && r <= 1. && ((phase * 60.).round() - phase * 60.).abs() * n < 25.;
            let base = if edge > 1. {
                0
            } else if (1. - edge) * n < 3. || tick {
                200
            } else if ((r * 4.).round() - r * 4.).abs() * n < 4.2 || x.abs().min(y.abs()) * n < 1. {
                86
            } else if (x.abs() - y.abs()).abs() * n < 1.2 {
                45
            } else {
                18
            };
            cells.push(Cell { phase: (phase * 256.) as u8, base, radius: (r * 178.) as u8 });
        }
        Self { cells, pixels: vec![0; (size * size * 4) as usize] }
    }

    /// Предумноженный BGRA для X11 и Win32.
    pub fn draw(&mut self, turn: f32, pulse: Option<f32>, opacity: u8) {
        let angle = (turn.fract() * 256.) as u8;
        let ring = pulse.filter(|&s| s < 0.7).map(|s| (s * 255.) as u8);
        for (c, p) in self.cells.iter().zip(self.pixels.chunks_exact_mut(4)) {
            if c.base == 0 {
                continue;
            }
            let age = angle.wrapping_sub(c.phase);
            let glow = match age {
                0 => 214,
                1..=49 => ((50 - age) as u16 * (50 - age) as u16 / 21) as u8,
                _ => 0,
            };
            let flash = if ring.is_some_and(|r| r.abs_diff(c.radius) < 3) { 160 } else { 0 };
            let a = (c.base.max(glow).max(flash) as u16 * opacity as u16 / 100) as u8;
            let g = if c.base == 18 && glow == 0 && flash == 0 { a / 3 } else { a };
            p.copy_from_slice(&[g / 2, g, g / 6, a]);
        }
    }
}

#[derive(PartialEq, Copy, Clone, Debug)]
pub(super) struct Placement {
    pub bounds: (u32, u32, u32),
    pub from_config: bool,
}

pub(super) struct Screen {
    pub tx: mpsc::Sender<Settings>,
    pub flash: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub status: mpsc::Receiver<Result<Option<Placement>, String>>,
    pub key: u8,
}

impl Screen {
    pub fn start(
        mut settings: Settings,
        ctx: eframe::egui::Context,
        notify: impl Fn(usize) + Clone + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let (report, status) = mpsc::channel();
        let flash = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let trigger = flash.clone();
        let key = settings.key;

        std::thread::spawn(move || {
            let mut run = || -> Result<(), Box<dyn std::error::Error>> {
                let (mut window, _) = overlay::Window::new()?;
                let mut last = None;
                let mut scope = Scope::new(0, false);
                let mut pulse = None;
                let mut turn = 0.;
                let mut previous = Instant::now();
                let mut refresh = previous;
                let mut hud = None;
                let mut listener = None;
                let mut status = None;
                let mut next_capture = previous;
                let mut visible = None;
                let mut sweep = Sweep::default();
                let mut last_window = None;
                loop {
                    let now = Instant::now();
                    let active = window.active_cs2().filter(|&((_, _, w, h), _)| w >= 320 && h >= 200);
                    let mut placement = None;
                    let mut hit = false;
                    if active != last_window {
                        next_capture = now;
                        visible = None;
                        sweep = Sweep::default();
                        last_window = active;
                    }
                    if let Some(((left, top, w, h), game)) = active {
                        if settings.auto_hud && now >= refresh {
                            hud = super::hud::Hud::read();
                            refresh = now + Duration::from_secs(3);
                        }
                        turn += (now - previous).as_secs_f32() / settings.period;
                        if now >= next_capture {
                            let current = if settings.auto_hud {
                                hud.unwrap_or_default().apply(settings, w, h)
                            } else {
                                settings
                            };
                            let expected = Radar::predicted(current, w, h);
                            let rect = expected.capture(w, h);
                            let prior = visible;
                            visible = None;
                            if let Some(bytes) = window.radar_pixels(game, rect) {
                                let frame = Frame { rect, bgra: &bytes };
                                visible = expected.locate(settings.auto_hud, |x, y| frame.pixel(x, y));
                                if prior != visible {
                                    sweep = Sweep::default();
                                }
                                if let Some(radar) = visible
                                    && settings.auto_ping
                                {
                                    hit = sweep.live_hit(turn, &frame.contacts(radar));
                                }
                            }
                            let ms = if visible.is_none() {
                                125
                            } else if settings.auto_ping {
                                50
                            } else {
                                100
                            };
                            next_capture = now + Duration::from_millis(ms);
                        }
                        if let Some(radar) = visible {
                            let (x, y, n) = radar.bounds;
                            if last != Some((n, radar.square)) {
                                scope = Scope::new(n, radar.square);
                                last = Some((n, radar.square));
                            }
                            if trigger.swap(false, std::sync::atomic::Ordering::Relaxed) {
                                pulse = Some(now);
                            }
                            scope.draw(turn, pulse.map(|t| (now - t).as_secs_f32()), settings.opacity);
                            if window.active_cs2() == active {
                                window.draw((left + x as i32, top + y as i32, n, n), &scope.pixels)?;
                                if listener.is_none() && key > 0 {
                                    listener = Some(overlay::hotkeys([key, 0, 0, 0, 0], notify.clone()));
                                }
                                placement = Some(Placement {
                                    bounds: radar.bounds,
                                    from_config: settings.auto_hud && hud.is_some(),
                                });
                            }
                        }
                    }
                    if placement.is_none() && status.is_some() {
                        window.hide()?;
                        listener = None;
                        pulse = None;
                        refresh = now;
                        sweep = Sweep::default();
                    }
                    if status != placement {
                        report.send(Ok(placement))?;
                        ctx.request_repaint();
                        status = placement;
                    }
                    if hit && placement.is_some() {
                        notify(1);
                    }
                    previous = now;
                    let delay = Duration::from_millis(if visible.is_some() { 33 } else { 100 })
                        .saturating_sub(now.elapsed());
                    match rx.recv_timeout(delay) {
                        Ok(next) => {
                            settings = rx.try_iter().last().unwrap_or(next);
                            next_capture = Instant::now();
                            sweep = Sweep::default();
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
                Ok(())
            };
            if let Err(e) = run() {
                let _ = report.send(Err(e.to_string()));
                ctx.request_repaint();
            }
        });
        Self { tx, flash, status, key }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sweep_moves_inside_alpha_mask() {
        let mut scope = Scope::new(240, false);
        scope.draw(0., None, 75);
        let before = scope.pixels.clone();
        assert_eq!(&before[0..4], &[0; 4]);
        scope.draw(0.25, Some(0.2), 75);
        assert_ne!(before, scope.pixels);
        assert!(scope.pixels.chunks_exact(4).all(|p| p[..3].iter().all(|&v| v <= p[3])));
    }

    #[test]
    #[ignore = "Нужен виртуальный дисплей"]
    fn waits_without_game_and_closes() {
        let screen = Screen::start(Settings::default(), Default::default(), |_| {});
        assert_eq!(screen.status.recv_timeout(Duration::from_millis(300)), Err(mpsc::RecvTimeoutError::Timeout));
        drop(screen.tx);
        assert_eq!(screen.status.recv_timeout(Duration::from_secs(2)), Err(mpsc::RecvTimeoutError::Disconnected));
    }
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "Изолированный KWin с XWayland"]
fn follows_cs2_only() -> Result<(), Box<dyn std::error::Error>> {
    use x11rb::{connection::Connection, protocol::xproto::*, wrapper::ConnectionExt as _};
    let (c, idx) = x11rb::connect(None)?;
    let root = c.setup().roots[idx].root;
    let (ping, signals) = mpsc::channel();
    let mut settings =
        Settings { auto_hud: false, square: true, size: 25., left: 5., top: 5., ..Default::default() };
    let screen = self::Screen::start(settings, Default::default(), move |_| {
        let _ = ping.send(());
    });
    let create = |class: &[u8]| -> Result<u32, Box<dyn std::error::Error>> {
        let id = c.generate_id()?;
        c.create_window(0, id, root, 70, 100, 640, 480, 0, WindowClass::INPUT_OUTPUT, 0, &CreateWindowAux::new())?
            .check()?;
        c.change_property8(PropMode::REPLACE, id, AtomEnum::WM_CLASS, AtomEnum::STRING, class)?.check()?;
        c.map_window(id)?.check()?;
        Ok(id)
    };
    let wait = |phase:&str|screen.status.recv_timeout(Duration::from_secs(3)).expect(phase).unwrap();
    let game = create(b"cs2\0steam_app_730\0")?;
    let gc = c.generate_id()?;
    c.create_gc(gc, game, &CreateGCAux::new())?.check()?;
    let rect = |x, y, width, height, color| -> Result<(), Box<dyn std::error::Error>> {
        c.change_gc(gc, &ChangeGCAux::new().foreground(color))?;
        c.poly_fill_rectangle(game, gc, &[Rectangle { x, y, width, height }])?.check()?;
        Ok(())
    };
    // Подождать первое отображение перед отрисовкой фона.
    for _ in 0..50 {
        if c.get_window_attributes(game)?.reply()?.map_state==MapState::VIEWABLE {break;}
        std::thread::sleep(Duration::from_millis(20));
    }
    rect(0, 0, 640, 480, 0xaaaaaa_u32)?;
    assert_eq!(screen.status.recv_timeout(Duration::from_millis(350)), Err(mpsc::RecvTimeoutError::Timeout));
    rect(32, 24, 120, 120, 0x303030_u32)?;
    assert_eq!(wait("первый показ").unwrap().bounds.2, 120);
    rect(87, 58, 6, 6, 0xff1212_u32)?;
    assert!(signals.recv_timeout(Duration::from_millis(300)).is_err());
    settings.auto_ping = true;
    screen.tx.send(settings)?;
    signals.recv_timeout(Duration::from_secs(2))?;
    rect(0, 0, 640, 480, 0xaaaaaa_u32)?;
    assert!(wait("меню").is_none());
    c.configure_window(game, &ConfigureWindowAux::new().height(600u32))?.check()?;
    std::thread::sleep(Duration::from_millis(200));
    rect(0, 0, 640, 600, 0xaaaaaa_u32)?;
    rect(32, 30, 150, 150, 0x303030_u32)?;
    assert_eq!(wait("изменение размера").unwrap().bounds.2, 150);
    let other = create(b"other\0other\0")?;
    assert!(wait("другое окно").is_none());
    c.unmap_window(other)?.check()?;
    assert!(wait("восстановление").is_some());
    c.unmap_window(game)?.check()?;
    assert!(wait("скрытие").is_none());
    Ok(())
}
