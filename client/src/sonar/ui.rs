use super::{
    display::Scope,
    media::{FPS, Frame, Source},
    scan::{N, Point, Sweep},
    *,
};
use crate::ui::{
    theme::{self, Palette},
    widgets,
};
use egui::{Color32, ColorImage, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Ui, Vec2, vec2};
use egui_phosphor::regular as ph;
use std::thread::JoinHandle;

enum Loaded {
    File(Arc<Source>, Settings),
    Frames(Settings, bool, Vec<Frame>),
}

#[derive(Default)]
pub(super) struct Lab {
    job: Option<JoinHandle<Result<Loaded, String>>>,
    file: Option<(Arc<Source>, TextureHandle)>,
    zoom: bool,
    fitted: Option<Settings>,
    replay: Option<Replay>,
    message: String,
}

struct Replay {
    start: Instant,
    frames: Vec<Frame>,
    demo: Option<Frame>,
    index: usize,
    sweep: Sweep,
    scope: Scope,
    texture: Option<TextureHandle>,
    echoes: Vec<(Point, f32)>,
    count: usize,
}

impl Replay {
    fn new(frames: Vec<Frame>, square: bool) -> Self {
        Self {
            start: Instant::now(),
            demo: frames.is_empty().then(|| media::demo_frame(0)),
            frames,
            index: 0,
            sweep: Sweep::default(),
            scope: Scope::new(N as u32, square),
            texture: None,
            echoes: vec![],
            count: 0,
        }
    }

    fn show(&mut self, ui: &mut Ui, cfg: Settings) -> bool {
        let elapsed = self.start.elapsed().as_secs_f32();
        let still = self.frames.len() <= 1;
        let end = if still { (cfg.period * FPS as f32 * 3.) as usize } else { self.frames.len() };
        let target = ((elapsed * FPS as f32) as usize).min(end - 1);
        let mut ping = false;
        while self.index <= target {
            let frame = if let Some(frame) = &mut self.demo {
                *frame = media::demo_frame(self.index);
                &*frame
            } else {
                &self.frames[if still { 0 } else { self.index }]
            };
            let t = self.index as f32 / FPS as f32;
            for hit in self.sweep.step(t / cfg.period, &frame.points) {
                self.count += 1;
                self.echoes.push((hit, t));
                ping |= elapsed - t < 0.15;
            }
            self.index += 1;
        }
        let time = elapsed.min((end - 1) as f32 / FPS as f32);
        let frame = self.demo.as_ref().unwrap_or_else(|| &self.frames[if still { 0 } else { target }]);
        let mut image = ColorImage::from_rgb([N, N], &frame.rgb);
        self.scope.draw(time / cfg.period, None, cfg.opacity);
        for (c, p) in image.pixels.iter_mut().zip(self.scope.pixels.chunks_exact(4)) {
            let blend = |a: u8, b: u8| a + (b as u16 * (255 - p[3] as u16) / 255) as u8;
            *c = Color32::from_rgb(blend(p[2], c.r()), blend(p[1], c.g()), blend(p[0], c.b()));
        }
        let tex = match &mut self.texture {
            Some(tex) => {
                tex.set(image, TextureOptions::LINEAR);
                tex
            }
            None => self.texture.insert(ui.ctx().load_texture("sonar_replay", image, TextureOptions::LINEAR)),
        };
        let side = ui.available_width().min(250.);
        let rect = ui.image((tex.id(), Vec2::splat(side))).rect;
        self.echoes.retain(|(_, t)| time - t < 0.65);
        for &(Point(x, y), t) in &self.echoes {
            let c = rect.center() + vec2(x, y) * side * 0.5;
            let f = (time - t) / 0.65;
            ui.painter().circle_stroke(
                c,
                5. + 12. * f,
                Stroke::new(2., Color32::from_rgba_unmultiplied(115, 255, 177, ((1. - f) * 255.) as u8)),
            );
        }
        ui.horizontal_wrapped(|ui| {
            let p = theme::pal(ui);
            icon(ui, ph::CROSSHAIR, p.muted, "Красные отметки");
            ui.small(frame.points.len().to_string());
            icon(ui, ph::PULSE, p.muted, "Пересечения с лучом");
            ui.small(self.count.to_string());
            icon(ui, ph::CLOCK, p.muted, "Время повтора");
            ui.small(format!("{time:.1} с"));
        });
        if target + 1 < end {
            ui.ctx().request_repaint_after(Duration::from_millis(32));
        }
        ping
    }
}

