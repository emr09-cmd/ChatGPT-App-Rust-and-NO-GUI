//! Settings file handling and hotkey parsing.
//!
//! This module is plain Rust with no Windows API calls, so it can be unit
//! tested on any platform.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;

pub const DEFAULT_HOTKEY: &str = "Ctrl+Alt+G";
pub const DEFAULT_RESET_HOTKEY: &str = "Ctrl+Alt+Shift+R";
/// The page the app opens. It is fixed and cannot be changed in settings.
pub const URL: &str = "https://chatgpt.com";
pub const DEFAULT_WIDTH: u32 = 900;
pub const DEFAULT_HEIGHT: u32 = 650;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub vk: u32,
}

/// Named keys. The first entry for a virtual-key code is its display name.
const NAMED_KEYS: &[(&str, u32)] = &[
    ("Space", 0x20),
    ("Enter", 0x0D),
    ("Return", 0x0D),
    ("Tab", 0x09),
    ("Esc", 0x1B),
    ("Escape", 0x1B),
    ("Backspace", 0x08),
    ("Insert", 0x2D),
    ("Ins", 0x2D),
    ("Delete", 0x2E),
    ("Del", 0x2E),
    ("Home", 0x24),
    ("End", 0x23),
    ("PageUp", 0x21),
    ("PgUp", 0x21),
    ("PageDown", 0x22),
    ("PgDn", 0x22),
    ("Up", 0x26),
    ("Down", 0x28),
    ("Left", 0x25),
    ("Right", 0x27),
    ("Pause", 0x13),
    ("PrintScreen", 0x2C),
    ("`", 0xC0),
    ("Backtick", 0xC0),
    ("-", 0xBD),
    ("Minus", 0xBD),
    ("=", 0xBB),
    ("Equals", 0xBB),
    ("[", 0xDB),
    ("]", 0xDD),
    (";", 0xBA),
    ("'", 0xDE),
    (",", 0xBC),
    ("Comma", 0xBC),
    (".", 0xBE),
    ("Period", 0xBE),
    ("/", 0xBF),
    ("Slash", 0xBF),
    ("\\", 0xDC),
    ("Backslash", 0xDC),
];

fn key_from_name(name: &str) -> Option<u32> {
    let upper = name.to_ascii_uppercase();
    let bytes = upper.as_bytes();

    if bytes.len() == 1 && (bytes[0].is_ascii_uppercase() || bytes[0].is_ascii_digit()) {
        return Some(bytes[0] as u32);
    }

    if let Some(number) = upper.strip_prefix('F')
        && let Ok(n) = number.parse::<u32>()
        && (1..=24).contains(&n)
    {
        return Some(0x70 + n - 1);
    }

    if let Some(number) = upper.strip_prefix("NUM")
        && let Ok(n) = number.parse::<u32>()
        && n <= 9
    {
        return Some(0x60 + n);
    }

    NAMED_KEYS.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|&(_, vk)| vk)
}

fn key_display(vk: u32) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
        _ => NAMED_KEYS
            .iter()
            .find(|&&(_, code)| code == vk)
            .map(|(name, _)| (*name).to_string())
            .unwrap_or_else(|| format!("0x{vk:02X}")),
    }
}

impl Hotkey {
    pub fn parse(text: &str) -> Result<Hotkey, String> {
        let mut modifiers = 0;
        let mut vk = None;

        // A trailing "+" means the plus key itself is not supported, so a
        // simple split is fine; empty parts are rejected below.
        for raw in text.split('+') {
            let part = raw.trim();
            if part.is_empty() {
                return Err(format!("\"{text}\" is not a valid shortcut."));
            }

            let modifier = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => Some(MOD_CONTROL),
                "alt" => Some(MOD_ALT),
                "shift" => Some(MOD_SHIFT),
                "win" | "windows" | "super" | "meta" => Some(MOD_WIN),
                _ => None,
            };

            if let Some(modifier) = modifier {
                modifiers |= modifier;
                continue;
            }

            if vk.is_some() {
                return Err(format!("\"{text}\" has more than one non-modifier key."));
            }

            vk = Some(key_from_name(part).ok_or_else(|| format!("Unknown key \"{part}\" in \"{text}\"."))?);
        }

