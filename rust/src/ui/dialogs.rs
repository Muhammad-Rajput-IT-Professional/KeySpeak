use super::*;
use crate::rules::Rules;
use windows_sys::Win32::System::SystemServices::SS_LEFT;

const SEARCH: i32 = 200;
const ENGINE: i32 = 201;
const GENDER: i32 = 202;
const LIST: i32 = 203;
const DETAILS: i32 = 204;
const SAMPLE: i32 = 205;
const PREVIEW: i32 = 206;
const DOWNLOAD: i32 = 207;
const DELETE_MODEL: i32 = 208;
const CLEAR_CACHE: i32 = 209;
const USE_VOICE: i32 = 210;
const REFRESH: i32 = 211;
const CLOSE: i32 = 212;
const STORAGE: i32 = 213;
const DELETE_ALL: i32 = 214;
const RULE_LABEL: i32 = 220;
const RULE_TYPE: i32 = 221;
const PATTERN: i32 = 222;
const REPLACEMENT: i32 = 223;
const ENABLED: i32 = 224;
const WHOLE: i32 = 225;
const SENSITIVE: i32 = 226;
const NEW: i32 = 227;
const SAVE: i32 = 228;
const DELETE: i32 = 229;
const RESET: i32 = 230;
const TEST: i32 = 231;
const OUTPUT: i32 = 232;
const SPEAK_TEST: i32 = 233;
const UP: i32 = 234;
const DOWN: i32 = 235;
const RULES_TAB: i32 = 236;
const TEST_TAB: i32 = 237;
const TEST_SCOPE: i32 = 238;
const TOGGLE: i32 = 239;
const SCROLL: i32 = 240;
const SENTENCE: i32 = 241;
const WORD: i32 = 242;
const SLEEP: i32 = 243;
const PITCH: i32 = 244;
const VOLUME: i32 = 245;
const GLOBAL_HOTKEY: i32 = 246;
const GLOBAL_HOTKEY_ENABLED: i32 = 247;
const STOP_TEST: i32 = 248;
const EDITOR_HEADING: i32 = 249;
const RULE_SUMMARY: i32 = 250;
const TEST_DRAFT: i32 = 251;
const START_WITH_WINDOWS: i32 = 252;
const TIMER_PREVIEW_STATUS: usize = 61;

fn place_control(hwnd: HWND, x: i32, y: i32, width: i32, height: i32) {
    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            width.max(1),
            height.max(1),
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS | SWP_NOREDRAW,
        );
    }
}

struct Dialog {
    hwnd: HWND,
    owner: HWND,
    kind: i32,
    controls: BTreeMap<i32, HWND>,
    positions: Vec<(i32, i32, i32, i32, i32)>,
    visible: Vec<usize>,
    rules: Option<Rules>,
    editing: Option<usize>,
    cancel: Arc<AtomicBool>,
    scroll: i32,
    height: i32,
    test_page: bool,
    preview_sequence: Option<u64>,
    startup_initial: bool,
}

