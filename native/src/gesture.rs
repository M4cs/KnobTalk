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
    fn key(&mut self, id: usize) {
        match id {
            CW => self.steps = self.steps.saturating_add(1),
            CCW => {
                self.steps = self.steps.saturating_sub(1);
                self.reverse = true;
            }
            _ => {}
        }
    }
    fn report(&mut self, bytes: [u8; 3]) {
        let code = u16::from_le_bytes([bytes[1], bytes[2]]);
        if code != self.last {
            match code {
                0xe9 => self.key(CW),
                0xea => self.key(CCW),
                _ => {}
            }
        }
        self.last = code;
    }
}
// The legacy volume mapping uses only the BNR1 consumer-control interface.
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

const AFTER_RELEASE_MS: u64 = 10_000;
#[derive(Default)]
struct Button {
    pressed: bool,
    press: Option<(u64, Target, bool)>,
    arm: Option<(u64, Target)>,
    active: Option<Arc<Take>>,
    after: Option<(u64, Arc<Take>)>,
}
impl Button {
    fn disarm(&mut self) {
        if let Some((_, t)) = self.after.take() {
            t.armed.store(false, SeqCst)
        }
    }
    fn update(
        &mut self,
        held: bool,
        focus: Option<Target>,
        now: u64,
        disabled: bool,
        steps: u32,
        limit: u32,
    ) -> Option<Arc<Take>> {
        let rising = held && !self.pressed;
        let falling = !held && self.pressed;
        self.pressed = held;
        if disabled
            || self.active.as_ref().is_some_and(|t| t.status() != RECORD)
            || self.press.is_some_and(|(_, w, _)| Some(w) != focus)
        {
            if let Some(t) = self.active.take() {
                t.finish(CANCEL)
            }
            self.disarm();
            self.press = None;
            self.arm = None;
            return None;
        }
        if let Some((deadline, t)) = &self.after {
            if rising
                || now > *deadline
                || !t.armed.load(SeqCst)
                || t.limit != limit
                || t.status() != FINISH
            {
                self.disarm();
            } else {
                t.steps.store(steps, SeqCst);
                if steps >= limit {
                    finish_turn(t, focus);
                    self.after = None;
                }
                return None;
            }
        }
        if let Some(t) = &self.active {
            if focus.is_none_or(|w| w.0 != t.target.0) {
                t.away.store(true, SeqCst)
            }
            if t.handsfree {
                let can_turn = limit > 0 && t.limit == limit;
                t.steps.store(if can_turn { steps } else { 0 }, SeqCst);
                if rising {
                    t.finish(FINISH);
                    self.active = None;
                } else if can_turn && steps >= limit {
                    finish_turn(t, focus);
                    self.active = None;
                }
            } else if falling {
                // The press never counts as part of a turn. Capture stops now,
                // even if Ultra still has buffered speech to finish decoding.
                t.steps.store(0, SeqCst);
                if limit > 0 && limit == t.limit {
                    t.armed.store(true, SeqCst);
                    self.after = Some((now + AFTER_RELEASE_MS, t.clone()));
                }
                t.finish(FINISH);
                self.active = None;
            }
            return None;
        }
        if rising && let Some(w) = focus {
            let second = self
                .arm
                .take()
                .is_some_and(|(at, prev)| now - at <= 360 && prev == w);
            self.press = Some((now, w, second))
        }
        if let Some((at, w, second)) = self.press {
            let hold = held && now - at >= 240;
            if hold || falling {
                self.press = None;
                if hold || second && now - at < 240 {
                    let t = Take::new(w, !hold, limit);
                    self.active = Some(t.clone());
                    return Some(t);
                }
                if now - at < 240 {
                    self.arm = Some((now, w))
                }
            }
        }
        None
    }
}
fn finish_turn(t: &Take, focus: Option<Target>) {
    if focus == Some(t.target) {
        t.finish(SEND)
    } else {
        t.result.store(-1, SeqCst);
        t.armed.store(false, SeqCst);
        t.finish(FINISH)
    }
}
const CW: usize = 6204;
const CCW: usize = 6205;
fn reserve_keys() -> bool {
    unsafe {
        if RegisterHotKey(null_mut(), CW as i32, MOD_NOREPEAT, VK_F23 as u32) == 0 {
            return false;
        }
        if RegisterHotKey(null_mut(), CCW as i32, MOD_NOREPEAT, VK_F22 as u32) == 0 {
            UnregisterHotKey(null_mut(), CW as i32);
            return false;
        }
        true
    }
}
fn release_keys() {
    unsafe {
        UnregisterHotKey(null_mut(), CW as i32);
        UnregisterHotKey(null_mut(), CCW as i32);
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
    let mut dial: Option<Box<Dial>> = None;
    let mut calibration = None;
    let mut tail_until = 0;
    let mut opening = false;
    let mut use_keys = app.flag(KEYS);
    let mut keys = Turn::default();
    let mut key_reserved = false;
    let mut key_request = false;
    let mut tick = crate::tick::Feedback::new();
    while !app.stopped() {
        let now = start.elapsed().as_millis() as u64;
        let held = down(0x87);
        let disabled = app.flag(PAUSE) || down(27);
        let tracking = calibration.is_some()
            || b.after.is_some()
            || b.active.as_ref().is_some_and(|t| t.handsfree);
        if !tracking || use_keys != app.flag(KEYS) {
            keys = Turn::default()
        }
        use_keys = app.flag(KEYS);
        let request = !disabled && (app.flag(TURN) || app.flag(CALIBRATE));
        if request != key_request {
            if request {
                key_reserved = reserve_keys();
                log(format!("F23/F22 reserved {key_reserved}"));
                if !key_reserved {
                    app.notify(
                        "Rotation keys unavailable",
                        "Another app may already use F23 or F22.",
                    )
                }
            } else if key_reserved {
                release_keys();
                key_reserved = false;
            }
            key_request = request;
        }
        unsafe {
            let mut msg = std::mem::zeroed();
            while PeekMessageW(&mut msg, null_mut(), WM_HOTKEY, WM_HOTKEY, PM_REMOVE) != 0 {
                if key_reserved && tracking && matches!(msg.wParam, CW | CCW) {
                    if !use_keys {
                        // Automatic one-way migration. Never combine detents from
                        // two input sources in one confirmation.
                        use_keys = true;
                        app.flags.fetch_or(KEYS, SeqCst);
                        app.save_dial(KEYS);
                        dial = None;
                        log("F23/F22 rotation selected");
                    }
                    keys.key(msg.wParam)
                }
            }
        }
        let limit = if app.flag(TURN) {
            app.limit.load(SeqCst)
        } else {
            0
        };
        if app.flag(CALIBRATE) && calibration.is_none() && b.active.is_none() {
            b.disarm();
            calibration = Some(now + 20_000);
            keys = Turn::default();
            if let Some(d) = &mut dial {
                d.turn = Turn::default()
            }
        }
        if let Some(d) = dial.as_mut()
            && !d.poll()
        {
            dial = None;
            log("BNR1 dial disconnected");
        }
        let source = if use_keys {
            Some(&keys)
        } else {
            dial.as_ref().map(|d| &d.turn)
        };
        let steps = source.map_or(0, |t| t.steps);
        tick.update(tracking && !disabled && app.flag(TICKS), steps);
        if let Some(deadline) = calibration {
            if held || disabled || now > deadline || !app.flag(CALIBRATE) {
                if held
                    && !disabled
                    && now <= deadline
                    && app.flag(CALIBRATE)
                    && (8..=120).contains(&steps)
                    && source.is_some_and(|t| !t.reverse)
                    && std::fs::write("rotation.txt", steps.to_string()).is_ok()
                {
                    app.limit.store(steps, SeqCst);
                    app.flags.fetch_or(TURN, SeqCst);
                    app.notify(
                        "BNR1 calibrated",
                        &format!("Turn to send enabled at {steps} steps."),
                    );
                } else {
                    app.notify("Calibration skipped", "Previous threshold kept.")
                }
                app.flags.fetch_and(!CALIBRATE, SeqCst);
                calibration = None;
                b = Button {
                    pressed: held,
                    ..Default::default()
                };
            }
        } else {
            let focus = if b.press.is_some()
                || b.active.is_some()
                || b.after.is_some()
                || held && !b.pressed
            {
                target()
            } else {
                None
            };
            let was_active = b.active.is_some() || b.after.is_some();
            // A click can change web inputs within a single renderer between words.
            if let Some(t) = &b.active
                && down(1)
            {
                t.away.store(true, SeqCst);
            }
            let release = !held && b.pressed;
            let next = b.update(held, focus, now, disabled, steps, limit);
            if release && let Some(d) = &mut dial {
                d.turn = Turn::default()
            }
            if was_active && b.active.is_none() && b.after.is_none() && steps > 0 {
                // Avoid leaking the last few detents into system volume.
                tail_until = now + 450;
            }
            if let Some(t) = next
                && tx.send(t).is_err()
            {
                break;
            }
        }
        let need = !disabled
            && !use_keys
            && (calibration.is_some()
                || now < tail_until
                || limit > 0 && (b.active.is_some() || b.after.is_some()));
        if need && !opening {
            dial = Dial::open();
            if dial.is_none() {
                log("BNR1 dial unavailable");
                app.notify(
                    "Turn unavailable",
                    "The dial could not be reserved. Stop with the button.",
                );
            }
        }
        if !need {
            dial = None
        }
        opening = need;
        thread::sleep(Duration::from_millis(5));
    }
    b.disarm();
    if key_reserved {
        release_keys()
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
    const W: Option<Target> = Some((1, 2));
    fn hold() -> (Button, Arc<Take>) {
        let mut b = Button::default();
        b.update(true, W, 0, false, 0, 29);
        let t = b.update(true, W, 240, false, 0, 29).unwrap();
        assert!(!t.handsfree);
        (b, t)
    }
    fn released() -> (Button, Arc<Take>) {
        let (mut b, t) = hold();
        b.update(true, W, 450, false, 60, 29);
        assert_eq!(t.status(), RECORD);
        b.update(false, W, 500, false, 60, 29);
        assert_eq!(t.status(), FINISH);
        assert!(t.armed.load(SeqCst));
        assert_eq!(t.progress(), 0.);
        (b, t)
    }
    fn double_tap() -> (Button, Arc<Take>) {
        let mut b = Button::default();
        for (pressed, at) in [(true, 5), (false, 95), (true, 170)] {
            assert!(b.update(pressed, W, at, false, 0, 29).is_none())
        }
        let t = b.update(false, W, 255, false, 0, 29).unwrap();
        assert!(t.handsfree);
        (b, t)
    }
    #[test]
    fn tap_silent() {
        let mut b = Button::default();
        for (held, time) in [
            (true, 0),
            (false, 120),
            (false, 540),
            (true, 550),
            (false, 640),
        ] {
            assert!(b.update(held, W, time, false, 0, 29).is_none())
        }
    }
    #[test]
    fn release_then_turn_once() {
        let (mut b, t) = released();
        for (at, n) in [(600, 19), (700, 12), (10499, 28)] {
            b.update(false, W, at, false, n, 29);
            assert_eq!(t.progress(), n as f32 / 29.);
            assert_eq!(t.status(), FINISH);
        }
        b.update(false, W, 10500, false, 29, 29);
        assert_eq!(t.status(), SEND);
        assert!(b.after.is_none());
        b.update(false, W, 10600, false, 70, 29);
        assert!(b.active.is_none());
    }
    #[test]
    fn post_release_expiration_and_cancel() {
        for (pressed, off, time, limit) in [
            (false, false, 10501, 29),
            (false, true, 700, 29),
            (true, false, 700, 29),
            (false, false, 800, 0),
        ] {
            let (mut b, t) = released();
            b.update(pressed, W, time, off, 29, limit);
            assert!(!t.armed.load(SeqCst));
            assert_eq!(t.status(), FINISH);
            assert!(b.after.is_none());
        }
    }
    #[test]
    fn handsfree_turn_without_press() {
        let (mut b, t) = double_tap();
        b.update(false, W, 300, false, 28, 29);
        assert_eq!(t.status(), RECORD);
        b.update(false, W, 600, false, 29, 29);
        assert_eq!(t.status(), SEND);
        assert!(b.active.is_none());
        assert!(b.after.is_none())
    }
    #[test]
    fn handsfree_tap_only_stops() {
        let (mut b, t) = double_tap();
        b.update(true, W, 500, false, 0, 29);
        b.update(false, W, 580, false, 0, 29);
        assert_eq!(t.status(), FINISH);
        assert!(b.arm.is_none() && b.after.is_none());
    }
    #[test]
    fn app_switch_and_guarded_send() {
        for (mut b, t) in [double_tap(), released()] {
            b.update(false, None, 600, false, 0, 29);
            assert_ne!(t.status(), CANCEL);
            b.update(false, Some((9, 10)), 700, false, 29, 29);
            assert_eq!(t.status(), FINISH);
            assert_eq!(t.result.load(SeqCst), -1);
            b.update(false, W, 800, false, 29, 29);
            assert_eq!(t.status(), FINISH);
        }
    }
    #[test]
    fn both_modes_survive_focus_loss() {
        for (mut b, t) in [double_tap(), hold()] {
            for focus in [None, Some((9, 10)), W] {
                b.update(!t.handsfree, focus, 500, false, 0, 29);
                assert_eq!(t.status(), RECORD);
            }
            assert!(t.away.load(SeqCst));
            b.update(!t.handsfree, W, 700, true, 29, 29);
            assert_eq!(t.status(), CANCEL)
        }
    }
    #[test]
    fn rotation_keys_per_step() {
        let (mut b, t) = released();
        let mut keys = Turn::default();
        for id in [CCW, CW, CW, CCW, 6201, 6202, 6203] {
            keys.key(id)
        }
        assert_eq!(keys.steps, 1);
        for i in 2..=29 {
            keys.key(CW);
            b.update(false, W, 500 + i * 30, false, keys.steps, 29);
            assert_eq!(t.status(), if i == 29 { SEND } else { FINISH });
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
