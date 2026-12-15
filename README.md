# ChatGPT Hotkey (Rust)

A tiny Windows tray app that gives ChatGPT its own window and lets you show or hide it from anywhere with a global shortcut.

**Default shortcut: Ctrl + Alt + G**

- Window hidden → it pops up and takes focus.
- Window open but behind other windows → it comes to the front.
- Window in front → it hides (the conversation keeps its place).

## Features

- **Runs in the system tray**, with no console window. Left-click the icon to show or hide ChatGPT. Right-click it for the menu. The tray icon and the taskbar button can each be hidden.
- **Instant.** The browser is started hidden when the app starts, so the shortcut shows ChatGPT immediately instead of waiting for a browser to launch (turn off with `prewarm = false`).
- **Dedicated ChatGPT window.** ChatGPT opens as a plain app window (no tabs or address bar) in Chrome, Brave or Edge, using a separate profile, so your normal browser tabs are never hidden. You stay logged in between runs. Auto tries Chrome first, then Brave, and only uses Edge if neither is installed. It is a normal browser window, not an embedded WebView2.
- **Settings window** for the shortcut, browser, window size and options, plus an advanced settings file. Changes apply right away.
- **Start with Windows**, toggled from the tray menu.
- **Optional hide-on-focus-loss**, a drop-down style where clicking anywhere else hides ChatGPT.
- **Optional always-on-top.**
- **Single instance.** Starting the app again (for example from a pinned shortcut) toggles the window instead of starting a second copy.
- Clear tray notifications if the shortcut is already taken by another app or the settings contain mistakes.
- Closes the hidden ChatGPT window when you quit, so no invisible browser is left running.

## Settings

Right-click the tray icon and choose **Settings...** to change things in a normal window:

- the shortcut (click the box and press the keys you want)
- the browser (Automatic, Chrome, Brave or Edge) and the window size
- Start with Windows
- Show the icon in the system tray
- Show ChatGPT in the taskbar (turn this off to hide its taskbar button; it also leaves Alt+Tab)
- Load ChatGPT in the background so it opens instantly
- **Clear cache shortcut** (default Ctrl+Alt+Shift+R) for stuck pages or failing uploads. It closes the ChatGPT window, clears its cache and opens a fresh one. Turn on **Clearing the cache also signs me out** to remove cookies too. The same thing is in the tray menu as **Clear cache and reload**.
- Hide ChatGPT when you click somewhere else
- Keep ChatGPT on top of other windows

The address is **locked** to https://chatgpt.com. It is shown in Settings but can't be changed there or in the settings file.

If you hide the tray icon, start the app again (for example from its `.exe` or a shortcut) to open Settings. The keyboard shortcut keeps working.

### Advanced settings

**Advanced settings...** in the tray menu opens the settings file in Notepad: `%APPDATA%\ChatGPTHotkey\settings.ini`. It has everything in Settings plus a few extras, such as shortcuts that use the Windows key and a custom Chromium browser path. Changes apply a moment after you save.

```ini
# Combine Ctrl, Alt, Shift and Win with one key, e.g.
#   Ctrl+Alt+G   Ctrl+Shift+Space   Win+Alt+C   Alt+`   F9
hotkey = Ctrl+Alt+G

width = 900
height = 650

# auto (Chrome, then Brave, then Edge), chrome, brave, edge,
# or a full path to a Chromium-based browser .exe
browser = auto

prewarm = true

# Shortcut that clears the window's cache (none = off).
# reset_clears_login = true also signs you out.
reset_hotkey = Ctrl+Alt+Shift+R
reset_clears_login = false

show_tray_icon = true
show_in_taskbar = true
hide_on_focus_loss = false
always_on_top = false
```

Supported keys are A–Z, 0–9, F1–F24, Num0–Num9, Space, Enter, Tab, Esc, Backspace, Insert, Delete, Home, End, PageUp, PageDown, the arrow keys, and `` ` - = [ ] ; ' , . / \ ``.

## Install

Download `chatgpt-hotkey.exe` from the latest [release](../../releases) and run it. To start it automatically, right-click the tray icon and choose **Start with Windows**.

## Build

1. Install [Rust](https://www.rust-lang.org/tools/install) with the MSVC toolchain.
2. Build:

   ```powershell
   cargo build --release
   ```

3. Run `.\target\release\chatgpt-hotkey.exe`.

Debug builds (`cargo run`) keep a console window for troubleshooting. Run the tests with `cargo test`.

## Notes

- Windows 10/11.
- Needs Google Chrome, Brave or Microsoft Edge (preinstalled on Windows) for the dedicated window. Each browser keeps its own login, so you sign in once the first time you switch. Without one of them, ChatGPT opens in your default browser instead. That window works normally, but the shortcut can't hide it.
- Nothing is sent anywhere by this app and no API key is needed. Your ChatGPT login is stored by the browser in `%LOCALAPPDATA%\ChatGPTHotkey\`.
- If something misbehaves, `%LOCALAPPDATA%\ChatGPTHotkey\log.txt` records when windows are started and found (it contains no chat content).