        let vk = vk.ok_or_else(|| format!("\"{text}\" has no key, only modifiers."))?;
        Hotkey::from_parts(modifiers, vk).map_err(|problem| format!("\"{text}\": {problem}"))
    }

    /// Builds a hotkey from modifier flags and a virtual-key code, rejecting
    /// combinations that would break normal typing.
    pub fn from_parts(modifiers: u32, vk: u32) -> Result<Hotkey, String> {
        let is_function_key = (0x70..=0x87).contains(&vk);

        if vk == 0 {
            return Err("choose a key.".to_string());
        }
        if modifiers == 0 && !is_function_key {
            return Err("needs at least one of Ctrl, Alt, Shift or Win (only F1-F24 work alone).".to_string());
        }
        if modifiers == MOD_SHIFT && !is_function_key {
            return Err("would block normal typing. Add Ctrl, Alt or Win.".to_string());
        }

        Ok(Hotkey { modifiers, vk })
    }

    pub fn display(&self) -> String {
        let mut parts = Vec::new();
        if self.modifiers & MOD_CONTROL != 0 {
            parts.push("Ctrl".to_string());
        }
        if self.modifiers & MOD_ALT != 0 {
            parts.push("Alt".to_string());
        }
        if self.modifiers & MOD_SHIFT != 0 {
            parts.push("Shift".to_string());
        }
        if self.modifiers & MOD_WIN != 0 {
            parts.push("Win".to_string());
        }
        parts.push(key_display(self.vk));
        parts.join("+")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserChoice {
    Auto,
    Edge,
    Chrome,
    Brave,
    Path(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub hotkey: Hotkey,
    pub width: u32,
    pub height: u32,
    pub browser: BrowserChoice,
    pub prewarm: bool,
    /// Shortcut that clears the ChatGPT window's cache. `None` = no shortcut.
    pub reset_hotkey: Option<Hotkey>,
    /// Whether the reset also removes cookies, so you are signed out.
    pub reset_clears_login: bool,
    pub show_tray_icon: bool,
    pub show_in_taskbar: bool,
    pub hide_on_focus_loss: bool,
    pub always_on_top: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hotkey: Hotkey::parse(DEFAULT_HOTKEY).expect("default hotkey is valid"),
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            browser: BrowserChoice::Auto,
            prewarm: true,
            reset_hotkey: Some(Hotkey::parse(DEFAULT_RESET_HOTKEY).expect("default reset hotkey is valid")),
            reset_clears_login: false,
            show_tray_icon: true,
            show_in_taskbar: true,
            hide_on_focus_loss: false,
            always_on_top: false,
        }
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

fn parse_size(value: &str, min: u32, max: u32) -> Option<u32> {
    value.parse::<u32>().ok().filter(|n| (min..=max).contains(n))
}

/// Parses settings text. Invalid lines fall back to defaults and produce a
/// human-readable warning instead of failing.
pub fn parse(text: &str) -> (Settings, Vec<String>) {
    let mut settings = Settings::default();
    let mut warnings = Vec::new();

    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }

        let Some((key, value)) = line.split_once('=') else {
            warnings.push(format!("Line {}: expected \"name = value\".", index + 1));
            continue;
        };

        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().trim_matches('"').trim();

        match key.as_str() {
            "hotkey" => match Hotkey::parse(value) {
                Ok(hotkey) => settings.hotkey = hotkey,
                Err(error) => warnings.push(format!("{error} Using {DEFAULT_HOTKEY}.")),
            },
            "url" => {
                // The address is locked. Only mention it if someone tried to change it.
                if value.trim_end_matches('/') != URL {
                    warnings.push(format!("The address is locked to {URL} and cannot be changed."));
                }
            }
            "width" => match parse_size(value, 320, 8000) {
                Some(width) => settings.width = width,
                None => warnings.push(format!("width must be 320-8000. Using {DEFAULT_WIDTH}.")),
            },
            "height" => match parse_size(value, 240, 8000) {
                Some(height) => settings.height = height,
                None => warnings.push(format!("height must be 240-8000. Using {DEFAULT_HEIGHT}.")),
            },
            "browser" => {
                settings.browser = match value.to_ascii_lowercase().as_str() {
                    "" | "auto" => BrowserChoice::Auto,
                    "edge" | "msedge" => BrowserChoice::Edge,
                    "chrome" | "googlechrome" => BrowserChoice::Chrome,
                    "brave" => BrowserChoice::Brave,
                    _ => BrowserChoice::Path(PathBuf::from(value)),
                }
            }
            "reset_hotkey" => {
                if matches!(value.to_ascii_lowercase().as_str(), "" | "none" | "off") {
                    settings.reset_hotkey = None;
                } else {
                    match Hotkey::parse(value) {
                        Ok(hotkey) => settings.reset_hotkey = Some(hotkey),
                        Err(error) => warnings.push(format!("{error} Using {DEFAULT_RESET_HOTKEY}.")),
                    }
                }
            }
            "reset_clears_login" => match parse_bool(value) {
                Some(flag) => settings.reset_clears_login = flag,
                None => warnings.push("reset_clears_login must be true or false.".to_string()),
            },
            "prewarm" => match parse_bool(value) {
                Some(flag) => settings.prewarm = flag,
                None => warnings.push("prewarm must be true or false.".to_string()),
            },
            "show_tray_icon" => match parse_bool(value) {
                Some(flag) => settings.show_tray_icon = flag,
                None => warnings.push("show_tray_icon must be true or false.".to_string()),
            },
            "show_in_taskbar" => match parse_bool(value) {
                Some(flag) => settings.show_in_taskbar = flag,
                None => warnings.push("show_in_taskbar must be true or false.".to_string()),
            },
            "hide_on_focus_loss" => match parse_bool(value) {
                Some(flag) => settings.hide_on_focus_loss = flag,
                None => warnings.push("hide_on_focus_loss must be true or false.".to_string()),
            },
            "always_on_top" => match parse_bool(value) {
                Some(flag) => settings.always_on_top = flag,
                None => warnings.push("always_on_top must be true or false.".to_string()),
            },
            other => warnings.push(format!("Unknown setting \"{other}\" ignored.")),
        }
    }

    (settings, warnings)
}