impl Dialog {
    fn h(&self, id: i32) -> HWND {
        self.controls
            .get(&id)
            .copied()
            .unwrap_or(std::ptr::null_mut())
    }
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        app: &App,
        id: i32,
        class: &str,
        title: &str,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> Result<()> {
        let hwnd = child(
            self.hwnd,
            class,
            title,
            id,
            style | WS_CLIPSIBLINGS,
            app.font,
        )?;
        self.controls.insert(id, hwnd);
        self.positions.push((id, x, y, w, h));
        Ok(())
    }
    fn button(&mut self, app: &App, id: i32, title: &str, x: i32, y: i32, w: i32) -> Result<()> {
        self.add(
            app,
            id,
            "BUTTON",
            title,
            WS_TABSTOP | BS_PUSHBUTTON as u32 | BS_NOTIFY as u32,
            x,
            y,
            w,
            32,
        )?;
        if matches!(id, SAVE | USE_VOICE | SPEAK_TEST) {
            fluent::primary(self.h(id));
        }
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn label(
        &mut self,
        app: &App,
        id: i32,
        title: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> Result<()> {
        self.add(app, id, "STATIC", title, SS_LEFT, x, y, w, h)
    }
    #[allow(clippy::too_many_arguments)]
    fn edit(
        &mut self,
        app: &App,
        id: i32,
        value: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        multi: bool,
    ) -> Result<()> {
        self.add(
            app,
            id,
            "EDIT",
            value,
            WS_TABSTOP
                | WS_BORDER
                | ES_AUTOVSCROLL as u32
                | if multi {
                    ES_MULTILINE as u32 | ES_WANTRETURN as u32 | WS_VSCROLL
                } else {
                    ES_AUTOHSCROLL as u32
                },
            x,
            y,
            w,
            h,
        )
    }
    fn combo(&mut self, app: &App, id: i32, values: &[&str], x: i32, y: i32, w: i32) -> Result<()> {
        let hwnd = combo(self.hwnd, values, id, app.font)?;
        self.controls.insert(id, hwnd);
        self.positions.push((id, x, y, w, 220));
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn check(
        &mut self,
        app: &App,
        id: i32,
        title: &str,
        on: bool,
        x: i32,
        y: i32,
        w: i32,
    ) -> Result<()> {
        self.add(
            app,
            id,
            "BUTTON",
            title,
            WS_TABSTOP | BS_AUTOCHECKBOX as u32 | BS_NOTIFY as u32,
            x,
            y,
            w,
            28,
        )?;
        // The themed checkbox ignores its parent's text color in dark mode.
        let empty = [0u16];
        unsafe {
            SetWindowTheme(self.h(id), empty.as_ptr(), empty.as_ptr());
        }
        check(self.h(id), on);
        Ok(())
    }
    fn create(&mut self, app: &mut App) -> Result<()> {
        match self.kind {
            VOICES => {
                self.edit(app, SEARCH, "", 14, 14, 680, 30, false)?;
                self.label(
                    app,
                    300,
                    "Search voice, language, accent or gender",
                    14,
                    46,
                    680,
                    22,
                )?;
                self.combo(
                    app,
                    ENGINE,
                    &["All engines", "cloud", "kokoro", "piper"],
                    14,
                    73,
                    190,
                )?;
                self.combo(
                    app,
                    GENDER,
                    &["All genders", "Female", "Male"],
                    214,
                    73,
                    190,
                )?;
                self.button(app, REFRESH, "Refresh catalog", 414, 73, 160)?;
                self.add(
                    app,
                    LIST,
                    "LISTBOX",
                    "",
                    WS_TABSTOP
                        | WS_BORDER
                        | WS_VSCROLL
                        | LBS_NOTIFY as u32
                        | LBS_NOINTEGRALHEIGHT as u32,
                    14,
                    115,
                    680,
                    250,
                )?;
                self.label(app, DETAILS, "Loading voices...", 14, 375, 680, 48)?;
                self.edit(
                    app,
                    SAMPLE,
                    "Welcome to KeySpeak. Listen to natural speech while you read.",
                    14,
                    430,
                    680,
                    70,
                    true,
                )?;
                self.button(app, PREVIEW, "Preview", 14, 510, 100)?;
                self.button(app, DOWNLOAD, "Download selected model", 124, 510, 230)?;
                self.button(app, USE_VOICE, "Use selected voice", 364, 510, 190)?;
                self.button(app, DELETE_MODEL, "Delete selected model", 14, 554, 220)?;
                self.button(app, CLEAR_CACHE, "Clear audio cache", 244, 554, 170)?;
                self.button(app, DELETE_ALL, "Delete all Rust models", 424, 554, 240)?;
                self.label(app, STORAGE, "", 14, 600, 680, 60)?;
                self.height = 690;
                app.send(SpeechJob::Voices(false));
                self.filter(app);
            }
            RULES => {
                self.rules = Some(Rules::load(&app.state.root)?);
                self.label(app, 310, "Make it sound right", 18, 12, 672, 26)?;
                self.label(app, 311, "Rules run from top to bottom. Your existing rules and their settings are kept.", 18, 44, 672, 42)?;
                for (id, title, x) in [
                    (RULES_TAB, "Pronunciation rules", 18),
                    (TEST_TAB, "Test pronunciation", 252),
                ] {
                    self.add(
                        app,
                        id,
                        "BUTTON",
                        title,
                        WS_TABSTOP | BS_RADIOBUTTON as u32 | BS_PUSHLIKE as u32 | BS_NOTIFY as u32,
                        x,
                        94,
                        224,
                        34,
                    )?;
                }
                self.label(
                    app,
                    312,
                    "Find a rule by name, detected text or pronunciation",
                    18,
                    144,
                    672,
                    22,
                )?;
                self.edit(app, SEARCH, "", 18, 172, 672, 30, false)?;
                self.add(
                    app,
                    LIST,
                    "LISTBOX",
                    "",
                    WS_TABSTOP
                        | WS_BORDER
                        | WS_VSCROLL
                        | WS_HSCROLL
                        | LBS_NOTIFY as u32
                        | LBS_NOINTEGRALHEIGHT as u32,
                    18,
                    212,
                    672,
                    168,
                )?;
                self.label(app, RULE_SUMMARY, "", 18, 388, 672, 22)?;
                for (id, title, x, w) in [
                    (NEW, "Add rule", 18, 104),
                    (TOGGLE, "On / Off", 132, 104),
                    (UP, "Move up", 246, 104),
                    (DOWN, "Move down", 360, 104),
                    (DELETE, "Remove", 474, 104),
                    (RESET, "Reset all", 588, 102),
                ] {
                    self.button(app, id, title, x, 418, w)?;
                }
                self.label(
                    app,
                    EDITOR_HEADING,
                    "New pronunciation rule",
                    18,
                    470,
                    672,
                    24,
                )?;
                self.label(app, 300, "Rule name (optional)", 18, 506, 672, 22)?;
                self.edit(app, RULE_LABEL, "", 18, 534, 672, 30, false)?;
                self.label(
                    app,
                    301,
                    "Detected text / regular expression",
                    18,
                    578,
                    672,
                    22,
                )?;
                self.edit(app, PATTERN, "", 18, 606, 672, 55, true)?;
                self.label(
                    app,
                    302,
                    "Speak as (leave empty to skip this match)",
                    18,
                    675,
                    672,
                    22,
                )?;
                self.edit(app, REPLACEMENT, "", 18, 703, 672, 55, true)?;
                self.combo(
                    app,
                    RULE_TYPE,
                    &["Text / phrase", "Regular expression"],
                    18,
                    772,
                    220,
                )?;
                self.check(app, ENABLED, "Enabled", true, 252, 772, 150)?;
                self.check(app, WHOLE, "Whole word / phrase", true, 18, 814, 260)?;
                self.check(app, SENSITIVE, "Case sensitive", false, 300, 814, 260)?;
                self.label(app, 303, "Text mode can match whole words or phrases. Regex mode supports capture replacements; existing syntax is unchanged.", 18, 854, 672, 44)?;
                self.button(app, SAVE, "Save rule", 18, 912, 154)?;
                self.button(app, TEST_DRAFT, "Test this draft", 186, 912, 164)?;
                self.label(app, 304, "Listen before you save", 18, 150, 672, 26)?;
                self.label(
                    app,
                    305,
                    "Test all saved rules, or just the editor draft without changing your rules.",
                    18,
                    184,
                    672,
                    42,
                )?;
                self.combo(
                    app,
                    TEST_SCOPE,
                    &[
                        "All saved rules, in order",
                        "Only the editor draft (not saved)",
                    ],
                    18,
                    238,
                    400,
                )?;
                self.label(app, 306, "Type or paste text to test", 18, 282, 672, 22)?;
                self.edit(
                    app,
                    TEST,
                    "Dr. Smith uses AMA, e.g. for monitoring [1].",
                    18,
                    312,
                    672,
                    110,
                    true,
                )?;
                self.label(app, 307, "Will be spoken as", 18, 440, 672, 24)?;
                self.edit(app, OUTPUT, "", 18, 474, 672, 120, true)?;
                unsafe {
                    SendMessageW(self.h(OUTPUT), EM_SETREADONLY, 1, 0);
                }
                self.button(app, SPEAK_TEST, "Play preview", 18, 612, 154)?;
                self.button(app, STOP_TEST, "Stop preview", 186, 612, 154)?;
                self.label(app, DETAILS, "", 18, 960, 672, 64)?;
                self.height = 1040;
                self.filter(app);
            }
            OPTIONS => {
                self.check(
                    app,
                    SCROLL,
                    "Auto-scroll while reading",
                    app.state.get("auto_scroll", true),
                    14,
                    18,
                    600,
                )?;
                self.check(
                    app,
                    SENTENCE,
                    "Highlight sentence",
                    app.state.get("native_highlight_sentence", true),
                    14,
                    58,
                    600,
                )?;
                self.check(
                    app,
                    WORD,
                    "Highlight active word",
                    app.state.get("native_highlight_word", true),
                    14,
                    98,
                    600,
                )?;
                self.label(
                    app,
                    300,
                    "Sleep timer: minutes (0 = off, maximum 240)",
                    14,
                    143,
                    680,
                    24,
                )?;
                self.edit(
                    app,
                    SLEEP,
                    &app.state.get("sleep_timer_minutes", 0_u64).to_string(),
                    14,
                    174,
                    200,
                    30,
                    false,
                )?;
                self.label(
                    app,
                    301,
                    "Voice pitch in Hz (-100 to 100, cloud voices)",
                    14,
                    222,
                    680,
                    24,
                )?;
                self.edit(
                    app,
                    PITCH,
                    app.state
                        .get("pitch", "+0Hz".to_string())
                        .trim_end_matches("Hz"),
                    14,
                    253,
                    200,
                    30,
                    false,
                )?;
                self.label(
                    app,
                    302,
                    "Voice volume adjustment in % (-100 to 100)",
                    14,
                    301,
                    680,
                    24,
                )?;
                self.edit(
                    app,
                    VOLUME,
                    app.state
                        .get("volume", "+0%".to_string())
                        .trim_end_matches('%'),
                    14,
                    332,
                    200,
                    30,
                    false,
                )?;
                self.label(
                    app,
                    303,
                    "Read selected text from any app",
                    14,
                    386,
                    680,
                    24,
                )?;
                self.check(
                    app,
                    GLOBAL_HOTKEY_ENABLED,
                    "Enable global selected-text shortcut",
                    app.state.get("global_hotkey_enabled", true),
                    14,
                    420,
                    680,
                )?;
                self.label(
                    app,
                    304,
                    "Shortcut (for example Ctrl+Alt+R)",
                    14,
                    462,
                    680,
                    24,
                )?;
                self.edit(
                    app,
                    GLOBAL_HOTKEY,
                    &app.state.get("global_hotkey", "Ctrl+Alt+R".to_string()),
                    14,
                    494,
                    360,
                    30,
                    false,
                )?;
                self.label(app, 305, "Select text in another app and press this shortcut to read it aloud. Shortcut conflicts are checked before any options are saved.", 14, 538, 680, 48)?;
                self.startup_initial = startup::registered()?;
                self.check(
                    app,
                    START_WITH_WINDOWS,
                    "Start with Windows (silently in the notification tray)",
                    self.startup_initial,
                    14,
                    602,
                    680,
                )?;
                self.button(app, SAVE, "Save options", 14, 654, 170)?;
                self.label(app, DETAILS, "", 14, 700, 680, 60)?;
                self.height = 778;
            }
            _ => {}
        }
        self.button(app, CLOSE, "Close", 580, 0, 110)?;
        self.layout(app);
        Ok(())
    }
    fn layout(&mut self, app: &App) {
        let r = client(self.hwnd);
        let page = (r.bottom - app.u(54)).max(1);
        if self.kind == RULES {
            self.height = if self.test_page { 728 } else { 1040 };
            check(self.h(RULES_TAB), !self.test_page);
            check(self.h(TEST_TAB), self.test_page);
        }
        let extent = app.u(self.height);
        self.scroll = self.scroll.clamp(0, (extent - page).max(0));
        for &(id, x, y, w, h) in &self.positions {
            if id == CLOSE {
                place_control(
                    self.h(id),
                    r.right - app.u(126),
                    r.bottom - app.u(43),
                    app.u(110),
                    app.u(32),
                );
            } else {
                if self.kind == RULES && !self.on_rule_page(id) {
                    if matches!(id, RULE_TYPE | TEST_SCOPE) {
                        unsafe {
                            SendMessageW(self.h(id), CB_SHOWDROPDOWN, 0, 0);
                        }
                    }
                    show(self.h(id), false);
                    continue;
                }
                let y = if self.kind == RULES && id == DETAILS && self.test_page {
                    664
                } else {
                    y
                };
                let top = app.u(y) - self.scroll;
                let width = if w >= 300 {
                    (app.u(w) + r.right - app.u(710)).max(app.u(120))
                } else {
                    app.u(w)
                };
                place_control(self.h(id), app.u(x), top, width, app.u(h));
                let visible_height =
                    if id == RULE_TYPE || id == TEST_SCOPE || id == ENGINE || id == GENDER {
                        app.u(30)
                    } else {
                        app.u(h)
                    };
                // Clip the fixed footer without hiding off-screen tab stops.
                unsafe {
                    let region = CreateRectRgn(0, 0, width, (page - top).clamp(0, visible_height));
                    if SetWindowRgn(self.h(id), region, 0) == 0 {
                        DeleteObject(region);
                    }
                }
                show(self.h(id), true);
            }
        }
        unsafe {
            SetWindowPos(
                self.h(CLOSE),
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            SetScrollInfo(
                self.hwnd,
                SB_VERT,
                &SCROLLINFO {
                    cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                    nMin: 0,
                    nMax: (extent - 1).max(0),
                    nPage: page as u32,
                    nPos: self.scroll,
                    ..Default::default()
                },
                1,
            );
            RedrawWindow(
                self.hwnd,
                std::ptr::null(),
                std::ptr::null_mut(),
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
            );
        }
    }
    fn on_rule_page(&self, id: i32) -> bool {
        let tester = matches!(
            id,
            TEST_SCOPE | TEST | OUTPUT | SPEAK_TEST | STOP_TEST | 304..=307
        );
        let common = matches!(id, RULES_TAB | TEST_TAB | DETAILS | 310 | 311 | CLOSE);
        common || tester == self.test_page
    }

    fn change_rule_page(&mut self, app: &mut App, tester: bool) {
        app.stop();
        self.test_page = tester;
        self.scroll = 0;
        self.live_test();
        self.layout(app);
        unsafe {
            SetFocus(self.h(if tester { TEST } else { SEARCH }));
        }
    }
    fn reveal_control(&mut self, app: &App, id: i32) {
        let Some(&(_, _, y, _, h)) = self.positions.iter().find(|p| p.0 == id) else {
            return;
        };
        if id == CLOSE {
            return;
        }
        let y = if self.kind == RULES && id == DETAILS && self.test_page {
            664
        } else {
            y
        };
        let height = if matches!(id, RULE_TYPE | TEST_SCOPE | ENGINE | GENDER) {
            30
        } else {
            h
        };
        let page = client(self.hwnd).bottom - app.u(54);
        let top = app.u(y);
        let bottom = top + app.u(height);
        let previous = self.scroll;
        if top < self.scroll {
            self.scroll = top.saturating_sub(app.u(12));
        } else if bottom > self.scroll + page {
            self.scroll = bottom - page + app.u(12);
        }
        if previous != self.scroll {
            self.layout(app);
        }
    }
    fn chosen(&self, app: &App) -> Option<Voice> {
        list_selected(self.h(LIST))
            .and_then(|i| self.visible.get(i))
            .and_then(|i| app.voices.get(*i))
            .cloned()
    }
    fn installed(app: &App, voice: &Voice) -> bool {
        voice.engine == "cloud"
            || app
                .installed
                .contains(&format!("{}|{}", voice.engine, voice.id))
    }
    fn filter(&mut self, app: &App) {
        let previous = self.chosen(app);
        let query = text(self.h(SEARCH)).to_lowercase();
        list_clear(self.h(LIST));
        self.visible.clear();
        if self.kind == VOICES {
            let engine = selected(self.h(ENGINE));
            let gender = selected(self.h(GENDER));
            for (i, v) in app.voices.iter().enumerate() {
                if (engine == 0 || v.engine == ["", "cloud", "kokoro", "piper"][engine.min(3)])
                    && (gender == 0
                        || v.gender
                            .eq_ignore_ascii_case(["", "Female", "Male"][gender.min(2)]))
                    && format!("{} {} {} {} {}", v.name, v.locale, v.gender, v.engine, v.id)
                        .to_lowercase()
                        .contains(&query)
                {
                    self.visible.push(i);
                    list_add(
                        self.h(LIST),
                        &format!("{} | {} | {} | {}", v.name, v.locale, v.gender, v.engine),
                    );
                }
            }
            let preferred = previous.as_ref().unwrap_or(&app.voice);
            if let Some(i) = self.visible.iter().position(|i| {
                app.voices[*i].id == preferred.id && app.voices[*i].engine == preferred.engine
            }) {
                list_select(self.h(LIST), i);
            }
            self.voice_selection(app);
            self.storage(app);
        } else if self.kind == RULES {
            if let Some(rules) = &self.rules {
                for (i, r) in rules.rules.iter().enumerate() {
                    if format!("{} {} {}", r.label, r.pattern, r.replacement)
                        .to_lowercase()
                        .contains(&query)
                    {
                        self.visible.push(i);
                        list_add(
                            self.h(LIST),
                            &format!(
                                "{}. [{}] {} | {} -> {}",
                                i + 1,
                                if r.enabled { "ON" } else { "OFF" },
                                if r.label.is_empty() {
                                    "Untitled rule"
                                } else {
                                    &r.label
                                },
                                r.pattern,
                                if r.replacement.is_empty() {
                                    "(skip match)"
                                } else {
                                    &r.replacement
                                }
                            )
                            .replace(['\r', '\n'], " "),
                        );
                    }
                }
            }
            if let Some(selected) = self
                .editing
                .and_then(|index| self.visible.iter().position(|i| *i == index))
            {
                list_select(self.h(LIST), selected);
            }
            let total = self.rules.as_ref().map_or(0, |rules| rules.rules.len());
            set_text(
                self.h(RULE_SUMMARY),
                &if self.visible.is_empty() {
                    "No matching rules. Clear the search or add a new rule.".to_string()
                } else {
                    format!(
                        "{} of {total} rules shown. Numbers indicate application order.",
                        self.visible.len()
                    )
                },
            );
            let has_selection = self
                .editing
                .is_some_and(|index| index < total && self.visible.contains(&index));
            for id in [DELETE, TOGGLE, UP, DOWN] {
                enable(self.h(id), has_selection);
            }
            enable(
                self.h(UP),
                has_selection && self.editing.is_some_and(|index| index > 0),
            );
            enable(
                self.h(DOWN),
                has_selection && self.editing.is_some_and(|index| index + 1 < total),
            );
            if let Some(rules) = &self.rules {
                let max_chars = rules
                    .rules
                    .iter()
                    .map(|rule| {
                        rule.label.chars().count()
                            + rule.pattern.chars().count()
                            + rule.replacement.chars().count()
                            + 28
                    })
                    .max()
                    .unwrap_or(0);
                unsafe {
                    SendMessageW(
                        self.h(LIST),
                        LB_SETHORIZONTALEXTENT,
                        app.u((max_chars.min(16_000) * 9) as i32) as usize,
                        0,
                    );
                }
            }
            self.live_test();
        }
    }
    fn voice_selection(&self, app: &App) {
        if let Some(v) = self.chosen(app) {
            let installed = Self::installed(app, &v);
            set_text(
                self.h(DETAILS),
                &format!(
                    "{} | {} | {}",
                    v.name,
                    v.engine,
                    if v.engine == "cloud" {
                        "Online; no model storage"
                    } else if installed {
                        "Downloaded; works offline"
                    } else {
                        "Download the selected model to use this voice"
                    }
                ),
            );
            enable(self.h(PREVIEW), installed);
            enable(self.h(USE_VOICE), installed);
            enable(self.h(DOWNLOAD), v.engine != "cloud" && !installed);
            enable(self.h(DELETE_MODEL), v.engine != "cloud" && installed);
        } else {
            for id in [PREVIEW, USE_VOICE, DOWNLOAD, DELETE_MODEL] {
                enable(self.h(id), false);
            }
        }
    }
    fn storage(&self, app: &App) {
        fn size(path: &std::path::Path) -> u64 {
            std::fs::read_dir(path)
                .map(|d| {
                    d.flatten()
                        .map(|e| {
                            e.file_type().ok().map_or(0, |t| {
                                if t.is_file() {
                                    e.metadata().map_or(0, |m| m.len())
                                } else if t.is_dir() {
                                    size(&e.path())
                                } else {
                                    0
                                }
                            })
                        })
                        .sum()
                })
                .unwrap_or(0)
        }
        set_text(
            self.h(STORAGE),
            &format!(
                "Audio cache: {:.1} MiB | Rust model storage: {:.1} MiB\nExisting compatible native models can be reused read-only.",
                size(&app.state.root.join("cache")) as f64 / 1048576.0,
                size(&app.state.data.join("models")) as f64 / 1048576.0
            ),
        );
    }
    fn draft_rule(&self) -> Result<SpeechRule> {
        let mut candidate = SpeechRule {
            label: text(self.h(RULE_LABEL)),
            kind: if selected(self.h(RULE_TYPE)) == 1 {
                "regex"
            } else {
                "dictionary"
            }
            .into(),
            pattern: text(self.h(PATTERN)),
            replacement: text(self.h(REPLACEMENT)),
            enabled: checked(self.h(ENABLED)),
            match_whole_word: checked(self.h(WHOLE)),
            case_sensitive: checked(self.h(SENSITIVE)),
            ..Default::default()
        };
        anyhow::ensure!(
            !candidate.pattern.trim().is_empty(),
            "Enter detected text or a regular expression in the rule editor."
        );
        Rules::compile(&candidate).context("Invalid detected text / regular expression")?;
        if candidate.label.trim().is_empty() {
            candidate.label = candidate.pattern.chars().take(80).collect();
        }
        Ok(candidate)
    }

    fn test_result(&self) -> Result<(String, Vec<String>)> {
        let mut rules = self.rules.as_ref().context("Rules are not loaded")?.clone();
        if selected(self.h(TEST_SCOPE)) == 1 {
            let mut draft = self.draft_rule()?;
            // Testing a draft is independent of its saved Enabled switch.
            draft.enabled = true;
            rules.rules = vec![draft];
        }
        Ok(rules.apply_with_labels(&text(self.h(TEST))))
    }

    fn live_test(&self) {
        if self.kind != RULES {
            return;
        }
        enable(self.h(STOP_TEST), self.preview_sequence.is_some());
        let result = self.test_result();
        match result {
            Ok((output, labels)) => {
                enable(self.h(SPEAK_TEST), !output.trim().is_empty());
                set_text(self.h(OUTPUT), &output);
                if self.test_page {
                    let message = if text(self.h(TEST)).trim().is_empty() {
                        "Enter text to test pronunciation.".to_string()
                    } else if output.trim().is_empty() {
                        "Silent / skipped: nothing will be spoken.".to_string()
                    } else if selected(self.h(TEST_SCOPE)) == 1 {
                        "Ready to play. Only the editor draft is applied; other rules are OFF."
                            .to_string()
                    } else if labels.is_empty() {
                        "Ready to play. No enabled rule changed this text.".to_string()
                    } else {
                        format!("Ready to play. Changed by: {}", labels.join(", "))
                    };
                    set_text(self.h(DETAILS), &message);
                }
            }
            Err(error) => {
                set_text(self.h(OUTPUT), "");
                enable(self.h(SPEAK_TEST), false);
                if self.test_page {
                    set_text(self.h(DETAILS), &format!("{error:#}"));
                }
            }
        }
    }
    fn load_rule(&mut self) {
        let Some(index) = list_selected(self.h(LIST))
            .and_then(|i| self.visible.get(i))
            .copied()
        else {
            return;
        };
        let Some(rule) = self.rules.as_ref().and_then(|r| r.rules.get(index)) else {
            return;
        };
        self.editing = Some(index);
        set_text(self.h(RULE_LABEL), &rule.label);
        set_text(self.h(PATTERN), &rule.pattern);
        set_text(self.h(REPLACEMENT), &rule.replacement);
        select(self.h(RULE_TYPE), (rule.kind == "regex") as usize);
        check(self.h(ENABLED), rule.enabled);
        check(self.h(WHOLE), rule.match_whole_word);
        check(self.h(SENSITIVE), rule.case_sensitive);
        set_text(
            self.h(EDITOR_HEADING),
            &format!("Editing rule {} — changes apply after Save rule", index + 1),
        );
        self.filter_selection();
        self.live_test();
    }
    fn filter_selection(&self) {
        let count = self.rules.as_ref().map_or(0, |rules| rules.rules.len());
        let valid = self
            .editing
            .is_some_and(|index| index < count && self.visible.contains(&index));
        for id in [DELETE, TOGGLE] {
            enable(self.h(id), valid);
        }
        enable(
            self.h(UP),
            valid && self.editing.is_some_and(|index| index > 0),
        );
        enable(
            self.h(DOWN),
            valid && self.editing.is_some_and(|index| index + 1 < count),
        );
        enable(self.h(WHOLE), selected(self.h(RULE_TYPE)) == 0);
    }
    fn new_rule(&mut self) {
        self.editing = None;
        unsafe {
            SendMessageW(self.h(LIST), LB_SETCURSEL, usize::MAX, 0);
        }
        set_text(self.h(RULE_LABEL), "");
        set_text(self.h(PATTERN), "");
        set_text(self.h(REPLACEMENT), "");
        select(self.h(RULE_TYPE), 0);
        check(self.h(ENABLED), true);
        check(self.h(WHOLE), true);
        check(self.h(SENSITIVE), false);
        set_text(self.h(EDITOR_HEADING), "New pronunciation rule");
        self.filter_selection();
        self.live_test();
    }
    fn command(&mut self, app: &mut App, id: i32, notification: u32) -> Result<()> {
        let focus_notification = match id {
            SEARCH | SAMPLE | RULE_LABEL | PATTERN | REPLACEMENT | TEST | OUTPUT | SLEEP
            | PITCH | VOLUME | GLOBAL_HOTKEY => EN_SETFOCUS,
            ENGINE | GENDER | RULE_TYPE | TEST_SCOPE => CBN_SETFOCUS,
            LIST => LBN_SETFOCUS,
            _ => BN_SETFOCUS,
        };
        if notification == focus_notification {
            self.reveal_control(app, id);
            return Ok(());
        }
        if matches!(
            id,
            CLOSE
                | REFRESH
                | PREVIEW
                | DOWNLOAD
                | DELETE_MODEL
                | CLEAR_CACHE
                | DELETE_ALL
                | USE_VOICE
                | NEW
                | SAVE
                | DELETE
                | RESET
                | UP
                | DOWN
                | SPEAK_TEST
                | STOP_TEST
                | TOGGLE
                | RULES_TAB
                | TEST_TAB
                | TEST_DRAFT
                | ENABLED
                | WHOLE
                | SENSITIVE
                | SCROLL
                | SENTENCE
                | WORD
                | GLOBAL_HOTKEY_ENABLED
        ) && notification != BN_CLICKED
        {
            return Ok(());
        }
        match id {
            CLOSE | 2 => unsafe {
                PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
            },
            SEARCH if notification == EN_CHANGE => self.filter(app),
            ENGINE | GENDER if notification == CBN_SELCHANGE => self.filter(app),
            RULES_TAB if notification == BN_CLICKED => self.change_rule_page(app, false),
            TEST_TAB | TEST_DRAFT if notification == BN_CLICKED => {
                if id == TEST_DRAFT {
                    select(self.h(TEST_SCOPE), 1);
                }
                self.change_rule_page(app, true);
            }
            TEST_SCOPE if notification == CBN_SELCHANGE => {
                app.stop();
                self.live_test();
            }
            LIST if notification == LBN_SELCHANGE => {
                if self.kind == VOICES {
                    self.voice_selection(app);
                } else {
                    app.stop();
                    self.load_rule();
                }
            }
            TEST if notification == EN_CHANGE => {
                app.stop();
                self.live_test();
            }
            RULE_LABEL | PATTERN | REPLACEMENT
                if notification == EN_CHANGE && self.kind == RULES =>
            {
                app.stop();
                self.live_test();
            }
            RULE_TYPE if notification == CBN_SELCHANGE => {
                app.stop();
                self.filter_selection();
                self.live_test();
            }
            ENABLED | WHOLE | SENSITIVE if notification == BN_CLICKED && self.kind == RULES => {
                app.stop();
                self.live_test();
            }
            REFRESH => app.send(SpeechJob::Voices(true)),
            PREVIEW => {
                if let Some(v) = self.chosen(app) {
                    app.preview(text(self.h(SAMPLE)), v)?;
                }
            }
            DOWNLOAD => {
                if let Some(v) = self.chosen(app) {
                    self.cancel = Arc::new(AtomicBool::new(false));
                    enable(self.h(DOWNLOAD), false);
                    set_text(self.h(DETAILS), "Downloading model...");
                    app.send(SpeechJob::Install(v, self.cancel.clone()));
                }
            }
            DELETE_MODEL => {
                if let Some(v) = self.chosen(app)
                    && confirm(
                        self.hwnd,
                        "Delete model",
                        "Delete this Rust-managed model? Library, rules, draft and other applications' models will be kept.",
                    )
                {
                    app.stop();
                    app.send(SpeechJob::Delete(v));
                }
            }
            CLEAR_CACHE => {
                app.stop();
                app.send(SpeechJob::Clear(None));
            }
            DELETE_ALL => {
                if confirm(
                    self.hwnd,
                    "Delete models",
                    "Delete all Rust-managed offline models? Other applications' models, your library, rules and draft will be kept.",
                ) {
                    app.stop();
                    app.send(SpeechJob::DeleteAll);
                }
            }
            USE_VOICE => {
                if let Some(v) = self.chosen(app)
                    && Self::installed(app, &v)
                {
                    app.stop();
                    app.state.set("engine", &v.engine)?;
                    app.state.set("voice", &v.id)?;
                    if v.engine == "cloud" {
                        app.send(SpeechJob::Unload);
                    }
                    app.voice = v;
                    app.update_player();
                    unsafe {
                        PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
                    }
                }
            }
            NEW => {
                app.stop();
                self.new_rule();
                self.scroll = app.u(462);
                self.layout(app);
                unsafe {
                    SetFocus(self.h(PATTERN));
                }
                set_text(
                    self.h(DETAILS),
                    "New draft. Save rule to add it, or test it without saving.",
                );
            }
            SAVE if self.kind == RULES => {
                let mut candidate = self.draft_rule()?;
                app.stop();
                if let Some(rules) = &mut self.rules {
                    let mut next = rules.clone();
                    let index = if let Some(index) = self.editing.filter(|i| *i < next.rules.len())
                    {
                        candidate.id = next.rules[index].id.clone();
                        next.rules[index] = candidate;
                        index
                    } else {
                        let index = next.rules.len();
                        next.rules.push(candidate);
                        index
                    };
                    next.save()?;
                    *rules = next;
                    self.editing = Some(index);
                }
                self.filter(app);
                self.load_rule();
                if let Some(index) = self.editing {
                    set_text(
                        self.h(EDITOR_HEADING),
                        &format!("Editing rule {} — changes apply after Save rule", index + 1),
                    );
                }
                set_text(self.h(DETAILS), "Rule saved.");
            }
            DELETE => {
                if let (Some(index), Some(rules)) = (self.editing, self.rules.as_mut())
                    && index < rules.rules.len()
                    && confirm(
                        self.hwnd,
                        "Remove pronunciation rule",
                        "Remove the selected rule? Other rules will be kept.",
                    )
                {
                    app.stop();
                    let mut next = rules.clone();
                    next.rules.remove(index);
                    next.save()?;
                    *rules = next;
                    self.new_rule();
                    self.filter(app);
                    set_text(self.h(DETAILS), "Rule removed.");
                }
            }
            TOGGLE => {
                if let (Some(index), Some(rules)) = (self.editing, self.rules.as_mut())
                    && index < rules.rules.len()
                {
                    app.stop();
                    let mut next = rules.clone();
                    next.rules[index].enabled = !next.rules[index].enabled;
                    next.save()?;
                    let enabled = next.rules[index].enabled;
                    *rules = next;
                    check(self.h(ENABLED), enabled);
                    self.filter(app);
                    set_text(
                        self.h(DETAILS),
                        "Rule enabled state saved. Other editor changes remain a draft.",
                    );
                }
            }
            RESET => {
                if confirm(
                    self.hwnd,
                    "Reset speech rules",
                    "Replace all speech rules with the defaults?",
                ) {
                    if let Some(rules) = &mut self.rules {
                        app.stop();
                        let mut next = rules.clone();
                        next.reset()?;
                        *rules = next;
                    }
                    self.new_rule();
                    self.filter(app);
                    set_text(self.h(DETAILS), "Default rules restored.");
                }
            }
            UP | DOWN => {
                if let (Some(index), Some(rules)) = (self.editing, self.rules.as_mut()) {
                    anyhow::ensure!(index < rules.rules.len(), "Select a rule first.");
                    let target = if id == UP {
                        index.saturating_sub(1)
                    } else {
                        (index + 1).min(rules.rules.len().saturating_sub(1))
                    };
                    app.stop();
                    let mut next = rules.clone();
                    next.rules.swap(index, target);
                    next.save()?;
                    *rules = next;
                    self.editing = Some(target);
                    self.filter(app);
                    set_text(
                        self.h(EDITOR_HEADING),
                        &format!(
                            "Editing rule {} — changes apply after Save rule",
                            target + 1
                        ),
                    );
                    set_text(self.h(DETAILS), "Rule order saved.");
                }
            }
            SPEAK_TEST => {
                let (output, _) = self.test_result()?;
                anyhow::ensure!(
                    !output.trim().is_empty(),
                    "Silent / skipped: nothing will be spoken."
                );
                app.preview(output, app.voice.clone())?;
                self.preview_sequence = Some(app.sequence);
                enable(self.h(STOP_TEST), true);
                unsafe {
                    SetTimer(self.hwnd, TIMER_PREVIEW_STATUS, 200, None);
                }
                set_text(
                    self.h(DETAILS),
                    "Preparing preview. Edit the sample or press Stop preview to cancel.",
                );
            }
            STOP_TEST => {
                app.stop();
                self.preview_sequence = None;
                unsafe {
                    KillTimer(self.hwnd, TIMER_PREVIEW_STATUS);
                }
                self.live_test();
            }
            SAVE if self.kind == OPTIONS => {
                let sleep = text(self.h(SLEEP))
                    .trim()
                    .parse::<u64>()
                    .context("Enter a whole number of minutes")?
                    .min(240);
                let pitch = text(self.h(PITCH))
                    .trim()
                    .parse::<i32>()
                    .context("Enter a numeric pitch")?
                    .clamp(-100, 100);
                let volume = text(self.h(VOLUME))
                    .trim()
                    .parse::<i32>()
                    .context("Enter a numeric volume")?
                    .clamp(-100, 100);
                let hotkey = text(self.h(GLOBAL_HOTKEY)).trim().to_string();
                let hotkey_enabled = checked(self.h(GLOBAL_HOTKEY_ENABLED));
                let old_hotkey = app.state.get("global_hotkey", "Ctrl+Alt+R".to_string());
                let old_hotkey_enabled = app.state.get("global_hotkey_enabled", true);
                // Registration validates syntax and conflicts before unrelated settings change.
                app.configure_global_hotkey(&hotkey, hotkey_enabled)?;
                let start_with_windows = checked(self.h(START_WITH_WINDOWS));
                if start_with_windows != self.startup_initial {
                    if let Err(error) = startup::set_enabled(start_with_windows) {
                        let _ = app.configure_global_hotkey(&old_hotkey, old_hotkey_enabled);
                        return Err(error);
                    }
                    self.startup_initial = start_with_windows;
                }
                app.state.set("global_hotkey", &hotkey)?;
                app.state.set("global_hotkey_enabled", hotkey_enabled)?;
                app.state.set("auto_scroll", checked(self.h(SCROLL)))?;
                app.state
                    .set("native_highlight_sentence", checked(self.h(SENTENCE)))?;
                app.state
                    .set("native_highlight_word", checked(self.h(WORD)))?;
                app.state.set("sleep_timer_minutes", sleep)?;
                app.state.set("pitch", format!("{pitch:+}Hz"))?;
                app.state.set("volume", format!("{volume:+}%"))?;
                app.stop_at = (sleep > 0)
                    .then(|| Instant::now() + std::time::Duration::from_secs(sleep * 60));
                unsafe {
                    PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub(super) fn open(app: &mut App, kind: i32) -> Result<()> {
    if !app.dialog.is_null() {
        unsafe {
            SetForegroundWindow(app.dialog);
        }
        return Ok(());
    }
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide("SpeakaloudRustDialog");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            ..Default::default()
        });
        let data = Box::into_raw(Box::new(RefCell::new(Dialog {
            hwnd: std::ptr::null_mut(),
            owner: app.hwnd,
            kind,
            controls: BTreeMap::new(),
            positions: vec![],
            visible: vec![],
            rules: None,
            editing: None,
            cancel: Arc::new(AtomicBool::new(false)),
            scroll: 0,
            height: 0,
            test_page: false,
            preview_sequence: None,
            startup_initial: false,
        })));
        let title = if kind == VOICES {
            "Voices & Audio"
        } else if kind == RULES {
            "Pronunciation & Speech Rules"
        } else {
            "Reading options"
        };
        let hwnd = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class.as_ptr(),
            wide(title).as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_VSCROLL | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            app.u(740),
            app.u(if kind == OPTIONS { 780 } else { 820 })
                .min(GetSystemMetrics(SM_CYSCREEN) - app.u(90)),
            app.hwnd,
            std::ptr::null_mut(),
            instance,
            data.cast(),
        );
        anyhow::ensure!(!hwnd.is_null(), "Creating settings window");
        app.dialog = hwnd;
        dark_title(hwnd, app.dark);
        (&*data).borrow_mut().create(app)?;
        EnableWindow(app.hwnd, 0);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        Ok(())
    }
}

pub(super) fn refresh(app: &mut App) {
    if let Some(cell) = unsafe { dialog_cell(app.dialog) }
        && let Ok(mut dialog) = cell.try_borrow_mut()
    {
        dialog.filter(app);
    }
}
pub(super) fn progress(app: &App, p: f64, message: &str) {
    if let Some(cell) = unsafe { dialog_cell(app.dialog) }
        && let Ok(dialog) = cell.try_borrow()
    {
        set_text(
            dialog.h(DETAILS),
            &format!(
                "{message}{}",
                if p > 0.0 {
                    format!(" ({p:.0}%)")
                } else {
                    String::new()
                }
            ),
        );
    }
}
unsafe fn dialog_cell<'a>(hwnd: HWND) -> Option<&'a RefCell<Dialog>> {
    if hwnd.is_null() {
        return None;
    }
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Dialog>).as_ref() }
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
            if let Some(cell) = dialog_cell(hwnd) {
                cell.borrow_mut().hwnd = hwnd;
            }
        }

        let result = dispatch_window_message(hwnd, message, wparam, lparam);
        if matches!(message, WM_SIZE | WM_MOUSEWHEEL | WM_VSCROLL | WM_COMMAND) {
            flush_paint(hwnd);
        }
        if matches!(
            message,
            WM_NCPAINT
                | WM_PAINT
                | WM_NCMOUSEMOVE
                | WM_NCLBUTTONUP
                | WM_MOUSEWHEEL
                | WM_VSCROLL
                | WM_SIZE
                | WM_COMMAND
        ) {
            fluent::scrollbars(hwnd);
        }
        result
    }
}

unsafe fn dispatch_window_message(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        if message == WM_NCDESTROY {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<Dialog>;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        let Some(cell) = dialog_cell(hwnd) else {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        };
        if message == WM_CLOSE {
            let owner = cell.borrow().owner;
            cell.borrow().cancel.store(true, Ordering::Release);
            if let Some(app) = app_cell(owner)
                && let Ok(mut app) = app.try_borrow_mut()
            {
                app.stop();
                app.dialog = std::ptr::null_mut();
                EnableWindow(owner, 1);
                SetForegroundWindow(owner);
            }
            DestroyWindow(hwnd);
            return 0;
        }
        let Ok(mut dialog) = cell.try_borrow_mut() else {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        };
        let Some(app_cell) = app_cell(dialog.owner) else {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        };
        let Ok(mut app) = app_cell.try_borrow_mut() else {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        };
        match message {
            WM_TIMER if wparam == TIMER_PREVIEW_STATUS => {
                if dialog.preview_sequence != Some(app.sequence) {
                    KillTimer(hwnd, TIMER_PREVIEW_STATUS);
                    dialog.preview_sequence = None;
                    dialog.live_test();
                } else if !app.synthesizing {
                    set_text(
                        dialog.h(DETAILS),
                        "Playing preview. Press Stop preview to cancel.",
                    );
                }
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(lparam as *mut MINMAXINFO);
                info.ptMinTrackSize.x = app.u(740);
                info.ptMinTrackSize.y = app.u(420);
            }
            WM_COMMAND => {
                if let Err(e) = dialog.command(
                    &mut app,
                    (wparam & 0xffff) as i32,
                    ((wparam >> 16) & 0xffff) as u32,
                ) {
                    set_text(dialog.h(DETAILS), &e.to_string());
                    app.error(e);
                }
            }
            WM_SIZE => dialog.layout(&app),
            WM_KEYDOWN if wparam == VK_ESCAPE as usize => {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            WM_MOUSEWHEEL => {
                dialog.scroll -= ((wparam >> 16) as i16 as i32) * app.u(60) / 120;
                dialog.layout(&app);
            }
            WM_VSCROLL => {
                let mut info = SCROLLINFO {
                    cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_ALL,
                    ..Default::default()
                };
                GetScrollInfo(hwnd, SB_VERT, &mut info);
                dialog.scroll = match (wparam & 0xffff) as i32 {
                    SB_LINEUP => dialog.scroll - app.u(35),
                    SB_LINEDOWN => dialog.scroll + app.u(35),
                    SB_PAGEUP => dialog.scroll - info.nPage as i32,
                    SB_PAGEDOWN => dialog.scroll + info.nPage as i32,
                    SB_THUMBTRACK | SB_THUMBPOSITION => info.nTrackPos,
                    _ => dialog.scroll,
                };
                dialog.layout(&app);
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN => {
                SetTextColor(wparam as HDC, if app.dark { 0xe8e8e8 } else { 0x181818 });
                SetBkColor(wparam as HDC, if app.dark { 0x202020 } else { 0xf6f6f6 });
                return app.brush as isize;
            }
            WM_ERASEBKGND => {
                FillRect(wparam as HDC, &client(hwnd), app.brush);
                return 1;
            }
            _ => {
                drop(app);
                drop(dialog);
                return DefWindowProcW(hwnd, message, wparam, lparam);
            }
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tester {
        dialog: Dialog,
        _root: tempfile::TempDir,
    }

    impl Tester {
        fn new() -> Self {
            let root = tempfile::Builder::new()
                .prefix("speaka-dialog-test-")
                .tempdir_in(std::env::current_dir().unwrap())
                .unwrap();
            let mut rules = Rules::load(root.path()).unwrap();
            rules.rules = vec![SpeechRule {
                pattern: "foo".into(),
                replacement: "foofoo".into(),
                label: "Saved rule".into(),
                kind: "dictionary".into(),
                enabled: true,
                ..Default::default()
            }];
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    wide("STATIC").as_ptr(),
                    wide("").as_ptr(),
                    WS_OVERLAPPED,
                    0,
                    0,
                    500,
                    500,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    GetModuleHandleW(std::ptr::null()),
                    std::ptr::null(),
                )
            };
            assert!(!hwnd.is_null());
            let mut controls = BTreeMap::new();
            for (id, value) in [
                (RULE_LABEL, "Draft"),
                (PATTERN, "foo"),
                (REPLACEMENT, "bar"),
                (TEST, "foo"),
            ] {
                controls.insert(
                    id,
                    child(hwnd, "EDIT", value, id, 0, std::ptr::null_mut()).unwrap(),
                );
            }
            for id in [RULE_TYPE, TEST_SCOPE] {
                controls.insert(
                    id,
                    combo(hwnd, &["first", "second"], id, std::ptr::null_mut()).unwrap(),
                );
            }
            for id in [ENABLED, WHOLE, SENSITIVE] {
                controls.insert(
                    id,
                    child(
                        hwnd,
                        "BUTTON",
                        "",
                        id,
                        BS_AUTOCHECKBOX as u32,
                        std::ptr::null_mut(),
                    )
                    .unwrap(),
                );
            }
            Self {
                dialog: Dialog {
                    hwnd,
                    owner: std::ptr::null_mut(),
                    kind: RULES,
                    controls,
                    positions: vec![],
                    visible: vec![],
                    rules: Some(rules),
                    editing: None,
                    cancel: Arc::new(AtomicBool::new(false)),
                    scroll: 0,
                    height: 0,
                    test_page: true,
                    preview_sequence: None,
                    startup_initial: false,
                },
                _root: root,
            }
        }
    }

    impl Drop for Tester {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.dialog.hwnd);
            }
        }
    }

