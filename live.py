"""Stream speech to a single Windows input without using the clipboard."""

import ctypes as c
from ctypes import wintypes as w
from difflib import SequenceMatcher

import voice_gate
from engine import np
from scipy.signal import resample_poly

user = c.WinDLL("user32", use_last_error=True)
F24 = 0x87


def down(key):
    return bool(user.GetAsyncKeyState(key) & 0x8000)


class GuiThread(c.Structure):
    _fields_ = [
        ("cbSize", w.DWORD),
        ("flags", w.DWORD),
        ("active", w.HWND),
        ("focus", w.HWND),
        ("capture", w.HWND),
        ("menu", w.HWND),
        ("move", w.HWND),
        ("caret", w.HWND),
        ("rc", w.RECT),
    ]


def target():
    a = GuiThread()
    a.cbSize = c.sizeof(a)
    if (
        not user.GetGUIThreadInfo(0, c.byref(a))
        or not a.active
        or not a.focus
        or a.flags & 0x1E
    ):
        return None
    # Skip native password controls. Web views expose their own internal focus.
    name = c.create_unicode_buffer(128)
    user.GetClassNameW(w.HWND(a.focus), name, 128)
    if (
        name.value.lower().startswith(("edit", "richedit"))
        and user.GetWindowLongW(w.HWND(a.focus), -16) & 0x20
    ):
        return None
    return (a.active, a.focus)


class Keyboard(c.Structure):
    _fields_ = [
        ("vk", w.WORD),
        ("scan", w.WORD),
        ("flags", w.DWORD),
        ("time", w.DWORD),
        ("extra", c.c_size_t),
    ]


class Payload(c.Union):
    _fields_ = [("kbd", Keyboard), ("pad", c.c_byte * 32)]


class Input(c.Structure):
    _fields_ = [("type", w.DWORD), ("data", Payload)]


assert c.sizeof(Input) == 40


class Cancelled(Exception):
    pass


def type_here(text, where):
    if not text:
        return
    if (
        not where
        or target() != where
        or any(down(k) for k in [0x1B, 0x11, 0x12, 0x5B, 0x5C])
    ):
        raise Cancelled("Focus changed or shortcut held")
    units = memoryview(text.encode("utf-16le")).cast("H")
    events = (Input * (2 * len(units)))()
    for i, u in enumerate(units):
        for j in range(2):
            events[i * 2 + j].type = 1
            events[i * 2 + j].data.kbd = Keyboard(0, u, 4 + 2 * j, 0, 0)
    if user.SendInput(len(events), events, c.sizeof(Input)) != len(events):
        raise Cancelled("Windows blocked typing")


def norm(word):
    return word.casefold().strip('.,?!:;"“”()')


class Words:
    """Track the accepted ASR hypothesis separately from the edited document."""

    WINDOW = 8

    def __init__(self, emit, revise=None):
        self.emit = emit
        self.revise = revise
        self.space = False
        self.reset()

    def reset(self):
        self.previous = []
        self.written = []
        self.leading = self.space

    def render(self, words, start):
        out = " ".join(words[start:])
        if (
            out
            and (start or self.leading)
            and not out.startswith((",", ".", ":", ";", "?", "!"))
        ):
            return " " + out
        return out

    def update(self, text, final):
        if "<unk>" in text or not text.strip():
            return
        parts = "".join(ch if ch.isprintable() else " " for ch in text).split()
        stop = len(parts)
        if not final:
            stop = 0
            for old, new in zip(self.previous, parts[:-1]):
                if old != new:
                    break
                stop += 1
        self.previous = parts
        old = self.written
        count = len(old)
        if not stop or (not final and stop < count):
            return
        accepted = parts[:stop]
        if old == accepted:
            return
        start = count
        if old != accepted[:count]:
            # Align the immutable prefix after word splits/joins. Never rewrite
            # words outside the rolling window, even on the final decode.
            blocks = SequenceMatcher(
                None, list(map(norm, old)), list(map(norm, accepted)), autojunk=False
            ).get_matching_blocks()[:-1]
            floor = max(0, count - self.WINDOW)
            left = right = 0
            if floor:
                for a, b, size in blocks:
                    if a + size >= floor:
                        left = max(a, floor)
                        right = b + left - a
                        break
                else:
                    left = count
            while left < count and right < stop and old[left] == accepted[right]:
                left += 1
                right += 1
            if (
                left < count
                and self.revise
                and self.revise(self.render(old, left), self.render(accepted, right))
            ):
                start = stop
            elif blocks:
                # Append only unmatched new speech if the editor cannot verify
                # the old suffix or a voice command already consumed it.
                a, b, size = blocks[-1]
                if abs(b - a) <= self.WINDOW:
                    start = count + b - a
        if start < stop:
            self.emit(self.render(accepted, start))
        self.written = accepted
        self.space = True


def recognition_audio(audio, final):
    # Reuse cuDNN convolution shapes between live passes. On the 4090, the
    # 1.8–2.3 and 6.7–9.6 second shapes can stall for over half a second.
    # Include the centered STFT's extra frame. VAD sees only the real samples.
    minimum = len(audio) + (1600 if final else 480)
    frames = (128, 256, 384, 512, 640, 992, 1152, 1280, 1408, 1536, 1664)
    size = next((n * 160 - 1 for n in frames if n * 160 > minimum), minimum)
    return np.pad(audio, (0, size - len(audio)))


class Speech:
    def __init__(self, model, rate, emit, reference=None, revise=None):
        self.reference = reference
        self.model, self.rate = model, rate
        self.words = Words(emit, revise)
        self.reset()

    def reset(self):
        self.words.reset()
        self.start = None
        self.frames = []
        self.size = self.quiet = self.last = 0
        self.peak = 0
        self.level = 0

    def add(self, block, stamp=None):
        if not self.size and stamp is not None:
            self.start = stamp - len(block) / self.rate
        level = float(np.max(np.abs(block)))
        self.peak = max(self.peak, level)
        self.quiet = (
            self.quiet + len(block)
            if level < max(0.002, min(0.012, self.peak * 0.055))
            else 0
        )
        self.frames.append(block)
        self.size += len(block)

    def run(self, end=False):
        secs = self.size / self.rate
        pause = self.quiet / self.rate
        final = (
            end
            or (secs > 1.1 and pause > 0.49)
            or (secs > 7 and pause > 0.24)
            or secs >= 16
        )
        if not final and (secs < 0.38 or (self.size - self.last) / self.rate < 0.235):
            return
        if secs >= 0.18 and self.peak > 0.002 and (final or pause < 0.36):
            self.last = self.size
            audio = np.concatenate(self.frames)
            if audio.ndim == 2:
                audio = audio[:, np.argmax(np.mean(audio**2, axis=0))]
            if self.rate != 16000:
                audio = resample_poly(audio, 16000, self.rate)
            audio = np.ascontiguousarray(audio, dtype=np.float32)
            if self.reference:
                audio = self.reference.clean(audio, self.start)
                if self.reference.applied and float(np.max(abs(audio))) < 0.002:
                    if final:
                        self.reset()
                    return
            if self.level < 2:
                self.level = max(self.level, voice_gate.evidence(audio))
            if not self.level:
                if final:
                    self.reset()
                return
            audio *= min(20, 0.77 / max(float(np.max(abs(audio))), 0.001))
            result = self.model.recognize(recognition_audio(audio, final))
            if voice_gate.accept(result, self.level):
                self.words.update(result, final)
        if final:
            self.reset()
