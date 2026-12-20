use crate::worker::{Event, Events};
use anyhow::{Result, bail, ensure};
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{System::Com::*, UI::Accessibility::*},
    core::Interface,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::{DeleteEnhMetaFile, DeleteMetaFile, DeleteObject},
    System::{DataExchange::*, Memory::*},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub modifiers: u32,
    pub key: u32,
}

#[derive(Debug)]
pub struct SelectedText {
    pub text: String,
    pub rtf: Option<Vec<u8>>,
}

impl Shortcut {
    pub fn parse(value: &str) -> Result<Self> {
        let mut modifiers = 0;
        let mut key = None;
        for token in value.split('+').map(str::trim) {
            let upper = token.to_ascii_uppercase();
            let modifier = match upper.as_str() {
                "CTRL" | "CONTROL" => MOD_CONTROL,
                "ALT" => MOD_ALT,
                "SHIFT" => MOD_SHIFT,
                "WIN" | "WINDOWS" => MOD_WIN,
                _ => 0,
            };
            if modifier != 0 {
                modifiers |= modifier;
                continue;
            }
            ensure!(key.is_none(), "Use one key with Ctrl, Alt, Shift or Win");
            let code = match upper.as_str() {
                "SPACE" => VK_SPACE as u32,
                "ENTER" => VK_RETURN as u32,
                "TAB" => VK_TAB as u32,
                "HOME" => VK_HOME as u32,
                "END" => VK_END as u32,
                "PAGEUP" => VK_PRIOR as u32,
                "PAGEDOWN" => VK_NEXT as u32,
                _ if upper.len() == 1 && upper.as_bytes()[0].is_ascii_alphanumeric() => {
                    upper.as_bytes()[0] as u32
                }
                _ if upper.starts_with('F') => {
                    let number = upper[1..].parse::<u32>().unwrap_or(0);
                    ensure!((1..=24).contains(&number), "Use F1-F24");
                    VK_F1 as u32 + number - 1
                }
                _ => bail!("Unknown shortcut key: {token}"),
            };
            key = Some(code);
        }
        ensure!(
            modifiers & (MOD_CONTROL | MOD_ALT | MOD_WIN) != 0,
            "Include Ctrl, Alt or Win in the global shortcut"
        );
        Ok(Self {
            modifiers: modifiers | MOD_NOREPEAT,
            key: key.ok_or_else(|| anyhow::anyhow!("Choose a shortcut key"))?,
        })
    }
}

pub fn capture(foreground: HWND, shortcut: Shortcut, sequence: u64, events: Events) {
    let target = foreground as usize;
    thread::spawn(move || {
        let result = read_selection(target as HWND, shortcut).map_err(|e| e.to_string());
        events.send(Event::Selection { sequence, result });
    });
}

fn read_selection(target: HWND, shortcut: Shortcut) -> Result<SelectedText> {
    unsafe {
        let mut cursor = POINT::default();
        let cursor = (GetCursorPos(&mut cursor) != 0).then_some(cursor);
        let start = Instant::now();
        while [
            VK_CONTROL,
            VK_MENU,
            VK_SHIFT,
            VK_LWIN,
            VK_RWIN,
            shortcut.key as u16,
        ]
        .iter()
        .any(|key| GetAsyncKeyState(*key as i32) < 0)
        {
            ensure!(
                start.elapsed() < Duration::from_secs(3),
                "Release the shortcut keys to read the selection"
            );
            thread::sleep(Duration::from_millis(15));
        }
        ensure!(
            GetForegroundWindow() == target,
            "The foreground application changed"
        );
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let tid = GetWindowThreadProcessId(target, std::ptr::null_mut());
        let context_menu = GetGUIThreadInfo(tid, &mut info) != 0
            && info.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE) != 0;
        if context_menu {
            keys(&[(VK_ESCAPE, false), (VK_ESCAPE, true)])?;
            thread::sleep(Duration::from_millis(100));
        }
        let point = cursor.filter(|point| GetAncestor(WindowFromPoint(*point), GA_ROOT) == target);
        {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            struct Com;
            impl Drop for Com {
                fn drop(&mut self) {
                    unsafe { CoUninitialize() }
                }
            }
            let _com = Com;
            if let Ok((value, selected)) = automation_selection(point)
                && !value.trim().is_empty()
            {
                ensure!(
                    GetForegroundWindow() == target,
                    "The foreground application changed"
                );
                if selected && let Ok(copied) = clipboard_selection(target) {
                    return Ok(copied);
                }
                return Ok(SelectedText {
                    text: value,
                    rtf: None,
                });
            }
        }
        clipboard_selection(target)
    }
}

