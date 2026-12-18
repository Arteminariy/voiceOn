//! Дровер саундпада и вспомогательный UI (диалог обрезки — отдельным шагом).

use std::sync::atomic::Ordering;

use eframe::egui::{self, Align, Align2, CornerRadius, Layout, Margin, Pos2, Rect, Response, RichText, Sense, Stroke, Ui, vec2};
use egui_phosphor::regular as ph;

use crate::config::Config;
use crate::session::Session;
use crate::soundpad::{PREVIEW_SLOT, SLOT_COUNT, Soundpad, TrimState, import};
use crate::ui::theme::{Palette, semibold};
use crate::ui::widgets::{self, Tone};

const SLOT_SIZE: f32 = 56.0;
const STOP_SIZE: f32 = 28.0;
/// Кнопки диалога обрезки.
const DLG_BTN: f32 = 32.0;

/// Действие по слоту, собранное за кадр (применяется после отрисовки кнопок).
enum Act {
    Play(usize),
    Import(usize),
    Replace(usize),
    Remove(usize),
}

/// Дровер над футером. `session: None` на экране входа — звуки играют только локально.
pub fn drawer(ui: &mut Ui, pad: &mut Soundpad, session: Option<&Session>, cfg: &mut Config, p: &Palette) {
    let deaf = session.map(|s| s.shared.controls.deafened.load(Ordering::Relaxed)).unwrap_or(false);

    ui.spacing_mut().item_spacing.y = 8.0;
    ui.horizontal(|ui| {
        ui.label(RichText::new("САУНДПАД").size(12.0).font(semibold(12.0)).color(p.muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // «Стоп» — только пока что-то играет; место под него держим, чтобы слайдер не прыгал.
            if pad.any_active(session.map(|s| s.shared.as_ref())) {
                if widgets::square_button(ui, ph::STOP, STOP_SIZE, Tone::Danger, true, "Остановить все звуки", p).clicked() {
                    pad.stop_all(session.map(|s| s.shared.as_ref()));
                }
            } else {
                ui.allocate_exact_size(vec2(STOP_SIZE, STOP_SIZE), Sense::hover());
            }
            let mut v = cfg.soundpad.volume;
            if widgets::volume_slider(ui, 120.0, &mut v, p) {
                cfg.soundpad.volume = v;
                if let Some(s) = session {
                    s.shared.pad.set_gain(v);
                }
                if let Some(l) = &pad.local {
                    l.pad.set_gain(v);
                }
                let _ = cfg.save();
            }
        });
    });

    let mut action: Option<Act> = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let first_empty = pad.slots.iter().position(|s| s.is_none());
        for i in 0..SLOT_COUNT {
            if pad.slots[i].is_some() {
                let active = match session {
                    Some(s) => s.shared.pad.slot_active(i),
                    None => pad.local.as_ref().is_some_and(|l| l.pad.slot_active(i)),
                };
                let resp = slot_button(ui, &pad.slots[i].as_ref().unwrap().name, i, active, deaf, p);
                if resp.clicked() {
                    action = Some(Act::Play(i));
                }
                resp.context_menu(|ui| {
                    if widgets::menu_item(ui, ph::SWAP, "Заменить…", p.text).clicked() {
                        action = Some(Act::Replace(i));
                        ui.close();
                    }
                    if widgets::menu_item(ui, ph::TRASH, "Удалить", p.err_text).clicked() {
                        action = Some(Act::Remove(i));
                        ui.close();
                    }
                });
            } else if first_empty == Some(i) {
                if plus_button(ui, p).clicked() {
                    action = Some(Act::Import(i));
                }
            }
        }
    });

    match action {
        Some(Act::Play(i)) => match session {
            Some(s) => pad.play(&s.shared, i, None),
            None => pad.play_local(cfg, i),
        },
        Some(Act::Import(i)) | Some(Act::Replace(i)) => start_import(pad, i),
        Some(Act::Remove(i)) => {
            if let Some(d) = import::sounds_dir() {
                pad.remove(cfg, &d, i);
            }
        }
        None => {}
    }
}

