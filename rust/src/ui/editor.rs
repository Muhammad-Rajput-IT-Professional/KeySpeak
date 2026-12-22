//! UI-thread-only, native RichEdit editor. Offsets are UTF-16 code units with
//! one code unit per newline (the same convention as `text::parse_draft`).
//!
//! Initialize OLE/COM on the owning thread before creating this control. The
//! parent owns layout and EN_CHANGE handling, and must clear speech highlighting
//! BEFORE allowing edits (including cut, paste, undo and formatting shortcuts).
//! Native WM_COPY/WM_CUT/WM_PASTE, EM_UNDO/EM_REDO and selection messages work
//! directly on `hwnd`. Highlighting never enters the native undo history.

use crate::models::{Draft, Sentence, now};
use crate::text::tk_to_utf16;
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::OnceLock;
use windows::Win32::UI::Controls::RichEdit::*;
use windows::core::{BSTR, IUnknown, Interface};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
use windows_sys::Win32::UI::Controls::{
    EM_CHARFROMPOS, EM_EMPTYUNDOBUFFER, EM_GETMODIFY, EM_SETMODIFY, EM_SETREADONLY,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, ES_AUTOVSCROLL, ES_MULTILINE, ES_NOHIDESEL, ES_READONLY,
    ES_WANTRETURN, GWL_STYLE, GetClientRect, GetWindowLongPtrW, IsWindow, SendMessageW, WS_CHILD,
    WS_EX_CLIENTEDGE, WS_TABSTOP, WS_VSCROLL,
};

#[derive(Clone, Copy, Debug)]
pub enum Format {
    Bold,
    Italic,
    Underline,
    Heading1,
    Heading2,
    Normal,
    Bullet,
    Numbered,
    /// Reset selected formatting, without deleting the draft's text.
    Clear,
}

#[derive(Clone)]
struct Highlight {
    start: i32,
    end: i32,
    sentence_on: bool,
    word: Option<(i32, i32)>,
}

pub struct Editor {
    pub hwnd: HWND,
    document: ITextDocument,
    font_scale: f64,
    highlight: Option<Highlight>,
    dark: bool,
    reader_colors: bool,
}

const SENTENCE_COLOR: i32 = 0x00f3_d6b2; // COLORREF: #b2d6f3
const WORD_COLOR: i32 = 0x0000_ffff;
// WinUI saves scaled font sizes. New saves keep exact document sizes and mark
// their view-only zoom convention with a standard ignorable RTF destination.
const ZOOM_MARKER: &str = r"{\*\speakaloudrustzoom 1}";

