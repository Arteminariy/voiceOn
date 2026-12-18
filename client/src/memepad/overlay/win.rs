use super::{Bounds, FullscreenTarget, Result, is_cs2};
use std::{
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT, SIZE},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::*,
        },
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub struct Window(HWND);

fn monitor_bounds(monitor: HMONITOR) -> std::io::Result<Bounds> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let r = info.rcMonitor;
    Ok((r.left, r.top, (r.right - r.left) as u32, (r.bottom - r.top) as u32))
}

unsafe extern "system" fn inspect_window(hwnd: HWND, data: LPARAM) -> i32 {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == std::process::id()
            || IsWindowVisible(hwnd) == 0
            || IsIconic(hwnd) != 0
            || hwnd == GetShellWindow()
            || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0
        {
            return 1;
        }
        // Клиентская область без рамки и заголовка должна занимать весь монитор.
        let mut rect = RECT::default();
        let mut origin = POINT::default();
        if GetClientRect(hwnd, &mut rect) == 0 || ClientToScreen(hwnd, &mut origin) == 0 {
            return 1;
        }
        let Ok(bounds) = monitor_bounds(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL)) else {
            return 1;
        };
        if bounds != (origin.x, origin.y, rect.right as u32, rect.bottom as u32) {
            return 1;
        }
        // IsWindowVisible возвращает true и для окон на других виртуальных столах.
        let mut cloaked = 0u32;
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&raw mut cloaked).cast(), size_of::<u32>() as u32);
        let mut buf = [0u16; 256];
        let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) as usize;
        if cloaked != 0 || matches!(String::from_utf16_lossy(&buf[..len]).as_str(), "WorkerW" | "Progman") {
            return 1;
        }
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) as usize;
        let cs2 = is_cs2(&String::from_utf16_lossy(&buf[..len]));
        // EnumWindows вызывает нас синхронно, пока target живёт в Window::new.
        let target = &mut *(data as *mut FullscreenTarget);
        target.consider(bounds, cs2, hwnd == GetForegroundWindow());
        1
    }
}

impl Window {
    pub fn new() -> Result<(Self, Bounds)> {
        // Окно и все его ресурсы создаются и освобождаются в одном потоке.
        unsafe {
            let mut target = FullscreenTarget::default();
            if GetSystemMetrics(SM_CMONITORS) > 1 {
                EnumWindows(Some(inspect_window), (&raw mut target) as LPARAM);
            }
            let bounds = if let Some(bounds) = target.bounds {
                bounds
            } else {
                let mut cursor = POINT::default();
                GetCursorPos(&mut cursor);
                monitor_bounds(MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY))?
            };
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("voiceOn"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            if hwnd.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok((Self(hwnd), bounds))
        }
    }

    pub fn draw(&mut self, (x, y, width, height): Bounds, pixels: &[u8]) -> Result<()> {
        let size = SIZE { cx: width as i32, cy: height as i32 };
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.cx,
                biHeight: -size.cy,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        if pixels.len() != width as usize * height as usize * 4 {
            return Err("Неверный размер кадра".into());
        }
        // DIB 32 bpp без отступов, строки сверху вниз. UpdateLayeredWindow копирует кадр.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let mut bits = null_mut();
            let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bmp.is_null() {
                let e = std::io::Error::last_os_error();
                DeleteDC(dc);
                return Err(e.into());
            }
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast(), pixels.len());
            let old = SelectObject(dc, bmp);
            let success = UpdateLayeredWindow(
                self.0,
                null_mut(),
                &POINT { x, y },
                &size,
                dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            );
            let error = std::io::Error::last_os_error();
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
            if success == 0 {
                return Err(error.into());
            }
            ShowWindow(self.0, SW_SHOWNOACTIVATE);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, self.0, 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
    }
}

pub fn keys(keys: [u8; 5], stop: &AtomicBool, notify: impl Fn(usize)) -> Result<()> {
    // Регистрация привязана к очереди текущего потока, без клавиатурного хука.
    unsafe {
        let mut registered = vec![];
        for (i, key) in keys.into_iter().enumerate().filter(|(_, key)| (1..=11).contains(key)) {
            if RegisterHotKey(null_mut(), i as i32 + 1, MOD_NOREPEAT, (VK_F1 + key as u16 - 1) as u32) != 0 {
                registered.push(i as i32 + 1);
            } else {
                crate::log::info(&format!("Мемпад: F{key} занята"));
            }
        }
        let mut msg = MSG::default();
        while !stop.load(Ordering::Relaxed) {
            while PeekMessageW(&mut msg, null_mut(), WM_HOTKEY, WM_HOTKEY, PM_REMOVE) != 0 {
                if (1..=5).contains(&msg.wParam) {
                    notify(msg.wParam - 1);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        for id in registered {
            UnregisterHotKey(null_mut(), id);
        }
    }
    Ok(())
}
