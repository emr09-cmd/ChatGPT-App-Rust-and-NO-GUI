//! Settings file handling.
//!
//! This module is plain Rust with no Windows API calls, so it can be unit
//! tested on any platform.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// The page the app opens. It is fixed and cannot be changed in settings.
pub const URL: &str = "https://chatgpt.com";

pub const DEFAULT_PRESSES: u32 = 5;
pub const DEFAULT_PRESS_GAP_MS: u32 = 450;
pub const DEFAULT_TIMEOUT_SECS: u64 = 240;
pub const DEFAULT_WIDTH: u32 = 1000;
pub const DEFAULT_HEIGHT: u32 = 760;
pub const DEFAULT_PROMPT: &str = "Look at this screenshot. If it contains a question, problem or task, answer it or \
solve it. Otherwise transcribe or briefly describe what it shows. Reply in the language of the screenshot and give \
only the answer, with no introduction.";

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
    /// How many Ctrl presses start a capture.
    pub presses: u32,
    /// Longest pause between two presses of the sequence.
    pub press_gap_ms: u32,
    /// Sent to ChatGPT together with the screenshot.
    pub prompt: String,
    pub browser: BrowserChoice,
    /// Start the hidden browser when the app starts, so the first capture is fast.
    pub prewarm: bool,
    /// How long to wait for ChatGPT's answer.
    pub timeout_secs: u64,
    /// Use ChatGPT's temporary chat, which leaves nothing in the chat history.
    pub temporary_chat: bool,
    /// Short beeps for ready / captured / copied / error.
    pub sounds: bool,
    /// Size of the browser window when it is shown for signing in.
    pub width: u32,
    pub height: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            presses: DEFAULT_PRESSES,
            press_gap_ms: DEFAULT_PRESS_GAP_MS,
            prompt: DEFAULT_PROMPT.to_string(),
            browser: BrowserChoice::Auto,
            prewarm: true,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            temporary_chat: false,
            sounds: true,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
        }
    }
}

/// Settings of the earlier tray/window version. They no longer do anything,
/// but an old settings file may still contain them, so they are skipped
/// without a warning.
const LEGACY_KEYS: &[&str] = &[
    "url",
    "hotkey",
    "reset_hotkey",
    "reset_clears_login",
    "show_tray_icon",
    "show_in_taskbar",
    "hide_on_focus_loss",
    "always_on_top",
];

fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

fn parse_number<T: std::str::FromStr + PartialOrd + Copy>(value: &str, min: T, max: T) -> Option<T> {
    value.parse::<T>().ok().filter(|n| *n >= min && *n <= max)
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
            "presses" => match parse_number(value, 2u32, 10) {
                Some(n) => settings.presses = n,
                None => warnings.push(format!("presses must be 2-10. Using {DEFAULT_PRESSES}.")),
            },
            "press_gap_ms" => match parse_number(value, 100u32, 3000) {
                Some(n) => settings.press_gap_ms = n,
                None => warnings.push(format!("press_gap_ms must be 100-3000. Using {DEFAULT_PRESS_GAP_MS}.")),
            },
            "prompt" => {
                if value.is_empty() {
                    warnings.push("prompt is empty. Using the default prompt.".to_string());
                } else {
                    settings.prompt = value.to_string();
                }
            }
            "browser" => {
                settings.browser = match value.to_ascii_lowercase().as_str() {
                    "" | "auto" => BrowserChoice::Auto,
                    "edge" | "msedge" => BrowserChoice::Edge,
                    "chrome" | "googlechrome" => BrowserChoice::Chrome,
                    "brave" => BrowserChoice::Brave,
                    _ => BrowserChoice::Path(PathBuf::from(value)),
                }
            }
            "prewarm" => match parse_bool(value) {
                Some(flag) => settings.prewarm = flag,
                None => warnings.push("prewarm must be true or false.".to_string()),
            },
            "timeout_secs" => match parse_number(value, 30u64, 1800) {
                Some(n) => settings.timeout_secs = n,
                None => warnings.push(format!("timeout_secs must be 30-1800. Using {DEFAULT_TIMEOUT_SECS}.")),
            },
            "temporary_chat" => match parse_bool(value) {
                Some(flag) => settings.temporary_chat = flag,
                None => warnings.push("temporary_chat must be true or false.".to_string()),
            },
            "sounds" => match parse_bool(value) {
                Some(flag) => settings.sounds = flag,
                None => warnings.push("sounds must be true or false.".to_string()),
            },
            "width" => match parse_number(value, 480u32, 8000) {
                Some(n) => settings.width = n,
                None => warnings.push(format!("width must be 480-8000. Using {DEFAULT_WIDTH}.")),
            },
            "height" => match parse_number(value, 360u32, 8000) {
                Some(n) => settings.height = n,
                None => warnings.push(format!("height must be 360-8000. Using {DEFAULT_HEIGHT}.")),
            },
            other if LEGACY_KEYS.contains(&other) => {}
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
        "# ChatGPT Hotkey settings\n\
# Changes apply the next time the app starts (chatgpt-hotkey.exe --quit, then start it again).\n\
\n\
# Press Ctrl this many times in a row to start a capture.\n\
presses = {presses}\n\
\n\
# Longest pause, in milliseconds, between two of those presses.\n\
press_gap_ms = {gap}\n\
\n\
# Sent to ChatGPT together with the screenshot. Keep it on one line.\n\
prompt = {prompt}\n\
\n\
# Browser used for the hidden ChatGPT window: auto, chrome, brave, edge,\n\
# or a full path to a Chromium-based browser .exe.\n\
# auto tries Chrome, then Brave, and uses Edge only if neither is installed.\n\
browser = {browser}\n\
\n\
# Start the browser hidden when this app starts, so the first capture is fast.\n\
prewarm = {prewarm}\n\
\n\
# How long to wait for ChatGPT's answer, in seconds.\n\
timeout_secs = {timeout}\n\
\n\
# Use ChatGPT's temporary chat, so the captures do not fill your chat history.\n\
temporary_chat = {temporary}\n\
\n\
# Short beeps: rising = running, one blip = area selected,\n\
# high pair = answer copied, low pair = something failed.\n\
sounds = {sounds}\n\
\n\
# Size of the browser window when it is shown for signing in.\n\
width = {width}\n\
height = {height}\n\
\n\
# The page that opens is locked to {URL} and cannot be changed.\n",
        presses = settings.presses,
        gap = settings.press_gap_ms,
        prompt = settings.prompt,
        prewarm = flag(settings.prewarm),
        timeout = settings.timeout_secs,
        temporary = flag(settings.temporary_chat),
        sounds = flag(settings.sounds),
        width = settings.width,
        height = settings.height,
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
}