// Рамка всегда соответствует тому же прямоугольнику, который попадёт в детектор.
fn calibrate(ui: &mut Ui, tex: &TextureHandle, zoom: bool, cfg: &mut Settings) -> bool {
    let before = *cfg;
    let [w, h] = tex.size().map(|n| n as u32);
    let scale = if zoom { 0.45 } else { 1. };
    let size = vec2(w as f32, h as f32) * scale;
    let r = ui.add(
        egui::Image::new((tex.id(), size * (ui.available_width() / size.x).min(340. / size.y)))
            .uv(Rect::from_min_max(Pos2::ZERO, Pos2::new(scale, scale)))
            .sense(Sense::click_and_drag()),
    );
    let unit = r.rect.width() / size.x;
    let (x, y, n) = cfg.bounds(w, h);
    let rect = Rect::from_min_size(r.rect.min + vec2(x as f32, y as f32) * unit, Vec2::splat(n as f32 * unit));
    let painter = ui.painter_at(r.rect);
    let line = Stroke::new(1.5, Color32::from_rgb(89, 255, 171));
    painter.rect_stroke(rect, 0., line, egui::StrokeKind::Inside);
    if !cfg.square {
        painter.circle_stroke(rect.center(), rect.width() / 2., line);
    }
    painter.circle_filled(rect.right_bottom(), 5., line.color);
    painter.circle_filled(rect.center(), 2., line.color);
    if (r.dragged() || r.clicked())
        && let Some(pos) = r.interact_pointer_pos()
    {
        let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
        let id = r.id.with("resize");
        if r.drag_started() || r.clicked() {
            ui.data_mut(|d| d.insert_temp(id, origin.distance(rect.right_bottom()) <= 12.));
        }
        let cursor = (pos - r.rect.min) / unit;
        if ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false) {
            let center = vec2(x as f32, y as f32) + Vec2::splat(n as f32 * 0.5);
            let half = (cursor.x - center.x).max(cursor.y - center.y).clamp(h as f32 * 0.025, h as f32 * 0.325);
            cfg.size = 200. * half / h as f32;
            cfg.left = 100. * (center.x - half) / w as f32;
            cfg.top = 100. * (center.y - half) / h as f32;
        } else {
            cfg.left = 100. * (cursor.x - n as f32 * 0.5).clamp(0., (w - n) as f32) / w as f32;
            cfg.top = 100. * (cursor.y - n as f32 * 0.5).clamp(0., (h - n) as f32) / h as f32;
        }
        cfg.sanitize();
    }
    r.on_hover_text(format!(
        "{w} × {h} · X {x} · Y {y} · {n} px\nКлик по центру или перетаскивание угла рамки включает ручной режим"
    ));
    *cfg != before
}

