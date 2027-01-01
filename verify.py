"""Only erase an exact, verified suffix at a collapsed editable caret."""

import ctypes as c
from pathlib import Path

import comtypes.client as cc
import win32api
import win32process

u = cc.GetModule("UIAutomationCore.dll")
import win32con as wc
import win32gui as gui
from live import Input, Keyboard, down, target, user


def native_matches(hwnd, text):
    if gui.GetClassName(hwnd).lower() != "edit":
        return False
    if gui.GetWindowLong(hwnd, wc.GWL_STYLE) & (0x20 | 0x800):
        return False
    left = c.c_uint()
    right = c.c_uint()

    def message(code, a, b):
        n = c.c_size_t()
        if not user.SendMessageTimeoutW(
            c.c_void_p(hwnd), code, c.c_size_t(a), c.c_size_t(b), 2, 200, c.byref(n)
        ):
            raise RuntimeError("Editor unavailable")
        return n.value

    message(wc.EM_GETSEL, c.addressof(left), c.addressof(right))
    if left.value != right.value:
        return False
    line = message(wc.EM_LINEFROMCHAR, left.value, 0)
    offset = left.value - message(wc.EM_LINEINDEX, line, 0)
    if not len(text) <= offset <= 8192:
        return False
    buf = c.create_unicode_buffer(offset + 1)
    c.c_uint16.from_buffer(buf).value = offset
    size = message(wc.EM_GETLINE, line, c.addressof(buf))
    return size == offset and buf[offset - len(text) : offset] == text


# Limit an edit to a recently dictated suffix and compare the actual caret text.
import time
import unicodedata

from live import type_here

ALIASES = str.maketrans(
    {
        "\xa0": " ",
        "\u202f": " ",
        "\u2007": " ",
        "’": "'",
        "‘": "'",
        "“": '"',
        "”": '"',
        "‐": "-",
        "‑": "-",
    }
)


def normalize(s):
    return unicodedata.normalize("NFC", s.translate(ALIASES))


def same(a, b):
    return normalize(a) == normalize(b)


def safe(where):
    return target() == where and not any(
        down(k) for k in (1, 2, 16, 17, 18, 27, 91, 92)
    )


def discord_window(hwnd):
    _, pid = win32process.GetWindowThreadProcessId(hwnd)
    process = win32api.OpenProcess(0x1000, False, pid)
    try:
        name = c.create_unicode_buffer(1024)
        size = c.c_uint(len(name))
        if not c.windll.kernel32.QueryFullProcessImageNameW(
            c.c_void_p(int(process)), 0, name, c.byref(size)
        ):
            return False
        return Path(name.value).name.casefold() in (
            "discord.exe",
            "discordptb.exe",
            "discordcanary.exe",
        )
    finally:
        process.Close()


def discord_draft_matches(el, text):
    """Discord's Chromium text range can include content outside the composer.
    Require an exact whole draft and a single collapsed selection instead.
    This never grants permission to select or replace text.
    """
    if (
        not text.strip()
        or el.CurrentIsPassword
        or not el.CurrentIsEnabled
        or not el.CurrentHasKeyboardFocus
        or el.CurrentControlType != u.UIA_EditControlTypeId
        or el.CurrentAriaRole != "textbox"
        or el.CurrentFrameworkId != "Chrome"
    ):
        return False
    raw = el.GetCurrentPattern(u.UIA_TextPatternId)
    value = el.GetCurrentPattern(u.UIA_ValuePatternId)
    if not raw or not value:
        return False
    sel = raw.QueryInterface(u.IUIAutomationTextPattern).GetSelection()
    if not sel or sel.Length != 1:
        return False
    caret = sel.GetElement(0)
    if caret.CompareEndpoints(0, caret, 1) != 0:
        return False
    draft = value.QueryInterface(u.IUIAutomationValuePattern)
    if draft.CurrentIsReadOnly:
        return False
    # Ignore Slate boundary markers only at the outer edges.
    return same((draft.CurrentValue or "").strip("\u200b\ufeff"), text)


def range_before(el, text):
    if el.CurrentIsPassword or not el.CurrentIsEnabled:
        return None, "protected"
    if el.CurrentControlType not in (
        u.UIA_EditControlTypeId,
        u.UIA_DocumentControlTypeId,
    ):
        return None, "not-edit"
    raw = el.GetCurrentPattern(u.UIA_TextPatternId)
    if not raw:
        return None, "no-text-pattern"
    pattern = raw.QueryInterface(u.IUIAutomationTextPattern)
    sel = pattern.GetSelection()
    if not sel or sel.Length != 1:
        return None, "selection-count"
    end = sel.GetElement(0)
    if end.CompareEndpoints(0, end, 1) != 0:
        return None, "selection-active"
    span = end.Clone()
    span.MoveEndpointByUnit(0, 0, -len(text))
    actual = span.GetText(len(text) + 2) or ""
    if same(actual, text):
        return (span, end, pattern), "range"
    if not actual:
        return None, "empty-range"
    if len(actual) < len(text):
        return None, "short-range"
    if normalize(actual).casefold() == normalize(text).casefold():
        return (span, end, pattern), "autocase"
    return None, "content-mismatch"


def suffix_matches(el, text):
    return range_before(el, text)[0] is not None