/// `%APPDATA%\ChatGPTHotkey\settings.ini`
pub fn settings_path() -> Option<PathBuf> {
    env::var_os("APPDATA").map(|base| PathBuf::from(base).join("ChatGPTHotkey").join("settings.ini"))
}

/// `%LOCALAPPDATA%\ChatGPTHotkey`
pub fn local_data_dir() -> Option<PathBuf> {
    env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("ChatGPTHotkey"))
}

fn flag(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

/// Renders the settings file, including explanatory comments.
pub fn render(settings: &Settings) -> String {
    let browser = match &settings.browser {
        BrowserChoice::Auto => "auto".to_string(),
        BrowserChoice::Chrome => "chrome".to_string(),
        BrowserChoice::Brave => "brave".to_string(),
        BrowserChoice::Edge => "edge".to_string(),
        BrowserChoice::Path(path) => path.display().to_string(),
    };

    format!(
        "# ChatGPT Hotkey advanced settings\n\
# Most of these are also in Settings (tray icon > Settings).\n\
# Changes are picked up automatically a moment after you save this file.\n\
\n\
# Global shortcut. Combine Ctrl, Alt, Shift and Win with one key, e.g.\n\
#   Ctrl+Alt+G   Ctrl+Shift+Space   Win+Alt+C   Alt+`   F9\n\
hotkey = {hotkey}\n\
\n\
# The page that opens is locked to {URL} and cannot be changed.\n\
\n\
# Size of the window the first time it opens.\n\
width = {width}\n\
height = {height}\n\
\n\
# Browser used for the dedicated window: auto, chrome, brave, edge,\n\
# or a full path to a Chromium-based browser .exe.\n\
# auto tries Chrome, then Brave, and uses Edge only if neither is installed.\n\
browser = {browser}\n\
\n\
# Start the browser hidden when this app starts, so the shortcut shows ChatGPT\n\
# instantly instead of waiting for a browser to launch.\n\
prewarm = {prewarm}\n\
\n\
# Shortcut that clears the ChatGPT window's cache (fixes stuck pages and\n\
# uploads). Use none to turn it off.\n\
reset_hotkey = {reset_hotkey}\n\
\n\
# Also sign out when clearing the cache (removes cookies and saved logins).\n\
reset_clears_login = {reset_clears_login}\n\
\n\
# Show the icon in the system tray. If you hide it, start the app again to\n\
# open Settings.\n\
show_tray_icon = {tray}\n\
\n\
# Show the ChatGPT window in the taskbar (and Alt+Tab).\n\
show_in_taskbar = {taskbar}\n\
\n\
# Hide the window automatically when you click somewhere else.\n\
hide_on_focus_loss = {focus}\n\
\n\
# Keep the window above other windows while it is shown.\n\
always_on_top = {top}\n",
        hotkey = settings.hotkey.display(),
        width = settings.width,
        height = settings.height,
        prewarm = flag(settings.prewarm),
        reset_hotkey = settings.reset_hotkey.map_or_else(|| "none".to_string(), |hotkey| hotkey.display()),
        reset_clears_login = flag(settings.reset_clears_login),
        tray = flag(settings.show_tray_icon),
        taskbar = flag(settings.show_in_taskbar),
        focus = flag(settings.hide_on_focus_loss),
        top = flag(settings.always_on_top),
    )
}

/// Writes the settings file.
pub fn save(path: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Could not create {}: {e}", parent.display()))?;
    }
    fs::write(path, render(settings).replace('\n', "\r\n"))
        .map_err(|e| format!("Could not write {}: {e}", path.display()))
}

pub struct Loaded {
    pub settings: Settings,
    pub warnings: Vec<String>,
    pub created: bool,
}

