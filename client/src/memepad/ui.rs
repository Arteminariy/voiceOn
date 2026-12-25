use super::*;
use crate::ui::{
    theme::{self, Palette},
    widgets::{self, Tone},
};
use eframe::egui::{Align, Layout, RichText, Ui, vec2};
use egui_phosphor::regular as ph;

fn icon(ui: &mut Ui, glyph: &str, tip: &str, p: &Palette) {
    ui.label(RichText::new(glyph).font(theme::icon_font(18.0)).color(p.muted)).on_hover_text(tip);
}

fn slider(ui: &mut Ui, p: &Palette, value: &mut f32, range: std::ops::RangeInclusive<f32>, step: f32, unit: &str) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width() - 78.0, 24.0), egui::Sense::click_and_drag());
    let track = rect.shrink2(vec2(7.0, 10.0));
    if (response.clicked() || response.dragged() || response.is_pointer_button_down_on())
        && let Some(point) = response.interact_pointer_pos()
    {
        let v = egui::remap_clamp(point.x, track.x_range(), range.clone());
        *value = (v / step).round() * step;
    }
    let x = egui::remap_clamp(*value, range.clone(), track.x_range());
    let center = egui::pos2(x, track.center().y);
    ui.painter().rect_filled(track, 2, p.track);
    ui.painter().rect_filled(egui::Rect::from_min_max(track.min, egui::pos2(x, track.bottom())), 2, p.accent);
    ui.painter().circle_filled(center, if response.hovered() || response.dragged() { 7.0 } else { 5.5 }, p.accent);
    response.on_hover_cursor(egui::CursorIcon::PointingHand);
    ui.add(
        egui::DragValue::new(value).speed(step).range(range).fixed_decimals(usize::from(step < 1.0)).suffix(unit),
    );
}

fn key_name(k: u8) -> String {
    if k == 0 { "Без клавиши".into() } else { format!("F{k}") }
}

