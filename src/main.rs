// Release builds have no console window; the app lives in the system tray.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod browser;
mod config;
mod log;
mod settings_ui;
mod win;

use std::{
    cell::RefCell,
    ffi::c_void,
    fs,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::atomic::{AtomicU32, Ordering},
    time::SystemTime,
};

use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        Input::KeyboardAndMouse::{MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey},
        Shell::{
            NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY,
            NOTIFYICONDATAW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            ASFW_ANY, AllowSetForegroundWindow, AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
            DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GA_ROOTOWNER, GWL_EXSTYLE, GetAncestor,
            GetCursorPos, GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, HICON,
            HWND_NOTOPMOST, HWND_TOPMOST, IDI_APPLICATION, IMAGE_ICON, IsDialogMessageW, IsIconic, IsWindow,
            IsWindowVisible, KillTimer, LR_DEFAULTCOLOR, LoadIconW, LoadImageW, MF_CHECKED, MF_SEPARATOR, MF_STRING,
            MSG, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXICON, SM_CXSMICON,
            SM_CYICON, SM_CYSMICON, SPI_GETWORKAREA, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNA, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetMenuDefaultItem, SetTimer, SetWindowLongPtrW,
            SetWindowPos, ShowWindow, SystemParametersInfoW, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
            TrackPopupMenu, TranslateMessage, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP,
            WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
        },
    },
};

use config::Settings;
use win::{APP_NAME, wide};

const WINDOW_CLASS: &str = "ChatGPTHotkey.Tray";
const SINGLE_INSTANCE_MUTEX: &str = "Local\\ChatGPTHotkey.SingleInstance";

/// Tray icon callback.
const WM_TRAY: u32 = WM_APP + 1;
/// Sent by a second copy of the app: "toggle the window and exit".
const WM_TOGGLE_REQUEST: u32 = WM_APP + 2;

const HOTKEY_ID: i32 = 1;
const RESET_HOTKEY_ID: i32 = 2;
const TRAY_ID: u32 = 1;

const TIMER_LAUNCH: usize = 1;
const TIMER_FOCUS: usize = 2;
const TIMER_SETTINGS: usize = 3;

const CMD_TOGGLE: usize = 100;
const CMD_OPEN_IN_BROWSER: usize = 101;
const CMD_AUTOSTART: usize = 102;
const CMD_EDIT_SETTINGS: usize = 103;
const CMD_QUIT: usize = 104;
const CMD_SETTINGS: usize = 105;
const CMD_RESET_CACHE: usize = 106;

/// Explorer broadcasts this after it restarts; the tray icon must be re-added.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` with the app state. Returns `None` if the state is unavailable
/// (not created yet, or already borrowed by a caller further up the stack).
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| cell.try_borrow_mut().ok()?.as_mut().map(f))
}

struct App {
    hwnd: HWND,
    icon: HICON,
    settings: Settings,
    settings_path: PathBuf,
    settings_modified: Option<SystemTime>,
    hotkey_registered: bool,
    reset_hotkey_registered: bool,
    tray_visible: bool,
    /// The dedicated ChatGPT window, once found.
    chat_window: HWND,
    /// Process that owns the chat window, used to re-attach if the handle is lost.
    browser_pid: Option<u32>,
    launch: Option<browser::Launch>,
    /// The user asked for the window while the browser was still starting.
    show_when_ready: bool,
    /// The window was started off-screen (pre-warm) and needs centring before
    /// it is first shown.
    needs_center: bool,
    /// Whether the chat window has had focus since it was last shown; used by
    /// hide-on-focus-loss so it does not hide before the user ever clicked it.
    chat_had_focus: bool,
}

