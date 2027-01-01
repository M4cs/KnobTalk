use std::{
    fs,
    io::Write,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI8, AtomicU8, AtomicU32, Ordering::SeqCst},
    },
    time::Instant,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
pub type Target = (isize, isize);
pub const RECORD: u8 = 0;
pub const FINISH: u8 = 1;
pub const SEND: u8 = 2;
pub const CANCEL: u8 = 3;
pub const SOUND: u32 = 1;
pub const FILTER: u32 = 2;
pub const EDIT: u32 = 4;
pub const ROLL: u32 = 8;
pub const TURN: u32 = 16;
pub const PAUSE: u32 = 32;
pub const CALIBRATE: u32 = 64;

pub fn log(msg: impl AsRef<str>) {
    let mut t = Default::default();
    unsafe { GetLocalTime(&mut t) };
    if let Ok(mut out) = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open("status.log")
    {
        let _ = writeln!(
            out,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02},{:03} {}",
            t.wYear,
            t.wMonth,
            t.wDay,
            t.wHour,
            t.wMinute,
            t.wSecond,
            t.wMilliseconds,
            msg.as_ref()
        );
    }
}
pub struct Take {
    pub target: Target,
    pub handsfree: bool,
    pub start: Instant,
    pub end: AtomicU8,
    pub steps: AtomicU32,
    pub limit: u32,
    pub result: AtomicI8,
    pub meter: Mutex<Vec<f32>>,
    pub mic: AtomicBool,
}
impl Take {
    pub fn new(target: Target, handsfree: bool, limit: u32) -> Arc<Self> {
        Arc::new(Self {
            target,
            handsfree,
            start: Instant::now(),
            end: AtomicU8::new(RECORD),
            steps: AtomicU32::new(0),
            limit,
            result: AtomicI8::new(0),
            meter: Mutex::new(Vec::new()),
            mic: AtomicBool::new(false),
        })
    }
    pub fn status(&self) -> u8 {
        self.end.load(SeqCst)
    }
    pub fn finish(&self, mode: u8) {
        self.end.store(mode, SeqCst);
    }
    pub fn progress(&self) -> f32 {
        (self.steps.load(SeqCst) as f32 / self.limit.max(1) as f32).min(1.)
    }
}
pub struct App {
    pub quit: AtomicBool,
    pub flags: AtomicU32,
    pub limit: AtomicU32,
    pub current: Mutex<Option<Arc<Take>>>,
    pub notice: Mutex<Option<(String, String)>>,
    pub status: Mutex<String>,
}
impl App {
    pub fn new() -> Arc<Self> {
        let limit = fs::read_to_string("rotation.txt")
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|x| (8..=120).contains(x))
            .unwrap_or(0);
        Arc::new(Self {
            quit: AtomicBool::new(false),
            flags: AtomicU32::new(SOUND | FILTER | EDIT | ROLL | if limit != 0 { TURN } else { 0 }),
            limit: AtomicU32::new(limit),
            current: Mutex::new(None),
            notice: Mutex::new(None),
            status: Mutex::new("Warming up".into()),
        })
    }
    pub fn flag(&self, bit: u32) -> bool {
        self.flags.load(SeqCst) & bit != 0
    }
    pub fn stopped(&self) -> bool {
        self.quit.load(SeqCst)
    }
    pub fn set(&self, s: &str) {
        *self.status.lock().unwrap() = s.into();
    }
    pub fn notify(&self, title: &str, body: &str) {
        *self.notice.lock().unwrap() = Some((title.into(), body.into()));
    }
    pub fn shutdown(&self) {
        self.quit.store(true, SeqCst);
        if let Some(t) = self.current.lock().unwrap().as_ref() {
            t.finish(CANCEL);
        }
    }
}
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
