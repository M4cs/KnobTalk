import ctypes as c
import logging
import os
import queue
import sys
import threading
import time
from logging.handlers import RotatingFileHandler
from pathlib import Path

BASE = Path(__file__).resolve().parent
sys.path.insert(0, str(BASE))
os.chdir(BASE)
kernel = c.WinDLL("kernel32", use_last_error=True)
kernel.CreateMutexW.restype = c.c_void_p
mutex = kernel.CreateMutexW(None, False, "Local\\KnobTalk-BNR1-PTT")
if c.get_last_error() == 183:
    sys.exit()
logging.basicConfig(
    handlers=[RotatingFileHandler(BASE / "status.log", maxBytes=100000, backupCount=1)],
    level=logging.INFO,
    format="%(asctime)s %(message)s",
)


def error(kind, exc, tb):
    logging.error("Startup failed", exc_info=(kind, exc, tb))
    c.windll.user32.MessageBoxW(
        0, "Could not start. Check status.log in the KnobTalk folder.", "KnobTalk", 16
    )


sys.excepthook = error
logging.info("Starting KnobTalk, PID %s", os.getpid())
import alerts

alerts.identify()
import pystray
import sounddevice as sd
import win32event
from bleed import Playback
from decide import Draft, Judge
from engine import np
from gestures import Button
from indicator import Indicator
from live import Cancelled, Speech, down, target, type_here
from rotation import Rotation, threshold
from recognizer import Recognizer
from PIL import Image, ImageDraw
from verify import Field

judge = None
literal = threading.Event()
fixed_text = threading.Event()
rotation = Rotation(alerts.notify)


def toggle_rotation(icon, item):
    if threshold():
        flip(rotation.enabled)
    else:
        rotation.arm()


def toggle_edits(icon, item):
    flip(literal)


import winsound

playback = None
mute_cue = threading.Event()
bypass = threading.Event()


def flip(flag):
    if flag.is_set():
        flag.clear()
    else:
        flag.set()


def sound_toggle(icon, item):
    flip(mute_cue)


def filter_toggle(icon, item):
    flip(bypass)


def cue():
    if not mute_cue.is_set():
        try:
            winsound.PlaySound(
                str(BASE / "ready.wav"),
                winsound.SND_FILENAME | winsound.SND_ASYNC | winsound.SND_NODEFAULT,
            )
        except RuntimeError:
            logging.warning("Start sound unavailable")


