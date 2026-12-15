//! Drives the hidden ChatGPT page: sends the screenshot with the prompt and
//! reads the answer back.
//!
//! The page is an ordinary logged-in ChatGPT tab in a real browser window that
//! is parked off screen, so no API key is involved and the login is the one
//! you already have. The app talks to it through the browser's debugging port
//! (see `cdp.rs`).

use std::{
    fs,
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    thread::sleep,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetSystemMetrics, GetWindowLongPtrW, HWND_TOP, IsIconic, IsWindowVisible, SM_CXSCREEN,
        SM_CYSCREEN, SW_HIDE, SW_RESTORE, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
        SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    },
};

use crate::{
    browser::{self, Launch, PARKED_X, PARKED_Y},
    cdp::Cdp,
    config::{self, Settings},
    log,
    win::{self, Sound},
};

/// Process id of the browser the app started, so it can be stopped even while
/// a capture is holding the rest of the state.
pub static BROWSER_PID: AtomicU32 = AtomicU32::new(0);

/// Set by the app when you start a new capture while one is still running.
/// The running capture then stops at its next step.
pub static CANCEL: AtomicBool = AtomicBool::new(false);
pub const CANCELLED: &str = "Cancelled.";

/// How long a finished new-chat page is trusted before it is reloaded.
const FRESH_PAGE_MAX_AGE: Duration = Duration::from_secs(15 * 60);
/// How long to wait for the page to show a usable, signed-in composer.
const PAGE_READY_TIMEOUT: Duration = Duration::from_secs(30);
const SIGN_IN_WAIT: Duration = Duration::from_secs(10 * 60);
const HUMAN_CHECK_WAIT: Duration = Duration::from_secs(3 * 60);
/// How long ChatGPT may take to even start answering.
const ANSWER_START_TIMEOUT: Duration = Duration::from_secs(90);

// ---- Page scripts -----------------------------------------------------------

const SEND_BUTTON: &str = r##"'[data-testid="send-button"], #composer-submit-button, button[aria-label="Send prompt"], button[aria-label="Send message"]'"##;

/// Is the page usable? `loggedOut` is true when ChatGPT offers to log in.
const PAGE_STATE_JS: &str = r##"(() => {
  const q = (s) => document.querySelector(s);
  return {
    composer: !!q('#prompt-textarea'),
    loggedOut: !!q('[data-testid="login-button"]') || !!q('[data-testid="signup-button"]')
      || location.pathname.startsWith('/auth') || location.hostname.startsWith('auth'),
  };
})()"##;

/// True when the page is an empty new chat that can be used as it is.
const FRESH_CHAT_JS: &str = r##"(() => {
  const url = new URL(location.href);
  const temporary = url.searchParams.get('temporary-chat') === 'true';
  return url.origin === '__ORIGIN__' && url.pathname === '/' && temporary === __TEMPORARY__
    && !document.querySelector('[data-message-author-role]') && !!document.querySelector('#prompt-textarea');
})()"##;

/// The file input behind the composer's attach button.
const FILE_INPUT_JS: &str = r##"(() => {
  const inputs = [...document.querySelectorAll('input[type="file"]')];
  return inputs.find((i) => !i.hasAttribute('capture') && (!i.accept || /image|png|\*/i.test(i.accept)))
    || inputs[0] || null;
})()"##;

/// Fallback when there is no file input: paste the image into the composer.
const PASTE_IMAGE_JS: &str = r##"(() => {
  const bin = atob('__BASE64__');
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  const transfer = new DataTransfer();
  transfer.items.add(new File([bytes], 'screenshot.png', { type: 'image/png' }));
  const el = document.querySelector('#prompt-textarea');
  if (!el) return false;
  el.focus();
  el.dispatchEvent(new ClipboardEvent('paste', { clipboardData: transfer, bubbles: true, cancelable: true }));
  return true;
})()"##;

/// Something has been attached: the send button appeared or a preview exists.
const ATTACHED_JS: &str = r##"(() => {
  const send = document.querySelector(__SEND__);
  const preview = document.querySelector('img[src^="blob:"], [data-testid*="attachment" i], [data-testid*="file-thumbnail" i]');
  return !!send || !!preview;
})()"##;

/// Makes the page believe it is visible and focused, although its window is
/// parked off screen. Some pages hold back work while they think they are hidden.
const KEEP_VISIBLE_JS: &str = r##"(() => {
  try {
    Object.defineProperty(document, 'hidden', { get: () => false, configurable: true });
    Object.defineProperty(document, 'visibilityState', { get: () => 'visible', configurable: true });
    document.hasFocus = () => true;
    const stop = (e) => e.stopImmediatePropagation();
    document.addEventListener('visibilitychange', stop, true);
    window.addEventListener('visibilitychange', stop, true);
  } catch (e) {}
})();"##;

const SEND_PRESENT_JS: &str = "!!document.querySelector(__SEND__)";

