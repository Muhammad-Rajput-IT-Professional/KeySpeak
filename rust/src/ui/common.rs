use anyhow::{Context, Result};
use std::{ffi::c_void, path::PathBuf};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{
        DataExchange::*,
        LibraryLoader::GetModuleHandleW,
        Memory::*,
        Ole::CF_UNICODETEXT,
        SystemServices::{SS_ENDELLIPSIS, SS_LEFT, SS_NOPREFIX},
    },
    UI::{
        Controls::Dialogs::*,
        Controls::*,
        Input::KeyboardAndMouse::*,
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

pub struct PopupMenu(pub HMENU);

impl PopupMenu {
    pub fn new() -> Result<Self> {
        let menu = unsafe { CreatePopupMenu() };
        anyhow::ensure!(!menu.is_null(), "Could not create Menu");
        Ok(Self(menu))
    }
    pub fn item(&self, id: i32, title: &str, flags: u32) -> Result<()> {
        anyhow::ensure!(
            unsafe { AppendMenuW(self.0, MF_STRING | flags, id as usize, wide(title).as_ptr()) }
                != 0,
            "Could not add menu action"
        );
        Ok(())
    }
    pub fn submenu(&self, title: &str, submenu: Self) -> Result<()> {
        anyhow::ensure!(
            unsafe { AppendMenuW(self.0, MF_POPUP, submenu.0 as usize, wide(title).as_ptr()) } != 0,
            "Could not add submenu"
        );
        std::mem::forget(submenu);
        Ok(())
    }
}

impl Drop for PopupMenu {
    fn drop(&mut self) {
        unsafe {
            DestroyMenu(self.0);
        }
    }
}
pub fn set_text(hwnd: HWND, value: &str) {
    unsafe {
        SetWindowTextW(hwnd, wide(value).as_ptr());
    }
}
pub fn text(hwnd: HWND) -> String {
    unsafe {
        let mut buf = vec![0u16; GetWindowTextLengthW(hwnd).max(0) as usize + 1];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&buf[..len])
    }
}
pub fn show(hwnd: HWND, visible: bool) {
    unsafe {
        ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
    }
}
pub fn enable(hwnd: HWND, enabled: bool) {
    unsafe {
        EnableWindow(hwnd, enabled as i32);
    }
}
pub fn control() -> bool {
    unsafe { GetKeyState(VK_CONTROL as i32) < 0 }
}
pub fn shift() -> bool {
    unsafe { GetKeyState(VK_SHIFT as i32) < 0 }
}
pub fn pos(hwnd: HWND, x: i32, y: i32, width: i32, height: i32) {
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
pub fn invalidate(hwnd: HWND) {
    unsafe {
        InvalidateRect(hwnd, std::ptr::null(), 0);
    }
}
pub fn flush_paint(hwnd: HWND) {
    unsafe {
        RedrawWindow(
            hwnd,
            std::ptr::null(),
            std::ptr::null_mut(),
            RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_UPDATENOW | RDW_ALLCHILDREN,
        );
    }
}

pub fn protect_scrolling(hwnd: HWND) {
    unsafe {
        SetWindowSubclass(hwnd, Some(scroll_paint_proc), 2, 0);
    }
}

unsafe extern "system" fn scroll_paint_proc(
    hwnd: HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    _data: usize,
) -> isize {
    let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    if matches!(
        message,
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL | WM_VSCROLL | WM_HSCROLL
    ) {
        flush_paint(hwnd);
    }
    if matches!(
        message,
        WM_NCPAINT
            | WM_PAINT
            | WM_NCMOUSEMOVE
            | WM_NCLBUTTONUP
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
            | WM_VSCROLL
            | WM_HSCROLL
    ) {
        super::fluent::scrollbars(hwnd);
    }
    result
}

pub const SIDEBAR_RESIZE: u32 = WM_APP + 70;
pub const LIBRARY_CLOSE: u32 = WM_APP + 72;
const LIBRARY_ANIMATION: usize = 81;
const LIBRARY_ROW: windows::core::PCWSTR = windows::core::w!("KeySpeak.Library.HoverRow");
const LIBRARY_REVEAL: windows::core::PCWSTR = windows::core::w!("KeySpeak.Library.Reveal");
const LIBRARY_TARGET: windows::core::PCWSTR = windows::core::w!("KeySpeak.Library.Target");

pub fn library_reveal(hwnd: HWND, row: usize) -> i32 {
    unsafe {
        if GetPropW(hwnd, LIBRARY_ROW.as_ptr()) as usize == row + 1 {
            GetPropW(hwnd, LIBRARY_REVEAL.as_ptr()) as i32
        } else {
            0
        }
    }
}

unsafe fn library_hover(hwnd: HWND, row: usize) {
    unsafe {
        let current = GetPropW(hwnd, LIBRARY_ROW.as_ptr()) as usize;
        if row != 0 && current != row {
            SetPropW(hwnd, LIBRARY_ROW.as_ptr(), row as *mut c_void);
            RemovePropW(hwnd, LIBRARY_REVEAL.as_ptr());
        }
        let target = usize::from(row != 0);
        if target != GetPropW(hwnd, LIBRARY_TARGET.as_ptr()) as usize || current != row {
            SetPropW(hwnd, LIBRARY_TARGET.as_ptr(), target as *mut c_void);
            SetTimer(hwnd, LIBRARY_ANIMATION, 16, None);
            invalidate(hwnd);
        }
    }
}

pub unsafe extern "system" fn library_proc(
    hwnd: HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    _data: usize,
) -> isize {
    unsafe {
        match message {
            WM_MOUSEMOVE => {
                let hit = SendMessageW(hwnd, LB_ITEMFROMPOINT, 0, lparam) as u32;
                library_hover(
                    hwnd,
                    if hit >> 16 == 0 {
                        (hit & 0xffff) as usize + 1
                    } else {
                        0
                    },
                );
                let mut tracking = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    ..Default::default()
                };
                TrackMouseEvent(&mut tracking);
            }
            WM_MOUSELEAVE => library_hover(hwnd, 0),
            WM_TIMER if wparam == LIBRARY_ANIMATION => {
                let value = GetPropW(hwnd, LIBRARY_REVEAL.as_ptr()) as i32;
                let target = if GetPropW(hwnd, LIBRARY_TARGET.as_ptr()).is_null() {
                    0
                } else {
                    8
                };
                let next = if value < target {
                    value + 1
                } else {
                    (value - 1).max(target)
                };
                SetPropW(hwnd, LIBRARY_REVEAL.as_ptr(), next as usize as *mut c_void);
                if next == target {
                    KillTimer(hwnd, LIBRARY_ANIMATION);
                    if next == 0 {
                        RemovePropW(hwnd, LIBRARY_ROW.as_ptr());
                    }
                }
                invalidate(hwnd);
                return 0;
            }
            LB_RESETCONTENT | WM_MOUSEWHEEL | WM_VSCROLL | WM_NCDESTROY => {
                KillTimer(hwnd, LIBRARY_ANIMATION);
                RemovePropW(hwnd, LIBRARY_ROW.as_ptr());
                RemovePropW(hwnd, LIBRARY_REVEAL.as_ptr());
                RemovePropW(hwnd, LIBRARY_TARGET.as_ptr());
                invalidate(hwnd);
            }
            _ => {}
        }
        if matches!(message, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP) {
            let x = lparam as i16 as i32;
            let width = (32 * super::GetDpiForWindow(hwnd).max(96) / 96) as i32;
            if (0..width).contains(&x) {
                let hit = SendMessageW(hwnd, LB_ITEMFROMPOINT, 0, lparam) as u32;
                if hit >> 16 == 0 && library_reveal(hwnd, (hit & 0xffff) as usize) > 0 {
                    if message == WM_LBUTTONUP {
                        PostMessageW(GetParent(hwnd), LIBRARY_CLOSE, (hit & 0xffff) as usize, 0);
                    }
                    return 0;
                }
            }
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

pub unsafe extern "system" fn splitter_proc(
    hwnd: HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    _data: usize,
) -> isize {
    unsafe {
        match message {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                let bounds = client(hwnd);
                let colors = super::fluent::colors();
                let brush = GetStockObject(DC_BRUSH) as HBRUSH;
                SetDCBrushColor(dc, colors.chrome);
                FillRect(dc, &bounds, brush);
                let line = RECT {
                    left: bounds.right / 2,
                    right: bounds.right / 2 + 1,
                    top: 8,
                    bottom: bounds.bottom - 8,
                };
                SetDCBrushColor(
                    dc,
                    if GetCapture() == hwnd {
                        colors.accent
                    } else {
                        colors.subtle_stroke
                    },
                );
                FillRect(dc, &line, brush);
                EndPaint(hwnd, &paint);
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_SETCURSOR => {
                SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_SIZEWE));
                return 1;
            }
            WM_LBUTTONDOWN => {
                SetCapture(hwnd);
                invalidate(hwnd);
            }
            WM_MOUSEMOVE if GetCapture() == hwnd => {
                let owner = GetParent(hwnd);
                let mut point = POINT::default();
                GetCursorPos(&mut point);
                ScreenToClient(owner, &mut point);
                PostMessageW(owner, SIDEBAR_RESIZE, 0, point.x as isize);
            }
            WM_LBUTTONUP if GetCapture() == hwnd => {
                ReleaseCapture();
                invalidate(hwnd);
                PostMessageW(GetParent(hwnd), SIDEBAR_RESIZE, 1, 0);
            }
            WM_CAPTURECHANGED => {
                PostMessageW(GetParent(hwnd), SIDEBAR_RESIZE, 1, 0);
            }
            _ => return DefSubclassProc(hwnd, message, wparam, lparam),
        }
        0
    }
}
pub fn client(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        GetClientRect(hwnd, &mut r);
    }
    r
}
pub fn child(
    parent: HWND,
    class: &str,
    title: &str,
    id: i32,
    style: u32,
    font: HFONT,
) -> Result<HWND> {
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide(title).as_ptr(),
            WS_CHILD
                | WS_VISIBLE
                | WS_CLIPSIBLINGS
                | if class == "LISTBOX" {
                    style & !WS_BORDER
                } else {
                    style
                }
                | if class == "LISTBOX" {
                    LBS_OWNERDRAWFIXED as u32 | LBS_HASSTRINGS as u32
                } else {
                    0
                },
            0,
            0,
            10,
            10,
            parent,
            id as usize as *mut c_void,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    };
    anyhow::ensure!(
        !hwnd.is_null(),
        "Creating {class}: {}",
        std::io::Error::last_os_error()
    );
    unsafe {
        SendMessageW(hwnd, WM_SETFONT, font as usize, 0);
    }
    if style & (WS_VSCROLL | WS_HSCROLL) != 0 {
        protect_scrolling(hwnd);
    }
    super::fluent::install(hwnd, class);
    Ok(hwnd)
}
pub fn button(parent: HWND, title: &str, id: i32, font: HFONT) -> Result<HWND> {
    child(
        parent,
        "BUTTON",
        title,
        id,
        WS_TABSTOP | BS_PUSHBUTTON as u32,
        font,
    )
}
pub fn label(parent: HWND, title: &str, id: i32, font: HFONT) -> Result<HWND> {
    child(
        parent,
        "STATIC",
        title,
        id,
        SS_LEFT | SS_ENDELLIPSIS | SS_NOPREFIX,
        font,
    )
}
pub fn combo(parent: HWND, values: &[&str], id: i32, font: HFONT) -> Result<HWND> {
    let hwnd = child(
        parent,
        "COMBOBOX",
        "",
        id,
        WS_TABSTOP
            | CBS_DROPDOWNLIST as u32
            | CBS_OWNERDRAWFIXED as u32
            | CBS_HASSTRINGS as u32
            | WS_VSCROLL,
        font,
    )?;
    for value in values {
        unsafe {
            SendMessageW(hwnd, CB_ADDSTRING, 0, wide(value).as_ptr() as isize);
        }
    }
    select(hwnd, 0);
    Ok(hwnd)
}
pub fn selected(hwnd: HWND) -> usize {
    unsafe { SendMessageW(hwnd, CB_GETCURSEL, 0, 0).max(0) as usize }
}
pub fn select(hwnd: HWND, index: usize) {
    unsafe {
        SendMessageW(hwnd, CB_SETCURSEL, index, 0);
    }
}
pub fn checked(hwnd: HWND) -> bool {
    unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) as u32 == BST_CHECKED }
}
pub fn check(hwnd: HWND, state: bool) {
    unsafe {
        SendMessageW(
            hwnd,
            BM_SETCHECK,
            if state { BST_CHECKED } else { BST_UNCHECKED } as usize,
            0,
        );
    }
}
pub fn list_clear(hwnd: HWND) {
    unsafe {
        SendMessageW(hwnd, LB_RESETCONTENT, 0, 0);
    }
}
pub fn list_add(hwnd: HWND, value: &str) {
    unsafe {
        SendMessageW(hwnd, LB_ADDSTRING, 0, wide(value).as_ptr() as isize);
    }
}
pub fn list_selected(hwnd: HWND) -> Option<usize> {
    let index = unsafe { SendMessageW(hwnd, LB_GETCURSEL, 0, 0) };
    (index >= 0).then_some(index as usize)
}
pub fn list_select(hwnd: HWND, index: usize) {
    unsafe {
        SendMessageW(hwnd, LB_SETCURSEL, index, 0);
    }
}
pub fn track_position(hwnd: HWND) -> i32 {
    unsafe { SendMessageW(hwnd, WM_USER, 0, 0) as i32 }
}
pub fn file_dialog(owner: HWND, save: bool, kind: &str) -> Option<PathBuf> {
    let filter = wide(match kind {
        "pdf" => "PDF files\0*.pdf\0All files\0*.*\0\0",
        "rtf" => "Rich text\0*.rtf\0Plain text\0*.txt\0All files\0*.*\0\0",
        _ => "Text and rich text\0*.txt;*.rtf\0All files\0*.*\0\0",
    });
    let mut buf = vec![0u16; 32768];
    let ext = wide(if kind == "pdf" {
        "pdf"
    } else if kind == "rtf" {
        "rtf"
    } else {
        "txt"
    });
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: buf.as_mut_ptr(),
        nMaxFile: buf.len() as u32,
        lpstrDefExt: ext.as_ptr(),
        Flags: OFN_EXPLORER
            | OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | OFN_DONTADDTORECENT
            | if save {
                OFN_OVERWRITEPROMPT
            } else {
                OFN_FILEMUSTEXIST
            },
        ..Default::default()
    };
    let ok = unsafe {
        if save {
            GetSaveFileNameW(&mut ofn)
        } else {
            GetOpenFileNameW(&mut ofn)
        }
    };
    (ok != 0).then(|| {
        PathBuf::from(String::from_utf16_lossy(
            &buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())],
        ))
    })
}