impl Lab {
    fn show(&mut self, ui: &mut Ui, cfg: &mut Settings, p: &Palette) -> bool {
        if let Some(job) = &self.job {
            if job.is_finished() {
                let job = self.job.take().unwrap();
                match job.join().unwrap_or_else(|_| Err("Ошибка обработки файла".into())) {
                    Ok(Loaded::File(src, fitted)) => {
                        let (w, h) = src.image.dimensions();
                        if w.max(h) > ui.ctx().input(|i| i.max_texture_side) as u32 {
                            self.message = "Размер снимка превышает лимит видеокарты".into();
                            return false;
                        }
                        let tex = ui.ctx().load_texture(
                            "sonar_file",
                            ColorImage::from_rgb([w as usize, h as usize], src.image.as_raw()),
                            TextureOptions::LINEAR,
                        );
                        self.fitted = Some(fitted);
                        self.file = Some((src, tex));
                        self.zoom = true;
                    }
                    Ok(Loaded::Frames(settings, square, frames)) if *cfg == settings => {
                        self.replay = Some(Replay::new(frames, square))
                    }
                    Ok(_) => self.message = "Разметка изменилась. Повтори проверку".into(),
                    Err(e) => self.message = e,
                }
            } else {
                ui.spinner();
                ui.ctx().request_repaint_after(Duration::from_millis(80));
                return false;
            }
        }
        let mut open = false;
        let mut close = false;
        let mut run = false;
        ui.horizontal_wrapped(|ui| {
            if self.file.is_none() && action(ui, p, ph::FLASK, false, "Демо с двумя целями. Звук только у тебя")
            {
                self.message.clear();
                self.replay = Some(Replay::new(vec![], cfg.square));
            }
            open = action(ui, p, ph::FOLDER_OPEN, false, "Открыть скриншот или видео для локальной проверки");
            if self.file.is_some() {
                if action(ui, p, ph::MAGNIFYING_GLASS_PLUS, self.zoom, "Увеличить левый верхний угол")
                {
                    self.zoom = !self.zoom;
                }
                run = action(
                    ui,
                    p,
                    ph::PLAY,
                    false,
                    "Проверить отметки локально. Три оборота на фото или первые 15 секунд видео",
                );
                close = action(ui, p, ph::X, false, "Закрыть файл");
            }
            if self.replay.is_some() && action(ui, p, ph::STOP, false, "Убрать повтор") {
                self.replay = None;
            }
        });
        if close {
            *self = Self::default();
            return false;
        }
        if open
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("CS2", &["png", "jpg", "jpeg", "mp4", "mov", "webm", "mkv"])
                .pick_file()
        {
            self.message.clear();
            self.replay = None;
            let settings = *cfg;
            self.job = Some(std::thread::spawn(move || {
                let src = Source::load(path)?;
                let fitted = hud::fit(&src.image, settings);
                Ok(Loaded::File(Arc::new(src), fitted))
            }));
            ui.ctx().request_repaint();
            return false;
        }
        if !self.message.is_empty() {
            ui.colored_label(p.err_text, &self.message);
        }
        if let Some((source, tex)) = &self.file {
            let mut selected = *cfg;
            if cfg.auto_hud
                && let Some(fit) = self.fitted
            {
                selected.set_geometry(fit);
            }
            if calibrate(ui, tex, self.zoom, &mut selected) {
                cfg.set_geometry(selected);
                cfg.auto_hud = false;
            }
            if run {
                let src = source.clone();
                let settings = *cfg;
                self.message.clear();
                self.replay = None;
                self.job = Some(std::thread::spawn(move || {
                    src.frames(selected).map(|v| Loaded::Frames(settings, selected.square, v))
                }));
                ui.ctx().request_repaint();
            }
        }
        self.replay.as_mut().is_some_and(|r| r.show(ui, *cfg))
    }
}

fn icon(ui: &mut Ui, glyph: &str, color: Color32, tip: &str) {
    ui.label(egui::RichText::new(glyph).font(theme::icon_font(19.)).color(color)).on_hover_text(tip);
}

fn action(ui: &mut Ui, p: &Palette, glyph: &str, active: bool, tip: &str) -> bool {
    let tone = if active { widgets::Tone::Accent } else { widgets::Tone::Plain };
    widgets::square_button(ui, glyph, 28., tone, true, tip, p).clicked()
}

fn controls(ui: &mut Ui, p: &Palette, s: &mut Settings) {
    let mut opacity = s.opacity as f32;
    let mut volume = s.volume as f32;
    let mut row = |glyph: &str, tip: &str, value: &mut f32, min, max, step, unit: &str| {
        ui.horizontal(|ui| {
            icon(ui, glyph, p.muted, tip);
            widgets::value_slider(ui, p, value, min..=max, step, unit);
        })
        .response
        .on_hover_text(tip);
    };
    row(ph::TIMER, "Время одного оборота луча", &mut s.period, 1., 6., 0.1, " с");
    row(ph::SUN, "Яркость сетки и луча", &mut opacity, 10., 100., 1., " %");
    row(ph::SPEAKER_HIGH, "Громкость импульса", &mut volume, 0., 100., 1., " %");
    s.opacity = opacity.round() as u8;
    s.volume = volume.round() as u8;
    if !s.auto_hud {
        row(ph::ARROWS_HORIZONTAL, "Отступ от левого края окна", &mut s.left, 0., 100., 0.01, " %");
        row(ph::ARROWS_VERTICAL, "Отступ сверху", &mut s.top, 0., 100., 0.01, " %");
        row(ph::ARROWS_OUT, "Размер радара в процентах высоты окна", &mut s.size, 5., 65., 0.01, " %");
    }
}

