//! Small helpers around raw Win32 calls: strings, sounds, clipboard, shell.

use std::{
    ptr::{copy_nonoverlapping, null, null_mut},
    sync::atomic::{AtomicBool, AtomicIsize, Ordering},
    thread,
    time::Duration,
};

use windows_sys::Win32::{
    Foundation::{GlobalFree, HANDLE, HWND},
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Diagnostics::Debug::Beep,
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
    },
    UI::{
        Shell::ShellExecuteW,
        WindowsAndMessaging::{
            MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MessageBoxW, SW_SHOWNORMAL, WM_APP,
        },
    },
};

pub const APP_NAME: &str = "ChatGPT Hotkey";

/// Posted to the background window when the Ctrl sequence is completed.
pub const WM_TRIGGER: u32 = WM_APP + 1;
/// Asks the background window to show the browser so you can sign in.
pub const WM_SHOW_LOGIN: u32 = WM_APP + 2;
/// Posted to the selection overlay to cancel it.
pub const WM_CANCEL_SELECTION: u32 = WM_APP + 3;

const CF_UNICODETEXT: u32 = 13;

/// UTF-16, null-terminated.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn error_box(message: &str) {
    message_box(message, MB_ICONERROR);
}

/// Only used for `--help`; the app has no other window.
pub fn info_box(message: &str) {
    message_box(message, MB_ICONINFORMATION);
}

fn message_box(message: &str, icon: u32) {
    let text = wide(message);
    let title = wide(APP_NAME);
    unsafe {
        MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | icon | MB_SETFOREGROUND);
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
            arguments.as_ref().map_or(null(), |a| a.as_ptr()),
            null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW returns a value greater than 32 on success.
    result as isize > 32
}

// ---- Sounds -----------------------------------------------------------------

static SOUNDS: AtomicBool = AtomicBool::new(true);

pub fn set_sounds(enabled: bool) {
    SOUNDS.store(enabled, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug)]
pub enum Sound {
    /// The app started and is listening.
    Started,
    /// A second copy was started while one is already running.
    AlreadyRunning,
    /// An area was selected and is being sent.
    Captured,
    /// The selection was cancelled.
    Cancelled,
    /// The answer is on the clipboard.
    Done,
    /// A capture is still being processed.
    Busy,
    /// Something failed. Details are in the log.
    Error,
    /// The browser window needs you (sign in or a human check).
    Attention,
}

/// Plays a short beep pattern in the background.
pub fn play(sound: Sound) {
    if !SOUNDS.load(Ordering::Relaxed) {
        return;
    }
    let tones: &'static [(u32, u32)] = match sound {
        Sound::Started => &[(660, 70), (880, 70), (1175, 100)],
        Sound::AlreadyRunning => &[(880, 60), (880, 60)],
        Sound::Captured => &[(1000, 60)],
        Sound::Cancelled => &[(500, 70)],
        Sound::Done => &[(988, 80), (1480, 160)],
        Sound::Busy => &[(300, 120)],
        Sound::Error => &[(420, 160), (260, 320)],
        Sound::Attention => &[(880, 110), (660, 110), (880, 110)],
    };
    thread::spawn(move || {
        for &(frequency, milliseconds) in tones {
            unsafe {
                Beep(frequency, milliseconds);
            }
        }
    });
}

// ---- Clipboard --------------------------------------------------------------

static CLIPBOARD_OWNER: AtomicIsize = AtomicIsize::new(0);

/// The window that owns the clipboard while text is being set. Windows
/// refuses to store clipboard data for a clipboard opened without a window.
pub fn set_clipboard_owner(hwnd: HWND) {
    CLIPBOARD_OWNER.store(hwnd as isize, Ordering::Relaxed);
}

/// Puts text on the clipboard, with Windows line endings.
pub fn set_clipboard_text(text: &str) -> Result<(), String> {
    let normalized = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let units: Vec<u16> = normalized.encode_utf16().chain(std::iter::once(0)).collect();
    let owner = CLIPBOARD_OWNER.load(Ordering::Relaxed) as HWND;

    unsafe {
        // Another program (a clipboard manager, for example) may hold the
        // clipboard for a moment.
        let mut opened = false;
        for _ in 0..20 {
            if OpenClipboard(owner) != 0 {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        if !opened {
            return Err("Could not open the clipboard; another program is using it.".to_string());
        }

        EmptyClipboard();

        let memory = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
        if memory.is_null() {
            CloseClipboard();
            return Err("Out of memory while copying the answer.".to_string());
        }
        let target = GlobalLock(memory) as *mut u16;
        if target.is_null() {
            GlobalFree(memory);
            CloseClipboard();
            return Err("Could not lock clipboard memory.".to_string());
        }
        copy_nonoverlapping(units.as_ptr(), target, units.len());
        GlobalUnlock(memory);

        // On success the clipboard owns the memory; only free it on failure.
        if SetClipboardData(CF_UNICODETEXT, memory as HANDLE).is_null() {
            GlobalFree(memory);
            CloseClipboard();
            return Err("Windows refused to store the answer on the clipboard.".to_string());
        }
        CloseClipboard();
    }
    Ok(())
}
