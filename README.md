# ChatGPT Hotkey (Rust, no GUI)

A Windows tool with no window, no tray icon and no settings screen. Press **Ctrl five times**, drag over any part of your screen, and ChatGPT's answer to what you selected is on your **clipboard** a moment later. Paste it wherever you need it.

1. Press **Ctrl** five times in a row, in any program.
2. The screen dims. **Drag** a rectangle around what you want ChatGPT to look at (Esc or right-click cancels).
3. The area is sent to ChatGPT as an image together with a prompt.
4. ChatGPT's answer is copied to the clipboard. Press **Ctrl+V**.

It uses your normal ChatGPT login in a hidden browser window, so no API key is needed.

## What the beeps mean

The app has nothing to look at, so it talks in beeps:

| Sound | Meaning |
| --- | --- |
| three rising tones | the app started and is listening |
| two short tones | it is already running (you started a second copy) |
| one short blip | area selected, sending it to ChatGPT |
| one low tone | cancelled (selection cancelled, or you pressed Ctrl×5 again while a capture was running) |
| high pair | **answer copied to the clipboard** |
| low falling pair | something failed (see the log) |
| three tones, then a window appears | you need to sign in to ChatGPT, or pass a check |

Pressing Ctrl×5 again while a capture is still waiting for ChatGPT **cancels** it; press it once more to start over. Turn the sounds off with `sounds = false` in the settings file.

## First start

Run `chatgpt-hotkey.exe`. You hear the rising tones. The first time (or whenever your ChatGPT session has expired) a ChatGPT window pops up: sign in there. It hides itself once you are signed in, and your login is kept for next time.

## Commands

The app takes no clicks, but you can run `chatgpt-hotkey.exe` with an option (for example from a shortcut or a terminal):

| Command | What it does |
| --- | --- |
| *(nothing)* | start in the background |
| `--quit` | stop the running copy and its hidden browser |
| `--login` | show the ChatGPT window so you can sign in |
| `--capture` | start a capture without the keyboard |
| `--settings` | open the settings file in Notepad |
| `--autostart on` / `off` | start with Windows |
| `--clear-cache` | stop the app and clear the browser cache (stuck page or failing upload) |
| `--clear-cache --sign-out` | the same, and also sign out |
| `--help` | show this list |

## Settings

`%APPDATA%\ChatGPTHotkey\settings.ini` is created on the first start (`--settings` opens it). Changes apply the next time the app starts (`--quit`, then start it again).

```ini
# Press Ctrl this many times in a row to start a capture.
presses = 5

# Longest pause, in milliseconds, between two of those presses.
press_gap_ms = 450

# Sent to ChatGPT together with the screenshot. Keep it on one line.
prompt = Look at this screenshot. If it contains a question, problem or task, answer it or solve it. Otherwise transcribe or briefly describe what it shows. Reply in the language of the screenshot and give only the answer, with no introduction.

# auto (Chrome, then Brave, then Edge), chrome, brave, edge,
# or a full path to a Chromium-based browser .exe
browser = auto

# Start the browser hidden when the app starts, so the first capture is fast.
prewarm = true

# How long to wait for ChatGPT's answer, in seconds.
timeout_secs = 240

# Use ChatGPT's temporary chat, so captures do not fill your chat history.
temporary_chat = false

sounds = true

# Size of the browser window when it is shown for signing in.
width = 1000
height = 760
```

The prompt is the easiest thing to change. For example, `prompt = Answer with only the letter of the correct option.` turns it into a multiple-choice helper. Settings from the earlier tray-icon version (shortcut, tray icon and so on) are ignored.

## How it works

- A global keyboard hook counts Ctrl presses. Any other key in between (Ctrl+C, typing, Shift and so on) starts the count over, and AltGr is not mistaken for Ctrl. The hook only watches keys; it never changes them.
- The selection screen is a frozen picture of your desktop, so what you drag over is exactly what you saw. Several monitors and display scaling are handled.
- ChatGPT runs in a real Chrome, Brave or Edge window parked far off screen, with no taskbar button and its own profile in `%LOCALAPPDATA%\ChatGPTHotkey\`, so your normal browser tabs are never touched. The app drives that page over the browser's local debugging port (127.0.0.1 only, chosen at random on each start): it attaches the screenshot, types the prompt, presses Send, waits for the answer to finish and reads it.
- The answer is copied as plain text: code blocks keep their ``` fences and maths keeps its TeX.
- After each answer the page is reset to an empty chat, so the next capture starts right away.
- The screenshot is a temporary file that is deleted as soon as the answer arrives. Nothing is sent anywhere except to ChatGPT, through your own login.

## Install

Download `chatgpt-hotkey.exe` from the latest [release](../../releases) and run it. To start it with Windows, run `chatgpt-hotkey.exe --autostart on` once.

## Build

1. Install [Rust](https://www.rust-lang.org/tools/install) with the MSVC toolchain.
2. Build:

   ```powershell
   cargo build --release
   ```

3. Run `.\target\release\chatgpt-hotkey.exe`.

Debug builds (`cargo run`) keep a console window for troubleshooting. Run the tests with `cargo test`.

There is also a browser test that drives Chrome against a mock ChatGPT page (uploading, typing, streaming answer, reading the text). It is skipped unless you point it at Chrome:

```powershell
$env:CHATGPT_HOTKEY_TEST_CHROME = "C:\Program Files\Google\Chrome\Application\chrome.exe"
cargo test mock_chatgpt -- --ignored --nocapture
```

Every push is built by GitHub Actions. Pushes to `main` publish the `latest` release; a tag such as `v0.3.0` publishes a release of that name; other branches are only built unless you start the workflow by hand.

## Notes

- Windows 10/11, and Google Chrome, Brave or Microsoft Edge (Edge is preinstalled).
- Close the old tray-icon version before starting this one. Both use the same browser profile, and a profile can only be open once.
- A program running as administrator does not send its key presses to a normal program, so Ctrl×5 does not work while such a window has focus unless this app is also started as administrator.
- ChatGPT's page changes from time to time. When a capture fails, `%LOCALAPPDATA%\ChatGPTHotkey\log.txt` shows which step failed, with the page's structure (button names and counts, never chat text), and `failure.png` next to it is a picture of the hidden ChatGPT window at that moment. The log never contains your screenshots or ChatGPT's answers; `failure.png` is only ever written on this computer and is replaced by the next failure.
- If something misbehaves, run `chatgpt-hotkey.exe --quit` and start it again, or `--clear-cache`.
