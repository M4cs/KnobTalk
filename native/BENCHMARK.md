# KnobTalk speech benchmark

Windows x64, RTX 4090, batch size one, Parakeet Ultra mixed-precision ONNX weights. Two matched sweeps ran in opposite order. Each used nine synthetic English clips plus a longer take made by concatenating the first five. The input grew from 380 ms in 240 ms steps with a final pass for each clip. KnobTalk applied the same gain and padding to both workers.

| Metric | Python helper | Rust helper |
| --- | ---: | ---: |
| Median recognition round trip | 50.7 ms | 29.7 ms |
| 95th percentile round trip | 165 ms | 103 ms |
| Median final pass | 44.8 ms | 30.3 ms |
| Median reload through first result | 2.15 s | 1.51 s |
| Dedicated GPU memory after the long take | 2,658 MiB | 2,030 MiB |
| Dedicated GPU memory after unloading | 350 MiB | 346 MiB |

All 374 paired outputs matched exactly, including partial results. This checks consistency on the sample set. It does not establish accuracy for a particular voice. The two timing sweeps reused the same clips. The Python median varied from 39.7 to 56.4 ms and Rust from 28.0 to 31.4 ms. A separate short run on just one clip favored Python. System load, starting order, audio lengths and cached GPU work affect results.

Round trips include local pipe transport, preprocessing, inference and decoding. They exclude time collecting microphone samples, waiting for stable words, checking the field and typing. Wake time includes loading the model and transcribing a sample, with four wake trials per worker. GPU memory figures are Windows dedicated process memory snapshots for the speech workers after the same workload. Peak use can differ. The Windows app and overlay add a small separate allocation. The native worker used about 226 MiB more host working set after the long take.

The production comparison changes several things together. Python uses onnx-asr with ONNX Runtime 1.23.2. Rust uses parakeet-rs 0.6.0, ONNX Runtime 1.32.0 with cached convolution plans, a CUDA encoder with an arena that grows by the requested amount, and a CPU token decoder. A separate trial running parakeet-rs on the older runtime produced a 58.7 ms median, close to the corresponding Python run at 56.4 ms.

As a separate cross-check, running the included benchmark script with Rust first on the same set produced 187/187 exact matches. The Rust median was 28.0 ms and Python's was 33.7 ms. The corresponding 95th percentiles were 101.9 ms and 103.1 ms. These extra runs are separate from the table.

## Run locally

Install both workers as described in the [README](../README.md). From the project directory, pass local 16 kHz mono PCM16 WAV files. The script uses up to 16 seconds from each clip and adds one combined clip if given multiple inputs. It prints timings and match counts. It does not record from the microphone or write transcripts.

```powershell
.\.venv\Scripts\python.exe bench_native.py first.wav second.wav
.\.venv\Scripts\python.exe bench_native.py first.wav second.wav --rust-first
```

Use multiple clips representing your normal speech lengths. The benchmark warms each worker before measuring requests and simulates an expired idle timer before the wake trial. It exits with an error if the native worker falls back to Python. To inspect GPU use, Windows Task Manager can display the Dedicated GPU memory column for the individual helper processes.
