use super::*;
use anyhow::ensure;
use std::sync::OnceLock;

const TEXT: i32 = 1;
const HELP: i32 = 2;
const PREVIOUS: i32 = 3;
const PAUSE: i32 = 4;
const NEXT: i32 = 5;
const SPEED: i32 = 6;
const SPEED_LABEL: i32 = 7;
pub(super) const STOP: u32 = WM_APP + 41;
pub(super) const CONTROL: u32 = WM_APP + 42;
pub(super) const RATE: u32 = WM_APP + 43;

fn sentence_target(locations: &[(usize, usize)], word: usize, delta: i32) -> Option<usize> {
    let sentence = locations.get(word)?.0 as i64;
    let target = (sentence + delta as i64).max(0) as usize;
    locations
        .iter()
        .position(|&(sentence, _)| sentence == target)
}

pub(super) struct ReadAlong {
    pub hwnd: HWND,
    editor: Editor,
    sentences: Vec<Sentence>,
    locations: Vec<(usize, usize)>,
    active: Option<usize>,
}

impl ReadAlong {
    pub fn new(
        owner: HWND,
        font: HFONT,
        dark: bool,
        value: &str,
        rtf: Option<&[u8]>,
        speed: f64,
    ) -> Result<Self> {
        static CLASS: OnceLock<u16> = OnceLock::new();
        let name = wide("SpeakaloudRustReadAlong");
        let atom = *CLASS.get_or_init(|| unsafe {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: GetModuleHandleW(std::ptr::null()),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                lpszClassName: name.as_ptr(),
                ..Default::default()
            })
        });
        ensure!(atom != 0, "Cannot register the read-along window");
        let hwnd = unsafe {
            let monitor = MonitorFromWindow(std::ptr::null_mut(), MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            ensure!(
                GetMonitorInfoW(monitor, &mut info) != 0,
                "Cannot find the primary screen"
            );
            let work = info.rcWork;
            let scale = GetDpiForSystem().max(96) as f64 / 96.0;
            let width = ((780.0 * scale) as i32).min(work.right - work.left);
            let height = ((420.0 * scale) as i32).min(work.bottom - work.top);
            CreateWindowExW(
                WS_EX_TOPMOST,
                name.as_ptr(),
                wide("KeySpeak - Preparing selected text").as_ptr(),
                WS_OVERLAPPEDWINDOW & !WS_MINIMIZEBOX | WS_CLIPCHILDREN,
                work.left + (work.right - work.left - width) / 2,
                work.top + (work.bottom - work.top - height) / 2,
                width,
                height,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                owner.cast(),
            )
        };
        ensure!(!hwnd.is_null(), "Cannot create the read-along window");
        let result = (|| -> Result<Self> {
            let mut editor = Editor::new(hwnd, TEXT)?;
            if rtf.is_none_or(|rtf| editor.import_rtf(rtf).is_err()) {
                editor.load(&Draft {
                    text: value.into(),
                    ..Default::default()
                })?;
            }
            let value = editor.text();
            editor.set_scale(1.3);
            editor.set_theme(dark);
            editor.use_reader_colors()?;
            unsafe {
                SendMessageW(editor.hwnd, EM_SETREADONLY, 1, 0);
                ShowWindow(editor.hwnd, SW_SHOWNOACTIVATE);
            }
            child(
                hwnd,
                "STATIC",
                "Space pauses/resumes; Left/Right changes sentences. Close to stop.",
                HELP,
                0,
                font,
            )?;
            for (id, name) in [
                (PREVIOUS, "Previous"),
                (PAUSE, "Preparing..."),
                (NEXT, "Next"),
            ] {
                let control = button(hwnd, name, id, font)?;
                unsafe {
                    SetWindowTheme(
                        control,
                        wide(if dark {
                            "DarkMode_Explorer"
                        } else {
                            "Explorer"
                        })
                        .as_ptr(),
                        std::ptr::null(),
                    );
                }
            }
            enable(unsafe { GetDlgItem(hwnd, PAUSE) }, false);
            fluent::primary(unsafe { GetDlgItem(hwnd, PAUSE) });
            let slider = child(
                hwnd,
                "msctls_trackbar32",
                "",
                SPEED,
                WS_TABSTOP | TBS_NOTICKS,
                font,
            )?;
            unsafe {
                SendMessageW(slider, TBM_SETRANGEMIN, 0, 5);
                SendMessageW(slider, TBM_SETRANGEMAX, 0, 30);
            }
            label(hwnd, &format!("{speed:.1}x"), SPEED_LABEL, font)?;
            let sentences = text::parse_draft(&value);
            let locations = sentences
                .iter()
                .enumerate()
                .flat_map(|(sentence, value)| {
                    (0..value.words.len()).map(move |word| (sentence, word))
                })
                .collect();
            Ok(Self {
                hwnd,
                editor,
                sentences,
                locations,
                active: None,
            })
        })();
        let mut window = match result {
            Ok(window) => window,
            Err(error) => {
                unsafe { DestroyWindow(hwnd) };
                return Err(error);
            }
        };
        dark_title(hwnd, dark);
        layout(hwnd);
        window.set_speed(speed);
        window.highlight(0);
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(window.editor.hwnd);
        }
        Ok(window)
    }

    pub fn words(&self) -> Vec<ReadingWord> {
        self.sentences
            .iter()
            .flat_map(|s| s.words.clone())
            .collect()
    }

    pub fn ready(&self) {
        set_text(self.hwnd, "KeySpeak - Reading selected text");
    }

    pub fn set_speed(&self, speed: f64) {
        unsafe {
            SendMessageW(
                GetDlgItem(self.hwnd, SPEED),
                TBM_SETPOS,
                1,
                (speed * 10.0).round() as isize,
            );
            set_text(
                GetDlgItem(self.hwnd, SPEED_LABEL),
                &format!("Speed: {speed:.1}x"),
            );
        }
    }

    pub fn set_theme(&mut self, dark: bool) {
        self.editor.set_theme(dark);
        dark_title(self.hwnd, dark);
        unsafe {
            RedrawWindow(
                self.hwnd,
                std::ptr::null(),
                std::ptr::null_mut(),
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
            );
        }
    }

    pub fn active_word(&self) -> usize {
        self.active.unwrap_or(0)
    }

    pub fn sentence_word(&self, delta: i32) -> Option<usize> {
        sentence_target(&self.locations, self.active_word(), delta)
    }

    pub fn set_state(&self, preparing: bool, paused: bool) {
        let label = if preparing {
            "Preparing..."
        } else if paused {
            "Resume"
        } else {
            "Pause"
        };
        unsafe {
            set_text(GetDlgItem(self.hwnd, PAUSE), label);
            enable(GetDlgItem(self.hwnd, PAUSE), !preparing);
        }
        set_text(
            self.hwnd,
            if preparing {
                "KeySpeak - Preparing selected text"
            } else if paused {
                "KeySpeak - Paused selected text"
            } else {
                "KeySpeak - Reading selected text"
            },
        );
    }

    pub fn pre_translate(&self, msg: &MSG) -> bool {
        unsafe {
            if (msg.hwnd != self.hwnd && IsChild(self.hwnd, msg.hwnd) == 0)
                || msg.message != WM_KEYDOWN
                || control()
                || shift()
                || GetKeyState(VK_MENU as i32) < 0
            {
                return false;
            }
            let id = match msg.wParam as u16 {
                VK_SPACE => PAUSE,
                VK_LEFT | VK_RIGHT if msg.hwnd == GetDlgItem(self.hwnd, SPEED) => return false,
                VK_LEFT => PREVIOUS,
                VK_RIGHT => NEXT,
                _ => return false,
            };
            if id != PAUSE || msg.lParam & (1 << 30) == 0 {
                PostMessageW(self.hwnd, WM_COMMAND, id as usize, 0);
            }
            true
        }
    }

    pub fn highlight(&mut self, index: usize) {
        if self.active == Some(index) {
            return;
        }
        if let Some(&(sentence, word)) = self.locations.get(index) {
            self.editor
                .highlight(&self.sentences[sentence], word, true, true, true);
            self.active = Some(index);
            unsafe {
                enable(GetDlgItem(self.hwnd, PREVIOUS), true);
                enable(GetDlgItem(self.hwnd, NEXT), self.sentence_word(1).is_some());
            }
        }
    }
}

