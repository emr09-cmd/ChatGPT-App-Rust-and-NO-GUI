//! "Start with Windows" via the per-user Run registry key.

use std::{env, ptr::null_mut};

use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW},
};

use crate::win::wide;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "ChatGPTHotkey";

fn launch_command() -> Option<String> {
    env::current_exe().ok().map(|path| format!("\"{}\"", path.display()))
}

fn current_value() -> Option<String> {
    let key = wide(RUN_KEY);
    let name = wide(VALUE_NAME);
    let mut size = 0u32;

    unsafe {
        if RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut size,
        ) != ERROR_SUCCESS
        {
            return None;
        }

        let mut buffer = vec![0u16; (size as usize).div_ceil(2) + 1];
        size = (buffer.len() * 2) as u32;
        if RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        ) != ERROR_SUCCESS
        {
            return None;
        }

        let length = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..length]))
    }
}

pub fn is_enabled() -> bool {
    current_value().is_some()
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let key = wide(RUN_KEY);
    let name = wide(VALUE_NAME);

    let status = unsafe {
        if enabled {
            let command = launch_command().ok_or("Could not determine the app's location.")?;
            let data = wide(&command);
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        } else {
            match RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) {
                ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
                other => other,
            }
        }
    };

    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("Windows refused to update the startup setting (error {status})."))
    }
}

/// If autostart is on but points at an old location (the exe was moved or
/// replaced by a new release elsewhere), point it at this exe.
pub fn refresh_location() {
    if let (Some(current), Some(expected)) = (current_value(), launch_command())
        && !current.eq_ignore_ascii_case(&expected)
    {
        let _ = set_enabled(true);
    }
}
