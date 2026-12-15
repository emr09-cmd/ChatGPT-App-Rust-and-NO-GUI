//! Small helpers around raw Win32 calls.

use std::ptr::null_mut;

use windows_sys::Win32::{
    UI::Shell::ShellExecuteW,
    UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW, SW_SHOWNORMAL},
};

pub const APP_NAME: &str = "ChatGPT Hotkey";

/// UTF-16, null-terminated.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copies `text` into a fixed-size UTF-16 buffer, truncating and
/// null-terminating it.
pub fn copy_into(buffer: &mut [u16], text: &str) {
    let capacity = buffer.len().saturating_sub(1);
    let mut length = 0;
    for (slot, unit) in buffer.iter_mut().zip(text.encode_utf16()).take(capacity) {
        *slot = unit;
        length += 1;
    }
    buffer[length] = 0;
}

pub fn error_box(message: &str) {
    let text = wide(message);
    let title = wide(APP_NAME);
    unsafe {
        MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR | MB_SETFOREGROUND);
    }
}

/// Opens a URL or file with its default handler. Returns false on failure.
pub fn shell_open(target: &str, arguments: Option<&str>) -> bool {
    let verb = wide("open");
    let target = wide(target);
    let arguments = arguments.map(wide);
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            arguments.as_ref().map_or(std::ptr::null(), |a| a.as_ptr()),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW returns a value greater than 32 on success.
    result as isize > 32
}
