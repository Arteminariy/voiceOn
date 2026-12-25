use super::{Bounds, FullscreenTarget, Result, is_cs2};
use std::sync::atomic::{AtomicBool, Ordering};
use x11rb::{
    connection::Connection,
    protocol::{Event, randr, shape, xproto::*},
    rust_connection::RustConnection,
};

pub struct Window {
    conn: RustConnection,
    id: u32,
    gc: u32,
    depth: u8,
    root: u32,
    active: u32,
}

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_CLIENT_LIST_STACKING,
        _NET_CLIENT_LIST,
        _NET_ACTIVE_WINDOW,
        _NET_WM_STATE,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DESKTOP,
        _NET_WM_WINDOW_TYPE_DOCK,
        _NET_WM_NAME,
    }
}

fn contains((mx, my, w, h): Bounds, x: i32, y: i32) -> bool {
    (0..w as i32).contains(&(x - mx)) && (0..h as i32).contains(&(y - my))
}

fn fullscreen_monitor(conn: &RustConnection, root: u32, monitors: &[Bounds]) -> Option<Bounds> {
    let a = Atoms::new(conn).ok()?.reply().ok()?;
    let property = |id, key| conn.get_property(false, id, key, AtomEnum::ANY, 0, 4096).ok()?.reply().ok();
    let values = |id, key| -> Vec<u32> {
        property(id, key).and_then(|p| p.value32().map(Iterator::collect)).unwrap_or_default()
    };
    let active = values(root, a._NET_ACTIVE_WINDOW).first().copied();
    let mut windows = values(root, a._NET_CLIENT_LIST_STACKING);
    if windows.is_empty() {
        windows = values(root, a._NET_CLIENT_LIST);
    }
    let mut target = FullscreenTarget::default();
    for id in windows.into_iter().rev() {
        // Пока идёт обход, любое из окон может закрыться.
        let attrs = conn.get_window_attributes(id).ok()?;
        let geometry = conn.get_geometry(id).ok()?;
        if !attrs.reply().is_ok_and(|w| w.map_state == MapState::VIEWABLE) {
            continue;
        }
        let Ok(g) = geometry.reply() else { continue };
        let state = values(id, a._NET_WM_STATE);
        let fullscreen = state.contains(&a._NET_WM_STATE_FULLSCREEN);
        let size = (g.width as u32, g.height as u32);
        if state.contains(&a._NET_WM_STATE_HIDDEN)
            || (!fullscreen && !monitors.iter().any(|m| (m.2, m.3) == size))
        {
            continue;
        }
        let types = values(id, a._NET_WM_WINDOW_TYPE);
        if types.contains(&a._NET_WM_WINDOW_TYPE_DESKTOP) || types.contains(&a._NET_WM_WINDOW_TYPE_DOCK) {
            continue;
        }
        // Координаты клиента могут быть относительно рамки оконного менеджера.
        let Ok(pos) = conn.translate_coordinates(id, root, 0, 0).ok()?.reply() else { continue };
        let (x, y) = (pos.dst_x as i32, pos.dst_y as i32);
        let Some(&monitor) = monitors.iter().find(|&&m| {
            m == (x, y, size.0, size.1)
                || (fullscreen && contains(m, x + size.0 as i32 / 2, y + size.1 as i32 / 2))
        }) else {
            continue;
        };
        let names = [AtomEnum::WM_CLASS.into(), a._NET_WM_NAME, AtomEnum::WM_NAME.into()];
        let cs2 = names.into_iter().any(|key| {
            property(id, key).is_some_and(|p| {
                p.value.split(|&b| b == 0).any(|s| is_cs2(&String::from_utf8_lossy(s)))
            })
        });
        target.consider(monitor, cs2, Some(id) == active);
    }
    target.bounds
}

