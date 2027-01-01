"""Separate the button timing from audio inference to avoid missing short taps."""

import ctypes
import logging
import queue
import threading
import time
from ctypes import wintypes as w

from rotation import Encoder, threshold


class Session:
    def __init__(self, where):
        self.where = where
        self.mode = "pending"
        self.done = threading.Event()
        self.cancelled = False
        self.submit = False
        self.progress = 0.0
        self.outcome = 0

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

    def update(self, held, where, t, disabled=False, progress=0.0):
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
        if sess and sess.mode == "hold":
            sess.progress = min(1.0, progress)
            if sess.progress >= 1.0:
                sess.submit = True
                sess.finish()
                self.active = self.arm = None
                self.pressed = held
                return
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

    def poll(self, stop, paused, down, target, rotation=None):
        u = ctypes.windll.user32
        # Reserve F24 continuously. The volume hotkeys last only for a press.
        reserved = u.RegisterHotKey(None, 6201, 0x4000, 0x87)
        logging.info("F24 reserved %s", bool(reserved))
        msg = w.MSG()
        encoder = Encoder()
        limit = threshold()
        calibrating = False
        self.pressed = down(0x87)
        try:
            while not stop.wait(0.006):
                if reserved or encoder.reserved:
                    while u.PeekMessageW(ctypes.byref(msg), None, 0x312, 0x312, 1):
                        pass
                held = down(0x87)
                disabled = paused.is_set() or down(27)
                if (
                    rotation
                    and held
                    and not self.pressed
                    and not self.active
                    and not disabled
                ):
                    calibrating = rotation.calibrate.is_set()
                    if calibrating or rotation.enabled.is_set():
                        encoder.start()
                encoder.poll()
                progress = 0.0
                if encoder.device is not None and limit and rotation.enabled.is_set():
                    progress = encoder.turn.steps / limit
                if not held or disabled:
                    connected = encoder.device is not None
                    if connected:
                        encoder.close()
                    if calibrating:
                        limit = rotation.save(
                            encoder.turn if connected and not disabled else None
                        )
                        calibrating = False
                        self.arm = None
                        self.pressed = held
                        continue
                if calibrating:
                    self.pressed = held
                    continue
                where = target() if self.active or (held and not self.pressed) else None
                self.update(held, where, time.perf_counter(), disabled, progress)
        finally:
            encoder.close()
            if reserved:
                u.UnregisterHotKey(None, 6201)
            if self.active:
                self.active.finish(True)
