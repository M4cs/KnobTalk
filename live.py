"""Append stable speech to a single Windows input without using the clipboard."""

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
    """Only append text. Never backspace over the user's edits."""

    def __init__(self, emit):
        self.emit = emit
        self.space = False
        self.reset()

    def reset(self):
        self.previous = []
        self.written = []

    def update(self, text, final):
        if "<unk>" in text:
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
        start = len(self.written)
        if start and parts[:start] != self.written:
            # A new hypothesis may join or split earlier words. Align by the last matching word.
            blocks = SequenceMatcher(
                None,
                list(map(norm, self.written)),
                list(map(norm, parts)),
                autojunk=False,
            ).get_matching_blocks()
            if len(blocks) > 1:
                a, b, n = blocks[-2]
                if a + n == len(self.written) and abs(b - a) <= 3:
                    start = b + n
        if start >= stop:
            return
        out = " ".join(parts[start:stop])
        if self.space and not out.startswith((",", ".", ":", ";", "?", "!")):
            out = " " + out
        self.emit(out)
        self.written = parts[:stop]
        self.space = True


class Speech:
    def __init__(self, model, rate, emit, reference=None):
        self.reference = reference
        self.model, self.rate = model, rate
        self.words = Words(emit)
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
            audio = np.pad(audio, (0, 1600 if final else 480))
            result = self.model.recognize(audio)
            if voice_gate.accept(result, self.level):
                self.words.update(result, final)
        if final:
            self.reset()
