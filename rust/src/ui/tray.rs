use super::{EXIT_APP, SHOW_APP, common::*};
use anyhow::Result;
use windows_sys::Win32::{
    Foundation::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Shell::*, WindowsAndMessaging::*},
};

pub(super) const CALLBACK: u32 = WM_APP + 80;
const KEY_SELECT: u32 = NIN_SELECT | 1;

pub(super) struct Tray {
    data: NOTIFYICONDATAW,
    added: bool,
}

impl Tray {
    pub fn new(hwnd: HWND) -> Self {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: CALLBACK,
            hIcon: unsafe {
                LoadIconW(
                    GetModuleHandleW(std::ptr::null()),
                    std::ptr::without_provenance(1),
                )
            },
            ..Default::default()
        };
        let tip = wide("KeySpeak");
        data.szTip[..tip.len()].copy_from_slice(&tip);
        Self { data, added: false }
    }

    pub fn add(&mut self) -> bool {
        self.added = unsafe { Shell_NotifyIconW(NIM_ADD, &self.data) != 0 };
        if self.added {
            self.data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            unsafe {
                Shell_NotifyIconW(NIM_SETVERSION, &self.data);
            }
        }
        self.added
    }

    pub fn available(&mut self) -> bool {
        self.added || self.add()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if self.added {
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &self.data);
            }
        }
    }
}

pub(super) fn callback(hwnd: HWND, event: u32) -> Result<()> {
    unsafe {
        match event {
            NIN_SELECT | KEY_SELECT | WM_LBUTTONUP => {
                PostMessageW(hwnd, WM_COMMAND, SHOW_APP as usize, 0);
            }
            WM_CONTEXTMENU | WM_RBUTTONUP => {
                let menu = PopupMenu::new()?;
                menu.item(SHOW_APP, "Show KeySpeak", MF_ENABLED)?;
                menu.item(EXIT_APP, "Exit", MF_ENABLED)?;
                let mut point = POINT::default();
                GetCursorPos(&mut point);
                SetForegroundWindow(hwnd);
                let command = TrackPopupMenuEx(
                    menu.0,
                    TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                    point.x,
                    point.y,
                    hwnd,
                    std::ptr::null(),
                );
                if command != 0 {
                    PostMessageW(hwnd, WM_COMMAND, command as usize, 0);
                }
                PostMessageW(hwnd, WM_NULL, 0, 0);
            }
            _ => {}
        }
    }
    Ok(())
}
