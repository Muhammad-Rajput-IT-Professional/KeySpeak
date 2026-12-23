use super::common::wide;
use anyhow::{Context, Result};
use std::{os::windows::ffi::OsStrExt, path::Path};
use windows_sys::Win32::{Foundation::*, System::Registry::*};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "KeySpeak";

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn check(status: u32) -> Result<()> {
    if status != ERROR_SUCCESS {
        return Err(std::io::Error::from_raw_os_error(status as i32).into());
    }
    Ok(())
}

pub(super) fn registered() -> Result<bool> {
    registered_at(RUN_KEY).context("Reading KeySpeak's Windows startup setting")
}

fn registered_at(subkey: &str) -> Result<bool> {
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(subkey).as_ptr(),
            wide(VALUE).as_ptr(),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    check(status)?;
    Ok(true)
}

pub(super) fn set_enabled(enabled: bool) -> Result<()> {
    let executable = std::env::current_exe().context("Locating KeySpeak for Windows startup")?;
    set_at(RUN_KEY, enabled.then_some(executable.as_path()))
        .context("Updating KeySpeak's Windows startup setting")
}

fn command(executable: &Path) -> Vec<u16> {
    let mut value = vec![b'"' as u16];
    value.extend(executable.as_os_str().encode_wide());
    value.extend(wide("\" --tray"));
    value
}

fn set_at(subkey: &str, executable: Option<&Path>) -> Result<()> {
    let mut handle = std::ptr::null_mut();
    let access = KEY_SET_VALUE | KEY_WOW64_64KEY;
    let status = unsafe {
        if executable.is_some() {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(subkey).as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                access,
                std::ptr::null(),
                &mut handle,
                std::ptr::null_mut(),
            )
        } else {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide(subkey).as_ptr(),
                0,
                access,
                &mut handle,
            )
        }
    };
    if executable.is_none() && status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    check(status)?;
    let key = Key(handle);
    let name = wide(VALUE);
    if let Some(executable) = executable {
        let value = command(executable);
        check(unsafe {
            RegSetValueExW(
                key.0,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr().cast(),
                std::mem::size_of_val(value.as_slice()) as u32,
            )
        })
    } else {
        let status = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_round_trip_quotes_the_executable_and_preserves_other_values() {
        let subkey = format!(r"Software\KeySpeak\Tests\Startup-{}", uuid::Uuid::new_v4());
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                unsafe {
                    RegDeleteTreeW(HKEY_CURRENT_USER, wide(&self.0).as_ptr());
                }
            }
        }
        let _cleanup = Cleanup(subkey.clone());
        assert!(!registered_at(&subkey).unwrap());
        set_at(&subkey, None).unwrap();
        let executable = Path::new("C:\\Program Files\\KeySpeak-\u{00e9}\\KeySpeak.exe");
        set_at(&subkey, Some(executable)).unwrap();
        assert!(registered_at(&subkey).unwrap());
        let mut buffer = vec![0_u16; 512];
        let mut bytes = std::mem::size_of_val(buffer.as_slice()) as u32;
        check(unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                wide(&subkey).as_ptr(),
                wide(VALUE).as_ptr(),
                RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut bytes,
            )
        })
        .unwrap();
        buffer.truncate(bytes as usize / 2);
        assert_eq!(
            String::from_utf16(&buffer[..buffer.len() - 1]).unwrap(),
            "\"C:\\Program Files\\KeySpeak-\u{00e9}\\KeySpeak.exe\" --tray"
        );
        let mut handle = std::ptr::null_mut();
        check(unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide(&subkey).as_ptr(),
                0,
                KEY_SET_VALUE | KEY_WOW64_64KEY,
                &mut handle,
            )
        })
        .unwrap();
        let key = Key(handle);
        check(unsafe {
            RegSetValueExW(
                key.0,
                wide("Unrelated").as_ptr(),
                0,
                REG_SZ,
                wide("preserve").as_ptr().cast(),
                18,
            )
        })
        .unwrap();
        set_at(&subkey, None).unwrap();
        set_at(&subkey, None).unwrap();
        assert!(!registered_at(&subkey).unwrap());
        check(unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                wide(&subkey).as_ptr(),
                wide("Unrelated").as_ptr(),
                RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        })
        .unwrap();
    }
}
