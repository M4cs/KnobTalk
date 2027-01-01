use crate::state::wide;
use anyhow::{Result, ensure};
use std::{
    ptr::{null, null_mut},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

// Keep a single pre-rendered, click-through notice on the tray thread.
// The bitmap lives only for the duration of the fade and hold.
pub struct Banner {
    hwnd: HWND,
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    start: Instant,
    pos: POINT,
    size: SIZE,
    scale: f32,
    draft: bool,
}
impl Drop for Banner {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() {
                DestroyWindow(self.hwnd);
            }
            if !self.old.is_null() {
                SelectObject(self.dc, self.old);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
        }
    }
}
fn opacity(t: f32) -> f32 {
    let u = (t / 0.18).min((4.6 - t) / 0.55).clamp(0., 1.);
    u * u * (3. - 2. * u)
}
impl Banner {
    pub fn new(title: &str, body: &str) -> Result<Self> {
        unsafe {
            let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as _,
                ..Default::default()
            };
            ensure!(GetMonitorInfoW(monitor, &mut info) != 0);
            let r = info.rcWork;
            let (mut x, mut y) = (96, 96);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
            let scale = (x as f32 / 96.)
                .clamp(1., 4.)
                .min((r.right - r.left) as f32 / 432.);
            ensure!(scale > 0.);
            let px = |n: f32| (n * scale).round() as i32;
            let w = px(408.);
            let mut b = Self {
                hwnd: null_mut(),
                dc: CreateCompatibleDC(null_mut()),
                bitmap: null_mut(),
                old: null_mut(),
                start: Instant::now(),
                pos: POINT {
                    x: (r.left + r.right - w) / 2,
                    y: r.top + px(100.),
                },
                size: SIZE { cx: w, cy: 0 },
                scale,
                draft: title.starts_with("Draft held"),
            };
            ensure!(!b.dc.is_null());
            let text =
                |s: &str, top: f32, height: f32, weight: i32, measure: bool| -> Result<i32> {
                    let font = CreateFontW(
                        -px(height),
                        0,
                        0,
                        0,
                        weight,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET as _,
                        0,
                        0,
                        ANTIALIASED_QUALITY as _,
                        0,
                        wide("Segoe UI").as_ptr(),
                    );
                    ensure!(!font.is_null());
                    let old = SelectObject(b.dc, font);
                    let mut rc = RECT {
                        left: px(52.),
                        right: w - px(18.),
                        top: px(top),
                        bottom: px(220.),
                    };
                    let flags = DT_NOPREFIX | DT_WORDBREAK | if measure { DT_CALCRECT } else { 0 };
                    let h = DrawTextW(b.dc, wide(s).as_ptr(), -1, &mut rc, flags);
                    SelectObject(b.dc, old);
                    DeleteObject(font);
                    ensure!(h > 0);
                    Ok(h)
                };
            let h = px(47.) + text(body, 34., 14., 400, true)?;
            b.size.cy = h;
            let bm = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as _,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut p = null_mut();
            b.bitmap = CreateDIBSection(b.dc, &bm, DIB_RGB_COLORS, &mut p, null_mut(), 0);
            ensure!(!p.is_null());
            b.old = SelectObject(b.dc, b.bitmap);
            let data = std::slice::from_raw_parts_mut(p.cast::<u8>(), (w * h * 4) as usize);
            data.fill(0);
            SetBkMode(b.dc, TRANSPARENT as _);
            SetTextColor(b.dc, 0xffffff);
            text(title, 11., 16., 600, false)?;
            text(body, 34., 14., 400, false)?;
            GdiFlush();
            paint(data, w, h, scale);
            b.hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST,
                wide("Static").as_ptr(),
                wide("KnobTalk notice").as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            ensure!(!b.hwnd.is_null());
            b.start = Instant::now();
            Ok(b)
        }
    }
    pub fn tick(&self, held: bool) -> bool {
        let t = self.start.elapsed().as_secs_f32();
        if t >= 4.6 || (self.draft && !held) {
            return false;
        }
        let a = opacity(t);
        let mut pos = self.pos;
        pos.y -= (6. * self.scale * (1. - a)) as i32;
        unsafe {
            let blend = BLENDFUNCTION {
                SourceConstantAlpha: (255. * a) as u8,
                AlphaFormat: AC_SRC_ALPHA as _,
                ..Default::default()
            };
            if UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                &pos,
                &self.size,
                self.dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            ) == 0
            {
                return false;
            }
            if IsWindowVisible(self.hwnd) == 0 {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        true
    }
}
// Grayscale glyph coverage over a dark premultiplied surface with a fine rim.
fn paint(data: &mut [u8], w: i32, h: i32, s: f32) {
    for (i, p) in data.chunks_exact_mut(4).enumerate() {
        let x = (i as i32 % w) as f32 + 0.5;
        let y = (i as i32 / w) as f32 + 0.5;
        let r = 16. * s;
        let d = r
            - (r - x.min(w as f32 - x))
                .max(0.)
                .hypot((r - y.min(h as f32 - y)).max(0.));
        let a = (d + 0.5).clamp(0., 1.) * 0.97;
        let edge = (s + 0.5 - d).clamp(0., 1.);
        let ink = p[0] as f32 / 255.;
        let mut c = if y < 33. * s {
            [253., 250., 246.]
        } else {
            [221., 210., 198.]
        };
        let mut mix = ink;
        if x < 49. * s {
            for (j, half) in [3., 7., 11., 6., 3.].iter().enumerate() {
                let dx = x - (19. + 5. * j as f32) * s;
                let dy = ((y - h as f32 * 0.5).abs() - half * s).max(0.);
                mix = mix.max((1.5 * s + 0.5 - dx.hypot(dy)).clamp(0., 1.));
            }
            let t = ((x / s - 19.) / 20.).clamp(0., 1.);
            c = [210. + 45. * t, 239. - 85. * t, 70. + 93. * t];
        }
        for j in 0..3 {
            let bg = [32., 25., 20.][j] + edge * 45.;
            p[j] = ((bg + (c[j] - bg) * mix) * a).round() as u8;
        }
        p[3] = (255. * a).round() as u8;
    }
}
#[test]
fn silent_banner() {
    assert_eq!(opacity(0.), 0.);
    assert_eq!(opacity(1.), 1.);
    assert_eq!(opacity(4.6), 0.);
    let b=Banner::new("Draft held for 5 minutes","Return to the original field to finish typing. You can also review the draft from the tray.").unwrap();
    assert!(b.size.cy > 70 && !b.tick(false));
    unsafe {
        let style = GetWindowLongW(b.hwnd, GWL_EXSTYLE) as u32;
        let flags = WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED;
        assert_eq!(style & flags, flags);
        assert_eq!(IsWindowVisible(b.hwnd), 0);
    }
}

#[test]
#[ignore = "shows a sample notice on the interactive desktop"]
fn preview_notice() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let b = Banner::new("KnobTalk", "Notifications are now silent.").unwrap();
    let original = unsafe { GetForegroundWindow() };
    assert!(b.tick(true));
    unsafe {
        assert_ne!(IsWindowVisible(b.hwnd), 0);
        assert_eq!(GetForegroundWindow(), original);
    }
    while b.tick(true) {
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    assert!(b.start.elapsed().as_secs_f32() >= 4.6);
}