/// Loads the settings file, creating it with defaults when it does not exist.
pub fn load_or_create(path: &Path) -> Result<Loaded, String> {
    if !path.exists() {
        save(path, &Settings::default())?;
        return Ok(Loaded { settings: Settings::default(), warnings: Vec::new() });
    }

    let text = fs::read_to_string(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let (settings, warnings) = parse(text);
    Ok(Loaded { settings, warnings })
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
            presses: 3,
            press_gap_ms: 600,
            prompt: "What is 2+2? Say a=b if unsure.".to_string(),
            browser: BrowserChoice::Path(PathBuf::from(r"C:\Apps\Vivaldi\vivaldi.exe")),
            prewarm: false,
            timeout_secs: 90,
            temporary_chat: true,
            sounds: false,
            width: 1111,
            height: 777,
        };
        let (parsed, warnings) = parse(&render(&custom));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(parsed, custom);
    }

    #[test]
    fn old_tray_version_settings_are_skipped_silently() {
        let old = "hotkey = Ctrl+Alt+G\nurl = https://chatgpt.com\nwidth = 900\nheight = 650\nbrowser = brave\n\
                   prewarm = true\nreset_hotkey = Ctrl+Alt+Shift+R\nreset_clears_login = false\n\
                   show_tray_icon = true\nshow_in_taskbar = true\nhide_on_focus_loss = false\nalways_on_top = false\n";
        let (settings, warnings) = parse(old);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(settings.browser, BrowserChoice::Brave);
        assert_eq!((settings.width, settings.height), (900, 650));
        assert_eq!(settings.presses, DEFAULT_PRESSES);
    }

    #[test]
    fn invalid_values_fall_back_with_warnings() {
        let (settings, warnings) =
            parse("presses = 1\npress_gap_ms = 5\nprompt =\ntimeout_secs = soon\nsounds = maybe\nmystery = 1\nnonsense\n");
        assert_eq!(settings, Settings::default());
        assert_eq!(warnings.len(), 7, "{warnings:?}");
    }

    #[test]
    fn reads_all_settings() {
        let (settings, warnings) = parse(
            "# comment\r\npresses=7\r\npress_gap_ms=300\r\nprompt = \"Explain this\"\r\nbrowser = chrome\r\n\
             prewarm = no\r\ntimeout_secs=60\r\ntemporary_chat = on\r\nsounds = off\r\nwidth=1200\r\nheight=800\r\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(settings.presses, 7);
        assert_eq!(settings.press_gap_ms, 300);
        assert_eq!(settings.prompt, "Explain this");
        assert_eq!(settings.browser, BrowserChoice::Chrome);
        assert!(!settings.prewarm && settings.temporary_chat && !settings.sounds);
        assert_eq!(settings.timeout_secs, 60);
        assert_eq!((settings.width, settings.height), (1200, 800));

        let (settings, _) = parse(r"browser = C:\Apps\Vivaldi\vivaldi.exe");
        assert_eq!(settings.browser, BrowserChoice::Path(PathBuf::from(r"C:\Apps\Vivaldi\vivaldi.exe")));
    }
}