/// Facts about the page for the log when something goes wrong. Structure
/// only (ids, labels, counts), never the text of any chat.
const DIAGNOSE_JS: &str = r##"(() => {
  const buttons = [...document.querySelectorAll('button')]
    .map((b) => ({ id: b.getAttribute('data-testid'), label: b.getAttribute('aria-label'), off: b.disabled }))
    .filter((b) => b.id || b.label).slice(0, 40);
  return JSON.stringify({
    url: location.origin + location.pathname,
    title: document.title,
    visibility: document.visibilityState,
    focus: document.hasFocus(),
    composer: !!document.querySelector('#prompt-textarea'),
    fileInputs: [...document.querySelectorAll('input[type="file"]')].map((i) => ({ accept: i.accept, capture: i.hasAttribute('capture') })),
    messages: [...document.querySelectorAll('[data-message-author-role]')].map((n) => n.getAttribute('data-message-author-role') + ':' + n.textContent.length),
    articles: document.querySelectorAll('article').length,
    buttons,
  });
})()"##;

const FOCUS_COMPOSER_JS: &str = r##"(() => {
  const el = document.querySelector('#prompt-textarea');
  if (!el) return false;
  el.focus();
  return true;
})()"##;

const SEND_ENABLED_JS: &str = r##"(() => {
  const b = document.querySelector(__SEND__);
  return !!b && !b.disabled && b.getAttribute('aria-disabled') !== 'true';
})()"##;

const CLICK_SEND_JS: &str = r##"(() => {
  const b = document.querySelector(__SEND__);
  if (!b || b.disabled) return false;
  b.click();
  return true;
})()"##;

const MESSAGE_SENT_JS: &str = "document.querySelectorAll('[data-message-author-role]').length > 0";

/// Reads the newest assistant message as plain text (code blocks keep their
/// fences, maths keeps its TeX) and whether ChatGPT is still writing.
const ANSWER_JS: &str = r##"(() => {
  const extract = (root) => {
    let out = '';
    let depth = 0;
    const BLOCK = new Set(['P', 'DIV', 'UL', 'OL', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'BLOCKQUOTE', 'TABLE', 'HR', 'SECTION']);
    const newline = () => { if (out.length && !out.endsWith('\n')) out += '\n'; };
    const walk = (n) => {
      if (n.nodeType === 3) { out += n.nodeValue.replace(/[ \t\r\n]+/g, ' '); return; }
      if (n.nodeType !== 1) return;
      const tag = n.tagName.toUpperCase();
      if (tag === 'BUTTON' || tag === 'SCRIPT' || tag === 'STYLE' || tag === 'SVG' || tag === 'IMG') return;
      if (n.getAttribute('aria-hidden') === 'true') return;
      if (n.classList && n.classList.contains('katex')) {
        const tex = n.querySelector('annotation[encoding="application/x-tex"]');
        if (tex) out += n.closest('.katex-display') ? '\n$$' + tex.textContent + '$$\n' : '$' + tex.textContent + '$';
        return;
      }
      if (tag === 'BR') { out += '\n'; return; }
      if (tag === 'PRE') {
        const code = n.querySelector('code');
        const lang = code && /language-(\S+)/.exec(code.className);
        newline();
        out += '```' + (lang ? lang[1] : '') + '\n' + (code || n).textContent.replace(/\n$/, '') + '\n```\n\n';
        return;
      }
      if (tag === 'CODE') { out += '`' + n.textContent + '`'; return; }
      if (tag === 'LI') {
        newline();
        const parent = n.parentElement;
        let bullet = '- ';
        if (parent && parent.tagName.toUpperCase() === 'OL') {
          bullet = (Array.prototype.indexOf.call(parent.children, n) + parseInt(parent.getAttribute('start') || '1', 10)) + '. ';
        }
        out += '  '.repeat(Math.max(0, depth - 1)) + bullet;
        n.childNodes.forEach(walk);
        newline();
        return;
      }
      if (tag === 'TD' || tag === 'TH') { n.childNodes.forEach(walk); out += ' | '; return; }
      if (tag === 'TR') { newline(); n.childNodes.forEach(walk); out = out.replace(/ \| $/, ''); newline(); return; }
      const block = BLOCK.has(tag);
      const list = tag === 'UL' || tag === 'OL';
      if (block) newline();
      if (list) depth++;
      n.childNodes.forEach(walk);
      if (list) depth--;
      if (block) {
        newline();
        // A blank line after paragraphs, quotes, tables and top-level lists.
        if (tag === 'P' || tag === 'BLOCKQUOTE' || tag === 'TABLE' || (list && depth === 0)) out += '\n';
      }
    };
    walk(root);
    return out.replace(/[ \t]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim();
  };
  const busy = !!document.querySelector('[data-testid="stop-button"], button[aria-label="Stop streaming"], button[aria-label="Stop generating"]');
  let nodes = [...document.querySelectorAll('[data-message-author-role="assistant"]')];
  if (!nodes.length) {
    // Fallback if the role attribute ever disappears: answer turns are the articles without the user's message.
    nodes = [...document.querySelectorAll('article')].filter((a) => !a.querySelector('[data-message-author-role="user"]') && a.textContent.trim().length > 0);
    nodes = nodes.length > 1 ? nodes.slice(1) : [];
  }
  if (!nodes.length) return { busy, count: 0, text: '', copy: false };
  const last = nodes[nodes.length - 1];
  const root = last.querySelector('.markdown') || last;
  let text = '';
  try { text = extract(root); } catch (e) { text = root.innerText || ''; }
  const turn = last.closest('article') || last.parentElement;
  const copy = !!(turn && turn.querySelector('[data-testid="copy-turn-action-button"]'));
  return { busy, count: nodes.length, text, copy };
})()"##;

fn with_send_button(script: &str) -> String {
    script.replace("__SEND__", SEND_BUTTON)
}

