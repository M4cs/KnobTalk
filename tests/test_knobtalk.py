"""Offline checks with synthetic audio and a simulated edit field."""

import re
import unittest

import numpy as np
from bleed import suppress
from decide import Draft, Judge
from gestures import Button
from indicator import Meter
from verify import same
from voice_gate import evidence


def actions(events):
    b = Button()
    for time, held in events:
        b.update(held, 1, time)
    return [b.requests.get_nowait() for _ in range(b.requests.qsize())]


class Gestures(unittest.TestCase):
    def test_single_tap_silent(self):
        self.assertEqual(actions([(0, True), (0.07, False)]), [])

    def test_hold_once(self):
        (session,) = actions([(0, True), (0.25, True), (0.5, True), (0.8, False)])
        self.assertEqual(session.mode, "hold")
        self.assertTrue(session.done.is_set())

    def test_double_and_stop(self):
        (session,) = actions(
            [
                (0, True),
                (0.08, False),
                (0.18, True),
                (0.27, False),
                (2, True),
                (2.1, False),
            ]
        )
        self.assertEqual(session.mode, "handsfree")
        self.assertTrue(session.done.is_set())

    def test_focus_change(self):
        b = Button()
        b.update(True, 1, 0)
        b.update(True, 1, 0.3)
        b.update(True, 2, 0.4)
        self.assertTrue(b.requests.get_nowait().cancelled)


class Edits(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.judge = Judge()

    def check(self, utterance, result):
        words = re.findall(r"\s*\S+", utterance)
        for width in (1, 2, 4, len(words)):
            with self.subTest(width=width):
                buf = ""

                def send(s):
                    nonlocal buf
                    buf += s

                def change(old, new):
                    nonlocal buf
                    self.assertTrue(old and buf.endswith(old))
                    buf = buf[: -len(old)] + new
                    return True

                draft = Draft(send, change, self.judge)
                for i in range(0, len(words), width):
                    draft.feed("".join(words[i : i + width]))
                draft.flush()
                self.assertEqual(buf, result)
                self.assertEqual(buf, draft.written)

    def test_replace(self):
        self.check(
            "I like red apples. Replace red apples with oranges.", "I like oranges."
        )

    def test_middle(self):
        self.check(
            "Pack the blue bag for Friday. Change blue to green.",
            "Pack the green bag for Friday.",
        )

    def test_last_match(self):
        self.check(
            "Green bag and blue bag for the trip. Delete up to bag.",
            "Green bag and blue bag",
        )

    def test_count(self):
        self.check(
            "Keep the bag and the box. Delete the last three words.", "Keep the bag"
        )

    def test_chain(self):
        self.check(
            "Meet on Monday. Sorry, not Monday, Friday. Sorry, not Friday, Tuesday.",
            "Meet on Tuesday.",
        )

    def test_literal(self):
        s = "If I say delete the last three words."
        self.check(s, s)

    def test_formatting(self):
        self.assertTrue(same("it’s\u00a0fine", "it's fine"))
        self.assertFalse(same("fine", "file"))

    def test_rejected_edit(self):
        attempts = []
        draft = Draft(
            lambda text: None, lambda old, new: attempts.append((old, new)), self.judge
        )
        draft.feed("Keep this box. Delete the last word.")
        draft.flush()
        self.assertEqual(draft.written, "Keep this box.")
        self.assertEqual(attempts, [(" box.", "")])


class Signals(unittest.TestCase):
    def test_noise(self):
        rng = np.random.default_rng(123)
        for data in [
            np.zeros(8000),
            np.r_[1.0, np.zeros(7999)],
            rng.normal(0, 0.01, 8000),
        ]:
            self.assertEqual(evidence(data), 0)

    def test_echo(self):
        rng = np.random.default_rng(917)
        ref = rng.normal(0, 0.1, 16000).astype(np.float32)
        mic = np.r_[np.zeros(256, np.float32), ref[:-256] * 0.12]
        clean, matched = suppress(mic, ref)
        self.assertTrue(matched)
        self.assertLess(np.std(clean), np.std(mic) * 0.2)

    def test_vortex_tracks_speech_and_decays(self):
        meter = Meter()
        samples = (0.1 * np.sin(np.arange(480) * 2 * np.pi * 200 / 48000))[:, None]
        for _ in range(8):
            clock, level, bands = meter.update(samples, 1 / 60)
        self.assertGreater(level, 0.9)
        self.assertGreater(bands[0], bands[2])
        for _ in range(45):
            _, level, _ = meter.update(None, 1 / 60)
        self.assertLess(level, 0.02)