impl Editor {
    // User32 validates this opaque window handle; Rust never dereferences it.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn new(parent: HWND, id: i32) -> Result<Self> {
        static MODULE: OnceLock<usize> = OnceLock::new();
        let module =
            *MODULE.get_or_init(|| unsafe { LoadLibraryW(wide("msftedit.dll").as_ptr()) as usize });
        ensure!(module != 0, "Cannot load Windows msftedit.dll");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("RICHEDIT50W").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD
                    | WS_TABSTOP
                    | WS_VSCROLL
                    | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN | ES_NOHIDESEL) as u32,
                0,
                0,
                1,
                1,
                parent,
                id as isize as _,
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        ensure!(
            !hwnd.is_null(),
            "Cannot create native RichEdit: {}",
            std::io::Error::last_os_error()
        );
        super::common::protect_scrolling(hwnd);
        let result = (|| -> Result<ITextDocument> {
            let mut ole: *mut c_void = std::ptr::null_mut();
            ensure!(
                send(hwnd, EM_GETOLEINTERFACE, 0, &mut ole as *mut _ as isize) != 0
                    && !ole.is_null(),
                "RichEdit OLE interface unavailable; initialize OLE on the UI thread"
            );
            let unknown = unsafe { IUnknown::from_raw(ole) };
            unknown.cast().context("RichEdit text object model")
        })();
        let document = match result {
            Ok(document) => document,
            Err(error) => {
                unsafe {
                    DestroyWindow(hwnd);
                }
                return Err(error);
            }
        };
        let mut editor = Self {
            hwnd,
            document,
            font_scale: 1.0,
            highlight: None,
            reader_colors: false,
            dark: false,
        };
        // Explicitly remove the small legacy EDIT text limit; no horizontal
        // scrollbar means wrapping does not change the document's offsets.
        send(hwnd, EM_EXLIMITTEXT, 0, i32::MAX as isize);
        send(hwnd, EM_SETEVENTMASK, 0, ENM_CHANGE as isize);
        editor.load(&Draft::default())?;
        Ok(editor)
    }

    pub fn load(&mut self, draft: &Draft) -> Result<()> {
        self.clear_highlight_inner()?;
        let _quiet = Transient::new(self.hwnd, &self.document)?;
        let expected = normalize(&draft.text);
        let scale = valid_scale(draft.native_font_scale);
        if let Some(rtf) = draft
            .rtf
            .as_deref()
            .filter(|s| !s.trim_matches('\0').is_empty())
        {
            ensure!(rtf.trim_start().starts_with("{\\rtf"), "Invalid draft RTF");
            let rtf = if rtf.contains(ZOOM_MARKER) {
                rtf.trim_end_matches('\0').to_owned()
            } else {
                scale_rtf(rtf.trim_end_matches('\0'), 1.0 / scale)
            };
            self.stream_in(rtf.as_bytes())?;
            // WinUI sometimes exported its implicit final paragraph as a real
            // trailing paragraph. Remove only a proven surplus, never a user's
            // intentionally saved final newline.
            let actual = self.text();
            if actual != expected
                && actual.starts_with(&expected)
                && actual[expected.len()..].chars().all(|c| c == '\n')
            {
                unsafe {
                    self.range(expected.encode_utf16().count(), self.len())?
                        .SetText(&BSTR::new())?;
                }
            }
        } else {
            let native = wide(&expected.replace('\n', "\r"));
            let options = SETTEXTEX {
                flags: ST_DEFAULT,
                codepage: 1200,
            };
            send(
                self.hwnd,
                EM_SETTEXTEX,
                &options as *const _ as usize,
                native.as_ptr() as isize,
            );
            unsafe {
                let all = self.document.Range(0, self.len() as i32)?;
                reset_format(&all)?;
            }
            // Apply heading tags last, independent of BTreeMap ordering.
            for tag in ["bold", "italic", "underline", "bullet", "h2", "h1"] {
                if let Some(indices) = draft.tags.get(tag) {
                    for pair in indices.as_chunks::<2>().0 {
                        let start = tk_to_utf16(&expected, &pair[0]).min(self.len());
                        let end = tk_to_utf16(&expected, &pair[1]).min(self.len());
                        if end <= start {
                            continue;
                        }
                        unsafe {
                            let range = self.range(start, end)?;
                            let font = range.GetFont()?;
                            match tag {
                                "bold" => font.SetBold(tomTrue.0)?,
                                "italic" => font.SetItalic(tomTrue.0)?,
                                "underline" => font.SetUnderline(tomSingle.0)?,
                                "h1" | "h2" => {
                                    font.SetSize(if tag == "h1" { 18.0 } else { 15.0 })?;
                                    font.SetBold(tomTrue.0)?;
                                    range.GetPara()?.SetSpaceAfter(if tag == "h1" {
                                        7.5
                                    } else {
                                        6.0
                                    })?;
                                }
                                // Legacy lists already contain literal markers.
                                "bullet" => range.GetPara()?.SetIndents(-15.0, 27.0, 0.0)?,
                                _ => unreachable!(),
                            }
                        }
                    }
                }
            }
        }
        self.set_selection(0, 0);
        self.set_scale(scale);
        send(self.hwnd, EM_EMPTYUNDOBUFFER, 0, 0);
        // Transient restores its original modified state on drop.
        drop(_quiet);
        self.apply_theme()?;
        send(self.hwnd, EM_SETMODIFY, 0, 0);
        Ok(())
    }

    pub fn import_rtf(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(bytes.starts_with(b"{\\rtf"), "Invalid RTF file");
        self.clear_highlight_inner()?;
        let quiet = Transient::new(self.hwnd, &self.document)?;
        self.stream_in(bytes)?;
        self.set_selection(0, 0);
        self.set_scale(1.0);
        send(self.hwnd, EM_EMPTYUNDOBUFFER, 0, 0);
        drop(quiet);
        self.apply_theme()?;
        send(self.hwnd, EM_SETMODIFY, 0, 0);
        Ok(())
    }

    /// Saves native RTF plus Python-compatible Tk tags. Background colors from
    /// speech are removed for serialization and restored even if export fails.
    pub fn draft(&mut self) -> Result<Draft> {
        let highlight = self.highlight.clone();
        self.clear_highlight_inner()?;
        let result = self.export();
        if let Some(highlight) = highlight {
            self.restore_highlight(highlight)?;
        }
        result
    }

    pub fn text(&self) -> String {
        let mut buffer = vec![0u16; self.len() + 1];
        let options = GETTEXTEX {
            cb: (buffer.len() * 2).min(u32::MAX as usize) as u32,
            flags: GT_DEFAULT,
            codepage: 1200,
            lpDefaultChar: windows::core::PCSTR::null(),
            lpUsedDefChar: std::ptr::null_mut(),
        };
        let count = send(
            self.hwnd,
            EM_GETTEXTEX,
            &options as *const _ as usize,
            buffer.as_mut_ptr() as isize,
        );
        // GT_DEFAULT excludes RichEdit's implicit final paragraph and uses CR,
        // not CRLF. Thus normalization preserves every UTF-16 offset.
        String::from_utf16_lossy(&buffer[..(count.max(0) as usize).min(buffer.len())])
            .replace('\r', "\n")
    }

    pub fn format(&mut self, kind: Format) -> Result<()> {
        self.clear_highlight_inner()?;
        send(self.hwnd, EM_STOPGROUPTYPING, 0, 0);
        unsafe {
            self.document.BeginEditCollection()?;
        }
        let result = self.format_inner(kind);
        let end = unsafe { self.document.EndEditCollection() };
        result?;
        end?;
        Ok(())
    }

    fn format_inner(&mut self, kind: Format) -> Result<()> {
        let (start, end) = self.selection();
        unsafe {
            let range = self.range(start, end)?;
            let font = range.GetFont()?;
            match kind {
                Format::Bold => font.SetBold(if font.GetBold()? == tomTrue.0 {
                    0
                } else {
                    tomTrue.0
                })?,
                Format::Italic => font.SetItalic(if font.GetItalic()? == tomTrue.0 {
                    0
                } else {
                    tomTrue.0
                })?,
                Format::Underline => font.SetUnderline(if font.GetUnderline()? > 0 {
                    0
                } else {
                    tomSingle.0
                })?,
                Format::Heading1 | Format::Heading2 | Format::Normal => {
                    self.expand_paragraphs(&range, start, end)?;
                    let font = range.GetFont()?;
                    let size = match kind {
                        Format::Heading1 => 18.0,
                        Format::Heading2 => 15.0,
                        _ => 13.0,
                    };
                    let normal =
                        matches!(kind, Format::Normal) || (font.GetSize()? - size).abs() < 0.1;
                    font.SetSize(if normal { 13.0 } else { size })?;
                    font.SetBold(if normal { 0 } else { tomTrue.0 })?;
                    range.GetPara()?.SetSpaceAfter(if normal {
                        0.0
                    } else if size == 18.0 {
                        7.5
                    } else {
                        6.0
                    })?;
                }
                Format::Bullet | Format::Numbered => {
                    return self.list(matches!(kind, Format::Numbered));
                }
                Format::Clear => {
                    reset_format(&range)?;
                }
            }
        }
        Ok(())
    }

    /// Uses display zoom, never rescales the live document or destroys runs.
    pub fn set_scale(&mut self, scale: f64) {
        let desired = valid_scale(scale);
        let mut best = (1usize, 1usize, f64::INFINITY);
        for denominator in 1..=64usize {
            let numerator = (desired * denominator as f64).round().clamp(1.0, 64.0) as usize;
            let error = (numerator as f64 / denominator as f64 - desired).abs();
            if error < best.2 {
                best = (numerator, denominator, error);
            }
        }
        if send(self.hwnd, EM_SETZOOM, best.0, best.1 as isize) != 0 {
            self.font_scale = best.0 as f64 / best.1 as f64;
        }
    }

    pub fn scale(&self) -> f64 {
        let (mut numerator, mut denominator) = (0u32, 0u32);
        if send(
            self.hwnd,
            EM_GETZOOM,
            &mut numerator as *mut _ as usize,
            &mut denominator as *mut _ as isize,
        ) != 0
            && numerator > 0
            && denominator > 0
        {
            numerator as f64 / denominator as f64
        } else {
            self.font_scale
        }
    }

    /// Changes the control background and automatic text color, not explicit
    /// character colors. Uses TOM's non-persistent temporary foreground layer.
    /// Calling again after EN_CHANGE also themes newly pasted automatic text.
    pub fn set_theme(&mut self, dark: bool) {
        self.dark = dark;
        let _ = self.apply_theme();
    }

    pub fn use_reader_colors(&mut self) -> Result<()> {
        self.reader_colors = true;
        self.apply_theme()
    }

    fn apply_theme(&self) -> Result<()> {
        let _quiet = Transient::new(self.hwnd, &self.document)?;
        send(
            self.hwnd,
            EM_SETBKGNDCOLOR,
            0,
            if self.dark { 0x0020_2020 } else { 0x00ff_ffff },
        );
        // Include the implicit final paragraph so typing at EOF inherits the
        // display color even when the document is empty.
        self.paint(0, self.len() as i32 + 1, None)?;
        if let Some(state) = self.highlight.as_ref() {
            if state.sentence_on {
                self.paint(state.start, state.end, Some(SENTENCE_COLOR))?;
            }
            if let Some((start, end)) = state.word {
                self.paint(start, end, Some(WORD_COLOR))?;
            }
        }
        Ok(())
    }

    pub fn highlight(
        &mut self,
        sentence: &Sentence,
        word: usize,
        auto_scroll: bool,
        sentence_on: bool,
        word_on: bool,
    ) {
        if self
            .highlight_inner(sentence, word, auto_scroll, sentence_on, word_on)
            .is_err()
        {
            self.clear_highlight();
        }
    }

    fn highlight_inner(
        &mut self,
        sentence: &Sentence,
        word: usize,
        auto_scroll: bool,
        sentence_on: bool,
        word_on: bool,
    ) -> Result<()> {
        let Some(current) = sentence
            .words
            .get(word.min(sentence.words.len().saturating_sub(1)))
        else {
            return self.clear_highlight_inner();
        };
        if !sentence_on && !word_on {
            return self.clear_highlight_inner();
        }
        let len = self.len();
        let first = sentence.words.first().unwrap();
        let last = sentence.words.last().unwrap();
        let start = if sentence_on {
            first.start
        } else {
            current.start
        }
        .min(len) as i32;
        let end = if sentence_on {
            last.end()
        } else {
            current.end()
        }
        .min(len) as i32;
        if end <= start {
            return self.clear_highlight_inner();
        }
        let word_range = (current.start.min(len) as i32, current.end().min(len) as i32);
        if !self
            .highlight
            .as_ref()
            .is_some_and(|h| h.start == start && h.end == end && h.sentence_on == sentence_on)
        {
            self.clear_highlight_inner()?;
            self.highlight = Some(Highlight {
                start,
                end,
                sentence_on,
                word: None,
            });
            let _quiet = Transient::new(self.hwnd, &self.document)?;
            if sentence_on {
                self.paint(start, end, Some(SENTENCE_COLOR))?;
            }
        }
        {
            let _quiet = Transient::new(self.hwnd, &self.document)?;
            let state = self.highlight.as_ref().unwrap();
            if let Some((old_start, old_end)) = state.word {
                self.paint(
                    old_start,
                    old_end,
                    state.sentence_on.then_some(SENTENCE_COLOR),
                )?;
            }
            if word_on && word_range.1 > word_range.0 {
                self.paint(word_range.0, word_range.1, Some(WORD_COLOR))?;
            }
            self.highlight.as_mut().unwrap().word = word_on.then_some(word_range);
        }
        if auto_scroll {
            unsafe {
                let range = self.document.Range(word_range.0, word_range.1)?;
                let flags = tomClientCoord.0 | tomAllowOffClient.0;
                let (mut x, mut top, mut bottom) = (0, 0, 0);
                let top_ok = range
                    .GetPoint(tomConstants(flags | tomStart.0), &mut x, &mut top)
                    .is_ok();
                let bottom_ok = range
                    .GetPoint(
                        tomConstants(flags | windows_sys::Win32::Graphics::Gdi::TA_BOTTOM as i32),
                        &mut x,
                        &mut bottom,
                    )
                    .is_ok();
                let mut client = RECT::default();
                GetClientRect(self.hwnd, &mut client);
                if !top_ok || !bottom_ok || top < 8 || bottom > client.bottom - 8 {
                    range.ScrollIntoView(tomStart.0)?;
                }
            }
        }
        Ok(())
    }

    pub fn clear_highlight(&mut self) {
        let _ = self.clear_highlight_inner();
    }

    fn clear_highlight_inner(&mut self) -> Result<()> {
        if let Some(state) = self.highlight.as_ref() {
            let _quiet = Transient::new(self.hwnd, &self.document)?;
            self.paint(state.start, state.end, None)?;
            self.highlight = None;
        }
        Ok(())
    }

    /// Coordinates are editor-client pixels, not screen coordinates.
    pub fn char_at_point(&self, x: i32, y: i32) -> usize {
        let point = POINT { x, y };
        send(self.hwnd, EM_CHARFROMPOS, 0, &point as *const _ as isize)
            .max(0)
            .min(self.len() as isize) as usize
    }

    pub fn selection(&self) -> (usize, usize) {
        let mut range = CHARRANGE::default();
        send(self.hwnd, EM_EXGETSEL, 0, &mut range as *mut _ as isize);
        (range.cpMin.max(0) as usize, range.cpMax.max(0) as usize)
    }

    fn len(&self) -> usize {
        let options = GETTEXTLENGTHEX {
            flags: GTL_PRECISE | GTL_NUMCHARS,
            codepage: 1200,
        };
        send(
            self.hwnd,
            EM_GETTEXTLENGTHEX,
            &options as *const _ as usize,
            0,
        )
        .max(0) as usize
    }

    fn range(&self, start: usize, end: usize) -> Result<ITextRange> {
        Ok(unsafe {
            self.document.Range(
                start.min(i32::MAX as usize) as i32,
                end.min(i32::MAX as usize) as i32,
            )?
        })
    }

    fn set_selection(&self, start: usize, end: usize) {
        let range = CHARRANGE {
            cpMin: start as i32,
            cpMax: end as i32,
        };
        send(self.hwnd, EM_EXSETSEL, 0, &range as *const _ as isize);
    }

    unsafe fn expand_paragraphs(&self, range: &ITextRange, start: usize, end: usize) -> Result<()> {
        // A selection ending at the next paragraph's beginning excludes it.
        unsafe {
            if end > start {
                range.SetEnd(end as i32 - 1)?;
            }
            range.Expand(tomParagraph.0)?;
        }
        Ok(())
    }

    fn list(&mut self, numbered: bool) -> Result<()> {
        let text = self.text();
        let (sel_start, sel_end) = self.selection();
        let mut offset = 0;
        let mut lines = Vec::new();
        for line in text.split('\n') {
            let end = offset + line.encode_utf16().count();
            if (end >= sel_start && offset < sel_end)
                || (sel_start == sel_end && offset <= sel_start && sel_start <= end)
            {
                let prefix = list_prefix(line);
                lines.push((offset, end, prefix));
            }
            offset = end + 1;
        }
        let remove = !lines.is_empty()
            && lines.iter().all(|(_, _, prefix)| {
                prefix
                    .as_ref()
                    .is_some_and(|(_, is_number)| *is_number == numbered)
            });
        let (mut new_start, mut new_end) = (sel_start, sel_end);
        for (index, (start, end, prefix)) in lines.iter().enumerate().rev() {
            let old = prefix.map_or(0, |p| p.0);
            let replacement = if remove {
                String::new()
            } else if numbered {
                format!("{}. ", index + 1)
            } else {
                "\u{2022} ".into()
            };
            let new = replacement.encode_utf16().count();
            unsafe {
                let line = self.range(*start, *end)?;
                // Clear any native RTF numbering first to avoid double markers.
                line.GetPara()?.SetListType(tomListNone.0)?;
                line.GetPara()?.SetIndents(
                    if remove { 0.0 } else { -15.0 },
                    if remove { 0.0 } else { 27.0 },
                    0.0,
                )?;
                self.range(*start, *start + old)?
                    .SetText(&BSTR::from(replacement))?;
            }
            new_start = adjust_position(new_start, *start, old, new);
            new_end = adjust_position(new_end, *start, old, new);
        }
        self.set_selection(new_start, new_end);
        Ok(())
    }

    /// Call for unmodified Enter before TranslateMessage. True means handled:
    /// continue a literal bullet/numbered list, or terminate an empty item.
    pub fn continue_list(&mut self) -> Result<bool> {
        let text = self.text();
        let (start, end) = self.selection();
        let byte = utf16_byte(&text, start);
        let line_byte = text[..byte].rfind('\n').map_or(0, |p| p + 1);
        let line = &text[line_byte..byte];
        let Some((prefix_len, numbered)) = list_prefix(line) else {
            return Ok(false);
        };
        let prefix_byte = utf16_byte(line, prefix_len);
        let line_start = start - line.encode_utf16().count();
        let empty = line[prefix_byte..].trim().is_empty();
        let replacement = if empty {
            String::new()
        } else {
            let prefix = &line[..prefix_byte];
            if numbered {
                let indent = prefix.len() - prefix.trim_start_matches([' ', '\t']).len();
                let trimmed = &prefix[indent..];
                let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
                let next = trimmed[..digits]
                    .parse::<u64>()
                    .unwrap_or(0)
                    .saturating_add(1);
                format!(
                    "\r{}{next}{} ",
                    &prefix[..indent],
                    &trimmed[digits..digits + 1]
                )
            } else {
                format!("\r{}", &line[..prefix_byte])
            }
        };
        self.clear_highlight_inner()?;
        send(self.hwnd, EM_STOPGROUPTYPING, 0, 0);
        unsafe {
            self.document.BeginEditCollection()?;
        }
        let result = (|| -> Result<()> {
            let replace_start = if empty { line_start } else { start };
            unsafe {
                self.range(replace_start, end)?
                    .SetText(&BSTR::from(replacement.as_str()))?;
                let caret = replace_start + replacement.encode_utf16().count();
                self.set_selection(caret, caret);
                if empty {
                    self.range(caret, caret)?
                        .GetPara()?
                        .SetIndents(0.0, 0.0, 0.0)?;
                }
            }
            Ok(())
        })();
        let finish = unsafe { self.document.EndEditCollection() };
        result?;
        finish?;
        Ok(true)
    }

    fn paint(&self, start: i32, end: i32, color: Option<i32>) -> Result<()> {
        let mut position = start;
        while position < end {
            unsafe {
                let range = self.document.Range(position, position + 1)?;
                let automatic = range.GetFont()?.GetForeColor()? == tomAutoColor.0;
                range.Expand(tomCharFormat.0)?;
                let next = range.GetEnd()?.max(position + 1).min(end);
                let font = self.document.Range(position, next)?.GetFont()?;
                // This is a separate, non-persistent RichEdit display layer.
                // The original background, including mixed user colors, is
                // never modified, copied into clipboard RTF, or added to undo.
                font.Reset(tomApplyTmp)?;
                font.SetBackColor(color.unwrap_or(if self.reader_colors {
                    if self.dark { 0x0020_2020 } else { 0x00ff_ffff }
                } else {
                    tomUndefined.0
                }))?;
                font.SetForeColor(if automatic || self.reader_colors {
                    if color.is_some() {
                        0
                    } else if self.dark {
                        0x00ed_eded
                    } else {
                        0x0018_1818
                    }
                } else {
                    tomUndefined.0
                })?;
                font.Reset(tomApplyNow)?;
                position = next;
            }
        }
        Ok(())
    }

    fn restore_highlight(&mut self, state: Highlight) -> Result<()> {
        let _quiet = Transient::new(self.hwnd, &self.document)?;
        // Keep the repaint data even if an individual TOM call fails.
        self.highlight = Some(state);
        let state = self.highlight.as_ref().unwrap();
        if state.sentence_on {
            self.paint(state.start, state.end, Some(SENTENCE_COLOR))?;
        }
        if let Some((start, end)) = state.word {
            self.paint(start, end, Some(WORD_COLOR))?;
        }
        Ok(())
    }

    fn stream_in(&self, bytes: &[u8]) -> Result<()> {
        let mut source = Input { bytes, position: 0 };
        let mut stream = EDITSTREAM {
            dwCookie: &mut source as *mut _ as usize,
            dwError: 0,
            pfnCallback: Some(read_stream),
        };
        send(
            self.hwnd,
            EM_STREAMIN,
            SF_RTF as usize,
            &mut stream as *mut _ as isize,
        );
        let error = stream.dwError;
        ensure!(error == 0, "RichEdit RTF import failed ({error})");
        Ok(())
    }

    fn export(&self) -> Result<Draft> {
        let text = self.text();
        let mut bytes = Vec::<u8>::new();
        let mut stream = EDITSTREAM {
            dwCookie: &mut bytes as *mut _ as usize,
            dwError: 0,
            pfnCallback: Some(write_stream),
        };
        send(
            self.hwnd,
            EM_STREAMOUT,
            SF_RTF as usize,
            &mut stream as *mut _ as isize,
        );
        let error = stream.dwError;
        ensure!(error == 0, "RichEdit RTF export failed ({error})");
        // msftedit emits non-ASCII text using RTF Unicode/hex escapes.
        let rtf = String::from_utf8(bytes).context("RichEdit returned non-UTF8 RTF")?;
        let rtf = rtf.trim_end_matches('\0');
        let root = rtf.find('{').context("RichEdit returned invalid RTF")?;
        let mut rtf = rtf.to_owned();
        // A group immediately after the opening brace would precede \rtf1,
        // which must be the first control word in an RTF document.
        let header = rtf[root..]
            .find("\\rtf1")
            .context("RichEdit returned invalid RTF header")?
            + root
            + 5;
        rtf.insert_str(header, ZOOM_MARKER);
        let tags = self.export_tags(&text)?;
        Ok(Draft {
            text,
            tags,
            rtf: Some(rtf),
            native_font_scale: self.scale(),
            updated_at: now(),
        })
    }

    fn export_tags(&self, text: &str) -> Result<BTreeMap<String, Vec<String>>> {
        let mut ranges: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
        let len = text.encode_utf16().count();
        let mut position = 0;
        while position < len {
            unsafe {
                let range = self.range(position, position + 1)?;
                let font = range.GetFont()?;
                let bold = font.GetBold()? == tomTrue.0;
                let italic = font.GetItalic()? == tomTrue.0;
                let underline = font.GetUnderline()? > 0;
                let size = font.GetSize()?;
                range.Expand(tomCharFormat.0)?;
                let end = (range.GetEnd()?.max(position as i32 + 1) as usize).min(len);
                for (tag, active) in [
                    ("bold", bold),
                    ("italic", italic),
                    ("underline", underline),
                    ("h1", size >= 17.0),
                    ("h2", (14.0..17.0).contains(&size)),
                ] {
                    if active {
                        append_range(&mut ranges, tag, position, end);
                    }
                }
                position = end;
            }
        }
        let mut position = 0;
        for line in text.split_inclusive('\n') {
            let end = position + line.trim_end_matches('\n').encode_utf16().count();
            if end > position {
                unsafe {
                    let para = self.range(position, position + 1)?.GetPara()?;
                    if para.GetLeftIndent()? > 0.0 || para.GetListType()? != tomListNone.0 {
                        append_range(&mut ranges, "bullet", position, end);
                    }
                }
            }
            position += line.encode_utf16().count();
        }
        // Build the UTF16 -> Tk scalar/line map once, not once per tag range.
        let positions = tk_positions(text);
        Ok(ranges
            .into_iter()
            .map(|(tag, ranges)| {
                let indices = ranges
                    .into_iter()
                    .flat_map(|(start, end)| [start, end])
                    .map(|p| {
                        let (line, column) = positions[p];
                        format!("{line}.{column}")
                    })
                    .collect();
                (tag, indices)
            })
            .collect())
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        // The parent may already have destroyed its child windows.
        if unsafe { IsWindow(self.hwnd) } != 0 {
            unsafe {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

/// Scope guard for changes that must not affect modified state, notifications,
/// selection, scrolling, or undo/redo. TOM ranges do not move the selection.
struct Transient {
    hwnd: HWND,
    document: ITextDocument,
    events: isize,
    modified: isize,
    frozen: bool,
    read_only: bool,
}

impl Transient {
    fn new(hwnd: HWND, document: &ITextDocument) -> Result<Self> {
        let read_only = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } & ES_READONLY as isize != 0;
        // RichEdit denies even temporary TOM formatting while read-only is set.
        if read_only {
            send(hwnd, EM_SETREADONLY, 0, 0);
        }
        if let Err(error) = unsafe { document.Undo(tomSuspend.0) } {
            if read_only {
                send(hwnd, EM_SETREADONLY, 1, 0);
            }
            return Err(error.into());
        }
        let events = send(hwnd, EM_GETEVENTMASK, 0, 0);
        let modified = send(hwnd, EM_GETMODIFY, 0, 0);
        send(hwnd, EM_SETEVENTMASK, 0, 0);
        let frozen = unsafe { document.Freeze().is_ok() };
        Ok(Self {
            hwnd,
            document: document.clone(),
            events,
            modified,
            frozen,
            read_only,
        })
    }
}

impl Drop for Transient {
    fn drop(&mut self) {
        send(self.hwnd, EM_SETMODIFY, self.modified as usize, 0);
        unsafe {
            if self.frozen {
                let _ = self.document.Unfreeze();
            }
            let _ = self.document.Undo(tomResume.0);
        }
        send(self.hwnd, EM_SETEVENTMASK, 0, self.events);
        if self.read_only {
            send(self.hwnd, EM_SETREADONLY, 1, 0);
        }
    }
}

fn send(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(hwnd, message, wparam, lparam) }
}

unsafe fn reset_format(range: &ITextRange) -> Result<()> {
    unsafe {
        // Reset detached objects to engine defaults, not the previous RTF
        // document's potentially colored/bold/large default style.
        let font = range.GetFont()?.GetDuplicate()?;
        font.Reset(tomDefault)?;
        font.SetName(&BSTR::from("Segoe UI"))?;
        font.SetSize(13.0)?;
        range.SetFont(&font)?;
        let para = range.GetPara()?.GetDuplicate()?;
        para.Reset(tomDefault.0)?;
        range.SetPara(&para)?;
    }
    Ok(())
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}
fn valid_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale.clamp(0.5, 4.0)
    } else {
        1.0
    }
}
fn utf16_byte(text: &str, position: usize) -> usize {
    let mut offset = 0;
    for (byte, ch) in text.char_indices() {
        if offset >= position {
            return byte;
        }
        offset += ch.len_utf16();
    }
    text.len()
}

