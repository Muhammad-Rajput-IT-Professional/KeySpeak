mod canvas;
mod common;
mod dialogs;
pub mod editor;
mod fluent;
mod instance;
mod playback;
mod read_along;
mod startup;
mod tray;

use crate::{
    models::*,
    pdf::{PageImage, PageSize},
    player::Player,
    state::State,
    text, voices,
    worker::{self, Event, PdfJob, PdfWorker, SpeechJob, SpeechWorker},
};
use anyhow::{Context, Result};
use common::*;
use editor::{Editor, Format};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};

const LIBRARY: i32 = 100;
const MODE: i32 = 101;
const OPEN: i32 = 102;
const VOICES: i32 = 103;
const RULES: i32 = 104;
const THEME: i32 = 105;
const OPTIONS: i32 = 106;
const CLOSE_PDF: i32 = 107;
const PREV_PAGE: i32 = 110;
const PAGE: i32 = 111;
const TOTAL: i32 = 112;
const NEXT_PAGE: i32 = 113;
const ZOOM_OUT: i32 = 114;
const FIT: i32 = 115;
const ZOOM_IN: i32 = 116;
const VIEW: i32 = 117;
const ZOOM_LABEL: i32 = 118;
const BOOKS: i32 = 120;
const CONTENTS: i32 = 121;
const BOOKMARK: i32 = 122;
const CACHE: i32 = 123;
const TITLE: i32 = 124;
const CONTENTS_TITLE: i32 = 125;
const SPLITTER: i32 = 126;
const PREV_SENTENCE: i32 = 130;
const PLAY: i32 = 131;
const NEXT_SENTENCE: i32 = 132;
const SPEED: i32 = 134;
const SPEED_LABEL: i32 = 136;
const VOICE_LABEL: i32 = 176;
const STATUS: i32 = 137;
const EDITOR: i32 = 140;
const NOTE_STATUS: i32 = 141;
const BOLD: i32 = 150;
const ITALIC: i32 = 151;
const UNDERLINE: i32 = 152;
const H1: i32 = 153;
const H2: i32 = 154;
const NORMAL: i32 = 155;
const BULLET: i32 = 156;
const NUMBERED: i32 = 157;
const CLEAR_FORMAT: i32 = 158;
const NOTE_IMPORT: i32 = 159;
const NOTE_EXPORT: i32 = 160;
const NOTE_CLEAR: i32 = 161;
const NOTE_CURSOR: i32 = 162;
const NOTE_SMALLER: i32 = 163;
const NOTE_LARGER: i32 = 164;
const MENU: i32 = 170;
const PAGE_GROUP: i32 = 171;
const PDF_MODE: i32 = 172;
const NOTE_MODE: i32 = 173;
const SINGLE_PAGE: i32 = 174;
const CONTINUOUS_PAGES: i32 = 175;
const EXIT_APP: i32 = 177;
const SHOW_APP: i32 = 178;
const TIMER_PLAY: usize = 1;
const TIMER_DRAFT: usize = 2;
const TIMER_RENDER: usize = 3;
const TIMER_SPEED: usize = 4;
const TIMER_IDLE: usize = 5;
const FOOTER_RESIZE: u32 = WM_APP + 71;

thread_local! {
    static PALETTE: Cell<(bool, usize)> = const { Cell::new((false, 0)) };
}

fn control_color(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> Option<isize> {
    if message == WM_DRAWITEM {
        let item = unsafe { &*(lparam as *const DRAWITEMSTRUCT) };
        if item.CtlType == ODT_LISTBOX || item.CtlType == ODT_COMBOBOX {
            fluent::draw_list(item);
            return Some(1);
        }
    }
    if message == WM_MEASUREITEM {
        let item = unsafe { &mut *(lparam as *mut MEASUREITEMSTRUCT) };
        if item.CtlType == ODT_LISTBOX || item.CtlType == ODT_COMBOBOX {
            item.itemHeight = 32 * unsafe { GetDpiForWindow(hwnd) }.max(96) / 96;
            return Some(1);
        }
    }
    if !matches!(
        message,
        WM_ERASEBKGND | WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN
    ) {
        return None;
    }
    PALETTE.with(|palette| {
        let (_, brush) = palette.get();
        if brush == 0 {
            return None;
        }
        unsafe {
            if message == WM_ERASEBKGND {
                fluent::erase(hwnd, wparam as HDC);
                return Some(1);
            }
            let colors = fluent::colors();
            let child = lparam as HWND;
            let background = if matches!(message, WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX) {
                colors.surface
            } else {
                fluent::background(child)
            };
            let foreground = if IsWindowEnabled(child) == 0 {
                colors.disabled
            } else if matches!(GetDlgCtrlID(child), SPEED_LABEL | VOICE_LABEL) {
                colors.muted
            } else {
                colors.text
            };
            if message == WM_CTLCOLORSTATIC && background == colors.chrome {
                fluent::child_background(child, wparam as HDC);
                SetBkMode(wparam as HDC, TRANSPARENT as i32);
                SetTextColor(wparam as HDC, foreground);
                return Some(GetStockObject(HOLLOW_BRUSH) as isize);
            }
            SetTextColor(wparam as HDC, foreground);
            SetBkColor(wparam as HDC, background);
            SetDCBrushColor(wparam as HDC, background);
            Some(GetStockObject(DC_BRUSH) as isize)
        }
    })
}

fn dark_title(hwnd: HWND, dark: bool) {
    fluent::chrome(hwnd, dark);
}

struct Surface {
    image: PageImage,
    content: Arc<PageContent>,
}

#[derive(Clone, Copy)]
struct Layout {
    index: usize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

struct App {
    state: State,
    hwnd: HWND,
    canvas: HWND,
    controls: BTreeMap<i32, HWND>,
    font: HFONT,
    strong_font: HFONT,
    fonts: BTreeMap<u32, (HFONT, HFONT)>,
    brush: HBRUSH,
    scale: f64,
    dark: bool,
    sidebar: bool,
    sidebar_width: i32,
    footer_text_height: i32,
    notepad: bool,
    editor: Option<Editor>,
    receiver: Option<Receiver<Event>>,
    pdf: Option<PdfWorker>,
    speech: Option<SpeechWorker>,
    events_sender: Option<worker::Events>,
    speech_pages: BTreeMap<usize, Arc<PageContent>>,
    prefetch_context: Option<String>,
    spoken_indices: Vec<usize>,
    external_queue: VecDeque<String>,
    external_reading: bool,
    read_along: Option<read_along::ReadAlong>,
    selection_pending: bool,
    hotkey_id: i32,
    hotkey: Option<crate::selection::Shortcut>,
    dialog: HWND,
    doc: Option<String>,
    sizes: Vec<PageSize>,
    contents: Vec<TocEntry>,
    library_ids: Vec<String>,
    toc_entries: Vec<TocEntry>,
    page: usize,
    sentence: usize,
    start_word: usize,
    active_word: Option<usize>,
    sentences: Vec<Sentence>,
    saved_pdf_sentence: usize,
    saved_note_sentence: usize,
    zoom: f64,
    fit: bool,
    continuous: bool,
    scroll_x: i32,
    scroll_y: i32,
    layouts: Vec<Layout>,
    surfaces: BTreeMap<usize, Surface>,
    requested: HashSet<usize>,
    generation: u64,
    revision: u64,
    playing: bool,
    paused: bool,
    synthesizing: bool,
    sequence: u64,
    cancel: Arc<AtomicBool>,
    player: Option<Player>,
    clip: Option<AudioClip>,
    timings: Vec<WordTiming>,
    spoken_words: Vec<ReadingWord>,
    pending_play: Option<(usize, usize)>,
    voices: Vec<Voice>,
    installed: HashSet<String>,
    voice: Voice,
    speed: f64,
    preview_speed: f64,
    stop_at: Option<Instant>,
    draft_dirty: bool,
    closing: bool,
    tray: Option<tray::Tray>,
    taskbar_created: u32,
    start_hidden: bool,
    deferred_open: Option<PathBuf>,
    instance: Option<instance::Instance>,
}

fn active_contents(entries: &[TocEntry], page: usize) -> Option<usize> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.bookmark_id.is_none() && entry.page <= page)
        .max_by_key(|(index, entry)| (entry.page, entry.level, *index))
        .map(|(index, _)| index)
        .or_else(|| {
            entries
                .iter()
                .position(|entry| entry.page == page && entry.bookmark_id.is_some())
        })
}

