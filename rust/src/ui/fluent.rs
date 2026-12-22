use super::common::*;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ffi::c_void,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    UI::{
        Accessibility::*,
        Controls::*,
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::*,
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const PRIMARY: windows::core::PCWSTR = windows::core::w!("KeySpeak.Fluent.Primary");
const HOVER: windows::core::PCWSTR = windows::core::w!("KeySpeak.Fluent.Hover");
const SHELL: windows::core::PCWSTR = windows::core::w!("KeySpeak.Fluent.Shell");
const READER: windows::core::PCWSTR = windows::core::w!("KeySpeak.Fluent.Reader");
const ERROR: windows::core::PCWSTR = windows::core::w!("KeySpeak.Fluent.Error");
const ACTIVE_DOCUMENT: windows::core::PCWSTR = windows::core::w!("KeySpeak.Fluent.ActiveDocument");

const fn rgb(value: u32) -> COLORREF {
    (value & 0xff) << 16 | value & 0xff00 | value >> 16
}

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub chrome: COLORREF,
    pub panel: COLORREF,
    pub surface: COLORREF,
    pub hover: COLORREF,
    pub pressed: COLORREF,
    pub stroke: COLORREF,
    pub subtle_stroke: COLORREF,
    pub text: COLORREF,
    pub muted: COLORREF,
    pub disabled: COLORREF,
    pub accent: COLORREF,
    pub accent_hover: COLORREF,
    pub accent_pressed: COLORREF,
    pub on_accent: COLORREF,
    pub info: COLORREF,
    pub error: COLORREF,
    pub error_text: COLORREF,
    pub high_contrast: bool,
}

impl Palette {
    const fn standard(dark: bool) -> Self {
        if dark {
            Self {
                chrome: rgb(0x202020),
                panel: rgb(0x24262c),
                surface: rgb(0x292c35),
                hover: rgb(0x353a46),
                pressed: rgb(0x2f333d),
                stroke: rgb(0x4b505d),
                subtle_stroke: rgb(0x373c47),
                text: rgb(0xffffff),
                muted: rgb(0xd6d6d6),
                disabled: rgb(0x808080),
                accent: rgb(0x60cdff),
                accent_hover: rgb(0x7ad6ff),
                accent_pressed: rgb(0x42b9ef),
                on_accent: rgb(0x000000),
                info: rgb(0x203e55),
                error: rgb(0x442726),
                error_text: rgb(0xff99a4),
                high_contrast: false,
            }
        } else {
            Self {
                chrome: rgb(0xf3f5fa),
                panel: rgb(0xf6f7fb),
                surface: rgb(0xffffff),
                hover: rgb(0xf0f3fa),
                pressed: rgb(0xe8edf6),
                stroke: rgb(0xcbd2df),
                subtle_stroke: rgb(0xe1e5ef),
                text: rgb(0x242424),
                muted: rgb(0x616161),
                disabled: rgb(0x9e9e9e),
                accent: rgb(0x0f6cbd),
                accent_hover: rgb(0x115ea3),
                accent_pressed: rgb(0x0f548c),
                on_accent: rgb(0xffffff),
                info: rgb(0xeff6fc),
                error: rgb(0xfdf3f4),
                error_text: rgb(0xb10e1e),
                high_contrast: false,
            }
        }
    }
}

thread_local! {
    static COLORS: Cell<Palette> = const { Cell::new(Palette::standard(false)) };
    static VISUAL_FONTS: RefCell<BTreeMap<(u32, bool), HFONT>> = const { RefCell::new(BTreeMap::new()) };
}

pub(super) fn colors() -> Palette {
    COLORS.with(Cell::get)
}

pub(super) fn set_theme(dark: bool) {
    let mut palette = Palette::standard(dark);
    unsafe {
        let mut contrast = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        if SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            (&mut contrast as *mut HIGHCONTRASTW).cast(),
            0,
        ) != 0
            && contrast.dwFlags & HCF_HIGHCONTRASTON != 0
        {
            palette.chrome = GetSysColor(COLOR_WINDOW);
            palette.panel = palette.chrome;
            palette.surface = palette.chrome;
            palette.text = GetSysColor(COLOR_WINDOWTEXT);
            palette.muted = palette.text;
            palette.stroke = palette.text;
            palette.subtle_stroke = palette.text;
            palette.disabled = GetSysColor(COLOR_GRAYTEXT);
            palette.hover = GetSysColor(COLOR_BTNFACE);
            palette.pressed = palette.hover;
            palette.accent = GetSysColor(COLOR_HIGHLIGHT);
            palette.accent_hover = palette.accent;
            palette.accent_pressed = palette.accent;
            palette.on_accent = GetSysColor(COLOR_HIGHLIGHTTEXT);
            palette.info = palette.surface;
            palette.error = palette.surface;
            palette.error_text = palette.text;
            palette.high_contrast = true;
        }
    }
    COLORS.with(|value| value.set(palette));
}