pub fn copy_text(owner: HWND, value: &str) -> Result<()> {
    unsafe {
        anyhow::ensure!(OpenClipboard(owner) != 0, "Clipboard is busy.");
        let result = (|| {
            let value = wide(value);
            let memory = GlobalAlloc(GMEM_MOVEABLE, value.len() * 2);
            anyhow::ensure!(!memory.is_null(), "Allocating clipboard text");
            let dest = GlobalLock(memory).cast::<u16>();
            if dest.is_null() {
                GlobalFree(memory);
                anyhow::bail!("Locking clipboard text");
            }
            std::ptr::copy_nonoverlapping(value.as_ptr(), dest, value.len());
            GlobalUnlock(memory);
            EmptyClipboard();
            if SetClipboardData(CF_UNICODETEXT as u32, memory).is_null() {
                GlobalFree(memory);
                anyhow::bail!("Copying to clipboard");
            }
            Ok(())
        })();
        CloseClipboard();
        result
    }
    .context("Copying text")
}

pub fn confirm(owner: HWND, title: &str, message: &str) -> bool {
    unsafe {
        MessageBoxW(
            owner,
            wide(message).as_ptr(),
            wide(title).as_ptr(),
            MB_OKCANCEL | MB_ICONQUESTION,
        ) == IDOK
    }
}

pub fn context_menu(owner: HWND, entries: &[(u32, &str)], x: i32, y: i32) -> u32 {
    unsafe {
        let menu = CreatePopupMenu();
        for (id, title) in entries {
            AppendMenuW(menu, MF_STRING, *id as usize, wide(title).as_ptr());
        }
        let result = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            x,
            y,
            0,
            owner,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        result as u32
    }
}
