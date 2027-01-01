use rustfft::{FftPlanner, num_complex::Complex32 as C};
use std::f32::consts::PI;
pub fn power(x: &[f32]) -> f32 {
    x.iter().map(|x| x * x).sum()
}
pub fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0., |m, x| m.max(x.abs()))
}
// Polyphase windowed sinc. The common 48 kHz path uses a single kernel.
pub fn convert(x: &[f32], rate: usize) -> Vec<f32> {
    if rate == 16000 {
        return x.to_vec();
    }
    let f = (16000. / rate as f32).min(1.);
    let radius = (10. / f).ceil() as isize;
    let mut kernels = std::collections::HashMap::new();
    (0..(x.len() * 16000).div_ceil(rate))
        .map(|i| {
            let offset = i * rate / 16000;
            let frac = i * rate % 16000;
            let weights = kernels.entry(frac).or_insert_with(|| {
                (-radius..=radius)
                    .map(|k| {
                        let d = k as f32 - frac as f32 / 16000.;
                        let t = PI * d * f;
                        f * if t == 0. { 1. } else { t.sin() / t }
                            * (0.5 + 0.5 * (PI * d / radius as f32).cos())
                    })
                    .collect::<Vec<f32>>()
            });
            if offset >= radius as usize && offset + (radius as usize) < x.len() {
                x[offset - radius as usize..]
                    .iter()
                    .zip(weights.iter())
                    .map(|(x, w)| x * w)
                    .sum()
            } else {
                weights
                    .iter()
                    .enumerate()
                    .map(|(k, w)| {
                        w * x
                            .get((offset as isize + k as isize - radius) as usize)
                            .unwrap_or(&0.)
                    })
                    .sum()
            }
        })
        .collect()
}
fn smooth(x: &mut [f32], mut g: Vec<f32>, factor: f32) {
    let raw = g.clone();
    for (i, v) in g.iter_mut().enumerate() {
        *v = v
            .max(raw[i.saturating_sub(1)] * factor)
            .max(raw[(i + 1).min(raw.len() - 1)] * factor)
    }
    for (i, v) in x.iter_mut().enumerate() {
        let p = i.saturating_sub(160);
        let k = p / 320;
        *v *= g[k] + (g[(k + 1).min(g.len() - 1)] - g[k]) * (p % 320) as f32 / 320.
    }
}
// Levinson recursion for the regularized symmetric autocorrelation matrix.
fn solve(a: &[C], b: &[f32]) -> Option<Vec<f32>> {
    let mut x = vec![0.; b.len()];
    let mut y = x.clone();
    let mut error = a[0].re as f64 * 1.012;
    if error <= 0. {
        return None;
    }
    x[0] = b[0] as f64 / error;
    y[0] = 1.;
    for k in 1..x.len() {
        let refl = -(0..k).map(|i| y[i] * a[k - i].re as f64).sum::<f64>() / error;
        y[k] = refl;
        for i in 1..=k / 2 {
            let (l, r) = (y[i], y[k - i]);
            y[i] = l + refl * r;
            y[k - i] = r + refl * l;
        }
        error *= 1. - refl * refl;
        if error <= 0. {
            return None;
        }
        let z = (b[k] as f64 - (0..k).map(|i| x[i] * a[k - i].re as f64).sum::<f64>()) / error;
        for i in 0..=k {
            x[i] += z * y[k - i]
        }
    }
    Some(x.into_iter().map(|v| v as f32).collect())
}
pub struct Echo {
    fft: FftPlanner<f32>,
    pub hits: usize,
    pub seen: usize,
}
impl Default for Echo {
    fn default() -> Self {
        Self {
            fft: FftPlanner::new(),
            hits: 0,
            seen: 0,
        }
    }
}
impl Echo {
    fn suppress(&mut self, x: &[f32], r: &[f32]) -> Option<Vec<f32>> {
        let n = x.len();
        if n < 1600 || peak(r) < 0.0001 {
            return None;
        }
        let m = (n * 2).next_power_of_two();
        let f = self.fft.plan_fft_forward(m);
        let inv = self.fft.plan_fft_inverse(m);
        let transform = |s: &[f32]| {
            let mut buf = vec![C::default(); m];
            for (z, &v) in buf.iter_mut().zip(s) {
                z.re = v
            }
            f.process(&mut buf);
            buf
        };
        let mut cross = transform(x);
        let mut rf = transform(r);
        let mut mx = 0f32;
        for (v, w) in cross.iter_mut().zip(&rf) {
            *v *= w.conj();
            mx = mx.max(v.norm())
        }
        if mx < 1e-7 {
            return None;
        }
        let mut corr: Vec<C> = cross.iter().map(|v| v / (v.norm() + mx * 0.0003)).collect();
        inv.process(&mut corr);
        let radius = (n / 3).min(2000);
        let (mut best, mut total, mut at) = (0., 0., 0);
        for i in m - radius..=m + radius {
            let a = corr[i % m].re.abs();
            total += a * a;
            if a > best {
                best = a;
                at = i
            }
        }
        if best < 5.5 * (total / (2 * radius + 1) as f32).sqrt() || best == 0. {
            return None;
        }
        let start = at - 40;
        for v in &mut rf {
            *v *= v.conj()
        }
        inv.process(&mut rf);
        inv.process(&mut cross);
        let rhs: Vec<_> = (start..start + 160).map(|i| cross[i % m].re).collect();
        let h = solve(&rf, &rhs)?;
        let mut fitted = transform(&h);
        let spec = transform(r);
        for (a, b) in fitted.iter_mut().zip(spec) {
            *a *= b
        }
        inv.process(&mut fitted);
        let pred: Vec<_> = (0..n)
            .map(|i| fitted[(i + 2 * m - start) % m].re / m as f32)
            .collect();
        let mut res: Vec<_> = x.iter().zip(&pred).map(|(a, b)| a - b).collect();
        let e = power(x);
        let remain = power(&res);
        if e < 1e-8 || !remain.is_finite() || remain > e * 0.96 {
            return None;
        }
        let g = res
            .chunks(320)
            .zip(pred.chunks(320))
            .map(|(a, b)| ((power(a) / (power(b) + 3.2e-8) - 0.055) / 0.46).clamp(0., 1.))
            .collect();
        smooth(&mut res, g, 0.7);
        if power(&res) < e * 0.02 {
            res.fill(0.)
        }
        Some(res)
    }
    pub fn clean(&mut self, x: &mut [f32], r: &[f32]) {
        if peak(r) < 0.0001 || x.is_empty() {
            return;
        }
        self.seen += 1;
        if let Some(y) = self.suppress(x, r) {
            self.hits += 1;
            x.copy_from_slice(&y);
            return;
        }
        let mut out = vec![0.; x.len()];
        let mut wt = out.clone();
        let mut hit = false;
        for i in (0..x.len()).step_by(5760) {
            let a = i.saturating_sub(960);
            let b = (i + 6720).min(x.len());
            let y = self.suppress(&x[a..b], &r[a..b]);
            hit |= y.is_some();
            for (k, &v) in y.as_deref().unwrap_or(&x[a..b]).iter().enumerate() {
                let j = a + k;
                let w = if a > 0 && k < 960 {
                    (k + 1) as f32 / 960.
                } else if b < x.len() && b - j < 960 {
                    (b - j) as f32 / 960.
                } else {
                    1.
                };
                out[j] += v * w;
                wt[j] += w;
            }
        }
        self.hits += hit as usize;
        for ((v, y), w) in x.iter_mut().zip(out).zip(wt) {
            *v = y / w
        }
        let levels = |s: &[f32]| {
            s.chunks(320)
                .map(|v| (power(v) / 320.).sqrt())
                .collect::<Vec<_>>()
        };
        let vol = levels(x);
        let play = levels(r);
        let mut sorted = vol.clone();
        sorted.sort_by(f32::total_cmp);
        let floor = (sorted[sorted.len() * 92 / 100] * 0.115).clamp(0.0016, 0.006);
        let mut gain: Vec<_> = vol
            .iter()
            .map(|v| ((v - 0.45 * floor) / (0.8 * floor)).clamp(0., 1.))
            .collect();
        for (i, g) in gain.iter_mut().enumerate() {
            if peak(&play[i.saturating_sub(3)..(i + 4).min(play.len())]) <= 0.00025 {
                *g = 1.
            }
        }
        smooth(x, gain, 1.)
    }
}
#[test]
fn delayed_echo() {
    let r: Vec<_> = (0..16000u32)
        .map(|i| ((i.wrapping_mul(747796405) ^ i.wrapping_mul(277803737)) as i32 as f32) * 1e-10)
        .collect();
    let mut x = vec![0.; 16000];
    for i in 241..x.len() {
        x[i] = r[i - 240] * 0.05 + r[i - 241] * 0.03
    }
    let mut e = Echo::default();
    e.clean(&mut x, &r);
    assert_eq!(e.hits, 1);
    assert!(peak(&x) < 0.001);
}
#[test]
fn antialias() {
    let x: Vec<_> = (0..4800).map(|i| (i as f32 * PI * 0.5).sin()).collect();
    let y = convert(&x, 48000);
    assert_eq!(y.len(), 1600);
    assert!(peak(&y[20..1580]) < 0.002)
}
