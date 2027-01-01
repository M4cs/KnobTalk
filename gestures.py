"""Separate the button timing from audio inference to avoid missing short taps."""

import ctypes
import logging
import queue
import threading
import time
from ctypes import wintypes as w


class Session:
    def __init__(self, where):
        self.where = where
        self.mode = "pending"
        self.done = threading.Event()
        self.cancelled = False

    def finish(self, cancel=False):
        self.cancelled = cancel
        self.done.set()


class Button:
    MAX_TAP = 0.24
    GAP = 0.36

    def __init__(self):
        self.requests = queue.SimpleQueue()
        self.active = None
        self.pressed = False
        self.arm = None
        self.second = False

    def update(self, held, where, t, disabled=False):
        sess = self.active
        if disabled or (sess and (sess.done.is_set() or sess.where != where)):
            if sess:
                sess.finish(True)
            self.active = None
            self.arm = None
            self.pressed = held
            return
        if held and not self.pressed:
            if sess and sess.mode == "handsfree":
                sess.finish()
                self.active = None
                self.arm = None
            elif where:
                self.second = bool(
                    self.arm and t - self.arm[0] <= self.GAP and where == self.arm[1]
                )
                self.arm = None
                self.start = t
                self.active = Session(where)
        elif (
            held and sess and sess.mode == "pending" and t - self.start >= self.MAX_TAP
        ):
            sess.mode = "hold"
            self.requests.put(sess)
        if not held and self.pressed and sess:
            if sess.mode == "pending" and self.second and t - self.start < self.MAX_TAP:
                sess.mode = "handsfree"
                self.requests.put(sess)
            else:
                if sess.mode == "pending" and t - self.start < self.MAX_TAP:
                    self.arm = (t, where)
                    sess.mode = "tap"
                sess.finish()
                self.active = None
        self.pressed = held

    def poll(self, stop, paused, down, target):
        u = ctypes.windll.user32
        # Reserve only F24 to keep apps from chiming on each unhandled press.
        reserved = u.RegisterHotKey(None, 6201, 0x4000, 0x87)
        logging.info("F24 reserved %s", bool(reserved))
        msg = w.MSG()
        self.pressed = down(0x87)
        try:
            while not stop.wait(0.006):
                if reserved:
                    while u.PeekMessageW(ctypes.byref(msg), None, 0x312, 0x312, 1):
                        pass
                held = down(0x87)
                where = target() if self.active or (held and not self.pressed) else None
                self.update(
                    held, where, time.perf_counter(), paused.is_set() or down(27)
                )
        finally:
            if reserved:
                u.UnregisterHotKey(None, 6201)
            if self.active:
                self.active.finish(True)
