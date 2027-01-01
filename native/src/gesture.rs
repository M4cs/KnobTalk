use crate::state::*;
use std::{
    ptr::{null, null_mut},
    sync::{Arc, atomic::Ordering::SeqCst, mpsc::Sender},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    System::{IO::*, Registry::*, Threading::*},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub fn down(key: i32) -> bool {
    unsafe { GetAsyncKeyState(key) < 0 }
}
pub fn class(hwnd: isize) -> String {
    let mut s = [0; 128];
    let n = unsafe { GetClassNameW(hwnd as _, s.as_mut_ptr(), 128) };
    String::from_utf16_lossy(&s[..n.max(0) as usize]).to_lowercase()
}
pub fn target() -> Option<Target> {
    unsafe {
        let mut g: GUITHREADINFO = std::mem::zeroed();
        g.cbSize = size_of::<GUITHREADINFO>() as _;
        if GetGUIThreadInfo(0, &mut g) == 0
            || g.hwndActive.is_null()
            || g.hwndFocus.is_null()
            || g.flags & 0x1e != 0
        {
            return None;
        }
        let name = class(g.hwndFocus as isize);
        if (name == "edit" || name.starts_with("richedit"))
            && GetWindowLongW(g.hwndFocus, GWL_STYLE) & 0x20 != 0
        {
            return None;
        }
        Some((g.hwndActive as _, g.hwndFocus as _))
    }
}
#[derive(Default)]
struct Turn {
    steps: u32,
    reverse: bool,
    last: u16,
}
impl Turn {
    fn report(&mut self, bytes: [u8; 3]) {
        let code = u16::from_le_bytes([bytes[1], bytes[2]]);
        if code != self.last {
            match code {
                0xe9 => self.steps += 1,
                0xea => {
                    self.steps = self.steps.saturating_sub(1);
                    self.reverse = true
                }
                _ => {}
            }
        }
        self.last = code;
    }
}
// Only the BNR1 consumer-control interface is opened, and only while pressed.
// The OVERLAPPED and read buffer stay at fixed addresses until cancellation.
struct Dial {
    device: HANDLE,
    op: OVERLAPPED,
    data: [u8; 3],
    pending: bool,
    turn: Turn,
}
impl Dial {
    fn open() -> Option<Box<Self>> {
        unsafe {
            let mut key = null_mut();
            let root = wide(
                r"SYSTEM\CurrentControlSet\Control\DeviceClasses\{4d1e55b2-f16f-11cf-88cb-001111000030}",
            );
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, root.as_ptr(), 0, KEY_READ, &mut key) != 0 {
                return None;
            }
            let mut dev = INVALID_HANDLE_VALUE;
            for n in 0..4096 {
                let mut buffer = [0; 1024];
                let mut len = 1024;
                if RegEnumKeyExW(
                    key,
                    n,
                    buffer.as_mut_ptr(),
                    &mut len,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ) != 0
                {
                    break;
                }
                let name = String::from_utf16_lossy(&buffer[..len as usize]);
                if !name
                    .to_ascii_uppercase()
                    .starts_with("##?#HID#VID_4249&PID_4287&MI_02&COL03#")
                {
                    continue;
                }
                let path = wide(&format!(r"\\?\{}", &name[4..]));
                dev = CreateFileW(
                    path.as_ptr(),
                    GENERIC_READ,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    null_mut(),
                );
                if dev != INVALID_HANDLE_VALUE {
                    break;
                }
            }
            RegCloseKey(key);
            if dev == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut d = Box::new(Self {
                device: dev,
                op: std::mem::zeroed(),
                data: [0; 3],
                pending: false,
                turn: Turn::default(),
            });
            d.op.hEvent = CreateEventW(null(), 1, 0, null());
            if d.op.hEvent.is_null()
                || RegisterHotKey(null_mut(), 6202, 0, 175) == 0
                || RegisterHotKey(null_mut(), 6203, 0, 174) == 0
            {
                return None;
            }
            Some(d)
        }
    }
    fn poll(&mut self) -> bool {
        unsafe {
            for _ in 0..64 {
                if !self.pending {
                    ResetEvent(self.op.hEvent);
                    if ReadFile(
                        self.device,
                        self.data.as_mut_ptr(),
                        3,
                        null_mut(),
                        &mut self.op,
                    ) == 0
                        && GetLastError() != ERROR_IO_PENDING
                    {
                        return false;
                    }
                    self.pending = true;
                }
                if WaitForSingleObject(self.op.hEvent, 0) != WAIT_OBJECT_0 {
                    return true;
                }
                let mut n = 0;
                let ok = GetOverlappedResult(self.device, &self.op, &mut n, 0);
                self.pending = false;
                if ok == 0 || n != 3 {
                    return false;
                }
                self.turn.report(self.data);
            }
            true
        }
    }
}
impl Drop for Dial {
    fn drop(&mut self) {
        unsafe {
            if self.pending {
                CancelIoEx(self.device, &self.op);
                let mut n = 0;
                GetOverlappedResult(self.device, &self.op, &mut n, 1);
            }
            CloseHandle(self.device);
            if !self.op.hEvent.is_null() {
                CloseHandle(self.op.hEvent);
            }
            UnregisterHotKey(null_mut(), 6202);
            UnregisterHotKey(null_mut(), 6203);
        }
    }
}
#[derive(Default)]
struct Button {
    pressed: bool,
    press: Option<(u64, Target, bool)>,
    arm: Option<(u64, Target)>,
    // A press during hands-free dictation belongs to the current recording.
    // Defer stop until release so the same press can turn into confirmation.
    confirm: Option<u64>,
    active: Option<Arc<Take>>,
}
impl Button {
    fn update(
        &mut self,
        held: bool,
        where_: Option<Target>,
        now: u64,
        disabled: bool,
        steps: u32,
        limit: u32,
    ) -> Option<Arc<Take>> {
        let rising = held && !self.pressed;
        let falling = !held && self.pressed;
        self.pressed = held;
        if disabled
            || self
                .active
                .as_ref()
                .is_some_and(|s| s.status() != RECORD || Some(s.target) != where_)
            || self.press.is_some_and(|(_, t, _)| Some(t) != where_)
        {
            if let Some(t) = self.active.take() {
                t.finish(CANCEL)
            }
            self.press = None;
            self.arm = None;
            self.confirm = None;
            return None;
        }
        if let Some(t) = &self.active
            && t.handsfree
        {
            if rising {
                self.confirm = Some(now);
            }
            if let Some(at) = self.confirm {
                let can_turn = t.limit > 0 && limit == t.limit;
                t.steps.store(if can_turn { steps } else { 0 }, SeqCst);
                let full = can_turn && now - at >= 240 && steps >= t.limit;
                if full || falling {
                    t.finish(if full { SEND } else { FINISH });
                    self.active = None;
                    self.confirm = None;
                    self.arm = None;
                }
            }
            return None;
        }
        if rising && let Some(w) = where_ {
            let second = self
                .arm
                .take()
                .is_some_and(|(at, prev)| now - at <= 360 && prev == w);
            self.press = Some((now, w, second))
        }
        if let Some((at, w, second)) = self.press {
            if held && now - at >= 240 {
                self.press = None;
                let t = Take::new(w, false, limit);
                self.active = Some(t.clone());
                return Some(t);
            }
            if falling {
                self.press = None;
                if now - at < 240 {
                    if second {
                        let t = Take::new(w, true, limit);
                        self.active = Some(t.clone());
                        return Some(t);
                    }
                    self.arm = Some((now, w));
                }
            }
        }
        if let Some(t) = self.active.as_ref()
            && !t.handsfree
        {
            t.steps.store(steps, SeqCst);
            let full = t.limit > 0 && steps >= t.limit;
            if full || falling {
                t.finish(if full { SEND } else { FINISH });
                self.active = None;
            }
        }
        None
    }
}
pub fn poll(app: Arc<App>, tx: Sender<Arc<Take>>) {
    let start = Instant::now();
    let reserved = unsafe { RegisterHotKey(null_mut(), 6201, MOD_NOREPEAT, 0x87) } != 0;
    log(format!("F24 reserved {reserved}"));
    let mut b = Button {
        pressed: down(0x87),
        ..Default::default()
    };
    let mut dial = None;
    let mut calibrate = false;
    while !app.stopped() {
        unsafe {
            let mut msg = std::mem::zeroed();
            while PeekMessageW(&mut msg, null_mut(), WM_HOTKEY, WM_HOTKEY, PM_REMOVE) != 0 {}
        }
        let held = down(0x87);
        let disabled = app.flag(PAUSE) || down(27);
        if held && !b.pressed && !disabled {
            calibrate = b.active.is_none() && app.flag(CALIBRATE);
            if app.flag(TURN) || calibrate {
                dial = Dial::open();
                if dial.is_none() {
                    log("BNR1 dial unavailable")
                }
            }
        }
        if let Some(d) = dial.as_mut()
            && !d.poll()
        {
            dial = None
        }
        let steps = dial.as_ref().map_or(0, |d| d.turn.steps);
        if !held || disabled {
            if calibrate {
                app.flags.fetch_and(!CALIBRATE, SeqCst);
                if !disabled
                    && (8..=120).contains(&steps)
                    && dial.as_ref().is_some_and(|d| !d.turn.reverse)
                    && std::fs::write("rotation.txt", steps.to_string()).is_ok()
                {
                    app.limit.store(steps, SeqCst);
                    app.flags.fetch_or(TURN, SeqCst);
                    app.notify(
                        "BNR1 calibrated",
                        &format!("Turn to send enabled at {steps} steps."),
                    );
                } else {
                    app.notify(
                        "Calibration skipped",
                        "Hold the knob and turn clockwise, then release.",
                    )
                }
                calibrate = false;
                b = Button {
                    pressed: held,
                    ..Default::default()
                };
            }
            dial = None;
        }
        if !calibrate {
            let w = if b.press.is_some() || b.active.is_some() || held && !b.pressed {
                target()
            } else {
                None
            };
            let limit = if app.flag(TURN) {
                app.limit.load(SeqCst)
            } else {
                0
            };
            if let Some(t) = b.update(
                held,
                w,
                start.elapsed().as_millis() as u64,
                disabled,
                steps,
                limit,
            ) && tx.send(t).is_err()
            {
                break;
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    if let Some(t) = b.active {
        t.finish(CANCEL)
    }
    if reserved {
        unsafe {
            UnregisterHotKey(null_mut(), 6201);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hold_and_turn() {
        let mut b = Button::default();
        let w = Some((1, 2));
        assert!(b.update(true, w, 0, false, 0, 57).is_none());
        let t = b.update(true, w, 240, false, 0, 57).unwrap();
        b.update(true, w, 300, false, 56, 57);
        assert_eq!(t.status(), RECORD);
        b.update(true, w, 400, false, 57, 57);
        assert_eq!(t.status(), SEND);
        assert!(b.update(true, w, 700, false, 80, 57).is_none());
        assert!(b.update(false, w, 800, false, 80, 57).is_none());
    }
    fn double_tap() -> (Button, Arc<Take>) {
        let mut b = Button::default();
        let w = Some((1, 2));
        for (pressed, t) in [(true, 5), (false, 95), (true, 170)] {
            assert!(b.update(pressed, w, t, false, 0, 57).is_none())
        }
        let t = b.update(false, w, 255, false, 0, 57).unwrap();
        assert!(t.handsfree);
        (b, t)
    }
    #[test]
    fn handsfree() {
        let (mut b, t) = double_tap();
        let w = Some(t.target);
        b.update(true, w, 500, false, 0, 57);
        assert_eq!(t.status(), RECORD);
        b.update(false, w, 580, false, 0, 57);
        assert_eq!(t.status(), FINISH);
        assert!(b.arm.is_none());
    }
    #[test]
    fn handsfree_turn_uses_original_take_once() {
        let (mut b, t) = double_tap();
        let w = Some(t.target);
        b.update(false, w, 400, false, 57, 57);
        assert_eq!(t.progress(), 0.);
        for (time, steps) in [(500, 0), (780, 28), (900, 22), (1200, 56)] {
            assert!(b.update(true, w, time, false, steps, 57).is_none());
            assert_eq!(t.status(), RECORD);
            assert_eq!(t.progress(), steps as f32 / 57.);
        }
        assert!(b.update(true, w, 1300, false, 57, 57).is_none());
        assert_eq!(t.status(), SEND);
        assert_eq!(t.progress(), 1.);
        assert!(b.active.is_none());
        assert!(b.update(true, w, 1600, false, 60, 57).is_none());
        assert!(b.update(false, w, 1800, false, 60, 57).is_none());
        assert_eq!(t.status(), SEND);
        assert!(b.arm.is_none());
    }
    #[test]
    fn handsfree_turn_guards() {
        for (focus, off, steps, limit, time, expected) in [
            (true, false, 56, 57, 1000, FINISH),
            (true, false, 57, 57, 560, FINISH),
            (true, false, 57, 0, 1000, FINISH),
            (true, true, 57, 57, 1000, CANCEL),
            (false, false, 57, 57, 1000, CANCEL),
        ] {
            let (mut b, t) = double_tap();
            b.update(true, Some(t.target), 500, false, 0, limit);
            b.update(false, focus.then_some(t.target), time, off, steps, limit);
            assert_eq!(t.status(), expected);
        }
    }
    #[test]
    fn focus_and_cancel() {
        for (w, off, steps, expected) in [
            (Some((1, 2)), false, 3, FINISH),
            (None, false, 57, CANCEL),
            (Some((1, 2)), true, 57, CANCEL),
        ] {
            let mut b = Button::default();
            b.update(true, Some((1, 2)), 0, false, 0, 57);
            let t = b.update(true, Some((1, 2)), 250, false, 0, 57).unwrap();
            b.update(false, w, 500, off, steps, 57);
            assert_eq!(t.status(), expected)
        }
    }
    #[test]
    fn dial_steps() {
        let mut d = Turn::default();
        for n in [233, 233, 0, 233, 0, 234, 0] {
            d.report([3, n, 0])
        }
        assert_eq!(d.steps, 1);
    }
}

#[test]
fn tap_silent() {
    let mut b = Button::default();
    let w = Some((1, 2));
    for (held, time) in [
        (true, 0),
        (false, 120),
        (false, 540),
        (true, 550),
        (false, 640),
    ] {
        assert!(b.update(held, w, time, false, 0, 0).is_none())
    }
}
