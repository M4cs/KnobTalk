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

// The worker consumes these in order so a turn can never overtake the
// final dictation pass or be dropped by a later tap.
pub enum Action {
    Record(Arc<Take>),
    Enter(Arc<Take>),
}

const AFTER_STOP_MS: u64 = 10_000;
#[derive(Default)]
struct Button {
    pressed: bool,
    last_tap: Option<u64>,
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
    ) -> Option<Action> {
        let rising = held && !self.pressed;
        self.pressed = held;
        let tap = rising
            && self
                .last_tap
                .is_none_or(|last| now.saturating_sub(last) >= 75);
        if tap {
            self.last_tap = Some(now);
        }
        if disabled || self.active.as_ref().is_some_and(|t| t.status() != RECORD) {
            if let Some(t) = self.active.take() {
                t.finish(CANCEL);
            }
            self.disarm();
            return None;
        }
        if let Some((deadline, t)) = &self.after {
            if tap
                || now > *deadline
                || !t.armed.load(SeqCst)
                || t.limit != limit
                || t.status() != FINISH
            {
                self.disarm();
            } else {
                t.steps.store(steps, SeqCst);
                if steps >= limit {
                    let (_, take) = self.after.take().unwrap();
                    take.finish(SEND);
                    return Some(Action::Enter(take));
                }
                return None;
            }
        }
        if let Some(t) = &self.active {
            if focus.is_none_or(|w| w.0 != t.target.0) {
                t.away.store(true, SeqCst)
            }
            let can_turn = limit > 0 && t.limit == limit;
            if tap {
                // Stopping always wins over a simultaneous last step. Start
                // the ten-second window with a fresh, empty dial.
                t.steps.store(0, SeqCst);
                if can_turn {
                    t.armed.store(true, SeqCst);
                    self.after = Some((now + AFTER_STOP_MS, t.clone()));
                }
                t.finish(FINISH);
                self.active = None;
            } else if can_turn {
                t.steps.store(steps, SeqCst);
                if steps >= limit {
                    let take = self.active.take().unwrap();
                    take.finish(SEND);
                    return Some(Action::Enter(take));
                }
            }
            return None;
        }
        if tap && let Some(w) = focus {
            let t = Take::new(w, limit);
            self.active = Some(t.clone());
            return Some(Action::Record(t));
        }
        None
    }
}
// A complete dial is a physical-key equivalent. Do not read the
// foreground field, the transcript or the current keyboard modifiers here.
fn enter_pair() -> [INPUT; 2] {
    [0, KEYEVENTF_KEYUP].map(|flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_RETURN,
                wScan: 0x1c,
                dwFlags: flags,
                ..Default::default()
            },
        },
    })
}
pub fn press_enter() -> bool {
    let pair = enter_pair();
    unsafe {
        let sent = SendInput(2, pair.as_ptr(), size_of::<INPUT>() as _);
        // If Windows accepted only key-down, release it without repeating the press.
        sent == 2 || (sent == 1 && SendInput(1, &pair[1], size_of::<INPUT>() as _) == 1)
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
pub fn poll(app: Arc<App>, tx: Sender<Action>) {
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
        let mut held = down(0x87);
        let disabled = app.flag(PAUSE) || down(27);
        let tracking = calibration.is_some() || b.after.is_some() || b.active.is_some();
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
                // A brief F24 tap may begin and end within one polling interval.
                if reserved && msg.wParam == 6201 && !b.pressed {
                    held = true;
                }
                if key_reserved && tracking && matches!(msg.wParam, CW | CCW) {
                    if !use_keys {
                        // Automatic one-way migration. Never combine detents from
                        // two input sources in one confirmation.
                        use_keys = true;
                        app.flags.fetch_or(KEYS, SeqCst);
                        app.save_setting(KEYS);
                        dial = None;
                        log("F23/F22 rotation selected");
                    }
                    keys.key(msg.wParam)
                }
            }
        }
        let limit = if app.flag(TURN) { app.turn_steps() } else { 0 };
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
        let on = calibration.is_some()
            || limit > 0
                && (b.active.is_some()
                    || b.after
                        .as_ref()
                        .is_some_and(|(end, t)| now <= *end && t.armed.load(SeqCst)));
        if held && !b.pressed {
            tick.reset();
        } else {
            tick.update(
                on && !disabled && app.flag(TICKS),
                steps,
                if calibration.is_some() { 0 } else { limit },
            );
        }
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
                    if app.flags.fetch_and(!SHORT, SeqCst) & SHORT != 0 {
                        app.save_setting(SHORT);
                    }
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
            let focus = if b.active.is_some() || b.after.is_some() || held && !b.pressed {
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
            let recording = b.active.is_some();
            let next = b.update(held, focus, now, disabled, steps, limit);
            if matches!(next, Some(Action::Record(_))) || (recording && b.after.is_some()) {
                keys = Turn::default();
                if let Some(d) = &mut dial {
                    d.turn = Turn::default();
                }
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
    fn start(limit: u32) -> (Button, Arc<Take>) {
        let mut b = Button::default();
        let Action::Record(t) = b.update(true, W, 0, false, 0, limit).unwrap() else {
            panic!("expected record")
        };
        b.update(false, W, 90, false, 0, limit);
        assert_eq!(t.status(), RECORD);
        (b, t)
    }
    fn stopped(limit: u32) -> (Button, Arc<Take>) {
        let (mut b, t) = start(limit);
        b.update(false, W, 400, false, limit - 1, limit);
        b.update(true, W, 500, false, limit, limit);
        assert_eq!(t.status(), FINISH);
        assert!(t.armed.load(SeqCst));
        assert_eq!(t.progress(), 0.);
        b.update(false, W, 550, false, 0, limit);
        (b, t)
    }
    #[test]
    fn tap_toggles_once_per_press() {
        let mut b = Button::default();
        let Action::Record(t) = b.update(true, W, 0, false, 0, 10).unwrap() else {
            panic!("expected record")
        };
        for (held, at) in [(false, 12), (true, 20), (true, 900), (false, 950)] {
            assert!(b.update(held, W, at, false, 0, 10).is_none());
            assert_eq!(t.status(), RECORD);
        }
        b.update(true, W, 1100, false, 0, 10);
        assert_eq!(t.status(), FINISH);
        assert!(b.update(true, W, 1420, false, 0, 10).is_none());
        b.update(false, W, 1460, false, 0, 10);
        let Action::Record(next) = b.update(true, W, 1600, false, 10, 10).unwrap() else {
            panic!("expected record")
        };
        assert_eq!(next.status(), RECORD);
        assert!(!t.armed.load(SeqCst));
        assert_eq!(next.progress(), 0.);
    }
    #[test]
    fn turn_during_or_after_dictation() {
        assert_eq!(turn_limit(0, true), 0);
        assert_eq!(turn_limit(8, true), 8);
        assert_eq!(turn_limit(29, false), 29);
        assert_eq!(turn_limit(29, true), 10);
        for limit in [10, 29] {
            for (mut b, t) in [start(limit), stopped(limit)] {
                let initial = t.status();
                for (i, n) in [1, limit - 1, limit - 3, limit - 1].into_iter().enumerate() {
                    b.update(false, W, 600 + i as u64 * 50, false, n, limit);
                    assert_eq!(t.progress(), n as f32 / limit as f32);
                    assert_eq!(t.status(), initial);
                }
                b.update(false, W, 10500, false, limit, limit);
                assert_eq!(t.status(), SEND);
                assert_eq!(t.progress(), 1.);
                assert!(b.active.is_none() && b.after.is_none());
                assert!(b.update(false, W, 10510, false, limit + 1, limit).is_none());
            }
        }
    }
    #[test]
    fn stop_expiration_and_cancel() {
        for (off, time, limit) in [(false, 10501, 10), (true, 800, 10), (false, 900, 0)] {
            let (mut b, t) = stopped(10);
            b.update(false, W, time, off, 10, limit);
            assert!(!t.armed.load(SeqCst));
            assert_eq!(t.status(), FINISH);
            assert!(b.after.is_none());
        }
        let (mut b, t) = start(0);
        b.update(false, W, 800, false, 100, 0);
        assert_eq!(t.status(), RECORD);
        b.update(true, W, 850, false, 100, 0);
        assert_eq!(t.status(), FINISH);
        assert!(b.after.is_none());
    }
    #[test]
    fn one_enter_anywhere() {
        for focus in [W, Some((9, 10)), Some((1, 99)), None] {
            for (mut b, t) in [start(10), stopped(10)] {
                assert!(b.update(false, focus, 600, false, 9, 10).is_none());
                let Some(Action::Enter(sent)) = b.update(false, focus, 700, false, 10, 10) else {
                    panic!("expected Enter")
                };
                assert!(Arc::ptr_eq(&sent, &t));
                assert_eq!(t.status(), SEND);
                assert!(b.update(false, W, 800, false, 11, 10).is_none());
                assert!(matches!(
                    b.update(true, W, 990, false, 12, 10),
                    Some(Action::Record(_))
                ));
            }
        }
    }
    #[test]
    fn normal_enter_down_up() {
        for (i, event) in enter_pair().iter().enumerate() {
            assert_eq!(event.r#type, INPUT_KEYBOARD);
            let key = unsafe { event.Anonymous.ki };
            assert_eq!(key.wVk, VK_RETURN);
            assert_eq!(key.wScan, 0x1c);
            assert_eq!(key.dwFlags, if i == 0 { 0 } else { KEYEVENTF_KEYUP });
        }
    }
    #[test]
    fn recording_survives_focus_loss() {
        let (mut b, t) = start(10);
        for focus in [None, Some((9, 10)), W] {
            b.update(false, focus, 500, false, 0, 10);
            assert_eq!(t.status(), RECORD);
        }
        assert!(t.away.load(SeqCst));
        b.update(false, W, 700, true, 10, 10);
        assert_eq!(t.status(), CANCEL);
    }
    #[test]
    fn rotation_keys_per_step() {
        let (mut b, t) = stopped(29);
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
    fn short_turn_with_reverse_steps() {
        let limit = turn_limit(29, true);
        for (mut b, t) in [start(limit), stopped(limit)] {
            let mut keys = Turn::default();
            for i in 0..14 {
                keys.key(if (9..11).contains(&i) { CCW } else { CW });
                b.update(false, W, 600 + i * 30, false, keys.steps, limit);
                assert_eq!(t.progress(), keys.steps as f32 / 10.);
                assert_eq!(t.status() == SEND, i == 13);
            }
            assert!(b.active.is_none() && b.after.is_none());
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
