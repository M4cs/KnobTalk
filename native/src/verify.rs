use crate::{
    gesture::{down, target},
    state::*,
};
use anyhow::{Result, bail, ensure};
use std::{
    sync::{Arc, atomic::Ordering::SeqCst},
    thread::sleep,
    time::{Duration, Instant},
};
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
pub struct Field {
    take: Arc<Take>,
    bound: Option<(IUIAutomation, Element)>,
    native: Option<NativeAnchor>,
    anchor: Option<Context>,
    returning: Option<Instant>,
    detached: bool,
    wait_reason: &'static str,
    started_empty: bool,
    bookmark: Option<Bookmark>,
    moved: bool,
}
impl Field {
    pub fn new(take: &Arc<Take>) -> Result<Self> {
        let here = target() == Some(take.target);
        let is_native = crate::gesture::class(take.target.1) == "edit";
        let native = if is_native && here {
            NativeAnchor::capture(&Native(take.target.1)).ok()
        } else {
            None
        };
        let ui = unsafe {
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        }
        .ok();
        let bound = ui
            .filter(|_| here && !is_native)
            .and_then(|a| unsafe { a.GetFocusedElement().ok().map(|el| (a, el)) });
        if let Some((_, el)) = &bound {
            ensure!(
                !unsafe { el.CurrentIsPassword() }.is_ok_and(|v| v.as_bool()),
                "protected field"
            );
        }
        let anchor = bound.as_ref().and_then(|(_, el)| context(el, "").ok());
        let started_empty = bound
            .as_ref()
            .is_some_and(|(_, el)| whole(el, "").unwrap_or(false));
        let bookmark = bound
            .as_ref()
            .and_then(|(_, el)| Bookmark::capture(el).ok());
        Ok(Self {
            take: take.clone(),
            bound,
            native,
            anchor,
            returning: None,
            detached: !here || target() != Some(take.target),
            wait_reason: "",
            started_empty,
            bookmark,
            moved: false,
        })
    }
    fn same_window(&self) -> bool {
        target().is_some_and(|w| {
            w == self.take.target
                || (w.0 == self.take.target.0
                    && self.bound.is_some()
                    && crate::gesture::class(w.1) == "chrome_renderwidgethosthwnd")
        })
    }
    fn safe(&self) -> Result<()> {
        ensure!(
            self.take.status() != CANCEL
                && self.same_window()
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
    fn input(&self, s: &str, key: u16, attempted: &mut bool) -> Result<()> {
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
        if self.bound.is_some() {
            self.focused()?;
        }
        self.safe()?;
        if key == 13 {
            ensure!(self.take.status() == SEND && !down(13));
        } else {
            ensure!(!self.take.away.load(SeqCst));
        }
        *attempted = true;
        ensure!(
            unsafe { SendInput(v.len() as _, v.as_ptr(), size_of::<INPUT>() as _) }
                == v.len() as u32
        );
        Ok(())
    }
    fn apply(&self, old: &str, new: &str, attempted: &mut bool) -> Result<()> {
        if old == new {
            return Ok(());
        }
        if let Some(more) = new.strip_prefix(old) {
            return self.input(more, 0, attempted);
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

        // A focus change before the first mutation can safely be retried.
        if crate::gesture::class(self.take.target.1) == "edit" {
            self.safe()?;
            let n = Native(self.take.target.1);
            let pos = n.matches(expected)?;
            let first = pos - tail.encode_utf16().count();
            self.safe()?;
            ensure!(!self.take.away.load(SeqCst));
            *attempted = true;
            n.msg(0xb1, first, pos as isize)?;
            ensure!(n.selection()? == (first, pos));
            return self.input(
                replacement,
                if replacement.is_empty() { 8 } else { 0 },
                attempted,
            );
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
            ensure!(!self.take.away.load(SeqCst));
            *attempted = true;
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
                return self.input(
                    replacement,
                    if replacement.is_empty() { 8 } else { 0 },
                    attempted,
                );
            }
            bail!("selection timed out")
        }
        self.safe()?;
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
                    return self.input("", 13, &mut false);
                }
                continue;
            }
            let el = self.focused()?;
            let r = selection(&el)?;
            ensure!(collapsed(&r)?);
            if before(&r, s)?.is_some() || discord(self.take.target.0) && whole(&el, s)? {
                return self.input("", 13, &mut false);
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
        let parent = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            wide("Static").as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            0,
            0,
            640,
            100,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        ensure!(!parent.is_null());
        let hwnd = CreateWindowExW(
            0,
            wide("Edit").as_ptr(),
            wide("First and second.").as_ptr(),
            WS_CHILD | ES_AUTOHSCROLL as u32,
            0,
            0,
            600,
            20,
            parent,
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
        // Use only this hidden EDIT, with another window in the foreground.
        n.msg(0xb1, 17, 17)?;
        let native = NativeAnchor::capture(&n)?;
        let take = Take::new((parent as _, hwnd as _), true, 29);
        let mut field = Field {
            take: take.clone(),
            bound: None,
            native: Some(native),
            anchor: None,
            returning: None,
            detached: false,
            wait_reason: "",
            started_empty: false,
            bookmark: None,
            moved: false,
        };
        ensure!(field.deliver("", " Blue folder") == Delivery::Applied);
        ensure!(field.deliver(" Blue folder", " Blue folder and red file.") == Delivery::Applied);
        ensure!(field.deliver(" Blue folder and red file.", " Blue folder.") == Delivery::Applied);
        ensure!(n.matches("First and second. Blue folder.")? == 30);
        n.msg(0xb1, 1, 1)?;
        ensure!(field.deliver(" Blue folder.", " More") == Delivery::Waiting);
        ensure!(
            field
                .native
                .as_ref()
                .unwrap()
                .position(&n, " Blue folder.")?
                == 30
        );
        n.msg(0xb1, 1, 2)?;
        ensure!(
            field
                .native
                .as_ref()
                .unwrap()
                .position(&n, " Blue folder.")
                .is_err()
        );
        n.msg(0xb1, 30, 30)?;
        n.msg(0xc2, 1, wide(" changed").as_ptr() as _)?;
        ensure!(
            field
                .native
                .as_ref()
                .unwrap()
                .position(&n, " Blue folder.")
                .is_err()
        );
        ensure!(field.deliver(" Blue folder.", " More") == Delivery::Waiting);
        ensure!(n.matches("First and second. Blue folder. changed")? == 38);
        field.native = None;
        ensure!(field.deliver("", "must stay pending") == Delivery::Waiting);
        ensure!(field.submit("changed").is_err());
        log("Hidden background edit, correction and focus guards passed");
        DestroyWindow(parent);
        Ok(())
    }
}
#[test]
fn hidden_native_background() {
    native_test().unwrap();
}

// Fingerprint just enough surrounding text to recognize the insertion point.
// No original editor content is persisted or put on the clipboard.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Context(u64, u64);
fn fingerprint<T: std::hash::Hash + ?Sized>(v: &T) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}
fn anchor_text(s: &str) -> String {
    normalize(s).replace(['\u{200b}', '\u{feff}'], "")
}
// Retain only a position and fingerprints of a bounded editable field.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Bookmark {
    split: usize,
    sides: Context,
}
impl Bookmark {
    fn new(left: &str, right: &str) -> Self {
        Self {
            split: left.len(),
            sides: Context(fingerprint(left), fingerprint(right)),
        }
    }
    fn locate(self, value: &str, written: &str) -> Option<usize> {
        let prefix = value.get(..self.split)?;
        let suffix = value.get(self.split..)?.strip_prefix(written)?;
        (Self::new(prefix, suffix) == self).then_some(self.split + written.len())
    }
    fn parts(el: &Element, caret: &Range) -> Result<(String, String)> {
        unsafe {
            ensure!(el.CurrentControlType()? == UIA_EditControlTypeId && collapsed(caret)?);
            let pattern: IUIAutomationTextPattern = el.GetCurrentPatternAs(UIA_TextPatternId)?;
            let left = pattern.DocumentRange()?;
            let right = left.Clone()?;
            left.MoveEndpointByRange(
                TextPatternRangeEndpoint_End,
                caret,
                TextPatternRangeEndpoint_Start,
            )?;
            right.MoveEndpointByRange(
                TextPatternRangeEndpoint_Start,
                caret,
                TextPatternRangeEndpoint_End,
            )?;
            let l = left.GetText(16385)?.to_string();
            let r = right.GetText(16385)?.to_string();
            ensure!(l.len() + r.len() <= 16384);
            Ok((anchor_text(&l), anchor_text(&r)))
        }
    }
    fn capture(el: &Element) -> Result<Self> {
        let (l, r) = Self::parts(el, &selection(el)?)?;
        Ok(Self::new(&l, &r))
    }
    fn candidate(self, el: &Element, caret: &Range, written: &str) -> Result<Range> {
        let (l, r) = Self::parts(el, caret)?;
        let value = format!("{l}{r}");
        let written = anchor_text(written);
        let offset = self
            .locate(&value, &written)
            .ok_or_else(|| anyhow::anyhow!("draft changed"))?;
        let delta = value[..offset].chars().count() as i32 - l.chars().count() as i32;
        ensure!(delta != 0);
        unsafe {
            let point = caret.Clone()?;
            point.Move(TextUnit_Character, delta)?;
            // UIA character units can differ from Rust characters. Verify the
            // virtual point before moving the actual selection.
            let (a, b) = Self::parts(el, &point)?;
            ensure!(a == value[..offset] && b == value[offset..]);
            Ok(point)
        }
    }
}
fn around(left: &str, right: &str, written: &str) -> Option<Context> {
    let left = anchor_text(left);
    let written = anchor_text(written);
    let cut = left.len().checked_sub(written.len())?;
    if !left.is_char_boundary(cut) || !same(&left[cut..], &written) {
        return None;
    }
    let pre: String = left[..cut].chars().rev().take(32).collect();
    let post: String = anchor_text(right).chars().take(32).collect();
    Some(Context(fingerprint(&pre), fingerprint(&post)))
}
fn context(el: &Element, written: &str) -> Result<Context> {
    unsafe {
        let caret = selection(el)?;
        ensure!(collapsed(&caret)?);
        let l = caret.Clone()?;
        let r = caret.Clone()?;
        let n = written.encode_utf16().count() as i32 + 48;
        l.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -n)?;
        r.MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, 48)?;
        let left = l.GetText(n * 2 + 2)?.to_string();
        let right = r.GetText(98)?.to_string();
        around(&left, &right, written).ok_or_else(|| anyhow::anyhow!("caret changed"))
    }
}

