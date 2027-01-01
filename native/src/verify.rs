use crate::{
    gesture::{down, target},
    state::*,
};
use anyhow::{Result, bail, ensure};
use std::{thread::sleep, time::Duration};
use unicode_normalization::UnicodeNormalization;
use windows::Win32::{System::Com::*, UI::Accessibility::*};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Threading::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::GetWindowThreadProcessId},
};
type Element = IUIAutomationElement;
type Range = IUIAutomationTextRange;
fn normalize(s: &str) -> String {
    s.replace(['’', '‘'], "'")
        .replace(['“', '”'], "\"")
        .replace(['\u{a0}', '\u{202f}', '\u{2007}'], " ")
        .replace(['‐', '‑'], "-")
        .nfc()
        .collect()
}
fn same(a: &str, b: &str) -> bool {
    normalize(a).to_lowercase() == normalize(b).to_lowercase()
}
fn discord(hwnd: isize) -> bool {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd as _, &mut pid);
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut buf = [0u16; 1024];
        let mut n = 1024;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n);
        CloseHandle(h);
        ok != 0
            && matches!(
                String::from_utf16_lossy(&buf[..n as usize])
                    .to_lowercase()
                    .rsplit('\\')
                    .next(),
                Some("discord.exe" | "discordptb.exe" | "discordcanary.exe")
            )
    }
}
fn selection(el: &Element) -> Result<Range> {
    unsafe {
        ensure!(!el.CurrentIsPassword()?.as_bool() && el.CurrentIsEnabled()?.as_bool());
        let kind = el.CurrentControlType()?;
        ensure!(kind == UIA_EditControlTypeId || kind == UIA_DocumentControlTypeId);
        let p: IUIAutomationTextPattern = el.GetCurrentPatternAs(UIA_TextPatternId)?;
        let sel = p.GetSelection()?;
        ensure!(sel.Length()? == 1);
        Ok(sel.GetElement(0)?)
    }
}
fn collapsed(r: &Range) -> Result<bool> {
    unsafe {
        Ok(r.CompareEndpoints(
            TextPatternRangeEndpoint_Start,
            r,
            TextPatternRangeEndpoint_End,
        )? == 0)
    }
}
fn before(r: &Range, s: &str) -> Result<Option<Range>> {
    unsafe {
        let span = r.Clone()?;
        span.MoveEndpointByUnit(
            TextPatternRangeEndpoint_Start,
            TextUnit_Character,
            -(s.chars().count() as i32),
        )?;
        Ok(same(
            &span
                .GetText(s.encode_utf16().count() as i32 + 2)?
                .to_string(),
            s,
        )
        .then_some(span))
    }
}
fn whole(el: &Element, s: &str) -> Result<bool> {
    unsafe {
        ensure!(
            el.CurrentHasKeyboardFocus()?.as_bool()
                && el.CurrentControlType()? == UIA_EditControlTypeId
                && el.CurrentAriaRole()? == "textbox"
                && el.CurrentFrameworkId()? == "Chrome"
        );
        let value: IUIAutomationValuePattern = el.GetCurrentPatternAs(UIA_ValuePatternId)?;
        Ok(!value.CurrentIsReadOnly()?.as_bool()
            && normalize(
                value
                    .CurrentValue()?
                    .to_string()
                    .trim_matches(['\u{200b}', '\u{feff}']),
            ) == normalize(s))
    }
}
pub struct Field<'a> {
    take: &'a Take,
    bound: Option<(IUIAutomation, Element)>,
}
impl<'a> Field<'a> {
    pub fn new(take: &'a Take) -> Result<Self> {
        let ui = unsafe {
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        }
        .ok();
        let bound = ui
            .filter(|_| crate::gesture::class(take.target.1) != "edit")
            .and_then(|a| unsafe { a.GetFocusedElement().ok().map(|el| (a, el)) });
        let f = Self { take, bound };
        f.safe()?;
        Ok(f)
    }
    fn safe(&self) -> Result<()> {
        ensure!(
            self.take.status() != CANCEL
                && target() == Some(self.take.target)
                && ![1, 2, 16, 17, 18, 27, 91, 92].into_iter().any(down)
        );
        Ok(())
    }
    fn focused(&self) -> Result<Element> {
        unsafe {
            self.safe()?;
            let Some((a, old)) = &self.bound else {
                bail!("unavailable")
            };
            let el = a.GetFocusedElement()?;
            ensure!(
                a.CompareElements(old, &el)?.as_bool()
                    && !el.CurrentIsPassword()?.as_bool()
                    && el.CurrentIsEnabled()?.as_bool()
            );
            Ok(el)
        }
    }
    fn input(&self, s: &str, key: u16) -> Result<()> {
        if self.bound.is_some() {
            self.focused()?;
        }
        let mut v = Vec::new();
        for scan in s.encode_utf16().chain((key != 0).then_some(0)) {
            for up in [0, KEYEVENTF_KEYUP] {
                let mut i = INPUT {
                    r#type: INPUT_KEYBOARD,
                    ..Default::default()
                };
                i.Anonymous.ki = KEYBDINPUT {
                    wVk: key,
                    wScan: scan,
                    dwFlags: up | if key == 0 { KEYEVENTF_UNICODE } else { 0 },
                    ..Default::default()
                };
                v.push(i);
            }
        }
        self.safe()?;
        if key == 13 {
            ensure!(self.take.status() == SEND && !down(13));
        }
        ensure!(
            unsafe { SendInput(v.len() as _, v.as_ptr(), size_of::<INPUT>() as _) }
                == v.len() as u32
        );
        Ok(())
    }
    pub fn apply(&self, old: &str, new: &str, attempted: &mut bool) -> Result<()> {
        if old == new {
            return Ok(());
        }
        if let Some(more) = new.strip_prefix(old) {
            *attempted = true;
            return self.input(more, 0);
        }
        let mut i = old
            .chars()
            .zip(new.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum::<usize>();
        if i < new.len() {
            i = old[..i].rfind(char::is_whitespace).map_or(0, |p| p + 1);
        }
        let start = old[..i].char_indices().rev().nth(63).map_or(0, |(j, _)| j);
        let expected = &old[start..];
        let tail = &old[i..];
        let replacement = &new[i..];
        ensure!(tail.chars().count() <= 2400 && !tail.chars().any(char::is_control));

        // Fail closed on a changed selection, focus loss or incomplete provider
        // response. Only a missing suffix at a collapsed caret may be retried.
        *attempted = true;
        if crate::gesture::class(self.take.target.1) == "edit" {
            self.safe()?;
            let n = Native(self.take.target.1);
            let pos = n.matches(expected)?;
            let first = pos - tail.encode_utf16().count();
            self.safe()?;
            n.msg(0xb1, first, pos as isize)?;
            ensure!(n.selection()? == (first, pos));
            return self.input(replacement, if replacement.is_empty() { 8 } else { 0 });
        }
        for wait in [0, 35, 75, 100] {
            sleep(Duration::from_millis(wait));
            let end = selection(&self.focused()?)?;
            ensure!(collapsed(&end)?);
            if before(&end, expected)?.is_none() {
                continue;
            }
            let Some(span) = before(&end, tail)? else {
                continue;
            };
            self.focused()?;
            unsafe {
                span.Select()?;
            }
            // Chromium can cache a stale selection in the original pattern.
            for wait in [16, 24, 40, 60, 80, 100, 140, 180, 220] {
                sleep(Duration::from_millis(wait));
                let fresh = selection(&self.focused()?)?;
                let selected =
                    unsafe { fresh.GetText(tail.encode_utf16().count() as i32 + 2)? }.to_string();
                if selected.is_empty() {
                    continue;
                }
                ensure!(same(&selected, tail));
                return self.input(replacement, if replacement.is_empty() { 8 } else { 0 });
            }
            bail!("selection timed out")
        }
        self.safe()?;
        *attempted = false;
        bail!("unconfirmed")
    }
    pub fn submit(&self, s: &str) -> Result<()> {
        ensure!(!s.trim().is_empty());
        for wait in [16, 24, 40, 60, 100, 150] {
            sleep(Duration::from_millis(wait));
            ensure!(!down(13));

            self.safe()?;
            if crate::gesture::class(self.take.target.1) == "edit" {
                if Native(self.take.target.1).matches(s).is_ok() {
                    return self.input("", 13);
                }
                continue;
            }
            let el = self.focused()?;
            let r = selection(&el)?;
            ensure!(collapsed(&r)?);
            if before(&r, s)?.is_some() || discord(self.take.target.0) && whole(&el, s)? {
                return self.input("", 13);
            }
        }
        bail!("unconfirmed")
    }
}
#[test]
fn punctuation() {
    assert!(same("I’m\u{a0}Max", "i'm Max"));
    assert!(!same("draft!", "draft"))
}

// Standard Win32 EDIT controls expose selection offsets in UTF-16 code units.
// Bound reads to the current line up to the caret. Never use the clipboard.
struct Native(isize);
impl Native {
    fn msg(&self, id: u32, w: usize, l: isize) -> Result<usize> {
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::*;
            let mut result = 0;
            ensure!(
                SendMessageTimeoutW(self.0 as _, id, w, l, SMTO_ABORTIFHUNG, 200, &mut result) != 0
            );
            Ok(result)
        }
    }
    fn selection(&self) -> Result<(usize, usize)> {
        let (mut a, mut b) = (0u32, 0u32);
        self.msg(0xb0, (&raw mut a) as usize, (&raw mut b) as isize)?;
        Ok((a as usize, b as usize))
    }
    fn matches(&self, s: &str) -> Result<usize> {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        ensure!(
            crate::gesture::class(self.0) == "edit"
                && unsafe { GetWindowLongW(self.0 as _, GWL_STYLE) } & 0x820 == 0
        );
        let (a, b) = self.selection()?;
        ensure!(a == b);
        let line = self.msg(0xc9, a, 0)?;
        let offset = a
            .checked_sub(self.msg(0xbb, line, 0)?)
            .ok_or_else(|| anyhow::anyhow!("line offset"))?;
        let want: Vec<_> = s.encode_utf16().collect();
        ensure!(!want.is_empty() && want.len() <= offset && offset <= 8192);
        let mut buf = vec![0u16; offset + 1];
        buf[0] = offset as u16;
        ensure!(
            self.msg(0xc4, line, buf.as_mut_ptr() as _)? == offset
                && buf[..offset].ends_with(&want)
        );
        Ok(a)
    }
}
pub fn native_test() -> Result<()> {
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            wide("Edit").as_ptr(),
            wide("First and second.").as_ptr(),
            WS_POPUP,
            0,
            0,
            100,
            20,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        ensure!(!hwnd.is_null());
        let n = Native(hwnd as isize);
        n.msg(0xb1, 17, 17)?;
        ensure!(n.matches("second.")? == 17 && n.matches("wrong.").is_err());
        n.msg(0xb1, 10, 17)?;
        ensure!(n.matches("second.").is_err() && n.selection()? == (10, 17));
        DestroyWindow(hwnd);
        Ok(())
    }
}
