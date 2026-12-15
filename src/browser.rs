//! Launching the hidden browser window and finding it afterwards.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM, RECT},
    System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    UI::WindowsAndMessaging::{
        ASFW_ANY, AllowSetForegroundWindow, EnumWindows, GW_OWNER, GetClassNameW, GetWindow, GetWindowRect,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    },
};

use crate::config::{BrowserChoice, Settings};

/// Every Chromium-based browser uses this class for its top-level windows.
const CHROMIUM_WINDOW_CLASS: &str = "Chrome_WidgetWin_1";
/// How long to wait for the exact process we started before accepting a
/// window from another process of the same browser (launcher hand-off).
const EXE_MATCH_AFTER: Duration = Duration::from_millis(2500);
/// Where the hidden window lives. Not -32000: Windows uses that position for
/// minimised windows.
pub const PARKED_X: i32 = -12000;
pub const PARKED_Y: i32 = -12000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Edge,
    Chrome,
    Brave,
}

/// Auto order. Edge is last: it is only used when nothing else is installed.
const ALL_KINDS: [Kind; 3] = [Kind::Chrome, Kind::Brave, Kind::Edge];

impl Kind {
    fn relative_path(self) -> &'static str {
        match self {
            Kind::Edge => r"Microsoft\Edge\Application\msedge.exe",
            Kind::Chrome => r"Google\Chrome\Application\chrome.exe",
            Kind::Brave => r"BraveSoftware\Brave-Browser\Application\brave.exe",
        }
    }

    fn locate(self) -> Option<PathBuf> {
        ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(env::var_os)
            .map(|base| PathBuf::from(base).join(self.relative_path()))
            .find(|path| path.is_file())
    }
}

pub struct Browser {
    pub exe: PathBuf,
    /// Folder name for this browser's private profile. Different browsers
    /// cannot share one profile folder.
    profile_name: String,
}

/// Finds the browser to use. Returns an error message describing what is
/// missing when nothing usable is installed.
pub fn find(choice: &BrowserChoice) -> Result<Browser, String> {
    let from_kind = |kind: Kind| {
        kind.locate().map(|exe| Browser {
            exe,
            // Edge keeps the original folder name so existing logins survive.
            profile_name: match kind {
                Kind::Edge => "BrowserProfile".to_string(),
                Kind::Chrome => "BrowserProfile-Chrome".to_string(),
                Kind::Brave => "BrowserProfile-Brave".to_string(),
            },
        })
    };

    match choice {
        BrowserChoice::Auto => ALL_KINDS
            .into_iter()
            .find_map(from_kind)
            .ok_or_else(|| "Microsoft Edge, Google Chrome or Brave is needed for the ChatGPT window.".to_string()),
        BrowserChoice::Edge => from_kind(Kind::Edge).ok_or_else(|| "Microsoft Edge was not found.".to_string()),
        BrowserChoice::Chrome => from_kind(Kind::Chrome).ok_or_else(|| "Google Chrome was not found.".to_string()),
        BrowserChoice::Brave => from_kind(Kind::Brave).ok_or_else(|| "Brave was not found.".to_string()),
        BrowserChoice::Path(path) => {
            if path.is_file() {
                let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let safe: String =
                    stem.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
                Ok(Browser { exe: path.clone(), profile_name: format!("BrowserProfile-{safe}") })
            } else {
                Err(format!("The browser in settings was not found: {}", path.display()))
            }
        }
    }
}

/// A browser launch that is waiting for its window and debugging port.
pub struct Launch {
    child: Child,
    exe: PathBuf,
    profile: PathBuf,
    /// Windows that existed before the launch, as raw handle values.
    existing: Vec<usize>,
    started: Instant,
}

