"""Top-centre OpenGL fluid indicator. Audio never leaves the microphone session."""

import ctypes as c
import logging
import math
import threading
import time
from ctypes import wintypes as w
from pathlib import Path

import moderngl as gl
import win32api as api
import win32con as wc
import win32gui as gui
from engine import np

HERE = Path(__file__).resolve().parent
VERTEX = """#version 330
out vec2 uv;
void main(){
    uv=vec2((gl_VertexID<<1)&2,gl_VertexID&2);
    gl_Position=vec4(2.*uv-1.,0.,1.);
}"""


class Meter:
    def __init__(self):
        self.level = 0.0
        self.bands = np.zeros(3)
        self.loud = 0.035
        self.beat = 0.0
        self.clock = 0.0

    def update(self, samples, dt):
        strength = 0.0
        bands = np.zeros(3)
        if samples is not None:
            mono = samples[:, np.argmax(np.mean(samples * samples, axis=0))]
            if len(mono) >= 32:
                power = float(np.std(mono))
                self.loud = max(0.016, power, self.loud * math.exp(-dt * 0.6))
                strength = float(np.clip((power - 0.0015) / self.loud, 0, 1)) ** 0.57
                if strength > 0:
                    spectrum = abs(np.fft.rfft(mono * np.hanning(len(mono))))
                    # 10 ms WASAPI blocks give bins 100 Hz apart.
                    bands = np.array(
                        [
                            np.linalg.norm(spectrum[a:b])
                            for a, b in [(1, 4), (4, 17), (17, 71)]
                        ]
                    )
                    bands = (
                        np.clip(
                            bands / (np.linalg.norm(bands) + 1e-7) * [1.15, 1.5, 3.2],
                            0,
                            1,
                        )
                        * strength
                    )
        self.level += (strength - self.level) * (
            1 - math.exp(-dt * (54 if strength > self.level else 7.5))
        )
        self.bands += (bands - self.bands) * (
            1 - np.exp(-dt * np.where(bands > self.bands, 42.0, 8.0))
        )
        self.clock += dt * (0.67 + 1.36 * self.level + 0.45 * self.bands[2])
        return self.clock, self.level, tuple(self.bands)


class Fluid:
    def __init__(self):
        self.ctx = gl.create_standalone_context(require=330)
        ctx = self.ctx
        logging.info("Vortex renderer %s", ctx.info["GL_RENDERER"])

        def program(name):
            return ctx.program(
                vertex_shader=VERTEX,
                fragment_shader=(HERE / name).read_text(encoding="utf-8"),
            )

        self.flow = program("flow.frag")
        self.final = program("ring.frag")
        self.flow["flow"] = 0
        self.flow["auxiliary"] = 1
        self.final["flow"] = 0
        self.quad = ctx.vertex_array(self.flow, [])
        self.draw = ctx.vertex_array(self.final, [])

        def buffer(channels):
            tex = ctx.texture((320, 80), channels, dtype="f2")
            tex.repeat_x = tex.repeat_y = False
            tex.filter = (gl.LINEAR, gl.LINEAR)
            return ctx.framebuffer([tex])

        self.a, self.b = buffer(4), buffer(4)
        self.p, self.q = buffer(2), buffer(2)
        self.output = None
        self.reset()

    def reset(self):
        for f in (self.a, self.b, self.p, self.q):
            f.use()
            f.clear()

    def resize(self, size):
        if self.output and self.output.size == size:
            return
        if self.output:
            self.output.release()
        self.output = self.ctx.simple_framebuffer(size, components=4, dtype="f1")

    def frame(self, clock, energy, bands, dt, reveal=1.0, turn=(0.0, 0.0, 0.0)):
        for program in (self.flow, self.final):
            program["clock"] = clock
            program["energy"] = energy
            program["voice"] = bands
        self.flow["dt"] = min(0.034, dt)
        self.final["reveal"] = reveal
        self.final["turn"] = turn

        def run(kind, src, dst):
            src.color_attachments[0].use(0)
            dst.use()
            self.flow["pass"] = kind
            self.quad.render(vertices=3)

        run(0, self.a, self.b)
        run(1, self.b, self.p)
        for _ in range(5):
            run(2, self.p, self.q)
            run(2, self.q, self.p)
        self.p.color_attachments[0].use(1)
        run(3, self.b, self.a)
        self.a.color_attachments[0].use(0)
        self.output.use()
        self.draw.render(vertices=3)
        return self.output.read(components=4)

    def close(self):
        self.ctx.release()


class Surface:
    """Persistent top-down BGRA DIB for a click-through per-pixel alpha window."""

    def __init__(self, size):
        import struct

        self.size = size
        self.dc = gui.CreateCompatibleDC(0)
        header = struct.pack(
            "<IiiHHIIiiII", 40, size[0], -size[1], 1, 32, 0, 0, 0, 0, 0, 0
        )
        create = c.windll.gdi32.CreateDIBSection
        create.restype = w.HANDLE
        self.ptr = c.c_void_p()
        self.bmp = create(w.HDC(self.dc), header, 0, c.byref(self.ptr), None, 0)
        if not self.bmp:
            raise c.WinError()
        self.old = gui.SelectObject(self.dc, self.bmp)

    def present(self, hwnd, position, pixels):
        c.memmove(self.ptr, pixels, len(pixels))
        gui.UpdateLayeredWindow(
            hwnd, 0, position, self.size, self.dc, (0, 0), 0, (0, 0, 255, 1), 2
        )

    def close(self):
        gui.SelectObject(self.dc, self.old)
        gui.DeleteObject(self.bmp)
        gui.DeleteDC(self.dc)