unsafe fn automation_selection(point: Option<POINT>) -> Result<(String, bool)> {
    unsafe {
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        if let Ok(options) = automation.cast::<IUIAutomation2>() {
            options.SetConnectionTimeout(1500)?;
            options.SetTransactionTimeout(1500)?;
        }
        let pattern = automation
            .GetFocusedElement()
            .ok()
            .and_then(|element| text_pattern(&automation, element).ok())
            .or_else(|| {
                point.and_then(|point| {
                    automation
                        .ElementFromPoint(windows::Win32::Foundation::POINT {
                            x: point.x,
                            y: point.y,
                        })
                        .ok()
                        .and_then(|element| text_pattern(&automation, element).ok())
                })
            })
            .ok_or_else(|| anyhow::anyhow!("No accessible text selection"))?;
        let selection = pattern.GetSelection()?;
        let mut text = Vec::new();
        for index in 0..selection.Length()?.min(64) {
            let range = selection.GetElement(index)?;
            let value = range.GetText(1_000_000)?.to_string();
            if !value.trim().is_empty() {
                text.push(value);
            }
        }
        let selected = !text.is_empty();
        if text.is_empty()
            && let Some(point) = point
        {
            let native_point = windows::Win32::Foundation::POINT {
                x: point.x,
                y: point.y,
            };
            let pointed_pattern =
                text_pattern(&automation, automation.ElementFromPoint(native_point)?)?;
            let hit = pointed_pattern.RangeFromPoint(native_point)?;
            hit.ExpandToEnclosingUnit(TextUnit_Word)?;
            let value = hit.GetText(1_000_000)?.to_string();
            if !value.trim().is_empty() {
                text.push(value);
            }
        }
        ensure!(!text.is_empty(), "No accessible text selection");
        Ok((text.join("\n"), selected))
    }
}

unsafe fn text_pattern(
    automation: &IUIAutomation,
    mut element: IUIAutomationElement,
) -> Result<IUIAutomationTextPattern> {
    unsafe {
        let walker = automation.ControlViewWalker()?;
        for _ in 0..12 {
            if let Ok(pattern) = element.GetCurrentPatternAs(UIA_TextPatternId) {
                return Ok(pattern);
            }
            let Ok(parent) = walker.GetParentElement(&element) else {
                break;
            };
            element = parent;
        }
        bail!("No accessible text provider")
    }
}

unsafe fn keys(values: &[(u16, bool)]) -> Result<()> {
    let inputs: Vec<_> = values
        .iter()
        .map(|(key, up)| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: *key,
                    dwFlags: if *up { KEYEVENTF_KEYUP } else { 0 },
                    ..Default::default()
                },
            },
        })
        .collect();
    ensure!(
        unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                size_of::<INPUT>() as i32,
            )
        } == inputs.len() as u32,
        "Windows blocked copying this selection; run both applications at the same privilege level"
    );
    Ok(())
}

