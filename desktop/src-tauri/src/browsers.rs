//! The Chrome windows agents drive on this machine.
//!
//! An agent's code (strobes_pt) starts Chrome with a profile in the workspace's
//! home and leaves it running; Chrome writes its debugging port into the
//! profile. That is how they are found here, for the live view.

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use strobes_core::config;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Serialize, Debug, PartialEq)]
pub struct BrowserInfo {
    pub name: String,
    pub title: String,
    pub url: String,
}

fn folder(workspace_id: &str) -> PathBuf {
    config::config_dir().join("homes").join(workspace_id).join(".strobes").join("browsers")
}

/// The port Chrome recorded, whether or not it still runs.
fn port_of(profile: &Path) -> Option<u16> {
    std::fs::read_to_string(profile.join("DevToolsActivePort")).ok()?.lines().next()?.trim().parse().ok()
}

fn profile(workspace_id: &str, name: &str) -> Result<PathBuf, String> {
    // Names are folder names strobes_pt made: letters, digits and underscores.
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("There is no such browser.".into());
    }
    Ok(folder(workspace_id).join(name))
}

async fn get(port: u16, path: &str) -> Option<Value> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(2)).no_proxy().build().ok()?;
    client.get(format!("http://127.0.0.1:{port}{path}")).send().await.ok()?.json().await.ok()
}

/// The tab in front, as Chrome lists it: the most recently used comes first.
async fn page(port: u16) -> Option<Value> {
    let targets = get(port, "/json/list").await?;
    targets.as_array()?.iter().find(|t| t["type"] == "page").cloned()
}

/// The debugger address, only ever on this machine and this port.
fn socket(target: &Value, port: u16) -> Option<String> {
    let url = target["webSocketDebuggerUrl"].as_str()?;
    url.starts_with(&format!("ws://127.0.0.1:{port}/")).then(|| url.to_string())
}

/// Every browser of every workspace: whose, its name, and its debugger for all
/// tabs. That address has an id Chrome made for this run, so another program
/// that has the port by now is not taken for it. Some may have ended.
pub fn all() -> Vec<(String, String, String)> {
    let homes = std::fs::read_dir(config::config_dir().join("homes")).into_iter().flatten().flatten();
    let mut found = Vec::new();
    for home in homes {
        let workspace_id = home.file_name().to_string_lossy().into_owned();
        for browser in std::fs::read_dir(folder(&workspace_id)).into_iter().flatten().flatten() {
            let Ok(text) = std::fs::read_to_string(browser.path().join("DevToolsActivePort")) else { continue };
            let mut lines = text.lines().map(str::trim);
            if let (Some(Ok(port)), Some(path)) = (lines.next().map(str::parse::<u16>), lines.next().filter(|p| p.starts_with("/devtools/"))) {
                found.push((workspace_id.clone(), browser.file_name().to_string_lossy().into_owned(), format!("ws://127.0.0.1:{port}{path}")));
            }
        }
    }
    found
}

async fn call(url: &str, method: &str, params: Value) -> Result<Value, String> {
    let talk = async {
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.map_err(|e| e.to_string())?;
        let ask = json!({"id": 1, "method": method, "params": params}).to_string();
        ws.send(Message::Text(ask)).await.map_err(|e| e.to_string())?;
        while let Some(message) = ws.next().await {
            let Message::Text(text) = message.map_err(|e| e.to_string())? else { continue };
            let answer: Value = serde_json::from_str(&text).unwrap_or_default();
            if answer["id"] == 1 {
                let _ = ws.close(None).await;
                return match answer["error"]["message"].as_str() {
                    Some(e) => Err(e.to_string()),
                    None => Ok(answer["result"].clone()),
                };
            }
        }
        Err("The browser closed.".to_string())
    };
    tokio::time::timeout(TIMEOUT, talk).await.map_err(|_| "The browser didn't answer.".to_string())?
}

/// The workspace's browsers that are running now.
pub async fn list(workspace_id: &str) -> Vec<BrowserInfo> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder(workspace_id)).into_iter().flatten().flatten() {
        let Some(port) = port_of(&entry.path()) else { continue };
        let Some(tab) = page(port).await else { continue };
        let s = |k: &str| tab[k].as_str().unwrap_or("").to_string();
        found.push(BrowserInfo { name: entry.file_name().to_string_lossy().into(), title: s("title"), url: s("url") });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// The ones that have a profile here and don't run, by name.
pub async fn saved(workspace_id: &str) -> Vec<String> {
    let running: Vec<String> = list(workspace_id).await.into_iter().map(|b| b.name).collect();
    let mut names: Vec<String> = std::fs::read_dir(folder(workspace_id))
        .into_iter()
        .flatten()
        .flatten()
        // Chrome made something of it: a folder alone holds no session.
        .filter(|e| e.path().join("Local State").exists())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !running.contains(n))
        .collect();
    names.sort();
    names
}