impl Sonar {
    pub fn settings(&mut self, ui: &mut Ui, cfg: &mut Config, session: Option<&Session>, p: &Palette) {
        let s = &mut cfg.sonar;
        let initial = *s;
        s.sanitize();
        let mut on = self.screen.is_some();
        let mut manual = false;
        let mut preview = false;
        ui.spacing_mut().item_spacing = vec2(6., 6.);
        let (color, status) = match self.monitor {
            Some(pos) => {
                let (x, y, n) = pos.bounds;
                let mode = if !s.auto_hud {
                    "Ручная настройка"
                } else if pos.from_config {
                    "Настройки CS2"
                } else {
                    "Стандартный HUD, конфиг не найден"
                };
                (p.accent, format!("{mode} · X {x} · Y {y} · {n} px"))
            }
            None if on => (p.warn, "Ожидание видимого радара в активном окне CS2".into()),
            None => (p.muted, "РЛС проверяет контур в области радара активного окна CS2".into()),
        };
        ui.horizontal(|ui| {
            icon(ui, ph::TARGET, color, &status);
            ui.label("РЛС").on_hover_text(status);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::toggle(ui, &mut on, p) && on {
                    self.expanded = true;
                }
                let tint = if self.expanded { p.accent } else { p.muted };
                if widgets::icon_button(ui, ph::SLIDERS_HORIZONTAL, 28., tint, "Настройки РЛС и проверка").clicked() {
                    self.expanded = !self.expanded;
                }
                if on {
                    let tip = if self.broadcast { "Импульс в звонок" } else { "Локальный импульс" };
                    manual = widgets::icon_button(ui, ph::PULSE, 28., p.accent, tip).clicked();
                    let tip = "Передавать сигналы в звонок даже при выключенном микрофоне. Действует громкость саундпада.";
                    if session.is_some() && action(ui, p, ph::BROADCAST, self.broadcast, tip) {
                        self.broadcast = !self.broadcast;
                    }
                }
            });
        });
        if self.expanded {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if action(
                    ui,
                    p,
                    ph::MAGIC_WAND,
                    s.auto_hud,
                    "Автоматически определить положение и форму по настройкам CS2. Выключи для ручной подгонки.",
                ) {
                    s.auto_hud = !s.auto_hud;
                    if !s.auto_hud
                        && let Some(auto) = self.lab.fitted
                    {
                        s.set_geometry(auto);
                    }
                }
                if !s.auto_hud
                    && action(ui, p, if s.square { ph::SQUARE } else { ph::CIRCLE }, false, "Сменить форму радара")
                {
                    s.square = !s.square;
                }
                if action(
                    ui,
                    p,
                    ph::ARROW_COUNTER_CLOCKWISE,
                    false,
                    "Сбросить положение и включить автоопределение",
                ) {
                    s.set_geometry(Settings::default());
                    s.auto_hud = true;
                }
                let tip = "Автопинг по красным отметкам для игры с ботами. Сбросится при отключении РЛС. Не рекомендуется для ММ.";
                if on && action(ui, p, ph::SCAN, s.auto_ping, tip) {
                    s.auto_ping = !s.auto_ping;
                }
                #[cfg(target_os = "linux")]
                let tip = "Только автопинг в CS2. Создать постоянный виртуальный вход PipeWire voiceOn Sonar. Выбери его в игре перед включением открытого микрофона. Голос не подмешивается.";
                #[cfg(windows)]
                let tip = "Только автопинг в CS2 через отдельный VB-CABLE. Выбери CABLE Output в игре перед включением открытого микрофона. Голос не подмешивается.";
                if on && s.auto_ping && action(ui, p, ph::GAME_CONTROLLER, self.game.is_some(), tip) {
                    if self.game.take().is_none() {
                        self.error = None;
                        self.contact.store(false, Ordering::Relaxed);
                        match game::Game::start() {
                            Ok(g) => self.game = Some(g),
                            Err(err) => self.error = Some(err),
                        }
                    }
                }
                icon(ui, ph::KEYBOARD, p.muted, "Клавиша импульса действует только при активной CS2");
                egui::ComboBox::from_id_salt("sonar_key")
                    .width(59.)
                    .selected_text(if s.key == 0 { "—".to_string() } else { format!("F{}", s.key) })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut s.key, 0, "—").on_hover_text("Без клавиши");
                        for key in 1..=11 {
                            if !cfg.memepad.enabled || !cfg.memepad.slots.iter().any(|slot| slot.key == key) {
                                ui.selectable_value(&mut s.key, key, format!("F{key}"));
                            }
                        }
                    })
                    .response
                    .on_hover_text("Горячая клавиша импульса");
            });
            controls(ui, p, s);
            ui.horizontal_wrapped(|ui| {
                icon(ui, ph::WAVEFORM, p.muted, "Выбери звук и послушай его локально");
                for (id, glyph) in [
                    ph::NUMBER_CIRCLE_ZERO,
                    ph::NUMBER_CIRCLE_ONE,
                    ph::NUMBER_CIRCLE_TWO,
                    ph::NUMBER_CIRCLE_THREE,
                    ph::NUMBER_CIRCLE_FOUR,
                    ph::NUMBER_CIRCLE_FIVE,
                ]
                .iter()
                .enumerate()
                {
                    if action(ui, p, glyph, s.tone == id as u8, sound::NAMES[id]) {
                        s.tone = id as u8;
                        self.last_ping = None;
                        preview = true;
                    }
                }
            });
            ui.separator();
            preview |= self.lab.show(ui, s, p);
        }
        if !on || !s.auto_ping {
            self.game = None;
        }
        if !on {
            s.auto_ping = false;
            self.screen = None;
            self.monitor = None;
            self.broadcast = false;
        } else if self.screen.as_ref().is_none_or(|a| a.key != s.key) {
            self.start(ui.ctx(), *s);
        } else if initial != *s
            && let Some(screen) = &self.screen
        {
            let _ = screen.tx.send(*s);
        }
        if initial != *s {
            if (initial.left, initial.top, initial.size, initial.square, initial.period, initial.auto_hud)
                != (s.left, s.top, s.size, s.square, s.period, s.auto_hud)
            {
                self.lab.replay = None;
            }
            if let Err(e) = cfg.save() {
                self.error = Some(e);
            }
        }
        if preview || manual {
            self.emit(cfg, session, manual);
        }
        if let Some(e) = &self.error {
            ui.colored_label(p.danger, e);
        }
    }
}