def send_edit(count, replacement, where, selected=True):
    if not safe(where):
        return False
    if selected and replacement:
        type_here(replacement, where)
        return True
    events = (Input * (2 * count))()
    for i, e in enumerate(events):
        e.type = 1
        e.data.kbd = Keyboard(8, 0, 2 * (i % 2), 0, 0)
    if user.SendInput(len(events), events, c.sizeof(Input)) != len(events):
        return False
    if replacement:
        type_here(replacement, where)
    return True


class Field:
    def __init__(self, where):
        self.where = where
        self.automation = None
        self.element = None
        self.native = gui.GetClassName(where[1]).lower() == "edit"
        self.reason = "unknown"
        if self.native:
            return
        try:
            self.automation = cc.CreateObject(
                u.CUIAutomation, interface=u.IUIAutomation
            )
            self.element = self.automation.GetFocusedElement()
        except Exception:
            self.reason = "no-focused-control"

    def focused(self):
        return (
            safe(self.where)
            and self.element
            and self.automation.CompareElements(
                self.automation.GetFocusedElement(), self.element
            )
        )

    def matches(self, text):
        """Check the typed suffix without modifying the editor selection."""
        if not text or not safe(self.where):
            return False
        try:
            if self.native:
                self.reason = "native-mismatch"
                return native_matches(self.where[1], text)
            if not self.focused():
                self.reason = "field-changed"
                return False
            el = self.automation.GetFocusedElement()
            if not self.automation.CompareElements(el, self.element):
                self.reason = "field-changed"
                return False
            info, self.reason = range_before(el, text)
            if info:
                return self.focused()
            if self.reason in (
                "short-range",
                "content-mismatch",
                "empty-range",
            ) and discord_window(self.where[0]):
                if discord_draft_matches(el, text):
                    self.reason = "discord-draft"
                    return self.focused()
            return False
        except Exception as exc:
            self.reason = "provider-" + type(exc).__name__
            return False

    def submit(self, text, cancelled):
        """Send one Enter only after the editor exposes the final transcript."""
        if not text.strip():
            self.reason = "empty-draft"
            return False
        for delay in (0.016, 0.024, 0.04, 0.06, 0.10, 0.15):
            time.sleep(delay)
            if cancelled() or not safe(self.where) or down(13):
                self.reason = "cancelled-or-modifier"
                return False
            if self.matches(text):
                if cancelled() or not safe(self.where) or down(13):
                    self.reason = "cancelled-or-modifier"
                    return False
                pair = (Input * 2)()
                for i, event in enumerate(pair):
                    event.type = 1
                    event.data.kbd = Keyboard(13, 0, i * 2, 0, 0)
                if user.SendInput(2, pair, c.sizeof(Input)) == 2:
                    return True
                self.reason = "input-blocked"
                return False
        return False

    def change(self, old, new="", context=""):
        self.selecting = False
        if (
            not old
            or len(old) > 2400
            or any(not k.isprintable() and k != "\xa0" for k in old)
        ):
            self.reason = "edit-size"
            return False
        if not safe(self.where):
            self.reason = "focus-or-modifier"
            return False
        try:
            if self.native:
                if not native_matches(self.where[1], context + old):
                    self.reason = "native-mismatch"
                    return False
                hwnd = self.where[1]
                pos = gui.SendMessage(hwnd, wc.EM_GETSEL, 0, 0) & 0xFFFF
                if pos < len(old) or pos >= 65535:
                    return False
                if not safe(self.where):
                    return False
                self.selecting = True
                gui.SendMessage(hwnd, wc.EM_SETSEL, pos - len(old), pos)
                if gui.SendMessage(hwnd, wc.EM_GETSEL, 0, 0) & 0xFFFFFFFF != (
                    pos << 16
                ) | (pos - len(old)):
                    return False
                return send_edit(1, new, self.where)
            for wait in (0, 0.035, 0.075, 0.10):
                if wait:
                    time.sleep(wait)
                if not self.focused():
                    self.reason = "field-changed"
                    return False
                info, self.reason = range_before(self.element, context + old)
                if info:
                    break
                if self.reason in ("protected", "selection-active", "not-edit"):
                    return False
            if not info:
                return False
            span, end, pattern = info
            if context:
                span = end.Clone()
                span.MoveEndpointByUnit(0, 0, -len(old))
                if (
                    normalize(span.GetText(len(old) + 2) or "").casefold()
                    != normalize(old).casefold()
                ):
                    self.reason = "context-mismatch"
                    return False
            if not self.focused():
                return False
            # GetSelection on the original Chromium pattern can retain the old
            # caret even after the renderer has applied the new selection.
            self.selecting = True
            span.Select()
            self.reason = "selection-stale"
            for delay in (0.016, 0.024, 0.04, 0.06, 0.08, 0.10, 0.14, 0.18, 0.22):
                time.sleep(delay)
                if not self.focused():
                    self.reason = "focus-after-select"
                    return False
                fresh = self.automation.GetFocusedElement()
                raw = fresh.GetCurrentPattern(u.UIA_TextPatternId)
                if not raw:
                    continue
                sel = raw.QueryInterface(u.IUIAutomationTextPattern).GetSelection()
                if sel.Length != 1:
                    self.reason = "multiple-selections"
                    return False
                selected = sel.GetElement(0)
                actual = selected.GetText(len(old) + 2) or ""
                if not actual:
                    continue
                if normalize(actual).casefold() != normalize(old).casefold():
                    self.reason = "selection-mismatch"
                    return False
                if not self.focused():
                    return False
                self.reason = "selection-confirmed"
                return send_edit(1, new, self.where)
        except Exception as exc:
            self.reason = "provider-" + type(exc).__name__
        return False
