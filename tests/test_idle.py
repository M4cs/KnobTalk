"""Test the inactivity timer and wake-up protocol without needing a GPU."""

import io
import queue
import unittest
from unittest.mock import Mock, patch

import numpy as np

from recognizer import HEADER, LOAD, SLEEP, Recognizer


class Idle(unittest.TestCase):
    def setUp(self):
        self.model = Recognizer(native=False)
        self.model.process = Mock(stdin=io.BytesIO())
        self.model.process.poll.return_value = None
        self.model.replies = queue.Queue()
        self.model.state = "ready"

    @patch("recognizer.time.monotonic")
    def test_timeout_and_resume(self, clock):
        clock.return_value = 10
        self.model.released()
        clock.return_value = 69.9
        self.assertFalse(self.model.sleep_if_idle())
        self.assertEqual(self.model.process.stdin.getvalue(), b"")
        self.model.replies.put("idle")
        clock.return_value = 70
        self.assertTrue(self.model.sleep_if_idle())
        self.assertFalse(self.model.sleep_if_idle())
        self.model.wake()
        self.model.wake()
        self.assertFalse(self.model.ready())
        self.model.replies.put("ready")
        self.assertTrue(self.model.ready())
        samples = np.array([0.5, 0, -0.5], dtype=np.float32)
        self.model.replies.put("It works.")
        self.assertEqual(self.model.recognize(samples), "It works.")
        self.assertEqual(
            self.model.process.stdin.getvalue(),
            HEADER.pack(SLEEP)
            + HEADER.pack(LOAD)
            + HEADER.pack(samples.nbytes)
            + samples.tobytes(),
        )

    def test_helper_exit(self):
        self.model.replies.put(None)
        with self.assertRaises(RuntimeError):
            self.model.recognize(np.zeros(320, dtype=np.float32))
        self.assertIsNone(self.model.process)
        self.assertEqual(self.model.state, "idle")

    def test_native_failure_replays_buffer_once(self):
        self.model.native = True
        self.model.replies.put(None)
        audio = np.array([0.1, -0.1], dtype=np.float32)

        def fallback_start():
            self.assertFalse(self.model.native)
            self.model.process = Mock(stdin=io.BytesIO())
            self.model.replies = queue.Queue()
            self.model.replies.put("ready")
            self.model.replies.put("Fallback.")

        with patch.object(self.model, "_start", side_effect=fallback_start) as start:
            with self.assertLogs("recognizer", level="WARNING"):
                self.assertEqual(self.model.recognize(audio), "Fallback.")
            start.assert_called_once()
        self.assertEqual(
            self.model.process.stdin.getvalue(),
            HEADER.pack(LOAD) + HEADER.pack(audio.nbytes) + audio.tobytes(),
        )
