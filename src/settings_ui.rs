//! The Settings window: a plain Win32 window with standard controls.

use std::{
    cell::RefCell,
    ffi::c_void,
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
};

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{CreateFontIndirectW, DeleteObject, HFONT, HGDIOBJ},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{BST_CHECKED, BST_UNCHECKED, ICC_HOTKEY_CLASS, INITCOMMONCONTROLSEX, InitCommonControlsEx},
        HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, SystemParametersInfoForDpi},
        WindowsAndMessaging::{
            BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CB_ADDSTRING,
            CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST, CreateWindowExW, DefWindowProcW, DestroyWindow,
            ES_AUTOHSCROLL, ES_NUMBER, ES_READONLY, GetDlgItem, GetSystemMetrics, GetWindowTextW, IDCANCEL, IDOK,
            IsIconic, IsWindow, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW, NONCLIENTMETRICSW, RegisterClassW,
            SM_CXSCREEN, SM_CYSCREEN, SPI_GETNONCLIENTMETRICS, SW_RESTORE, SW_SHOW, SendMessageW, SetForegroundWindow,
            ShowWindow, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_SETFONT, WNDCLASSW, WS_CAPTION, WS_CHILD,
            WS_EX_CLIENTEDGE, WS_MINIMIZEBOX, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
        },
    },
};

use crate::{
    autostart,
    config::{BrowserChoice, Hotkey, MOD_ALT, MOD_CONTROL, MOD_SHIFT, Settings, URL},
    win::{APP_NAME, wide},
};

const CLASS_NAME: &str = "ChatGPTHotkey.Settings";

const ID_HOTKEY: i32 = 101;
const ID_URL: i32 = 102;
const ID_BROWSER: i32 = 103;
const ID_WIDTH: i32 = 104;
const ID_HEIGHT: i32 = 105;
const ID_AUTOSTART: i32 = 111;
const ID_TRAY: i32 = 112;
const ID_TASKBAR: i32 = 113;
const ID_PREWARM: i32 = 114;
const ID_FOCUS: i32 = 115;
const ID_TOP: i32 = 116;
const ID_ADVANCED: i32 = 120;
const ID_RESET_HOTKEY: i32 = 117;
const ID_RESET_LOGIN: i32 = 118;

// msctls_hotkey32 messages and modifier flags.
const HKM_SETHOTKEY: u32 = 0x0401;
const HKM_GETHOTKEY: u32 = 0x0402;
const HOTKEYF_SHIFT: u32 = 0x01;
const HOTKEYF_CONTROL: u32 = 0x02;
const HOTKEYF_ALT: u32 = 0x04;

const BROWSER_AUTO: usize = 0;
const BROWSER_CHROME: usize = 1;
const BROWSER_BRAVE: usize = 2;
const BROWSER_EDGE: usize = 3;
const BROWSER_CUSTOM: usize = 4;

struct Ui {
    hwnd: HWND,
    font: HFONT,
    /// The settings the window was opened with (keeps values the window
    /// cannot show, such as a custom browser path).
    original: Settings,
    autostart_initial: bool,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

/// The Settings window handle, or null when it is not open. The main message
/// loop uses it so Tab, Enter and Esc work.
pub fn window() -> HWND {
    UI.with(|ui| ui.try_borrow().ok().and_then(|ui| ui.as_ref().map(|ui| ui.hwnd))).unwrap_or(null_mut())
}

/// Opens the Settings window, or brings it to the front if it is already open.
pub fn open(settings: &Settings) {
    let existing = window();
    if !existing.is_null() && unsafe { IsWindow(existing) } != 0 {
        unsafe {
            if IsIconic(existing) != 0 {
                ShowWindow(existing, SW_RESTORE);
            }
            SetForegroundWindow(existing);
        }
        return;
    }

    unsafe {
        let instance = GetModuleHandleW(null());
        let class_name = wide(CLASS_NAME);

        if !CLASS_REGISTERED.swap(true, Ordering::Relaxed) {
            let mut class: WNDCLASSW = zeroed();
            class.lpfnWndProc = Some(window_proc);
            class.hInstance = instance;
            class.lpszClassName = class_name.as_ptr();
            class.hbrBackground = 16 as _; // COLOR_BTNFACE + 1
            class.hIcon = crate::load_icon_large();
            RegisterClassW(&class);

            let controls =
                INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_HOTKEY_CLASS };
            InitCommonControlsEx(&controls);
        }

        let dpi = GetDpiForSystem().max(96);
        let scale = |value: i32| value * dpi as i32 / 96;

        // Client area size at 96 dpi.
        let (client_w, client_h) = (440, 470);
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut frame = RECT { left: 0, top: 0, right: scale(client_w), bottom: scale(client_h) };
        AdjustWindowRectExForDpi(&mut frame, style, 0, 0, dpi);
        let (width, height) = (frame.right - frame.left, frame.bottom - frame.top);
        let x = ((GetSystemMetrics(SM_CXSCREEN) - width) / 2).max(0);
        let y = ((GetSystemMetrics(SM_CYSCREEN) - height) / 2).max(0);

        let title = wide(&format!("{APP_NAME} settings"));
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            style,
            x,
            y,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }

