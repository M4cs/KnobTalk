"""Simulate the Discord Slate textbox without sending real input."""

import unittest
from unittest.mock import Mock, patch

import verify


def textbox(value="Hello world."):
    el = Mock(
        CurrentIsPassword=False,
        CurrentIsEnabled=True,
        CurrentHasKeyboardFocus=True,
        CurrentControlType=verify.u.UIA_EditControlTypeId,
        CurrentAriaRole="textbox",
        CurrentFrameworkId="Chrome",
    )
    caret = Mock()
    caret.CompareEndpoints.return_value = 0
    selection = Mock(Length=1)
    selection.GetElement.return_value = caret
    pattern = el.GetCurrentPattern.return_value.QueryInterface.return_value
    pattern.GetSelection.return_value = selection
    pattern.CurrentValue = value
    pattern.CurrentIsReadOnly = False
    return el, pattern, selection, caret


class Discord(unittest.TestCase):
    def test_markers(self):
        el, pattern, _selection, _caret = textbox("\u200bHello\u00a0world.\ufeff")
        self.assertTrue(verify.discord_draft_matches(el, "Hello world."))
        for value in ["", "Other Hello world.", "hello world.", "Hello world.\nsecond"]:
            pattern.CurrentValue = value
            self.assertFalse(verify.discord_draft_matches(el, "Hello world."))

    def test_unusable(self):
        for attr, state in [
            ("CurrentIsPassword", True),
            ("CurrentHasKeyboardFocus", False),
            ("CurrentIsEnabled", False),
            ("CurrentAriaRole", "search"),
        ]:
            el, *_ = textbox()
            setattr(el, attr, state)
            self.assertFalse(verify.discord_draft_matches(el, "Hello world."))
        el, pattern, selection, caret = textbox()
        caret.CompareEndpoints.return_value = 1
        self.assertFalse(verify.discord_draft_matches(el, "Hello world."))
        caret.CompareEndpoints.return_value = 0
        pattern.CurrentIsReadOnly = True
        self.assertFalse(verify.discord_draft_matches(el, "Hello world."))
        selection.Length = 0
        pattern.CurrentIsReadOnly = False
        self.assertFalse(verify.discord_draft_matches(el, "Hello world."))

    @patch("verify.safe", return_value=True)
    @patch("verify.discord_window", return_value=True)
    @patch("verify.range_before", return_value=(None, "empty-range"))
    def test_fallback_scope(self, before, discord, safe):
        f = verify.Field.__new__(verify.Field)
        f.native = False
        f.where = (1, 2)
        f.element = textbox()[0]
        f.automation = Mock()
        f.automation.GetFocusedElement.return_value = f.element
        f.automation.CompareElements.return_value = True
        self.assertTrue(f.matches("Hello world."))
        self.assertEqual(f.reason, "discord-draft")
        discord.return_value = False
        self.assertFalse(f.matches("Hello world."))
        discord.return_value = True
        f.automation.CompareElements.return_value = False
        self.assertFalse(f.matches("Hello world."))