/// Квадратная кнопка загруженного слота: иконка, номер, акцентная заливка во время игры.
fn slot_button(ui: &mut Ui, name: &str, idx: usize, active: bool, deaf: bool, p: &Palette) -> Response {
    let sense = if deaf { Sense::hover() } else { Sense::click() };
    let (rect, resp) = ui.allocate_exact_size(vec2(SLOT_SIZE, SLOT_SIZE), sense);
    let fill = if deaf {
        p.surface.gamma_multiply(0.6)
    } else if active {
        p.accent
    } else if resp.hovered() {
        ui.visuals().widgets.hovered.weak_bg_fill
    } else {
        p.surface
    };
    ui.painter().rect_filled(rect, CornerRadius::same(12), fill);
    ui.painter().rect_stroke(rect, CornerRadius::same(12), Stroke::new(1.0, p.border_input), egui::StrokeKind::Inside);
    let fg = if deaf {
        p.dim
    } else if active {
        p.on_accent
    } else {
        p.text
    };
    ui.painter().text(rect.center() - vec2(0.0, 7.0), Align2::CENTER_CENTER, ph::MUSIC_NOTE, crate::ui::theme::icon_font(20.0), fg);
    ui.painter().text(
        rect.center() + vec2(0.0, 12.0),
        Align2::CENTER_CENTER,
        format!("{}", idx + 1),
        egui::FontId::proportional(10.0),
        fg,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(if deaf { egui::CursorIcon::NotAllowed } else { egui::CursorIcon::PointingHand });
    }
    let tip = if deaf { format!("{name}\nВключи звук, чтобы играть звуки") } else { name.to_string() };
    resp.on_hover_text(tip)
}

/// Пунктирный «плюс» на месте пустого слота.
fn plus_button(ui: &mut Ui, p: &Palette) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(SLOT_SIZE, SLOT_SIZE), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let stroke = Stroke::new(1.5, if resp.hovered() { p.muted } else { p.border_input });
    dashed_rect(ui.painter(), rect.shrink(1.0), stroke);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, ph::PLUS, crate::ui::theme::icon_font(20.0), p.muted);
    resp.on_hover_text("Добавить звук")
}

/// Пунктирная рамка (egui штриховку не умеет — рисуем сами).
fn dashed_rect(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
    let dash = |painter: &egui::Painter, a: Pos2, b: Pos2| {
        let v = b - a;
        let len = v.length();
        if len <= 0.0 {
            return;
        }
        let dir = v / len;
        let mut d = 0.0;
        while d < len {
            let e = (d + 4.0).min(len);
            painter.line_segment([a + dir * d, a + dir * e], stroke);
            d = e + 3.0;
        }
    };
    dash(painter, rect.left_top(), rect.right_top());
    dash(painter, rect.right_top(), rect.right_bottom());
    dash(painter, rect.right_bottom(), rect.left_bottom());
    dash(painter, rect.left_bottom(), rect.left_top());
}

/// Выбор файла и старт фонового декода; диалог обрезки подхватит `TrimState`.
fn start_import(pad: &mut Soundpad, slot: usize) {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Звуки", &["mp3", "wav", "ogg", "flac"])
        .pick_file()
    else {
        return;
    };
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("звук").to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let r = import::decode(&path).map(|source| {
            let peaks = import::peaks(&source, 512);
            (source, peaks)
        });
        let _ = tx.send(r);
    });
    pad.trim = Some(TrimState {
        source: Default::default(),
        cursor: 0.0,
        playing: false,
        peaks: Vec::new(),
        name,
        start: 0.0,
        end: 0.0,
        target_slot: slot,
        busy: true,
        error: None,
        rx: Some(rx),
    });
}

// ---------- диалог обрезки ----------

use crate::mixer::SAMPLE_RATE;

enum Dlg {
    None,
    Cancel,
    Preview,
    StopPreview,
    Add,
}