#[test]
fn demo_renders_and_counts_both_contacts() {
    let ctx = egui::Context::default();
    let mut r = Replay::new(vec![], false);
    r.start -= Duration::from_secs(8);
    let mut out = ctx.run_ui(Default::default(), |ui| {
        r.show(ui, Settings::default());
    });
    out.textures_delta.clear();
    assert!(r.count >= 6);
    assert_eq!(r.demo.as_ref().unwrap().points.len(), 2);
}

#[test]
fn narrow_settings_and_defaults() {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let mut cfg: Config = toml::from_str("[sonar]\nvolume=50").unwrap();
    assert_eq!(cfg.sonar.tone, 1);
    assert!(cfg.sonar.auto_hud);
    assert_eq!(cfg.sonar.volume, 50);
    let mut sonar = Sonar { expanded: true, ..Default::default() };
    for auto in [true, false] {
        cfg.sonar.auto_hud = auto;
        cfg.sonar.left = 100.;
        cfg.sonar.volume = 100;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(226., 560.))),
                ..Default::default()
            },
            |ui| {
                sonar.settings(ui, &mut cfg, None, &theme::palette(true));
                assert!(ui.min_rect().width() <= 227., "{:?}", ui.min_rect());
            },
        );
        out.textures_delta.clear();
    }
}