unsafe fn clipboard_selection(target: HWND) -> Result<SelectedText> {
    unsafe {
        let mut original = ClipboardSnapshot::take()?;
        ensure!(
            GetForegroundWindow() == target,
            "The foreground application changed"
        );
        let before = GetClipboardSequenceNumber();
        keys(&[
            (VK_CONTROL, false),
            (b'C' as u16, false),
            (b'C' as u16, true),
            (VK_CONTROL, true),
        ])?;
        let start = Instant::now();
        while GetClipboardSequenceNumber() == before {
            ensure!(
                GetForegroundWindow() == target,
                "The foreground application changed"
            );
            ensure!(
                start.elapsed() < Duration::from_millis(1500),
                "Select text in the other application, then press the shortcut"
            );
            thread::sleep(Duration::from_millis(20));
        }
        open_clipboard(original.owner)?;
        let result = clipboard_text_while_open().map(|text| {
            let format = RegisterClipboardFormatW(windows::core::w!("Rich Text Format").as_ptr());
            let rtf = clipboard_bytes_while_open(format).or_else(|| {
                let html = RegisterClipboardFormatW(windows::core::w!("HTML Format").as_ptr());
                clipboard_bytes_while_open(html).and_then(|bytes| html_rtf(&bytes))
            });
            SelectedText { text, rtf }
        });
        let copied_sequence = GetClipboardSequenceNumber();
        CloseClipboard();
        original.restore(copied_sequence)?;
        let text = result?;
        ensure!(
            !text.text.trim().is_empty(),
            "The selection does not contain readable text"
        );
        Ok(text)
    }
}

fn html_rtf(bytes: &[u8]) -> Option<Vec<u8>> {
    use std::sync::OnceLock;
    let html = std::str::from_utf8(bytes).ok()?;
    let offset = |key: &str| {
        html.lines()
            .find_map(|line| line.strip_prefix(key)?.trim().parse::<usize>().ok())
    };
    let fragment = offset("StartFragment:")
        .zip(offset("EndFragment:"))
        .and_then(|(start, end)| html.get(start..end))
        .or_else(|| {
            let start = html.find("<!--StartFragment-->")? + "<!--StartFragment-->".len();
            let end = html[start..].find("<!--EndFragment-->")? + start;
            html.get(start..end)
        })?;
    static TOKENS: OnceLock<regex::Regex> = OnceLock::new();
    let tokens = TOKENS.get_or_init(|| regex::Regex::new(r"(?s)<!--.*?-->|<[^>]*>|[^<]+").unwrap());
    let mut output = String::from(r"{\rtf1\ansi\deff0{\fonttbl{\f0 Segoe UI;}}\f0\fs24 ");
    let mut stack: Vec<String> = Vec::new();
    let mut hidden: Option<String> = None;
    for token in tokens.find_iter(fragment) {
        let value = token.as_str();
        if value.starts_with("<!--") {
            continue;
        }
        if value.starts_with('<') {
            let tag = value[1..value.len() - 1].trim();
            let closing = tag.starts_with('/');
            let tag = tag.trim_start_matches('/').trim();
            let name = tag
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()?
                .to_ascii_lowercase();
            if hidden
                .as_ref()
                .is_some_and(|hidden| *hidden == name && closing)
            {
                hidden = None;
                continue;
            }
            if hidden.is_some() {
                continue;
            }
            if matches!(name.as_str(), "script" | "style" | "head") {
                if !closing {
                    hidden = Some(name);
                }
                continue;
            }
            if name == "br" {
                output.push_str("\\par ");
                continue;
            }
            let block = matches!(
                name.as_str(),
                "p" | "div" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            );
            if closing {
                if let Some(index) = stack.iter().rposition(|open| *open == name) {
                    while stack.len() > index {
                        stack.pop();
                        output.push('}');
                    }
                }
                if block {
                    output.push_str("\\par ");
                }
                continue;
            }
            if matches!(
                name.as_str(),
                "img" | "hr" | "meta" | "link" | "input" | "wbr"
            ) {
                continue;
            }
            output.push('{');
            stack.push(name.clone());
            let style = tag.to_ascii_lowercase().replace(char::is_whitespace, "");
            if matches!(
                name.as_str(),
                "b" | "strong" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            ) || style.contains("font-weight:bold")
                || style.contains("font-weight:700")
            {
                output.push_str("\\b ");
            }
            if matches!(name.as_str(), "i" | "em") || style.contains("font-style:italic") {
                output.push_str("\\i ");
            }
            if name == "u"
                || style.contains("text-decoration:underline")
                || style.contains("text-decoration-line:underline")
            {
                output.push_str("\\ul ");
            }
            match name.as_str() {
                "h1" => output.push_str("\\fs36 "),
                "h2" => output.push_str("\\fs30 "),
                "h3" => output.push_str("\\fs28 "),
                "li" => output.push_str("\\bullet\\tab "),
                _ => {}
            }
        } else if hidden.is_none() {
            let text = html_escape::decode_html_entities(value);
            for unit in text.encode_utf16() {
                match unit {
                    92 | 123 | 125 => {
                        output.push('\\');
                        output.push(char::from_u32(unit as u32)?);
                    }
                    9 | 10 | 13 => output.push(' '),
                    32..=126 => output.push(char::from_u32(unit as u32)?),
                    _ => output.push_str(&format!("\\u{}?", unit as i16)),
                }
            }
        }
    }
    output.extend(std::iter::repeat_n('}', stack.len() + 1));
    Some(output.into_bytes())
}