        let font = ui_font(dpi);
        UI.with(|ui| {
            *ui.borrow_mut() =
                Some(Ui { hwnd, font, original: settings.clone(), autostart_initial: autostart::is_enabled() });
        });
        build_controls(hwnd, font, dpi, settings);

        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}

fn ui_font(dpi: u32) -> HFONT {
    unsafe {
        let mut metrics: NONCLIENTMETRICSW = zeroed();
        metrics.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
        if SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            &mut metrics as *mut NONCLIENTMETRICSW as *mut c_void,
            0,
            dpi,
        ) == 0
        {
            return null_mut();
        }
        CreateFontIndirectW(&metrics.lfMessageFont)
    }
}

#[allow(clippy::too_many_arguments)]
fn child(
    parent: HWND,
    font: HFONT,
    scale: &dyn Fn(i32) -> i32,
    class: &str,
    text: &str,
    style: u32,
    ex_style: u32,
    (x, y, w, h): (i32, i32, i32, i32),
    id: i32,
) -> HWND {
    unsafe {
        let class = wide(class);
        let text = wide(text);
        let hwnd = CreateWindowExW(
            ex_style,
            class.as_ptr(),
            text.as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            scale(x),
            scale(y),
            scale(w),
            scale(h),
            parent,
            id as usize as *mut c_void,
            GetModuleHandleW(null()),
            null(),
        );
        if !font.is_null() {
            SendMessageW(hwnd, WM_SETFONT, font as WPARAM, 1);
        }
        hwnd
    }
}

