use crate::{
    cpu::*,
    dsp::*,
    edits::*,
    gpu::Worker,
    state::*,
    verify::{Delivery, Field},
};
use anyhow::{Result, anyhow, ensure};
use cpal::{Stream, traits::*};
use parakeet_rs::{ParakeetTDT, Transcriber};
use std::{
    sync::{Arc, atomic::Ordering::SeqCst, mpsc::*},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT};
struct Block {
    stamp: f64,
    rate: usize,
    data: Vec<f32>,
    reference: bool,
}
fn stream(t: Arc<Take>, tx: Sender<Block>, reference: bool) -> Result<Stream> {
    let h = cpal::default_host();
    let dev = if reference {
        h.default_output_device()
    } else {
        h.default_input_device()
    }
    .ok_or_else(|| anyhow!("no device"))?;
    let cfg = if reference {
        dev.default_output_config()?
    } else {
        dev.default_input_config()?
    };
    let rate = cfg.sample_rate().0 as usize;
    let n = cfg.channels() as usize;
    let mut clock = -1.;
    let other = t.clone();
    let handle = dev.build_input_stream(
        &cfg.into(),
        move |x: &[f32], _: &cpal::InputCallbackInfo| {
            if t.status() != RECORD || x.is_empty() {
                return;
            }
            let now = t.start.elapsed().as_secs_f64();
            if (now - clock).abs() > 0.065 {
                clock = now
            }
            let dt = (x.len() / n) as f64 / rate as f64;
            let data: Vec<f32> = if reference {
                x.chunks_exact(n)
                    .map(|v| v.iter().sum::<f32>() / n as f32)
                    .collect()
            } else {
                let mut levels = vec![0.; n];
                for row in x.chunks_exact(n) {
                    for (e, v) in levels.iter_mut().zip(row) {
                        *e += v * v
                    }
                }
                let ch = (0..n)
                    .max_by(|&i, &j| levels[i].total_cmp(&levels[j]))
                    .unwrap_or(0);
                let data: Vec<_> = x.chunks_exact(n).map(|v| v[ch]).collect();
                if let Ok(mut meter) = t.meter.try_lock() {
                    meter.clone_from(&data)
                }
                t.mic.store(true, SeqCst);
                data
            };
            let _ = tx.send(Block {
                stamp: clock - dt,
                rate,
                data,
                reference,
            });
            clock += dt;
        },
        move |_| {
            if !reference {
                other.finish(CANCEL);
                log("Microphone disconnected")
            } else {
                log("Playback disconnected")
            }
        },
        None,
    )?;
    handle.play()?;
    Ok(handle)
}
fn capture(t: Arc<Take>, tx: Sender<Block>, flags: u32) {
    let Ok(mic) = stream(t.clone(), tx.clone(), false) else {
        log("Mic unavailable");
        t.finish(CANCEL);
        return;
    };
    let reference = if flags & FILTER != 0 {
        stream(t.clone(), tx, true)
            .map_err(|_| log("Playback unavailable"))
            .ok()
    } else {
        None
    };
    let mut first = true;
    while t.status() == RECORD {
        if first && t.mic.load(SeqCst) {
            first = false;
            log(format!(
                "Mic started in {} ms, reference {}",
                t.start.elapsed().as_millis(),
                reference.is_some()
            ));
            if flags & SOUND != 0 {
                unsafe {
                    PlaySoundW(
                        wide("ready.wav").as_ptr(),
                        std::ptr::null_mut(),
                        SND_FILENAME | SND_ASYNC | SND_NODEFAULT,
                    );
                }
            }
        }
        if t.start.elapsed().as_secs() >= 300 || first && t.start.elapsed().as_millis() > 1500 {
            t.finish(CANCEL);
            break;
        }
        thread::sleep(Duration::from_millis(4))
    }
    drop((mic, reference))
}
pub fn decode(m: &mut ParakeetTDT, mut x: Vec<f32>, end: bool) -> Result<String> {
    let gain = (0.77 / peak(&x).max(0.001)).min(20.);
    for v in &mut x {
        *v *= gain
    }
    let min = x.len() + if end { 1600 } else { 480 };
    let pad = [128, 256, 384, 512, 640, 992, 1152, 1280, 1408, 1536, 1664]
        .into_iter()
        .map(|k| k * 160 - 1)
        .find(|&k| k >= min)
        .unwrap_or(min);
    x.resize(pad, 0.);
    Ok(m.transcribe_samples(x, 16000, 1, None)
        .map_err(|e| anyhow!("{e}"))?
        .text)
}
fn accept(s: &str, level: u8) -> bool {
    let short = s
        .trim()
        .trim_end_matches([' ', '.', ',', '?', '!'])
        .to_lowercase();
    level > 0
        && (level == 2
            || !(matches!(
                short.as_str(),
                "yeah"
                    | "yep"
                    | "yes"
                    | "uh"
                    | "ah"
                    | "um"
                    | "okay"
                    | "ok"
                    | "you"
                    | "oh"
                    | "no"
                    | "thanks"
                    | "thank you"
            ) || short.starts_with("hm") && short[1..].chars().all(|c| c == 'm')))
}
#[derive(Default)]
struct Segment {
    start: f64,
    rate: usize,
    data: Vec<f32>,
    quiet: usize,
    peak: f32,
    last: usize,
    level: u8,
}
impl Segment {
    fn add(&mut self, b: Block) {
        if self.data.is_empty() {
            self.start = b.stamp;
            self.rate = b.rate
        }
        let p = peak(&b.data);
        self.peak = self.peak.max(p);
        self.quiet = if p < (self.peak * 0.055).clamp(0.002, 0.012) {
            self.quiet + b.data.len()
        } else {
            0
        };
        self.data.extend(b.data)
    }
    fn due(&self, end: bool) -> Option<bool> {
        let rate = self.rate.max(1) as f32;
        let secs = self.data.len() as f32 / rate;
        let pause = self.quiet as f32 / rate;
        if end || secs > 1.1 && pause > 0.49 || secs > 7. && pause > 0.24 || secs >= 16. {
            Some(true)
        } else if secs >= 0.38
            && (self.data.len() - self.last) as f32 / rate >= 0.235
            && pause < 0.36
        {
            Some(false)
        } else {
            None
        }
    }
    fn run(
        &mut self,
        refs: &[Block],
        echo: &mut Echo,
        vad: &mut Vad,
        m: &mut Worker,
        end: bool,
    ) -> Result<Option<String>> {
        self.last = self.data.len();
        if self.peak < 0.002 || self.last * 100 < 18 * self.rate {
            return Ok(None);
        }
        let mut x = convert(&self.data, self.rate);
        if let Some(b) = refs.first() {
            let mut buf = vec![0.; (x.len() * b.rate).div_ceil(16000)];
            for item in refs {
                let offset = ((item.stamp - self.start) * b.rate as f64).round() as isize;
                let i = offset.max(0) as usize;
                let j = (-offset).max(0) as usize;
                if i >= buf.len() || j >= item.data.len() {
                    continue;
                }
                let n = (buf.len() - i).min(item.data.len() - j);
                buf[i..i + n].copy_from_slice(&item.data[j..j + n]);
            }
            if peak(&buf) > 0.0001 {
                let r = convert(&buf, b.rate);
                let n = x.len();
                echo.clean(&mut x, &r[..n]);
            }
        }
        if peak(&x) < 0.002 {
            return Ok(None);
        }
        if self.level < 2 {
            self.level = self.level.max(vad.evidence(&x)?)
        }
        if self.level == 0 {
            return Ok(None);
        }
        let s = m.decode(&x, end)?;
        Ok(accept(&s, self.level).then_some(s))
    }
}
struct Pending {
    field: Field,
    written: String,
    auto: bool,
    since: Instant,
}
impl Pending {
    fn poll(&mut self, app: &App) -> bool {
        let Some(want) = app.held.lock().unwrap().clone() else {
            return true;
        };
        if self.since.elapsed() >= Duration::from_secs(300) {
            app.held.lock().unwrap().take();
            log("Held draft expired");
            return true;
        }
        if !self.auto || app.flag(PAUSE) {
            return false;
        }
        match self.field.deliver(&self.written, &want) {
            Delivery::Applied => {
                app.held.lock().unwrap().take();
                log("Original field caught up");
                true
            }
            Delivery::Waiting => false,
            _ => {
                self.auto = false;
                app.notify(
                    "Draft held",
                    "The original field couldn't verify the edit. Review the draft from the tray.",
                );
                false
            }
        }
    }
}
struct Engine {
    vad: Vad,
    judge: Option<Judge>,
    asr: Option<Worker>,
    pending: Option<Pending>,
    confirm: Option<Confirmation>,
}
struct Confirmation {
    take: Arc<Take>,
    field: Field,
    written: String,
    blocked: bool,
}
impl Confirmation {
    fn finish(self, app: &App) {
        let t = &self.take;
        if t.status() == SEND {
            let ok = !self.blocked
                && !app.stopped()
                && !app.flag(PAUSE)
                && app.flag(TURN)
                && self.field.submit(&self.written).is_ok();
            t.result.store(if ok { 1 } else { -1 }, SeqCst);
            if !ok {
                app.notify(
                    "Send skipped",
                    "Check the original field and text before sending.",
                )
            }
            log(format!("Turn submit {ok}"));
        } else if t.result.load(SeqCst) < 0 {
            app.notify(
                "Send skipped",
                "Return to the original field before turning to send.",
            );
        }
    }
}
impl Engine {
    fn dictate(&mut self, app: &App, t: &Arc<Take>, rx: Receiver<Block>, flags: u32) -> Result<()> {
        let mut field = Field::new(t)?;
        if self.asr.is_none() {
            let start = Instant::now();
            self.asr = Some(Worker::start()?);
            log(format!("Ultra wake {} ms", start.elapsed().as_millis()));
        }
        let mut refs = Vec::new();
        let mut seg = Segment::default();
        let mut echo = Echo::default();
        let mut words = Words::default();
        let mut fillers = crate::fillers::Fillers::default();
        let mut d = Draft::default();
        let mut written = String::new();
        let mut first = true;
        let mut blocked = false;
        let mut review = false;
        let mut retry = Instant::now();
        let mut roll = flags & ROLL != 0;
        loop {
            if t.status() == CANCEL || app.stopped() {
                break;
            }
            let mut end = false;
            match rx.recv_timeout(Duration::from_millis(18)) {
                Ok(b) => {
                    for b in std::iter::once(b).chain(rx.try_iter()) {
                        if b.reference {
                            refs.push(b)
                        } else {
                            seg.add(b)
                        }
                        if seg.data.len() >= seg.rate.max(1) * 16 {
                            break;
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => end = true,
                _ => {}
            }
            let mut fallback = None;
            if let Some(done) = seg.due(end) {
                if let Some(s) = seg.run(
                    &refs,
                    &mut echo,
                    &mut self.vad,
                    self.asr.as_mut().unwrap(),
                    done,
                )? {
                    let editable = flags & EDIT != 0 && self.judge.is_some();
                    let s = if flags & FILLERS != 0 && !s.contains("<unk>") {
                        fillers.clean(&s, done)
                    } else {
                        s
                    };
                    if roll {
                        fallback = Some((d.clone(), words.clone(), s.clone(), done, editable));
                    }
                    words.update(&mut d, &mut self.judge, &s, done, editable, roll);
                }
                if done {
                    seg = Segment::default();
                    words.reset();
                    refs.clear()
                }
            }
            if end {
                d.flush(&mut self.judge)
            } else {
                d.tick(&mut self.judge)
            }
            if d.missed {
                app.notify(
                    "Edit skipped",
                    "Couldn't match the requested words in this recording.",
                );
                blocked = true;
                d.missed = false
            }
            if written != d.text && !review && (end || Instant::now() >= retry) {
                let mut outcome = field.deliver(&written, &d.text);
                if outcome == Delivery::RangeMiss
                    && let Some((mut alt, mut prior, s, done, editable)) = fallback
                {
                    // Once a rolling suffix is unverifiable, keep streaming only new
                    // words. A failed selection must never fall back to typing.
                    prior.update(&mut alt, &mut self.judge, &s, done, editable, false);
                    if end {
                        alt.flush(&mut self.judge)
                    }
                    if alt.text.starts_with(&written) {
                        roll = false;
                        blocked = true;
                        d = alt;
                        log("Rolling correction skipped, append only");
                        outcome = field.deliver(&written, &d.text)
                    }
                }
                match outcome {
                    Delivery::Applied => {
                        if first {
                            log(format!("First output {} ms", t.start.elapsed().as_millis()));
                            first = false;
                        }
                        written.clone_from(&d.text);
                        app.set("Listening");
                    }
                    Delivery::Waiting => {
                        retry = Instant::now() + Duration::from_millis(100);
                        app.set("Background • Listening");
                    }
                    Delivery::RangeMiss | Delivery::Review => {
                        review = true;
                        app.set("Draft held • Listening");
                        log("Automatic edits suspended, capture continues");
                    }
                }
            }
            if end {
                if t.status() == CANCEL || app.stopped() {
                    break;
                }
                if written != d.text {
                    if t.status() == SEND {
                        t.result.store(-1, SeqCst)
                    }
                    *app.held.lock().unwrap() = Some(d.text);
                    self.pending = Some(Pending {
                        field,
                        written,
                        auto: !review,
                        since: Instant::now(),
                    });
                    app.notify("Draft held for 5 minutes",if review{
                        "Check the draft from the tray. No message was sent."
                    }else{
                        "Return to the original field to finish typing. You can also review the draft from the tray."
                    });
                    log("Draft held in memory");
                } else {
                    let confirm = Confirmation {
                        take: t.clone(),
                        field,
                        written,
                        blocked,
                    };
                    if t.armed.load(SeqCst) && t.status() == FINISH {
                        self.confirm = Some(confirm);
                    } else {
                        confirm.finish(app)
                    }
                }
                break;
            }
        }
        log(format!(
            "Echo filter matched {}/{} playback windows",
            echo.hits, echo.seen
        ));
        Ok(())
    }
}
pub fn run(app: Arc<App>, rx: Receiver<Arc<Take>>) -> Result<()> {
    unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        )
        .ok()?
    }
    let rt = crate::runtime()?;
    let vad = Vad::load(&rt)?;
    let judge = Judge::load(&rt)
        .map_err(|_| log("Intent model unavailable"))
        .ok();
    if judge.is_none() {
        app.flags.fetch_and(!EDIT, SeqCst);
        app.notify("Voice edits unavailable", "Check the intent model files.")
    }
    let mut m = Worker::start()?;
    m.decode(&vec![0.; 16000], true)?;
    let mut engine = Engine {
        vad,
        judge,
        asr: Some(m),
        pending: None,
        confirm: None,
    };
    let mut last = Instant::now();
    log(format!(
        "Ready. Rust Parakeet Ultra CUDA, edits {}, threshold {}",
        engine.judge.is_some(),
        app.turn_steps()
    ));
    app.set("Ready");
    while !app.stopped() {
        match rx.recv_timeout(Duration::from_millis(if engine.confirm.is_some() {
            24
        } else {
            160
        })) {
            Ok(t) => {
                if t.status() != RECORD || app.stopped() {
                    continue;
                }
                // A new recording must never trigger a delayed write from an
                // older one. Keep the old text available for manual review.
                if let Some(p) = &mut engine.pending {
                    p.auto = false;
                }
                engine.confirm = None;
                *app.current.lock().unwrap() = Some(t.clone());
                app.set("Listening");
                let flags = app.flags.load(SeqCst);
                let (tx, blocks) = channel();
                let mic = t.clone();
                let worker = thread::spawn(move || capture(mic, tx, flags));
                if engine.dictate(&app, &t, blocks, flags).is_err() {
                    t.finish(CANCEL);
                    engine.asr = None;
                    log("Recognition or protected field error");
                    app.notify(
                        "Recording stopped",
                        "Check the focused field and audio device.",
                    );
                }
                let _ = worker.join();
                if !t.mic.load(SeqCst) && t.start.elapsed().as_millis() > 100 {
                    app.notify("Microphone unavailable", "Check your default input device.")
                }
                if engine.confirm.is_none() {
                    t.armed.store(false, SeqCst);
                    *app.current.lock().unwrap() = None;
                }
                log(if t.status() == CANCEL {
                    "Cancelled"
                } else {
                    "Finished"
                });
                last = Instant::now();
                app.set(if engine.confirm.is_some() {
                    "Ready • Turn to send"
                } else {
                    "Ready"
                });
            }
            Err(RecvTimeoutError::Disconnected) => break,
            _ => {
                if engine
                    .confirm
                    .as_ref()
                    .is_some_and(|c| c.take.status() != FINISH || !c.take.armed.load(SeqCst))
                {
                    let c = engine.confirm.take().unwrap();
                    c.finish(&app);
                    *app.current.lock().unwrap() = None;
                    app.set("Ready");
                }
                if engine.pending.as_mut().is_some_and(|p| p.poll(&app)) {
                    engine.pending = None;
                }
                if last.elapsed().as_secs() >= 60 && engine.asr.take().is_some() {
                    log("Ultra weights released, CUDA process stopped");
                    app.set("Ready • Ultra sleeping")
                }
            }
        }
    }
    Ok(())
}
pub fn test() -> Result<()> {
    let rt = crate::runtime()?;
    let mut j = Some(Judge::load(&rt)?);
    crate::edits::check_cases(&mut j);
    log("Intent checks passed");
    let mut vad = Vad::load(&rt)?;
    ensure!(vad.evidence(&vec![0.; 16000])? == 0);
    let mut noise = vec![0f32; 8000];
    noise[0] = 1.;
    ensure!(vad.evidence(&noise)? == 0);
    let mut seed = 3577u32;
    for x in &mut noise {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *x = (seed as i32 as f32) * 8e-12
    }
    ensure!(vad.evidence(&noise)? == 0);
    let host = cpal::default_host();
    if let Some(device) = host.default_input_device() {
        let cfg = device.default_input_config()?;
        log(format!(
            "Input format {:?}, {} Hz, {} channels",
            cfg.sample_format(),
            cfg.sample_rate().0,
            cfg.channels()
        ));
    }
    let mut model = Worker::start()?;
    if !std::path::Path::new("check.wav").exists() {
        model.decode(&vec![0.; 16000], true)?;
        log("CUDA warmup passed (no optional test fixture)");
        return Ok(());
    }
    let mut wav = hound::WavReader::open("check.wav")?;
    let rate = wav.spec().sample_rate as usize;
    ensure!(wav.spec().channels == 1 && wav.spec().bits_per_sample == 16);
    let pcm = wav
        .samples::<i16>()
        .take(16 * rate)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let x = convert(
        &pcm.into_iter()
            .map(|v| v as f32 / 32768.)
            .collect::<Vec<_>>(),
        rate,
    );
    ensure!(vad.evidence(&x)? > 0);
    let s = model.decode(&x, true)?;
    ensure!(!s.trim().is_empty());
    log(format!("Synthetic speech passed, {} characters", s.len()));
    drop(model);
    let start = Instant::now();
    let mut fresh = Worker::start()?;
    let wake = start.elapsed();
    ensure!(fresh.decode(&x, true)? == s);
    log(format!(
        "GPU restart {} ms, including first result {} ms",
        wake.as_millis(),
        start.elapsed().as_millis()
    ));
    Ok(())
}
#[test]
fn noise() {
    assert!(!accept("Yeah.", 1));
    assert!(accept("Yeah.", 2));
    assert!(!accept("Thank you.", 1));
    assert!(accept("Yeah, that's right.", 1))
}