def placement(hwnd):
    mon = api.MonitorFromWindow(hwnd, 2)
    left, top, right, bottom = api.GetMonitorInfo(mon)["Work"]
    dpi = c.c_uint(96)
    c.windll.shcore.GetDpiForMonitor(
        w.HANDLE(int(mon)), 0, c.byref(dpi), c.byref(c.c_uint())
    )
    scale = dpi.value / 96.0
    h = min(round(96 * scale), (right - left) // 6)
    return (h, h), ((left + right - h) // 2, top + round(3 * scale))


class Indicator:
    def __init__(self, stop):
        self.stop = stop
        self.where = None
        self.session = None
        self.samples = None
        self.wake = threading.Event()
        self.ready = threading.Event()
        self.stats = None
        threading.Thread(target=self._window, daemon=True, name="Voice vortex").start()

    def show(self, where, session=None):
        self.session = session
        self.where = where
        self.wake.set()

    def audio(self, block):
        if self.where:
            self.samples = block

    def hide(self):
        self.where = None
        self.samples = None
        self.wake.clear()

    def _window(self):
        c.windll.user32.SetThreadDpiAwarenessContext(c.c_void_p(-4))
        flags = (
            wc.WS_EX_LAYERED
            | wc.WS_EX_TRANSPARENT
            | wc.WS_EX_TOOLWINDOW
            | 0x08000000
            | wc.WS_EX_TOPMOST
        )
        hwnd = gui.CreateWindowEx(
            flags,
            "Static",
            "KnobTalk voice vortex",
            wc.WS_POPUP,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            None,
        )
        surface = fluid = None
        try:
            fluid = Fluid()
            fluid.resize((96, 96))
            fluid.frame(0, 0, (0.0, 0.0, 0.0), 1 / 60)
            self.ready.set()
            while not self.stop.is_set():
                gui.PumpWaitingMessages()
                if not self.wake.wait(0.1):
                    continue
                where = self.where
                if not where:
                    continue
                size, pos = placement(where[0])
                if not surface or surface.size != size:
                    if surface:
                        surface.close()
                    surface = Surface(size)
                    fluid.resize(size)
                fluid.reset()
                meter = Meter()
                start = deadline = prev = time.perf_counter()
                frames = 0
                opacity = 0.0
                morph = progress = verdict = 0.0
                fade_out = None
                while not self.stop.is_set():
                    if self.where is not None and self.where != where:
                        break
                    gui.PumpWaitingMessages()
                    now = time.perf_counter()
                    dt = min(0.05, now - prev) if frames else 1 / 60
                    prev = now
                    controls = meter.update(self.samples, dt)
                    take = self.session
                    amount = take.progress if take else 0.0
                    result = take.outcome if take else 0
                    morph += (float(amount > 0) - morph) * (1 - math.exp(-dt * 17))
                    progress += (amount - progress) * (1 - math.exp(-dt * 36))
                    if amount >= 1:
                        progress = 1.0
                    verdict += (result - verdict) * (1 - math.exp(-dt * 18))
                    if self.where is None:
                        if fade_out is None:
                            fade_out = now + (0.36 if result else 0)
                            exit_level = opacity
                        u = min(1.0, max(0.0, (now - fade_out) / 0.88))
                        opacity = exit_level * (1.0 - u * u * (3.0 - 2.0 * u))
                        if u >= 1.0:
                            break
                    elif fade_out is not None:
                        fade_out = None
                        morph = progress = verdict = 0.0
                        start = now - 0.18 * (1 - math.sqrt(1 - opacity))
                    else:
                        fade = min(1.0, (now - start + 0.012) / 0.18)
                        opacity = fade * (2.0 - fade)
                    pixels = fluid.frame(
                        *controls, dt, opacity, (morph, progress, verdict)
                    )
                    surface.present(hwnd, pos, pixels)
                    if frames % 60 == 0:
                        gui.SetWindowPos(
                            hwnd,
                            wc.HWND_TOPMOST,
                            *pos,
                            *size,
                            wc.SWP_NOACTIVATE | wc.SWP_SHOWWINDOW,
                        )
                    frames += 1
                    deadline += 1 / 60
                    remaining = deadline - time.perf_counter()
                    if remaining > 0:
                        time.sleep(remaining)
                    elif remaining < -0.0167:
                        deadline = time.perf_counter()
                gui.ShowWindow(hwnd, wc.SW_HIDE)
                self.stats = (frames, frames / max(0.001, time.perf_counter() - start))
                logging.info("Voice vortex %d frames at %.1f FPS", *self.stats)
        except Exception:
            logging.exception("Voice vortex unavailable")
        finally:
            if surface:
                surface.close()
            if fluid:
                fluid.close()
            gui.DestroyWindow(hwnd)