/// Модальный диалог обрезки: волна, ручки начала/конца, прослушивание, «Добавить».
/// При `deaf` (в звонке с выключенным звуком) прослушивание заблокировано.
pub fn trim_dialog(ctx: &egui::Context, pad: &mut Soundpad, cfg: &mut Config, deaf: bool) {
    let pos = pad.local.as_ref().and_then(|l| l.pad.monitor_position(PREVIEW_SLOT));
    let Some(trim) = &mut pad.trim else { return };

    if trim.playing {
        if let Some(pos) = pos {
            trim.cursor = (pos as f32 / SAMPLE_RATE as f32).clamp(trim.start, trim.end);
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        } else {
            trim.playing = false;
            trim.cursor = trim.start;
        }
    }

    // Ответ фонового декода.
    if let Some(rx) = &trim.rx
        && let Ok(r) = rx.try_recv()
    {
        trim.busy = false;
        match r {
            Ok((source, peaks)) => {
                let dur = source.len() as f32 / SAMPLE_RATE as f32;
                if dur < 0.1 {
                    trim.error = Some("слишком короткий файл — нужно хотя бы 0,1 с".into());
                } else {
                    trim.source = source.into();
                    trim.peaks = peaks;
                    trim.start = 0.0;
                    trim.end = dur.min(import::MAX_CLIP_SECS);
                }
            }
            Err(e) => trim.error = Some(e),
        }
        trim.rx = None;
    }

    let title = trim.name.clone();
    let mut action = Dlg::None;
    let p = crate::ui::theme::palette(ctx.theme() == egui::Theme::Dark);
    let compact = ctx.content_rect().height() < 310.0;
    let dialog = egui::Modal::new(egui::Id::unique("soundpad_trim"))
        .frame(
            egui::Frame::NONE
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border_input))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(if compact { 10 } else { 16 })),
        )
        .show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 52.0).clamp(235.0, 480.0));
            // После декодирования высота меняется. ScrollArea здесь ограничила бы
            // плеер размером предыдущего кадра с одной строкой «Загружаю…».
            ui.spacing_mut().item_spacing.y = if compact { 4.0 } else { 10.0 };
            ui.add(egui::Label::new(RichText::new(title).font(semibold(14.0)).color(p.text)).truncate());
            if trim.busy {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    ui.label(RichText::new("Загружаю…").color(p.muted));
                });
                return;
            }
            if trim.source.is_empty() {
                if let Some(e) = &trim.error {
                    ui.label(RichText::new(e).color(p.err_text));
                }
                ui.add_space(6.0);
                if widgets::square_button(ui, ph::X, DLG_BTN, Tone::Plain, true, "Закрыть", &p).clicked() {
                    action = Dlg::Cancel;
                }
                return;
            }
            let previous = (trim.start, trim.end, trim.cursor);
            waveform(ui, trim, &p, if compact { 64.0 } else { 106.0 });
            let dur = trim.source.len() as f32 / SAMPLE_RATE as f32;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                for (value, range, icon, tip) in [
                    (&mut trim.start, 0.0..=(previous.1 - 0.1).max(0.0), ph::ARROW_LINE_LEFT, "Начало"),
                    (&mut trim.end, (previous.0 + 0.1).min(dur)..=dur, ph::ARROW_LINE_RIGHT, "Конец"),
                ] {
                    ui.label(RichText::new(icon).font(crate::ui::theme::icon_font(16.0)).color(p.muted)).on_hover_text(tip);
                    ui.add(egui::DragValue::new(value).speed(0.05).range(range).fixed_decimals(2).suffix(" с"))
                        .on_hover_text(format!("{tip} · потяни или введи время в секундах"));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(fmt_time(trim.end - trim.start)).size(12.0).color(p.dim)).on_hover_text("Длина фрагмента");
                });
            });
            if trim.start != previous.0 {
                trim.cursor = trim.start;
            }
            trim.cursor = trim.cursor.clamp(trim.start, trim.end);
            if trim.playing && previous != (trim.start, trim.end, trim.cursor) {
                action = Dlg::Preview;
            }
            if let Some(e) = &trim.error {
                ui.add(egui::Label::new(RichText::new(e).size(12.0).color(p.err_text)).truncate()).on_hover_text(e);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (icon, tip) = if trim.playing { (ph::PAUSE, "Пауза") } else { (ph::PLAY, "Прослушать") };
                if widgets::square_button(ui, icon, DLG_BTN, Tone::Plain, !deaf, tip, &p).clicked() {
                    if trim.playing {
                        action = Dlg::StopPreview;
                    } else {
                        if trim.cursor >= trim.end { trim.cursor = trim.start; }
                        action = Dlg::Preview;
                    }
                }
                if widgets::square_button(ui, ph::STOP, DLG_BTN, Tone::Plain, true, "К началу фрагмента", &p).clicked() {
                    trim.cursor = trim.start;
                    action = Dlg::StopPreview;
                }
                ui.label(RichText::new(fmt_time(trim.cursor)).color(p.accent).size(14.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::square_button(ui, ph::CHECK, DLG_BTN, Tone::Accent, true, "Добавить", &p).clicked() {
                        action = Dlg::Add;
                    }
                    if widgets::square_button(ui, ph::X, DLG_BTN, Tone::Plain, true, "Отмена", &p).clicked() {
                        action = Dlg::Cancel;
                    }
                });
            });
        });

    match action {
        Dlg::Preview => {
            if !deaf {
                if pad.local.is_none() {
                    match super::preview::LocalPad::start(cfg.output_device.as_deref()) {
                        Ok(l) => pad.local = Some(l),
                        Err(e) => { trim.error = Some(e); return; }
                    }
                }
                let local = pad.local.as_ref().unwrap();
                local.pad.set_gain(cfg.soundpad.volume);
                local.pad.preview(PREVIEW_SLOT, trim.source.clone(),
                    (trim.cursor * SAMPLE_RATE as f32) as usize, (trim.end * SAMPLE_RATE as f32) as usize);
                trim.playing = true;
            }
        }
        Dlg::StopPreview => {
            trim.playing = false;
            pad.stop_preview();
        }
        Dlg::Add => {
            if let Some(dir) = import::sounds_dir() {
                let trim = pad.trim.as_ref().unwrap();
                let (slot, name) = (trim.target_slot, trim.name.clone());
                match pad.import_into(cfg, &dir, slot, name) {
                    Ok(()) => pad.close_trim(),
                    Err(e) => {
                        if let Some(trim) = &mut pad.trim {
                            trim.error = Some(e);
                        }
                    }
                }
            }
        }
        Dlg::Cancel => pad.close_trim(),
        Dlg::None => {}
    }
    if dialog.should_close() {
        pad.close_trim();
    }
}