async fn tab_socket(workspace_id: &str, name: &str) -> Result<String, String> {
    let gone = || "This browser is closed.".to_string();
    let port = port_of(&profile(workspace_id, name)?).ok_or_else(gone)?;
    let tab = page(port).await.ok_or_else(gone)?;
    socket(&tab, port).ok_or_else(gone)
}

/// What the page gets while it shows a browser.
#[derive(Serialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum View {
    /// A JPEG in base64, and the size of the page it shows in its own pixels.
    Frame { data: String, width: f64, height: f64 },
    Page { url: String, title: String },
    /// The page asks something and stands still until it is answered.
    Dialog { r#type: String, message: String, value: String },
    DialogClosed,
    /// A drop-down list, which Chrome draws outside the page and so never in the picture.
    Choices { x: f64, y: f64, width: f64, height: f64, selected: i64, options: Vec<Choice> },
    /// A date, a time or a colour, whose pickers are left out of the picture as well.
    Field { r#type: String, value: String, min: String, max: String },
    /// The person pressed "choose a file". For a file window, not for the page.
    ChooseFiles { multiple: bool },
    /// What the person copied. For the clipboard, not for the window.
    Copied { text: String },
    Closed,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Choice {
    label: String,
    #[serde(default)]
    disabled: bool,
}

/// What the person does in it.
#[derive(Deserialize, Debug)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Input {
    Mouse { event: MouseEvent, x: f64, y: f64, #[serde(default)] button: Button, #[serde(default)] buttons: u8, #[serde(default)] clicks: u8, #[serde(default)] modifiers: u8 },
    Wheel { x: f64, y: f64, dx: f64, dy: f64 },
    Key { down: bool, key: String, code: String, key_code: u32, #[serde(default)] modifiers: u8 },
    Text { text: String },
    /// The clipboard's text, which only this side can read: see `lib.rs`.
    Paste,
    /// One of the drop-down's options.
    Choose { index: u32 },
    Fill { value: String },
    /// Only from the computer's own file window: the page can't name files.
    #[serde(skip)]
    Files { paths: Vec<std::path::PathBuf> },
    /// The room there is to show it in.
    Fit { width: f64, height: f64 },
    Copy { #[serde(default)] cut: bool },
    Answer { accept: bool, #[serde(default)] text: String },
    Go { url: String },
    Back,
    Forward,
    Reload,
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub enum MouseEvent {
    Down,
    Up,
    Move,
}

#[derive(Deserialize, Debug, Clone, Copy, Default)]
#[serde(rename_all = "camelCase")]
pub enum Button {
    #[default]
    None,
    Left,
    Middle,
    Right,
}

/// An address as typed: "example.com" is a site. Only the web: a file or a
/// `javascript:` address would act with the browser's own rights.
fn address(typed: &str) -> Option<String> {
    let typed = typed.trim();
    let full = if typed.contains("://") || typed.starts_with("javascript:") || typed.starts_with("data:") {
        typed.to_string()
    } else {
        let local = typed.starts_with("localhost") || typed.starts_with("127.") || typed.starts_with("[::1]");
        format!("{}://{typed}", if local { "http" } else { "https" })
    };
    crate::backend::web_url(&full).ok()
}

/// The selected text, but never out of a password field.
/// A moment later, as a "select all" just before goes a longer way round and
/// would otherwise be overtaken.
fn selection(cut: bool) -> String {
    format!(
        "new Promise((done) => setTimeout(() => {{ const e = document.activeElement; let text = ''; \
         try {{ text = e && e.type === 'password' ? '' : e && typeof e.selectionStart === 'number' \
         ? e.value.slice(e.selectionStart, e.selectionEnd) : String(getSelection()); }} catch {{ text = String(getSelection()); }} \
         if ({cut} && text) document.execCommand('delete'); done(text); }}, 60))"
    )
}

/// The focused element, also inside frames of the same site and web components.
const ACTIVE: &str = "let e = document.activeElement; for (;;) { let n = null; \
    try { n = e?.shadowRoot?.activeElement || e?.contentDocument?.activeElement; } catch {} if (!n) break; e = n; }";

/// Is a drop-down or a picker about to open, at a point or by a key? Then keep
/// Chrome's own closed, and say what is in it.
fn drop_down(at: Option<(f64, f64)>, fields: bool) -> String {
    let (find, event) = match at {
        Some((x, y)) => (
            format!(
                "let x = {x}, y = {y}, e = document.elementFromPoint(x, y); for (;;) {{ let n = null; \
                 try {{ if (e?.shadowRoot) n = e.shadowRoot.elementFromPoint(x, y); \
                 else if (e?.contentDocument) {{ const r = e.getBoundingClientRect(); x -= r.left + e.clientLeft; y -= r.top + e.clientTop; \
                 n = e.contentDocument.elementFromPoint(x, y); }} }} catch {{}} if (!n || n === e) break; e = n; }}"
            ),
            "mousedown",
        ),
        None => (ACTIVE.to_string(), "keydown"),
    };
    format!(
        "(() => {{ {find} \
         if ({fields} && e?.tagName === 'INPUT' && {PICKERS}.includes(e.type) && !e.disabled && !e.readOnly) {{ \
         for (const t of ['{event}', 'click']) e.addEventListener(t, (v) => {{ v.preventDefault(); e.focus(); }}, {{ once: true }}); \
         return {{ type: e.type, value: e.value, min: e.min, max: e.max }}; }} \
         const s = e?.closest?.('select'); if (!s || s.disabled || s.multiple || s.size > 1) return null; \
         s.addEventListener('{event}', (v) => {{ v.preventDefault(); s.focus(); }}, {{ once: true }}); \
         const r = s.getBoundingClientRect(); let left = r.left, top = r.top; \
         for (let w = s.ownerDocument.defaultView; w.frameElement; w = w.parent) {{ const f = w.frameElement, q = f.getBoundingClientRect(); \
         left += q.left + f.clientLeft; top += q.top + f.clientTop; }} \
         return {{ x: left, y: top, width: r.width, height: r.height, selected: s.selectedIndex, \
         options: [...s.options].slice(0, 1000).map((o) => ({{ label: o.label.slice(0, 300), disabled: o.disabled || !!o.parentElement.disabled }})) }}; }})()"
    )
}

const PICKERS: &str = "['date', 'time', 'datetime-local', 'month', 'week', 'color']";

fn field(value: &Value) -> Option<View> {
    let s = |k: &str| value[k].as_str().map(|v| v.chars().take(40).collect::<String>());
    Some(View::Field { r#type: s("type")?, value: s("value")?, min: s("min")?, max: s("max")? })
}

/// What a drop-down's own answer would be, or nothing: the page wrote it.
fn choices(value: &Value) -> Option<View> {
    let n = |k: &str| value[k].as_f64();
    let options: Vec<Choice> = serde_json::from_value(value["options"].clone()).ok()?;
    let selected = value["selected"].as_i64()?;
    (!options.is_empty()).then_some(View::Choices { x: n("x")?, y: n("y")?, width: n("width")?, height: n("height")?, selected, options })
}

/// How long a page may wait for an answer. An agent that comes back to it would hang.
const ANSWER_WITHIN: Duration = Duration::from_secs(60);

/// The narrowest a page is made: below this, sites show their phone layout.
const MIN_WIDTH: f64 = 1024.0;

/// The page's size for a panel of this one: its shape, at least [`MIN_WIDTH`] wide.
fn page_size(width: f64, height: f64) -> (f64, f64) {
    let w = width.max(MIN_WIDTH).min(2000.0).round();
    (w, (w * height / width.max(1.0)).clamp(480.0, 1800.0).round())
}

/// The debugger's calls for one thing the person did.
fn calls(input: Input) -> Vec<(&'static str, Value)> {
    let evaluate = |js: &str| vec![("Runtime.evaluate", json!({"expression": js}))];
    match input {
        Input::Mouse { event, x, y, button, buttons, clicks, modifiers } => {
            let kind = match event {
                MouseEvent::Down => "mousePressed",
                MouseEvent::Up => "mouseReleased",
                MouseEvent::Move => "mouseMoved",
            };
            let button = match button {
                Button::None => "none",
                Button::Left => "left",
                Button::Middle => "middle",
                Button::Right => "right",
            };
            let mut calls = vec![];
            if kind == "mousePressed" && button == "left" {
                calls.push(("Runtime.evaluate", json!({"expression": drop_down(Some((x, y)), true), "returnByValue": true})));
            }
            calls.push(("Input.dispatchMouseEvent", json!({"type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": clicks, "modifiers": modifiers})));
            calls
        }
        Input::Wheel { x, y, dx, dy } => vec![("Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy}))],
        Input::Key { down, key, code, key_code, modifiers } => {
            // Alt 1, Ctrl 2, Meta 4, Shift 8. With Ctrl or Meta a key is a command, not text.
            let types = modifiers & 6 == 0;
            let text = match key.as_str() {
                "Enter" if types => "\r".to_string(),
                k if types && k.chars().count() == 1 => k.to_string(),
                _ => String::new(),
            };
            let kind = if !down { "keyUp" } else if text.is_empty() { "rawKeyDown" } else { "keyDown" };
            let mut params = json!({"type": kind, "key": key, "code": code, "windowsVirtualKeyCode": key_code, "modifiers": modifiers});
            if down && !text.is_empty() {
                params["text"] = json!(text);
            }
            // A Mac's editing shortcuts are the app's to carry out, not the page's.
            let command = match (down && modifiers & 6 != 0, key.to_lowercase().as_str()) {
                (true, "a") => Some("selectAll"),
                (true, "z") if modifiers & 8 != 0 => Some("redo"),
                (true, "z") => Some("undo"),
                _ => None,
            };
            if let Some(c) = command {
                params["commands"] = json!([c]);
            }
            let mut calls = vec![];
            if down && types && matches!(key.as_str(), " " | "ArrowDown" | "ArrowUp") {
                calls.push(("Runtime.evaluate", json!({"expression": drop_down(None, key == " "), "returnByValue": true})));
            }
            calls.push(("Input.dispatchKeyEvent", params));
            calls
        }
        Input::Text { text } => vec![("Input.insertText", json!({"text": text}))],
        Input::Paste => vec![],
        Input::Choose { index } => evaluate(&format!(
            "(() => {{ {ACTIVE} if (e?.tagName !== 'SELECT' || e.selectedIndex === {index} || !e.options[{index}] || e.options[{index}].disabled) return; \
             e.selectedIndex = {index}; for (const t of ['input', 'change']) e.dispatchEvent(new Event(t, {{ bubbles: true }})); }})()"
        )),
        // Through the prototype: frameworks watch the property on the element itself.
        Input::Fill { value } => evaluate(&format!(
            "(() => {{ {ACTIVE} if (e?.tagName !== 'INPUT' || !{PICKERS}.includes(e.type)) return; \
             Object.getOwnPropertyDescriptor(e.ownerDocument.defaultView.HTMLInputElement.prototype, 'value').set.call(e, {}); \
             for (const t of ['input', 'change']) e.dispatchEvent(new Event(t, {{ bubbles: true }})); }})()",
            json!(value)
        )),
        Input::Files { .. } | Input::Fit { .. } => vec![],
        Input::Copy { cut } => {
            vec![("Runtime.evaluate", json!({"expression": selection(cut), "returnByValue": true, "awaitPromise": true}))]
        }
        Input::Answer { accept, text } => vec![("Page.handleJavaScriptDialog", json!({"accept": accept, "promptText": text}))],
        Input::Go { url } => address(&url).map(|url| vec![("Page.navigate", json!({"url": url}))]).unwrap_or_default(),
        Input::Back => evaluate("history.back()"),
        Input::Forward => evaluate("history.forward()"),
        Input::Reload => vec![("Page.reload", json!({}))],
    }
}

/// Shows a browser until `inputs` closes. Follows the agent to whichever tab is
/// in front, and waits a little for a browser that is being restarted.
pub async fn watch(workspace_id: &str, name: &str, mut inputs: mpsc::UnboundedReceiver<Input>, show: impl Fn(View) -> bool + Send) {
    let Ok(profile) = profile(workspace_id, name) else { return };
    let mut misses = 0;
    let mut fit = None;
    loop {
        let tab = match port_of(&profile) {
            Some(port) => page(port).await.map(|t| (port, t)),
            None => None,
        };
        let Some((port, tab)) = tab else {
            misses += 1;
            if misses > 6 || inputs.is_closed() {
                show(View::Closed);
                return;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            continue;
        };
        misses = 0;
        let id = tab["id"].as_str().unwrap_or("").to_string();
        let Some(url) = socket(&tab, port) else { return };
        if !watch_tab(&url, &id, port, &mut inputs, &mut fit, &show).await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

fn id_of(call: &Message) -> u64 {
    let Message::Text(t) = call else { return 0 };
    serde_json::from_str::<Value>(t).ok().and_then(|v| v["id"].as_u64()).unwrap_or(0)
}

/// One tab, until it isn't the one in front. False when nobody watches any more.
async fn watch_tab(url: &str, id: &str, port: u16, inputs: &mut mpsc::UnboundedReceiver<Input>, fit: &mut Option<(f64, f64)>, show: &(impl Fn(View) -> bool + Send)) -> bool {
    let Ok(Ok((ws, _))) = tokio::time::timeout(TIMEOUT, tokio_tungstenite::connect_async(url)).await else { return true };
    let (mut write, mut read) = ws.split();
    let mut next = 0u64;
    let mut frame_of = |method: &str, params: Value| {
        next += 1;
        Message::Text(json!({"id": next, "method": method, "params": params}).to_string())
    };
    let cast = json!({"format": "jpeg", "quality": 72, "maxWidth": 1920, "maxHeight": 1400, "everyNthFrame": 1});
    for (method, params) in [("Page.enable", json!({})), ("Page.startScreencast", cast)] {
        if write.send(frame_of(method, params)).await.is_err() {
            return true;
        }
    }
    // Only one without a window: the size of a window is its user's.
    let has_window = !get(port, "/json/version").await.is_some_and(|v| v["User-Agent"].as_str().is_some_and(|a| a.contains("Headless")));
    let mut measuring = 0u64;
    let mut fitted = (0.0, 0.0);
    let mut size = (0.0, 0.0);
    let mut last = tokio::time::Instant::now() - Duration::from_secs(60);
    let mut look = tokio::time::interval(Duration::from_millis(900));
    let mut shown = String::new();
    // Asks for a picture where the video stands still: a window behind others isn't drawn.
    let mut asked = 0u64;
    let mut copying = 0u64;
    let mut opening = 0u64;
    // Files are asked for only right after the person's own click: an agent's
    // click, or one in Chrome's own window, is not for this app to answer.
    let mut clicked: Option<tokio::time::Instant> = None;
    let mut file_input = Value::Null;
    let mut dialog: Option<tokio::time::Instant> = None;
    if !show(View::DialogClosed) {
        return false;
    }
    loop {
        tokio::select! {
            input = inputs.recv() => {
                let Some(input) = input else {
                    let _ = write.send(frame_of("Page.stopScreencast", json!({}))).await;
                    return false;
                };
                if let Input::Fit { width, height } = input {
                    *fit = Some(page_size(width, height));
                    continue;
                }
                if matches!(&input, Input::Mouse { event: MouseEvent::Up, button: Button::Left, .. })
                    || matches!(&input, Input::Key { down: true, key, .. } if key == " " || key == "Enter")
                {
                    let is_on = clicked.replace(tokio::time::Instant::now()).is_some();
                    if !is_on && write.send(frame_of("Page.setInterceptFileChooserDialog", json!({"enabled": true}))).await.is_err() {
                        return true;
                    }
                }
                if let Input::Files { paths } = &input {
                    let node = file_input.take();
                    if paths.is_empty() || node.is_null() {
                        continue;
                    }
                    let call = frame_of("DOM.setFileInputFiles", json!({"files": paths, "backendNodeId": node}));
                    if write.send(call).await.is_err() {
                        return true;
                    }
                    continue;
                }
                let copies = matches!(input, Input::Copy { .. });
                for (i, (method, params)) in calls(input).into_iter().enumerate() {
                    let call = frame_of(method, params);
                    if copies && i == 0 {
                        copying = id_of(&call);
                    } else if method == "Runtime.evaluate" && i == 0 {
                        opening = id_of(&call);
                    }
                    if write.send(call).await.is_err() {
                        return true;
                    }
                }
            }
            message = read.next() => {
                let Some(Ok(message)) = message else { return true };
                let Message::Text(text) = message else { continue };
                let v: Value = serde_json::from_str(&text).unwrap_or_default();
                if v["method"] == "Page.screencastFrame" {
                    let p = &v["params"];
                    let _ = write.send(frame_of("Page.screencastFrameAck", json!({"sessionId": p["sessionId"]}))).await;
                    let n = |k: &str| p["metadata"][k].as_f64().unwrap_or(0.0);
                    size = (n("deviceWidth"), n("deviceHeight"));
                    last = tokio::time::Instant::now();
                    if !show(View::Frame { data: p["data"].as_str().unwrap_or("").into(), width: size.0, height: size.1 }) {
                        return false;
                    }
                } else if measuring != 0 && v["id"] == measuring {
                    measuring = 0;
                    let r = &v["result"];
                    let n = |k: &str| r["bounds"][k].as_f64().unwrap_or(0.0);
                    if let (Some((w, h)), Some(window)) = (*fit, r["windowId"].as_i64()) {
                        // What the window has around the page.
                        let around = |outer: f64, inner: f64| (outer - inner).clamp(0.0, 200.0);
                        let bounds = json!({"width": w + around(n("width"), size.0), "height": h + around(n("height"), size.1)});
                        if write.send(frame_of("Browser.setWindowBounds", json!({"windowId": window, "bounds": bounds}))).await.is_err() {
                            return true;
                        }
                    }
                } else if v["method"] == "Page.javascriptDialogOpening" {
                    let s = |k: &str| v["params"][k].as_str().unwrap_or("").to_string();
                    dialog = Some(tokio::time::Instant::now());
                    if !show(View::Dialog { r#type: s("type"), message: s("message"), value: s("defaultPrompt") }) {
                        return false;
                    }
                } else if v["method"] == "Page.fileChooserOpened" {
                    if clicked.is_some() && file_input.is_null() {
                        file_input = v["params"]["backendNodeId"].clone();
                        if !show(View::ChooseFiles { multiple: v["params"]["mode"] == "selectMultiple" }) {
                            return false;
                        }
                    }
                } else if v["method"] == "Page.javascriptDialogClosed" {
                    dialog = None;
                    if !show(View::DialogClosed) {
                        return false;
                    }
                } else if opening != 0 && v["id"] == opening {
                    opening = 0;
                    let value = &v["result"]["result"]["value"];
                    if let Some(open) = choices(value).or_else(|| field(value)) {
                        if !show(open) {
                            return false;
                        }
                    }
                } else if copying != 0 && v["id"] == copying {
                    copying = 0;
                    let text = v["result"]["result"]["value"].as_str().unwrap_or("");
                    if !text.is_empty() && !show(View::Copied { text: text.into() }) {
                        return false;
                    }
                } else if asked != 0 && v["id"] == asked {
                    asked = 0;
                    if let (Some(data), true) = (v["result"]["data"].as_str(), last.elapsed() > Duration::from_millis(800)) {
                        if !show(View::Frame { data: data.into(), width: size.0, height: size.1 }) {
                            return false;
                        }
                    }
                }
            }
            _ = look.tick() => {
                let Some(front) = page(port).await else { return true };
                if front["id"] != id {
                    return true;
                }
                if clicked.is_some_and(|since| since.elapsed() > Duration::from_secs(3)) {
                    clicked = None;
                    if write.send(frame_of("Page.setInterceptFileChooserDialog", json!({"enabled": false}))).await.is_err() {
                        return true;
                    }
                }
                if dialog.is_some_and(|since| since.elapsed() > ANSWER_WITHIN) {
                    dialog = None;
                    if write.send(frame_of("Page.handleJavaScriptDialog", json!({"accept": false}))).await.is_err() {
                        return true;
                    }
                }
                // Once for each size asked for: an agent may have set its own since.
                if let Some(wanted) = fit.filter(|f| *f != fitted && !has_window && size.0 > 0.0) {
                    fitted = wanted;
                    if size != wanted {
                        let ask = frame_of("Browser.getWindowForTarget", json!({}));
                        measuring = id_of(&ask);
                        if write.send(ask).await.is_err() {
                            return true;
                        }
                    }
                }
                let s = |k: &str| front[k].as_str().unwrap_or("").to_string();
                let now = format!("{}\n{}", s("url"), s("title"));
                if now != shown {
                    shown = now;
                    if !show(View::Page { url: s("url"), title: s("title") }) {
                        return false;
                    }
                }
                if last.elapsed() > Duration::from_millis(2500) && asked == 0 && size.0 > 0.0 {
                    let ask = frame_of("Page.captureScreenshot", json!({"format": "jpeg", "quality": 72, "optimizeForSpeed": true}));
                    asked = id_of(&ask);
                    if write.send(ask).await.is_err() {
                        return true;
                    }
                }
            }
        }
    }
}

/// The name in a frame that says an agent's browser on this machine is "ready".
/// The server only says so; nothing runs until the agent's code first uses it.
pub fn asked_for(frame: &Value) -> Option<String> {
    let b = frame.get("data").filter(|d| d.is_object()).or_else(|| frame.get("payload"))?;
    if frame["type"] != "tool" || b["status"] != "output" || b["toolName"].as_str().is_some_and(|t| t != "browser_init") {
        return None;
    }
    let result = match &b["result"] {
        Value::String(s) => serde_json::from_str(s).ok()?,
        other => other.clone(),
    };
    (result["success"] == true && result["environment"] == "local").then(|| result["name"].as_str().map(String::from))?
}

/// Workspace and name of each browser the app itself started.
static STARTED: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// Close what the app started: without a window, nobody would know it still runs.
/// Its profile stays, and with it any sign-in.
pub async fn close_started() {
    let all = std::mem::take(&mut *STARTED.lock().unwrap_or_else(|e| e.into_inner()));
    let closing = all.iter().map(|(workspace, name)| close(workspace, name));
    let _ = tokio::time::timeout(Duration::from_secs(3), futures_util::future::join_all(closing)).await;
}

/// The Chrome agents use here.
pub fn chrome() -> Option<PathBuf> {
    std::env::var_os("STROBES_CHROME").map(PathBuf::from).filter(|p| p.exists()).or_else(strobes_core::browser::find_chrome)
}

/// Start the workspace's browser of this name as the agent's code would: same
/// profile and port file, so that code goes on in it. One that runs is kept.
/// Returns the name it is listed under.
pub async fn start(workspace_id: &str, name: &str) -> Result<String, String> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    // As strobes_pt names the folder.
    let name: String = name.chars().take(80).map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let name = if name.is_empty() { "default".to_string() } else { name };
    let dir = profile(workspace_id, &name)?;
    let answers = || async {
        match port_of(&dir) {
            Some(port) => page(port).await.is_some(),
            None => false,
        }
    };
    if answers().await {
        return Ok(name);
    }
    let chrome = chrome().ok_or("Install Google Chrome to let agents use a browser on this computer.")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Left by one that was killed; Chrome writes a new one.
    let _ = std::fs::remove_file(dir.join("DevToolsActivePort"));
    let mut cmd = std::process::Command::new(chrome);
    cmd.args(["--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--disable-dev-shm-usage", "--disable-blink-features=AutomationControlled"])
        .arg(format!("--user-data-dir={}", dir.display()))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if crate::session::hides_browser() {
        cmd.arg("--headless=new");
    }
    cmd.arg("about:blank");
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn().map_err(|e| format!("The browser didn't start: {e}"))?;
    std::thread::spawn(move || child.wait());
    STARTED.lock().unwrap_or_else(|e| e.into_inner()).push((workspace_id.to_string(), name.clone()));
    for _ in 0..100 {
        if answers().await {
            return Ok(name);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Err("The browser didn't start.".into())
}

/// Bring its window to the front, when it has one.
pub async fn show(workspace_id: &str, name: &str) -> Result<(), String> {
    call(&tab_socket(workspace_id, name).await?, "Page.bringToFront", json!({})).await.map(|_| ())
}

pub async fn close(workspace_id: &str, name: &str) -> Result<(), String> {
    let gone = || "This browser is closed.".to_string();
    let port = port_of(&profile(workspace_id, name)?).ok_or_else(gone)?;
    let version = get(port, "/json/version").await.ok_or_else(gone)?;
    call(&socket(&version, port).ok_or_else(gone)?, "Browser.close", json!({})).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `cargo test --lib each_browser -- --ignored`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs Chrome, and a process of its own for its folder"]
    async fn each_browser_keeps_its_own_sign_ins() {
        let home = std::env::temp_dir().join(format!("strobes-browsers-{}", uuid::Uuid::new_v4()));
        std::env::set_var("STROBES_AI_HOME", &home);
        // A site that says who is signed in, by cookie.
        let site = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", site.local_addr().unwrap());
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut c, _)) = site.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = c.read(&mut buf).await;
                    let _ = c.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: 2\r\nconnection: close\r\n\r\nhi").await;
                });
            }
        });
        let ws = uuid::Uuid::new_v4().to_string();
        let run = |name: String, js: String| {
            let ws = ws.clone();
            async move {
                let v = call(&tab_socket(&ws, &name).await.unwrap(), "Runtime.evaluate", json!({"expression": js})).await.unwrap();
                v["result"]["value"].as_str().unwrap_or("").to_string()
            }
        };
        let visit = |name: String| {
            let (ws, url) = (ws.clone(), url.clone());
            async move {
                call(&tab_socket(&ws, &name).await.unwrap(), "Page.navigate", json!({"url": url})).await.unwrap();
                tokio::time::sleep(Duration::from_millis(700)).await;
            }
        };
        let a = start(&ws, "Customer A").await.unwrap();
        let b = start(&ws, "Customer B").await.unwrap();
        assert_eq!((a.as_str(), b.as_str()), ("Customer_A", "Customer_B"));
        visit(a.clone()).await;
        visit(b.clone()).await;
        run(a.clone(), "document.cookie = 'user=a; max-age=3600'; document.cookie".into()).await;
        assert_eq!(run(a.clone(), "document.cookie".into()).await, "user=a");
        assert_eq!(run(b.clone(), "document.cookie".into()).await, "");
        assert_eq!(list(&ws).await.len(), 2);
        assert!(saved(&ws).await.is_empty());

        close(&ws, &a).await.unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(saved(&ws).await, [a.clone()]);
        assert_eq!(start(&ws, &a).await.unwrap(), a);
        visit(a.clone()).await;
        assert_eq!(run(a.clone(), "document.cookie".into()).await, "user=a");
        close_started().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(list(&ws).await.is_empty());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn only_the_workspaces_own_browsers() {
        assert!(profile("w", "codemode").is_ok());
        for bad in ["", "..", "../x", "a/b"] {
            assert!(profile("w", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_ready_browser_is_one_to_start() {
        let said = |tool: &str, result: Value| json!({"type": "tool", "data": {"status": "output", "toolName": tool, "result": result}});
        let ready = json!({"success": true, "name": "a-b", "environment": "local", "message": "ready"});
        assert_eq!(asked_for(&said("browser_init", ready.clone())).as_deref(), Some("a-b"));
        assert_eq!(asked_for(&said("browser_init", json!(ready.to_string()))).as_deref(), Some("a-b"));
        // Another tool's output that looks like it, one in the cloud, one that failed.
        assert_eq!(asked_for(&said("execute_code", ready)), None);
        assert_eq!(asked_for(&said("browser_init", json!({"success": true, "name": "x"}))), None);
        assert_eq!(asked_for(&said("browser_init", json!({"success": false, "environment": "local", "name": "x"}))), None);
    }

    #[test]
    fn a_page_takes_the_shape_of_its_panel() {
        assert_eq!(page_size(512.0, 640.0), (1024.0, 1280.0));
        assert_eq!(page_size(1400.0, 900.0), (1400.0, 900.0));
        assert_eq!(page_size(0.0, 0.0), (1024.0, 480.0));
    }

    #[test]
    fn typed_addresses_stay_on_the_web() {
        assert_eq!(address(" example.com/a ").as_deref(), Some("https://example.com/a"));
        assert_eq!(address("localhost:3000").as_deref(), Some("http://localhost:3000/"));
        for bad in ["javascript:alert(1)", "file:///etc/passwd", "chrome://settings", "data:text/html,x", ""] {
            assert!(address(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_window_cannot_name_files() {
        assert!(serde_json::from_value::<Input>(json!({"kind": "files", "paths": ["/etc/passwd"]})).is_err());
        assert!(serde_json::from_value::<Input>(json!({"kind": "fill", "value": "2026-01-02"})).is_ok());
    }

    #[test]
    fn keys_type_unless_they_command() {
        let key = |key: &str, modifiers| calls(Input::Key { down: true, key: key.into(), code: "KeyA".into(), key_code: 65, modifiers }).remove(0).1;
        assert_eq!((&key("a", 0)["text"], &key("a", 0)["type"]), (&json!("a"), &json!("keyDown")));
        assert_eq!((&key("a", 4)["text"], &key("a", 4)["commands"]), (&Value::Null, &json!(["selectAll"])));
        assert_eq!(key("Enter", 0)["text"], "\r");
        assert_eq!(key("ArrowLeft", 0)["type"], "rawKeyDown");
    }

    #[test]
    fn only_this_machines_debugger() {
        let t = |u: &str| json!({"webSocketDebuggerUrl": u});
        assert!(socket(&t("ws://127.0.0.1:9000/devtools/page/1"), 9000).is_some());
        assert!(socket(&t("ws://evil.test/devtools/page/1"), 9000).is_none());
        assert!(socket(&t("ws://127.0.0.1:90001/x"), 9000).is_none());
    }
}