pub(super) fn chrome(hwnd: HWND, dark: bool) {
    unsafe {
        let dark = dark as i32;
        let corners = DWMWCP_ROUND;
        let backdrop = if colors().high_contrast {
            DWMSBT_NONE
        } else {
            DWMSBT_MAINWINDOW
        };
        for (attribute, value) in [
            (DWMWA_USE_IMMERSIVE_DARK_MODE, dark),
            (DWMWA_WINDOW_CORNER_PREFERENCE, corners),
            (DWMWA_SYSTEMBACKDROP_TYPE, backdrop),
        ] {
            // Unsupported attributes leave Windows 10's solid native chrome intact.
            DwmSetWindowAttribute(
                hwnd,
                attribute as u32,
                (&value as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
        }
    }
}

pub(super) fn font(scale: f64, strong: bool) -> HFONT {
    static FAMILY: std::sync::OnceLock<&str> = std::sync::OnceLock::new();
    let family = FAMILY.get_or_init(|| {
        if std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)
            .is_some_and(|path| path.join("Fonts").join("SegUIVar.ttf").is_file())
        {
            "Segoe UI Variable Text"
        } else {
            "Segoe UI"
        }
    });
    unsafe {
        CreateFontW(
            -(14.0 * scale).round() as i32,
            0,
            0,
            0,
            if strong { FW_SEMIBOLD } else { FW_NORMAL } as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            wide(family).as_ptr(),
        )
    }
}

fn unit(hwnd: HWND, value: i32) -> i32 {
    (value * unsafe { GetDpiForWindow(hwnd) }.max(96) as i32 + 48) / 96
}

fn fill(dc: HDC, bounds: &RECT, color: COLORREF) {
    if super::renderer::fill(dc, bounds, color) {
        return;
    }
    unsafe {
        SetDCBrushColor(dc, color);
        FillRect(dc, bounds, GetStockObject(DC_BRUSH) as HBRUSH);
    }
}

pub(super) fn backdrop(dc: HDC, bounds: &RECT) {
    let p = colors();
    fill(dc, bounds, p.chrome);
    if p.high_contrast || bounds.right <= bounds.left || bounds.bottom <= bounds.top {
        return;
    }
    let dark = p.chrome == Palette::standard(true).chrome;
    let colors = if dark {
        [
            0x202020, 0x1d2638, 0x202020, 0x1d2827, 0x23283d, 0x28232e, 0x1c2923, 0x202635,
            0x302529,
        ]
    } else {
        [
            0xf5f6fa, 0xe9effb, 0xf5f5fa, 0xecf5f0, 0xeceafa, 0xf7edf3, 0xeaf4ee, 0xedf0fb,
            0xfaeef0,
        ]
    };
    if super::renderer::backdrop(dc, bounds, &colors.map(rgb)) {
        return;
    }
    let vertices: [TRIVERTEX; 9] = std::array::from_fn(|index| {
        let color = rgb(colors[index]);
        TRIVERTEX {
            x: bounds.left + (index % 3) as i32 * (bounds.right - bounds.left) / 2,
            y: bounds.top + (index / 3) as i32 * (bounds.bottom - bounds.top) / 2,
            Red: ((color & 255) << 8) as u16,
            Green: (((color >> 8) & 255) << 8) as u16,
            Blue: (((color >> 16) & 255) << 8) as u16,
            Alpha: 0,
        }
    });
    let triangles: [GRADIENT_TRIANGLE; 8] = std::array::from_fn(|index| {
        let cell = index / 2;
        let first = (cell / 2 * 3 + cell % 2) as u32;
        if index % 2 == 0 {
            GRADIENT_TRIANGLE {
                Vertex1: first,
                Vertex2: first + 1,
                Vertex3: first + 4,
            }
        } else {
            GRADIENT_TRIANGLE {
                Vertex1: first,
                Vertex2: first + 4,
                Vertex3: first + 3,
            }
        }
    });
    unsafe {
        GradientFill(
            dc,
            vertices.as_ptr(),
            9,
            triangles.as_ptr().cast(),
            8,
            GRADIENT_FILL_TRIANGLE,
        );
    }
}

pub(super) fn child_background(hwnd: HWND, dc: HDC) {
    let color = background(hwnd);
    let parent = unsafe { GetParent(hwnd) };
    if color == colors().chrome && !parent.is_null() {
        let origin = relative(parent, hwnd);
        unsafe {
            let saved = SaveDC(dc);
            SetViewportOrgEx(dc, -origin.left, -origin.top, std::ptr::null_mut());
            backdrop(dc, &client(parent));
            RestoreDC(dc, saved);
        }
    } else {
        fill(dc, &client(hwnd), color);
    }
}

fn visual_font(hwnd: HWND, heading: bool) -> HFONT {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    VISUAL_FONTS.with(|cache| {
        *cache
            .borrow_mut()
            .entry((dpi, heading))
            .or_insert_with(|| unsafe {
                if heading {
                    let mut description = LOGFONTW::default();
                    let font = SendMessageW(GetParent(hwnd), WM_GETFONT, 0, 0) as HFONT;
                    if !font.is_null() {
                        GetObjectW(
                            font,
                            std::mem::size_of::<LOGFONTW>() as i32,
                            (&mut description as *mut LOGFONTW).cast(),
                        );
                    } else {
                        let face = wide("Segoe UI");
                        description.lfFaceName[..face.len()].copy_from_slice(&face);
                    }
                    description.lfHeight = -(28 * dpi as i32 + 48) / 96;
                    description.lfWeight = FW_SEMIBOLD as i32;
                    CreateFontIndirectW(&description)
                } else {
                    let create = |family: &str| {
                        CreateFontW(
                            -(16 * dpi as i32 + 48) / 96,
                            0,
                            0,
                            0,
                            FW_NORMAL as i32,
                            0,
                            0,
                            0,
                            DEFAULT_CHARSET as u32,
                            OUT_DEFAULT_PRECIS as u32,
                            CLIP_DEFAULT_PRECIS as u32,
                            CLEARTYPE_QUALITY as u32,
                            DEFAULT_PITCH as u32,
                            wide(family).as_ptr(),
                        )
                    };
                    let font = create("Segoe Fluent Icons");
                    let dc = GetDC(hwnd);
                    let old = SelectObject(dc, font);
                    let mut family = [0u16; 64];
                    let length =
                        GetTextFaceW(dc, family.len() as i32, family.as_mut_ptr()).max(0) as usize;
                    SelectObject(dc, old);
                    ReleaseDC(hwnd, dc);
                    if String::from_utf16_lossy(&family[..length]).trim_end_matches('\0')
                        == "Segoe Fluent Icons"
                    {
                        font
                    } else {
                        DeleteObject(font);
                        create("Segoe MDL2 Assets")
                    }
                }
            })
    })
}

pub(super) fn cleanup_fonts() {
    VISUAL_FONTS.with(|cache| {
        for (_, font) in std::mem::take(&mut *cache.borrow_mut()) {
            unsafe {
                DeleteObject(font);
            }
        }
    });
}

pub(super) fn scrollbars(hwnd: HWND) {
    let p = colors();
    if p.high_contrast {
        return;
    }
    unsafe {
        let dc = GetWindowDC(hwnd);
        if dc.is_null() {
            return;
        }
        let saved = SaveDC(dc);
        let mut window = RECT::default();
        GetWindowRect(hwnd, &mut window);
        for (object, vertical) in [(OBJID_VSCROLL, true), (OBJID_HSCROLL, false)] {
            let mut info = SCROLLBARINFO {
                cbSize: std::mem::size_of::<SCROLLBARINFO>() as u32,
                ..Default::default()
            };
            if GetScrollBarInfo(hwnd, object, &mut info) == 0
                || info.rgstate[0] & STATE_SYSTEM_INVISIBLE != 0
            {
                continue;
            }
            let mut track = info.rcScrollBar;
            OffsetRect(&mut track, -window.left, -window.top);
            fill(dc, &track, p.panel);
            let mut thumb = track;
            if vertical {
                thumb.left += unit(hwnd, 5);
                thumb.right -= unit(hwnd, 5);
                thumb.top = track.top + info.xyThumbTop;
                thumb.bottom = track.top + info.xyThumbBottom;
            } else {
                thumb.top += unit(hwnd, 5);
                thumb.bottom -= unit(hwnd, 5);
                thumb.left = track.left + info.xyThumbTop;
                thumb.right = track.left + info.xyThumbBottom;
            }
            if thumb.right > thumb.left && thumb.bottom > thumb.top {
                rounded(dc, &thumb, p.stroke, p.stroke, unit(hwnd, 3));
            }
            let mut first = track;
            let mut last = track;
            if vertical {
                first.bottom = first.top + info.dxyLineButton;
                last.top = last.bottom - info.dxyLineButton;
            } else {
                first.right = first.left + info.dxyLineButton;
                last.left = last.right - info.dxyLineButton;
            }
            glyph(
                dc,
                hwnd,
                if vertical { 0xe70e } else { 0xe76b },
                &mut first,
                p.muted,
            );
            glyph(
                dc,
                hwnd,
                if vertical { 0xe70d } else { 0xe76c },
                &mut last,
                p.muted,
            );
        }
        RestoreDC(dc, saved);
        ReleaseDC(hwnd, dc);
    }
}

fn glyph(dc: HDC, hwnd: HWND, code: u16, bounds: &mut RECT, color: COLORREF) {
    if super::renderer::glyph(dc, visual_font(hwnd, false), code, bounds, color) {
        return;
    }
    unsafe {
        let old = SelectObject(dc, visual_font(hwnd, false));
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            &code,
            1,
            bounds,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(dc, old);
    }
}

fn control_icon(hwnd: HWND) -> Option<(u16, COLORREF, bool)> {
    let p = colors();
    let id = unsafe { GetDlgCtrlID(hwnd) };
    let value = text(hwnd);
    let (code, color, tile) = match id {
        super::MENU => (0xe700, 0, false),
        super::PREV_PAGE => (0xe76b, 0, false),
        super::NEXT_PAGE => (0xe76c, 0, false),
        super::LIBRARY => (0xe7bc, 0x168ac5, true),
        super::MODE => (
            if value.contains("Notepad") {
                0xe70f
            } else {
                0xe7c3
            },
            0x168ac5,
            true,
        ),
        super::OPEN => (0xe8e5, 0x0078d4, true),
        super::VOICES => (0xe7f6, 0x8661c5, true),
        super::RULES => (0xe794, 0xc18125, true),
        super::OPTIONS => (0xe713, 0x59758f, true),
        super::CLOSE_PDF => (0xe711, 0, false),
        super::THEME => (
            if value.starts_with("Dark") {
                0xe793
            } else {
                0xe790
            },
            0,
            false,
        ),
        super::PLAY => (
            if value.contains("Pause") {
                0xe769
            } else {
                0xe768
            },
            0,
            false,
        ),
        206 | 233 => (0xe768, 0, false),
        207 => (0xe896, 0, false),
        211 => (0xe72c, 0, false),
        228 => (0xe74e, 0, false),
        _ => return None,
    };
    Some((
        code,
        if tile && !p.high_contrast {
            rgb(color)
        } else {
            p.muted
        },
        tile && !p.high_contrast,
    ))
}

pub(super) fn welcome(hwnd: HWND, dc: HDC) {
    let p = colors();
    let bounds = client(hwnd);
    backdrop(dc, &bounds);
    let width = (bounds.right - unit(hwnd, 48)).min(unit(hwnd, 560));
    let x = (bounds.right - width) / 2;
    let y = (bounds.bottom / 2 - unit(hwnd, 125)).max(unit(hwnd, 16));
    let card = RECT {
        left: x,
        top: y,
        right: x + width,
        bottom: y + unit(hwnd, 250),
    };
    rounded(dc, &card, p.surface, p.subtle_stroke, unit(hwnd, 12));
    let mut icon = RECT {
        left: x + unit(hwnd, 24),
        top: y + unit(hwnd, 24),
        right: x + unit(hwnd, 64),
        bottom: y + unit(hwnd, 64),
    };
    rounded(dc, &icon, p.accent, p.accent, unit(hwnd, 10));
    glyph(dc, hwnd, 0xe736, &mut icon, p.on_accent);
    unsafe {
        let font = SelectObject(dc, visual_font(hwnd, true));
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, p.text);
        let mut title = RECT {
            left: x + unit(hwnd, 24),
            top: y + unit(hwnd, 78),
            right: card.right - unit(hwnd, 24),
            bottom: y + unit(hwnd, 122),
        };
        DrawTextW(
            dc,
            wide("Make room for a good read.").as_ptr(),
            -1,
            &mut title,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        SelectObject(dc, font);
    }
    let parent = unsafe { GetParent(hwnd) };
    let label = unsafe { GetDlgItem(parent, super::STATUS) };
    for (offset, value, color) in [
        (
            130,
            "Open a PDF or choose Notepad to write something.",
            p.muted,
        ),
        (174, "Your documents. Your voices. Your own pace.", p.text),
        (
            205,
            "Tip: click any PDF word to start reading from it.",
            p.muted,
        ),
    ] {
        let mut line = RECT {
            left: x + unit(hwnd, 24),
            top: y + unit(hwnd, offset),
            right: card.right - unit(hwnd, 24),
            bottom: y + unit(hwnd, offset + 24),
        };
        caption(dc, label, value, &mut line, color, DT_LEFT);
    }
}

fn rounded(dc: HDC, bounds: &RECT, background: COLORREF, stroke: COLORREF, radius: i32) {
    if super::renderer::rounded(dc, bounds, Some(background), stroke, radius, 1.0) {
        return;
    }
    unsafe {
        let brush = SelectObject(dc, GetStockObject(DC_BRUSH));
        let pen = SelectObject(dc, GetStockObject(DC_PEN));
        SetDCBrushColor(dc, background);
        SetDCPenColor(dc, stroke);
        RoundRect(
            dc,
            bounds.left,
            bounds.top,
            bounds.right,
            bounds.bottom,
            radius * 2,
            radius * 2,
        );
        SelectObject(dc, pen);
        SelectObject(dc, brush);
    }
}

fn caption(dc: HDC, hwnd: HWND, value: &str, bounds: &mut RECT, color: COLORREF, flags: u32) {
    let value = wide(value);
    unsafe {
        let font = SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT;
        let previous = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            value.as_ptr(),
            (value.len() - 1) as i32,
            bounds,
            flags | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SelectObject(dc, previous);
    }
}

fn relative(parent: HWND, child: HWND) -> RECT {
    let mut bounds = RECT::default();
    unsafe {
        GetWindowRect(child, &mut bounds);
        MapWindowPoints(
            std::ptr::null_mut(),
            parent,
            (&mut bounds as *mut RECT).cast(),
            2,
        );
    }
    bounds
}

pub(super) fn mark_shell(hwnd: HWND, canvas: HWND) {
    unsafe {
        SetPropW(hwnd, SHELL.as_ptr(), std::ptr::dangling_mut::<c_void>());
        SetPropW(hwnd, READER.as_ptr(), canvas);
    }
}

pub(super) fn primary(hwnd: HWND) {
    unsafe {
        SetPropW(hwnd, PRIMARY.as_ptr(), std::ptr::dangling_mut::<c_void>());
    }
    invalidate(hwnd);
}

pub(super) fn status_error(hwnd: HWND, error: bool) {
    unsafe {
        if error {
            SetPropW(hwnd, ERROR.as_ptr(), std::ptr::dangling_mut::<c_void>());
        } else {
            RemovePropW(hwnd, ERROR.as_ptr());
        }
        invalidate(GetParent(hwnd));
    }
}

pub(super) fn background(hwnd: HWND) -> COLORREF {
    let p = colors();
    unsafe {
        let parent = GetParent(hwnd);
        if matches!(
            GetDlgCtrlID(hwnd),
            super::PAGE | super::TOTAL | super::PAGE_GROUP
        ) {
            return p.surface;
        }
        if !GetPropW(parent, SHELL.as_ptr()).is_null() {
            match GetDlgCtrlID(hwnd) {
                super::BOOKMARK | super::CACHE | super::CONTENTS_TITLE => return p.panel,
                super::STATUS => {
                    return if GetPropW(hwnd, ERROR.as_ptr()).is_null() {
                        p.surface
                    } else {
                        p.error
                    };
                }
                super::SPEED_LABEL | super::VOICE_LABEL | super::NOTE_STATUS => {
                    return p.surface;
                }
                _ => {}
            }
            let play = GetDlgItem(parent, super::PLAY);
            if !play.is_null() && relative(parent, hwnd).top >= relative(parent, play).top {
                return p.surface;
            }
        }
    }
    p.chrome
}

pub(super) fn erase(hwnd: HWND, dc: HDC) {
    let bounds = client(hwnd);
    if super::renderer::present(dc, &bounds, |buffer| erase_content(hwnd, buffer)) {
        return;
    }
    erase_content(hwnd, dc);
}

fn erase_content(hwnd: HWND, dc: HDC) {
    let p = colors();
    let bounds = client(hwnd);
    backdrop(dc, &bounds);
    unsafe {
        if GetPropW(hwnd, SHELL.as_ptr()).is_null() {
            let mut child = GetWindow(hwnd, GW_CHILD);
            while !child.is_null() {
                let mut class = [0u16; 32];
                let len =
                    GetClassNameW(child, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
                if IsWindowVisible(child) != 0
                    && String::from_utf16_lossy(&class[..len]) == "LISTBOX"
                {
                    let mut card = relative(hwnd, child);
                    InflateRect(&mut card, unit(hwnd, 3), unit(hwnd, 3));
                    rounded(dc, &card, p.surface, p.subtle_stroke, unit(hwnd, 8));
                }
                child = GetWindow(child, GW_HWNDNEXT);
            }
            return;
        }
        let play = GetDlgItem(hwnd, super::PLAY);
        let status = GetDlgItem(hwnd, super::STATUS);
        let footer = RECT {
            left: unit(hwnd, 4),
            top: relative(hwnd, play).top.min(relative(hwnd, status).top) - unit(hwnd, 4),
            right: bounds.right - unit(hwnd, 4),
            bottom: bounds.bottom - unit(hwnd, 4),
        };
        rounded(dc, &footer, p.surface, p.subtle_stroke, unit(hwnd, 8));
        let books = GetDlgItem(hwnd, super::BOOKS);
        if IsWindowVisible(books) != 0 {
            let splitter = GetDlgItem(hwnd, super::SPLITTER);
            let pane = RECT {
                left: unit(hwnd, 4),
                top: relative(hwnd, books).top - unit(hwnd, 4),
                right: relative(hwnd, splitter).left,
                bottom: footer.top - unit(hwnd, 4),
            };
            rounded(dc, &pane, p.panel, p.panel, unit(hwnd, 8));
        }
        for child in [
            GetPropW(hwnd, READER.as_ptr()),
            GetDlgItem(hwnd, super::EDITOR),
        ] {
            if !child.is_null() && IsWindowVisible(child) != 0 {
                let mut card = relative(hwnd, child);
                InflateRect(&mut card, unit(hwnd, 4), unit(hwnd, 4));
                rounded(dc, &card, p.surface, p.subtle_stroke, unit(hwnd, 8));
            }
        }
        let mut badge = relative(hwnd, status);
        badge.left -= unit(hwnd, 20);
        badge.right += unit(hwnd, 4);
        let error = !GetPropW(status, ERROR.as_ptr()).is_null();
        rounded(
            dc,
            &badge,
            if error { p.error } else { p.surface },
            if error { p.error } else { p.surface },
            unit(hwnd, 4),
        );
        badge.right = badge.left + unit(hwnd, 20);
        caption(
            dc,
            status,
            if error { "!" } else { "i" },
            &mut badge,
            if error { p.error_text } else { p.muted },
            DT_CENTER,
        );
    }
}

pub(super) fn active_document(hwnd: HWND, index: Option<usize>) {
    unsafe {
        if let Some(index) = index {
            SetPropW(hwnd, ACTIVE_DOCUMENT.as_ptr(), (index + 1) as *mut c_void);
        } else {
            RemovePropW(hwnd, ACTIVE_DOCUMENT.as_ptr());
        }
    }
    invalidate(hwnd);
}

pub(super) fn draw_list(item: &DRAWITEMSTRUCT) {
    let saved = unsafe { SaveDC(item.hDC) };
    let p = colors();
    let hwnd = item.hwndItem;
    let selected = item.itemState & ODS_SELECTED != 0;
    let active = item.itemID != u32::MAX
        && unsafe { GetPropW(hwnd, ACTIVE_DOCUMENT.as_ptr()) } as usize == item.itemID as usize + 1;
    let highlighted = selected || active;
    fill(item.hDC, &item.rcItem, p.surface);
    let mut row = item.rcItem;
    unsafe {
        InflateRect(&mut row, -unit(hwnd, 4), -unit(hwnd, 2));
    }
    let (background, foreground) = if highlighted && p.high_contrast {
        (p.accent, p.on_accent)
    } else if active || selected && unsafe { GetDlgCtrlID(hwnd) } != super::BOOKS {
        (p.info, p.text)
    } else if selected {
        (p.hover, p.text)
    } else {
        (p.surface, p.text)
    };
    rounded(item.hDC, &row, background, background, unit(hwnd, 4));
    if active || selected && unsafe { GetDlgCtrlID(hwnd) } != super::BOOKS {
        let marker = RECT {
            left: row.left,
            top: row.top + unit(hwnd, 6),
            right: row.left + unit(hwnd, 3),
            bottom: row.bottom - unit(hwnd, 6),
        };
        fill(
            item.hDC,
            &marker,
            if p.high_contrast {
                p.on_accent
            } else {
                p.accent
            },
        );
    }
    if item.itemID != u32::MAX {
        unsafe {
            let combo = item.CtlType == ODT_COMBOBOX;
            let len = SendMessageW(
                hwnd,
                if combo {
                    CB_GETLBTEXTLEN
                } else {
                    LB_GETTEXTLEN
                },
                item.itemID as usize,
                0,
            );
            if (0..=65536).contains(&len) {
                let mut value = vec![0u16; len as usize + 1];
                SendMessageW(
                    hwnd,
                    if combo { CB_GETLBTEXT } else { LB_GETTEXT },
                    item.itemID as usize,
                    value.as_mut_ptr() as isize,
                );
                let mut text_bounds = row;
                text_bounds.left += unit(hwnd, 12);
                if GetDlgCtrlID(hwnd) == super::BOOKS {
                    let reveal = unit(hwnd, 24) * library_reveal(hwnd, item.itemID as usize) / 8;
                    if reveal > 0 {
                        let clip = SaveDC(item.hDC);
                        IntersectClipRect(
                            item.hDC,
                            row.left + unit(hwnd, 4),
                            row.top,
                            row.left + unit(hwnd, 4) + reveal,
                            row.bottom,
                        );
                        let mut close_bounds = row;
                        close_bounds.left += unit(hwnd, 4) + reveal - unit(hwnd, 24);
                        close_bounds.right = close_bounds.left + unit(hwnd, 24);
                        glyph(item.hDC, hwnd, 0xe711, &mut close_bounds, foreground);
                        RestoreDC(item.hDC, clip);
                    }
                    text_bounds.left += reveal;
                }
                text_bounds.right -= unit(hwnd, 8);
                caption(
                    item.hDC,
                    hwnd,
                    &String::from_utf16_lossy(&value[..len as usize]),
                    &mut text_bounds,
                    foreground,
                    DT_LEFT,
                );
            }
        }
    }
    if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
        unsafe {
            DrawFocusRect(item.hDC, &row);
        }
    }
    unsafe {
        RestoreDC(item.hDC, saved);
    }
}

pub(super) fn install(hwnd: HWND, class: &str) {
    let kind = match class {
        "STATIC" if unsafe { GetDlgCtrlID(hwnd) } == super::PAGE_GROUP => 5,
        "BUTTON" => {
            let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32 & BS_TYPEMASK as u32;
            match style {
                value if value == BS_PUSHBUTTON as u32 || value == BS_DEFPUSHBUTTON as u32 => 1,
                value if value == BS_AUTOCHECKBOX as u32 => 4,
                _ => return,
            }
        }
        "COMBOBOX" => 2,
        "msctls_trackbar32" => 3,
        "LISTBOX" => {
            unsafe {
                SendMessageW(hwnd, LB_SETITEMHEIGHT, 0, unit(hwnd, 32) as isize);
            }
            return;
        }
        _ => return,
    };
    unsafe {
        if kind == 2 {
            SendMessageW(hwnd, CB_SETITEMHEIGHT, usize::MAX, unit(hwnd, 24) as isize);
            SendMessageW(hwnd, CB_SETITEMHEIGHT, 0, unit(hwnd, 32) as isize);
        }
        SetWindowSubclass(hwnd, Some(control_proc), 3, kind);
    }
}

fn focus(dc: HDC, hwnd: HWND, bounds: &RECT) {
    unsafe {
        if GetFocus() == hwnd
            && SendMessageW(hwnd, WM_QUERYUISTATE, 0, 0) & UISF_HIDEFOCUS as isize == 0
        {
            let mut inner = *bounds;
            InflateRect(&mut inner, -unit(hwnd, 3), -unit(hwnd, 3));
            let palette = colors();
            let color = if !GetPropW(hwnd, PRIMARY.as_ptr()).is_null() && IsWindowEnabled(hwnd) != 0
            {
                palette.on_accent
            } else {
                palette.text
            };
            if super::renderer::rounded(
                dc,
                &inner,
                None,
                color,
                unit(hwnd, 3),
                unit(hwnd, 2) as f32,
            ) {
                return;
            }
            let pen = CreatePen(PS_SOLID, unit(hwnd, 2), color);
            let old_pen = SelectObject(dc, pen);
            let old_brush = SelectObject(dc, GetStockObject(HOLLOW_BRUSH));
            RoundRect(
                dc,
                inner.left,
                inner.top,
                inner.right,
                inner.bottom,
                unit(hwnd, 6),
                unit(hwnd, 6),
            );
            SelectObject(dc, old_brush);
            SelectObject(dc, old_pen);
            DeleteObject(pen);
        }
    }
}

fn paint_control(hwnd: HWND, dc: HDC, kind: usize) {
    let p = colors();
    let bounds = client(hwnd);
    child_background(hwnd, dc);
    unsafe {
        if kind == 5 {
            rounded(dc, &bounds, p.surface, p.stroke, unit(hwnd, 4));
            return;
        }
        if kind == 4 {
            let enabled = IsWindowEnabled(hwnd) != 0;
            let on = SendMessageW(hwnd, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
            rounded(dc, &bounds, p.surface, p.subtle_stroke, unit(hwnd, 4));
            let mut label = bounds;
            label.left += unit(hwnd, 10);
            label.right -= unit(hwnd, 60);
            caption(
                dc,
                hwnd,
                &text(hwnd),
                &mut label,
                if enabled { p.text } else { p.disabled },
                DT_LEFT,
            );
            let track = RECT {
                left: bounds.right - unit(hwnd, 50),
                right: bounds.right - unit(hwnd, 10),
                top: bounds.bottom / 2 - unit(hwnd, 10),
                bottom: bounds.bottom / 2 + unit(hwnd, 10),
            };
            let active = enabled && on;
            rounded(
                dc,
                &track,
                if active { p.accent } else { p.surface },
                if active { p.accent } else { p.muted },
                unit(hwnd, 10),
            );
            let center = if on {
                track.right - unit(hwnd, 10)
            } else {
                track.left + unit(hwnd, 10)
            };
            let knob = RECT {
                left: center - unit(hwnd, 6),
                right: center + unit(hwnd, 6),
                top: bounds.bottom / 2 - unit(hwnd, 6),
                bottom: bounds.bottom / 2 + unit(hwnd, 6),
            };
            rounded(
                dc,
                &knob,
                if active { p.on_accent } else { p.muted },
                if active { p.on_accent } else { p.muted },
                unit(hwnd, 6),
            );
            focus(dc, hwnd, &bounds);
            return;
        }
        if kind == 3 {
            let mut channel = RECT::default();
            let mut thumb = RECT::default();
            SendMessageW(
                hwnd,
                TBM_GETCHANNELRECT,
                0,
                (&mut channel as *mut RECT) as isize,
            );
            SendMessageW(
                hwnd,
                TBM_GETTHUMBRECT,
                0,
                (&mut thumb as *mut RECT) as isize,
            );
            let y = (thumb.top + thumb.bottom) / 2;
            let x = (thumb.left + thumb.right) / 2;
            let track = RECT {
                left: channel.left,
                top: y - unit(hwnd, 2),
                right: channel.right,
                bottom: y + unit(hwnd, 2),
            };
            rounded(dc, &track, p.stroke, p.stroke, unit(hwnd, 2));
            rounded(
                dc,
                &RECT { right: x, ..track },
                p.accent,
                p.accent,
                unit(hwnd, 2),
            );
            let radius = unit(hwnd, 8);
            let circle = RECT {
                left: x - radius,
                top: y - radius,
                right: x + radius,
                bottom: y + radius,
            };
            rounded(dc, &circle, p.surface, p.stroke, radius);
            let radius = unit(hwnd, 4);
            rounded(
                dc,
                &RECT {
                    left: x - radius,
                    top: y - radius,
                    right: x + radius,
                    bottom: y + radius,
                },
                if IsWindowEnabled(hwnd) != 0 {
                    p.accent
                } else {
                    p.disabled
                },
                p.surface,
                radius,
            );
            focus(dc, hwnd, &bounds);
            return;
        }
        let enabled = IsWindowEnabled(hwnd) != 0;
        let primary = !GetPropW(hwnd, PRIMARY.as_ptr()).is_null();
        let hover = !GetPropW(hwnd, HOVER.as_ptr()).is_null();
        let pressed = kind == 1 && SendMessageW(hwnd, BM_GETSTATE, 0, 0) & BST_PUSHED as isize != 0;
        let fill = if !enabled {
            p.surface
        } else if primary {
            if pressed {
                p.accent_pressed
            } else if hover {
                p.accent_hover
            } else {
                p.accent
            }
        } else if pressed {
            p.pressed
        } else if hover {
            p.hover
        } else {
            p.surface
        };
        let foreground = if !enabled {
            p.disabled
        } else if primary {
            p.on_accent
        } else {
            p.text
        };
        rounded(
            dc,
            &bounds,
            fill,
            if primary && enabled { fill } else { p.stroke },
            unit(hwnd, 4),
        );
        let mut text_bounds = bounds;
        text_bounds.left += unit(hwnd, 6);
        text_bounds.right -= unit(
            hwnd,
            if kind == 2 || GetDlgCtrlID(hwnd) == super::MENU {
                28
            } else {
                6
            },
        );
        if let Some((code, color, tile)) = control_icon(hwnd) {
            let icon_only = kind == 1
                && matches!(
                    GetDlgCtrlID(hwnd),
                    super::LIBRARY
                        | super::OPEN
                        | super::VOICES
                        | super::RULES
                        | super::THEME
                        | super::OPTIONS
                        | super::CLOSE_PDF
                        | super::PREV_PAGE
                        | super::NEXT_PAGE
                );
            let icon_left = if icon_only {
                (bounds.right - unit(hwnd, 20)) / 2
            } else {
                unit(hwnd, 8)
            };
            let mut icon = RECT {
                left: icon_left,
                right: icon_left + unit(hwnd, 20),
                top: (bounds.bottom - unit(hwnd, 20)) / 2,
                bottom: (bounds.bottom + unit(hwnd, 20)) / 2,
            };
            if tile && enabled {
                rounded(dc, &icon, color, color, unit(hwnd, 4));
            }
            glyph(
                dc,
                hwnd,
                code,
                &mut icon,
                if !enabled {
                    p.disabled
                } else if tile {
                    rgb(0xffffff)
                } else {
                    foreground
                },
            );
            if icon_only {
                focus(dc, hwnd, &bounds);
                return;
            }
            text_bounds.left = unit(hwnd, 34);
        }
        caption(
            dc,
            hwnd,
            &text(hwnd),
            &mut text_bounds,
            foreground,
            if kind == 2 || control_icon(hwnd).is_some() {
                DT_LEFT
            } else {
                DT_CENTER
            },
        );
        if kind == 2 || GetDlgCtrlID(hwnd) == super::MENU {
            let x = bounds.right - unit(hwnd, 15);
            let y = bounds.bottom / 2;
            if !super::renderer::lines(
                dc,
                &[
                    (x - unit(hwnd, 4), y - unit(hwnd, 2)),
                    (x, y + unit(hwnd, 2)),
                    (x + unit(hwnd, 4), y - unit(hwnd, 2)),
                ],
                foreground,
                unit(hwnd, 1) as f32,
            ) {
                let pen = CreatePen(PS_SOLID, unit(hwnd, 1), foreground);
                let previous = SelectObject(dc, pen);
                MoveToEx(
                    dc,
                    x - unit(hwnd, 4),
                    y - unit(hwnd, 2),
                    std::ptr::null_mut(),
                );
                LineTo(dc, x, y + unit(hwnd, 2));
                LineTo(dc, x + unit(hwnd, 4), y - unit(hwnd, 2));
                SelectObject(dc, previous);
                DeleteObject(pen);
            }
        }
        focus(dc, hwnd, &bounds);
    }
}

unsafe extern "system" fn control_proc(
    hwnd: HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    kind: usize,
) -> isize {
    unsafe {
        match message {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                let saved = SaveDC(dc);
                paint_control(hwnd, dc, kind);
                RestoreDC(dc, saved);
                EndPaint(hwnd, &paint);
                return 0;
            }
            WM_PRINTCLIENT => {
                let saved = SaveDC(wparam as HDC);
                paint_control(hwnd, wparam as HDC, kind);
                RestoreDC(wparam as HDC, saved);
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_MOUSEMOVE => {
                if GetPropW(hwnd, HOVER.as_ptr()).is_null() {
                    SetPropW(hwnd, HOVER.as_ptr(), std::ptr::dangling_mut::<c_void>());
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut track);
                    invalidate(hwnd);
                }
            }
            WM_MOUSELEAVE => {
                RemovePropW(hwnd, HOVER.as_ptr());
                invalidate(hwnd);
            }
            _ => {}
        }
        let result = DefSubclassProc(hwnd, message, wparam, lparam);
        if matches!(
            message,
            WM_ENABLE
                | WM_SETTEXT
                | WM_SETFONT
                | WM_THEMECHANGED
                | WM_SETFOCUS
                | WM_KILLFOCUS
                | WM_UPDATEUISTATE
                | WM_LBUTTONDOWN
                | WM_LBUTTONUP
                | WM_KEYDOWN
                | WM_KEYUP
                | BM_SETSTATE
                | BM_SETCHECK
                | CB_SETCURSEL
                | TBM_SETPOS
        ) {
            invalidate(hwnd);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_status_matches_footer_and_errors_keep_feedback() {
        unsafe {
            let parent = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("Status theme test").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                400,
                300,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            assert!(!parent.is_null());
            mark_shell(parent, std::ptr::null_mut());
            let status = label(
                parent,
                "Reading...",
                super::super::STATUS,
                std::ptr::null_mut(),
            )
            .unwrap();
            for dark in [false, true] {
                set_theme(dark);
                assert_eq!(background(status), colors().surface);
                status_error(status, true);
                assert_eq!(background(status), colors().error);
                status_error(status, false);
                assert_eq!(background(status), colors().surface);
            }
            DestroyWindow(parent);
        }
    }

    #[test]
    fn styled_items_keep_strings_and_switches_keep_native_state() {
        unsafe {
            let parent = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("Fluent controls test").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                400,
                300,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            assert!(!parent.is_null());
            let checkbox = child(
                parent,
                "BUTTON",
                "Enabled",
                1,
                BS_AUTOCHECKBOX as u32,
                std::ptr::null_mut(),
            )
            .unwrap();
            SendMessageW(checkbox, WM_MOUSEMOVE, 0, 1);
            assert!(!GetPropW(checkbox, HOVER.as_ptr()).is_null());
            SendMessageW(checkbox, BM_SETCHECK, BST_CHECKED as usize, 0);
            assert!(checked(checkbox));
            SendMessageW(checkbox, BM_CLICK, 0, 0);
            assert!(!checked(checkbox));
            let list = child(
                parent,
                "LISTBOX",
                "",
                2,
                LBS_NOTIFY as u32,
                std::ptr::null_mut(),
            )
            .unwrap();
            list_add(list, "A readable bookmark");
            list_select(list, 0);
            assert_eq!(SendMessageW(list, LB_GETCOUNT, 0, 0), 1);
            let mut value = [0u16; 64];
            let len = SendMessageW(list, LB_GETTEXT, 0, value.as_mut_ptr() as isize);
            assert_eq!(
                String::from_utf16_lossy(&value[..len as usize]),
                "A readable bookmark"
            );
            let style = GetWindowLongPtrW(list, GWL_STYLE) as u32;
            assert_ne!(style & LBS_OWNERDRAWFIXED as u32, 0);
            assert_ne!(style & LBS_HASSTRINGS as u32, 0);
            let dropdown =
                combo(parent, &["PDF Reader", "Notepad"], 3, std::ptr::null_mut()).unwrap();
            select(dropdown, 1);
            assert_eq!(text(dropdown), "Notepad");
            let style = GetWindowLongPtrW(dropdown, GWL_STYLE) as u32;
            assert_ne!(style & CBS_OWNERDRAWFIXED as u32, 0);
            assert_ne!(style & CBS_HASSTRINGS as u32, 0);
            DestroyWindow(parent);
        }
    }

    #[test]
    fn ambient_backdrop_renders_color_and_high_contrast_stays_solid() {
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, 128, 128);
            assert!(!bitmap.is_null());
            let old = SelectObject(dc, bitmap);
            let bounds = RECT {
                left: 0,
                top: 0,
                right: 128,
                bottom: 128,
            };
            for dark in [false, true] {
                let mut palette = Palette::standard(dark);
                COLORS.with(|colors| colors.set(palette));
                backdrop(dc, &bounds);
                assert_ne!(GetPixel(dc, 10, 10), GetPixel(dc, 110, 110));
                palette.high_contrast = true;
                COLORS.with(|colors| colors.set(palette));
                backdrop(dc, &bounds);
                assert_eq!(GetPixel(dc, 10, 10), palette.chrome);
                assert_eq!(GetPixel(dc, 110, 110), palette.chrome);
            }
            COLORS.with(|colors| colors.set(Palette::standard(false)));
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
        }
    }

    #[test]
    fn active_library_document_stays_highlighted_when_browsing_another_row() {
        unsafe {
            let parent = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("Library highlight test").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                400,
                300,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            let list = child(
                parent,
                "LISTBOX",
                "",
                super::super::BOOKS,
                LBS_HASSTRINGS as u32 | LBS_OWNERDRAWFIXED as u32,
                std::ptr::null_mut(),
            )
            .unwrap();
            list_add(list, "Current document");
            list_add(list, "Another document");
            active_document(list, Some(0));
            SendMessageW(list, LB_SETCURSEL, 1, 0);
            let screen = GetDC(parent);
            let dc = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, unit(list, 220), unit(list, 32));
            let previous = SelectObject(dc, bitmap);
            let mut item = DRAWITEMSTRUCT {
                CtlType: ODT_LISTBOX,
                hwndItem: list,
                hDC: dc,
                rcItem: RECT {
                    right: unit(list, 220),
                    bottom: unit(list, 32),
                    ..Default::default()
                },
                ..Default::default()
            };
            for dark in [false, true] {
                COLORS.with(|colors| colors.set(Palette::standard(dark)));
                item.itemID = 0;
                item.itemState = 0;
                draw_list(&item);
                assert_eq!(GetPixel(dc, unit(list, 5), unit(list, 16)), colors().accent);
                item.itemID = 1;
                item.itemState = ODS_SELECTED;
                draw_list(&item);
                assert_eq!(GetPixel(dc, unit(list, 5), unit(list, 16)), colors().hover);
            }
            active_document(list, None);
            item.itemID = 0;
            item.itemState = 0;
            draw_list(&item);
            assert_eq!(
                GetPixel(dc, unit(list, 5), unit(list, 16)),
                colors().surface
            );
            SelectObject(dc, previous);
            DeleteObject(bitmap);
            DeleteDC(dc);
            ReleaseDC(parent, screen);
            DestroyWindow(parent);
        }
    }

    fn luminance(value: COLORREF) -> f64 {
        let linear = |value: u32| {
            let value = value as f64 / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(value & 255)
            + 0.7152 * linear(value >> 8 & 255)
            + 0.0722 * linear(value >> 16 & 255)
    }

    #[test]
    fn fluent_text_and_feedback_meet_normal_text_contrast() {
        for dark in [false, true] {
            let p = Palette::standard(dark);
            for (foreground, background) in [
                (p.text, p.chrome),
                (p.text, p.surface),
                (p.muted, p.surface),
                (p.on_accent, p.accent),
                (p.on_accent, p.accent_hover),
                (p.on_accent, p.accent_pressed),
                (p.text, p.info),
                (p.error_text, p.error),
            ] {
                let a = luminance(foreground);
                let b = luminance(background);
                assert!(
                    (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5,
                    "Insufficient contrast in dark={dark}"
                );
            }
        }
    }
}