def badge(color):
    im = Image.new("RGBA", (64, 64))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle((1, 1, 62, 62), 16, fill="#0e192a")
    for i, h in enumerate([14, 29, 45, 23, 34]):
        x = 11 + i * 10
        d.rounded_rectangle((x - 3, 32 - h // 2, x + 3, 32 + h // 2), 3, fill=color)
    return im


colors = {
    "ready": "#53e7c3",
    "speech": "#ff756b",
    "loading": "#ffc25c",
    "paused": "#989ebb",
    "error": "#ffae45",
}
images = {k: badge(v) for k, v in colors.items()}
paused = threading.Event()
stop = threading.Event()
quit_event = win32event.CreateEvent(None, True, False, "Local\\KnobTalk-Quit")


def state(status, description):
    tray.icon = images[status]
    tray.title = "KnobTalk  |  " + description


def toggle(icon, item):
    if paused.is_set():
        paused.clear()
    else:
        paused.set()


def quit_app(icon, item):
    stop.set()
    icon.stop()


def readme(icon, item):
    os.startfile(str(BASE / "Instructions.txt"))


tray = pystray.Icon(
    "KnobTalk",
    images["loading"],
    "KnobTalk  |  Warming up Parakeet",
    menu=pystray.Menu(
        pystray.MenuItem(
            "Hold to talk • Double-tap for hands-free", None, enabled=False
        ),
        pystray.MenuItem(
            "Recording sound", sound_toggle, checked=lambda item: not mute_cue.is_set()
        ),
        pystray.MenuItem(
            "Reduce headphone bleed",
            filter_toggle,
            checked=lambda item: not bypass.is_set(),
        ),
        pystray.MenuItem(
            "Spoken edits", toggle_edits, checked=lambda item: not literal.is_set()
        ),
        pystray.MenuItem(
            "Rolling corrections",
            lambda icon, item: flip(fixed_text),
            checked=lambda item: not fixed_text.is_set(),
        ),
        pystray.MenuItem(
            "Turn to send",
            toggle_rotation,
            checked=lambda item: rotation.enabled.is_set(),
        ),
        pystray.MenuItem("Calibrate BNR1 rotation", lambda icon, item: rotation.arm()),
        pystray.MenuItem(
            "Pause dictation", toggle, checked=lambda item: paused.is_set()
        ),
        pystray.MenuItem("Instructions", readme),
        pystray.Menu.SEPARATOR,
        pystray.MenuItem("Quit KnobTalk", quit_app),
    ),
)


def ready():
    if paused.is_set():
        state("paused", "Paused")
    else:
        state("ready", "Ready • Hold or double-tap F24")


def get_mic():
    for api in sd.query_hostapis():
        if api["name"] == "Windows WASAPI" and api["default_input_device"] >= 0:
            return sd.query_devices(api["default_input_device"])
    return sd.query_devices(kind="input")


def capture(model, session, indicator):
    where = session.where
    if session.done.is_set() or session.mode not in ("hold", "handsfree"):
        return
    model.wake()
    mic = get_mic()
    rate = int(mic["default_samplerate"])
    pending = queue.SimpleQueue()
    begin = time.perf_counter()
    first = threading.Event()
    reference = playback.session(session.done, not bypass.is_set())

    def input_block(data, frames, stamp, status):
        if not session.done.is_set() and not paused.is_set() and not stop.is_set():
            block = data.copy()
            indicator.audio(block)
            pending.put((block, time.perf_counter()))
            first.set()

    def send(text):
        if session.cancelled or stop.is_set() or paused.is_set():
            raise Cancelled("Stopped")
        type_here(text, where)
        if not sent[0]:
            logging.info("First output %.0f ms", (time.perf_counter() - begin) * 1000)
        sent[0] = True

    sent = [False]
    if not where:
        raise Cancelled("Select an editable field")
    current = Field(where)
    can_submit = True
    rolling = not fixed_text.is_set()

    def interrupted():
        return session.cancelled or paused.is_set() or stop.is_set() or down(27)

    def correct(tail, new, context):
        nonlocal rolling, can_submit
        if not rolling:
            return False
        if interrupted():
            raise Cancelled("Stopped")
        if current.change(tail, new, context):
            logging.info("Verified rolling correction")
            return True
        logging.info("Rolling correction skipped: %s", current.reason)
        rolling = can_submit = False
        if current.selecting or current.reason in (
            "field-changed",
            "selection-active",
            "protected",
            "focus-or-modifier",
            "content-mismatch",
            "native-mismatch",
            "context-mismatch",
        ):
            raise Cancelled(
                "The field, selection or text changed. Check the last words."
            )
        return False

    def change(tail, new):
        nonlocal can_submit
        if interrupted():
            raise Cancelled("Stopped")
        if current.change(tail, new):
            return True
        can_submit = False
        logging.info("Edit check: %s", current.reason)
        if current.selecting or current.reason == "selection-active":
            raise Cancelled("Check the selection before continuing.")
        alerts.notify(
            "The field or text changed, or the editor could not confirm the range. No text was erased.",
            "Edit skipped",
        )
        return False

    def miss():
        nonlocal can_submit
        can_submit = False
        alerts.notify(
            "No matching earlier words in this recording. Try a longer phrase.",
            "No edit made",
        )

    draft = Draft(send, change, None if literal.is_set() else judge, miss, correct)
    speech = Speech(
        model, rate, draft.feed, reference, draft.revise if rolling else None
    )

    def drain():
        while not pending.empty():
            speech.add(*pending.get_nowait())

    with (
        reference,
        sd.InputStream(
            device=mic["index"],
            samplerate=rate,
            channels=min(2, mic["max_input_channels"]),
            blocksize=rate // 100,
            latency="low",
            dtype="float32",
            callback=input_block,
        ),
    ):
        while not first.wait(0.005):
            if session.done.is_set():
                return
            if time.perf_counter() - begin > 1:
                raise Cancelled("Microphone did not start")
        if session.done.is_set() or stop.is_set() or paused.is_set():
            return
        cue()
        latency = (time.perf_counter() - begin) * 1000
        logging.info("Mic started %.0f ms (%s)", latency, session.mode)
        indicator.show(where, session)
        if session.mode == "handsfree":
            state("speech", "Hands-free • Tap to stop")
        else:
            state("speech", "Listening • Release to finish")
        while not session.done.is_set():
            if win32event.WaitForSingleObject(quit_event, 0) == 0:
                session.finish(True)
                break
            if paused.is_set() or stop.is_set() or down(27) or target() != where:
                raise Cancelled("Stopped or focus changed")
            if time.perf_counter() - begin > 300:
                raise Cancelled("Five-minute safety limit")
            drain()
            if model.ready():
                speech.run()
            draft.tick()
            time.sleep(0.005)
        if not session.submit:
            indicator.hide()
        if session.cancelled:
            return
        release = time.perf_counter()
    drain()
    # Even if released while the weights were loading, finish the buffered
    # audio in the original field. Keep cancellation active during the wait.
    while not model.ready():
        if interrupted() or target() != where:
            raise Cancelled("Stopped or focus changed")
        if time.perf_counter() - release > 30:
            model.close()
            raise RuntimeError("Timed out loading Ultra")
        time.sleep(0.008)
    speech.run(True)
    draft.flush()
    reference.clear()
    if session.submit:

        def blocked():
            return interrupted() or not rotation.enabled.is_set()

        if can_submit and current.submit(draft.written, blocked):
            session.outcome = 1
            logging.info("BNR1 turn submitted")
        else:
            session.outcome = -1
            logging.info(
                "BNR1 submit skipped (%s)",
                current.reason if can_submit else "edit-skipped",
            )
            if draft.written.strip():
                alerts.notify(
                    "Check the text and send manually. KnobTalk could not confirm the final draft.",
                    "Send skipped",
                )
    logging.info(
        "Finished. Final pass %.0f ms, output %s",
        (time.perf_counter() - release) * 1000,
        sent[0],
    )


def worker(icon):
    global playback, judge
    icon.visible = True
    model = Recognizer()
    try:
        # WASAPI starts on this dedicated worker and needs its own COM apartment.
        com = c.windll.ole32.CoInitializeEx(None, 0)
        if com < 0:
            raise OSError("Failed to initialize WASAPI COM apartment", com)
        playback = Playback()
        try:
            judge = Judge()
            logging.info("CPU intent model ready")
        except Exception:
            logging.exception("Voice commands unavailable")
            literal.set()
        model.wake()
        # Warm up the GPU without opening a microphone or bundling any speech.
        model.recognize(np.zeros(16000, dtype=np.float32))
        logging.info(
            "Ready. Parakeet Ultra. Provider %s. Input %s",
            "CUDAExecutionProvider",
            get_mic()["name"],
        )
        model.released()
        ready()
        button = Button()
        indicator = Indicator(stop)
        threading.Thread(
            target=button.poll,
            args=(stop, paused, down, target, rotation),
            daemon=True,
            name="Knob gestures",
        ).start()
        was_paused = False
        while not stop.is_set():
            if win32event.WaitForSingleObject(quit_event, 8) == 0:
                quit_app(icon, None)
                break
            if was_paused != paused.is_set():
                was_paused = paused.is_set()
                ready()
            if button.requests.empty():
                try:
                    if model.sleep_if_idle() and not was_paused:
                        state("ready", "Ready • Ultra sleeping until you dictate")
                except Exception:
                    logging.exception("Could not release Ultra")
                    model.close()
            else:
                session = button.requests.get_nowait()
                if was_paused or session.cancelled:
                    continue
                try:
                    capture(model, session, indicator)
                except Cancelled as why:
                    logging.info("Cancelled: %s", why)
                    if not paused.is_set() and not stop.is_set():
                        alerts.notify(str(why), "Dictation stopped")
                except Exception:
                    logging.exception("Dictation error")
                    alerts.notify(
                        "Check your microphone, then quit and reopen KnobTalk.",
                        "Dictation problem",
                    )
                finally:
                    model.released()
                    if session.submit and not session.outcome:
                        session.outcome = -1
                    indicator.hide()
                    if not session.done.is_set():
                        session.finish(True)
                if not stop.is_set():
                    ready()
    except Exception:
        logging.exception("Engine error")
        state("error", "Startup failed • See status.log")
        alerts.notify(
            "See status.log in the KnobTalk folder.", "Parakeet could not start"
        )
    finally:
        model.close()
        if playback:
            playback.close()
        if com >= 0:
            c.windll.ole32.CoUninitialize()


tray.run(setup=worker)
stop.set()
logging.info("Stopped")