/// Starts the browser with its window parked far outside the screen, and with
/// a debugging port on 127.0.0.1 that the app uses to drive the page. Chrome
/// picks a free port itself and records it in the profile folder.
pub fn launch(browser: &Browser, settings: &Settings, data_dir: &Path) -> io::Result<Launch> {
    let profile = data_dir.join(&browser.profile_name);
    fs::create_dir_all(&profile)?;

    // A file left by an earlier run points at a port that is no longer open.
    let _ = fs::remove_file(profile.join("DevToolsActivePort"));

    // Remember the browser windows that already exist so the new one can be
    // told apart from them.
    let existing = chromium_windows().into_iter().map(|hwnd| hwnd as usize).collect();

    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }

    let mut command = Command::new(&browser.exe);
    command
        .arg(format!("--app={}", crate::config::URL))
        .arg(format!("--window-size={},{}", settings.width, settings.height))
        .arg(format!("--window-position={PARKED_X},{PARKED_Y}"))
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("--remote-debugging-port=0")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        // The window is off screen, which Chrome would otherwise treat as
        // covered and slow down. ChatGPT must keep streaming at full speed.
        .arg("--disable-renderer-backgrounding")
        .arg("--disable-backgrounding-occluded-windows")
        .arg("--disable-background-timer-throttling")
        .arg("--disable-features=CalculateNativeWinOcclusion")
        // The browser is stopped from outside now and then; do not offer to
        // restore tabs the next time it starts.
        .arg("--disable-session-crashed-bubble")
        .arg("--hide-crash-restore-bubble");
    let child = command.spawn()?;

    Ok(Launch { child, exe: browser.exe.clone(), profile, existing, started: Instant::now() })
}

/// Reads Chrome's `DevToolsActivePort` file: the port on the first line and
/// the browser's WebSocket path on the second.
pub fn parse_devtools_file(text: &str) -> Option<(u16, String)> {
    let mut lines = text.lines();
    let port = lines.next()?.trim().parse::<u16>().ok()?;
    let path = lines.next()?.trim();
    if port == 0 || !path.starts_with('/') {
        return None;
    }
    Some((port, path.to_string()))
}

impl Launch {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// The debugging port and WebSocket path, once the browser has written them.
    pub fn devtools_endpoint(&self) -> Option<(u16, String)> {
        let text = fs::read_to_string(self.profile.join("DevToolsActivePort")).ok()?;
        parse_devtools_file(&text)
    }

    /// Returns the new app window once it exists.
    ///
    /// The window is normally owned by the process that was started. If that
    /// process handed the request to a browser that was already running, or
    /// the window belongs to a different process of the same browser, a new
    /// window from the same executable is accepted instead.
    pub fn poll_window(&mut self) -> Option<HWND> {
        let pid = self.child.id();
        let handed_off = matches!(self.child.try_wait(), Ok(Some(_)));
        let accept_exe_match = handed_off || self.started.elapsed() > EXE_MATCH_AFTER;
        let mut by_exe = None;

        for hwnd in chromium_windows() {
            if self.existing.contains(&(hwnd as usize)) {
                continue;
            }
            let window_pid = window_process_id(hwnd);
            if window_pid == pid {
                if is_visible_app_window(hwnd) {
                    return Some(hwnd);
                }
            } else if accept_exe_match
                && by_exe.is_none()
                && is_visible_app_window(hwnd)
                && process_image(window_pid).is_some_and(|image| same_file(&image, &self.exe))
            {
                by_exe = Some(hwnd);
            }
        }

        by_exe
    }
}

fn window_area(hwnd: HWND) -> Option<i64> {
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return None;
    }
    Some(i64::from(rect.right - rect.left) * i64::from(rect.bottom - rect.top))
}

fn process_image(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length);
        CloseHandle(handle);
        (ok != 0).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..length as usize])))
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

fn window_process_id(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

/// A real browser window: visible, and either normal-sized or minimised.
/// (A minimised window has a tiny rectangle, so size alone is not enough.)
fn is_visible_app_window(hwnd: HWND) -> bool {
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return false;
        }
        IsIconic(hwnd) != 0 || window_area(hwnd).is_some_and(|area| area >= 200 * 150)
    }
}

/// All unowned top-level windows created by Chromium-based browsers,
/// visible or not.
fn chromium_windows() -> Vec<HWND> {
    let mut found: Vec<HWND> = Vec::new();
    unsafe {
        EnumWindows(Some(collect_chromium_window), &mut found as *mut Vec<HWND> as LPARAM);
    }
    found
}

unsafe extern "system" fn collect_chromium_window(hwnd: HWND, data: LPARAM) -> i32 {
    let found = unsafe { &mut *(data as *mut Vec<HWND>) };
    let mut class = [0u16; 64];
    let length = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };

    if length > 0
        && String::from_utf16_lossy(&class[..length as usize]) == CHROMIUM_WINDOW_CLASS
        && unsafe { GetWindow(hwnd, GW_OWNER) }.is_null()
    {
        found.push(hwnd);
    }

    1 // keep enumerating
}