impl App {
    fn new() -> Result<Self> {
        let state = State::default_profile()?;
        let dark = state.get("theme", "dark".to_string()) == "dark";
        let engine = state.get("engine", "cloud".to_string());
        let voice = voices::resolve(
            &engine,
            &state.get("voice", "en-US-JennyNeural".to_string()),
        );
        let continuous = state.get("view_mode", "single".to_string()) == "continuous";
        let speed = state.get("native_speed", 1.0_f64).clamp(0.5, 3.0);
        let minutes = state.get("sleep_timer_minutes", 0_u64).min(240);
        let scale = unsafe { GetDpiForSystem() }.max(96) as f64 / 96.0;
        let sidebar_width = state.get("sidebar_width", 238_i32).clamp(160, 800);
        Ok(Self {
            state,
            hwnd: std::ptr::null_mut(),
            canvas: std::ptr::null_mut(),
            controls: BTreeMap::new(),
            font: std::ptr::null_mut(),
            strong_font: std::ptr::null_mut(),
            fonts: BTreeMap::new(),
            brush: std::ptr::null_mut(),
            scale,
            dark,
            sidebar: true,
            sidebar_width,
            footer_text_height: 22,
            notepad: false,
            editor: None,
            receiver: None,
            pdf: None,
            speech: None,
            events_sender: None,
            speech_pages: BTreeMap::new(),
            prefetch_context: None,
            spoken_indices: Vec::new(),
            external_queue: VecDeque::new(),
            external_reading: false,
            read_along: None,
            selection_pending: false,
            hotkey_id: 0,
            hotkey: None,
            dialog: std::ptr::null_mut(),
            doc: None,
            sizes: vec![],
            contents: vec![],
            library_ids: vec![],
            toc_entries: vec![],
            page: 0,
            sentence: 0,
            start_word: 0,
            active_word: None,
            sentences: vec![],
            saved_pdf_sentence: 0,
            saved_note_sentence: 0,
            zoom: 1.0,
            fit: true,
            continuous,
            scroll_x: 0,
            scroll_y: 0,
            layouts: vec![],
            surfaces: BTreeMap::new(),
            requested: HashSet::new(),
            generation: 0,
            revision: 0,
            playing: false,
            paused: false,
            synthesizing: false,
            sequence: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            player: None,
            clip: None,
            timings: vec![],
            spoken_words: vec![],
            pending_play: None,
            voices: voices::fallback()
                .into_iter()
                .chain(voices::local())
                .collect(),
            installed: HashSet::new(),
            voice,
            speed,
            preview_speed: speed.min(2.0),
            stop_at: (minutes > 0)
                .then(|| Instant::now() + std::time::Duration::from_secs(minutes * 60)),
            draft_dirty: false,
            closing: false,
            tray: None,
            taskbar_created: unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) },
            start_hidden: std::env::args_os().skip(1).any(|arg| arg == "--tray"),
            deferred_open: std::env::args_os()
                .skip(1)
                .map(PathBuf::from)
                .find(|p| p.extension().is_some_and(|s| s.eq_ignore_ascii_case("pdf"))),
            instance: None,
        })
    }

    fn h(&self, id: i32) -> HWND {
        self.controls
            .get(&id)
            .copied()
            .unwrap_or(std::ptr::null_mut())
    }
    fn u(&self, value: i32) -> i32 {
        (value as f64 * self.scale).round() as i32
    }
    fn status(&self, message: &str) {
        fluent::status_error(self.h(STATUS), false);
        set_text(self.h(STATUS), message);
        self.refresh_footer();
    }
    fn measure_footer_text(&self) -> i32 {
        unsafe {
            let dc = GetDC(self.hwnd);
            if dc.is_null() {
                return 22;
            }
            let previous = SelectObject(dc, self.font);
            let value = wide(&text(self.h(STATUS)));
            let mut bounds = RECT {
                right: ((client(self.hwnd).right - self.u(346)) / 2 - self.u(42)).max(1),
                ..Default::default()
            };
            DrawTextW(
                dc,
                value.as_ptr(),
                (value.len() - 1) as i32,
                &mut bounds,
                DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
            );
            SelectObject(dc, previous);
            ReleaseDC(self.hwnd, dc);
            ((bounds.bottom as f64 / self.scale).ceil() as i32).clamp(22, 44)
        }
    }
    fn refresh_footer(&self) {
        if self.measure_footer_text() != self.footer_text_height {
            unsafe {
                PostMessageW(self.hwnd, FOOTER_RESIZE, 0, 0);
            }
        }
    }
    fn error(&self, e: impl std::fmt::Display) {
        use std::io::Write;
        self.status(&e.to_string());
        fluent::status_error(self.h(STATUS), true);
        if let Ok(mut log) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.state.root.join("rust-errors.log"))
        {
            let _ = writeln!(log, "{} {e}", chrono::Local::now().to_rfc3339());
        }
    }
    fn send(&self, job: SpeechJob) {
        if let Some(tx) = &self.speech {
            let _ = tx.send(job);
        }
    }

    fn configure_global_hotkey(&mut self, value: &str, enabled: bool) -> Result<()> {
        unsafe {
            if !enabled {
                if self.hotkey_id != 0 {
                    UnregisterHotKey(self.hwnd, self.hotkey_id);
                }
                self.hotkey_id = 0;
                self.hotkey = None;
                return Ok(());
            }
            let shortcut = crate::selection::Shortcut::parse(value)?;
            if self.hotkey == Some(shortcut) {
                return Ok(());
            }
            let id = if self.hotkey_id == 0x5341 {
                0x5342
            } else {
                0x5341
            };
            anyhow::ensure!(
                RegisterHotKey(self.hwnd, id, shortcut.modifiers, shortcut.key) != 0,
                "The shortcut {value} is already in use. Choose another shortcut in Options."
            );
            if self.hotkey_id != 0 {
                UnregisterHotKey(self.hwnd, self.hotkey_id);
            }
            self.hotkey_id = id;
            self.hotkey = Some(shortcut);
        }
        Ok(())
    }

    fn capture_selection(&mut self) {
        if self.playing || self.external_reading || self.synthesizing || self.selection_pending {
            self.stop();
            self.status("Stopped reading.");
            return;
        }
        let Some(shortcut) = self.hotkey else {
            return;
        };
        let foreground = unsafe { GetForegroundWindow() };
        if foreground == self.hwnd {
            return;
        }
        if let Some(events) = self.events_sender.clone() {
            self.selection_pending = true;
            self.status("Reading the selected text from the foreground application...");
            crate::selection::capture(foreground, shortcut, self.sequence, events);
        }
    }
    fn create(&mut self, data: *mut std::ffi::c_void) -> Result<()> {
        self.scale = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f64 / 96.0;
        self.update_fonts();
        for (id, name) in [
            (MENU, "Menu"),
            (LIBRARY, "Library"),
            (OPEN, "Open"),
            (VOICES, "Voices"),
            (RULES, "Rules"),
            (THEME, "Theme"),
            (OPTIONS, "Settings"),
            (CLOSE_PDF, "Close"),
            (PREV_PAGE, "Previous page"),
            (NEXT_PAGE, "Next page"),
            (ZOOM_OUT, "-"),
            (FIT, "Fit to Page"),
            (ZOOM_IN, "+"),
            (CACHE, "Clear audio cache"),
            (PREV_SENTENCE, "Previous sentence"),
            (PLAY, "Play"),
            (NEXT_SENTENCE, "Next sentence"),
            (BOLD, "B"),
            (ITALIC, "I"),
            (UNDERLINE, "U"),
            (H1, "H1"),
            (H2, "H2"),
            (NORMAL, "Normal"),
            (BULLET, "Bullets"),
            (NUMBERED, "1. List"),
            (CLEAR_FORMAT, "Clear style"),
            (NOTE_IMPORT, "Import"),
            (NOTE_EXPORT, "Export"),
            (NOTE_CLEAR, "Clear draft"),
            (NOTE_CURSOR, "Read from cursor"),
            (NOTE_SMALLER, "A-"),
            (NOTE_LARGER, "A+"),
        ] {
            self.controls
                .insert(id, button(self.hwnd, name, id, self.font)?);
        }
        self.controls.insert(
            PAGE_GROUP,
            child(
                self.hwnd,
                "STATIC",
                "",
                PAGE_GROUP,
                WS_CLIPSIBLINGS,
                self.font,
            )?,
        );
        for (id, value) in [
            (TITLE, "Open a PDF to begin"),
            (ZOOM_LABEL, ""),
            (CONTENTS_TITLE, "Contents & bookmarks"),
            (SPEED_LABEL, ""),
            (VOICE_LABEL, ""),
            (STATUS, "Ready"),
            (NOTE_STATUS, "Draft saved"),
        ] {
            self.controls
                .insert(id, label(self.hwnd, value, id, self.font)?);
        }
        unsafe {
            for id in [TITLE, CONTENTS_TITLE, PLAY] {
                SendMessageW(self.h(id), WM_SETFONT, self.strong_font as usize, 0);
            }
            SetWindowLongPtrW(
                self.h(TITLE),
                GWL_STYLE,
                GetWindowLongPtrW(self.h(TITLE), GWL_STYLE)
                    | (windows_sys::Win32::System::SystemServices::SS_RIGHT
                        | windows_sys::Win32::System::SystemServices::SS_CENTERIMAGE)
                        as isize,
            );
            for id in [ZOOM_LABEL, SPEED_LABEL, VOICE_LABEL] {
                SetWindowLongPtrW(
                    self.h(id),
                    GWL_STYLE,
                    GetWindowLongPtrW(self.h(id), GWL_STYLE)
                        | windows_sys::Win32::System::SystemServices::SS_CENTERIMAGE as isize,
                );
            }
            SetWindowLongPtrW(
                self.h(VOICE_LABEL),
                GWL_STYLE,
                GetWindowLongPtrW(self.h(VOICE_LABEL), GWL_STYLE)
                    | windows_sys::Win32::System::SystemServices::SS_RIGHT as isize,
            );
        }
        self.controls.insert(
            MODE,
            combo(self.hwnd, &["PDF Reader", "Notepad"], MODE, self.font)?,
        );
        self.controls.insert(
            VIEW,
            combo(self.hwnd, &["Single page", "Continuous"], VIEW, self.font)?,
        );
        select(self.h(VIEW), self.continuous as usize);
        self.controls.insert(
            PAGE,
            child(
                self.hwnd,
                "EDIT",
                "1",
                PAGE,
                WS_TABSTOP | ES_AUTOHSCROLL as u32 | ES_RIGHT as u32,
                self.font,
            )?,
        );
        self.controls.insert(
            TOTAL,
            child(
                self.hwnd,
                "EDIT",
                "/ 0",
                TOTAL,
                ES_READONLY as u32 | ES_LEFT as u32,
                self.font,
            )?,
        );
        unsafe {
            SetWindowPos(
                self.h(PAGE_GROUP),
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        for id in [BOOKS, CONTENTS] {
            self.controls.insert(
                id,
                child(
                    self.hwnd,
                    "LISTBOX",
                    "",
                    id,
                    WS_TABSTOP
                        | WS_BORDER
                        | WS_VSCROLL
                        | LBS_NOTIFY as u32
                        | LBS_NOINTEGRALHEIGHT as u32,
                    self.font,
                )?,
            );
        }
        self.controls.insert(
            SPEED,
            child(
                self.hwnd,
                "msctls_trackbar32",
                "",
                SPEED,
                WS_TABSTOP | TBS_HORZ,
                self.font,
            )?,
        );
        let splitter = child(
            self.hwnd,
            "STATIC",
            "",
            SPLITTER,
            windows_sys::Win32::System::SystemServices::SS_NOTIFY,
            self.font,
        )?;
        self.controls.insert(SPLITTER, splitter);
        unsafe {
            SetWindowSubclass(splitter, Some(splitter_proc), 1, 0);
        }
        unsafe {
            SendMessageW(self.h(SPEED), TBM_SETRANGEMIN, 0, 5);
            SendMessageW(self.h(SPEED), TBM_SETRANGEMAX, 0, 30);
            SendMessageW(
                self.h(SPEED),
                TBM_SETPOS,
                1,
                (self.speed * 10.0).round() as isize,
            );
            self.canvas = CreateWindowExW(
                0,
                wide("SpeakaloudRustCanvas").as_ptr(),
                wide("PDF page").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WS_HSCROLL,
                0,
                0,
                10,
                10,
                self.hwnd,
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                data,
            );
            anyhow::ensure!(!self.canvas.is_null(), "Creating the PDF canvas");
            DragAcceptFiles(self.hwnd, 1);
        }
        let (events, receiver) = worker::events(self.hwnd);
        fluent::mark_shell(self.hwnd, self.canvas);
        fluent::primary(self.h(PLAY));
        self.events_sender = Some(events.clone());
        self.receiver = Some(receiver);
        self.pdf = Some(PdfWorker::start(events.clone()));
        self.speech = Some(worker::speech_worker(self.state.root.clone(), events));
        self.apply_theme();
        self.refresh_library();
        self.update_player();
        self.layout();
        let mut tray = tray::Tray::new(self.hwnd);
        if !tray.add() {
            self.start_hidden = false;
            self.status("Notification tray unavailable. The window will stay accessible.");
        }
        self.tray = Some(tray);
        if let Err(error) = self.configure_global_hotkey(
            &self.state.get("global_hotkey", "Ctrl+Alt+R".to_string()),
            self.state.get("global_hotkey_enabled", true),
        ) {
            self.status(&error.to_string());
        }
        let arg = self.deferred_open.take();
        let recent = self
            .state
            .library
            .last_active_doc_id
            .as_ref()
            .and_then(|id| self.state.library.documents.get(id))
            .filter(|d| std::path::Path::new(&d.file_path).is_file())
            .map(|d| PathBuf::from(&d.file_path))
            .or_else(|| {
                self.state
                    .library
                    .documents
                    .values()
                    .filter(|d| std::path::Path::new(&d.file_path).is_file())
                    .max_by(|a, b| a.last_opened.total_cmp(&b.last_opened))
                    .map(|d| PathBuf::from(&d.file_path))
            });
        if let Some(path) = arg.or(recent) {
            if self.start_hidden {
                self.deferred_open = Some(path);
            } else {
                self.open(path);
            }
        }
        Ok(())
    }

    fn show_window(&mut self) {
        unsafe {
            ShowWindow(
                self.hwnd,
                if IsIconic(self.hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            SetForegroundWindow(self.hwnd);
            if !self.dialog.is_null() {
                ShowWindow(self.dialog, SW_SHOW);
                SetForegroundWindow(self.dialog);
            }
        }
        if !self.playing
            && !self.external_reading
            && !self.selection_pending
            && !self.synthesizing
            && let Some(path) = self.deferred_open.take()
        {
            self.open(path);
        }
    }

    fn hide_to_tray(&mut self) -> Result<()> {
        anyhow::ensure!(
            self.tray.as_mut().is_some_and(|tray| tray.available()),
            "The Windows notification tray is unavailable. Use Menu > File > Exit to quit."
        );
        if self.draft_dirty {
            self.save_draft()?;
        }
        self.save_progress()?;
        unsafe {
            if !self.dialog.is_null() {
                ShowWindow(self.dialog, SW_HIDE);
            }
            ShowWindow(self.hwnd, SW_HIDE);
        }
        Ok(())
    }

    fn update_fonts(&mut self) {
        let dpi = (self.scale * 96.0).round() as u32;
        let (font, strong) = *self.fonts.entry(dpi).or_insert_with(|| {
            (
                fluent::font(self.scale, false),
                fluent::font(self.scale, true),
            )
        });
        self.font = font;
        self.strong_font = strong;
        unsafe {
            for (&id, &hwnd) in &self.controls {
                if id != EDITOR {
                    let font = if matches!(id, TITLE | CONTENTS_TITLE | PLAY) {
                        strong
                    } else {
                        font
                    };
                    SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
                }
            }
        }
    }

    fn layout(&mut self) {
        let r = client(self.hwnd);
        let (w, h) = (r.right, r.bottom);
        pos(self.h(MENU), self.u(8), self.u(8), self.u(108), self.u(32));
        for id in [
            LIBRARY,
            MODE,
            OPEN,
            VOICES,
            RULES,
            THEME,
            OPTIONS,
            CLOSE_PDF,
            ZOOM_OUT,
            FIT,
            ZOOM_IN,
            VIEW,
            ZOOM_LABEL,
            BOLD,
            ITALIC,
            UNDERLINE,
            H1,
            H2,
            NORMAL,
            BULLET,
            NUMBERED,
            CLEAR_FORMAT,
            NOTE_IMPORT,
            NOTE_EXPORT,
            NOTE_CLEAR,
            NOTE_CURSOR,
            NOTE_SMALLER,
            NOTE_LARGER,
        ] {
            show(self.h(id), false);
        }
        unsafe {
            SetWindowSubclass(self.h(BOOKS), Some(library_proc), 8, 0);
        }
        let page_left = (w - self.u(132)) / 2;
        pos(
            self.h(PAGE_GROUP),
            page_left,
            self.u(8),
            self.u(132),
            self.u(32),
        );
        pos(
            self.h(PAGE),
            page_left + self.u(8),
            self.u(12),
            self.u(48),
            self.u(24),
        );
        pos(
            self.h(TOTAL),
            page_left + self.u(60),
            self.u(12),
            self.u(64),
            self.u(24),
        );
        pos(
            self.h(PREV_PAGE),
            page_left - self.u(40),
            self.u(8),
            self.u(32),
            self.u(32),
        );
        pos(
            self.h(NEXT_PAGE),
            page_left + self.u(140),
            self.u(8),
            self.u(32),
            self.u(32),
        );
        for id in [PAGE_GROUP, PAGE, TOTAL, PREV_PAGE, NEXT_PAGE] {
            show(self.h(id), !self.notepad && !self.sizes.is_empty());
            enable(self.h(id), !self.sizes.is_empty());
        }
        enable(self.h(PREV_PAGE), self.page > 0);
        enable(self.h(NEXT_PAGE), self.page + 1 < self.sizes.len());
        let title_left = page_left + self.u(184);
        pos(
            self.h(TITLE),
            title_left,
            self.u(12),
            (w - title_left - self.u(12)).max(1),
            self.u(24),
        );
        let side = if self.sidebar {
            self.u(self.sidebar_width)
                .min((w - self.u(520)).max(self.u(160)))
        } else {
            0
        };
        let side_content = (side - self.u(16)).max(1);
        let left = side + self.u(12);
        let body_y = self.u(46);
        let side_top = body_y + self.u(3);
        self.footer_text_height = self.measure_footer_text();
        let footer_height = self.footer_text_height.max(34);
        let bottom = h - self.u(16 + footer_height);
        for id in [BOOKS, CONTENTS, CONTENTS_TITLE, CACHE, SPLITTER] {
            show(self.h(id), self.sidebar);
        }
        pos(
            self.h(BOOKS),
            self.u(8),
            side_top,
            side_content,
            self.u(220).min(((bottom - side_top) / 3).max(self.u(80))),
        );
        let toc_y =
            side_top + self.u(220).min(((bottom - side_top) / 3).max(self.u(80))) + self.u(10);
        pos(
            self.h(CONTENTS_TITLE),
            self.u(8),
            toc_y,
            side_content,
            self.u(24),
        );
        pos(
            self.h(CONTENTS),
            self.u(8),
            toc_y + self.u(27),
            side_content,
            bottom - toc_y - self.u(72),
        );
        pos(
            self.h(CACHE),
            self.u(8),
            bottom - self.u(39),
            side_content,
            self.u(30),
        );
        pos(
            self.h(SPLITTER),
            side,
            side_top,
            self.u(8),
            (bottom - side_top).max(1),
        );
        show(self.canvas, !self.notepad);
        pos(
            self.canvas,
            left,
            body_y + self.u(4),
            w - left - self.u(14),
            bottom - body_y - self.u(8),
        );
        if let Some(editor) = &self.editor {
            show(editor.hwnd, self.notepad);
            pos(
                editor.hwnd,
                left,
                body_y + self.u(4),
                w - left - self.u(14),
                bottom - body_y - self.u(29),
            );
        }
        pos(
            self.h(NOTE_STATUS),
            left,
            bottom - self.u(24),
            w - left - self.u(12),
            self.u(24),
        );
        show(self.h(NOTE_STATUS), self.notepad);
        let y = bottom + self.u(8);
        let player_left = (w - self.u(346)) / 2;
        for (id, x, width) in [
            (PREV_SENTENCE, 0, 137),
            (PLAY, 143, 72),
            (NEXT_SENTENCE, 221, 125),
        ] {
            pos(
                self.h(id),
                player_left + self.u(x),
                y + self.u((footer_height - 34) / 2),
                self.u(width),
                self.u(34),
            );
        }
        let voice_width = (w - player_left - self.u(542)).clamp(self.u(1), self.u(280));
        pos(
            self.h(VOICE_LABEL),
            w - self.u(184) - voice_width,
            y + self.u((footer_height - 30) / 2),
            voice_width,
            self.u(30),
        );
        pos(
            self.h(SPEED),
            w - self.u(172),
            y + self.u((footer_height - 30) / 2),
            self.u(100),
            self.u(30),
        );
        pos(
            self.h(SPEED_LABEL),
            w - self.u(66),
            y + self.u((footer_height - 30) / 2),
            self.u(54),
            self.u(30),
        );
        pos(
            self.h(STATUS),
            self.u(30),
            y + self.u((footer_height - self.footer_text_height) / 2),
            (player_left - self.u(42)).max(1),
            self.u(self.footer_text_height),
        );
        unsafe {
            RedrawWindow(
                self.hwnd,
                std::ptr::null(),
                std::ptr::null_mut(),
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
            );
        }
        self.schedule_render();
    }

    fn apply_theme(&mut self) {
        fluent::set_theme(self.dark);
        set_text(
            self.h(THEME),
            if self.dark { "Dark mode" } else { "Light mode" },
        );
        unsafe {
            if !self.brush.is_null() {
                DeleteObject(self.brush);
            }
            self.brush = CreateSolidBrush(fluent::colors().chrome);
            PALETTE.with(|p| p.set((self.dark, self.brush as usize)));
            dark_title(self.hwnd, self.dark);
            SetWindowTheme(
                self.canvas,
                wide(if self.dark {
                    "DarkMode_Explorer"
                } else {
                    "Explorer"
                })
                .as_ptr(),
                std::ptr::null(),
            );
            for hwnd in self.controls.values() {
                SetWindowTheme(
                    *hwnd,
                    wide(if self.dark {
                        "DarkMode_Explorer"
                    } else {
                        "Explorer"
                    })
                    .as_ptr(),
                    std::ptr::null(),
                );
            }
            RedrawWindow(
                self.hwnd,
                std::ptr::null(),
                std::ptr::null_mut(),
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
            );
        }
        if let Some(editor) = &mut self.editor {
            editor.set_theme(self.dark);
        }
        if let Some(window) = &mut self.read_along {
            window.set_theme(self.dark);
        }
    }

    fn open(&mut self, path: PathBuf) {
        self.deferred_open = None;
        self.stop();
        self.prefetch_context = None;
        self.speech_pages.clear();
        self.send(SpeechJob::Prepare {
            context: String::new(),
            requests: Vec::new(),
        });
        if self.notepad {
            let _ = self.set_mode(false);
        }
        self.generation += 1;
        self.revision += 1;
        self.surfaces.clear();
        self.requested.clear();
        if let Some(pdf) = &self.pdf {
            pdf.generation.store(self.generation, Ordering::Release);
            pdf.revision.store(self.revision, Ordering::Release);
            let _ = pdf.sender.send(PdfJob::Open(self.generation, path));
        }
        self.status("Opening PDF...");
    }

    fn close_pdf(&mut self) -> Result<()> {
        self.deferred_open = None;
        let closed = self.doc.clone();
        self.stop();
        self.prefetch_context = None;
        self.speech_pages.clear();
        self.send(SpeechJob::Prepare {
            context: String::new(),
            requests: Vec::new(),
        });
        self.generation += 1;
        if let Some(pdf) = &self.pdf {
            pdf.generation.store(self.generation, Ordering::Release);
            let _ = pdf.sender.send(PdfJob::Close);
        }
        self.doc = None;
        fluent::active_document(self.h(BOOKS), None);
        self.sizes.clear();
        self.contents.clear();
        self.surfaces.clear();
        self.layouts.clear();
        self.requested.clear();
        self.sentences.clear();
        self.page = 0;
        self.sentence = 0;
        self.state.library.last_active_doc_id = None;
        if let Some(id) = closed {
            self.state.library.documents.remove(&id);
        }
        self.state.save_library()?;
        set_text(self.h(TITLE), "Open a PDF to begin");
        set_text(self.h(TOTAL), "/ 0");
        self.refresh_contents();
        self.refresh_library();
        self.layout();
        self.update_player();
        invalidate(self.canvas);
        Ok(())
    }

    fn go_page(&mut self, page: usize) -> Result<()> {
        if page >= self.sizes.len() {
            return Ok(());
        }
        self.stop();
        if self.notepad {
            self.set_mode(false)?;
        }
        self.page = page;
        self.sentence = 0;
        self.start_word = 0;
        self.sentences.clear();
        set_text(self.h(PAGE), &(page + 1).to_string());
        self.sync_contents();
        if !self.continuous {
            self.rebuild_pages();
        } else {
            if let Some(layout) = self.layouts.iter().find(|p| p.index == page) {
                self.scroll_y = (layout.y - self.u(12)).max(0);
            }
            self.update_viewport();
        }
        self.use_page();
        if self.prefetch_context.is_some() {
            self.prepare_nearby(false);
        }
        self.save_progress()?;
        if page.is_multiple_of(3) {
            self.send(SpeechJob::Prune);
        }
        Ok(())
    }

    fn set_mode(&mut self, note: bool) -> Result<()> {
        if note == self.notepad {
            return Ok(());
        }
        self.stop();
        if note {
            self.deferred_open = None;
            self.saved_pdf_sentence = self.sentence;
            if self.editor.is_none() {
                let mut editor = Editor::new(self.hwnd, EDITOR)?;
                editor.load(&self.state.load_draft()?)?;
                editor.set_theme(self.dark);
                self.editor = Some(editor);
            }
            self.sentence = self.saved_note_sentence;
            self.surfaces.clear();
            self.notepad = true;
            self.parse_draft();
        } else {
            self.saved_note_sentence = self.sentence;
            self.save_draft()?;
            self.notepad = false;
            self.sentence = self.saved_pdf_sentence;
            self.sync_contents();
            self.use_page();
        }
        select(self.h(MODE), note as usize);
        self.layout();
        self.update_player();
        Ok(())
    }

    fn parse_draft(&mut self) {
        if let Some(editor) = &self.editor {
            let value = editor.text();
            self.sentences = text::parse_draft(&value);
            self.sentence = self.sentence.min(self.sentences.len().saturating_sub(1));
            set_text(
                self.h(NOTE_STATUS),
                &format!(
                    "{} words | {} characters | {}",
                    value.split_whitespace().count(),
                    value.chars().count(),
                    if self.draft_dirty {
                        "Saving draft..."
                    } else {
                        "Draft saved"
                    }
                ),
            );
        }
    }
    fn save_draft(&mut self) -> Result<()> {
        if let Some(editor) = &mut self.editor {
            editor.set_theme(self.dark);
            self.state.save_draft(&editor.draft()?)?;
        }
        self.draft_dirty = false;
        if self.notepad {
            self.parse_draft();
            self.update_player();
        }
        Ok(())
    }
    fn save_progress(&mut self) -> Result<()> {
        if !self.notepad
            && let Some(id) = &self.doc
        {
            self.state.progress(id, self.page, self.sentence)?;
        }
        Ok(())
    }

    fn refresh_library(&mut self) {
        let mut docs: Vec<_> = self.state.library.documents.values().collect();
        docs.sort_by(|a, b| b.last_opened.total_cmp(&a.last_opened));
        self.library_ids = docs.iter().map(|d| d.doc_id.clone()).collect();
        list_clear(self.h(BOOKS));
        for doc in docs {
            list_add(
                self.h(BOOKS),
                &format!("{}  ({:.0}%)", doc.title, doc.progress_percent),
            );
        }
        let active = self
            .doc
            .as_ref()
            .and_then(|id| self.library_ids.iter().position(|value| value == id));
        fluent::active_document(self.h(BOOKS), active);
        unsafe {
            SendMessageW(self.h(BOOKS), LB_SETCURSEL, active.unwrap_or(usize::MAX), 0);
        }
    }
    fn refresh_contents(&mut self) {
        self.toc_entries = self.contents.clone();
        if let Some(doc) = self
            .doc
            .as_ref()
            .and_then(|id| self.state.library.documents.get(id))
        {
            self.toc_entries
                .extend(doc.bookmarks.iter().map(|b| TocEntry {
                    title: format!("Bookmark: {} (p. {})", b.note, b.page + 1),
                    page: b.page,
                    sentence_index: b.sentence_idx,
                    bookmark_id: Some(b.id.clone()),
                    ..Default::default()
                }));
        }
        list_clear(self.h(CONTENTS));
        for t in &self.toc_entries {
            list_add(
                self.h(CONTENTS),
                &format!("{}{}", "  ".repeat(t.level.min(20)), t.title),
            );
        }
        self.sync_contents();
    }

    fn sync_contents(&self) {
        enable(self.h(PREV_PAGE), self.page > 0);
        enable(self.h(NEXT_PAGE), self.page + 1 < self.sizes.len());
        let selected = active_contents(&self.toc_entries, self.page);
        let list = self.h(CONTENTS);
        if selected != list_selected(list) {
            unsafe {
                SendMessageW(list, LB_SETCURSEL, selected.unwrap_or(usize::MAX), 0);
            }
        }
        if let Some(index) = selected {
            unsafe {
                let row = SendMessageW(list, LB_GETITEMHEIGHT, 0, 0).max(1) as i32;
                let visible = (client(list).bottom / row).max(1) as usize;
                let top = SendMessageW(list, LB_GETTOPINDEX, 0, 0).max(0) as usize;
                if index < top || index >= top + visible {
                    SendMessageW(list, LB_SETTOPINDEX, index.saturating_sub(visible / 2), 0);
                }
            }
        }
    }

    fn menu(&self) -> Result<PopupMenu> {
        let root = PopupMenu::new()?;
        let file = PopupMenu::new()?;
        let check = |value| if value { MF_CHECKED } else { MF_UNCHECKED };
        let pdf_enabled = if !self.notepad && !self.sizes.is_empty() {
            MF_ENABLED
        } else {
            MF_GRAYED
        };
        file.item(OPEN, "Open PDF...\tCtrl+O", MF_ENABLED)?;
        file.item(
            CLOSE_PDF,
            "Close PDF",
            if self.doc.is_some() {
                MF_ENABLED
            } else {
                MF_GRAYED
            },
        )?;
        file.item(EXIT_APP, "Exit KeySpeak", MF_ENABLED)?;
        root.submenu("File", file)?;
        let workspace = PopupMenu::new()?;
        workspace.item(PDF_MODE, "PDF Reader", check(!self.notepad))?;
        workspace.item(NOTE_MODE, "Notepad", check(self.notepad))?;
        workspace.item(LIBRARY, "Library && Contents", check(self.sidebar))?;
        root.submenu("Workspace", workspace)?;
        let view = PopupMenu::new()?;
        view.item(
            PREV_PAGE,
            "Previous Page\tPgUp",
            if self.page > 0 {
                pdf_enabled
            } else {
                MF_GRAYED
            },
        )?;
        view.item(
            NEXT_PAGE,
            "Next Page\tPgDn",
            if self.page + 1 < self.sizes.len() {
                pdf_enabled
            } else {
                MF_GRAYED
            },
        )?;
        view.item(FIT, "Fit to Page\tCtrl+0", pdf_enabled | check(self.fit))?;
        view.item(
            ZOOM_IN,
            &format!("Zoom In ({:.0}%)\t+", self.zoom * 100.0),
            pdf_enabled,
        )?;
        view.item(ZOOM_OUT, "Zoom Out\t-", pdf_enabled)?;
        view.item(
            SINGLE_PAGE,
            "Single Page",
            pdf_enabled | check(!self.continuous),
        )?;
        view.item(
            CONTINUOUS_PAGES,
            "Continuous",
            pdf_enabled | check(self.continuous),
        )?;
        root.submenu("PDF View", view)?;
        let note = PopupMenu::new()?;
        for (id, title) in [
            (BOLD, "Bold\tCtrl+B"),
            (ITALIC, "Italic\tCtrl+I"),
            (UNDERLINE, "Underline\tCtrl+U"),
            (H1, "Heading 1"),
            (H2, "Heading 2"),
            (NORMAL, "Normal"),
            (BULLET, "Bullets"),
            (NUMBERED, "Numbered List"),
            (CLEAR_FORMAT, "Clear Style"),
            (NOTE_IMPORT, "Import..."),
            (NOTE_EXPORT, "Export..."),
            (NOTE_CLEAR, "Clear Draft"),
            (NOTE_CURSOR, "Read from Cursor"),
            (NOTE_SMALLER, "Smaller Text"),
            (NOTE_LARGER, "Larger Text"),
        ] {
            note.item(id, title, if self.notepad { MF_ENABLED } else { MF_GRAYED })?;
        }
        root.submenu("Notepad", note)?;
        root.item(VOICES, "Voices && Audio...", MF_ENABLED)?;
        root.item(RULES, "Speech Rules...", MF_ENABLED)?;
        root.item(THEME, "Dark Mode", check(self.dark))?;
        root.item(OPTIONS, "Settings...", MF_ENABLED)?;
        Ok(root)
    }
    fn bookmark(&mut self) -> Result<()> {
        if let Some(doc) = self
            .doc
            .as_ref()
            .and_then(|id| self.state.library.documents.get_mut(id))
        {
            doc.bookmarks.push(Bookmark {
                id: format!("bm-{}", uuid::Uuid::new_v4().simple()),
                page: self.page,
                sentence_idx: self.sentence,
                note: format!("Sentence {}", self.sentence + 1),
                created_at: now(),
            });
            self.state.save_library()?;
            self.refresh_contents();
            self.status("Bookmark saved.");
        }
        Ok(())
    }

    fn command(&mut self, id: i32, notification: u32) -> Result<()> {
        match id {
            PDF_MODE => self.set_mode(false)?,
            NOTE_MODE => self.set_mode(true)?,
            SINGLE_PAGE | CONTINUOUS_PAGES => {
                self.continuous = id == CONTINUOUS_PAGES;
                select(self.h(VIEW), self.continuous as usize);
                self.state.set(
                    "view_mode",
                    if self.continuous {
                        "continuous"
                    } else {
                        "single"
                    },
                )?;
                self.rebuild_pages();
            }
            LIBRARY => {
                self.sidebar = !self.sidebar;
                self.layout();
            }
            MODE if notification == CBN_SELCHANGE => self.set_mode(selected(self.h(MODE)) == 1)?,
            OPEN => {
                if let Some(path) = file_dialog(self.hwnd, false, "pdf") {
                    self.open(path);
                }
            }
            CLOSE_PDF => self.close_pdf()?,
            VOICES | RULES | OPTIONS => {
                self.stop();
                dialogs::open(self, id)?;
            }
            THEME => {
                self.dark = !self.dark;
                self.state
                    .set("theme", if self.dark { "dark" } else { "light" })?;
                self.apply_theme();
                self.rebuild_pages();
            }
            PREV_PAGE => {
                self.go_page(self.page.saturating_sub(1))?;
            }
            NEXT_PAGE => {
                self.go_page(self.page + 1)?;
            }
            ZOOM_OUT => self.zoom(-0.15),
            ZOOM_IN => self.zoom(0.15),
            FIT => {
                self.fit = true;
                self.rebuild_pages();
            }
            VIEW if notification == CBN_SELCHANGE => {
                self.continuous = selected(self.h(VIEW)) == 1;
                self.state.set(
                    "view_mode",
                    if self.continuous {
                        "continuous"
                    } else {
                        "single"
                    },
                )?;
                self.rebuild_pages();
            }
            BOOKS if notification == LBN_DBLCLK => {
                if let Some(doc) = list_selected(self.h(BOOKS))
                    .and_then(|i| self.library_ids.get(i))
                    .and_then(|id| self.state.library.documents.get(id))
                {
                    self.open(PathBuf::from(&doc.file_path));
                }
            }
            CONTENTS if notification == LBN_DBLCLK => {
                if let Some((index, toc)) = list_selected(self.h(CONTENTS))
                    .and_then(|i| self.toc_entries.get(i).cloned().map(|toc| (i, toc)))
                {
                    self.go_page(toc.page)?;
                    if toc.bookmark_id.is_some() {
                        list_select(self.h(CONTENTS), index);
                    }
                    self.sentence = toc.sentence_index;
                    self.use_page();
                    self.highlight(0);
                    self.save_progress()?;
                }
            }
            CACHE => {
                self.stop();
                self.send(SpeechJob::Clear(None));
            }
            PLAY => self.toggle()?,
            NOTE_CURSOR => self.read_cursor()?,
            NOTE_SMALLER => self.zoom(-0.1),
            NOTE_LARGER => self.zoom(0.1),
            PREV_SENTENCE => self.move_sentence(-1)?,
            NEXT_SENTENCE => self.move_sentence(1)?,
            EDITOR if notification == EN_CHANGE => {
                if self.playing || self.paused {
                    self.stop();
                }
                self.draft_dirty = true;
                unsafe {
                    SetTimer(self.hwnd, TIMER_DRAFT, 1000, None);
                }
            }
            BOLD | ITALIC | UNDERLINE | H1 | H2 | NORMAL | BULLET | NUMBERED | CLEAR_FORMAT => {
                self.stop();
                if let Some(editor) = &mut self.editor {
                    editor.format(match id {
                        BOLD => Format::Bold,
                        ITALIC => Format::Italic,
                        UNDERLINE => Format::Underline,
                        H1 => Format::Heading1,
                        H2 => Format::Heading2,
                        NORMAL => Format::Normal,
                        BULLET => Format::Bullet,
                        NUMBERED => Format::Numbered,
                        _ => Format::Clear,
                    })?;
                }
                self.draft_dirty = true;
                self.save_draft()?;
            }
            NOTE_IMPORT => {
                if let Some(path) = file_dialog(self.hwnd, false, "txt") {
                    self.stop();
                    let bytes = std::fs::read(&path)?;
                    if let Some(editor) = &mut self.editor {
                        if bytes.starts_with(b"{\\rtf") {
                            editor.import_rtf(&bytes)?;
                        } else {
                            editor.load(&Draft {
                                text: String::from_utf8(bytes)
                                    .context("This text file is not UTF-8")?,
                                ..Default::default()
                            })?;
                        }
                    }
                    self.save_draft()?;
                    self.parse_draft();
                    self.update_player();
                }
            }
            NOTE_EXPORT => {
                if let Some(path) = file_dialog(self.hwnd, true, "rtf")
                    && let Some(editor) = &mut self.editor
                {
                    let draft = editor.draft()?;
                    let value = if path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("rtf"))
                    {
                        draft.rtf.unwrap_or(draft.text)
                    } else {
                        draft.text
                    };
                    crate::state::atomic_write(&path, value.as_bytes())?;
                }
            }
            NOTE_CLEAR if confirm(self.hwnd, "Clear draft", "Clear the notepad draft?") => {
                self.stop();
                if let Some(editor) = &mut self.editor {
                    editor.load(&Draft::default())?;
                }
                self.save_draft()?;
                self.parse_draft();
                self.update_player();
            }
            _ => {}
        }
        Ok(())
    }

    fn events(&mut self) -> Result<()> {
        let events: Vec<_> = self
            .receiver
            .as_ref()
            .map(|r| r.try_iter().collect())
            .unwrap_or_default();
        for event in events {
            match event {
                Event::Selection { sequence, result }
                    if sequence == self.sequence && self.selection_pending =>
                {
                    self.selection_pending = false;
                    match result {
                        Ok(text) => self.read_external(&text)?,
                        Err(error) => self.status(&error),
                    }
                }
                Event::TextWindow {
                    generation,
                    center,
                    pages,
                } if generation == self.generation && center == self.page && !self.notepad => {
                    self.speech_pages = pages.into_iter().map(|p| (p.index, p)).collect();
                    self.prepare_nearby(true);
                }
                Event::Preparation {
                    context,
                    ready,
                    total,
                } if self.prefetch_context.as_ref() == Some(&context) => {
                    self.status(&format!(
                        "{} | Nearby speech ready: {ready}/{total}",
                        if self.playing {
                            "Reading"
                        } else {
                            "Audio cache"
                        }
                    ));
                }
                Event::Opened {
                    generation,
                    path,
                    sizes,
                    contents,
                } if generation == self.generation => {
                    let id = self.state.register(&path, sizes.len())?;
                    let doc = &self.state.library.documents[&id];
                    self.page = doc.current_page;
                    self.sentence = doc.current_sentence;
                    set_text(self.h(TITLE), &doc.filename);
                    set_text(self.h(TOTAL), &format!("/ {}", sizes.len()));
                    set_text(self.h(PAGE), &(self.page + 1).to_string());
                    self.doc = Some(id);
                    self.sizes = sizes;
                    self.contents = contents;
                    self.refresh_library();
                    self.refresh_contents();
                    self.layout();
                    self.rebuild_pages();
                    self.status("Click any PDF word to read from it.");
                }
                Event::Page {
                    generation,
                    revision,
                    content,
                    image,
                } if generation == self.generation && revision == self.revision => {
                    let index = image.index;
                    let window = worker::page_window(self.page, self.sizes.len());
                    self.speech_pages.retain(|page, _| window.contains(page));
                    if window.contains(&index) {
                        self.speech_pages.insert(index, content.clone());
                    }
                    self.requested.remove(&index);
                    let pad = self.u(80);
                    let height = client(self.canvas).bottom;
                    if !self.layouts.iter().any(|l| {
                        l.index == index
                            && l.y + l.height >= self.scroll_y - pad
                            && l.y <= self.scroll_y + height + pad
                    }) {
                        continue;
                    }
                    self.surfaces.insert(index, Surface { image, content });
                    if index == self.page {
                        self.use_page();
                    }
                    invalidate(self.canvas);
                }
                Event::Voices(voices) => {
                    if let Some(voice) = voices.iter().find(|voice| {
                        voice.engine == self.voice.engine && voice.id == self.voice.id
                    }) {
                        if self.voice.locale != voice.locale {
                            self.prefetch_context = None;
                        }
                        self.voice = voice.clone();
                        self.update_player();
                    }
                    self.voices = voices;
                    dialogs::refresh(self);
                }
                Event::Models(installed) => {
                    self.installed = installed;
                    dialogs::refresh(self);
                }
                Event::Audio {
                    sequence,
                    preview,
                    clip,
                } if sequence == self.sequence => self.audio_ready(clip, preview)?,
                Event::ModelProgress(p, message) => {
                    self.status(&format!("{message} ({p:.0}%)"));
                    dialogs::progress(self, p, &message);
                }
                Event::ModelChanged => {
                    self.prefetch_context = None;
                    self.status("Model storage updated.");
                    self.send(SpeechJob::Voices(false));
                    dialogs::refresh(self);
                }
                Event::CacheCleared => {
                    self.prefetch_context = None;
                    self.status("Audio cache cleared. Library, rules, draft and models preserved.");
                    dialogs::refresh(self);
                }
                Event::Error {
                    operation,
                    sequence,
                    message,
                } if sequence.is_none_or(|s| s == self.sequence) => {
                    if sequence.is_some() {
                        self.stop();
                    }
                    self.error(format!("{operation}: {message}"));
                    if operation == "Opening PDF" {
                        self.update_viewport();
                    }
                    dialogs::progress(self, 0.0, &message);
                }
                _ => {}
            }
        }
        Ok(())
    }
}

pub fn run() -> Result<()> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mut app = App::new()?;
        let Some(instance) = instance::Instance::claim(
            &app.state.root,
            app.start_hidden,
            app.deferred_open.as_deref(),
        )?
        else {
            return Ok(());
        };
        app.instance = Some(instance);
        windows::Win32::System::Ole::OleInitialize(None)?;
        windows::Win32::System::WinRT::RoInitialize(
            windows::Win32::System::WinRT::RO_INIT_SINGLETHREADED,
        )?;
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_BAR_CLASSES,
        });
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide("SpeakaloudRust");
        let canvas_class = wide("SpeakaloudRustCanvas");
        for (name, proc) in [
            (
                class.as_ptr(),
                Some(window_proc as unsafe extern "system" fn(HWND, u32, usize, isize) -> isize),
            ),
            (
                canvas_class.as_ptr(),
                Some(
                    canvas::window_proc
                        as unsafe extern "system" fn(HWND, u32, usize, isize) -> isize,
                ),
            ),
        ] {
            let wc = WNDCLASSW {
                lpfnWndProc: proc,
                hInstance: instance,
                lpszClassName: name,
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hIcon: LoadIconW(instance, std::ptr::without_provenance(1)),
                style: CS_DBLCLKS,
                ..Default::default()
            };
            anyhow::ensure!(RegisterClassW(&wc) != 0, "Registering native window");
        }
        let data = Box::into_raw(Box::new(RefCell::new(app)));
        let hwnd = CreateWindowExW(
            WS_EX_ACCEPTFILES,
            class.as_ptr(),
            wide("KeySpeak").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1400,
            900,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            data.cast(),
        );
        anyhow::ensure!(
            !hwnd.is_null(),
            "Creating KeySpeak: {}",
            std::io::Error::last_os_error()
        );
        let start_hidden = (*data).borrow().start_hidden;
        if !start_hidden {
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            let dialog = app_cell(hwnd)
                .and_then(|c| c.try_borrow().ok().map(|a| a.dialog))
                .unwrap_or(std::ptr::null_mut());
            if !dialog.is_null() && IsDialogMessageW(dialog, &msg) != 0 {
                continue;
            }
            if pre_translate(hwnd, &msg) {
                continue;
            }
            let popup = app_cell(hwnd).and_then(|c| {
                c.try_borrow()
                    .ok()
                    .and_then(|a| a.read_along.as_ref().map(|w| w.hwnd))
            });
            if let Some(popup) = popup
                && (msg.hwnd == popup || IsChild(popup, msg.hwnd) != 0)
                && IsDialogMessageW(popup, &msg) != 0
            {
                continue;
            }
            if IsDialogMessageW(hwnd, &msg) != 0 {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        windows::Win32::System::WinRT::RoUninitialize();
        windows::Win32::System::Ole::OleUninitialize();
        Ok(())
    }
}

