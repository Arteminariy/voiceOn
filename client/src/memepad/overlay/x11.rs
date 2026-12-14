use super::{Bounds, Result};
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
}

impl Window {
    pub fn new() -> Result<(Self, Bounds)> {
        let (conn, screen) = x11rb::connect(None)?;
        let screen = &conn.setup().roots[screen];
        let root = screen.root;
        let pointer = conn.query_pointer(root)?.reply()?;
        let (x, y) = (pointer.root_x as i32, pointer.root_y as i32);
        let bounds = randr::get_monitors(&conn, root, true)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| {
                r.monitors.into_iter().find(|m| {
                    (0..m.width as i32).contains(&(x - m.x as i32))
                        && (0..m.height as i32).contains(&(y - m.y as i32))
                })
            })
            .map(|m| (m.x as i32, m.y as i32, m.width as u32, m.height as u32))
            .unwrap_or((0, 0, screen.width_in_pixels as u32, screen.height_in_pixels as u32));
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
        Ok((Self { conn, id, gc, depth }, bounds))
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
