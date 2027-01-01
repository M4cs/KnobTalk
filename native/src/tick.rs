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

fn click(rate: u32, forward: bool) -> Vec<f32> {
    let base = if forward { 1260. } else { 970. };
    (0..rate / 100)
        .map(|i| {
            let t = i as f32 / rate as f32;
            let phase = TAU * base * t;
            let body = phase.sin() * (-610. * t).exp();
            let edge = (phase * 2.53).sin() * (-1400. * t).exp();
            let env = (1. - (-18000. * t).exp()) * (1. - 100. * t).max(0.);
            0.009 * env * (0.76 * body + 0.24 * edge)
        })
        .collect()
}
fn output(pulse: Arc<AtomicU32>) -> anyhow::Result<Stream> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| anyhow::anyhow!("no output"))?;
    let cfg = device.default_output_config()?;
    let channels = cfg.channels() as usize;
    let sounds = [
        click(cfg.sample_rate().0, false),
        click(cfg.sample_rate().0, true),
    ];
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
                    thread::sleep(Duration::from_millis(50));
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
    pub fn update(&mut self, on: bool, steps: u32) {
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
        if self
            .last
            .is_none_or(|i| i.elapsed() >= Duration::from_millis(19))
        {
            self.pulse.store(if forward { 2 } else { 1 }, Relaxed);
            self.last = Some(Instant::now());
        }
    }
}
#[test]
fn short_quiet_ticks() {
    for rate in [44100, 48000, 96000] {
        let a = click(rate, true);
        let b = click(rate, false);
        assert_ne!(a, b);
        for x in [a, b] {
            assert_eq!(x.len(), rate as usize / 100);
            assert!(x[0] == 0. && x.last().unwrap().abs() < 1e-6);
            assert!((0.003..0.01).contains(&crate::dsp::peak(&x)));
        }
    }
}