unsafe fn app_cell<'a>(hwnd: HWND) -> Option<&'a RefCell<App>> {
    let data = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<App>;
    unsafe { data.as_ref() }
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
        if message == WM_NCCREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            if let Some(cell) = app_cell(hwnd) {
                cell.borrow_mut().hwnd = hwnd;
            }
        }
        if message == WM_NCDESTROY {
            instance::unmark(hwnd);
            let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<App>;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            if !data.is_null() {
                drop(Box::from_raw(data));
            }
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        if message == WM_QUERYENDSESSION {
            return 1;
        }
        if message == WM_CLOSE
            || (message == WM_COMMAND && (wparam & 0xffff) as i32 == EXIT_APP)
            || (message == WM_ENDSESSION && wparam != 0)
        {
            if let Some(cell) = app_cell(hwnd)
                && let Ok(mut app) = cell.try_borrow_mut()
            {
                if message == WM_CLOSE && !app.closing {
                    if let Err(error) = app.hide_to_tray() {
                        app.error(error);
                    }
                    return 0;
                }
                app.closing = true;
                app.stop();
                if let Err(e) = app.save_draft().and_then(|_| app.save_progress()) {
                    app.error(e);
                }
                if !app.dialog.is_null() {
                    PostMessageW(app.dialog, WM_CLOSE, 0, 0);
                }
            }
            DestroyWindow(hwnd);
            return 0;
        }
        if message == WM_DESTROY {
            PostQuitMessage(0);
            return 0;
        }
        let Some(cell) = app_cell(hwnd) else {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        };
        if message == tray::CALLBACK {
            if let Err(error) = tray::callback(hwnd, lparam as u32 & 0xffff)
                && let Ok(app) = cell.try_borrow()
            {
                app.error(error);
            }
            return 0;
        }
        if message == WM_COMMAND && (wparam & 0xffff) as i32 == MENU {
            let menu = match cell.try_borrow() {
                Ok(app) => app.menu(),
                Err(_) => return 0,
            };
            match menu {
                Ok(menu) => {
                    let mut anchor = RECT::default();
                    GetWindowRect(GetDlgItem(hwnd, MENU), &mut anchor);
                    SetForegroundWindow(hwnd);
                    let command = TrackPopupMenuEx(
                        menu.0,
                        TPM_RETURNCMD | TPM_NONOTIFY,
                        anchor.left,
                        anchor.bottom,
                        hwnd,
                        std::ptr::null(),
                    );
                    if command != 0 {
                        PostMessageW(hwnd, WM_COMMAND, command as usize, 0);
                    }
                }
                Err(error) => {
                    if let Ok(app) = cell.try_borrow() {
                        app.error(error);
                    }
                }
            }
            return 0;
        }
        let Ok(mut app) = cell.try_borrow_mut() else {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        };
        if message != 0 && message == app.taskbar_created {
            if let Some(tray) = &mut app.tray
                && !tray.add()
            {
                app.show_window();
                app.status("Could not restore the notification icon. The window is available.");
            }
            return 0;
        }
        let result: Result<()> = match message {
            WM_CREATE => app
                .instance
                .as_ref()
                .unwrap()
                .mark(hwnd)
                .and_then(|_| app.create((cell as *const RefCell<App>).cast_mut().cast())),
            _ if app
                .instance
                .as_ref()
                .is_some_and(|instance| message == instance.message) =>
            {
                app.show_window();
                Ok(())
            }
            WM_COPYDATA => {
                let data = (lparam
                    as *const windows_sys::Win32::System::DataExchange::COPYDATASTRUCT)
                    .as_ref();
                if let Some(data) = data
                    && data.dwData == instance::DOCUMENT
                    && !data.lpData.is_null()
                    && data.cbData >= 4
                    && data.cbData <= 65536
                    && data.cbData.is_multiple_of(2)
                    && let Ok(path) = instance::document(std::slice::from_raw_parts(
                        data.lpData.cast(),
                        data.cbData as usize / 2,
                    ))
                {
                    app.deferred_open = None;
                    app.open(path);
                    return 1;
                }
                return 0;
            }
            WM_COMMAND if (wparam & 0xffff) as i32 == SHOW_APP => {
                app.show_window();
                Ok(())
            }
            WM_SIZE => {
                if wparam != SIZE_MINIMIZED as usize {
                    app.layout();
                }
                Ok(())
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(lparam as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT {
                    x: app.u(900),
                    y: app.u(600),
                };
                Ok(())
            }
            WM_DPICHANGED => {
                app.scale = (wparam & 0xffff) as f64 / 96.0;
                app.update_fonts();
                let r = &*(lparam as *const RECT);
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                app.layout();
                Ok(())
            }
            WM_COMMAND => app.command((wparam & 0xffff) as i32, ((wparam >> 16) & 0xffff) as u32),
            WM_SETTINGCHANGE | WM_THEMECHANGED => {
                app.apply_theme();
                Ok(())
            }
            FOOTER_RESIZE => {
                let height = app.measure_footer_text();
                if height != app.footer_text_height {
                    app.footer_text_height = height;
                    app.layout();
                }
                Ok(())
            }
            SIDEBAR_RESIZE => {
                if wparam == 0 {
                    let width = (lparam as f64 / app.scale).round() as i32;
                    let maximum =
                        ((client(hwnd).right as f64 / app.scale) as i32 - 520).clamp(160, 800);
                    app.sidebar_width = width.clamp(160, maximum);
                    app.layout();
                    Ok(())
                } else {
                    let width = app.sidebar_width;
                    app.state.set("sidebar_width", width)
                }
            }
            WM_HOTKEY if wparam as i32 == app.hotkey_id => {
                app.capture_selection();
                Ok(())
            }
            LIBRARY_CLOSE => {
                let id = app.library_ids.get(wparam).cloned();
                if let Some(id) = id {
                    if app.doc.as_ref() == Some(&id) {
                        app.close_pdf()
                    } else {
                        app.state.library.documents.remove(&id);
                        let result = app.state.save_library();
                        app.refresh_library();
                        result
                    }
                } else {
                    Ok(())
                }
            }
            worker::WORK_READY => app.events(),
            read_along::STOP => {
                if app
                    .read_along
                    .as_ref()
                    .is_some_and(|window| window.hwnd == lparam as HWND)
                {
                    app.stop();
                    app.status("Stopped reading selected text.");
                }
                Ok(())
            }
            read_along::CONTROL => {
                if app
                    .read_along
                    .as_ref()
                    .is_some_and(|window| window.hwnd == lparam as HWND)
                    && matches!(wparam as i32, PLAY | PREV_SENTENCE | NEXT_SENTENCE)
                {
                    app.command(wparam as i32, 0)
                } else {
                    Ok(())
                }
            }
            WM_HSCROLL => {
                if lparam as HWND == app.h(SPEED) {
                    let speed = track_position(app.h(SPEED)) as f64 / 10.0;
                    app.change_speed(speed)
                } else {
                    Ok(())
                }
            }
            read_along::RATE => {
                if app
                    .read_along
                    .as_ref()
                    .is_some_and(|window| window.hwnd == lparam as HWND)
                {
                    app.change_speed(wparam as f64 / 10.0)
                } else {
                    Ok(())
                }
            }
            WM_TIMER => match wparam {
                TIMER_PLAY => app.tick(),
                TIMER_DRAFT => {
                    KillTimer(hwnd, TIMER_DRAFT);
                    app.save_draft()
                }
                TIMER_RENDER => {
                    KillTimer(hwnd, TIMER_RENDER);
                    app.rebuild_pages();
                    Ok(())
                }
                TIMER_SPEED => {
                    KillTimer(hwnd, TIMER_SPEED);
                    let index = app.sentence;
                    let word = app.active_word.unwrap_or(0);
                    app.play(index, word)
                }
                TIMER_IDLE => {
                    KillTimer(hwnd, TIMER_IDLE);
                    if !app.playing || app.paused {
                        app.send(SpeechJob::Unload);
                        if !app.playing && !app.external_reading {
                            app.player = None;
                        }
                    }
                    Ok(())
                }
                _ => Ok(()),
            },
            WM_DROPFILES => {
                let drop = wparam as HDROP;
                let len = DragQueryFileW(drop, 0, std::ptr::null_mut(), 0);
                let mut path = vec![0u16; len as usize + 1];
                DragQueryFileW(drop, 0, path.as_mut_ptr(), len + 1);
                DragFinish(drop);
                app.open(PathBuf::from(String::from_utf16_lossy(
                    &path[..len as usize],
                )));
                Ok(())
            }
            WM_CONTEXTMENU => {
                app.context(wparam as HWND, lparam);
                Ok(())
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN => {
                let dc = wparam as HDC;
                SetTextColor(dc, if app.dark { 0xe8e8e8 } else { 0x181818 });
                SetBkColor(dc, if app.dark { 0x202020 } else { 0xf6f6f6 });
                return app.brush as isize;
            }
            WM_ERASEBKGND => {
                FillRect(wparam as HDC, &client(hwnd), app.brush);
                return 1;
            }
            _ => {
                drop(app);
                return DefWindowProcW(hwnd, message, wparam, lparam);
            }
        };
        if let Err(e) = result {
            app.error(e);
            if message == WM_CREATE {
                return -1;
            }
        }
        drop(app);
        if matches!(
            message,
            WM_SIZE | WM_DPICHANGED | WM_COMMAND | SIDEBAR_RESIZE | FOOTER_RESIZE
        ) {
            flush_paint(hwnd);
        }
        0
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if self.hotkey_id != 0 {
            unsafe {
                UnregisterHotKey(self.hwnd, self.hotkey_id);
            }
        }
        PALETTE.with(|p| p.set((false, 0)));
        self.cancel.store(true, Ordering::Release);
        unsafe {
            for (_, (font, strong)) in std::mem::take(&mut self.fonts) {
                DeleteObject(font);
                DeleteObject(strong);
            }
            fluent::cleanup_fonts();
            if !self.brush.is_null() {
                DeleteObject(self.brush);
            }
        }
    }
}
impl App {
    fn context(&mut self, target: HWND, packed: isize) {
        let mut point = POINT {
            x: packed as i16 as i32,
            y: (packed >> 16) as i16 as i32,
        };
        if point.x == -1 && point.y == -1 {
            unsafe {
                GetCursorPos(&mut point);
            }
        }
        let result = (|| -> Result<()> {
            if target == self.h(BOOKS) {
                let Some(id) = list_selected(target)
                    .and_then(|i| self.library_ids.get(i))
                    .cloned()
                else {
                    return Ok(());
                };
                match context_menu(
                    self.hwnd,
                    &[
                        (1, "Reset reading progress"),
                        (2, "Remove from library (keep PDF)"),
                    ],
                    point.x,
                    point.y,
                ) {
                    1 => {
                        if let Some(doc) = self.state.library.documents.get_mut(&id) {
                            doc.current_page = 0;
                            doc.current_sentence = 0;
                            doc.progress_percent = 0.0;
                        }
                        self.state.save_library()?;
                        if self.doc.as_ref() == Some(&id) {
                            self.go_page(0)?;
                        }
                    }
                    2 => {
                        if self.doc.as_ref() == Some(&id) {
                            self.close_pdf()?;
                        }
                        self.state.library.documents.remove(&id);
                        self.state.save_library()?;
                    }
                    _ => {}
                }
                self.refresh_library();
            } else if target == self.h(CONTENTS) {
                if let Some(bookmark) = list_selected(target)
                    .and_then(|i| self.toc_entries.get(i))
                    .and_then(|t| t.bookmark_id.clone())
                    && context_menu(self.hwnd, &[(1, "Remove bookmark")], point.x, point.y) == 1
                    && let Some(doc) = self
                        .doc
                        .as_ref()
                        .and_then(|id| self.state.library.documents.get_mut(id))
                {
                    doc.bookmarks.retain(|b| b.id != bookmark);
                    self.state.save_library()?;
                    self.refresh_contents();
                }
            } else if target == self.canvas {
                match context_menu(
                    self.hwnd,
                    &[
                        (1, "Read from this word"),
                        (2, "Copy current sentence"),
                        (3, "Bookmark position"),
                    ],
                    point.x,
                    point.y,
                ) {
                    1 => {
                        unsafe {
                            ScreenToClient(self.canvas, &mut point);
                        }
                        self.canvas_context_read(point.x, point.y)?;
                    }
                    2 => {
                        if let Some(sentence) = self.sentences.get(self.sentence) {
                            copy_text(self.hwnd, &sentence.text())?;
                        }
                    }
                    3 => self.bookmark()?,
                    _ => {}
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.error(e);
        }
    }
}

fn pre_translate(hwnd: HWND, msg: &MSG) -> bool {
    unsafe {
        let Some(cell) = app_cell(hwnd) else {
            return false;
        };
        let Ok(mut app) = cell.try_borrow_mut() else {
            return false;
        };
        if let Some(window) = &app.read_along
            && (msg.hwnd == window.hwnd || IsChild(window.hwnd, msg.hwnd) != 0)
        {
            return window.pre_translate(msg);
        }
        if !app.dialog.is_null() {
            return false;
        }
        if (msg.message == WM_SYSKEYDOWN && msg.wParam == b'M' as usize)
            || (msg.message == WM_KEYDOWN
                && msg.hwnd == app.h(MENU)
                && matches!(msg.wParam as u16, VK_SPACE | VK_RETURN))
        {
            PostMessageW(hwnd, WM_COMMAND, MENU as usize, 0);
            return true;
        }
        let editor_hwnd = app.editor.as_ref().map(|e| e.hwnd);
        if editor_hwnd == Some(msg.hwnd)
            && matches!(
                msg.message,
                WM_CHAR | WM_PASTE | WM_CUT | WM_CLEAR | WM_UNDO
            )
            && (app.playing || app.active_word.is_some())
        {
            app.stop();
        }
        if editor_hwnd == Some(msg.hwnd) && msg.message == WM_LBUTTONDBLCLK {
            TranslateMessage(msg);
            DispatchMessageW(msg);
            let position = app
                .editor
                .as_ref()
                .unwrap()
                .char_at_point(msg.lParam as i16 as i32, (msg.lParam >> 16) as i16 as i32);
            app.parse_draft();
            let hit = app.sentences.iter().enumerate().find_map(|(s, sentence)| {
                sentence
                    .words
                    .iter()
                    .position(|w| position >= w.start && position < w.end())
                    .map(|w| (s, w))
            });
            if let Some((sentence, word)) = hit
                && let Err(e) = app.play(sentence, word)
            {
                app.error(e);
            }
            return true;
        }
        if msg.message != WM_KEYDOWN {
            return false;
        }
        let key = msg.wParam as u16;
        let ctrl = control();
        if editor_hwnd == Some(msg.hwnd) && key == VK_RETURN {
            if ctrl {
                let position = app.editor.as_ref().unwrap().selection().0;
                app.parse_draft();
                let hit = app.sentences.iter().enumerate().find_map(|(s, sentence)| {
                    sentence
                        .words
                        .iter()
                        .position(|w| position >= w.start && position < w.end())
                        .map(|w| (s, w))
                });
                if let Some((sentence, word)) = hit
                    && let Err(e) = app.play(sentence, word)
                {
                    app.error(e);
                }
                return true;
            }
            if !shift() {
                let result = app.editor.as_mut().unwrap().continue_list();
                match result {
                    Ok(true) => {
                        app.draft_dirty = true;
                        SetTimer(hwnd, TIMER_DRAFT, 1000, None);
                        return true;
                    }
                    Err(e) => app.error(e),
                    _ => {}
                }
            }
        }
        let mut class = [0u16; 128];
        let len = GetClassNameW(msg.hwnd, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
        let class = String::from_utf16_lossy(&class[..len]).to_ascii_lowercase();
        let editing = class.contains("edit") || class.contains("combobox");
        let action = if ctrl && key == b'O' as u16 {
            Some(OPEN)
        } else if ctrl && key == b'S' as u16 && app.notepad {
            if let Err(e) = app.save_draft() {
                app.error(e);
            }
            return true;
        } else if ctrl && app.notepad && key == b'B' as u16 {
            Some(BOLD)
        } else if ctrl && app.notepad && key == b'I' as u16 {
            Some(ITALIC)
        } else if ctrl && app.notepad && key == b'U' as u16 {
            Some(UNDERLINE)
        } else if key == VK_RETURN && msg.hwnd == app.h(PAGE) {
            if let Ok(page) = text(app.h(PAGE)).trim().parse::<usize>()
                && let Err(e) = app.go_page(page.saturating_sub(1))
            {
                app.error(e);
            }
            return true;
        } else if editing {
            return false;
        } else if key == VK_SPACE {
            Some(PLAY)
        } else if key == VK_LEFT {
            Some(PREV_SENTENCE)
        } else if key == VK_RIGHT {
            Some(NEXT_SENTENCE)
        } else if key == VK_PRIOR {
            Some(PREV_PAGE)
        } else if key == VK_NEXT {
            Some(NEXT_PAGE)
        } else if key == VK_ADD || key == VK_OEM_PLUS {
            Some(ZOOM_IN)
        } else if key == VK_SUBTRACT || key == VK_OEM_MINUS {
            Some(ZOOM_OUT)
        } else if ctrl && key == b'0' as u16 {
            Some(FIT)
        } else {
            None
        };
        if let Some(id) = action {
            if let Err(e) = app.command(id, 0) {
                app.error(e);
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;

    #[test]
    fn contents_follow_page_jumps_and_choose_nested_sections() {
        let entries = [
            TocEntry {
                page: 0,
                ..Default::default()
            },
            TocEntry {
                page: 450,
                ..Default::default()
            },
            TocEntry {
                page: 450,
                level: 1,
                ..Default::default()
            },
            TocEntry {
                page: 510,
                ..Default::default()
            },
        ];
        assert_eq!(active_contents(&entries, 499), Some(2));
        assert_eq!(active_contents(&entries, 520), Some(3));
        assert_eq!(active_contents(&entries, 4), Some(0));
    }

    #[test]
    fn bookmarks_do_not_steal_outline_selection_or_select_future_sections() {
        let entries = [
            TocEntry {
                page: 10,
                ..Default::default()
            },
            TocEntry {
                page: 100,
                ..Default::default()
            },
            TocEntry {
                page: 80,
                bookmark_id: Some("bookmark".into()),
                ..Default::default()
            },
        ];
        assert_eq!(active_contents(&entries, 90), Some(0));
        assert_eq!(active_contents(&entries, 0), None);
        assert_eq!(active_contents(&entries[2..], 80), Some(0));
        assert_eq!(active_contents(&entries[2..], 90), None);
        assert_eq!(active_contents(&[], 90), None);
    }
}