struct Input<'a> {
    bytes: &'a [u8],
    position: usize,
}

unsafe extern "system" fn read_stream(
    cookie: usize,
    buffer: *mut u8,
    count: i32,
    copied: *mut i32,
) -> u32 {
    if cookie == 0 || buffer.is_null() || copied.is_null() || count < 0 {
        return 1;
    }
    unsafe {
        let input = &mut *(cookie as *mut Input<'_>);
        let size = (count as usize).min(input.bytes.len() - input.position);
        std::ptr::copy_nonoverlapping(input.bytes.as_ptr().add(input.position), buffer, size);
        input.position += size;
        *copied = size as i32;
    }
    0
}

unsafe extern "system" fn write_stream(
    cookie: usize,
    buffer: *mut u8,
    count: i32,
    copied: *mut i32,
) -> u32 {
    if cookie == 0 || buffer.is_null() || copied.is_null() || count < 0 {
        return 1;
    }
    unsafe {
        let bytes = &mut *(cookie as *mut Vec<u8>);
        if bytes.try_reserve(count as usize).is_err() {
            *copied = 0;
            return 1;
        }
        bytes.extend_from_slice(std::slice::from_raw_parts(buffer, count as usize));
        *copied = count;
    }
    0
}

fn append_range(
    ranges: &mut BTreeMap<String, Vec<(usize, usize)>>,
    tag: &str,
    start: usize,
    end: usize,
) {
    let runs = ranges.entry(tag.into()).or_default();
    if let Some(last) = runs.last_mut().filter(|last| last.1 == start) {
        last.1 = end;
    } else {
        runs.push((start, end));
    }
}

fn tk_positions(text: &str) -> Vec<(usize, usize)> {
    let mut result = Vec::with_capacity(text.encode_utf16().count() + 1);
    let (mut line, mut column) = (1, 0);
    for ch in text.chars() {
        for _ in 0..ch.len_utf16() {
            result.push((line, column));
        }
        if ch == '\n' {
            line += 1;
            column = 0;
        } else {
            column += 1;
        }
    }
    result.push((line, column));
    result
}

fn list_prefix(line: &str) -> Option<(usize, bool)> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let leading = line.len() - trimmed.len();
    let marker_end = if trimmed.starts_with(['\u{2022}', '*', '-']) {
        trimmed.chars().next()?.len_utf8()
    } else {
        let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || !trimmed[digits..].starts_with(['.', ')']) {
            return None;
        }
        digits + 1
    };
    let suffix = &trimmed[marker_end..];
    if !suffix.starts_with([' ', '\t']) {
        return None;
    }
    let spaces = suffix.len() - suffix.trim_start_matches([' ', '\t']).len();
    let bytes = leading + marker_end + spaces;
    Some((
        line[..bytes].encode_utf16().count(),
        trimmed.as_bytes()[0].is_ascii_digit(),
    ))
}