impl Window {
    pub fn new() -> Result<(Self, Bounds)> {
        let (conn, screen) = x11rb::connect(None)?;
        let screen = &conn.setup().roots[screen];
        let root = screen.root;
        let monitors: Vec<Bounds> = randr::get_monitors(&conn, root, true)
            .ok()
            .and_then(|c| c.reply().ok())
            .into_iter()
            .flat_map(|r| r.monitors)
            .map(|m| (m.x as i32, m.y as i32, m.width as u32, m.height as u32))
            .collect();
        let bounds = match monitors.as_slice() {
            [] => (0, 0, screen.width_in_pixels as u32, screen.height_in_pixels as u32),
            [only] => *only,
            _ => fullscreen_monitor(&conn, root, &monitors)
                .or_else(|| {
                    let p = conn.query_pointer(root).ok()?.reply().ok()?;
                    monitors.iter().copied().find(|&m| contains(m, p.root_x as i32, p.root_y as i32))
                })
                .unwrap_or(monitors[0]),
        };
        let visual = screen
            .allowed_depths
            .iter()
            .filter(|d| d.depth == 32)
            .flat_map(|d| &d.visuals)
            .find(|v| v.class == VisualClass::TRUE_COLOR);
        let (depth, visual) = visual.map(|v| (32, v.visual_id)).unwrap_or((screen.root_depth, screen.root_visual));
        if !matches!(depth, 24 | 32) {
            return Err("Нужен дисплей 24/32 бита".into());
        }
        let cmap = conn.generate_id()?;
        conn.create_colormap(ColormapAlloc::NONE, cmap, root, visual)?.check()?;
        let id = conn.generate_id()?;
        let attrs = CreateWindowAux::new().override_redirect(1).colormap(cmap).background_pixel(0).border_pixel(0);
        conn.create_window(depth, id, root, 0, 0, 1, 1, 0, WindowClass::INPUT_OUTPUT, visual, &attrs)?.check()?;
        shape::rectangles(&conn, shape::SO::SET, shape::SK::INPUT, ClipOrdering::UNSORTED, id, 0, 0, &[])?
            .check()?;
        let gc = conn.generate_id()?;
        conn.create_gc(gc, id, &CreateGCAux::new())?.check()?;
        let active = conn.intern_atom(false, b"_NET_ACTIVE_WINDOW")?.reply()?.atom;
        Ok((Self { conn, id, gc, depth, root, active }, bounds))
    }

    /// В XWayland фокус может уйти в нативное окно без смены последнего X11-клиента.
    pub fn active_cs2(&self) -> Option<(Bounds, u32)> {
        let c = &self.conn;
        let focus = c.get_input_focus().ok()?.reply().ok()?.focus;
        if focus <= 1 || focus == self.root { return None; }
        let active = c.get_property(false, self.root, self.active, AtomEnum::WINDOW, 0, 1)
            .ok()?.reply().ok()?;
        let window = active.value32().and_then(|mut ids| ids.next()).unwrap_or(focus);
        if window != focus { return None; }
        let class = c.get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
            .ok()?.reply().ok()?;
        if !class.value.split(|&v| v == 0).any(|s| is_cs2(&String::from_utf8_lossy(s))) {
            return None;
        }
        let attrs = c.get_window_attributes(window).ok()?;
        let geometry = c.get_geometry(window).ok()?;
        let pos = c.translate_coordinates(window, self.root, 0, 0).ok()?;
        if attrs.reply().ok()?.map_state != MapState::VIEWABLE {return None;}
        let (g,p)=(geometry.reply().ok()?,pos.reply().ok()?);
        Some(((p.dst_x.into(),p.dst_y.into(),g.width.into(),g.height.into()), window))
    }

    /// Читаем только прямоугольник клиента игры, без корневого окна и оверлея.
    pub fn radar_pixels(&self, game: u32, (x, y, w, h): Bounds) -> Option<Vec<u8>> {
        let reply = self.conn.get_image(
            ImageFormat::Z_PIXMAP, game, x.try_into().ok()?, y.try_into().ok()?,
            w.try_into().ok()?, h.try_into().ok()?, u32::MAX,
        ).ok()?.reply().ok()?;
        (matches!(reply.depth, 24 | 32) && reply.data.len() == (w * h * 4) as usize).then_some(reply.data)
    }

    pub fn hide(&self) -> Result<()> {
        self.conn.unmap_window(self.id)?;
        self.conn.flush()?;
        Ok(())
    }

    pub fn draw(&mut self, (x, y, w, h): Bounds, pixels: &[u8]) -> Result<()> {
        let c = &self.conn;
        c.configure_window(
            self.id,
            &ConfigureWindowAux::new().x(x).y(y).width(w).height(h).stack_mode(StackMode::ABOVE),
        )?;
        c.map_window(self.id)?;
        let pitch = w as usize * 4;
        let rows = (240000 / pitch).max(1);
        for (i, buf) in pixels.chunks(rows * pitch).enumerate() {
            c.put_image(
                ImageFormat::Z_PIXMAP,
                self.id,
                self.gc,
                w as u16,
                (buf.len() / pitch) as u16,
                0,
                (i * rows) as i16,
                0,
                self.depth,
                buf,
            )?;
        }
        c.flush()?;
        Ok(())
    }
}