    #[test]
    fn tester_isolates_unsaved_draft_and_never_mutates_saved_rules() {
        let tester = Tester::new();
        let dialog = &tester.dialog;
        assert_eq!(dialog.test_result().unwrap().0, "foofoo");
        select(dialog.h(TEST_SCOPE), 1);
        assert!(!checked(dialog.h(ENABLED)));
        assert_eq!(dialog.test_result().unwrap().0, "bar");
        assert_eq!(dialog.rules.as_ref().unwrap().apply("foo"), "foofoo");
        select(dialog.h(TEST_SCOPE), 0);
        assert_eq!(dialog.test_result().unwrap().0, "foofoo");
    }

    #[test]
    fn invalid_draft_blocks_only_draft_preview() {
        let tester = Tester::new();
        let dialog = &tester.dialog;
        select(dialog.h(RULE_TYPE), 1);
        set_text(dialog.h(PATTERN), "[");
        select(dialog.h(TEST_SCOPE), 1);
        assert!(dialog.test_result().is_err());
        select(dialog.h(TEST_SCOPE), 0);
        assert_eq!(dialog.test_result().unwrap().0, "foofoo");
    }

    #[test]
    fn draft_test_preserves_regex_whitespace_and_empty_replacement() {
        let tester = Tester::new();
        let dialog = &tester.dialog;
        select(dialog.h(RULE_TYPE), 1);
        select(dialog.h(TEST_SCOPE), 1);
        set_text(dialog.h(PATTERN), " foo ");
        set_text(dialog.h(TEST), " foo ");
        set_text(dialog.h(REPLACEMENT), "");
        assert_eq!(dialog.draft_rule().unwrap().pattern, " foo ");
        assert_eq!(dialog.test_result().unwrap().0, "");
        set_text(dialog.h(PATTERN), " ");
        assert!(dialog.draft_rule().is_err());
    }
}