unsafe fn clipboard_bytes_while_open(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let handle = GetClipboardData(format);
        if handle.is_null() {
            return None;
        }
        let size = GlobalSize(handle);
        if size == 0 || size > 8_000_000 {
            return None;
        }
        let pointer = GlobalLock(handle).cast::<u8>();
        if pointer.is_null() {
            return None;
        }
        let value = std::slice::from_raw_parts(pointer, size);
        let end = value
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(value.len());
        let bytes = value[..end].to_vec();
        GlobalUnlock(handle);
        Some(bytes)
    }
}

struct ClipboardSnapshot {
    owner: HWND,
    formats: Vec<(u32, HANDLE)>,
}

impl ClipboardSnapshot {
    unsafe fn take() -> Result<Self> {
        unsafe {
            let owner = CreateWindowExW(
                0,
                windows::core::w!("STATIC").as_ptr(),
                windows::core::w!("SpeakaloudClipboard").as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            ensure!(!owner.is_null(), "Cannot create the clipboard helper");
            let mut snapshot = Self {
                owner,
                formats: Vec::new(),
            };
            open_clipboard(owner)?;
            let result = (|| -> Result<()> {
                let mut format = EnumClipboardFormats(0);
                while format != 0 {
                    let handle = GetClipboardData(format);
                    ensure!(
                        !handle.is_null(),
                        "Cannot preserve this clipboard format; copy the selection manually first"
                    );
                    let duplicate =
                        windows_sys::Win32::System::Ole::OleDuplicateData(handle, format as u16, 0);
                    ensure!(
                        !duplicate.is_null(),
                        "Cannot preserve this clipboard format; copy the selection manually first"
                    );
                    snapshot.formats.push((format, duplicate));
                    format = EnumClipboardFormats(format);
                }
                Ok(())
            })();
            CloseClipboard();
            result?;
            Ok(snapshot)
        }
    }

    unsafe fn restore(&mut self, sequence: u32) -> Result<()> {
        unsafe {
            if GetClipboardSequenceNumber() != sequence {
                return Ok(());
            }
            open_clipboard(self.owner)?;
            let result = (|| -> Result<()> {
                if GetClipboardSequenceNumber() != sequence {
                    return Ok(());
                }
                ensure!(EmptyClipboard() != 0, "Cannot restore the clipboard");
                for (format, handle) in &mut self.formats {
                    ensure!(
                        !SetClipboardData(*format, *handle).is_null(),
                        "Cannot restore clipboard format {format}"
                    );
                    *handle = std::ptr::null_mut();
                }
                Ok(())
            })();
            CloseClipboard();
            result
        }
    }
}

impl Drop for ClipboardSnapshot {
    fn drop(&mut self) {
        unsafe {
            for &(format, handle) in &self.formats {
                if handle.is_null() {
                    continue;
                }
                match format {
                    2 | 9 | 0x82 | 0x300..=0x3ff => {
                        DeleteObject(handle);
                    }
                    14 | 0x8e => {
                        DeleteEnhMetaFile(handle);
                    }
                    3 | 0x83 => {
                        let pointer = GlobalLock(handle).cast::<METAFILEPICT>();
                        if !pointer.is_null() {
                            DeleteMetaFile((*pointer).hMF);
                            GlobalUnlock(handle);
                        }
                        GlobalFree(handle);
                    }
                    _ => {
                        GlobalFree(handle);
                    }
                }
            }
            DestroyWindow(self.owner);
        }
    }
}

unsafe fn open_clipboard(owner: HWND) -> Result<()> {
    let start = Instant::now();
    unsafe {
        while OpenClipboard(owner) == 0 {
            ensure!(
                start.elapsed() < Duration::from_millis(500),
                "The clipboard is busy; try again"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(())
}

unsafe fn clipboard_text_while_open() -> Result<String> {
    unsafe {
        let handle = GetClipboardData(13);
        ensure!(!handle.is_null(), "The selection has no text");
        let length = GlobalSize(handle).min(2_000_002) / 2;
        let ptr = GlobalLock(handle) as *const u16;
        ensure!(!ptr.is_null(), "Cannot read the selected text");
        let data = std::slice::from_raw_parts(ptr, length);
        let end = data.iter().position(|c| *c == 0).unwrap_or(data.len());
        let value = String::from_utf16_lossy(&data[..end]);
        GlobalUnlock(handle);
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn html_clipboard_preserves_nested_styles_and_unicode_without_header_text() {
        let html = b"Version:1.0\r\nStartFragment:-1\r\nEndFragment:-1\r\n<html><!--StartFragment--><h1>Title &amp; heading</h1><p><b>Bold <i>both</i></b> <span style=\"text-decoration: underline\">Caf\xc3\xa9</span></p><!--EndFragment--></html>";
        let rtf = String::from_utf8(html_rtf(html).unwrap()).unwrap();
        assert!(rtf.contains("\\b \\fs36 Title & heading"));
        assert!(rtf.contains("{\\b Bold {\\i both}}"));
        assert!(rtf.contains("{\\ul Caf\\u233?}"));
        assert!(!rtf.contains("Version:"));
        assert!(rtf.contains("\\par "));
    }

    #[test]
    fn html_clipboard_uses_byte_offsets_and_rejects_missing_fragments() {
        let prefix = "StartFragment:0000000046\r\nEndFragment:0000000054\r\n";
        let start = prefix.len();
        let end = start + "<b>X</b>".len();
        let html =
            format!("StartFragment:{start:010}\r\nEndFragment:{end:010}\r\n<b>X</b>excluded");
        let rtf = String::from_utf8(html_rtf(html.as_bytes()).unwrap()).unwrap();
        assert!(rtf.contains("{\\b X}"));
        assert!(!rtf.contains("excluded"));
        assert!(html_rtf(b"not a clipboard HTML fragment").is_none());
    }

    #[test]
    fn configurable_shortcuts_validate_keys_and_protect_ordinary_typing() {
        assert_eq!(
            Shortcut::parse("Ctrl+Alt+R").unwrap(),
            Shortcut {
                modifiers: MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                key: b'R' as u32
            }
        );
        assert_eq!(Shortcut::parse("Win+Shift+F12").unwrap().key, VK_F12 as u32);
        for invalid in ["R", "Shift+R", "Ctrl", "Ctrl+A+B", "Alt+F25"] {
            assert!(Shortcut::parse(invalid).is_err(), "{invalid}");
        }
    }
}
