# KnobTalk

**Local Windows dictation with a push-to-talk knob and live voice editing.** Map a Binepad BNR1 or any programmable button to F24, click a text field and speak. KnobTalk types directly into the focused app as you talk.

![The KnobTalk voice indicator, a reactive turquoise and violet ring on a dark background](ring.gif)

The recording indicator floats above the active display without taking focus. A small OpenGL fluid simulation reacts to the microphone's volume and frequency bands. The ring expands and ripples as you speak, then fades for 0.88 seconds after the mic stops. The renderer targets 60 FPS. The silent preview above uses a simulated audio envelope.

## Quick start

You need 64-bit Windows 10 or 11, a working microphone, an NVIDIA GPU with CUDA 12 and cuDNN 9, OpenGL 3.3, [uv](https://docs.astral.sh/uv/), and Windows curl. Setup uses Python 3.13 and downloads about 1.3 GB of model files plus Python packages. Keep the folder in a writable location.

```powershell
git clone https://github.com/M4cs/KnobTalk.git
cd KnobTalk
.\setup.cmd
.\launch.cmd
```

Setup creates a project-local virtual environment, verifies SHA-256 hashes from [models.json](models.json) and registers a Start menu shortcut and notification identity for the current user. Run `setup.cmd --startup` to also launch at sign-in. Use `setup.cmd --models-only` to skip shortcut and notification registration.

The app looks for CUDA and cuDNN under Program Files and on PATH. For a custom installation, set `CUDA_PATH` to the CUDA 12 root and `CUDNN_BIN` to the folder containing `cudnn64_9.dll` before launching.

1. Assign **F24** to your knob's press in [Vial](https://get.vial.today/). The rotary assignments can stay as they are. Any device that sends F24 down and up will work.
2. Wait for the teal waveform in the system tray. Click an editable field.
3. **Hold** for about a quarter second and speak after the cue. Release to finish. Or **double-tap** to dictate hands-free and **tap once** to finish.
4. Press Escape to cancel pending words. Text already typed stays in place.

Right-click the tray icon to pause, toggle recording sounds, disable playback filtering, switch off spoken edits or quit. Quit releases the model and GPU resources. See [Instructions.txt](Instructions.txt) for timings and troubleshooting.

## Optional Rust speech worker

The Windows app manages the microphone, overlay, gestures and editing in Python. The Rust worker runs Parakeet Ultra with [parakeet-rs](https://github.com/altunenes/parakeet-rs) and a private [ONNX Runtime 1.32 CUDA 12 build](https://github.com/microsoft/onnxruntime/releases/tag/v1.32.0). It runs the encoder on CUDA and the small token decoder on two CPU threads. The Python worker remains available for compatibility.

After normal setup, quit KnobTalk and use a recent stable Rust toolchain for Windows x64 MSVC with the Visual Studio C++ build tools. Use a compatible CUDA 12 installation and cuDNN 9. The installer downloads about 465 MB of verified runtime archives plus the locked Rust dependencies. It places the native executable and its supporting DLLs in the local `runtime` directory. It leaves system libraries and PATH unchanged.

```powershell
.\.venv\Scripts\python.exe native\install_native.py
.\launch.cmd
```

KnobTalk automatically uses the worker when installed. Check `status.log` for `Ultra ready on CUDA (Rust)`. If it cannot start or decode, KnobTalk retries with Python. To force Python, quit and run `$env:KNOBTALK_ENGINE = "python"` in PowerShell before launching from that shell. Both workers use the same idle timer and local anonymous pipes.

See [the benchmark and reproduction instructions](native/BENCHMARK.md).

## Rolling corrections

KnobTalk waits for two matching partial predictions, then types stable words. As you continue, it can revise the last eight words of the current speech segment and reconcile them when you pause or stop. It checks the actual text and focus before replacing a suffix. Editors with limited accessibility support may skip corrections. **Rolling corrections** and **Spoken edits** have separate tray switches.

## Turn to send on the BNR1

With F24 on press and volume on rotation, select **Calibrate BNR1 rotation** in the tray. Hold the knob, turn clockwise as far as you want for confirmation and release. Calibration saves just the step count to `rotation.txt` and enables **Turn to send**. It uses the BNR1 consumer-control interface with USB ID `4249:4287`.

During a hold, turn clockwise to fill the ring. Turn back to unwind it or release early to leave your draft unsent. **Filling the ring stops recording immediately.** KnobTalk finishes the transcript, checks that it matches the text at the caret, then issues one Enter keypress. A mint check means Windows accepted the keypress. An amber dash means KnobTalk skipped it. The destination decides what Enter does, including sending everything in the field or adding a newline. Avoid shells and other fields where Enter could run a command.

While the feature is active, Windows volume hotkeys are reserved during a hold. Only steps from the BNR1 count toward sending. Normal volume returns on release. Hands-free mode stays tap-to-stop. The tray switches last until restart. Recalibrating changes the saved threshold.

In Discord desktop, the caret range can cross the message box boundary. If that check fails, KnobTalk can confirm an exact whole-draft match in the same focused, writable Discord textbox with a collapsed selection. This fallback only applies when sending.

## Spoken edits

Keep the original text and the edit in one recording. Pause briefly after a command. Edits apply to the most recent matching words from that recording.

| Say | Result |
| --- | --- |
| “I like red apples. Replace red apples with oranges.” | I like oranges. |
| “Meet on Monday. Sorry, not Monday, Friday.” | Meet on Friday. |
| “Keep the blue folder and the red file. Delete up to blue folder.” | Keep the blue folder |
| “Delete from Friday” | Removes Friday and what follows it |
| “Delete the last three words” | Removes three words |
| “Scratch that” | Removes the last sentence |
| “Undo that” | Reverses the most recent voice edit if spoken immediately afterward |

KnobTalk uses Windows accessibility APIs to check the text at the caret before making an edit. Some applications expose incomplete text or selection information. When verification fails, the edit is skipped. Keep the caret still during dictation and review important text. Switch off spoken edits to dictate command phrases literally.

## Idle GPU memory

After 60 seconds without dictation, KnobTalk drops the model weights and keeps its local CUDA runtime ready. The next hold or double-tap reloads the weights. Speak after the cue as usual. The first text may take a few extra seconds to appear. Audio buffers in memory while Ultra wakes, including for short recordings released before it finishes loading. The microphone and the ring run separately from model loading.

## What runs locally

- [Moondream Parakeet Ultra](https://huggingface.co/moondream/parakeet-ultra) is a post-trained version of [NVIDIA Parakeet TDT 0.6B v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Both workers use the [mixed precision ONNX export](https://huggingface.co/beshkenadze/parakeet-ultra-onnx) by beshkenadze based on Olicorne. The Python worker uses the [istupakov audio preprocessor](https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx) through [onnx-asr](https://github.com/istupakov/onnx-asr).
- [Silero VAD](https://github.com/snakers4/silero-vad) checks for speech on the CPU. [MiniLM](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2) scores likely English edit commands alongside parsing rules. Model weights stay outside Git.
- When **Reduce headphone bleed** is enabled, KnobTalk uses Windows playback as an in-memory echo reference during recording. Video speech can still leak through. The app does not change playback volume.
- The app uses the default Windows recording device and chooses the louder channel on stereo inputs. Restart after changing devices.

After setup, dictation works offline. The app does not save recordings or transcripts. Local `status.log` files contain device, timing and diagnostic information. The destination app may store or sync anything you dictate. Avoid password fields and secure prompts. Elevated apps, games and some terminals may block generated input. Changes of focus inside a browser can be difficult to detect.

## Development

Run the offline tests from a configured checkout. The tests use simulated edits and synthetic audio without recording a microphone or typing into other apps.

```powershell
.\.venv\Scripts\python.exe install.py --verify-only
.\.venv\Scripts\python.exe -m unittest discover -s tests -v
```

The main entry point is `knobtalk.pyw`. Gesture handling lives in `gestures.py` and `rotation.py`, audio and recognition in `bleed.py`, `voice_gate.py`, `engine.py`, `recognizer.py` and `live.py`, and spoken editing in `decide.py` and `verify.py`. The overlay uses `indicator.py`, `flow.frag` and `ring.frag`.

## Removing KnobTalk

Quit from the tray. Remove the KnobTalk shortcuts from the Start menu and, if enabled, the Startup folder (`Win+R` → `shell:startup`). The notification identity is stored under `HKCU\Software\Classes\AppUserModelId\KnobTalk.Desktop.Dictation`. The virtual environment and downloaded models are contained in the checkout.
