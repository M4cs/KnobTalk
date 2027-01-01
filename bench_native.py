"""Compare the two local speech helpers using matching 16 kHz mono WAVs."""

import argparse
import time
import wave
from pathlib import Path

from engine import np
from live import recognition_audio
from recognizer import IDLE_SECONDS, NATIVE, Recognizer


def read_clip(path):
    with wave.open(str(path)) as f:
        if (f.getframerate(), f.getsampwidth(), f.getnchannels()) != (16000, 2, 1):
            raise ValueError(f"{path} must be mono 16-bit PCM at 16 kHz")
        pcm = f.readframes(16 * 16000)
        if not pcm:
            raise ValueError(f"{path} is empty")
        return np.frombuffer(pcm, np.int16).astype(np.float32) / 32768


def snippets(clip):
    for size in [*range(6080, len(clip), 3840), len(clip)]:
        x = clip[:size]
        scaled = x * min(20, 0.77 / max(0.001, float(np.max(np.abs(x)))))
        yield recognition_audio(scaled, size == len(clip)), size == len(clip)


def benchmark(native, clips):
    model = Recognizer(native=native)
    results = []
    durations = []
    finals = []
    try:
        start = time.perf_counter()
        model.wake()
        model.recognize(clips[0])
        cold = (time.perf_counter() - start) * 1000
        for clip in clips:
            for chunk, final in snippets(clip):
                start = time.perf_counter()
                text = model.recognize(chunk)
                elapsed = (time.perf_counter() - start) * 1000
                durations.append(elapsed)
                results.append(text)
                if final:
                    finals.append(elapsed)
        model.released()
        model.last_use -= IDLE_SECONDS + 1
        if not model.sleep_if_idle():
            raise RuntimeError("Could not idle the model")
        start = time.perf_counter()
        model.wake()
        model.recognize(recognition_audio(clips[0], True))
        wake = (time.perf_counter() - start) * 1000
        if model.native != native:
            raise RuntimeError("Native worker fell back to Python. Benchmark invalid.")
        median, p95 = np.percentile(durations, [50, 95])
        print(
            f"{'Rust' if native else 'Python'}   median {median:.1f} ms   p95 {p95:.1f} ms   "
            f"final median {np.median(finals):.1f} ms   cold {cold:.0f} ms   wake + first result {wake:.0f} ms"
        )
        return results
    finally:
        model.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wav", nargs="+", type=Path)
    parser.add_argument("--rust-first", action="store_true")
    args = parser.parse_args()
    if not NATIVE.is_file():
        parser.error("Build the Rust worker with native/install_native.py first.")
    clips = [read_clip(p) for p in args.wav]
    if len(clips) > 1:
        clips.append(np.concatenate(clips[:5])[: 16 * 16000])
    first = benchmark(args.rust_first, clips)
    second = benchmark(not args.rust_first, clips)
    same = sum(a == b for a, b in zip(first, second, strict=True))
    print(f"Exact matches {same}/{len(first)} (including partial results)")


if __name__ == "__main__":
    main()
