use crate::state::*;
use anyhow::{Result, ensure};
use std::{
    ptr::{null, null_mut},
    sync::atomic::Ordering::SeqCst,
};
use windows_sys::Win32::{
    Foundation::*,
    System::Threading::WaitForSingleObject,
    UI::{Shell::*, WindowsAndMessaging::*},
};
fn fill(dst: &mut [u16], s: &str) {
    dst.fill(0);
    let n = dst.len() - 1;
    for (v, u) in dst.iter_mut().take(n).zip(s.encode_utf16()) {
        *v = u
    }
}
const ICON: u32 = WM_APP + 7;
const OPEN: u32 = WM_APP + 8;
const RESTORE: u32 = WM_APP + 9;
const CLASS: &str = "KnobTalk.Tray";
static TASKBAR: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
// Explorer can deliver the callback synchronously from inside PeekMessage.
// Dispatch it via a real window procedure, then open the menu outside it.
unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if msg == ICON {
            if matches!(
                (l as u32) & 0xffff,
                WM_RBUTTONUP | WM_LBUTTONUP | WM_CONTEXTMENU | NIN_SELECT | 1025
            ) {
                PostMessageW(hwnd, OPEN, 0, 0);
            }
            return 0;
        }
        if msg != 0 && msg == TASKBAR.load(SeqCst) {
            PostMessageW(hwnd, RESTORE, 0, 0);
            return 0;
        }
        DefWindowProcW(hwnd, msg, w, l)
    }
}
fn tray_window() -> Result<HWND> {
    unsafe {
        let module = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null());
        let class = wide(CLASS);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: module,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        ensure!(RegisterClassW(&wc) != 0);
        TASKBAR.store(
            RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            SeqCst,
        );
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            wide("KnobTalk").as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            module,
            null(),
        );
        ensure!(!hwnd.is_null());
        Ok(hwnd)
    }
}
#[test]
fn notification_routes() {
    unsafe {
        let h = tray_window().unwrap();
        let mut m = MSG::default();
        for code in [WM_LBUTTONUP, WM_RBUTTONUP, WM_CONTEXTMENU, NIN_SELECT] {
            SendMessageW(h, ICON, 1, (code | 65536) as _);
            assert_ne!(PeekMessageW(&mut m, h, OPEN, OPEN, PM_REMOVE), 0);
        }
        SendMessageW(h, ICON, 1, WM_MOUSEMOVE as _);
        assert_eq!(PeekMessageW(&mut m, h, OPEN, OPEN, PM_REMOVE), 0);
        DestroyWindow(h);
    }
}
// Opening a held draft is an explicit handoff to a read-only local window.
// Keep dictated text out of the window title and never change the clipboard.
fn review(app: &App) {
    unsafe {
        let mut held = app.held.lock().unwrap();
        let Some(draft) = held.as_deref() else { return };
        let frame = CreateWindowExW(
            WS_EX_APPWINDOW,
            wide("Static").as_ptr(),
            wide("KnobTalk  •  Review draft").as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            640,
            360,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        if frame.is_null() {
            return;
        }
        let mut r = RECT::default();
        GetClientRect(frame, &mut r);
        let text = CreateWindowExW(
            0,
            wide("Edit").as_ptr(),
            wide(draft).as_ptr(),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | ES_MULTILINE as u32
                | ES_READONLY as u32
                | ES_AUTOVSCROLL as u32,
            0,
            0,
            r.right,
            r.bottom,
            frame,
            null_mut(),
            null_mut(),
            null(),
        );
        if text.is_null() {
            DestroyWindow(frame);
            return;
        }
        held.take();
        SendMessageW(text, 0xb1, 0, -1);
        ShowWindow(frame, SW_SHOWNORMAL);
        SetForegroundWindow(frame);
        windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(text);
    }
}
fn menu(hwnd: HWND, app: &App) {
    unsafe {
        let h = CreatePopupMenu();
        if h.is_null() {
            return;
        }
        let busy = app
            .current
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|t| t.status() == RECORD);
        for (bit, label) in [
            (PAUSE, "Pause dictation"),
            (SOUND, "Recording sound"),
            (FILTER, "Reduce headphone bleed"),
            (FILLERS, "Filter filler words"),
            (EDIT, "Voice edits"),
            (ROLL, "Rolling corrections"),
            (TURN, "Turn clockwise to send"),
            (SHORT, "Short turn (10 steps)"),
            (TICKS, "Soft dial ticks"),
            (KEYS, "Use F23 / F22 rotation"),
            (CALIBRATE, "Calibrate BNR1 rotation"),
        ] {
            let mut style = if app.flag(bit) { MF_CHECKED } else { MF_STRING };
            if busy && bit != PAUSE
                || bit == TURN && app.limit.load(SeqCst) == 0
                || bit == SHORT
                    && (app.limit.load(SeqCst) <= SHORT_STEPS
                        || app.flag(CALIBRATE)
                        || app.current.lock().unwrap().is_some())
            {
                style |= MF_GRAYED
            }
            AppendMenuW(h, style, bit as _, wide(label).as_ptr());
        }
        AppendMenuW(h, MF_SEPARATOR, 0, null());
        if app.held.lock().unwrap().is_some() {
            AppendMenuW(h, 0, 103, wide("Open held draft for manual copy").as_ptr());
            AppendMenuW(h, 0, 104, wide("Discard held draft").as_ptr());
            AppendMenuW(h, MF_SEPARATOR, 0, null());
        }
        AppendMenuW(h, 0, 101, wide("Instructions").as_ptr());
        AppendMenuW(h, 0, 102, wide("Quit KnobTalk").as_ptr());
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            h,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        ) as u32;
        DestroyMenu(h);
        PostMessageW(hwnd, WM_NULL, 0, 0);
        match cmd {
            103 => review(app),
            104 => {
                app.held.lock().unwrap().take();
            }
            102 => app.shutdown(),
            101 => {
                ShellExecuteW(
                    hwnd,
                    wide("open").as_ptr(),
                    wide("Instructions.txt").as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                );
            }
            0 => {}
            bit => {
                app.flags.fetch_xor(bit, SeqCst);
                app.save_setting(bit);
                if bit == CALIBRATE && app.flag(CALIBRATE) {
                    app.notify("Calibration armed","Turn clockwise without pressing, then tap to save within 20 seconds. This won't send anything.")
                }
            }
        }
    }
}
pub fn run(app: &App, event: HANDLE) -> Result<()> {
    unsafe {
        SetCurrentProcessExplicitAppUserModelID(wide("KnobTalk.Desktop.Dictation").as_ptr());
        let hwnd = tray_window()?;
        let mut icon = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as _,
            hWnd: hwnd,
            uID: 1,
            uCallbackMessage: ICON,
            ..Default::default()
        };
        icon.hIcon = LoadImageW(
            null_mut(),
            wide("KnobTalk.ico").as_ptr(),
            IMAGE_ICON,
            32,
            32,
            LR_LOADFROMFILE,
        );
        ensure!(!icon.hIcon.is_null(), "tray icon");
        let icons = [
            icon.hIcon,
            waveform([255, 112, 104]),
            waveform([255, 194, 92]),
            waveform([155, 161, 173]),
        ];
        let mut closed = None::<std::time::Instant>;
        let mut added = false;
        let mut prior = String::new();
        let mut banner = None;
        while !app.stopped() && WaitForSingleObject(event, 0) != 0 {
            let title = format!(
                "KnobTalk  |  {}",
                if app.flag(PAUSE) {
                    "Paused".into()
                } else {
                    app.status.lock().unwrap().clone()
                }
            );
            if title != prior || !added {
                let i = if title.ends_with("Paused") {
                    3
                } else if title.ends_with("Listening") {
                    1
                } else if title.contains("Ready") {
                    0
                } else {
                    2
                };
                icon.hIcon = if icons[i].is_null() {
                    icons[0]
                } else {
                    icons[i]
                };
                fill(&mut icon.szTip, &title);
                icon.uFlags = NIF_TIP | NIF_MESSAGE | NIF_ICON | NIF_SHOWTIP;
                let fresh = !added;
                added = Shell_NotifyIconW(if added { NIM_MODIFY } else { NIM_ADD }, &icon) != 0;
                if added && fresh {
                    icon.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                    Shell_NotifyIconW(NIM_SETVERSION, &icon);
                }
                prior = title;
            }
            if let Some((title, body)) = app.notice.lock().unwrap().take() {
                banner = crate::banner::Banner::new(&title, &body).ok();
            }
            if let Some(b) = &banner {
                let held = app.held.lock().unwrap().is_some();
                if !b.tick(held) {
                    banner = None;
                }
            }
            MsgWaitForMultipleObjects(
                1,
                &event,
                0,
                if banner.is_some() { 16 } else { 100 },
                QS_ALLINPUT,
            );
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == RESTORE && msg.hwnd == hwnd {
                    added = false
                }
                if msg.message == OPEN && msg.hwnd == hwnd {
                    if closed.is_none_or(|i| i.elapsed().as_millis() > 180) {
                        menu(hwnd, app);
                        closed = Some(std::time::Instant::now());
                    }
                } else {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        Shell_NotifyIconW(NIM_DELETE, &icon);
        for h in icons {
            if !h.is_null() {
                DestroyIcon(h);
            }
        }
        DestroyWindow(hwnd);
        Ok(())
    }
}

fn waveform(rgb: [u8; 3]) -> HICON {
    let mut bgra = [0u8; 4096];
    let mut mask = [255u8; 128];
    for y in 0..32usize {
        for x in 0..32usize {
            if (x as f32 - 15.5).hypot(y as f32 - 15.5) > 15.8 {
                continue;
            }
            let wave = [(6, 4), (11, 8), (16, 6), (21, 11), (26, 6)]
                .iter()
                .any(|&(cx, h)| x.abs_diff(cx) <= 1 && y.abs_diff(16) <= h);
            let [r, g, b] = if wave { rgb } else { [14, 18, 22] };
            let i = y * 32 + x;
            bgra[i * 4..i * 4 + 4].copy_from_slice(&[b, g, r, 255]);
            mask[i / 8] &= !(128 >> (i % 8))
        }
    }
    unsafe { CreateIcon(null_mut(), 32, 32, 1, 32, mask.as_ptr(), bgra.as_ptr()) }
}
