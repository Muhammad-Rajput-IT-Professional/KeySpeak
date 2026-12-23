use super::common::wide;
use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::{
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{DataExchange::COPYDATASTRUCT, Threading::CreateMutexW},
    UI::WindowsAndMessaging::*,
};

const PROPERTY: &str = "KeySpeak.Profile";
pub(super) const DOCUMENT: usize = 0x4b535044;

pub(super) struct Instance {
    handle: HANDLE,
    pub message: u32,
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

struct Search {
    message: u32,
    hwnd: HWND,
}

unsafe extern "system" fn find(hwnd: HWND, parameter: isize) -> i32 {
    unsafe {
        let search = &mut *(parameter as *mut Search);
        if GetPropW(hwnd, wide(PROPERTY).as_ptr()) as usize == search.message as usize {
            search.hwnd = hwnd;
            return 0;
        }
    }
    1
}

impl Instance {
    pub fn claim(profile: &Path, hidden: bool, document: Option<&Path>) -> Result<Option<Self>> {
        let profile = std::fs::canonicalize(profile)?;
        let hash = hex::encode(Sha256::digest(
            profile.to_string_lossy().to_uppercase().as_bytes(),
        ));
        let name = wide(&format!(r"Local\KeySpeak.{hash}"));
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        let existing = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        anyhow::ensure!(!handle.is_null(), "Creating the KeySpeak instance handle");
        let instance = Self {
            handle,
            message: unsafe { RegisterWindowMessageW(name.as_ptr()) },
        };
        anyhow::ensure!(instance.message != 0, "Registering KeySpeak activation");
        if !existing {
            return Ok(Some(instance));
        }
        let mut search = Search {
            message: instance.message,
            hwnd: std::ptr::null_mut(),
        };
        // Only a concurrent launch waits; the running app has no instance-polling timer.
        for _ in 0..200 {
            unsafe {
                EnumWindows(Some(find), std::ptr::from_mut(&mut search) as isize);
            }
            if !search.hwnd.is_null() {
                if let Some(document) = document {
                    let document = std::path::absolute(document)?;
                    let buffer: Vec<u16> = document.as_os_str().encode_wide().chain([0]).collect();
                    let data = COPYDATASTRUCT {
                        dwData: DOCUMENT,
                        cbData: std::mem::size_of_val(buffer.as_slice()) as u32,
                        lpData: buffer.as_ptr().cast_mut().cast(),
                    };
                    let mut accepted = 0;
                    let sent = unsafe {
                        SendMessageTimeoutW(
                            search.hwnd,
                            WM_COPYDATA,
                            0,
                            std::ptr::from_ref(&data) as isize,
                            SMTO_ABORTIFHUNG | SMTO_BLOCK,
                            5000,
                            &mut accepted,
                        )
                    };
                    anyhow::ensure!(
                        sent != 0 && accepted != 0,
                        "The running KeySpeak did not accept the PDF"
                    );
                }
                if !hidden {
                    unsafe {
                        let mut process = 0;
                        GetWindowThreadProcessId(search.hwnd, &mut process);
                        AllowSetForegroundWindow(process);
                        anyhow::ensure!(
                            PostMessageW(search.hwnd, instance.message, 0, 0) != 0,
                            "Showing the running KeySpeak"
                        );
                    }
                }
                return Ok(None);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        anyhow::bail!("KeySpeak is already starting or closing. Try opening it again in a moment.")
    }

    pub fn mark(&self, hwnd: HWND) -> Result<()> {
        anyhow::ensure!(
            unsafe {
                SetPropW(
                    hwnd,
                    wide(PROPERTY).as_ptr(),
                    std::ptr::with_exposed_provenance_mut(self.message as usize),
                )
            } != 0,
            "Identifying the KeySpeak window"
        );
        Ok(())
    }
}

pub(super) fn unmark(hwnd: HWND) {
    unsafe {
        RemovePropW(hwnd, wide(PROPERTY).as_ptr());
    }
}

pub(super) fn document(bytes: &[u16]) -> Result<PathBuf> {
    anyhow::ensure!(
        bytes.len() > 1 && bytes.len() <= 32768 && bytes.last() == Some(&0),
        "Invalid PDF path"
    );
    anyhow::ensure!(!bytes[..bytes.len() - 1].contains(&0), "Invalid PDF path");
    let path =
        PathBuf::from(String::from_utf16(&bytes[..bytes.len() - 1]).context("Invalid PDF path")?);
    anyhow::ensure!(
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf")),
        "Expected a PDF path"
    );
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_documents_reject_malformed_or_non_pdf_requests() {
        assert_eq!(
            document(&wide(r"C:\My Books\book.PDF")).unwrap(),
            PathBuf::from(r"C:\My Books\book.PDF")
        );
        for input in [
            vec![],
            vec![0],
            vec![0xd800, 0],
            wide("app.exe"),
            wide("a.pdf\0b.pdf"),
            vec![65; 32769],
        ] {
            assert!(document(&input).is_err());
        }
    }
}