impl Drop for ReadAlong {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.hwnd) };
    }
}

fn layout(hwnd: HWND) {
    let bounds = client(hwnd);
    let padding = (12 * unsafe { GetDpiForWindow(hwnd) }.max(96) / 96) as i32;
    unsafe {
        pos(
            GetDlgItem(hwnd, TEXT),
            padding,
            padding,
            bounds.right - 2 * padding,
            (bounds.bottom - 13 * padding).max(1),
        );
        pos(
            GetDlgItem(hwnd, HELP),
            padding,
            bounds.bottom - 3 * padding,
            bounds.right - 2 * padding,
            3 * padding,
        );
        let width = (bounds.right - 4 * padding) / 3;
        for (index, id) in [PREVIOUS, PAUSE, NEXT].into_iter().enumerate() {
            pos(
                GetDlgItem(hwnd, id),
                padding + index as i32 * (width + padding),
                bounds.bottom - 11 * padding,
                width,
                3 * padding,
            );
        }
        pos(
            GetDlgItem(hwnd, SPEED),
            padding,
            bounds.bottom - 7 * padding,
            (bounds.right - 11 * padding).max(1),
            3 * padding,
        );
        pos(
            GetDlgItem(hwnd, SPEED_LABEL),
            bounds.right - 9 * padding,
            bounds.bottom - 7 * padding,
            8 * padding,
            3 * padding,
        );
        RedrawWindow(
            hwnd,
            std::ptr::null(),
            std::ptr::null_mut(),
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
        );
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    unsafe {
        if let Some(color) = control_color(hwnd, message, wparam, lparam) {
            return color;
        }
        match message {
            WM_NCCREATE => {
                let cs = &*(lparam as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
            WM_SIZE => {
                layout(hwnd);
                return 0;
            }
            WM_DPICHANGED => {
                let bounds = &*(lparam as *const RECT);
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    bounds.left,
                    bounds.top,
                    bounds.right - bounds.left,
                    bounds.bottom - bounds.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                return 0;
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(lparam as *mut MINMAXINFO);
                let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                info.ptMinTrackSize = POINT {
                    x: 400 * dpi / 96,
                    y: 300 * dpi / 96,
                };
                return 0;
            }
            WM_CLOSE => {
                PostMessageW(
                    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND,
                    STOP,
                    0,
                    hwnd as isize,
                );
                return 0;
            }
            WM_COMMAND => {
                let action = match (wparam & 0xffff) as i32 {
                    PREVIOUS => PREV_SENTENCE,
                    PAUSE if IsWindowEnabled(GetDlgItem(hwnd, PAUSE)) != 0 => PLAY,
                    NEXT if IsWindowEnabled(GetDlgItem(hwnd, NEXT)) != 0 => NEXT_SENTENCE,
                    _ => return 0,
                };
                PostMessageW(
                    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND,
                    CONTROL,
                    action as usize,
                    hwnd as isize,
                );
                return 0;
            }
            WM_HSCROLL if lparam as HWND == GetDlgItem(hwnd, SPEED) => {
                PostMessageW(
                    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND,
                    RATE,
                    track_position(GetDlgItem(hwnd, SPEED)) as usize,
                    hwnd as isize,
                );
                return 0;
            }
            _ => {}
        }

        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentence_navigation_uses_sentence_starts_and_stays_within_selection() {
        let locations = [(0, 0), (0, 1), (1, 0), (1, 1), (1, 2), (2, 0)];
        assert_eq!(sentence_target(&locations, 1, 1), Some(2));
        assert_eq!(sentence_target(&locations, 4, -1), Some(0));
        assert_eq!(sentence_target(&locations, 0, -1), Some(0));
        assert_eq!(sentence_target(&locations, 2, 0), Some(2));
        assert_eq!(sentence_target(&locations, 5, 1), None);
        assert_eq!(sentence_target(&[], 0, 1), None);
    }
}