// ---- Window helpers ---------------------------------------------------------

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

/// Moves the window off screen and removes its taskbar button. It stays
/// "visible" to the browser, so ChatGPT keeps running at full speed.
fn park_window(hwnd: HWND) {
    set_taskbar_button(hwnd, false);
    unsafe {
        SetWindowPos(hwnd, null_mut(), PARKED_X, PARKED_Y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// Brings the window to the middle of the main screen.
fn show_window(hwnd: HWND, width: u32, height: u32) {
    set_taskbar_button(hwnd, true);
    unsafe {
        let screen_width = GetSystemMetrics(SM_CXSCREEN);
        let screen_height = GetSystemMetrics(SM_CYSCREEN);
        let width = (width as i32).min(screen_width - 40).max(480);
        let height = (height as i32).min(screen_height - 80).max(360);
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetWindowPos(
            hwnd,
            HWND_TOP,
            (screen_width - width) / 2,
            (screen_height - height) / 2,
            width,
            height,
            SWP_SHOWWINDOW,
        );
        SetForegroundWindow(hwnd);
    }
}

// ---- The client -------------------------------------------------------------

pub struct ChatGpt {
    settings: Settings,
    data_dir: PathBuf,
    /// Where ChatGPT lives. Always `config::URL`; only tests point it elsewhere.
    base_url: String,
    launch: Option<Launch>,
    /// The browser window as a raw handle value; 0 when it was not found.
    window: usize,
    cdp: Option<Cdp>,
    /// The window is on screen for signing in.
    shown: bool,
    /// When the current page was last loaded from scratch.
    loaded_at: Option<Instant>,
    /// True while a capture is running, so that it can be cancelled.
    cancellable: bool,
}

impl ChatGpt {
    pub fn new(settings: Settings, data_dir: PathBuf) -> ChatGpt {
        ChatGpt {
            settings,
            data_dir,
            base_url: config::URL.to_string(),
            launch: None,
            window: 0,
            cdp: None,
            shown: false,
            loaded_at: None,
            cancellable: false,
        }
    }

    fn url(&self) -> String {
        if self.settings.temporary_chat {
            format!("{}/?temporary-chat=true", self.base_url)
        } else {
            format!("{}/", self.base_url)
        }
    }

    fn hwnd(&self) -> Option<HWND> {
        (self.window != 0).then_some(self.window as HWND)
    }

    // -- Starting and stopping the browser --

    /// Starts the hidden browser if it is not running and connects to it.
    pub fn start(&mut self) -> Result<(), String> {
        if let Some(cdp) = self.cdp.as_mut() {
            if !cdp.broken && cdp.browser("Browser.getVersion", json!({})).is_ok() {
                return Ok(());
            }
            log::write("lost the connection to the browser; starting it again");
            self.drop_connection();
        }
        self.launch_and_connect()
    }

    fn drop_connection(&mut self) {
        self.cdp = None;
        self.loaded_at = None;
        if let Some(launch) = self.launch.take() {
            browser::stop_process_tree(launch.pid());
        }
        self.window = 0;
        self.shown = false;
    }

    fn launch_and_connect(&mut self) -> Result<(), String> {
        let browser = browser::find(&self.settings.browser)?;

        for attempt in 0..2 {
            if attempt == 1 {
                // The profile may still be held by a browser left over from an
                // earlier run, which would swallow our debugging port.
                log::write("no debugging port after the first start; stopping leftover browser processes");
                browser::stop_profile_processes(&self.data_dir);
            }

            let mut launch = browser::launch(&browser, &self.settings, &self.data_dir)
                .map_err(|e| format!("Could not start the browser: {e}"))?;
            BROWSER_PID.store(launch.pid(), Ordering::Relaxed);
            log::write(&format!("started {} (process {})", browser.exe.display(), launch.pid()));

            let limit = Duration::from_secs(if attempt == 0 { 10 } else { 30 });
            let mut window = 0usize;
            let endpoint = loop {
                if window == 0
                    && let Some(hwnd) = launch.poll_window()
                {
                    window = hwnd as usize;
                }
                if let Some(endpoint) = launch.devtools_endpoint() {
                    break Some(endpoint);
                }
                if launch.elapsed() > limit {
                    break None;
                }
                sleep(Duration::from_millis(150));
            };

            let Some((port, path)) = endpoint else {
                browser::stop_process_tree(launch.pid());
                continue;
            };

            // The window can show up a moment after the port does.
            let window_deadline = Instant::now() + Duration::from_secs(15);
            while window == 0 && Instant::now() < window_deadline {
                if let Some(hwnd) = launch.poll_window() {
                    window = hwnd as usize;
                }
                sleep(Duration::from_millis(150));
            }

            let mut cdp = Cdp::connect(port, &path)?;
            let attach_deadline = Instant::now() + Duration::from_secs(20);
            loop {
                match cdp.attach_page() {
                    Ok(()) => break,
                    Err(error) if Instant::now() < attach_deadline => {
                        log::write(&format!("waiting for the page: {error}"));
                        sleep(Duration::from_millis(500));
                    }
                    Err(error) => return Err(error),
                }
            }

            self.launch = Some(launch);
            self.window = window;
            self.cdp = Some(cdp);
            self.loaded_at = Some(Instant::now());
            self.shown = false;
            self.install_page_hooks();

            match self.hwnd() {
                Some(hwnd) => park_window(hwnd),
                None => log::write("could not find the browser window, so it cannot be hidden from the taskbar"),
            }
            log::write("connected to the ChatGPT page");
            return Ok(());
        }

        Err("The browser did not start. If an old ChatGPT window from another version is open, close it and try again."
            .to_string())
    }

    /// Keeps the parked page awake: it is told it is visible and focused.
    fn install_page_hooks(&mut self) {
        let Some(cdp) = self.cdp.as_mut() else { return };
        let _ = cdp.page("Page.addScriptToEvaluateOnNewDocument", json!({ "source": KEEP_VISIBLE_JS }));
        let _ = cdp.eval(KEEP_VISIBLE_JS);
        let _ = cdp.page("Page.setWebLifecycleState", json!({ "state": "active" }));
    }

    /// Closes the browser. Asks politely first so the login is saved.
    pub fn shutdown(&mut self) {
        if let Some(cdp) = self.cdp.as_mut() {
            cdp.close_browser();
        }
        self.cdp = None;
        if let Some(launch) = self.launch.take() {
            sleep(Duration::from_millis(1200));
            browser::stop_process_tree(launch.pid());
        }
        BROWSER_PID.store(0, Ordering::Relaxed);
    }

    /// Starts the browser and, if ChatGPT is waiting for a sign-in, shows the
    /// window right away so the first capture does not have to wait for it.
    /// A page that is merely slow to load is left alone.
    pub fn prepare(&mut self) -> Result<(), String> {
        self.start()?;
        match self.wait_until_ready(PAGE_READY_TIMEOUT)? {
            PageState::SignInNeeded => self.ask_user_to_sign_in(SIGN_IN_WAIT, "ChatGPT needs you to sign in"),
            PageState::Ready | PageState::Stuck => Ok(()),
        }
    }

    /// Puts the browser window on screen so you can sign in, or solve a check.
    pub fn show_window_for_user(&mut self) -> Result<(), String> {
        self.start()?;
        match self.hwnd() {
            Some(hwnd) => {
                show_window(hwnd, self.settings.width, self.settings.height);
                self.shown = true;
                Ok(())
            }
            None => Err("The browser window could not be found.".to_string()),
        }
    }

    // -- Small page helpers --

    fn cdp_mut(&mut self) -> Result<&mut Cdp, String> {
        self.cdp.as_mut().ok_or_else(|| "Not connected to the browser.".to_string())
    }

    fn eval(&mut self, script: &str) -> Result<Value, String> {
        self.cdp_mut()?.eval(script)
    }

    fn eval_bool(&mut self, script: &str) -> Result<bool, String> {
        Ok(self.eval(script)?.as_bool().unwrap_or(false))
    }

    /// Runs a script, but treats the short-lived errors that happen while the
    /// page is navigating as "no answer yet". A lost browser still fails.
    fn eval_patiently(&mut self, script: &str) -> Result<Option<Value>, String> {
        match self.eval(script) {
            Ok(value) => Ok(Some(value)),
            Err(error) => {
                let gone = self.cdp.as_ref().is_none_or(|cdp| cdp.broken)
                    || error.contains("Session with given id")
                    || error.contains("Target closed");
                if gone { Err(error) } else { Ok(None) }
            }
        }
    }

    fn check_cancelled(&self) -> Result<(), String> {
        if self.cancellable && CANCEL.load(Ordering::Relaxed) { Err(CANCELLED.to_string()) } else { Ok(()) }
    }

    fn wait_for(&mut self, script: &str, timeout: Duration) -> Result<bool, String> {
        let deadline = Instant::now() + timeout;
        loop {
            self.check_cancelled()?;
            if self.eval_patiently(script)?.and_then(|value| value.as_bool()) == Some(true) {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            sleep(Duration::from_millis(250));
        }
    }

    fn navigate(&mut self, url: &str) -> Result<(), String> {
        // A marker on the old document disappears with it, which tells us the
        // new page has really taken over.
        let _ = self.eval("window.__snapOld = true");
        let result = self.cdp_mut()?.page("Page.navigate", json!({ "url": url }))?;
        if let Some(error) = result.get("errorText").and_then(Value::as_str) {
            return Err(format!("Could not open ChatGPT: {error}"));
        }
        self.loaded_at = Some(Instant::now());
        self.wait_for("typeof window.__snapOld === 'undefined' && document.readyState !== 'loading'", Duration::from_secs(30))?;
        Ok(())
    }

    /// Looks at the page once: is there a message box, and does ChatGPT offer
    /// to log in? `None` while the page is still changing.
    fn poll_page(&mut self) -> Result<Option<(bool, bool)>, String> {
        let Some(state) = self.eval_patiently(PAGE_STATE_JS)? else { return Ok(None) };
        let composer = state.get("composer").and_then(Value::as_bool).unwrap_or(false);
        let logged_out = state.get("loggedOut").and_then(Value::as_bool).unwrap_or(false);
        Ok(Some((composer, logged_out)))
    }

    /// Waits for the page to show a signed-in composer.
    fn wait_until_ready(&mut self, timeout: Duration) -> Result<PageState, String> {
        let deadline = Instant::now() + timeout;
        let mut ready_polls = 0;
        loop {
            self.check_cancelled()?;
            match self.poll_page()? {
                Some((_, true)) => return Ok(PageState::SignInNeeded),
                // The login button can appear a moment after the composer, so
                // a page only counts as ready when it still looks good twice.
                Some((true, false)) => ready_polls += 1,
                _ => ready_polls = 0,
            }
            if ready_polls >= 2 {
                return Ok(PageState::Ready);
            }
            if Instant::now() >= deadline {
                return Ok(PageState::Stuck);
            }
            sleep(Duration::from_millis(400));
        }
    }

    /// Makes sure the page is an empty, signed-in new chat.
    fn open_fresh_chat(&mut self) -> Result<(), String> {
        let temporary = if self.settings.temporary_chat { "true" } else { "false" };
        let young = self.loaded_at.is_some_and(|at| at.elapsed() < FRESH_PAGE_MAX_AGE);
        let reusable = young && self
            .eval_bool(&FRESH_CHAT_JS.replace("__TEMPORARY__", temporary).replace("__ORIGIN__", &self.base_url))
            .unwrap_or(false);

        if !reusable {
            let url = self.url();
            self.navigate(&url)?;
        }

        match self.wait_until_ready(PAGE_READY_TIMEOUT)? {
            PageState::Ready => Ok(()),
            PageState::SignInNeeded => self.ask_user_to_sign_in(SIGN_IN_WAIT, "ChatGPT needs you to sign in"),
            PageState::Stuck => self.ask_user_to_sign_in(HUMAN_CHECK_WAIT, "ChatGPT did not load or wants a check"),
        }
    }

    /// Shows the window, beeps, and waits until the page is usable.
    fn ask_user_to_sign_in(&mut self, wait: Duration, why: &str) -> Result<(), String> {
        log::write(&format!("{why}; showing the browser window"));
        win::play(Sound::Attention);
        self.show_window_for_user()?;

        let deadline = Instant::now() + wait;
        let mut ready_polls = 0;
        loop {
            sleep(Duration::from_millis(1500));
            self.check_cancelled()?;
            match self.poll_page()? {
                Some((true, false)) => ready_polls += 1,
                _ => ready_polls = 0,
            }
            if ready_polls >= 2 {
                break;
            }
            if Instant::now() >= deadline {
                return Err("Timed out waiting for you to sign in to ChatGPT in the browser window.".to_string());
            }
        }

        log::write("signed in; hiding the browser window again");
        self.park();
        let url = self.url();
        self.navigate(&url)?;
        match self.wait_until_ready(PAGE_READY_TIMEOUT)? {
            PageState::Ready => Ok(()),
            _ => Err("ChatGPT did not become ready after signing in.".to_string()),
        }
    }

    fn park(&mut self) {
        if let Some(hwnd) = self.hwnd() {
            park_window(hwnd);
        }
        self.shown = false;
    }

    // -- One capture --

    /// Sends the screenshot with the prompt and returns ChatGPT's answer.
    /// Setting `CANCEL` from another thread stops it at its next step.
    pub fn ask(&mut self, screenshot: &Path) -> Result<String, String> {
        self.cancellable = true;
        let result = self.ask_with_retry(screenshot);
        self.cancellable = false;

        if let Err(error) = &result
            && error != CANCELLED
        {
            self.snapshot(error);
        }
        result
    }

    fn ask_with_retry(&mut self, screenshot: &Path) -> Result<String, String> {
        for attempt in 0..2 {
            self.check_cancelled()?;
            self.start()?;
            if self.shown {
                self.park();
            }

            match self.ask_once(screenshot) {
                Ok(answer) => return Ok(answer),
                Err(error) => {
                    let stale = self.cdp.as_ref().is_none_or(|cdp| cdp.broken)
                        || error.contains("Session with given id")
                        || error.contains("Target closed")
                        || error.contains("Not connected");
                    if attempt == 0 && stale {
                        log::write(&format!("the browser went away ({error}); starting it again"));
                        self.drop_connection();
                        continue;
                    }
                    return Err(error);
                }
            }
        }
        Err("The browser could not be reached.".to_string())
    }

    fn ask_once(&mut self, screenshot: &Path) -> Result<String, String> {
        let began = Instant::now();
        let deadline = began + Duration::from_secs(self.settings.timeout_secs);
        let step = |what: &str| log::write(&format!("{what} ({:.1}s)", began.elapsed().as_secs_f32()));

        step("opening a new chat");
        self.open_fresh_chat()?;
        step("chat ready; attaching the screenshot");
        self.attach_image(screenshot)?;

        step("typing the prompt");
        let prompt = self.settings.prompt.clone();
        if !self.eval_bool(FOCUS_COMPOSER_JS)? {
            return Err("ChatGPT's message box was not found.".to_string());
        }
        self.cdp_mut()?.page("Input.insertText", json!({ "text": prompt }))?;

        // The send button stays disabled until the upload has finished. If
        // there is no send button at all, Enter is pressed instead.
        let present = with_send_button(SEND_PRESENT_JS);
        if self.wait_for(&present, Duration::from_secs(10))? {
            step("waiting for the upload to finish");
            let enabled = with_send_button(SEND_ENABLED_JS);
            if !self.wait_for(&enabled, Duration::from_secs(60))? {
                return Err("The screenshot upload did not finish (the send button stayed disabled).".to_string());
            }
        } else {
            log::write("no send button appeared; the message will be sent with Enter");
        }
        step("sending");
        self.send_message()?;

        step("waiting for the answer");
        let answer = self.wait_for_answer(deadline)?;
        step(&format!("answer received, {} characters", answer.chars().count()));
        Ok(answer)
    }

    fn attach_image(&mut self, screenshot: &Path) -> Result<(), String> {
        let handle = self.cdp_mut()?.eval_object(FILE_INPUT_JS)?;
        match handle {
            Some(object_id) => {
                let path = screenshot.to_str().ok_or("The screenshot path is not valid text.")?;
                self.cdp_mut()?.page("DOM.setFileInputFiles", json!({ "objectId": object_id, "files": [path] }))?;
            }
            None => {
                log::write("no file input found; pasting the image instead");
                let bytes = fs::read(screenshot).map_err(|e| format!("Could not read the screenshot: {e}"))?;
                let script = PASTE_IMAGE_JS.replace("__BASE64__", &base64(&bytes));
                if !self.eval_bool(&script)? {
                    return Err("ChatGPT's message box was not found.".to_string());
                }
            }
        }

        let attached = with_send_button(ATTACHED_JS);
        if !self.wait_for(&attached, Duration::from_secs(12))? {
            log::write("could not confirm that the screenshot was attached; continuing anyway");
        }
        // Give the page a moment to start the upload before typing.
        sleep(Duration::from_millis(1200));
        Ok(())
    }

    fn send_message(&mut self) -> Result<(), String> {
        let click = with_send_button(CLICK_SEND_JS);
        let clicked = self.eval_bool(&click)?;
        if clicked && self.wait_for(MESSAGE_SENT_JS, Duration::from_secs(15))? {
            return Ok(());
        }

        // The button was not found or did nothing: press Enter in the box.
        log::write("send button did not work; pressing Enter");
        self.eval_bool(FOCUS_COMPOSER_JS)?;
        for kind in ["keyDown", "keyUp"] {
            let mut event = json!({
                "type": kind,
                "key": "Enter",
                "code": "Enter",
                "windowsVirtualKeyCode": 13,
                "nativeVirtualKeyCode": 13,
            });
            if kind == "keyDown" {
                event["text"] = Value::String("\r".to_string());
            }
            self.cdp_mut()?.page("Input.dispatchKeyEvent", event)?;
        }
        if self.wait_for(MESSAGE_SENT_JS, Duration::from_secs(15))? {
            Ok(())
        } else {
            Err("ChatGPT did not accept the message.".to_string())
        }
    }

    fn wait_for_answer(&mut self, deadline: Instant) -> Result<String, String> {
        let sent_at = Instant::now();
        let mut last_text = String::new();
        let mut changed_at = Instant::now();
        let mut last_report = Instant::now();

        loop {
            self.check_cancelled()?;
            if Instant::now() >= deadline {
                return Err("ChatGPT did not finish answering in time.".to_string());
            }

            let Some(state) = self.eval_patiently(ANSWER_JS)? else {
                sleep(Duration::from_millis(500));
                continue;
            };
            let busy = state.get("busy").and_then(Value::as_bool).unwrap_or(false);
            let copy_ready = state.get("copy").and_then(Value::as_bool).unwrap_or(false);
            let count = state.get("count").and_then(Value::as_u64).unwrap_or(0);
            let text = state.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();

            if text != last_text {
                last_text = text.clone();
                changed_at = Instant::now();
            }

            if count == 0 && sent_at.elapsed() > ANSWER_START_TIMEOUT {
                return Err("ChatGPT never started answering.".to_string());
            }
            if last_report.elapsed() > Duration::from_secs(10) {
                last_report = Instant::now();
                log::write(&format!(
                    "still waiting: answers on page {count}, writing {busy}, {} characters, copy button {copy_ready}",
                    text.chars().count()
                ));
            }

            // Done when ChatGPT has stopped writing and the text has settled.
            // The copy button under the answer only exists once it is finished;
            // without it, a longer quiet period is used instead.
            let quiet = changed_at.elapsed();
            if !busy && !text.is_empty() && quiet >= Duration::from_millis(900) && (copy_ready || quiet >= Duration::from_secs(3))
            {
                return Ok(text);
            }
            sleep(Duration::from_millis(500));
        }
    }

    /// After a failure: records what the page looked like, so the cause can be
    /// found. The log gets the page's structure (no chat text); a picture of
    /// the hidden window goes to `failure.png` next to the log, and is
    /// replaced by the next failure.
    fn snapshot(&mut self, why: &str) {
        log::write(&format!("FAILED: {why}"));
        let Some(cdp) = self.cdp.as_mut() else { return };
        if cdp.broken {
            return;
        }
        match cdp.eval(DIAGNOSE_JS) {
            Ok(facts) => log::write(&format!("page at failure: {}", facts.as_str().unwrap_or("(no data)"))),
            Err(error) => log::write(&format!("could not inspect the page: {error}")),
        }
        if let Ok(shot) = cdp.page("Page.captureScreenshot", json!({ "format": "png" }))
            && let Some(data) = shot.get("data").and_then(Value::as_str)
            && let Some(bytes) = base64_decode(data)
        {
            let _ = fs::create_dir_all(&self.data_dir);
            let path = self.data_dir.join("failure.png");
            if fs::write(&path, bytes).is_ok() {
                log::write(&format!("saved a picture of the page to {}", path.display()));
            }
        }
    }

    /// Resets the page to an empty chat so the next capture starts instantly.
    pub fn finish(&mut self) {
        let url = self.url();
        if let Err(error) = self.navigate(&url) {
            log::write(&format!("could not reset the page: {error}"));
        }
    }
}

enum PageState {
    Ready,
    SignInNeeded,
    Stuck,
}

/// Standard base64 with padding.
fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { TABLE[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Decodes standard base64 (padding optional). `None` for bad input.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' => continue,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips() {
        for sample in [&b""[..], b"f", b"fo", b"foo", b"foobar", &[0xFF, 0xFE, 0xFD, 0x00, 0x10]] {
            assert_eq!(base64_decode(&base64(sample)).as_deref(), Some(sample));
        }
        assert_eq!(base64_decode("not base64!"), None);
    }

    #[test]
    fn base64_matches_the_standard_examples() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xFF, 0xFE, 0xFD, 0x00]), "//79AA==");
    }

    #[test]
    fn scripts_have_no_unfilled_placeholders_once_prepared() {
        for script in [ATTACHED_JS, SEND_ENABLED_JS, CLICK_SEND_JS] {
            assert!(!with_send_button(script).contains("__SEND__"));
        }
        assert!(!PASTE_IMAGE_JS.replace("__BASE64__", "AAAA").contains("__BASE64__"));
        assert!(!FRESH_CHAT_JS.replace("__TEMPORARY__", "false").contains("__TEMPORARY__"));
    }

    #[test]
    fn send_button_selector_is_a_quoted_js_string() {
        assert!(SEND_BUTTON.starts_with('\'') && SEND_BUTTON.ends_with('\''));
    }

    // The browser test needs Windows (the app's own platform). It can also be built on
    // Linux with `--cfg e2e` for development, with stub libraries for the Windows calls.
    #[cfg(any(windows, e2e))]
    mod mock_page {
        use super::*;

        // ---- End-to-end test against a mock ChatGPT page ------------------------
        //
        // Drives a real Chrome through the same code that runs in production, but
        // against a small local page that imitates ChatGPT's composer, upload,
        // streaming answer and copy button. It cannot prove that ChatGPT's own page
        // still looks like the mock, but it does prove the debugging connection,
        // the upload, typing, sending, waiting and text extraction.
        //
        // Run it on Windows with the path of Chrome (or another Chromium browser):
        //
        //   set CHATGPT_HOTKEY_TEST_CHROME=C:\Program Files\Google\Chrome\Application\chrome.exe
        //   cargo test mock_chatgpt -- --ignored --nocapture

        const MOCK_PAGE: &str = r##"<!doctype html><html><head><meta charset="utf-8"><title>mock</title></head><body>
    <main><div id="thread"></div>
    <form onsubmit="return false">
      <div id="prompt-textarea" contenteditable="true"></div>
      <input type="file" multiple class="hidden" id="file">
      <div id="attachments"></div>
      <span id="actions"></span>
    </form></main>
    <script>
    const state = { uploading: false, files: 0, sent: false };
    const composer = document.getElementById('prompt-textarea');
    const actions = document.getElementById('actions');
    function render() {
      const wanted = (composer.textContent.trim().length > 0 || state.files > 0) && !state.sent;
      let button = actions.querySelector('[data-testid="send-button"]');
      if (wanted && !button) {
        button = document.createElement('button');
        button.type = 'button';
        button.setAttribute('data-testid', 'send-button');
        button.textContent = 'Send';
        button.onclick = send;
        actions.appendChild(button);
      }
      if (!wanted && button) button.remove();
      if (button) button.disabled = state.uploading;
    }
    composer.addEventListener('input', render);
    document.getElementById('file').addEventListener('change', (event) => {
      const file = event.target.files[0];
      window.__uploaded = { name: file.name, size: file.size, type: file.type };
      state.files++; state.uploading = true;
      const img = document.createElement('img'); img.src = 'blob:mock-' + Math.random();
      document.getElementById('attachments').appendChild(img);
      render();
      setTimeout(() => { state.uploading = false; render(); }, 1200);
    });
    const FINAL = '<p>The answer is <code>42</code>.</p><ul><li>first<ul><li>nested</li></ul></li><li>second</li></ul>'
      + '<ol start="3"><li>three</li></ol>'
      + '<pre><div>python<button>Copy code</button></div><code class="language-python">print("hi")\nx = 1\n</code></pre>'
      + '<p>Math: <span class="katex"><span class="katex-mathml"><math><semantics><mrow><mi>x</mi></mrow>'
      + '<annotation encoding="application/x-tex">x^2</annotation></semantics></math></span>'
      + '<span class="katex-html" aria-hidden="true">x2</span></span> done.</p>';
    const STEPS = ['<p>The answer', '<p>The answer is <code>42</code>.</p><ul><li>first', FINAL];
    function send() {
      state.sent = true; window.__prompt = composer.textContent; render();
      const thread = document.getElementById('thread');
      const user = document.createElement('article');
      user.innerHTML = '<div data-message-author-role="user"></div>';
      user.firstChild.textContent = composer.textContent;
      thread.appendChild(user);
      const reply = document.createElement('article');
      reply.innerHTML = '<div data-message-author-role="assistant"><div class="markdown"></div></div>';
      thread.appendChild(reply);
      const stop = document.createElement('button');
      stop.setAttribute('data-testid', 'stop-button'); stop.textContent = 'Stop';
      actions.appendChild(stop);
      let step = 0;
      const timer = setInterval(() => {
        reply.querySelector('.markdown').innerHTML = STEPS[step++];
        if (step === STEPS.length) {
          clearInterval(timer);
          setTimeout(() => {
            stop.remove();
            const copy = document.createElement('button');
            copy.setAttribute('data-testid', 'copy-turn-action-button');
            reply.appendChild(copy);
          }, 400);
        }
      }, 500);
    }
    </script></body></html>"##;

        const MOCK_LOGGED_OUT_PAGE: &str = r##"<!doctype html><html><body>
    <div id="prompt-textarea" contenteditable="true"></div>
    <button data-testid="login-button">Log in</button></body></html>"##;

        const MOCK_EXPECTED_ANSWER: &str = "The answer is `42`.\n\n- first\n  - nested\n- second\n\n3. three\n\n```python\nprint(\"hi\")\nx = 1\n```\n\nMath: $x^2$ done.";

        fn serve_mock_pages() -> u16 {
            use std::io::{Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let mut stream = stream;
                    let mut buffer = [0u8; 4096];
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let (status, body) = match path.split('?').next().unwrap_or("/") {
                        "/" => ("200 OK", MOCK_PAGE),
                        "/loggedout" => ("200 OK", MOCK_LOGGED_OUT_PAGE),
                        _ => ("404 Not Found", ""),
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                }
            });
            port
        }

        struct KillOnDrop(std::process::Child);
        impl Drop for KillOnDrop {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        #[test]
        #[ignore = "needs Chrome: set CHATGPT_HOTKEY_TEST_CHROME"]
        fn mock_chatgpt_round_trip() {
            let chrome = std::env::var("CHATGPT_HOTKEY_TEST_CHROME").expect("set CHATGPT_HOTKEY_TEST_CHROME");
            let work = std::env::temp_dir().join(format!("chatgpt-hotkey-e2e-{}", std::process::id()));
            let profile = work.join("profile");
            fs::create_dir_all(&profile).unwrap();

            let _chrome = KillOnDrop(
                std::process::Command::new(&chrome)
                    .args(["--headless=new", "--no-sandbox", "--disable-gpu", "--remote-debugging-port=0"])
                    .arg(format!("--user-data-dir={}", profile.display()))
                    .arg("about:blank")
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap(),
            );

            let started = Instant::now();
            let (port, path) = loop {
                if let Some(found) = fs::read_to_string(profile.join("DevToolsActivePort"))
                    .ok()
                    .and_then(|text| browser::parse_devtools_file(&text))
                {
                    break found;
                }
                assert!(started.elapsed() < Duration::from_secs(20), "Chrome did not start");
                sleep(Duration::from_millis(100));
            };

            let mut cdp = Cdp::connect(port, &path).unwrap();
            cdp.attach_page().unwrap();

            let page_port = serve_mock_pages();
            let settings = Settings { prompt: "Solve = this".to_string(), timeout_secs: 60, ..Settings::default() };
            let mut client = ChatGpt::new(settings, work.clone());
            client.base_url = format!("http://127.0.0.1:{page_port}");
            client.cdp = Some(cdp);
        client.install_page_hooks();

            let screenshot = work.join("shot.png");
            crate::capture::write_png(&screenshot, &crate::capture::Shot { width: 4, height: 4, rgb: vec![200; 48] }).unwrap();
            let expected_size = fs::metadata(&screenshot).unwrap().len();

            // First capture: loads the page, uploads, types, sends, waits, reads.
            let answer = client.ask(&screenshot).unwrap();
            assert_eq!(answer, MOCK_EXPECTED_ANSWER);

            let uploaded = client.eval("JSON.stringify(window.__uploaded)").unwrap();
            let uploaded: Value = serde_json::from_str(uploaded.as_str().unwrap()).unwrap();
            assert_eq!(uploaded["name"], "shot.png");
            assert_eq!(uploaded["type"], "image/png");
            assert_eq!(uploaded["size"], expected_size);
            assert_eq!(client.eval("window.__prompt").unwrap(), "Solve = this");

            // Resetting leaves an empty chat, which the next capture reuses
            // without loading the page again.
            client.finish();
            assert!(client.eval_bool("!document.querySelector('[data-message-author-role]')").unwrap());
            client.eval("window.__stillTheSamePage = true").unwrap();
            let answer = client.ask(&screenshot).unwrap();
            assert_eq!(answer, MOCK_EXPECTED_ANSWER);
            assert!(client.eval_bool("window.__stillTheSamePage === true").unwrap(), "the page was reloaded");

            // Pressing the shortcut again cancels a running capture.
            CANCEL.store(true, Ordering::Relaxed);
            assert_eq!(client.ask(&screenshot), Err(CANCELLED.to_string()));
            CANCEL.store(false, Ordering::Relaxed);

            // After a failure the page is recorded: structure in the log, a picture on disk.
            client.snapshot("test failure");
            let picture = fs::read(work.join("failure.png")).expect("failure.png was not written");
            assert_eq!(&picture[1..4], b"PNG");

            // A page that offers to log in is recognised.
            client.navigate(&format!("http://127.0.0.1:{page_port}/loggedout")).unwrap();
            assert!(matches!(client.wait_until_ready(Duration::from_secs(5)).unwrap(), PageState::SignInNeeded));

            let _ = fs::remove_dir_all(&work);
        }
    }
}
