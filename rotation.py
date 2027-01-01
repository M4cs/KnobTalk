"""Read only the BNR1 consumer-control collection during an F24 press."""

import ctypes
import logging
import threading
import winreg
from pathlib import Path

import pywintypes
import win32event
import win32file

log = logging.getLogger(__name__)
CALIBRATION = Path(__file__).with_name("rotation.txt")
INTERFACES = r"SYSTEM\CurrentControlSet\Control\DeviceClasses\{4d1e55b2-f16f-11cf-88cb-001111000030}"
PREFIX = "##?#HID#VID_4249&PID_4287&MI_02&COL03#"


def open_device():
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, INTERFACES) as key:
        for i in range(winreg.QueryInfoKey(key)[0]):
            name = winreg.EnumKey(key, i)
            if name.upper().startswith(PREFIX):
                try:
                    return win32file.CreateFile(
                        "\\\\?\\" + name[4:],
                        win32file.GENERIC_READ,
                        3,
                        None,
                        win32file.OPEN_EXISTING,
                        win32file.FILE_FLAG_OVERLAPPED,
                        None,
                    )
                except (OSError, pywintypes.error):
                    continue
    return None


def threshold():
    try:
        count = int(CALIBRATION.read_text().strip())
        if 8 <= count <= 120:
            return count
    except (OSError, ValueError):
        pass
    return 0


class Rotation:
    def __init__(self, notify):
        self.notify = notify
        self.enabled = threading.Event()
        self.calibrate = threading.Event()
        if threshold():
            self.enabled.set()

    def arm(self):
        self.calibrate.set()
        self.notify(
            "Hold the knob, turn one full circle clockwise and release. No speech or send during calibration.",
            "Calibrate BNR1",
        )

    def save(self, turn):
        self.calibrate.clear()
        if turn and 8 <= turn.steps <= 120 and not turn.reverse:
            try:
                CALIBRATION.write_text(str(turn.steps))
                self.enabled.set()
                self.notify(
                    f"One clockwise turn is {turn.steps} steps. Turn to send is on.",
                    "BNR1 calibrated",
                )
                return turn.steps
            except OSError:
                log.warning("Could not store BNR1 calibration")
        self.notify(
            "Try a single clockwise turn while holding the BNR1.", "Calibration skipped"
        )
        return threshold()


class Turn:
    """The knob emits a press and a neutral HID report for each step."""

    def __init__(self):
        self.steps = self.reverse = self.last = 0

    def report(self, data):
        if len(data) != 3:
            return
        usage = int.from_bytes(data[1:], "little")
        if usage != self.last:
            if usage == 0xE9:
                self.steps += 1
            elif usage == 0xEA:
                self.reverse += 1
                self.steps = max(0, self.steps - 1)
        self.last = usage


class Encoder:
    def __init__(self):
        self.device = None
        self.reserved = []
        self.pending = None
        self.turn = Turn()
        self.user = ctypes.windll.user32

    def start(self):
        self.turn = Turn()
        try:
            self.device = open_device()
            if self.device is None:
                return
            for ident, vk in ((6202, 0xAF), (6203, 0xAE)):
                if not self.user.RegisterHotKey(None, ident, 0, vk):
                    log.warning("Volume keys unavailable, rotation disabled")
                    self.close()
                    return
                self.reserved.append(ident)
            self.op = pywintypes.OVERLAPPED()
            self.op.hEvent = win32event.CreateEvent(None, True, False, None)
            self.poll()
        except Exception:
            log.exception("Rotation unavailable")
            self.close()

    def poll(self):
        if self.device is None:
            return
        try:
            for _ in range(64):
                if self.pending is None:
                    win32event.ResetEvent(self.op.hEvent)
                    _, self.pending = win32file.ReadFile(self.device, 3, self.op)
                if win32event.WaitForSingleObject(self.op.hEvent, 0) != 0:
                    return
                size = win32file.GetOverlappedResult(self.device, self.op, False)
                self.turn.report(bytes(self.pending[:size]))
                self.pending = None
        except Exception:
            log.exception("Rotation interrupted")
            self.close()

    def close(self):
        for ident in self.reserved:
            self.user.UnregisterHotKey(None, ident)
        self.reserved.clear()
        if self.device is not None:
            if self.pending is not None:
                try:
                    win32file.CancelIo(self.device)
                    win32file.GetOverlappedResult(self.device, self.op, True)
                except (OSError, pywintypes.error):
                    pass
            self.device.Close()
            self.device = None
        self.pending = self.op = None
