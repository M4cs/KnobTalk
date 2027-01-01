import unittest
from unittest.mock import patch

from decide import Draft, Judge
from gestures import Button
from live import Words
from rotation import Turn
from verify import Field


class Rolling(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.judge = Judge()

    def setUp(self):
        self.field = ""
        self.changes = []
        self.draft = Draft(self.append, self.change, self.judge, correct=self.change)
        self.words = Words(self.draft.feed, self.draft.revise)

    def append(self, text):
        self.field += text

    def change(self, old, new, context=""):
        self.assertTrue(
            old and self.field.endswith(context + old), (self.field, context, old)
        )
        self.changes.append((old, new))
        self.field = self.field[: -len(old)] + new
        return True

    def partial(self, text):
        self.words.update(text, False)
        self.words.update(text, False)

    def finish(self, text):
        self.words.update(text, True)
        self.words.reset()
        self.draft.flush()
        self.assertEqual(self.field, self.draft.written)

    def test_stream_and_release(self):
        self.partial("I need flour from the")
        self.assertEqual(self.field, "I need flour from")
        self.words.update("I need flowers from the shop", False)
        self.assertFalse(self.changes)
        self.words.update("I need flowers from the store", False)
        self.assertEqual(self.field, "I need flowers from the")
        self.assertEqual(self.changes, [(" flour from", " flowers from the")])
        self.finish("I need flowers from this shop.")
        self.assertEqual(self.field, "I need flowers from this shop.")

    def test_merges_splits_shortening(self):
        self.partial("Open note book for today")
        self.finish("Open notebook.")
        self.assertEqual(self.field, "Open notebook.")
        self.partial("Look overthere right now")
        self.finish("Look over there right now!")
        self.assertEqual(self.field, "Open notebook. Look over there right now!")

    def test_repeated_words(self):
        self.partial("We had had the wrong thing")
        self.finish("We had the right idea.")
        self.assertEqual(self.field, "We had the right idea.")

    def test_rolling_limit(self):
        self.partial("One two three four five six seven eight nine ten eleven twelve")
        self.finish("Won two three four five six seven eight nine ten 11 12.")
        self.assertEqual(
            self.field, "One two three four five six seven eight nine ten 11 12."
        )
        self.assertLessEqual(len(self.changes[0][0].split()), 8)

    def test_rejected_correction(self):
        self.draft.correct = lambda *args: False
        self.partial("Red pair on table")
        self.finish("Red pear on the table.")
        self.assertEqual(self.field, "Red pair on the table.")

    def test_unchanged_audio_does_not_clear(self):
        self.partial("Keep my work now")
        self.finish("<unk>")
        self.assertEqual(self.field, "Keep my work")

    def test_pending_change(self):
        self.finish("I like chicken nuggets.")
        self.partial("Replace chicken nuggets with dog Martin")
        self.finish("Replace chicken nuggets with Doc Martens.")
        self.assertEqual(self.field, "I like Doc Martens.")
        self.finish("Undo that.")
        self.assertEqual(self.field, "I like chicken nuggets.")

    def test_correct_before_delete(self):
        self.partial("Keep the blew folder and the red file")
        self.partial("Keep the blue folder and the red file. Delete up to")
        self.finish("Keep the blue folder and the red file. Delete up to blue folder.")
        self.assertEqual(self.field, "Keep the blue folder")

    def test_command_stays_executed(self):
        self.partial("Keep this bag. Delete the last word. Now")
        self.draft.flush()
        self.assertEqual(self.field, "Keep this")
        self.finish("Keep this bag. Delete the last word. Now continue.")
        self.assertEqual(self.field, "Keep this Now continue.")

    def test_literal(self):
        self.draft.judge = None
        self.partial("Delete the lost word after")
        self.finish("Delete the last word after lunch.")
        self.assertEqual(self.field, "Delete the last word after lunch.")


class Rotation(unittest.TestCase):
    def test_direction_and_neutral(self):
        turn = Turn()
        for code in [0xEA, 0, 0xE9, 0xE9, 0, 0xE9, 0, 0xEA, 0, 0x23, 0]:
            turn.report(bytes([3, code, 0]))
        self.assertEqual(turn.steps, 1)

    def hold(self):
        self.b = Button()
        self.b.update(True, 1, 0)
        self.b.update(True, 1, 0.3)
        return self.b.requests.get_nowait()

    def test_submit_immediate_once(self):
        take = self.hold()
        self.b.update(True, 1, 1, progress=0.8)
        self.assertFalse(take.done.is_set())
        self.assertEqual(take.progress, 0.8)
        self.b.update(True, 1, 2, progress=1)
        self.assertTrue(take.done.is_set() and take.submit)
        for n in range(3, 8):
            self.b.update(True, 1, n, progress=1.2)
        self.b.update(False, 1, 8)
        self.assertTrue(self.b.requests.empty())
        self.assertIsNone(self.b.arm)

    def test_partial_and_cancel(self):
        for where, disabled, progress in [
            (1, False, 0.99),
            (2, False, 1),
            (1, True, 1),
        ]:
            take = self.hold()
            self.b.update(False, where, 1, disabled, progress)
            self.assertFalse(take.submit)

    @patch("verify.user.SendInput", return_value=2)
    @patch("verify.time.sleep")
    @patch("verify.down", return_value=False)
    @patch("verify.safe", return_value=True)
    def test_enter_only_after_verification(self, safe, down, sleep, send):
        field = Field.__new__(Field)
        field.where = (1, 1)
        field.matches = lambda text: text == "verified"
        self.assertFalse(field.submit("", lambda: False))
        self.assertFalse(field.submit("changed", lambda: False))
        self.assertFalse(field.submit("verified", lambda: True))
        send.assert_not_called()
        self.assertTrue(field.submit("verified", lambda: False))
        send.assert_called_once()
        count, events, _ = send.call_args.args
        self.assertEqual(count, 2)
        self.assertEqual(
            [(e.data.kbd.vk, e.data.kbd.flags) for e in events], [(13, 0), (13, 2)]
        )
