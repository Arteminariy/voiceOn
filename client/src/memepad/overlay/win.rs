use super::{Bounds, Result};
use std::{
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, POINT, SIZE},
        Graphics::Gdi::*,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub struct Window(HWND);

impl Window {
    pub fn new() -> Result<(Self, Bounds)> {
        // Окно и все его ресурсы создаются и освобождаются в одном потоке.
        unsafe {
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor);
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY), &mut info) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let r = info.rcMonitor;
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
            Ok((Self(hwnd), (r.left, r.top, (r.right - r.left) as u32, (r.bottom - r.top) as u32)))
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
