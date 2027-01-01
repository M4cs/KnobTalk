// A short damped mechanical click, generated locally. Keep the peak below
// 1% full scale, with no waiting or device operations on the input thread.
use crate::state::log;
use cpal::{Stream, traits::*};
use std::{
    f32::consts::TAU,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

// Increasingly bright mechanical detents with a slightly deeper latch at
// the last step. The output callback only reads precomputed samples.
const BINS: u32 = 20;
const LATCH: u32 = 2 * BINS + 1;
fn tone(steps: u32, limit: u32, forward: bool) -> u32 {
    if limit == 0 {
        return if forward { BINS + 8 } else { 6 };
    }
    if forward && steps >= limit {
        return LATCH;
    }
    let index = (steps.min(limit) * BINS / limit).min(BINS - 1);
    1 + index + if forward { BINS } else { 0 }
}
fn click(rate: u32, code: u32) -> Vec<f32> {
    let end = code == LATCH;
    let forward = code > BINS;
    let u = if end {
        1.
    } else {
        ((code - 1) % BINS) as f32 / BINS as f32
    };
    let base = (790. + 650. * u + 365. * u * u) * if forward { 1. } else { 0.74 };
    let length = if end { 52 } else { 22 };
    let gain = if forward { 0.0075 + 0.0024 * u } else { 0.0055 };
    (0..rate * length / 1000)
        .map(|i| {
            let t = i as f32 / rate as f32;
            let phase = TAU * base * t;
            let body = phase.sin() * (-(325. - 100. * u) * t).exp();
            let edge = (phase * 2.38).sin() * (-920. * t).exp();
            let env = (1. - (-14500. * t).exp()) * (1. - t / 0.022).max(0.);
            let mut value = gain * env * (0.79 * body + 0.21 * edge);
            if end {
                let a = (t - 0.009).max(0.);
                value += 0.006
                    * (TAU * 548. * a).sin()
                    * (1. - (-3400. * a).exp())
                    * (-133. * a).exp()
                    * (1. - a / 0.043).max(0.);
            }
            value
        })
        .collect()
}
fn output(pulse: Arc<AtomicU32>) -> anyhow::Result<Stream> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| anyhow::anyhow!("no output"))?;
    let cfg = device.default_output_config()?;
    let channels = cfg.channels() as usize;
    let sounds: Vec<_> = (1..=LATCH).map(|i| click(cfg.sample_rate().0, i)).collect();
    let mut pos = sounds[0].len();
    let mut which = 0;
    let stream = device.build_output_stream(
        &cfg.into(),
        move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
            let code = pulse.swap(0, Relaxed);
            if code != 0 {
                which = (code - 1) as usize;
                pos = 0;
            }
            for frame in data.chunks_exact_mut(channels) {
                frame.fill(sounds[which].get(pos).copied().unwrap_or(0.));
                if pos < sounds[which].len() {
                    pos += 1;
                }
            }
        },
        |_| {},
        None,
    )?;
    stream.play()?;
    Ok(stream)
}
pub struct Feedback {
    armed: bool,
    level: u32,
    last: Option<Instant>,
    pulse: Arc<AtomicU32>,
    switch: mpsc::Sender<bool>,
}
impl Feedback {
    pub fn new() -> Self {
        let pulse = Arc::new(AtomicU32::new(0));
        let p = pulse.clone();
        let (switch, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut stream = None;
            while let Ok(on) = rx.recv() {
                if on {
                    stream = output(p.clone())
                        .map_err(|_| log("Dial sound unavailable"))
                        .ok()
                } else {
                    // Leave enough time for the last tick to reach the speaker.
                    thread::sleep(Duration::from_millis(100));
                    drop(stream.take());
                    p.store(0, Relaxed);
                }
            }
        });
        Self {
            armed: false,
            level: 0,
            last: None,
            pulse,
            switch,
        }
    }
    pub fn reset(&mut self) {
        self.last = None;
        self.level = 0;
        self.pulse.store(0, Relaxed);
    }
    pub fn update(&mut self, on: bool, steps: u32, limit: u32) {
        if self.armed != on {
            self.armed = on;
            self.level = 0;
            self.last = None;
            let _ = self.switch.send(on);
        }
        if !on || steps == self.level {
            return;
        }
        let forward = steps > self.level;
        self.level = steps;
        // Merge very fast detents rather than queueing a burst after rotation.
        let code = tone(steps, limit, forward);
        if code == LATCH
            || self
                .last
                .is_none_or(|i| i.elapsed() >= Duration::from_millis(13))
        {
            self.pulse.store(code, Relaxed);
            self.last = Some(Instant::now());
        }
    }
}
#[test]
fn short_quiet_ticks() {
    for rate in [44100, 48000, 96000] {
        for code in 1..=LATCH {
            let x = click(rate, code);
            assert_eq!(
                x.len(),
                (rate * if code == LATCH { 52 } else { 22 } / 1000) as usize
            );
            assert!(x[0] == 0. && x.last().unwrap().abs() < 1e-6);
            assert!((0.002..0.01).contains(&crate::dsp::peak(&x)));
        }
    }
}
#[test]
fn increasing_steps_and_final_latch() {
    let codes: Vec<_> = (1..=10).map(|i| tone(i, 10, true)).collect();
    assert!(codes.windows(2).all(|x| x[0] < x[1]));
    for i in 1..10 {
        assert!(tone(i, 10, false) < tone(i, 10, true));
        assert_ne!(tone(i, 10, true), LATCH);
    }
    assert_eq!(tone(10, 10, true), LATCH);
    assert_eq!(tone(15, 10, true), LATCH);
    assert_ne!(tone(10, 0, true), LATCH);
    assert_ne!(tone(10, 29, true), LATCH);
    assert_eq!(tone(29, 29, true), LATCH);
}