fn build_controls(parent: HWND, font: HFONT, dpi: u32, settings: &Settings) {
    let scale = move |value: i32| value * dpi as i32 / 96;
    let label = |text: &str, y: i32| {
        child(parent, font, &scale, "STATIC", text, 0, 0, (16, y + 4, 128, 20), 0);
    };
    let checkbox = |text: &str, y: i32, id: i32, checked: bool| {
        let hwnd =
            child(parent, font, &scale, "BUTTON", text, WS_TABSTOP | BS_AUTOCHECKBOX as u32, 0, (16, y, 408, 22), id);
        unsafe {
            SendMessageW(hwnd, BM_SETCHECK, if checked { BST_CHECKED } else { BST_UNCHECKED } as WPARAM, 0);
        }
    };

    // Shortcut.
    label("Shortcut", 16);
    let hotkey =
        child(parent, font, &scale, "msctls_hotkey32", "", WS_TABSTOP, WS_EX_CLIENTEDGE, (150, 16, 274, 24), ID_HOTKEY);
    let mut modifiers = 0u32;
    if settings.hotkey.modifiers & MOD_CONTROL != 0 {
        modifiers |= HOTKEYF_CONTROL;
    }
    if settings.hotkey.modifiers & MOD_ALT != 0 {
        modifiers |= HOTKEYF_ALT;
    }
    if settings.hotkey.modifiers & MOD_SHIFT != 0 {
        modifiers |= HOTKEYF_SHIFT;
    }
    unsafe {
        SendMessageW(hotkey, HKM_SETHOTKEY, ((modifiers << 8) | settings.hotkey.vk) as WPARAM, 0);
    }

    // Locked address.
    label("Address (locked)", 52);
    child(
        parent,
        font,
        &scale,
        "EDIT",
        URL,
        ES_READONLY as u32 | ES_AUTOHSCROLL as u32 | WS_TABSTOP,
        WS_EX_CLIENTEDGE,
        (150, 52, 274, 24),
        ID_URL,
    );

    // Browser.
    label("Browser", 88);
    let browser = child(
        parent,
        font,
        &scale,
        "COMBOBOX",
        "",
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP,
        0,
        (150, 88, 274, 200),
        ID_BROWSER,
    );
    let mut items = vec!["Automatic (Chrome, Brave, then Edge)", "Google Chrome", "Brave", "Microsoft Edge"];
    if matches!(settings.browser, BrowserChoice::Path(_)) {
        items.push("Custom (set in Advanced settings)");
    }
    for item in items {
        let item = wide(item);
        unsafe {
            SendMessageW(browser, CB_ADDSTRING, 0, item.as_ptr() as LPARAM);
        }
    }
    let selected = match settings.browser {
        BrowserChoice::Auto => BROWSER_AUTO,
        BrowserChoice::Chrome => BROWSER_CHROME,
        BrowserChoice::Brave => BROWSER_BRAVE,
        BrowserChoice::Edge => BROWSER_EDGE,
        BrowserChoice::Path(_) => BROWSER_CUSTOM,
    };
    unsafe {
        SendMessageW(browser, CB_SETCURSEL, selected, 0);
    }

    // Window size.
    label("Window size", 124);
    let number = ES_NUMBER as u32 | ES_AUTOHSCROLL as u32 | WS_TABSTOP;
    child(
        parent,
        font,
        &scale,
        "EDIT",
        &settings.width.to_string(),
        number,
        WS_EX_CLIENTEDGE,
        (150, 124, 76, 24),
        ID_WIDTH,
    );
    child(parent, font, &scale, "STATIC", "x", 0, 0, (234, 128, 14, 20), 0);
    child(
        parent,
        font,
        &scale,
        "EDIT",
        &settings.height.to_string(),
        number,
        WS_EX_CLIENTEDGE,
        (254, 124, 76, 24),
        ID_HEIGHT,
    );
    child(parent, font, &scale, "STATIC", "pixels", 0, 0, (340, 128, 80, 20), 0);

    // Options.
    checkbox("Start with Windows", 168, ID_AUTOSTART, autostart::is_enabled());
    checkbox("Show the icon in the system tray", 194, ID_TRAY, settings.show_tray_icon);
    checkbox("Show ChatGPT in the taskbar", 220, ID_TASKBAR, settings.show_in_taskbar);
    checkbox("Load ChatGPT in the background so it opens instantly", 246, ID_PREWARM, settings.prewarm);
    checkbox("Hide ChatGPT when I click somewhere else", 272, ID_FOCUS, settings.hide_on_focus_loss);
    checkbox("Keep ChatGPT on top of other windows", 298, ID_TOP, settings.always_on_top);

    child(
        parent,
        font,
        &scale,
        "STATIC",
        "If the tray icon is hidden, start this app again to open Settings.",
        0,
        0,
        (16, 392, 408, 20),
        0,
    );

    // Cache reset shortcut.
    label("Clear cache shortcut", 332);
    let reset = child(
        parent,
        font,
        &scale,
        "msctls_hotkey32",
        "",
        WS_TABSTOP,
        WS_EX_CLIENTEDGE,
        (150, 328, 274, 24),
        ID_RESET_HOTKEY,
    );
    let reset_value =
        settings.reset_hotkey.map_or(0, |hotkey| ((flags_from_modifiers(hotkey.modifiers) << 8) | hotkey.vk) as usize);
    unsafe {
        SendMessageW(reset, HKM_SETHOTKEY, reset_value, 0);
    }
    checkbox("Clearing the cache also signs me out", 360, ID_RESET_LOGIN, settings.reset_clears_login);

    // Buttons.
    child(
        parent,
        font,
        &scale,
        "BUTTON",
        "Advanced settings...",
        WS_TABSTOP | BS_PUSHBUTTON as u32,
        0,
        (16, 420, 150, 30),
        ID_ADVANCED,
    );
    child(parent, font, &scale, "BUTTON", "Cancel", WS_TABSTOP | BS_PUSHBUTTON as u32, 0, (254, 420, 84, 30), IDCANCEL);
    child(parent, font, &scale, "BUTTON", "Save", WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, (346, 420, 78, 30), IDOK);
}

/// Converts the hotkey control's modifier flags into our modifier bits.
fn modifiers_from_flags(flags: u32) -> u32 {
    let mut modifiers = 0;
    if flags & HOTKEYF_CONTROL != 0 {
        modifiers |= MOD_CONTROL;
    }
    if flags & HOTKEYF_ALT != 0 {
        modifiers |= MOD_ALT;
    }
    if flags & HOTKEYF_SHIFT != 0 {
        modifiers |= MOD_SHIFT;
    }
    modifiers
}

/// Converts our modifier bits into the hotkey control's flags.
fn flags_from_modifiers(modifiers: u32) -> u32 {
    let mut flags = 0;
    if modifiers & MOD_CONTROL != 0 {
        flags |= HOTKEYF_CONTROL;
    }
    if modifiers & MOD_ALT != 0 {
        flags |= HOTKEYF_ALT;
    }
    if modifiers & MOD_SHIFT != 0 {
        flags |= HOTKEYF_SHIFT;
    }
    flags
}

fn checked(hwnd: HWND, id: i32) -> bool {
    unsafe { SendMessageW(GetDlgItem(hwnd, id), BM_GETCHECK, 0, 0) == BST_CHECKED as isize }
}