fn adjust_position(position: usize, start: usize, old: usize, new: usize) -> usize {
    if position < start {
        position
    } else if position <= start + old {
        start + new
    } else {
        position - old + new
    }
}

/// Scale only RTF font-size control words, not escaped literal text or binary
/// payload. Only legacy WinUI imports need this normalization.
fn scale_rtf(rtf: &str, ratio: f64) -> String {
    if (ratio - 1.0).abs() < f64::EPSILON {
        return rtf.to_owned();
    }
    let bytes = rtf.as_bytes();
    let mut output = String::with_capacity(rtf.len());
    let (mut cursor, mut copied) = (0, 0);
    while cursor < bytes.len() {
        if bytes[cursor] != b'\\' {
            cursor += 1;
            continue;
        }
        let slash = cursor;
        cursor += 1;
        if cursor == bytes.len() {
            break;
        }
        if !bytes[cursor].is_ascii_alphabetic() {
            cursor += 1;
            if bytes[cursor - 1] == b'\'' {
                cursor = (cursor + 2).min(bytes.len());
            }
            continue;
        }
        let word = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_alphabetic() {
            cursor += 1;
        }
        let name = &rtf[word..cursor];
        let number = cursor;
        if cursor < bytes.len() && bytes[cursor] == b'-' {
            cursor += 1;
        }
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if let Ok(value) = rtf[number..cursor].parse::<i64>() {
            if matches!(name, "fs" | "afs") && value > 0 {
                output.push_str(&rtf[copied..slash]);
                output.push('\\');
                output.push_str(name);
                output.push_str(
                    &((value as f64 * ratio).round().clamp(1.0, i32::MAX as f64) as i32)
                        .to_string(),
                );
                copied = cursor;
            } else if name == "bin" && value > 0 {
                if bytes.get(cursor) == Some(&b' ') {
                    cursor += 1;
                }
                cursor = cursor.saturating_add(value as usize).min(bytes.len());
                // RTF is stored as UTF8 in JSON; never slice a scalar midway.
                while cursor < bytes.len() && !rtf.is_char_boundary(cursor) {
                    cursor += 1;
                }
            }
        }
    }
    output.push_str(&rtf[copied..]);
    output
}