/// Полоса волны с ручками начала и конца выбранного куска.
fn waveform(ui: &mut Ui, trim: &mut TrimState, p: &Palette, height: f32) {
    let dur = trim.source.len() as f32 / SAMPLE_RATE as f32;
    let (area, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
    let rect = Rect::from_min_max(area.min + vec2(7.0, 0.0), area.max - vec2(7.0, 22.0));
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(8), p.surface);

    // Волна.
    let n = trim.peaks.len();
    if n > 0 {
        let yc = rect.center().y;
        for (i, &(lo, hi)) in trim.peaks.iter().enumerate() {
            let x = rect.left() + rect.width() * (i as f32 + 0.5) / n as f32;
            let h = ((hi - lo) / 2.0).max(0.003) * (rect.height() - 10.0) / 2.0;
            painter.line_segment([Pos2::new(x, yc - h), Pos2::new(x, yc + h)], Stroke::new(1.0, p.muted));
        }
    }

    // Выделение выбранного куска.
    let x0 = rect.left() + rect.width() * (trim.start / dur).clamp(0.0, 1.0);
    let x1 = rect.left() + rect.width() * (trim.end / dur).clamp(0.0, 1.0);
    painter.rect_filled(
        Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x1, rect.bottom())),
        CornerRadius::same(4),
        p.accent.gamma_multiply(0.25),
    );

    // Отдельная нижняя дорожка доступна даже при узком выделении.
    let x = rect.left() + rect.width() * trim.cursor / dur;
    let y = area.bottom() - 10.0;
    painter.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(4.0, p.track));
    painter.line_segment([Pos2::new(x0, y), Pos2::new(x, y)], Stroke::new(4.0, p.accent));
    painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, y)], Stroke::new(2.0, p.accent));
    painter.circle_filled(Pos2::new(x, y), 6.0, p.accent);
    for (edge, dir, id) in [(x0, -1.0, "trim_start"), (x1, 1.0, "trim_end")] {
        let handle = Rect::from_two_pos(Pos2::new(edge, rect.top()), Pos2::new(edge + dir * 7.0, rect.bottom()));
        let r = ui.interact(handle, ui.scope_id().with(id), Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        painter.rect_filled(handle, 2, if r.hovered() || r.dragged() { p.accent } else { p.text });
        if r.dragged() {
            let delta = r.drag_delta().x / rect.width() * dur;
            if dir < 0.0 {
                trim.start = (trim.start + delta).clamp(0.0, (trim.end - 0.1).max(0.0));
            } else {
                trim.end = (trim.end + delta).clamp((trim.start + 0.1).min(dur), dur);
            }
        }
    }
    if (resp.clicked() || resp.dragged()) && let Some(pt) = resp.interact_pointer_pos() {
        trim.cursor = ((pt.x - rect.left()) / rect.width() * dur).clamp(trim.start, trim.end);
    }
}