fn text_of(hwnd: HWND, id: i32) -> String {
    let mut buffer = [0u16; 32];
    let length = unsafe { GetWindowTextW(GetDlgItem(hwnd, id), buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

fn show_error(owner: HWND, message: &str) {
    let text = wide(message);
    let title = wide(APP_NAME);
    unsafe {
        MessageBoxW(owner, text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR | MB_SETFOREGROUND);
    }
}

fn read_settings(hwnd: HWND, original: &Settings) -> Result<Settings, String> {
    let mut settings = original.clone();

    let value = unsafe { SendMessageW(GetDlgItem(hwnd, ID_HOTKEY), HKM_GETHOTKEY, 0, 0) } as u32;
    let (vk, flags) = (value & 0xFF, (value >> 8) & 0xFF);
    let mut modifiers = 0;
    if flags & HOTKEYF_CONTROL != 0 {
        modifiers |= MOD_CONTROL;
    }
    if flags & HOTKEYF_ALT != 0 {
        modifiers |= MOD_ALT;
    }
    if flags & HOTKEYF_SHIFT != 0 {
        modifiers |= MOD_SHIFT;
    }
    // Keep a Win-key shortcut from the advanced file if the keys are unchanged.
    if vk == original.hotkey.vk && modifiers == original.hotkey.modifiers & !crate::config::MOD_WIN {
        modifiers |= original.hotkey.modifiers & crate::config::MOD_WIN;
    }
    settings.hotkey = Hotkey::from_parts(modifiers, vk).map_err(|problem| format!("The shortcut {problem}"))?;

    let size = |id: i32, name: &str, min: u32, max: u32| -> Result<u32, String> {
        text_of(hwnd, id)
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| format!("The window {name} must be a number from {min} to {max}."))
    };
    settings.width = size(ID_WIDTH, "width", 320, 8000)?;
    settings.height = size(ID_HEIGHT, "height", 240, 8000)?;

    match unsafe { SendMessageW(GetDlgItem(hwnd, ID_BROWSER), CB_GETCURSEL, 0, 0) } as usize {
        BROWSER_AUTO => settings.browser = BrowserChoice::Auto,
        BROWSER_CHROME => settings.browser = BrowserChoice::Chrome,
        BROWSER_BRAVE => settings.browser = BrowserChoice::Brave,
        BROWSER_EDGE => settings.browser = BrowserChoice::Edge,
        _ => {} // Custom path: unchanged.
    }

    settings.show_tray_icon = checked(hwnd, ID_TRAY);
    settings.show_in_taskbar = checked(hwnd, ID_TASKBAR);
    settings.prewarm = checked(hwnd, ID_PREWARM);
    settings.hide_on_focus_loss = checked(hwnd, ID_FOCUS);
    settings.always_on_top = checked(hwnd, ID_TOP);

    // The cache shortcut is optional: an empty box turns it off.
    let reset_value = unsafe { SendMessageW(GetDlgItem(hwnd, ID_RESET_HOTKEY), HKM_GETHOTKEY, 0, 0) } as u32;
    let (reset_vk, reset_flags) = (reset_value & 0xFF, (reset_value >> 8) & 0xFF);
    settings.reset_hotkey = if reset_vk == 0 {
        None
    } else {
        let modifiers = modifiers_from_flags(reset_flags);
        Some(Hotkey::from_parts(modifiers, reset_vk).map_err(|problem| format!("The cache shortcut {problem}"))?)
    };
    settings.reset_clears_login = checked(hwnd, ID_RESET_LOGIN);
    Ok(settings)
}

fn save(hwnd: HWND) {
    let Some((original, autostart_initial)) =
        UI.with(|ui| ui.borrow().as_ref().map(|ui| (ui.original.clone(), ui.autostart_initial)))
    else {
        return;
    };

    let settings = match read_settings(hwnd, &original) {
        Ok(settings) => settings,
        Err(problem) => return show_error(hwnd, &problem),
    };

    if let Err(problem) = crate::apply_settings(settings) {
        return show_error(hwnd, &problem);
    }

    let want_autostart = checked(hwnd, ID_AUTOSTART);
    if want_autostart != autostart_initial
        && let Err(problem) = autostart::set_enabled(want_autostart)
    {
        return show_error(hwnd, &problem);
    }

    unsafe {
        DestroyWindow(hwnd);
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as i32;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            if code == BN_CLICKED {
                match id {
                    IDOK => save(hwnd),
                    IDCANCEL => unsafe {
                        DestroyWindow(hwnd);
                    },
                    ID_ADVANCED => crate::open_advanced_settings(),
                    _ => {}
                }
            }
            0
        }
        WM_CLOSE => {
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            let taken = UI.with(|ui| ui.try_borrow_mut().ok().and_then(|mut ui| ui.take()));
            if let Some(ui) = taken
                && !ui.font.is_null()
            {
                unsafe {
                    DeleteObject(ui.font as HGDIOBJ);
                }
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}