/// Hidden-window smoke test for the native application's `--verify` path.
/// Call on an OLE-initialized STA thread; no message loop or visible window is
/// needed. This also runs as a focused unit test when this module is included.
pub fn verify() -> Result<()> {
    struct Parent(HWND);
    impl Drop for Parent {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }
    let parent = Parent(unsafe {
        CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide("").as_ptr(),
            windows_sys::Win32::UI::WindowsAndMessaging::WS_POPUP,
            0,
            0,
            640,
            480,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    });
    ensure!(!parent.0.is_null(), "Cannot create verification window");
    let mut editor = Editor::new(parent.0, 901)?;
    let text = "مرحبا \u{1f600} world.\nSecond line.\nCafé 中文 עברית.\n";
    let mut draft = Draft {
        text: text.into(),
        ..Default::default()
    };
    draft
        .tags
        .insert("bold".into(), vec!["1.0".into(), "1.5".into()]);
    draft
        .tags
        .insert("h2".into(), vec!["2.0".into(), "2.12".into()]);
    editor.load(&draft)?;
    ensure!(
        editor.text() == text,
        "Unicode/newline import mismatch: {:?}",
        editor.text()
    );
    unsafe {
        editor.range(0, 5)?.GetFont()?.SetForeColor(0x0000_0080)?;
        editor.range(0, 3)?.GetFont()?.SetBackColor(0x00aa_ffaa)?;
        editor.range(9, 14)?.GetFont()?.SetSize(11.5)?;
    }
    let before_theme = editor.export()?.rtf;
    editor.set_theme(true);
    ensure!(
        editor.export()?.rtf == before_theme,
        "Theme was persisted in RTF"
    );
    unsafe {
        ensure!(
            editor.range(0, 5)?.GetFont()?.GetForeColor()? == 0x0000_0080,
            "Theme erased explicit color"
        );
        let foreground = editor.range(9, 14)?.GetFont()?.GetForeColor()?;
        ensure!(
            foreground == tomAutoColor.0,
            "Theme changed automatic document color: {foreground:#x}"
        );
    }
    #[cfg(test)]
    tests::verify_dark_rendering(&editor)?;
    editor.set_scale(1.5);
    let saved = editor.draft()?;
    let sentences = crate::text::parse_draft(text);
    let before = saved.rtf.clone();
    send(editor.hwnd, EM_SETREADONLY, 1, 0);
    editor
        .highlight_inner(&sentences[0], 0, false, true, true)
        .context("Read-only read-along highlighting")?;
    ensure!(
        unsafe { GetWindowLongPtrW(editor.hwnd, GWL_STYLE) } & ES_READONLY as isize != 0,
        "Highlighting left the read-along editable"
    );
    editor.clear_highlight();
    send(editor.hwnd, EM_SETREADONLY, 0, 0);
    editor.highlight(&sentences[0], 0, false, true, true);
    editor.highlight(&sentences[0], 1, false, true, true);
    ensure!(
        editor.export()?.rtf == before,
        "Native RTF includes temporary highlighting"
    );
    ensure!(editor.selection() == (0, 0), "Highlight moved selection");
    let highlighted_save = editor.draft()?;
    ensure!(
        highlighted_save.rtf == before,
        "Speech highlighting leaked into RTF"
    );
    editor.clear_highlight();
    unsafe {
        ensure!(
            editor.range(0, 3)?.GetFont()?.GetBackColor()? == 0x00aa_ffaa,
            "Highlight erased user background"
        );
    }
    #[cfg(test)]
    tests::verify_dark_rendering(&editor)?;
    editor.load(&saved)?;
    ensure!(editor.text() == text, "RTF Unicode round-trip failed");
    ensure!(
        editor.draft()?.tags == saved.tags,
        "RTF formatting round-trip failed"
    );
    editor.set_selection(0, 5);
    editor.format(Format::Italic)?;
    let italic = editor.draft()?;
    ensure!(
        italic.tags.contains_key("italic"),
        "Italic formatting failed"
    );
    editor.highlight(&sentences[0], 1, false, true, true);
    editor.draft()?;
    editor.clear_highlight();
    send(editor.hwnd, windows_sys::Win32::UI::Controls::EM_UNDO, 0, 0);
    ensure!(
        !editor.draft()?.tags.contains_key("italic"),
        "Speech broke native undo"
    );
    editor.highlight(&sentences[0], 2, false, false, true);
    editor.clear_highlight();
    send(editor.hwnd, EM_REDO, 0, 0);
    ensure!(
        editor.draft()?.tags.contains_key("italic"),
        "Speech broke native redo"
    );
    editor.set_selection(0, 0);
    editor.format(Format::Bullet)?;
    ensure!(
        editor.text().starts_with("\u{2022} "),
        "Bullet formatting failed"
    );
    editor.format(Format::Bullet)?;
    ensure!(editor.text() == text, "Bullet toggle did not preserve text");
    editor.set_scale(0.5);
    let zoomed = editor.draft()?;
    editor.load(&zoomed)?;
    unsafe {
        ensure!(
            (editor.range(9, 14)?.GetFont()?.GetSize()? - 11.5).abs() < 0.01,
            "Zoom save/load rounded an existing font size"
        );
    }
    editor.load(&Draft {
        text: "Heading\nNormal".into(),
        rtf: Some(
            r"{\rtf1\ansi\deff0{\fonttbl{\f0 Segoe UI;}}\f0\fs54\b Heading\par\fs39\b0 Normal\par}"
                .into(),
        ),
        native_font_scale: 1.5,
        ..Default::default()
    })?;
    ensure!(
        editor.text() == "Heading\nNormal",
        "Legacy RTF surplus newline was not removed"
    );
    unsafe {
        ensure!(
            editor.range(0, 7)?.GetFont()?.GetSize()? == 18.0,
            "Legacy heading scale mismatch"
        );
        ensure!(
            editor.range(8, 14)?.GetFont()?.GetSize()? == 13.0,
            "Legacy normal scale mismatch"
        );
    }
    editor.load(&Draft {
        text: "One.\nTwo.".into(),
        ..Default::default()
    })?;
    editor.set_selection(0, editor.len());
    editor.format(Format::Numbered)?;
    ensure!(
        editor.text() == "1. One.\n2. Two.",
        "Multiline numbering failed"
    );
    let numbered = editor.draft()?;
    ensure!(
        numbered.tags.contains_key("bullet"),
        "List indentation was not exported to Tk"
    );
    editor.set_selection(editor.len(), editor.len());
    ensure!(editor.continue_list()?, "Numbered Enter not handled");
    ensure!(
        editor.text().ends_with("\n3. "),
        "Numbered continuation failed"
    );
    ensure!(editor.continue_list()?, "Empty numbered item not handled");
    ensure!(
        editor.text().ends_with("Two.\n"),
        "Empty numbered item was not terminated"
    );
    editor.import_rtf(b"{\\rtf1\\ansi\\ansicpg1252 Caf\xe9 \\b d\xe9j\xe0\\b0.}")?;
    let imported = editor.draft()?;
    ensure!(
        imported.text == "Caf\u{e9} d\u{e9}j\u{e0}.",
        "ANSI RTF text was corrupted"
    );
    ensure!(
        imported.tags.contains_key("bold"),
        "RTF import lost formatting"
    );
    editor.load(&imported)?;
    ensure!(
        editor.text() == imported.text,
        "Imported RTF failed draft round trip"
    );
    #[cfg(test)]
    {
        editor.set_scale(1.0);
        editor.import_rtf(br"{\rtf1\ansi{\colortbl;\red0\green0\blue0;\red255\green255\blue255;}\cf1\b First sentence.\b0\par\cf2\i Second sentence.\i0}")?;
        let original = editor.export()?.rtf;
        editor.use_reader_colors()?;
        let sentences = crate::text::parse_draft(&editor.text());
        for dark in [true, false] {
            editor.set_theme(dark);
            tests::verify_reader_rendering(&editor, dark)?;
            editor.highlight_inner(&sentences[0], 0, false, true, true)?;
            editor.highlight_inner(&sentences[1], 0, false, true, true)?;
            editor.clear_highlight_inner()?;
            tests::verify_reader_rendering(&editor, dark)?;
            ensure!(
                editor.export()?.rtf == original,
                "Reader colors changed copied formatting"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn verify_dark_rendering(editor: &Editor) -> Result<()> {
        let data = render_pixels(editor)?;
        let light = data
            .iter()
            .filter(|c| (**c & 0x00ffffff) == 0x00ededed)
            .count();
        let original_background = data
            .iter()
            .filter(|c| (**c & 0x00ffffff) == 0x00aaffaa)
            .count();
        ensure!(light > 0, "No themed foreground pixels");
        ensure!(
            original_background > 0,
            "Temporary formatting hid original background"
        );
        Ok(())
    }

    pub(super) fn verify_reader_rendering(editor: &Editor, dark: bool) -> Result<()> {
        let data = render_pixels(editor)?;
        let foreground = if dark { 0x00ededed } else { 0x00181818 };
        let text = editor.text();
        let mut second = POINT::default();
        send(
            editor.hwnd,
            windows_sys::Win32::UI::Controls::EM_POSFROMCHAR,
            &mut second as *mut POINT as usize,
            (text.find('\n').unwrap() + 1) as isize,
        );
        ensure!(second.y > 0, "Reader fixture must contain two lines");
        let split = second.y as usize;
        for (start, end) in [(0, split), (split, (split + 50).min(480))] {
            let count = data[start * 640..end * 640]
                .iter()
                .filter(|pixel| (**pixel & 0xffffff) == foreground)
                .count();
            ensure!(
                count > 0,
                "Copied paragraph invisible (dark={dark}, rows={start}..{end})"
            );
        }
        Ok(())
    }

    fn render_pixels(editor: &Editor) -> Result<Vec<u32>> {
        use windows_sys::Win32::Graphics::Gdi::*;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MoveWindow, PRF_CLIENT, PRF_ERASEBKGND, SW_SHOW, ShowWindow, WM_PRINTCLIENT,
        };
        unsafe {
            MoveWindow(editor.hwnd, 0, 0, 640, 480, 0);
            ShowWindow(editor.hwnd, SW_SHOW);
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = 640;
            info.bmiHeader.biHeight = -480;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let mut pixels = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                dc,
                &info,
                DIB_RGB_COLORS,
                &mut pixels,
                std::ptr::null_mut(),
                0,
            );
            ensure!(!bitmap.is_null(), "Cannot render editor test");
            let old = SelectObject(dc, bitmap);
            send(
                editor.hwnd,
                WM_PRINTCLIENT,
                dc as usize,
                (PRF_CLIENT | PRF_ERASEBKGND) as isize,
            );
            let data = std::slice::from_raw_parts(pixels.cast::<u32>(), 640 * 480);
            let data = data.to_vec();
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            Ok(data)
        }
    }

    #[test]
    fn rtf_scaling_does_not_change_escaped_text_or_binary() {
        let rtf = r"{\rtf1\fs26\afs30 literal \\fs26 \'5cfs26 \bin5 \fs99\fs36}";
        assert_eq!(
            scale_rtf(rtf, 2.0),
            r"{\rtf1\fs52\afs60 literal \\fs26 \'5cfs26 \bin5 \fs99\fs72}"
        );
        assert_eq!(scale_rtf(&scale_rtf(rtf, 1.5), 1.0 / 1.5), rtf);
    }

    #[test]
    fn unicode_tags_and_list_prefixes_use_utf16() {
        assert_eq!(
            tk_positions("ا\u{1f600}\nx"),
            vec![(1, 0), (1, 1), (1, 1), (1, 2), (2, 0), (2, 1)]
        );
        assert_eq!(list_prefix("  \u{2022} مرحبا"), Some((4, false)));
        assert_eq!(list_prefix("12. item"), Some((4, true)));
        assert_eq!(list_prefix("123) item"), Some((5, true)));
        assert_eq!(list_prefix("word."), None);
    }

    #[test]
    fn native_editor_round_trip() -> Result<()> {
        use windows_sys::Win32::System::Ole::{OleInitialize, OleUninitialize};
        let status = unsafe { OleInitialize(std::ptr::null()) };
        ensure!(status >= 0, "OleInitialize failed: {status:#x}");
        let result = verify();
        unsafe {
            OleUninitialize();
        }
        result
    }
}
