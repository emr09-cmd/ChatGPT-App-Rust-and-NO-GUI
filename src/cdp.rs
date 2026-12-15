//! A small client for the Chrome DevTools Protocol over a local WebSocket.
//!
//! It talks to the browser the app started itself, on 127.0.0.1 only. One
//! connection to the browser is enough: the ChatGPT page is attached to as a
//! "flat" session, so every page command is just tagged with a session id.

use std::{
    io::ErrorKind,
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tungstenite::{Error as WsError, Message, WebSocket};

const CALL_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Cdp {
    socket: WebSocket<TcpStream>,
    next_id: u64,
    session: Option<String>,
    /// Set when the connection itself failed (as opposed to a command being
    /// rejected). A broken connection has to be replaced.
    pub broken: bool,
}

impl Cdp {
    pub fn connect(port: u16, path: &str) -> Result<Cdp, String> {
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))
            .map_err(|e| format!("Could not connect to the browser's debugging port {port}: {e}"))?;
        let _ = stream.set_nodelay(true);

        let url = format!("ws://127.0.0.1:{port}{path}");
        let (socket, _) = tungstenite::client(url.as_str(), stream)
            .map_err(|e| format!("The browser refused the debugging connection: {e}"))?;
        // Reads wake up regularly so that every wait has a deadline.
        socket
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(400)))
            .map_err(|e| format!("Could not configure the debugging connection: {e}"))?;

        Ok(Cdp { socket, next_id: 1, session: None, broken: false })
    }

    /// Sends a command and waits for its result. With `use_session` the
    /// command goes to the attached page instead of the browser.
    fn request(&mut self, use_session: bool, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;

        let mut message = json!({ "id": id, "method": method, "params": params });
        if use_session {
            let session = self.session.as_ref().ok_or("The ChatGPT page is not attached yet.")?;
            message["sessionId"] = Value::String(session.clone());
        }

        if let Err(error) = self.socket.send(Message::text(message.to_string())) {
            self.broken = true;
            return Err(format!("{method}: could not reach the browser ({error})"));
        }

        let deadline = Instant::now() + timeout;
        loop {
            match self.socket.read() {
                Ok(Message::Text(text)) => {
                    let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                    // Everything without our id is an event; none are needed.
                    if value.get("id").and_then(Value::as_u64) != Some(id) {
                        continue;
                    }
                    if let Some(error) = value.get("error") {
                        let reason = error.get("message").and_then(Value::as_str).unwrap_or("unknown error");
                        return Err(format!("{method}: {reason}"));
                    }
                    return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                }
                Ok(Message::Close(_)) => {
                    self.broken = true;
                    return Err("The browser closed the debugging connection.".to_string());
                }
                Ok(_) => {}
                Err(WsError::Io(error)) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if Instant::now() >= deadline {
                        return Err(format!("{method}: the browser did not answer in time"));
                    }
                }
                Err(error) => {
                    self.broken = true;
                    return Err(format!("The debugging connection was lost ({error})."));
                }
            }
        }
    }

    pub fn browser(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.request(false, method, params, CALL_TIMEOUT)
    }

    pub fn page(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.request(true, method, params, CALL_TIMEOUT)
    }

    /// Attaches to the ChatGPT page of the app window.
    pub fn attach_page(&mut self) -> Result<(), String> {
        let targets = self.browser("Target.getTargets", json!({}))?;
        let infos = targets.get("targetInfos").and_then(Value::as_array).cloned().unwrap_or_default();

        let pages: Vec<&Value> = infos.iter().filter(|t| t.get("type").and_then(Value::as_str) == Some("page")).collect();
        let chosen = pages
            .iter()
            .find(|t| t.get("url").and_then(Value::as_str).is_some_and(|url| url.contains("chatgpt.com")))
            .or_else(|| pages.first())
            .ok_or("The browser has no page yet.")?;
        let target_id = chosen.get("targetId").and_then(Value::as_str).ok_or("The page has no target id.")?;

        let attached = self.browser("Target.attachToTarget", json!({ "targetId": target_id, "flatten": true }))?;
        let session = attached.get("sessionId").and_then(Value::as_str).ok_or("The browser gave no session id.")?;
        self.session = Some(session.to_string());

        // Make the page believe it has focus even though its window is parked
        // off screen and never activated. Failure here is not fatal.
        let _ = self.page("Emulation.setFocusEmulationEnabled", json!({ "enabled": true }));
        Ok(())
    }

    /// Runs JavaScript in the page and returns its value. The expression may
    /// return a promise; it is awaited.
    pub fn eval(&mut self, expression: &str) -> Result<Value, String> {
        let result = self.page(
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
        )?;
        if let Some(details) = result.get("exceptionDetails") {
            let text = details
                .pointer("/exception/description")
                .and_then(Value::as_str)
                .or_else(|| details.get("text").and_then(Value::as_str))
                .unwrap_or("script error");
            return Err(format!("The page script failed: {text}"));
        }
        Ok(result.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }

    /// Runs JavaScript that returns a DOM element and gives back a handle to
    /// it, or `None` when the script returned null.
    pub fn eval_object(&mut self, expression: &str) -> Result<Option<String>, String> {
        let result = self.page("Runtime.evaluate", json!({ "expression": expression, "returnByValue": false }))?;
        if result.get("exceptionDetails").is_some() {
            return Err("The page script failed while looking for an element.".to_string());
        }
        if result.pointer("/result/subtype").and_then(Value::as_str) == Some("null") {
            return Ok(None);
        }
        Ok(result.pointer("/result/objectId").and_then(Value::as_str).map(str::to_string))
    }

    /// Asks the browser to close all its windows and quit.
    pub fn close_browser(&mut self) {
        let _ = self.request(false, "Browser.close", json!({}), Duration::from_secs(3));
    }
}
