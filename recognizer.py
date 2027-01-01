"""Own CUDA in a persistent helper so loading ONNX can't stall mic callbacks."""

import gc
import json
import logging
import os
import queue
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path

log = logging.getLogger(__name__)
ROOT = Path(__file__).resolve().parent
NATIVE = ROOT / "runtime" / "knobtalk-asr.exe"
IDLE_SECONDS = 60
HEADER = struct.Struct("<i")
LOAD, SLEEP = -1, 0


def serve():
    sys.path.insert(0, str(ROOT))
    from engine import load, np

    inp = sys.stdin.buffer
    model = None
    while header := inp.read(HEADER.size):
        (size,) = HEADER.unpack(header)
        if size == LOAD:
            model = load()
            if "CUDAExecutionProvider" not in model.asr._encoder.get_providers():
                raise RuntimeError("CUDA unavailable")
            response = "ready"
        elif size == SLEEP:
            model = None
            gc.collect()
            response = "idle"
        else:
            if not 0 < size <= 16_000 * 4 * 60 or size % 4 or model is None:
                raise ValueError("Invalid speech buffer")
            data = inp.read(size)
            if len(data) != size:
                return
            response = model.recognize(np.frombuffer(data, dtype=np.float32))
            del data
        print(json.dumps(response, ensure_ascii=True), flush=True)
        del response


def reader(pipe, replies):
    try:
        for line in pipe:
            replies.put(json.loads(line))
    finally:
        replies.put(None)


class Recognizer:
    """Single client, one outstanding request. Anonymous pipes stay on this PC."""

    def __init__(self, native=None):
        self.process = None
        self.native = (
            (NATIVE.is_file() and os.getenv("KNOBTALK_ENGINE") != "python")
            if native is None
            else native
        )
        self.state = "idle"
        self.last_use = time.monotonic()

    def _start(self):
        if self.native:
            args = [str(NATIVE)]
        else:
            args = [str(Path(sys.executable).with_name("python.exe")), "-I"]
            if sys.flags.no_site:
                args.append("-S")
            args.append(str(ROOT / "recognizer.py"))
        self.process = subprocess.Popen(
            args,
            cwd=ROOT,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            creationflags=subprocess.CREATE_NO_WINDOW,
        )
        self.replies = queue.Queue()
        threading.Thread(
            target=reader,
            args=(self.process.stdout, self.replies),
            daemon=True,
            name="Parakeet replies",
        ).start()

    def _send(self, size, data=None):
        pipe = self.process.stdin
        try:
            pipe.write(HEADER.pack(size))
            if data is not None:
                pipe.write(data)
            pipe.flush()
        except OSError:
            self.close()
            raise

    def _receive(self):
        try:
            value = self.replies.get(timeout=30)
        except queue.Empty:
            value = None
        if value is None:
            self.close()
            raise RuntimeError("Parakeet helper unavailable")
        return value

    def _fallback(self):
        self.close()
        self.native = False
        log.warning("Rust ASR unavailable, switching to Python for this run")
        self.wake()

    def wake(self):
        if self.process is not None and self.process.poll() is not None:
            self.close()
        if self.state == "idle":
            self.started = time.monotonic()
            try:
                if self.process is None:
                    self._start()
                self._send(LOAD)
            except OSError:
                if not self.native:
                    raise
                self._fallback()
                return
            self.state = "loading"

    def ready(self, wait=False):
        if self.state == "loading" and (wait or not self.replies.empty()):
            try:
                if self._receive() != "ready":
                    self.close()
                    raise RuntimeError("Parakeet did not load")
            except RuntimeError:
                if not self.native:
                    raise
                self._fallback()
                return self.ready(wait)
            self.state = "ready"
            log.info(
                "Ultra ready on CUDA (%s) in %.0f ms",
                "Rust" if self.native else "Python",
                (time.monotonic() - self.started) * 1000,
            )
        return self.state == "ready"

    def recognize(self, audio):
        if not self.ready(wait=True):
            raise RuntimeError("Parakeet was not started")
        try:
            self._send(audio.nbytes, memoryview(audio).cast("B"))
            return self._receive()
        except (OSError, RuntimeError):
            if not self.native:
                raise
            self._fallback()
            return self.recognize(audio)

    def released(self):
        self.last_use = time.monotonic()

    def sleep_if_idle(self):
        if self.state == "idle" or time.monotonic() - self.last_use < IDLE_SECONDS:
            return False
        if not self.ready():
            return False
        self._send(SLEEP)
        if self._receive() != "idle":
            self.close()
            raise RuntimeError("Failed to unload Ultra")
        self.state = "idle"
        log.info("Ultra weights released after %s seconds idle", IDLE_SECONDS)
        return True

    def close(self):
        child, self.process = self.process, None
        self.state = "idle"
        if child is None:
            return
        try:
            child.stdin.close()
        except OSError:
            pass
        try:
            child.wait(timeout=2)
        except subprocess.TimeoutExpired:
            child.terminate()
            child.wait(timeout=3)
        child.stdout.close()


if __name__ == "__main__":
    serve()
