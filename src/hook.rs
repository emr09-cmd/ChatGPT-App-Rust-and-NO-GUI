//! Global keyboard hook: notices "Ctrl pressed N times" in any program.
//!
//! The hook only watches key events and never changes or blocks them, except
//! for Esc while the selection screen is open (that Esc cancels the selection
//! and is not passed on to the program underneath).

use std::{
    mem::zeroed,
    ptr::null,
    sync::{
        Mutex,
        atomic::{AtomicIsize, Ordering},
    },
    thread,
};

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::VK_ESCAPE,
        WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, PostMessageW,
            SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
            WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    },
};

use crate::{
    capture, log,
    win::{self, Sound, WM_CANCEL_SELECTION, WM_TRIGGER},
};

static TRACKER: Mutex<Option<crate::ctrl::CtrlTracker>> = Mutex::new(None);
/// The background window that receives `WM_TRIGGER`.
static TARGET: AtomicIsize = AtomicIsize::new(0);

/// Starts watching the keyboard on a thread of its own. When the sequence is
/// completed, `WM_TRIGGER` is posted to `target`.
pub fn start(target: HWND, presses: u32, max_gap_ms: u32) {
    TARGET.store(target as isize, Ordering::Relaxed);
    if let Ok(mut tracker) = TRACKER.lock() {
        *tracker = Some(crate::ctrl::CtrlTracker::new(presses, max_gap_ms));
    }

    let spawned = thread::Builder::new().name("keyboard-hook".to_string()).spawn(|| unsafe {
        // A low-level hook needs a message loop on the thread that installed it.
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), GetModuleHandleW(null()), 0);
        if hook.is_null() {
            log::write("could not install the keyboard hook");
            win::play(Sound::Error);
            return;
        }
        log::write("keyboard hook installed");

        let mut message: MSG = zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        UnhookWindowsHookEx(hook);
    });
    if spawned.is_err() {
        log::write("could not start the keyboard hook thread");
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Windows drops a hook that is slow, so this only does cheap work and
    // hands everything else to other threads by posting messages.
    if code == HC_ACTION as i32 {
        let event = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let message = wparam as u32;
        let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        let up = message == WM_KEYUP || message == WM_SYSKEYUP;

        if down || up {
            let overlay = capture::overlay_hwnd();

            if down && !overlay.is_null() && event.vkCode == u32::from(VK_ESCAPE) {
                unsafe {
                    PostMessageW(overlay, WM_CANCEL_SELECTION, 0, 0);
                }
                return 1; // Esc belongs to the selection screen, not the program below it.
            }

            let completed = TRACKER
                .lock()
                .ok()
                .and_then(|mut guard| guard.as_mut().map(|t| t.key_event(event.vkCode, event.scanCode, down, event.time)))
                .unwrap_or(false);

            if completed && overlay.is_null() {
                let target = TARGET.load(Ordering::Relaxed) as HWND;
                if !target.is_null() {
                    unsafe {
                        PostMessageW(target, WM_TRIGGER, 0, 0);
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}
