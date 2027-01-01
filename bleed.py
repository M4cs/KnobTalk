"""Local WASAPI playback reference and short acoustic-path estimation."""

import logging
import time
from collections import deque

import pyaudiowpatch as pa
from engine import np
from scipy.fft import irfft, next_fast_len, rfft
from scipy.linalg import solve_toeplitz
from scipy.signal import fftconvolve, resample_poly


def suppress(voice, ref):
    """Estimate a delayed, filtered copy. Bypass if playback and input are unrelated."""
    if len(voice) < 1600 or not np.any(ref):
        return voice, False
    n = len(voice)
    # Whiten for delay detection, to reduce false peaks from vowel periodicity.
    m = next_fast_len(n * 2)
    vf = rfft(voice, m)
    rf = rfft(ref, m)
    cross = vf * rf.conj()
    strength = np.abs(cross)
    peak = float(strength.max())
    if peak < 1e-7:
        return voice, False
    corr = irfft(cross / (strength + peak * 0.0003), m)
    radius = min(2000, n // 3)
    region = np.concatenate((corr[-radius:], corr[: radius + 1]))
    i = int(np.argmax(abs(region)))
    score = abs(region[i]) / max(np.sqrt(np.mean(region**2)), 1e-8)
    if score < 5.5:
        return voice, False
    delay = i - radius
    # Estimate a regularized 10 ms impulse response around the strongest echo.
    start = delay - 40
    taps = 160
    autoc = irfft(rf * rf.conj(), m)[:taps].astype(float)
    rhs = irfft(cross, m)[np.arange(start, start + taps) % m]
    autoc[0] *= 1.012
    filt = solve_toeplitz(autoc, rhs, check_finite=False).astype(np.float32)
    if not np.all(np.isfinite(filt)):
        return voice, False
    fitted = fftconvolve(ref, filt)
    pred = np.zeros_like(voice)
    lo = max(0, start)
    hi = min(n, start + len(fitted))
    pred[lo:hi] = fitted[lo - start : hi - start]
    residual = voice - pred
    total = np.sum(voice * voice)
    if total < 1e-8 or np.sum(residual * residual) > total * 0.96:
        return voice, False
    # Attenuate short spans dominated by the matched signal. Keep independent speech.
    step = 320
    pad = (-n) % step

    def energy(x):
        return (np.pad(x, (0, pad)).reshape(-1, step) ** 2).mean(axis=1)

    near = energy(residual)
    far = energy(pred)
    ratio = near / (far + 1e-10)
    gain = np.clip((ratio - 0.055) / 0.46, 0, 1)
    gain = np.maximum.reduce(
        [gain, np.r_[gain[1:], 0] * 0.7, np.r_[0, gain[:-1]] * 0.7]
    )
    clean = residual * np.interp(
        np.arange(n), np.arange(len(gain)) * step + step / 2, gain
    ).astype(np.float32)
    if np.sum(clean * clean) < total * 0.02:
        clean.fill(0)
    return clean, True


def separate(voice, ref):
    wide, confident = suppress(voice, ref)
    if confident:
        return wide, True
    # Short overlapping estimates avoid having one loud phrase mask the next gap.
    step = 5760
    out = np.zeros_like(voice)
    weights = np.zeros_like(voice)
    hits = False
    for i in range(0, len(voice), step):
        a = max(0, i - 960)
        b = min(i + step + 960, len(voice))
        part, matched = suppress(voice[a:b], ref[a:b])
        hits |= matched
        w = np.ones(len(part), np.float32)
        k = min(960, len(w))
        if a:
            w[:k] = np.linspace(0.01, 1, k)
        if b < len(voice):
            w[-k:] = np.linspace(1, 0.01, k)
        out[a:b] += part * w
        weights[a:b] += w
    out /= weights
    # During active playback, close quiet gaps relative to the speaker's usual level.
    step = 320

    def rms(v):
        return np.sqrt(
            np.mean(np.pad(v, (0, (-len(v)) % step)).reshape(-1, step) ** 2, axis=1)
        )

    level = rms(out)
    play = rms(ref)
    active = np.convolve((play > 0.00025).astype(float), np.ones(7), mode="same") > 0
    floor = np.clip(np.percentile(level, 92) * 0.115, 0.0016, 0.006)
    gain = np.clip((level - 0.45 * floor) / (0.8 * floor), 0.0, 1.0)
    gain = np.maximum.reduce([gain, np.r_[gain[1:], 0], np.r_[0, gain[:-1]]])
    gain[~active] = 1.0
    out *= np.interp(
        np.arange(len(out)), np.arange(len(gain)) * step + step / 2, gain
    ).astype(np.float32)
    return out, hits


class Playback:
    def __init__(self):
        self.audio = pa.PyAudio()

    def close(self):
        self.audio.terminate()

    def session(self, done, enabled=True):
        return Reference(self.audio, done, enabled)


class Reference:
    def __init__(self, audio, done, enabled):
        self.audio = audio
        self.done = done
        self.enabled = enabled
        self.stream = None
        self.blocks = deque(maxlen=1900)
        self.start = None
        self.clock = None
        self.hits = 0
        self.seen = 0
        self.applied = False

    def __enter__(self):
        if not self.enabled or self.done.is_set():
            return self
        try:
            dev = self.audio.get_default_wasapi_loopback()
            self.rate = int(dev["defaultSampleRate"])
            self.channels = int(dev["maxInputChannels"])
            self.stream = self.audio.open(
                format=pa.paFloat32,
                channels=self.channels,
                rate=self.rate,
                frames_per_buffer=self.rate // 100,
                input=True,
                input_device_index=dev["index"],
                stream_callback=self.block,
            )
        except Exception as exc:
            logging.warning(
                "Playback unavailable, using mic only (%s)", type(exc).__name__
            )
        return self

    def block(self, data, count, timing, status):
        if not self.done.is_set() and data:
            now = time.perf_counter()
            if self.clock is None or abs(now - self.clock) > 0.065:
                self.clock = now
            self.blocks.append((self.clock - count / self.rate, data))
            self.clock += count / self.rate
        return (None, pa.paContinue)

    def __exit__(self, *args):
        if self.stream:
            self.stream.close()
            self.stream = None

    def clean(self, voice, start):
        self.applied = False
        if not self.blocks or start is None:
            return voice
        try:
            items = list(self.blocks)
            count = round(len(voice) * self.rate / 16000)
            pcm = np.zeros((count, self.channels), np.float32)
            for t, data in reversed(items):
                pos = round((t - start) * self.rate)
                if pos >= count:
                    continue
                chunk = np.frombuffer(data, np.float32).reshape(-1, self.channels)
                if pos + len(chunk) <= 0:
                    break
                a, b = max(0, pos), min(count, pos + len(chunk))
                pcm[a:b] = chunk[a - pos : b - pos]
            ref = pcm.mean(axis=1)
            if np.max(abs(ref)) < 0.0001:
                return voice
            self.seen += 1
            ref = resample_poly(ref, 16000, self.rate)[: len(voice)]
            result, matched = separate(voice, ref)
            self.applied = True
            self.hits += int(matched)
            return result
        except Exception as exc:
            logging.warning("Echo bypass (%s)", type(exc).__name__)
            return voice

    def clear(self):
        if self.enabled:
            logging.info(
                "Echo filter matched %d/%d playback windows", self.hits, self.seen
            )
        self.blocks.clear()
