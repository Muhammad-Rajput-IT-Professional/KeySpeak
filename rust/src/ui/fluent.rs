use super::common::*;
use std::{cell::Cell, ffi::c_void};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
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
                panel: rgb(0x272727),
                surface: rgb(0x2d2d2d),
                hover: rgb(0x383838),
                pressed: rgb(0x323232),
                stroke: rgb(0x525252),
                subtle_stroke: rgb(0x3d3d3d),
                text: rgb(0xffffff),
                muted: rgb(0xd6d6d6),
                disabled: rgb(0x808080),
                accent: rgb(0x479ef5),
                accent_hover: rgb(0x62abf5),
                accent_pressed: rgb(0x2886de),
                on_accent: rgb(0x000000),
                info: rgb(0x203e55),
                error: rgb(0x442726),
                error_text: rgb(0xff99a4),
                high_contrast: false,
            }
        } else {
            Self {
                chrome: rgb(0xf3f3f3),
                panel: rgb(0xf9f9f9),
                surface: rgb(0xffffff),
                hover: rgb(0xf5f5f5),
                pressed: rgb(0xebebeb),
                stroke: rgb(0xd1d1d1),
                subtle_stroke: rgb(0xe5e5e5),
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
    unsafe {
        SetDCBrushColor(dc, color);
        FillRect(dc, bounds, GetStockObject(DC_BRUSH) as HBRUSH);
    }
}

fn rounded(dc: HDC, bounds: &RECT, background: COLORREF, stroke: COLORREF, radius: i32) {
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
                super::SENTENCE_LABEL | super::SPEED_LABEL | super::NOTE_STATUS => {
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
    let p = colors();
    let bounds = client(hwnd);
    fill(dc, &bounds, p.chrome);
    unsafe {
        if GetPropW(hwnd, SHELL.as_ptr()).is_null() {
            return;
        }
        let play = GetDlgItem(hwnd, super::PLAY);
        let footer = RECT {
            left: unit(hwnd, 4),
            top: relative(hwnd, play).top - unit(hwnd, 4),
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
        let status = GetDlgItem(hwnd, super::STATUS);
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

pub(super) fn draw_list(item: &DRAWITEMSTRUCT) {
    let saved = unsafe { SaveDC(item.hDC) };
    let p = colors();
    let hwnd = item.hwndItem;
    let selected = item.itemState & ODS_SELECTED != 0;
    fill(item.hDC, &item.rcItem, p.surface);
    let mut row = item.rcItem;
    unsafe {
        InflateRect(&mut row, -unit(hwnd, 4), -unit(hwnd, 2));
    }
    let (background, foreground) = if selected && p.high_contrast {
        (p.accent, p.on_accent)
    } else if selected {
        (p.info, p.text)
    } else {
        (p.surface, p.text)
    };
    rounded(item.hDC, &row, background, background, unit(hwnd, 4));
    if selected {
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
            let len = SendMessageW(hwnd, LB_GETTEXTLEN, item.itemID as usize, 0);
            if (0..=65536).contains(&len) {
                let mut value = vec![0u16; len as usize + 1];
                SendMessageW(
                    hwnd,
                    LB_GETTEXT,
                    item.itemID as usize,
                    value.as_mut_ptr() as isize,
                );
                let mut text_bounds = row;
                text_bounds.left += unit(hwnd, 12);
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
        "BUTTON" => {
            let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32 & BS_TYPEMASK as u32;
            if style != BS_PUSHBUTTON as u32 && style != BS_DEFPUSHBUTTON as u32 {
                return;
            }
            1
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
    fill(dc, &bounds, background(hwnd));
    unsafe {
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
        text_bounds.right -= unit(hwnd, if kind == 2 { 28 } else { 6 });
        caption(
            dc,
            hwnd,
            &text(hwnd),
            &mut text_bounds,
            foreground,
            if kind == 2 { DT_LEFT } else { DT_CENTER },
        );
        if kind == 2 {
            let x = bounds.right - unit(hwnd, 15);
            let y = bounds.bottom / 2;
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
    fn styled_lists_keep_strings_and_checkboxes_keep_native_rendering() {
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
            assert!(GetPropW(checkbox, HOVER.as_ptr()).is_null());
            SendMessageW(checkbox, BM_SETCHECK, BST_CHECKED as usize, 0);
            assert!(checked(checkbox));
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
