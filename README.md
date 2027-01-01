# KnobTalk

**Local Windows dictation with a tap-to-talk knob and live voice editing.** Map a Binepad BNR1 or any programmable button to F24, click a text field and speak. KnobTalk types directly into the focused app as you talk.

![The KnobTalk voice indicator, a reactive turquoise and violet ring on a dark background](ring.gif)

The recording indicator floats above the active display without taking focus. A small OpenGL fluid simulation reacts to the microphone's volume and frequency bands. The ring expands and ripples as you speak, then fades for 0.88 seconds after the mic stops. The renderer targets 60 FPS. The silent preview above uses a simulated audio envelope.

## Quick start

Use 64-bit Windows 10 or 11, an NVIDIA GPU with CUDA 12 and cuDNN 9, OpenGL 3.3 and a Windows microphone. Building requires stable [Rust for Windows x64 MSVC](https://rustup.rs/) (tested with Rust 1.95), Visual Studio C++ Build Tools with a Windows SDK, PowerShell and Windows curl. Keep the checkout in a writable folder. The first setup downloads about 1.3 GB of model files, 465 MB of native runtime archives and the Rust dependencies.

```powershell
git clone https://github.com/M4cs/KnobTalk.git
cd KnobTalk
.\setup.cmd
.\launch.cmd
```

Setup verifies the files from [models.json](models.json) and the pinned runtime archives, compiles `KnobTalk.exe`, and creates a Start menu shortcut and a notification identity. Run `setup.cmd --startup` to enable sign-in launch. Use `--no-shortcuts` to skip registration, `--models-only` for the weights alone or `--verify-only` to check the installed models and DLLs. Quit the tray app before updating.

The app looks for CUDA and cuDNN under Program Files and on PATH. For a custom installation, set `CUDA_PATH` to the CUDA 12 root and `CUDNN_BIN` to the folder containing `cudnn64_9.dll` before launching.

1. Assign **F24** to your knob's press in [Vial](https://get.vial.today/). Set clockwise to **F23** and counterclockwise to **F22** or keep the BNR1 volume mapping. Any device that sends F24 down and up can start dictation.
2. Wait for the teal waveform in the system tray. Click an editable field.
3. **Tap once** to start dictation. Speak after the cue. Tap again to stop, or turn clockwise to stop and send.
4. Press Escape to cancel pending words. Text already typed stays in place.

Right-click the tray icon to pause, toggle recording sounds, disable playback filtering, switch off spoken edits or quit. Quit releases the model and GPU resources. See [Instructions.txt](Instructions.txt) for timings and troubleshooting.

## Native Windows app

One Rust executable provides the tray app and the speech engine. The tray process handles WASAPI capture, playback filtering, the OpenGL indicator, BNR1 input and voice editing. A temporary second instance runs Parakeet Ultra. It receives audio and returns text over local anonymous pipes. [parakeet-rs](https://github.com/altunenes/parakeet-rs) uses [ONNX Runtime 1.32](https://github.com/microsoft/onnxruntime/releases/tag/v1.32.0) with the encoder on CUDA and the token decoder on the CPU. The private `runtime` directory includes NVIDIA's CUDA 12.8 runtime DLL. Setup extracts this DLL and its license from a pinned NVIDIA archive. Python and Ollama are unnecessary. The app adjusts its own DLL search path without modifying system settings.

See [the earlier speech engine comparison](native/BENCHMARK.md) for the measurements that informed this port.

## Rolling corrections

KnobTalk waits for two matching partial predictions, then types stable words. As you continue, it can revise the last eight words of the current speech segment and reconcile them when you pause or stop. It checks the actual text and focus before replacing a suffix. Editors with limited accessibility support may skip corrections. **Rolling corrections** and **Voice edits** have separate tray switches.

## Filter filler words

**Filter filler words** is enabled by default and saved between sessions. Local rules clean each prediction before live typing, rolling corrections and spoken edits. “We, um, we should, uh, go” becomes “We should go”. The filter uses punctuation for ambiguous sounds such as “hmm” and tries to preserve quotes, explicit mentions like “the word um”, and ordinary words like “like”. If recognition misses those cues, the filter can misread your intent. Turn it off from the tray to keep the hesitations Parakeet recognizes. No additional model runs.

## Switching apps during dictation

The original field remains the destination while you work elsewhere. KnobTalk keeps listening and applies rolling corrections to its in-memory draft. Standard Windows EDIT controls can accept background updates directly when the original control, caret and text still match. Click back into the same field or use Alt-Tab. In supported text boxes KnobTalk can restore a moved insertion point by checking the original text on both sides of the dictation. It never switches apps for you. If verification fails, clear any selection and place the caret immediately after the dictated words.

Status messages appear as silent, click-through banners near the top of the active display. Left-click or right-click the tray icon to adjust **Recording sound** and **Soft dial ticks** independently.

If you stop while away, KnobTalk holds the latest undelivered draft in memory for up to five minutes. It only retries text insertion. Enter is never scheduled for later. If the destination changes or the text cannot be verified, use **Open held draft for manual copy** in the tray to review the full recording's text. Opening it stops automatic insertion. The review window stays open until closed. **Discard held draft** clears the pending draft. Starting a new take disables automatic insertion of the previous draft. Only one held draft is kept.

## Turn to send on the BNR1

In Vial, map the button to F24, clockwise rotation to F23 and counterclockwise to F22. KnobTalk reserves F23 and F22 globally while turn-to-send is enabled. These keys can come from any keyboard. The first F23 or F22 step during a turn window or calibration selects this mapping automatically and saves it. Select **Use F23 / F22 rotation** in the tray to set it explicitly. Uncheck it to restore automatic detection with volume support.

To set the distance, select **Calibrate BNR1 rotation** in the tray. Turn clockwise without pressing by your preferred distance, then tap once within 20 seconds to save it. Calibration stores the step count in `rotation.txt` and enables **Turn clockwise to send**. The knob uses USB ID `4249:4287`.

- **Tap once to start** and turn clockwise while talking to stop and send.
- **Tap again to stop** without sending. This clears any partial turn and gives you 10 seconds to turn and send. Escape disarms the dial. A new tap starts fresh.
- **Short turn (10 steps)** overrides calibrations above 10 steps. Uncheck it to restore your saved distance. Recalibration clears this override.
- **Turn back** to unwind partial progress. With the legacy mapping, Windows volume hotkeys are reserved during recording, calibration and the 10-second window, plus a brief delay to absorb trailing steps. F23 / F22 mode leaves system volume keys available.
- **Soft dial ticks** rise in pitch as you advance and sound lower when you unwind. The last click means the dial filled. Check the ring for the send result. This setting persists independently of the recording cue.

Return to the original field before filling the dial. The app checks the final text, then issues one Enter keypress. A mint check means Windows accepted the keypress. An amber dash means it was skipped. The destination decides what Enter does, including sending everything in the field or adding a newline. Avoid shells and other fields where Enter could run a command. Other tray switches last until restart.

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

## Idle RAM and GPU memory

After 60 seconds without dictation the GPU process exits. Windows releases its CPU and GPU allocations, including the CUDA runtime and model weights. The tray, OpenGL indicator and CPU speech and edit detectors remain available. The next tap launches the GPU process again. Speak after the cue as usual. The first text may take a few extra seconds to appear. Audio buffers in memory while Ultra wakes, including for short recordings stopped before it finishes loading. The microphone and the ring run separately from model loading.

## What runs locally

- [Moondream Parakeet Ultra](https://huggingface.co/moondream/parakeet-ultra) is a post-trained version of [NVIDIA Parakeet TDT 0.6B v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). KnobTalk uses the [mixed precision ONNX export](https://huggingface.co/beshkenadze/parakeet-ultra-onnx) by beshkenadze based on Olicorne. The audio preprocessing model comes from [istupakov](https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx).
- [Silero VAD](https://github.com/snakers4/silero-vad) checks for speech on the CPU. [MiniLM](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2) scores likely English edit commands alongside parsing rules. Model weights stay outside Git.
- When **Reduce headphone bleed** is enabled, KnobTalk uses Windows playback as an in-memory echo reference during recording. Video speech can still leak through. The app does not change playback volume.
- The app uses the default Windows recording device and chooses the louder channel on stereo inputs. Restart after changing devices.

After setup, dictation works offline. The app does not save recordings or transcripts. Local `status.log` files contain device, timing and diagnostic information. The destination app may store or sync anything you dictate. Avoid password fields and secure prompts. Elevated apps, games and some terminals may block generated input. Changes of focus inside a browser can be difficult to detect.

## Development

Run these commands from the project directory. Unit tests exercise simulated input, command parsing, audio filtering and rolling transcription. The self-test checks local models, GPU inference, offscreen rendering and a hidden Windows edit control. It can transcribe an optional local `check.wav` test fixture (mono PCM16) without typing or logging its contents. The preview displays the real overlay with synthetic audio levels. Neither mode captures the microphone or sends input.

```powershell
cargo test --locked --release --manifest-path native/Cargo.toml
cargo clippy --locked --release --all-targets --manifest-path native/Cargo.toml -- -D warnings
.\setup.cmd --verify-only
Start-Process .\KnobTalk.exe -ArgumentList '--self-test' -Wait -PassThru
Start-Process .\KnobTalk.exe -ArgumentList '--preview' -Wait
Get-Content .\status.log -Tail 10
```

The application starts in [main.rs](native/src/main.rs). [gesture.rs](native/src/gesture.rs) handles F24 and the BNR1 consumer-control interface. [audio.rs](native/src/audio.rs) and [dsp.rs](native/src/dsp.rs) process local audio. [edits.rs](native/src/edits.rs) maintains the draft and [verify.rs](native/src/verify.rs) checks the target before replacing text or sending. [overlay.rs](native/src/overlay.rs) compiles the two embedded fragment shaders at startup.

## Removing KnobTalk

Quit from the tray. Remove the KnobTalk shortcuts from the Start menu and, if enabled, the Startup folder (`Win+R` → `shell:startup`). The notification identity is stored under `HKCU\Software\Classes\AppUserModelId\KnobTalk.Desktop.Dictation`. The app, native DLLs and downloaded models are contained in the checkout.