pub fn keys(keys: [u8; 5], stop: &AtomicBool, notify: impl Fn(usize)) -> Result<()> {
    let (conn, n) = x11rb::connect(None)?;
    let setup = conn.setup();
    let root = setup.roots[n].root;
    let map = conn.get_keyboard_mapping(setup.min_keycode, setup.max_keycode - setup.min_keycode + 1)?.reply()?;
    let mut codes = [0; 5];
    for (i, key) in keys.iter().copied().enumerate().filter(|(_, k)| (1..=11).contains(k)) {
        if let Some(idx) =
            map.keysyms.chunks(map.keysyms_per_keycode as usize).position(|k| k[0] == 0xffbd + key as u32)
        {
            let code = setup.min_keycode + idx as u8;
            for mods in [ModMask::default(), ModMask::LOCK, ModMask::M2, ModMask::LOCK | ModMask::M2] {
                if conn.grab_key(false, root, mods, code, GrabMode::ASYNC, GrabMode::ASYNC)?.check().is_err() {
                    crate::log::info(&format!("Мемпад: F{key} занята"));
                }
            }
            codes[i] = code;
        }
    }
    let mut last = [0u32; 5];
    while !stop.load(Ordering::Relaxed) {
        while let Some(e) = conn.poll_for_event()? {
            if let Event::KeyPress(e) = e
                && let Some(i) = codes.iter().position(|k| *k == e.detail)
            {
                if e.time.wrapping_sub(last[i]) > 300 {
                    notify(i);
                }
                last[i] = e.time;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    Ok(())
}

#[test]
#[ignore = "Нужны два пустых виртуальных монитора KWin с XWayland"]
fn fullscreen_on_other_monitor_overrides_pointer() -> Result<()> {
    use x11rb::{
        properties::{WmSizeHints, WmSizeHintsSpecification},
        wrapper::ConnectionExt as _,
    };

    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let a = Atoms::new(&conn)?.reply()?;
    let monitors = randr::get_monitors(&conn, root, true)?.reply()?.monitors;
    assert_eq!(monitors.len(), 2);
    let (_, original) = Window::new()?;
    let other = monitors.iter().find(|m| (m.x as i32, m.y as i32) != (original.0, original.1)).unwrap();
    let expected = (other.x as i32, other.y as i32, other.width as u32, other.height as u32);
    let game = conn.generate_id()?;
    conn.create_window(0, game, root, other.x, other.y, other.width, other.height, 0,
        WindowClass::INPUT_OUTPUT, 0, &CreateWindowAux::new())?;
    let mut hints = WmSizeHints::new();
    hints.position = Some((WmSizeHintsSpecification::UserSpecified, expected.0, expected.1));
    hints.set_normal_hints(&conn, game)?;
    conn.change_property8(PropMode::REPLACE, game, AtomEnum::WM_CLASS, AtomEnum::STRING, b"cs2\0cs2\0")?;
    conn.change_property32(PropMode::REPLACE, game, a._NET_WM_STATE, AtomEnum::ATOM, &[a._NET_WM_STATE_FULLSCREEN])?;
    conn.map_window(game)?.check()?;
    let wait_for = |bounds| -> Result<()> {
        for _ in 0..50 {
            if Window::new()?.1 == bounds {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Err(format!("Ожидался монитор {bounds:?}, выбран {:?}", Window::new()?.1).into())
    };
    wait_for(expected)?;
    let p = conn.query_pointer(root)?.reply()?;
    assert!(contains(original, p.root_x as i32, p.root_y as i32));
    conn.unmap_window(game)?.check()?;
    wait_for(original)
}

#[test]
#[ignore = "Запускается на виртуальном дисплее с XWayland"]
fn overlay_is_visible_and_leaves_focus_and_input_alone() -> Result<()> {
    let (probe, _) = x11rb::connect(None)?;
    let before = probe.get_input_focus()?.reply()?.focus;
    let (mut window, _) = Window::new()?;
    window.draw((12, 20, 400, 300), &[20, 40, 60, 255].repeat(400 * 300))?;
    window.conn.get_input_focus()?.reply()?;
    std::thread::sleep(std::time::Duration::from_millis(150));
    assert_eq!(probe.get_input_focus()?.reply()?.focus, before);
    let attrs = probe.get_window_attributes(window.id)?.reply()?;
    assert_eq!(attrs.map_state, MapState::VIEWABLE);
    let shape = shape::get_rectangles(&probe, window.id, shape::SK::INPUT)?.reply()?;
    assert!(shape.rectangles.is_empty());
    let shot = probe.get_image(ImageFormat::Z_PIXMAP, window.id, 10, 290, 1, 1, u32::MAX)?.reply()?;
    assert_eq!(&shot.data[..3], &[20, 40, 60]);
    Ok(())
}