/// Folders inside a Chromium profile that hold cached data only. Deleting
/// them keeps cookies, so you stay signed in.
const CACHE_FOLDERS: &[&str] = &[
    "Default/Cache",
    "Default/Code Cache",
    "Default/GPUCache",
    "Default/Service Worker",
    "Default/DawnCache",
    "GrShaderCache",
    "ShaderCache",
    "GraphiteDawnCache",
];

/// Stops the dedicated browser (with all its helper processes) and clears its
/// cache. With `clear_login` the whole profile is removed, which also signs
/// you out. Only the app's own profile folders are touched.
pub fn clear_cache(data_dir: &Path, browser_pid: Option<u32>, clear_login: bool) -> Result<usize, String> {
    if let Some(pid) = browser_pid {
        stop_process_tree(pid);
    }
    // Other browser processes can use this profile too (helpers, or a window
    // opened earlier that we are no longer tracking), so stop by profile path.
    stop_profile_processes(data_dir);

    let profiles = match fs::read_dir(data_dir) {
        Ok(entries) => entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| {
            path.is_dir() && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("BrowserProfile"))
        }),
        Err(_) => return Ok(0), // Nothing has been created yet.
    };

    let mut removed = 0;
    let mut failed = Vec::new();
    for profile in profiles {
        let targets: Vec<PathBuf> = if clear_login {
            vec![profile.clone()]
        } else {
            CACHE_FOLDERS.iter().map(|folder| profile.join(folder)).collect()
        };

        for target in targets {
            if !target.exists() {
                continue;
            }
            if remove_with_retries(&target) {
                removed += 1;
            } else {
                failed.push(target.display().to_string());
            }
        }
    }

    if failed.is_empty() {
        Ok(removed)
    } else {
        Err(format!("Some files are still in use. Close ChatGPT and try again: {}", failed.join(", ")))
    }
}

fn remove_with_retries(path: &Path) -> bool {
    // Files stay locked for a few seconds while the browser's processes exit
    // and antivirus or the search indexer release them.
    for attempt in 0..25 {
        let result = if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
        match result {
            Ok(()) => return true,
            Err(_) if attempt < 24 => std::thread::sleep(Duration::from_millis(200)),
            Err(_) => return false,
        }
    }
    false
}

/// Stops every process whose command line points at this app's profile
/// folder. This catches helpers and windows that the tracked process ID
/// does not cover, for example a browser left over from an earlier run.
pub fn stop_profile_processes(data_dir: &Path) {
    let folder = data_dir.display().to_string().replace('\'', "''");
    let script = format!(
        "Get-CimInstance Win32_Process | Where-Object {{ $_.CommandLine -and $_.CommandLine.Contains('{folder}') }} | \
         ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}"
    );
    let mut command = Command::new("powershell");
    command
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let _ = command.status();
    std::thread::sleep(Duration::from_millis(400));
}

pub fn stop_process_tree(pid: u32) {
    let mut command = Command::new("taskkill");
    // /T stops the browser's helper processes too; /F forces it.
    command
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Do not flash a console window.
        command.creation_flags(0x0800_0000);
    }
    let _ = command.status();
    // Give Windows a moment to release the profile files.
    std::thread::sleep(Duration::from_millis(400));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_devtools_port_file() {
        assert_eq!(
            parse_devtools_file("51234\n/devtools/browser/0c1f-aa\n"),
            Some((51234, "/devtools/browser/0c1f-aa".to_string()))
        );
        assert_eq!(
            parse_devtools_file("9222\r\n/devtools/browser/x\r\n"),
            Some((9222, "/devtools/browser/x".to_string()))
        );
    }

    #[test]
    fn rejects_incomplete_devtools_file() {
        assert_eq!(parse_devtools_file(""), None);
        assert_eq!(parse_devtools_file("51234"), None);
        assert_eq!(parse_devtools_file("51234\n"), None);
        assert_eq!(parse_devtools_file("0\n/devtools/browser/x"), None);
        assert_eq!(parse_devtools_file("abc\n/devtools/browser/x"), None);
    }
}