// Never use SendInput for background writes. Standard EDIT controls support
// addressing the original HWND directly. Require the same owner, caret and
// entire surrounding document before each change.
#[derive(Debug, PartialEq, Eq)]
struct NativeAnchor {
    owner: (u32, u32),
    pos: usize,
    context: Context,
}
impl NativeAnchor {
    fn capture(n: &Native) -> Result<Self> {
        Self::check(n, "")
    }
    fn check(n: &Native, written: &str) -> Result<Self> {
        Self::read(n, written, None)
    }
    fn position(&self, n: &Native, written: &str) -> Result<usize> {
        let end = self.pos + written.encode_utf16().count();
        ensure!(Self::read(n, written, Some(end))? == *self);
        Ok(end)
    }
    fn read(n: &Native, written: &str, at: Option<usize>) -> Result<Self> {
        use windows_sys::Win32::UI::{
            Input::KeyboardAndMouse::IsWindowEnabled, WindowsAndMessaging::*,
        };
        let h = n.0 as _;
        ensure!(crate::gesture::class(n.0) == "edit");
        let mut pid = 0;
        let tid = unsafe { GetWindowThreadProcessId(h, &mut pid) };
        let style = unsafe { GetWindowLongW(h, GWL_STYLE) } as u32;
        ensure!(
            tid != 0
                && pid != 0
                && style & WS_CHILD != 0
                && style & 0x820 == 0
                && unsafe { IsWindowEnabled(h) } != 0
        );
        let (a, b) = n.selection()?;
        ensure!(a == b);
        let a = at.unwrap_or(a);
        let len = n.msg(WM_GETTEXTLENGTH, 0, 0)?;
        ensure!(len <= 32768 && a <= len);
        let mut buf = vec![0u16; len + 1];
        ensure!(n.msg(WM_GETTEXT, len + 1, buf.as_mut_ptr() as _)? == len);
        let old: Vec<_> = written.encode_utf16().collect();
        ensure!(buf[..a].ends_with(&old));
        let pos = a - old.len();
        Ok(Self {
            owner: (pid, tid),
            pos,
            context: Context(fingerprint(&buf[..pos]), fingerprint(&buf[a..len])),
        })
    }
    fn matches(&self, n: &Native, old: &str) -> bool {
        Self::check(n, old).is_ok_and(|got| got == *self)
    }
    fn write(&self, n: &Native, old: &str, new: &str) -> Result<()> {
        ensure!(self.matches(n, old));
        let end = self.pos + old.encode_utf16().count();
        let keep = old
            .chars()
            .zip(new.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum::<usize>();
        let first = self.pos + old[..keep].encode_utf16().count();
        let extra = wide(&new[keep..]);
        ensure!(n.selection()? == (end, end));
        if end != first {
            n.msg(0xb1, first, end as isize)?;
            ensure!(n.selection()? == (first, end));
        }
        n.msg(0xc2, 1, extra.as_ptr() as isize)?; // EM_REPLACESEL, undoable
        ensure!(self.matches(n, new));
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    Applied,
    Waiting,
    RangeMiss,
    Review,
}
impl Field {
    fn restore(&self, written: &str) -> Result<()> {
        self.safe()?;
        if let Some(a) = &self.native {
            let n = Native(self.take.target.1);
            let end = a.position(&n, written)?;
            self.safe()?;
            n.msg(0xb1, end, end as isize)?;
        } else {
            let el = self.focused()?;
            let caret = selection(&el)?;
            let mark = self
                .bookmark
                .ok_or_else(|| anyhow::anyhow!("no bookmark"))?;
            let candidate = mark.candidate(&el, &caret, written)?;
            let current = selection(&self.focused()?)?;
            unsafe {
                ensure!(collapsed(&current)? && current.Compare(&caret)?.as_bool());
                self.safe()?;
                ensure!(!self.take.away.load(SeqCst));
                candidate.Select()?;
            }
        }
        log("Restored insertion point in original field");
        Ok(())
    }
    fn caret_intact(&self, written: &str) -> bool {
        if let Some(a) = &self.native {
            return a.matches(&Native(self.take.target.1), written);
        }
        let Ok(el) = self.focused() else { return false };
        if let Some(saved) = self.anchor
            && context(&el, written).is_ok_and(|now| now == saved)
        {
            return true;
        }
        // Chromium can include adjacent labels and changing page content in
        // a TextPattern range. Prefer the exact dictated suffix in the same
        // focused element. Never treat an arbitrary blank control as a match.
        let Ok(r) = selection(&el) else { return false };
        if !collapsed(&r).unwrap_or(false) {
            return false;
        }
        if written.is_empty() {
            return self.started_empty && whole(&el, "").unwrap_or(false);
        }
        before(&r, written).is_ok_and(|s| s.is_some())
            && (self.anchor.is_none()
                || whole(&el, written).unwrap_or(false)
                || written.split_whitespace().count() >= 2)
    }
    fn wait(&mut self, reason: &'static str) -> Delivery {
        if self.wait_reason != reason {
            log(format!("Catch-up waiting for {reason}"));
            self.wait_reason = reason
        }
        Delivery::Waiting
    }
    pub fn deliver(&mut self, old: &str, new: &str) -> Delivery {
        if self.take.status() == CANCEL {
            return Delivery::Review;
        }
        let here = self.same_window();
        if self.take.away.swap(false, SeqCst) {
            self.detached = true;
            self.returning = None
        }
        if !here {
            self.detached = true;
            self.returning = None;
            if let Some(a) = &self.native {
                let n = Native(self.take.target.1);
                if a.matches(&n, old) && self.take.status() != CANCEL {
                    return if a.write(&n, old, new).is_ok() {
                        Delivery::Applied
                    } else {
                        Delivery::Review
                    };
                }
            }
            return self.wait("original window");
        }
        // A mouse click, Alt-Tab or a temporarily stale UIA provider should not
        // cancel audio capture or turn a modifier into a keyboard shortcut.
        if self.safe().is_err() {
            self.returning = None;
            return self.wait("mouse or shortcut release");
        }
        if self.bound.is_some() && self.focused().is_err() {
            self.detached = true;
            self.returning = None;
            return self.wait("original editor");
        }
        if self.detached {
            if self.returning.get_or_insert_with(Instant::now).elapsed()
                < Duration::from_millis(120)
            {
                return Delivery::Waiting;
            }
            if !self.caret_intact(old) {
                if !self.moved && !self.take.away.load(SeqCst) && self.restore(old).is_ok() {
                    self.moved = true;
                    self.returning = None;
                    return Delivery::Waiting;
                }
                return self.wait("original caret");
            }
            if self.take.away.load(SeqCst) {
                return self.wait("original caret");
            }
            self.detached = false;
            self.moved = false;
        }
        let mut attempted = false;
        if self.apply(old, new, &mut attempted).is_ok() {
            if !self.wait_reason.is_empty() {
                log("Caught up in original field");
                self.wait_reason = "";
            }
            return Delivery::Applied;
        }
        if !attempted {
            if self.take.away.load(SeqCst)
                || self.safe().is_err()
                || (self.bound.is_some() && self.focused().is_err())
            {
                self.detached = true;
                self.returning = None;
                return self.wait("original editor");
            }
            return Delivery::RangeMiss;
        }
        // A failed edit can have selected text or delivered some keystrokes.
        // Never replay an ambiguous write automatically.
        Delivery::Review
    }
}
#[test]
fn click_back() {
    let mark = Bookmark::new("café ", " later");
    let expected = "café hello";
    assert_eq!(
        mark.locate("café hello later", "hello"),
        Some(expected.len())
    );
    assert_eq!(mark.locate("café  later", ""), Some("café ".len()));
    assert_eq!(mark.locate("café hello later!", "hello"), None);
    assert_eq!(mark.locate("café hello later", "Hello"), None);
    assert_eq!(mark.locate("abcdeé", ""), None);
    assert_eq!(Bookmark::new("", "").locate("hey", "hey"), Some(3));
}
#[test]
fn context_guards() {
    let mark = around("Draft ", " rest", "").unwrap();
    assert_eq!(around("Draft it’s fine", " rest", "it's fine"), Some(mark));
    assert_ne!(around("Other it’s fine", " rest", "it's fine"), Some(mark));
    assert_ne!(
        around("Draft it’s fine", " changed", "it's fine"),
        Some(mark)
    );
    assert_eq!(around("short", "", "a much longer phrase"), None);
    assert_eq!(around("Draft it’s file", " rest", "it's fine"), None);
}