fn modified_time(path: &PathBuf) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl App {
    // ----- tray icon -----

    fn tray_data(&self) -> NOTIFYICONDATAW {
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.hwnd;
        data.uID = TRAY_ID;
        data
    }

    fn tooltip(&self) -> String {
        if self.hotkey_registered {
            format!("{APP_NAME} ({})", self.settings.hotkey.display())
        } else {
            format!("{APP_NAME} (shortcut unavailable)")
        }
    }

    fn tray_add(&mut self) {
        self.tray_visible = true;
        let mut data = self.tray_data();
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = WM_TRAY;
        data.hIcon = self.icon;
        win::copy_into(&mut data.szTip, &self.tooltip());
        unsafe {
            Shell_NotifyIconW(NIM_ADD, &data);
        }
    }

    fn tray_refresh_tooltip(&self) {
        if !self.tray_visible {
            return;
        }
        let mut data = self.tray_data();
        data.uFlags = NIF_TIP;
        win::copy_into(&mut data.szTip, &self.tooltip());
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    fn tray_remove(&mut self) {
        if !self.tray_visible {
            return;
        }
        self.tray_visible = false;
        let data = self.tray_data();
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &data);
        }
    }

    /// Non-blocking notification from the tray icon.
    fn notify(&self, title: &str, message: &str, warning: bool) {
        if !self.tray_visible {
            return;
        }
        let mut data = self.tray_data();
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO };
        win::copy_into(&mut data.szInfoTitle, title);
        win::copy_into(&mut data.szInfo, message);
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    // ----- hotkey and settings -----

    /// Registers the show/hide shortcut and the cache-reset shortcut.
    /// Only the show/hide one is required; a conflicting reset shortcut is
    /// reported but does not stop the app.
    fn register_hotkey(&mut self) {
        unsafe {
            UnregisterHotKey(self.hwnd, HOTKEY_ID);
            UnregisterHotKey(self.hwnd, RESET_HOTKEY_ID);
            let hotkey = self.settings.hotkey;
            self.hotkey_registered =
                RegisterHotKey(self.hwnd, HOTKEY_ID, hotkey.modifiers | MOD_NOREPEAT, hotkey.vk) != 0;
            self.reset_hotkey_registered = match self.settings.reset_hotkey {
                Some(reset) => {
                    RegisterHotKey(self.hwnd, RESET_HOTKEY_ID, reset.modifiers | MOD_NOREPEAT, reset.vk) != 0
                }
                None => false,
            };
        }
    }

    /// Clears the ChatGPT window's cache (or everything, with sign-out) and
    /// opens a fresh window.
    fn reset_cache(&mut self) {
        let Some(data_dir) = config::local_data_dir() else {
            self.notify("Could not clear the cache", "%LOCALAPPDATA% is not set.", true);
            return;
        };

        let pid = self.launch.as_ref().map(|launch| launch.pid()).or(self.browser_pid);
        // Forget the old window first so nothing re-attaches to it.
        self.chat_window = null_mut();
        self.browser_pid = None;
        self.launch = None;
        self.show_when_ready = false;

        let clear_login = self.settings.reset_clears_login;
        match browser::clear_cache(&data_dir, pid, clear_login) {
            Ok(removed) => {
                log::write(&format!("cache reset: {removed} folder(s) removed, sign-out: {clear_login}"));
                let message = if clear_login {
                    "Cache and cookies were cleared. You will need to sign in again."
                } else {
                    "Cache was cleared. You stay signed in."
                };
                self.notify("ChatGPT reset", message, false);
                self.start_launch(true);
            }
            Err(problem) => {
                log::write(&format!("cache reset failed: {problem}"));
                self.notify("Could not clear the cache", &problem, true);
            }
        }
    }

    fn hotkey_conflict_message(&self) -> String {
        format!(
            "{} is already used by another app. Choose a different hotkey in the settings (right-click the tray icon > Edit settings).",
            self.settings.hotkey.display()
        )
    }

    fn update_focus_timer(&self) {
        unsafe {
            if self.settings.hide_on_focus_loss {
                SetTimer(self.hwnd, TIMER_FOCUS, 150, None);
            } else {
                KillTimer(self.hwnd, TIMER_FOCUS);
            }
        }
    }

    /// Applies everything that depends on the current settings.
    fn after_settings_change(&mut self) {
        self.update_focus_timer();
        self.apply_always_on_top();
        self.apply_taskbar_button();
        if self.settings.show_tray_icon {
            if !self.tray_visible {
                self.tray_add();
            }
        } else {
            self.tray_remove();
        }
        self.tray_refresh_tooltip();
        if self.settings.prewarm && self.chat_window().is_none() && self.launch.is_none() {
            self.start_launch(false);
        }
    }

    /// Applies settings chosen in the Settings window and saves them.
    fn apply(&mut self, new: config::Settings) -> Result<(), String> {
        let old = self.settings.clone();
        let hotkey_changed = new.hotkey != old.hotkey || new.reset_hotkey != old.reset_hotkey;
        self.settings = new;

        if hotkey_changed || !self.hotkey_registered {
            self.register_hotkey();
            if !self.hotkey_registered {
                let taken = self.settings.hotkey.display();
                self.settings = old;
                self.register_hotkey();
                return Err(format!("{taken} is already used by another app. Choose a different shortcut."));
            }
        }

        config::save(&self.settings_path, &self.settings)?;
        // Our own write must not trigger the "settings updated" reload.
        self.settings_modified = modified_time(&self.settings_path);
        self.after_settings_change();
        Ok(())
    }

    fn check_settings_file(&mut self) {
        let modified = modified_time(&self.settings_path);
        if modified.is_none() || modified == self.settings_modified {
            return;
        }
        self.settings_modified = modified;

        let loaded = match config::load_or_create(&self.settings_path) {
            Ok(loaded) => loaded,
            Err(error) => {
                self.notify("Settings not reloaded", &error, true);
                return;
            }
        };

        let hotkey_changed = loaded.settings.hotkey != self.settings.hotkey
            || loaded.settings.reset_hotkey != self.settings.reset_hotkey;
        self.settings = loaded.settings;

        if hotkey_changed || !self.hotkey_registered {
            self.register_hotkey();
        }
        self.after_settings_change();

        if !self.hotkey_registered {
            self.notify("Shortcut unavailable", &self.hotkey_conflict_message(), true);
        } else if !loaded.warnings.is_empty() {
            self.notify("Some settings were ignored", &loaded.warnings.join("\n"), true);
        } else {
            self.notify(
                "Settings updated",
                &format!("Press {} to show or hide ChatGPT.", self.settings.hotkey.display()),
                false,
            );
        }
    }

    // ----- the ChatGPT window -----

    fn chat_window(&mut self) -> Option<HWND> {
        if !self.chat_window.is_null() && unsafe { IsWindow(self.chat_window) } != 0 {
            return Some(self.chat_window);
        }

        // The tracked handle is gone. If its browser process is still running
        // with a window, re-attach to that instead of starting another one.
        if !self.chat_window.is_null() {
            log::write("tracked window handle is gone");
        }
        self.chat_window = null_mut();
        if let Some(hwnd) = self.browser_pid.and_then(browser::adopt) {
            log::write("re-attached to the browser's existing window");
            self.chat_window = hwnd;
            return Some(hwnd);
        }
        None
    }

    fn chat_window_shown(&mut self) -> bool {
        self.chat_window().is_some_and(|hwnd| unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 })
    }

    fn chat_window_focused(&mut self) -> bool {
        let Some(hwnd) = self.chat_window() else { return false };
        unsafe {
            let foreground = GetForegroundWindow();
            // Popups such as file pickers are owned by the chat window.
            !foreground.is_null() && (foreground == hwnd || GetAncestor(foreground, GA_ROOTOWNER) == hwnd)
        }
    }

    /// Hotkey behaviour: hidden or behind other windows -> bring to front;
    /// already in front -> hide.
    fn toggle(&mut self) {
        if self.chat_window().is_some() {
            if self.chat_window_shown() && self.chat_window_focused() {
                self.hide();
            } else {
                self.show();
            }
        } else if self.launch.is_some() {
            // Still starting: show it as soon as it is ready.
            log::write("hotkey pressed while the browser is still starting");
            self.show_when_ready = true;
        } else {
            log::write("hotkey pressed: no window, starting the browser");
            self.start_launch(true);
        }
    }

    fn show(&mut self) {
        let Some(hwnd) = self.chat_window() else {
            if self.launch.is_some() {
                self.show_when_ready = true;
            } else {
                self.start_launch(true);
            }
            return;
        };
        set_taskbar_button(hwnd, self.settings.show_in_taskbar);
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_SHOW);
            }
        }
        if self.needs_center {
            self.needs_center = false;
            center_window(hwnd);
        }
        unsafe {
            SetForegroundWindow(hwnd);
        }
        self.apply_always_on_top();
        self.chat_had_focus = false;
    }

    fn hide(&mut self) {
        if let Some(hwnd) = self.chat_window() {
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
        self.chat_had_focus = false;
    }

    fn apply_taskbar_button(&mut self) {
        if let Some(hwnd) = self.chat_window() {
            set_taskbar_button(hwnd, self.settings.show_in_taskbar);
        }
    }

    fn apply_always_on_top(&mut self) {
        if let Some(hwnd) = self.chat_window() {
            let order = if self.settings.always_on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
            unsafe {
                SetWindowPos(hwnd, order, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    fn open_in_default_browser(&self) {
        if !win::shell_open(config::URL, None) {
            self.notify("Could not open ChatGPT", "Windows could not open your default browser.", true);
        }
    }

    /// Starts the dedicated browser window. With `show` false the window is
    /// started off-screen and hidden as soon as it exists (pre-warming).
    fn start_launch(&mut self, show: bool) {
        let browser = match browser::find(&self.settings.browser) {
            Ok(browser) => browser,
            Err(problem) if !show => {
                self.notify("ChatGPT window not pre-loaded", &problem, true);
                return;
            }
            Err(problem) => {
                self.open_in_default_browser();
                self.notify(
                    "Opened in your default browser",
                    &format!("{problem} A normal browser tab was opened instead, which the shortcut cannot hide."),
                    true,
                );
                return;
            }
        };

        let Some(data_dir) = config::local_data_dir() else {
            self.notify("Could not open ChatGPT", "%LOCALAPPDATA% is not set.", true);
            return;
        };

        log::write(&format!("starting {} (visible: {show})", browser.exe.display()));
        match browser::launch(&browser, &self.settings, &data_dir, !show) {
            Ok(launch) => {
                self.launch = Some(launch);
                self.show_when_ready = show;
                self.needs_center = !show;
                unsafe {
                    // Poll fast so a pre-warmed window is hidden before it can flash.
                    SetTimer(self.hwnd, TIMER_LAUNCH, 15, None);
                }
            }
            Err(error) => {
                self.notify("Could not start the browser", &format!("{}: {error}", browser.exe.display()), true)
            }
        }
    }

    fn poll_launch(&mut self) {
        let Some(launch) = self.launch.as_mut() else {
            unsafe {
                KillTimer(self.hwnd, TIMER_LAUNCH);
            }
            return;
        };

        if let Some((hwnd, how)) = launch.poll() {
            self.launch = None;
            self.chat_window = hwnd;
            self.browser_pid = Some(browser::window_pid(hwnd));
            log::write(&format!("found the ChatGPT window ({how})"));
            unsafe {
                KillTimer(self.hwnd, TIMER_LAUNCH);
            }
            self.finish_launch(hwnd);
        } else if launch.timed_out() {
            let pid = launch.pid();
            self.launch = None;
            unsafe {
                KillTimer(self.hwnd, TIMER_LAUNCH);
            }
            // Last resort: the window may exist but not have matched (for
            // example if it was minimised). Attach to it instead of letting
            // the next press start a second one.
            if let Some(hwnd) = browser::adopt(pid) {
                log::write("launch timed out, but attached to the started process's window");
                self.chat_window = hwnd;
                self.browser_pid = Some(pid);
                self.finish_launch(hwnd);
                return;
            }
            log::write("launch timed out: no window found");
            self.show_when_ready = false;
            self.notify(
                "ChatGPT window did not appear",
                "The browser started but no window was found. Press the shortcut to try again.",
                true,
            );
        }
    }

    /// Show a freshly found window if the user asked for it, otherwise hide it.
    fn finish_launch(&mut self, hwnd: HWND) {
        if self.show_when_ready {
            self.show_when_ready = false;
            self.show();
        } else {
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
            }
            self.apply_taskbar_button();
            self.apply_always_on_top();
            self.chat_had_focus = false;
        }
    }

    fn check_focus_loss(&mut self) {
        if !self.settings.hide_on_focus_loss || !self.chat_window_shown() {
            self.chat_had_focus = false;
            return;
        }

        if self.chat_window_focused() {
            self.chat_had_focus = true;
        } else if self.chat_had_focus {
            // Our own tray menu taking focus should not hide the window.
            if unsafe { GetForegroundWindow() } != self.hwnd {
                self.hide();
            }
        }
    }

    fn shutdown(&mut self) {
        unsafe {
            KillTimer(self.hwnd, TIMER_LAUNCH);
            KillTimer(self.hwnd, TIMER_FOCUS);
            KillTimer(self.hwnd, TIMER_SETTINGS);
            if self.hotkey_registered {
                UnregisterHotKey(self.hwnd, HOTKEY_ID);
                self.hotkey_registered = false;
            }
            if self.reset_hotkey_registered {
                UnregisterHotKey(self.hwnd, RESET_HOTKEY_ID);
                self.reset_hotkey_registered = false;
            }
        }
        // Never leave an invisible browser running with no way to reach it:
        // close the hidden window (your login stays saved in its profile).
        if let Some(hwnd) = self.chat_window() {
            unsafe {
                if IsWindowVisible(hwnd) == 0 {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
            }
        }
        self.tray_remove();
    }
}

/// Shows or hides the window's taskbar button. A window can only lose its
/// button while hidden, so a visible window is briefly hidden and shown again.
fn set_taskbar_button(hwnd: HWND, show: bool) {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let wanted = if show {
            (style & !WS_EX_TOOLWINDOW) | WS_EX_APPWINDOW
        } else {
            (style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW
        };
        if wanted == style {
            return;
        }
        let visible = IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0;
        if visible {
            ShowWindow(hwnd, SW_HIDE);
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted as isize);
        if visible {
            ShowWindow(hwnd, SW_SHOWNA);
        }
    }
}

/// Opens the Settings window with the current settings.
pub fn open_settings_window() {
    if let Some(settings) = with_app(|app| app.settings.clone()) {
        settings_ui::open(&settings);
    }
}

/// Applies and saves settings from the Settings window.
pub fn apply_settings(settings: config::Settings) -> Result<(), String> {
    with_app(|app| app.apply(settings)).unwrap_or_else(|| Err("The app is busy. Try again.".to_string()))
}

/// Opens the settings file in Notepad.
pub fn open_advanced_settings() {
    with_app(|app| {
        let path = format!("\"{}\"", app.settings_path.display());
        if !win::shell_open("notepad.exe", Some(&path)) {
            app.notify("Could not open settings", &app.settings_path.display().to_string(), true);
        }
    });
}

fn center_window(hwnd: HWND) {
    unsafe {
        let mut work = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        let mut rect = work;
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut c_void, 0) == 0
            || GetWindowRect(hwnd, &mut rect) == 0
        {
            return;
        }
        let x = work.left + ((work.right - work.left) - (rect.right - rect.left)).max(0) / 2;
        let y = work.top + ((work.bottom - work.top) - (rect.bottom - rect.top)).max(0) / 2;
        SetWindowPos(hwnd, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

fn append_menu_item(menu: windows_sys::Win32::UI::WindowsAndMessaging::HMENU, id: usize, text: &str, checked: bool) {
    let text = wide(text);
    let flags = MF_STRING | if checked { MF_CHECKED } else { 0 };
    unsafe {
        AppendMenuW(menu, flags, id, text.as_ptr());
    }
}

fn show_tray_menu(hwnd: HWND) {
    let Some((shown, hotkey)) = with_app(|app| {
        let hotkey = app.hotkey_registered.then(|| app.settings.hotkey.display());
        (app.chat_window_shown(), hotkey)
    }) else {
        return;
    };

    let toggle_label = match (shown, hotkey) {
        (true, Some(hotkey)) => format!("Hide ChatGPT\t{hotkey}"),
        (true, None) => "Hide ChatGPT".to_string(),
        (false, Some(hotkey)) => format!("Show ChatGPT\t{hotkey}"),
        (false, None) => "Show ChatGPT".to_string(),
    };

    let command = unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        append_menu_item(menu, CMD_TOGGLE, &toggle_label, false);
        append_menu_item(menu, CMD_OPEN_IN_BROWSER, "Open in default browser", false);
        append_menu_item(menu, CMD_RESET_CACHE, "Clear cache and reload", false);
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        append_menu_item(menu, CMD_AUTOSTART, "Start with Windows", autostart::is_enabled());
        append_menu_item(menu, CMD_SETTINGS, "Settings...", false);
        append_menu_item(menu, CMD_EDIT_SETTINGS, "Advanced settings...", false);
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        append_menu_item(menu, CMD_QUIT, "Quit", false);
        SetMenuDefaultItem(menu, CMD_TOGGLE as u32, 0);

        let mut cursor = POINT { x: 0, y: 0 };
        GetCursorPos(&mut cursor);

        // Required so the menu closes when the user clicks elsewhere.
        SetForegroundWindow(hwnd);
        let command =
            TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, cursor.x, cursor.y, 0, hwnd, null());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        command as usize
    };

    match command {
        CMD_TOGGLE => {
            // From the menu the chat window is never the focused window, so
            // decide by visibility instead of using the hotkey logic.
            with_app(|app| if shown { app.hide() } else { app.show() });
        }
        CMD_OPEN_IN_BROWSER => {
            with_app(|app| app.open_in_default_browser());
        }
        CMD_AUTOSTART => {
            if let Err(error) = autostart::set_enabled(!autostart::is_enabled()) {
                with_app(|app| app.notify("Start with Windows", &error, true));
            }
        }
        CMD_SETTINGS => open_settings_window(),
        CMD_RESET_CACHE => with_app(App::reset_cache).unwrap_or(()),
        CMD_EDIT_SETTINGS => open_advanced_settings(),
        CMD_QUIT => unsafe {
            with_app(App::shutdown);
            DestroyWindow(hwnd);
        },
        _ => {}
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_HOTKEY if wparam == HOTKEY_ID as usize => {
            with_app(App::toggle);
            0
        }
        WM_HOTKEY if wparam == RESET_HOTKEY_ID as usize => {
            with_app(App::reset_cache);
            0
        }
        WM_TOGGLE_REQUEST => {
            // With the tray icon hidden, starting the app again is the way to
            // reach Settings.
            if with_app(|app| app.tray_visible).unwrap_or(true) {
                with_app(App::toggle);
            } else {
                open_settings_window();
            }
            0
        }
        WM_TRAY => {
            match lparam as u32 {
                WM_LBUTTONUP => {
                    with_app(|app| if app.chat_window_shown() { app.hide() } else { app.show() });
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => show_tray_menu(hwnd),
                _ => {}
            }
            0
        }
        WM_TIMER => {
            match wparam {
                TIMER_LAUNCH => with_app(App::poll_launch),
                TIMER_FOCUS => with_app(App::check_focus_loss),
                TIMER_SETTINGS => with_app(App::check_settings_file),
                _ => None,
            };
            0
        }
        WM_DESTROY => {
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ if message != 0 && message == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            with_app(|app| {
                if app.tray_visible {
                    app.tray_add();
                }
            });
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn load_icon() -> HICON {
    unsafe { load_icon_sized(GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)) }
}

pub fn load_icon_large() -> HICON {
    unsafe { load_icon_sized(GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON)) }
}

fn load_icon_sized(width: i32, height: i32) -> HICON {
    unsafe {
        let module = GetModuleHandleW(null());
        // Resource ID 1 is embedded by build.rs (app.rc).
        let icon = LoadImageW(module, 1 as _, IMAGE_ICON, width, height, LR_DEFAULTCOLOR);
        if icon.is_null() { LoadIconW(null_mut(), IDI_APPLICATION) } else { icon }
    }
}

fn run() -> Result<(), String> {
    let class_name = wide(WINDOW_CLASS);

    // Only one copy may run. Launching it again just toggles the window,
    // which makes a pinned taskbar/desktop shortcut useful too.
    unsafe {
        let mutex_name = wide(SINGLE_INSTANCE_MUTEX);
        let mutex = CreateMutexW(null(), 0, mutex_name.as_ptr());
        if !mutex.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
            let existing = FindWindowW(class_name.as_ptr(), null());
            if !existing.is_null() {
                // This process was just started by the user, so it may bring
                // windows to the front; let the running copy do that.
                AllowSetForegroundWindow(ASFW_ANY);
                PostMessageW(existing, WM_TOGGLE_REQUEST, 0, 0);
            }
            return Ok(());
        }
        // The mutex handle is intentionally kept open until the process exits.
    }

    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    log::init();
    let settings_path = config::settings_path().ok_or("%APPDATA% is not set, so settings cannot be stored.")?;
    let loaded = config::load_or_create(&settings_path)?;
    autostart::refresh_location();

    let hwnd = unsafe {
        let instance = GetModuleHandleW(null());
        let mut class: WNDCLASSW = std::mem::zeroed();
        class.lpfnWndProc = Some(window_proc);
        class.hInstance = instance;
        class.lpszClassName = class_name.as_ptr();
        if RegisterClassW(&class) == 0 {
            return Err("Could not register the tray window class.".to_string());
        }

        let taskbar_created = wide("TaskbarCreated");
        TASKBAR_CREATED.store(RegisterWindowMessageW(taskbar_created.as_ptr()), Ordering::Relaxed);

        // A hidden, never-shown window that receives hotkey, tray and timer
        // messages. (Not message-only, so it also receives TaskbarCreated.)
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
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err("Could not create the tray window.".to_string());
        }
        hwnd
    };

    let mut app = App {
        hwnd,
        icon: load_icon(),
        settings_modified: modified_time(&settings_path),
        settings: loaded.settings,
        settings_path,
        hotkey_registered: false,
        reset_hotkey_registered: false,
        tray_visible: false,
        chat_window: null_mut(),
        browser_pid: None,
        launch: None,
        show_when_ready: false,
        needs_center: false,
        chat_had_focus: false,
    };

    app.register_hotkey();
    if app.settings.show_tray_icon {
        app.tray_add();
    }
    app.update_focus_timer();
    unsafe {
        SetTimer(hwnd, TIMER_SETTINGS, 1000, None);
    }
    if app.settings.prewarm {
        app.start_launch(false);
    }

    if !app.hotkey_registered {
        app.notify("Shortcut unavailable", &app.hotkey_conflict_message(), true);
    } else if !loaded.warnings.is_empty() {
        app.notify("Some settings were ignored", &loaded.warnings.join("\n"), true);
    } else if loaded.created {
        app.notify(
            &format!("{APP_NAME} is running"),
            &format!(
                "Press {} to show or hide ChatGPT. Right-click this icon for settings.",
                app.settings.hotkey.display()
            ),
            false,
        );
    }

    APP.with(|cell| *cell.borrow_mut() = Some(app));

    unsafe {
        let mut message: MSG = std::mem::zeroed();
        loop {
            match GetMessageW(&mut message, null_mut(), 0, 0) {
                0 => break,
                -1 => {
                    with_app(App::shutdown);
                    return Err("The message loop failed unexpectedly.".to_string());
                }
                _ => {
                    // Keep Tab, Enter and Esc working in the Settings window.
                    let settings_window = settings_ui::window();
                    if !settings_window.is_null() && IsDialogMessageW(settings_window, &message) != 0 {
                        continue;
                    }
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }

    Ok(())
}

fn main() {
    if let Err(error) = run() {
        win::error_box(&error);
        std::process::exit(1);
    }
}