fn fmt_time(sec: f32) -> String {
    let ticks = (sec * 10.0).round() as u32;
    format!("{}:{:02}.{}", ticks / 600, ticks / 10 % 60, ticks % 10)
}


#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, RawInput};

    #[test]
    fn click_and_drag_scrub_independently_of_trim_handles() {
        let ctx = egui::Context::default();
        let mut trim = TrimState {
            source: std::sync::Arc::new(vec![0.0; SAMPLE_RATE as usize * 10]),
            peaks: vec![], name: String::new(), cursor: 0.0, playing: false,
            start: 0.0, end: 10.0, target_slot: 0, busy: false, error: None, rx: None,
        };
        let mut frame = |events: Vec<Event>| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(314.0, 130.0))),
                events, ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                waveform(ui, &mut trim, &crate::ui::theme::palette(true), 106.0);
            }).textures_delta.clear();
            (trim.start, trim.cursor, trim.end)
        };
        let button = |pos, pressed| Event::PointerButton {
            pos, button: PointerButton::Primary, pressed, modifiers: Default::default(),
        };
        frame(vec![]);
        let middle = Pos2::new(157.0, 40.0);
        frame(vec![Event::PointerMoved(middle), button(middle, true)]);
        assert_eq!(frame(vec![button(middle, false)]), (0.0, 5.0, 10.0));
        let knob = Pos2::new(157.0, 96.0);
        let right = Pos2::new(232.0, 96.0);
        frame(vec![Event::PointerMoved(knob), button(knob, true)]);
        assert_eq!(frame(vec![Event::PointerMoved(right)]), (0.0, 7.5, 10.0));
        frame(vec![button(right, false)]);
        let handle = Pos2::new(3.0, 20.0);
        frame(vec![Event::PointerMoved(handle), button(handle, true)]);
        assert_eq!(frame(vec![Event::PointerMoved(handle + vec2(30.0, 0.0))]), (1.0, 7.5, 10.0));
    }
}

#[cfg(test)]
mod dialog_tests {
    use super::*;
    use egui::{RawInput, Shape};

    #[test]
    fn player_grows_after_decode_and_keeps_seek_and_actions_visible() {
        for size in [vec2(380.0, 560.0), vec2(300.0, 220.0)] {
            let ctx = egui::Context::default();
            crate::ui::theme::install(&ctx);
            let mut cfg = Config::default();
            let mut pad = Soundpad::default();
            let (tx, rx) = std::sync::mpsc::channel();
            pad.trim = Some(TrimState {
                source: Default::default(), peaks: vec![], name: "camera-shutter.wav".into(),
                start: 0.0, end: 0.0, cursor: 0.0, playing: false, target_slot: 0,
                busy: true, error: None, rx: Some(rx),
            });
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let mut frame = || {
                let input = RawInput { screen_rect: Some(screen), ..Default::default() };
                let mut out = ctx.run_ui(input, |ui| trim_dialog(ui.ctx(), &mut pad, &mut cfg, false));
                out.textures_delta.clear();
                out.shapes
            };
            for _ in 0..4 { frame(); }
            tx.send(Ok((vec![0.1; 16_320], vec![(-0.2, 0.2); 128]))).unwrap();
            for _ in 0..4 { frame(); }
            let shapes = frame();
            for glyph in [ph::PLAY, ph::STOP, ph::CHECK, ph::X] {
                assert!(shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
                    if t.galley.text() == glyph && screen.intersect(s.clip_rect).contains(t.pos))),
                    "hidden control {glyph} at {size:?}");
            }
            assert!(shapes.iter().any(|s| matches!(&s.shape, Shape::Circle(c)
                if c.radius == 6.0 && screen.intersect(s.clip_rect).contains(c.center))),
                "hidden seek knob at {size:?}");
        }
    }
}