impl Memepad {
    pub fn volume_control(&self, ui: &mut Ui, session: Option<&Session>, volume: &mut f32, p: &Palette) -> bool {
        let row = ui.horizontal(|ui| {
            ui.label(RichText::new("Громкость мемов").size(13.0).color(p.muted));
            let width = ui.available_width() - 40.0 - ui.spacing().item_spacing.x;
            let changed = widgets::volume_slider(ui, width, volume, p);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("{:.0}%", *volume * 100.0)).size(12.0).color(p.muted));
            });
            changed
        });
        row.response.on_hover_text("Только у тебя · 0% выключает звук мемов · двойной клик возвращает 100%");
        if row.inner {
            if let Some(s) = session {
                s.meme_pad.set_gain(*volume);
            } else if let Some(local) = &self.local {
                local.pad.set_gain(*volume);
            }
        }
        row.inner
    }

    pub fn drawer(&mut self, ui: &mut Ui, session: Option<&Session>, cfg: &mut Config, p: &Palette) {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.horizontal(|ui| {
            ui.label(RichText::new("МЕМПАД").font(theme::semibold(12.0)).color(p.muted));
            if self.pending.is_some() && self.slots.iter().all(Option::is_some) {
                ui.spinner();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                if widgets::icon_button(ui, ph::DICE_FIVE, 30.0, p.muted, "Случайный мем случайному участнику")
                    .clicked()
                {
                    self.roulette(session, cfg);
                }
                if let Some(s) = session {
                    if widgets::icon_button(
                        ui,
                        ph::CLOUD_ARROW_UP,
                        30.0,
                        p.muted,
                        "Заранее отправить все мемы выбранным получателям без показа",
                    )
                    .clicked()
                    {
                        for i in 0..5 {
                            self.send(i, self.target, true, session, cfg);
                        }
                    }
                    let (roster, my) = {
                        let st = s.shared.state.lock().unwrap();
                        (st.roster.clone(), st.my_session)
                    };
                    let selected = if self.target == 0 {
                        "Всем"
                    } else {
                        roster
                            .iter()
                            .find(|r| r.session_id == self.target)
                            .map_or("Вышел", |r| r.nick.as_str())
                    };
                    let resp = widgets::icon_button(
                        ui,
                        ph::USERS,
                        30.0,
                        if self.target == 0 { p.muted } else { p.accent },
                        "Кому показать",
                    );
                    egui::Popup::menu(&resp).show(|ui| {
                        ui.selectable_value(&mut self.target, 0, "Всем");
                        for entry in roster.iter().filter(|e| e.session_id != my) {
                            ui.selectable_value(&mut self.target, entry.session_id, &entry.nick);
                        }
                    });
                    ui.add(egui::Label::new(RichText::new(selected).size(12.0).color(p.muted)).truncate());
                } else {
                    ui.label(RichText::new("Предпросмотр").size(12.0).color(p.dim));
                }
            });
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let size = ((ui.available_width() - 24.0) / 5.0).clamp(35.0, 56.0);
            let mut plus = false;
            for i in 0..5 {
                let Some(slot) = &self.slots[i] else {
                    if !plus {
                        plus = true;
                        if self.pending.is_some() {
                            ui.spinner();
                        } else if widgets::square_button(
                            ui,
                            ph::PLUS,
                            size,
                            Tone::Plain,
                            true,
                            "Добавить картинку, GIF или видео · до 10 МиБ, первые 5 секунд",
                            p,
                        )
                        .clicked()
                        {
                            self.import(ui.ctx(), i);
                        }
                    }
                    continue;
                };
                let sc = &cfg.memepad.slots[i];
                let (rect, resp) = ui.allocate_exact_size(vec2(size, size), egui::Sense::click());
                let resp = resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(format!("{}\nПКМ · настройки, замена, удаление", sc.name));
                ui.painter().rect_filled(rect, 9, p.round_btn);
                egui::Image::new(&slot.thumb).corner_radius(8).paint_at(ui, rect.shrink(2.0));
                if resp.hovered() {
                    ui.painter().rect_stroke(rect, 9, (1.5, p.accent), egui::StrokeKind::Inside);
                }
                if sc.key != 0 {
                    let tag = egui::Rect::from_min_size(rect.left_bottom() + vec2(2.0, -17.0), vec2(23.0, 15.0));
                    ui.painter().rect_filled(tag, 4, p.surface);
                    ui.painter().text(
                        tag.center(),
                        egui::Align2::CENTER_CENTER,
                        key_name(sc.key),
                        egui::FontId::proportional(11.0),
                        p.text,
                    );
                }
                if resp.clicked() {
                    self.send(i, self.target, false, session, cfg);
                }
                resp.context_menu(|ui| {
                    if widgets::menu_item(ui, ph::SLIDERS_HORIZONTAL, "Настроить", p.text).clicked() {
                        self.edit = Some(i);
                        ui.close();
                    }
                    if widgets::menu_item(ui, ph::EYE, "Посмотреть у себя", p.text).clicked() {
                        self.preview_request = Some(i);
                        ui.close();
                    }
                    if self.pending.is_none() && widgets::menu_item(ui, ph::SWAP, "Заменить…", p.text).clicked()
                    {
                        self.import(ui.ctx(), i);
                        ui.close();
                    }
                    if self.pending.is_none() && widgets::menu_item(ui, ph::TRASH, "Удалить", p.err_text).clicked()
                    {
                        self.slots[i] = None;
                        cfg.memepad.slots[i] = Default::default();
                        if let Ok(path) = slot_path(i) {
                            let _ = std::fs::remove_file(path);
                        }
                        let _ = cfg.save();
                        ui.close();
                    }
                });
            }
        });
        if self.volume_control(ui, session, &mut cfg.memepad.volume, p)
            && let Err(e) = cfg.save()
        {
            self.message(e);
        }
        if let Some((text, when)) = &self.notice
            && when.elapsed().as_secs() < 4
        {
            ui.label(RichText::new(text).size(12.0).color(p.muted));
            ui.ctx().request_repaint_after(
                std::time::Duration::from_secs(4) - when.elapsed().min(std::time::Duration::from_secs(4)),
            );
        }
    }

    pub fn editor(&mut self, ctx: &egui::Context, cfg: &mut Config) {
        let Some(i) = self.edit else { return };
        let Some(slot) = &self.slots[i] else {
            self.edit = None;
            return;
        };
        let p = theme::palette(ctx.theme() == egui::Theme::Dark);
        let sc = &mut cfg.memepad.slots[i];
        let mut audio_action = None;
        let resp = egui::Modal::new(egui::Id::unique("memepad_editor")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 60.0).clamp(218.0, 300.0));
            ui.horizontal(|ui| {
                ui.add(egui::Image::new(&slot.thumb).fit_to_exact_size(vec2(42.0, 42.0)).corner_radius(8));
                ui.add(egui::Label::new(RichText::new(&sc.name).font(theme::semibold(14.0))).truncate());
            });
            ui.separator();
            egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 155.0).max(56.0)).show(
                ui,
                |ui| {
                    ui.spacing_mut().item_spacing.y = 9.0;
                    let mut secs = sc.style.tenths as f32 / 10.0;
                    ui.horizontal(|ui| {
                        icon(ui, ph::TIMER, "Длительность", &p);
                        slider(ui, &p, &mut secs, 0.1..=5.0, 0.1, " с");
                    });
                    sc.style.tenths = (secs * 10.0).round() as u8;
                    for (glyph, tip, value) in [
                        (ph::ARROWS_OUT, "Размер", &mut sc.style.size),
                        (ph::DROP_HALF, "Непрозрачность", &mut sc.style.opacity),
                    ] {
                        ui.horizontal(|ui| {
                            icon(ui, glyph, tip, &p);
                            let mut percent = *value as f32;
                            slider(ui, &p, &mut percent, 10.0..=100.0, 1.0, " %");
                            *value = percent.round() as u8;
                        });
                    }
                    for (glyph, tip, value, choices) in [
                        (
                            ph::MAP_PIN,
                            "Позиция",
                            &mut sc.style.position,
                            &[
                                "По центру",
                                "Слева сверху",
                                "Справа сверху",
                                "Слева снизу",
                                "Справа снизу",
                                "Случайно",
                            ][..],
                        ),
                        (
                            ph::SPARKLE,
                            "Анимация",
                            &mut sc.style.effect,
                            &["Без эффекта", "Плавно", "Приближение", "Тряска"][..],
                        ),
                    ] {
                        *value = (*value).min(choices.len() as u8 - 1);
                        ui.horizontal(|ui| {
                            icon(ui, glyph, tip, &p);
                            egui::ComboBox::from_id_salt(tip)
                                .width(ui.available_width() - 6.0)
                                .selected_text(choices[*value as usize])
                                .show_ui(ui, |ui| {
                                    for (n, item) in choices.iter().enumerate() {
                                        ui.selectable_value(value, n as u8, *item);
                                    }
                                });
                        });
                    }
                    ui.horizontal(|ui| {
                        icon(ui, ph::KEYBOARD, "Глобальная клавиша в звонке", &p);
                        egui::ComboBox::from_id_salt("meme_key")
                            .width(ui.available_width() - 6.0)
                            .selected_text(key_name(sc.key))
                            .show_ui(ui, |ui| {
                                for k in 0..=11 {
                                    ui.selectable_value(&mut sc.key, k, key_name(k));
                                }
                            });
                    });
                    let has_sound = sound::split(&slot.bytes).is_ok_and(|(_, pcm)| !pcm.is_empty());
                    ui.horizontal(|ui| {
                        icon(ui, ph::MUSIC_NOTE, "Звук при просмотре и отправке всем", &p);
                        let label = if !has_sound {
                            "Без звука"
                        } else if sc.sound_name.is_empty() {
                            "Звук мема"
                        } else {
                            &sc.sound_name
                        };
                        let room = (ui.available_width() - if has_sound { 82. } else { 40. }).max(60.);
                        ui.add_sized([room, 24.], egui::Label::new(label).truncate()).on_hover_text(label);
                        if self.pending.is_some() {
                            ui.spinner();
                        } else {
                            if widgets::icon_button(
                                ui,
                                if has_sound { ph::SWAP } else { ph::PLUS },
                                28.0,
                                p.text,
                                "Выбрать MP3, WAV, OGG или FLAC · первые 5 секунд",
                            )
                            .clicked()
                            {
                                audio_action = Some(false);
                            }
                            if has_sound
                                && widgets::icon_button(ui, ph::TRASH, 28.0, p.err_text, "Удалить звук").clicked()
                            {
                                audio_action = Some(true);
                            }
                        }
                    });
                    if has_sound {
                        ui.checkbox(&mut sc.muted, "Без звука");
                    }
                    if let Some((text, when)) = &self.notice
                        && when.elapsed().as_secs() < 4
                    {
                        ui.label(RichText::new(text).size(12.0).color(p.muted));
                    }
                },
            );
            ui.separator();
            ui.horizontal(|ui| {
                if widgets::square_button(ui, ph::EYE, 32.0, Tone::Plain, true, "Предпросмотр у себя", &p)
                    .clicked()
                {
                    self.preview_request = Some(i);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::square_button(ui, ph::CHECK, 32.0, Tone::Accent, true, "Готово", &p).clicked()
                    {
                        ui.close();
                    }
                });
            });
        });
        if resp.should_close() {
            let key = sc.key;
            for (j, other) in cfg.memepad.slots.iter_mut().enumerate() {
                if j != i && other.key == key {
                    other.key = 0;
                }
            }
            self.edit = None;
            if let Err(e) = cfg.save() {
                self.message(e);
            }
        }
        if let Some(remove) = audio_action {
            self.change_sound(ctx, i, remove);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, Pos2, RawInput, Rect, Shape};

    #[test]
    fn volume_fits_narrow_drawer_and_drags_to_mute() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let pad = Memepad::default();
        let mut volume = 1.0;
        // Минимальная ширина окна за вычетом полей экрана входа и рамки панели.
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(226.0, 40.0));
        let mut frame = |events| {
            let input = RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut changed = false;
            let mut out = ctx.run_ui(input, |ui| {
                changed |= pad.volume_control(ui, None, &mut volume, &theme::palette(true));
            });
            out.textures_delta.clear();
            (volume, changed, out.shapes)
        };
        let (_, _, shapes) = frame(vec![]);
        let knob = shapes.iter().find_map(|s| match &s.shape {
            Shape::Circle(c) => Some(c.center),
            _ => None,
        }).unwrap();
        let down = Event::PointerButton {
            pos: knob, button: PointerButton::Primary, pressed: true, modifiers: Default::default(),
        };
        frame(vec![Event::PointerMoved(knob), down]);
        let (volume, changed, shapes) = frame(vec![Event::PointerMoved(Pos2::new(0.0, knob.y))]);
        assert!(changed);
        assert_eq!(volume, 0.0);
        assert!(shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
            if t.galley.text() == "0%" && screen.contains_rect(t.visual_bounding_rect()))));
    }
}
