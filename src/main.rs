// No console window and no other window either: the app runs in the background.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod browser;
mod capture;
mod cdp;
mod chatgpt;
mod config;
mod ctrl;
mod hook;
mod log;
mod win;

use std::{
    env, fs,
    ptr::{null, null_mut},
    sync::{
        Mutex, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, GetMessageW, HWND_MESSAGE,
            MSG, PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage, WM_CLOSE, WM_DESTROY, WNDCLASSW,
        },
    },
};

use chatgpt::ChatGpt;
use win::{APP_NAME, Sound, WM_SHOW_LOGIN, WM_TRIGGER, wide};

const WINDOW_CLASS: &str = "ChatGPTHotkey.Background";
const SINGLE_INSTANCE_MUTEX: &str = "Local\\ChatGPTHotkey.SingleInstance";

/// The hidden browser and the page in it. One capture uses it at a time.
static CLIENT: Mutex<Option<ChatGpt>> = Mutex::new(None);
/// A capture is in progress (selecting, sending or waiting for the answer).
static BUSY: AtomicBool = AtomicBool::new(false);

const HELP: &str = "ChatGPT Hotkey runs in the background and has no window.\n\
\n\
Press Ctrl five times in any program, drag over an area of the screen, and ChatGPT's answer to what you selected is \
copied to the clipboard. Beeps tell you what is happening.\n\
\n\
Run chatgpt-hotkey.exe with:\n\
  (nothing)                      start in the background\n\
  --quit                         stop the running copy\n\
  --login                        show the ChatGPT window so you can sign in\n\
  --capture                      start a capture without the keyboard\n\
  --settings                     open settings.ini in Notepad\n\
  --autostart on | off           start with Windows\n\
  --clear-cache [--sign-out]     clear the browser cache (and the login)\n\
  --help                         show this text";

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Run,
    Quit,
    Login,
    Capture,
    Settings,
    Autostart(bool),
    ClearCache { sign_out: bool },
    Help,
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let mut parts = args.iter().map(|arg| arg.to_ascii_lowercase());
    let Some(first) = parts.next() else { return Ok(Command::Run) };

    let command = match first.as_str() {
        "--quit" | "--exit" | "--stop" => Command::Quit,
        "--login" | "--signin" | "--sign-in" => Command::Login,
        "--capture" => Command::Capture,
        "--settings" => Command::Settings,
        "--autostart" => match parts.next().as_deref() {
            Some("on") => Command::Autostart(true),
            Some("off") => Command::Autostart(false),
            _ => return Err("--autostart needs \"on\" or \"off\".".to_string()),
        },
        "--clear-cache" => match parts.next().as_deref() {
            None => Command::ClearCache { sign_out: false },
            Some("--sign-out") | Some("--signout") => Command::ClearCache { sign_out: true },
            Some(other) => return Err(format!("Unknown option \"{other}\" after --clear-cache.")),
        },
        "--help" | "-h" | "-?" | "/?" => Command::Help,
        other => return Err(format!("Unknown option \"{other}\".\n\n{HELP}")),
    };

    match parts.next() {
        None => Ok(command),
        Some(extra) => Err(format!("Unexpected \"{extra}\".\n\n{HELP}")),
    }
}

fn find_running_instance() -> Option<HWND> {
    let class_name = wide(WINDOW_CLASS);
    let hwnd = unsafe { FindWindowExW(HWND_MESSAGE, null_mut(), class_name.as_ptr(), null()) };
    (!hwnd.is_null()).then_some(hwnd)
}

// ---- Captures ---------------------------------------------------------------

fn lock_client() -> std::sync::MutexGuard<'static, Option<ChatGpt>> {
    CLIENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Like `lock_client`, but gives up (returning `None`) when the capture is