/// Loads the settings file, creating it with defaults when it does not exist.
pub fn load_or_create(path: &Path) -> Result<Loaded, String> {
    if !path.exists() {
        save(path, &Settings::default())?;
        return Ok(Loaded { settings: Settings::default(), warnings: Vec::new(), created: true });
    }

    let text = fs::read_to_string(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let (settings, warnings) = parse(text);
    Ok(Loaded { settings, warnings, created: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_parses_cleanly() {
        let (settings, warnings) = parse(&render(&Settings::default()));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn saved_settings_round_trip() {
        let custom = Settings {
            hotkey: Hotkey::parse("Ctrl+Shift+Space").unwrap(),
            width: 1111,
            height: 777,
            browser: BrowserChoice::Path(PathBuf::from(r"C:\Apps\Vivaldi\vivaldi.exe")),
            prewarm: false,
            reset_hotkey: None,
            reset_clears_login: true,
            show_tray_icon: false,
            show_in_taskbar: false,
            hide_on_focus_loss: true,
            always_on_top: true,
        };
        let (parsed, warnings) = parse(&render(&custom));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(parsed, custom);
    }

    #[test]
    fn reset_hotkey_can_be_set_or_turned_off() {
        let (settings, warnings) = parse("reset_hotkey = Ctrl+Alt+F5\nreset_clears_login = yes\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(settings.reset_hotkey.unwrap().display(), "Ctrl+Alt+F5");
        assert!(settings.reset_clears_login);

        let (settings, warnings) = parse("reset_hotkey = none\n");
        assert!(warnings.is_empty());
        assert_eq!(settings.reset_hotkey, None);

        let (settings, warnings) = parse("reset_hotkey = Shift+A\n");
        assert_eq!(settings.reset_hotkey, Settings::default().reset_hotkey);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn address_is_locked() {
        let (settings, warnings) = parse("url = https://example.com\n");
        assert_eq!(settings, Settings::default());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        // The old default line is accepted silently.
        let (_, warnings) = parse("url = https://chatgpt.com\n");
        assert!(warnings.is_empty());
    }

    #[test]
    fn parses_common_hotkeys() {
        let hk = Hotkey::parse("Ctrl+Alt+G").unwrap();
        assert_eq!(hk, Hotkey { modifiers: MOD_CONTROL | MOD_ALT, vk: b'G' as u32 });

        let hk = Hotkey::parse(" ctrl + shift + space ").unwrap();
        assert_eq!(hk, Hotkey { modifiers: MOD_CONTROL | MOD_SHIFT, vk: 0x20 });
        assert_eq!(hk.display(), "Ctrl+Shift+Space");

        assert_eq!(Hotkey::parse("Win+Alt+`").unwrap().display(), "Alt+Win+`");
        assert_eq!(Hotkey::parse("F9").unwrap(), Hotkey { modifiers: 0, vk: 0x78 });
        assert_eq!(Hotkey::parse("alt+f12").unwrap().display(), "Alt+F12");
        assert_eq!(Hotkey::parse("Ctrl+Alt+7").unwrap().vk, b'7' as u32);
        assert_eq!(Hotkey::parse("Ctrl+Num5").unwrap().display(), "Ctrl+Num5");
        assert_eq!(Hotkey::parse("Ctrl+PgDn").unwrap().display(), "Ctrl+PageDown");
    }

    #[test]
    fn rejects_bad_hotkeys() {
        for bad in ["", "G", "Shift+G", "Ctrl+Alt", "Ctrl+G+H", "Ctrl+Banana", "Ctrl++", "Ctrl+F25"] {
            assert!(Hotkey::parse(bad).is_err(), "{bad} should fail");
        }
    }

    #[test]
    fn invalid_values_fall_back_with_warnings() {
        let (settings, warnings) = parse(
            "hotkey = Shift+A\nurl = chatgpt.com\nwidth = 10\nhide_on_focus_loss = maybe\nmystery = 1\nnonsense\n",
        );
        assert_eq!(settings, Settings::default());
        assert_eq!(warnings.len(), 6, "{warnings:?}");
    }

    #[test]
    fn reads_all_settings() {
        let (settings, warnings) = parse(
            "# comment\r\nhotkey=Win+Shift+C\r\n\
             width=1200\r\nheight=800\r\nbrowser = chrome\r\nprewarm = no\r\nshow_tray_icon = no\r\nshow_in_taskbar = off\r\nhide_on_focus_loss = yes\r\nalways_on_top=on\r\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(settings.hotkey.display(), "Shift+Win+C");
        assert_eq!((settings.width, settings.height), (1200, 800));
        assert_eq!(settings.browser, BrowserChoice::Chrome);
        assert!(!settings.show_tray_icon && !settings.show_in_taskbar);
        assert!(!settings.prewarm && settings.hide_on_focus_loss && settings.always_on_top);

        let (settings, _) = parse(r"browser = C:\Apps\Vivaldi\vivaldi.exe");
        assert_eq!(settings.browser, BrowserChoice::Path(PathBuf::from(r"C:\Apps\Vivaldi\vivaldi.exe")));
    }
}