/// cancelled while it waits for the browser.
fn lock_client_unless_cancelled() -> Option<std::sync::MutexGuard<'static, Option<ChatGpt>>> {
    loop {
        match CLIENT.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => {
                if chatgpt::CANCEL.load(Ordering::Relaxed) {
                    return None;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// Starts a capture on a thread of its own. Pressing the shortcut while a
/// capture is still running cancels that capture instead.
fn start_capture() {
    if BUSY.swap(true, Ordering::AcqRel) {
        log::write("cancelling the capture that is still running");
        chatgpt::CANCEL.store(true, Ordering::Relaxed);
        win::play(Sound::Cancelled);
        return;
    }
    chatgpt::CANCEL.store(false, Ordering::Relaxed);
    let spawned = thread::Builder::new().name("capture".to_string()).spawn(|| {
        capture_job();
        BUSY.store(false, Ordering::Release);
    });
    if spawned.is_err() {
        BUSY.store(false, Ordering::Release);
        log::write("could not start the capture thread");
        win::play(Sound::Error);
    }
}

fn fail(message: &str) {
    log::write(&format!("failed: {message}"));
    win::play(Sound::Error);
}

fn capture_job() {
    let Some(data_dir) = config::local_data_dir() else {
        return fail("%LOCALAPPDATA% is not set");
    };

    let shot = match capture::select_region() {
        Ok(Some(shot)) => shot,
        Ok(None) => {
            log::write("selection cancelled");
            win::play(Sound::Cancelled);
            return;
        }
        Err(error) => return fail(&error),
    };
    log::write(&format!("selected {} x {} pixels", shot.width, shot.height));
    win::play(Sound::Captured);

    if let Err(error) = fs::create_dir_all(&data_dir) {
        return fail(&format!("could not create {}: {error}", data_dir.display()));
    }
    let screenshot = data_dir.join("last-capture.png");
    if let Err(error) = capture::write_png(&screenshot, &shot) {
        return fail(&error);
    }
    drop(shot);

    let Some(mut guard) = lock_client_unless_cancelled() else {
        let _ = fs::remove_file(&screenshot);
        log::write("cancelled while waiting for the browser");
        return;
    };
    let Some(client) = guard.as_mut() else {
        let _ = fs::remove_file(&screenshot);
        return fail("the app is not ready");
    };

    let outcome = client.ask(&screenshot);
    // The screenshot is only needed while it is uploaded.
    let _ = fs::remove_file(&screenshot);

    match outcome {
        Err(error) if error == chatgpt::CANCELLED => log::write("capture cancelled"),
        Ok(answer) => match win::set_clipboard_text(&answer) {
            Ok(()) => {
                log::write("answer copied to the clipboard");
                win::play(Sound::Done);
            }
            Err(error) => fail(&error),
        },
        Err(error) => fail(&error),
    }

    // Get an empty chat ready for the next capture.
    client.finish();
}

fn show_login_window() {
    let spawned = thread::Builder::new().name("login".to_string()).spawn(|| {
        let mut guard = lock_client();
        if let Some(client) = guard.as_mut()
            && let Err(error) = client.show_window_for_user()
        {
            fail(&error);
        }
    });
    if spawned.is_err() {
        log::write("could not start the login thread");
    }
}

/// Closes the browser, waiting a few seconds for a running capture to let go.
fn shutdown_browser() {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        match CLIENT.try_lock() {
            Ok(mut guard) => {
                if let Some(client) = guard.as_mut() {
                    client.shutdown();
                }
                return;
            }
            Err(TryLockError::Poisoned(poisoned)) => {
                if let Some(client) = poisoned.into_inner().as_mut() {
                    client.shutdown();
                }
                return;
            }
            Err(TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
    // A capture is still holding the browser; stop it from the outside.
    let pid = chatgpt::BROWSER_PID.load(Ordering::Relaxed);
    if pid != 0 {
        browser::stop_process_tree(pid);
    }
}

// ---- The background window --------------------------------------------------

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_TRIGGER => {
            start_capture();
            0
        }
        WM_SHOW_LOGIN => {
            show_login_window();
            0
        }
        WM_CLOSE => {
            log::write("quitting");
            shutdown_browser();
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn run_background(show_login: bool) -> Result<(), String> {
    // Only one copy may run.
    unsafe {
        let mutex_name = wide(SINGLE_INSTANCE_MUTEX);
        let mutex = CreateMutexW(null(), 0, mutex_name.as_ptr());
        if !mutex.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
            if show_login && let Some(existing) = find_running_instance() {
                PostMessageW(existing, WM_SHOW_LOGIN, 0, 0);
            } else {
                // Tells you it is already running.
                win::play(Sound::AlreadyRunning);
                thread::sleep(Duration::from_millis(400));
            }
            return Ok(());
        }
        // The mutex handle is intentionally kept open until the process exits.

        // Exact pixels matter for screenshots, also on scaled or mixed-DPI screens.
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    log::init();
    let settings_path = config::settings_path().ok_or("%APPDATA% is not set, so settings cannot be stored.")?;
    let data_dir = config::local_data_dir().ok_or("%LOCALAPPDATA% is not set.")?;
    let loaded = config::load_or_create(&settings_path)?;
    for warning in &loaded.warnings {
        log::write(&format!("settings: {warning}"));
    }
    let settings = loaded.settings;
    win::set_sounds(settings.sounds);
    autostart::refresh_location();

    let hwnd = unsafe {
        let class_name = wide(WINDOW_CLASS);
        let instance = GetModuleHandleW(null());
        let mut class: WNDCLASSW = std::mem::zeroed();
        class.lpfnWndProc = Some(window_proc);
        class.hInstance = instance;
        class.lpszClassName = class_name.as_ptr();
        if RegisterClassW(&class) == 0 {
            return Err("Could not register the background window class.".to_string());
        }

        // A message-only window: never shown, only receives messages.
        let title = wide(APP_NAME);
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err("Could not create the background window.".to_string());
        }
        hwnd
    };
    win::set_clipboard_owner(hwnd);

    *lock_client() = Some(ChatGpt::new(settings.clone(), data_dir));
    hook::start(hwnd, settings.presses, settings.press_gap_ms);

    if settings.prewarm || show_login {
        // Start the browser now so the first capture does not wait for it.
        let spawned = thread::Builder::new().name("prewarm".to_string()).spawn(move || {
            let mut guard = lock_client();
            let Some(client) = guard.as_mut() else { return };
            let result = if show_login { client.show_window_for_user() } else { client.prepare() };
            if let Err(error) = result {
                fail(&error);
            }
        });
        if spawned.is_err() {
            log::write("could not start the prewarm thread");
        }
    }

    log::write(&format!("ready: press Ctrl {} times to capture", settings.presses));
    win::play(Sound::Started);

    unsafe {
        let mut message: MSG = std::mem::zeroed();
        loop {
            match GetMessageW(&mut message, null_mut(), 0, 0) {
                0 => break,
                -1 => return Err("The message loop failed unexpectedly.".to_string()),
                _ => {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }

    Ok(())
}

// ---- Command line -----------------------------------------------------------

fn wait_until_stopped() {
    let deadline = Instant::now() + Duration::from_secs(15);
    while find_running_instance().is_some() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(200));
    }
}

fn execute(command: Command) -> Result<(), String> {
    match command {
        Command::Run => run_background(false),
        Command::Login => run_background(true),
        Command::Help => {
            win::info_box(HELP);
            Ok(())
        }
        Command::Quit => {
            if let Some(hwnd) = find_running_instance() {
                unsafe {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                wait_until_stopped();
            }
            Ok(())
        }
        Command::Capture => match find_running_instance() {
            Some(hwnd) => {
                unsafe {
                    PostMessageW(hwnd, WM_TRIGGER, 0, 0);
                }
                Ok(())
            }
            None => Err("ChatGPT Hotkey is not running. Start chatgpt-hotkey.exe first.".to_string()),
        },
        Command::Settings => {
            let path = config::settings_path().ok_or("%APPDATA% is not set.")?;
            config::load_or_create(&path)?;
            if win::shell_open("notepad.exe", Some(&format!("\"{}\"", path.display()))) {
                Ok(())
            } else {
                Err(format!("Could not open Notepad. The settings file is {}", path.display()))
            }
        }
        Command::Autostart(enabled) => {
            autostart::set_enabled(enabled)?;
            win::play(Sound::Done);
            thread::sleep(Duration::from_millis(500));
            Ok(())
        }
        Command::ClearCache { sign_out } => {
            // The browser's files cannot be removed while it is running.
            if let Some(hwnd) = find_running_instance() {
                unsafe {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                wait_until_stopped();
            }
            let data_dir = config::local_data_dir().ok_or("%LOCALAPPDATA% is not set.")?;
            browser::clear_cache(&data_dir, None, sign_out)?;
            win::play(Sound::Done);
            thread::sleep(Duration::from_millis(500));
            Ok(())
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Err(error) = parse_args(&args).and_then(execute) {
        log::write(&format!("error: {error}"));
        win::error_box(&error);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_args(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn no_arguments_runs_in_the_background() {
        assert_eq!(parse(&[]), Ok(Command::Run));
    }

    #[test]
    fn simple_commands() {
        assert_eq!(parse(&["--quit"]), Ok(Command::Quit));
        assert_eq!(parse(&["--LOGIN"]), Ok(Command::Login));
        assert_eq!(parse(&["--capture"]), Ok(Command::Capture));
        assert_eq!(parse(&["--settings"]), Ok(Command::Settings));
        assert_eq!(parse(&["--help"]), Ok(Command::Help));
        assert_eq!(parse(&["/?"]), Ok(Command::Help));
    }

    #[test]
    fn autostart_needs_on_or_off() {
        assert_eq!(parse(&["--autostart", "on"]), Ok(Command::Autostart(true)));
        assert_eq!(parse(&["--autostart", "OFF"]), Ok(Command::Autostart(false)));
        assert!(parse(&["--autostart"]).is_err());
        assert!(parse(&["--autostart", "maybe"]).is_err());
    }

    #[test]
    fn clear_cache_with_and_without_sign_out() {
        assert_eq!(parse(&["--clear-cache"]), Ok(Command::ClearCache { sign_out: false }));
        assert_eq!(parse(&["--clear-cache", "--sign-out"]), Ok(Command::ClearCache { sign_out: true }));
        assert!(parse(&["--clear-cache", "--everything"]).is_err());
    }

    #[test]
    fn unknown_or_extra_arguments_are_rejected() {
        assert!(parse(&["--nonsense"]).is_err());
        assert!(parse(&["--quit", "now"]).is_err());
    }
}
