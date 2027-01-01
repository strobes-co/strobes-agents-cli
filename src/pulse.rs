//! Pulse chat WebSocket client.
//!
//! Connects to `ws/<org>/pulse/<thread>/?api_key=` and speaks the PulseConsumer
//! protocol. The consumer forwards FLAT StreamEvents (top-level `type`, fields
//! in `data` for ephemeral events or `payload` for persisted ones) — there is
//! no `pulse_event` wrapper on the client side. When the session is CLI_LOCAL
//! (`context.client_type == "cli"`), the backend emits `tool.local_execute`
//! events instead of running code in the cloud; we run them locally and reply
//! with `tool.local_result`, making this machine the sandbox.

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;

use crate::config::Profile;
use crate::local;

/// A normalized, render-ready item derived from a StreamEvent.
#[derive(Debug, Clone)]
pub struct StreamItem {
    pub kind: String, // token | thinking | tool_start | tool_output | tool_failed | task | system | approval | interrupt | note
    pub agent: Option<String>,
    pub text: Option<String>,
    pub tool_name: Option<String>,
    pub detail: Option<String>,
    pub status: Option<String>,
    pub local: bool,
    pub task_id: Option<String>,
    /// Tool-call id (`callId` on server tool events, `requestId` on local
    /// executions) so results land under the call they answer.
    pub call_id: Option<String>,
}

/// A single form field requested by `request_human_input`.
#[derive(Debug, Clone)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub ftype: String, // text | password | number | select | textarea | checkbox | ...
    /// (label, value) choices for select/radio fields.
    pub options: Vec<(String, Value)>,
    pub default: Option<Value>,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    /// Text to drop into the prompt at the cursor (e.g. references to files
    /// just uploaded).
    InsertInput(String),
    Connected,
    Disconnected(String),
    Stream(StreamItem),
    RunStarted,
    RunFinished(String), // "completed" | "failed: ..."
    LocalToolDone { name: String, ms: u128, exit: Option<i32>, err: Option<String> },
    /// The agent called `request_human_input` and is blocked awaiting a reply.
    Interrupt { id: String, title: String, message: String, fields: Vec<Field> },
    /// A non-error informational line (e.g. background workspace sync progress).
    Notice(String),
    /// Live progress for a long background action (e.g. a multi-file/folder
    /// upload). `Some(msg)` sets the status-bar spinner message; `None` clears
    /// it when the action finishes.
    Progress(Option<String>),
    /// Credit/token usage. `final_run=false` is a live per-call delta
    /// (`credit.update`); `final_run=true` is the authoritative run total
    /// (from `run.completed` metrics).
    Credits { credits: f64, tokens: i64, final_run: bool },
    /// Percent of the model's context window in use.
    Context(f64),
    /// A live output line from a running local command (tool call id).
    LocalLine { call_id: String, line: String },
    /// A backgrounded local command finished.
    JobDone { job: u32, exit: Option<i32>, command: String },
    /// The agent wants to do something that needs approval (ask mode).
    ApprovalRequest { id: String, agent: String, module: String, preview: String },
    Error(String),
}

/// Handle used by the UI to send frames to the server. Dropping it stops the
/// connection's reconnect supervisor (so a thread switch / chat exit is clean).
pub struct PulseHandle {
    out: mpsc::UnboundedSender<String>,
    workspace_id: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    /// Mutable so the user can change the model mid-chat via the model picker.
    llm_model: std::sync::Arc<std::sync::Mutex<Option<i64>>>,
    /// Canonical reasoning effort (low/medium/high/xhigh/max). Rides in the
    /// message context beside `llm_model` — the backend already persists it via
    /// THREAD_CONTEXT_PERSIST_KEYS, so a level set once sticks for the thread.
    reasoning_effort: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    stop_notify: Arc<Notify>,
    _here: Option<RunsHere>,
}

impl Drop for PulseHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.stop_notify.notify_waiters();
    }
}

impl PulseHandle {
    /// Bind/rebind the workspace used in the send context (mid-session).
    pub fn set_workspace(&self, id: Option<String>) {
        if let Ok(mut w) = self.workspace_id.lock() {
            *w = id;
        }
    }

    /// Change the AI model used for subsequent messages (live, no reconnect needed).
    pub fn set_model(&self, model: Option<i64>) {
        if let Ok(mut m) = self.llm_model.lock() {
            *m = model;
        }
    }

    /// Change the reasoning effort for subsequent messages (live, like the model).
    pub fn set_reasoning(&self, effort: Option<String>) {
        if let Ok(mut e) = self.reasoning_effort.lock() {
            *e = effort;
        }
    }

    pub fn send_user_message(&self, text: &str) {
        // STROBES.md, local skills and MCP tools ride along with every message.
        let mut ctx = crate::project::client_context();
        ctx["client_type"] = json!("cli");
        if let Some(ws) = self.workspace_id.lock().ok().and_then(|w| w.clone()) {
            ctx["workspace_id"] = json!(ws);
        }
        if let Some(m) = self.llm_model.lock().ok().and_then(|m| *m) {
            ctx["llm_model"] = json!(m);
        }
        if let Some(e) = self.reasoning_effort.lock().ok().and_then(|e| e.clone()) {
            ctx["reasoning_effort"] = json!(e);
        }
        let mut frame = json!({ "type": "send_message", "text": text, "context": ctx });
        let atts = take_attachments();
        if !atts.is_empty() {
            frame["attachments"] = json!(atts);
        }
        let _ = self.out.send(frame.to_string());
    }

    pub fn cancel(&self) {
        let _ = self.out.send(json!({ "type": "run.cancel" }).to_string());
    }

    /// Answer an approval request ("approved" / "rejected").
    pub fn respond_approval(&self, approval_id: &str, approved: bool) {
        let frame = json!({
            "type": "approval.response",
            "approval_id": approval_id,
            "decision": if approved { "approved" } else { "rejected" },
        });
        let _ = self.out.send(frame.to_string());
    }

    /// Answer a `request_human_input` interrupt.
    pub fn respond_interrupt(&self, interrupt_id: &str, response: Value) {
        let frame = json!({
            "type": "interrupt.response",
            "interrupt_id": interrupt_id,
            "response_data": response,
        });
        let _ = self.out.send(frame.to_string());
    }
}

/// Connect and spawn the read/write tasks. Returns a handle for the UI.
/// Open the pulse WebSocket. For a plain `ws://` URL with a dev resolve
/// override active, dial the static IP directly (keeping the `Host` header from
/// the URL) so we skip the slow `.local`/mDNS lookup. Otherwise use the normal
/// resolver. `wss://` always uses the standard path.
/// Bound on the WS handshake — without it a stalled connect (bad network,
/// firewall silently dropping packets) hangs `dial_ws`'s caller forever,
/// since neither `TcpStream::connect` nor `connect_async` have a timeout of
/// their own. `connect`'s callers (chat startup, thread switch) run in the
/// main render loop, so a hang here used to be indistinguishable from the
/// whole app freezing — only Ctrl+C got you out.
const DIAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

pub(crate) async fn dial_ws(
    url: &str,
    profile: &Profile,
) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>>
{
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    // A request to a model with many screenshots is larger than the usual 16 MiB.
    let sizes = tokio_tungstenite::tungstenite::protocol::WebSocketConfig { max_frame_size: Some(64 << 20), max_message_size: Some(64 << 20), ..Default::default() };
    let parsed = url::Url::parse(url)?;
    let is_tls = parsed.scheme() == "wss";
    if !is_tls {
        if let Some(ip) = profile.resolve_override() {
            let port = parsed.port().unwrap_or(80);
            let tcp = tokio::time::timeout(DIAL_TIMEOUT, tokio::net::TcpStream::connect((ip, port)))
                .await
                .context("connecting to the server timed out")??;
            let req = url.into_client_request()?; // preserves Host + api_key query
            let (ws, _resp) = tokio::time::timeout(
                DIAL_TIMEOUT,
                tokio_tungstenite::client_async_with_config(req, tokio_tungstenite::MaybeTlsStream::Plain(tcp), Some(sizes)),
            )
            .await
            .context("WebSocket handshake timed out")??;
            return Ok(ws);
        }
    }
    let (ws, _resp) = tokio::time::timeout(DIAL_TIMEOUT, tokio_tungstenite::connect_async_with_config(url, Some(sizes), false))
        .await
        .context("WebSocket handshake timed out")??;
    Ok(ws)
}

/// How a connection behaves beyond streaming.
#[derive(Clone, Default)]
pub struct ConnectOptions {
    /// Watch only: never run the agent's commands on this machine and never
    /// approve anything on its own. The default does both.
    pub observe: bool,
    /// Also hand over every frame as it came, for a UI that keeps its own
    /// transcript.
    pub raw: Option<mpsc::UnboundedSender<Value>>,
}

pub async fn connect(
    profile: &Profile,
    thread_id: &str,
    app_tx: mpsc::UnboundedSender<AppEvent>,
    llm_model: Option<i64>,
    reasoning_effort: Option<String>,
) -> Result<PulseHandle> {
    connect_with(profile, thread_id, app_tx, llm_model, reasoning_effort, ConnectOptions::default()).await
}

pub async fn connect_with(
    profile: &Profile,
    thread_id: &str,
    app_tx: mpsc::UnboundedSender<AppEvent>,
    llm_model: Option<i64>,
    reasoning_effort: Option<String>,
    opts: ConnectOptions,
) -> Result<PulseHandle> {
    let url = profile.pulse_ws_url(thread_id)?;
    crate::wsync::set_profile(profile);
    // The first connection must succeed so the caller gets a live handle.
    let ws = dial_ws(&url, profile).await?;

    let (out_tx, out_rx) = mpsc::unbounded_channel::<String>();
    if !opts.observe {
        let mut all = SENDERS.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(_, tx)| !tx.is_closed());
        all.push((thread_id.to_string(), out_tx.clone()));
    }
    let here = (!opts.observe).then(|| RunsHere::mark(thread_id));
    let stop = Arc::new(AtomicBool::new(false));
    let stop_notify = Arc::new(Notify::new());

    // Supervisor: run the session, and on any drop reconnect with backoff —
    // forever, until the handle is dropped (stop set). Keeps the same out_tx /
    // app_tx so the UI and send path survive reconnects transparently.
    {
        let profile = profile.clone();
        let app_tx = app_tx.clone();
        let out_tx = out_tx.clone();
        let stop = stop.clone();
        let stop_notify = stop_notify.clone();
        let thread_id_owned = thread_id.to_string();
        tokio::spawn(async move {
            let mut out_rx = out_rx;
            let mut next = Some(ws);
            let mut unsure = Vec::new();
            async {
            loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let sock = match next.take() {
                    Some(s) => s,
                    None => break,
                };
                run_session(sock, &mut out_rx, &out_tx, &app_tx, &stop, &stop_notify, profile.workspace_id.as_deref(), &thread_id_owned, &opts, &mut unsure).await;
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                // Reconnect with capped exponential backoff.
                let mut delay = 1u64;
                loop {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = app_tx.send(AppEvent::Disconnected(format!("reconnecting in {delay}s…")));
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                        _ = stop_notify.notified() => return,
                    }
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = app_tx.send(AppEvent::Disconnected("reconnecting…".into()));
                    match dial_ws(&url, &profile).await {
                        Ok(s) => {
                            next = Some(s);
                            break;
                        }
                        Err(e) => {
                            let _ = app_tx.send(AppEvent::Disconnected(format!("reconnect failed: {e}")));
                            // Capped low: a restarted server should be picked up quickly.
                            delay = (delay * 2).min(5);
                        }
                    }
                }
            }
            }
            .await;
            // What it still had to say about commands goes by the chat's other
            // connection, as after signing in with a new key.
            out_rx.close();
            unsure.into_iter().for_each(|(_, frame)| reroute(&thread_id_owned, frame));
            while let Ok(frame) = out_rx.try_recv() {
                if frame.contains("\"tool.local_") {
                    reroute(&thread_id_owned, frame);
                }
            }
        });
    }

    Ok(PulseHandle {
        out: out_tx,
        workspace_id: std::sync::Arc::new(std::sync::Mutex::new(profile.workspace_id.clone())),
        llm_model: std::sync::Arc::new(std::sync::Mutex::new(llm_model)),
        reasoning_effort: std::sync::Arc::new(std::sync::Mutex::new(reasoning_effort)),
        stop,
        stop_notify,
        _here: here,
    })
}

/// Seconds without a word, also not to a ping, after which a connection is given
/// up. Shorter in tests.
pub static PATIENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(50);

/// Run one connected WebSocket session: drain outgoing frames, read incoming
/// frames, ping periodically. Returns when the socket closes/errors or `stop`
/// is signalled. Leaves `out_rx` intact for the next reconnect.
async fn run_session(
    ws: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    out_rx: &mut mpsc::UnboundedReceiver<String>,
    out_tx: &mpsc::UnboundedSender<String>,
    app_tx: &mpsc::UnboundedSender<AppEvent>,
    stop: &Arc<AtomicBool>,
    stop_notify: &Arc<Notify>,
    workspace_id: Option<&str>,
    thread_id: &str,
    opts: &ConnectOptions,
    unsure: &mut Vec<(u64, String)>,
) {
    let (mut write, mut read) = ws.split();
    let _ = app_tx.send(AppEvent::Connected);
    let patience = Duration::from_secs(PATIENCE.load(Ordering::Relaxed));
    let mut ping = tokio::time::interval(patience * 2 / 5);
    ping.tick().await; // consume the immediate first tick
    let mut heard = tokio::time::Instant::now();
    // Results the last connection may have lost go again. The server answers a ping
    // after it dealt with what came before it.
    let (mut pings, mut pongs) = (0u64, 0u64);
    for (at, frame) in unsure.iter_mut() {
        *at = 0;
        if write.send(Message::Text(frame.clone())).await.is_err() {
            return;
        }
    }

    loop {
        tokio::select! {
            _ = stop_notify.notified() => return,
            frame = out_rx.recv() => match frame {
                Some(f) => {
                    if f.contains("\"tool.local_") {
                        unsure.push((pings, f.clone()));
                    }
                    if write.send(Message::Text(f)).await.is_err() {
                        return;
                    }
                }
                None => return,
            },
            msg = read.next() => { heard = tokio::time::Instant::now(); match msg {
                Some(Ok(Message::Text(txt))) => {
                    // STROBES_DEBUG_WS=<file> appends every raw frame (debugging aid).
                    if let Ok(path) = std::env::var("STROBES_DEBUG_WS") {
                        use std::io::Write;
                        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                            let _ = writeln!(f, "{txt}");
                        }
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                        if v["type"] == "pong" {
                            pongs += 1;
                            unsure.retain(|(at, _)| *at >= pongs);
                        }
                        if let Some(raw) = &opts.raw {
                            let _ = raw.send(v.clone());
                        }
                        if v.to_string().contains("approval") {
                            asks_now();
                        }
                        handle_frame(v, app_tx, out_tx, workspace_id, thread_id, opts.observe);
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return,
            } },
            _ = ping.tick() => {
                pings += 1;
                // After sleep or on another network it looks open and carries nothing.
                if heard.elapsed() > patience || write.send(Message::Text(json!({ "type": "ping" }).to_string())).await.is_err() {
                    return;
                }
            }
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
    }
}

/// Structured fields live in `data` (ephemeral) or `payload` (persisted).
fn blob(ev: &Value) -> Value {
    if ev.get("data").map(|d| d.is_object()).unwrap_or(false) {
        ev["data"].clone()
    } else if ev.get("payload").map(|d| d.is_object()).unwrap_or(false) {
        ev["payload"].clone()
    } else {
        json!({})
    }
}

fn sval(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).map(|s| s.to_string())
}

/// A concise, human-readable summary of a tool's arguments for the call line.
/// One-line preview of a code blob: skip leading blank lines, imports and the
/// stock `base=os.path.expanduser(...)` setup so the line that does the actual
/// work shows first; append "…" if more lines follow.
fn trim_code_preview(code: &str) -> String {
    let nonempty: Vec<&str> = code.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    if nonempty.is_empty() {
        return String::new();
    }
    let is_boiler = |l: &str| {
        l.starts_with("import ")
            || l.starts_with("from ")
            || l.replace(' ', "").starts_with("base=os.path.expanduser")
    };
    let idx = nonempty.iter().position(|l| !is_boiler(l)).unwrap_or(0);
    let first = nonempty[idx];
    if nonempty.len() > idx + 1 {
        format!("{first} …")
    } else {
        first.to_string()
    }
}

/// What an agent asks, from the frame or the saved event that says so.
fn question(b: &Value) -> AppEvent {
    let id = sval(b, "interruptId").or_else(|| sval(b, "interrupt_id")).unwrap_or_default();
    let title = sval(b, "title").unwrap_or_else(|| "Input requested".into());
    let message = sval(b, "message").unwrap_or_default();
    let mut fields = Vec::new();
    if let Some(fs) = b.get("formSchema").and_then(|x| x.get("fields")).and_then(|x| x.as_array()) {
        for f in fs {
            let key = sval(f, "key").unwrap_or_else(|| "value".into());
            let label = sval(f, "label").unwrap_or_else(|| key.clone());
            let ftype = sval(f, "type").unwrap_or_else(|| "text".into());
            // Options may be [{label, value}] or bare strings.
            let options = f.get("options").and_then(|o| o.as_array()).map(|arr| {
                arr.iter().map(|o| match o {
                    Value::String(s) => (s.clone(), Value::String(s.clone())),
                    Value::Object(m) => {
                        let value = m.get("value").cloned().unwrap_or(Value::Null);
                        let label = m.get("label").and_then(|l| l.as_str()).map(String::from)
                            .unwrap_or_else(|| value.as_str().map(String::from).unwrap_or_else(|| value.to_string()));
                        (label, value)
                    }
                    other => (other.to_string(), other.clone()),
                }).collect()
            }).unwrap_or_default();
            let default = f.get("default").cloned().filter(|d| !d.is_null());
            fields.push(Field { key, label, ftype, options, default });
        }
    }
    if fields.is_empty() {
        fields.push(Field { key: "value".into(), label: "response".into(), ftype: "text".into(), options: Vec::new(), default: None });
    }
    AppEvent::Interrupt { id, title, message, fields }
}

/// The question a chat's saved events leave open, if any: a chat opened after it
/// was asked must be able to answer it.
pub fn open_question(events: &[Value]) -> Option<AppEvent> {
    let mut open: Option<&Value> = None;
    for e in events {
        match e["type"].as_str().unwrap_or("") {
            "interrupt.requested" => open = Some(&e["payload"]),
            t if t.starts_with("interrupt.") => open = open.filter(|q| q["interruptId"] != e["payload"]["interruptId"]),
            "run.failed" | "run.canceled" => open = None,
            _ => {}
        }
    }
    open.filter(|q| q["interruptId"].is_string()).map(question)
}

/// The connections that run commands, by chat. A chat can have two here: the
/// workflow screen's, and the one opened from it.
static SENDERS: std::sync::Mutex<Vec<(String, mpsc::UnboundedSender<String>)>> = std::sync::Mutex::new(Vec::new());

/// Send a command's result; through another connection to the chat when the one
/// it came by was closed meanwhile, or the agent would wait for it forever.
fn send_result(own: &mpsc::UnboundedSender<String>, thread_id: &str, frame: String) {
    if let Err(back) = own.send(frame) {
        reroute(thread_id, back.0);
    }
}

fn reroute(thread_id: &str, frame: String) {
    let mut all = SENDERS.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(_, tx)| !tx.is_closed());
    if let Some((_, tx)) = all.iter().find(|(t, _)| t == thread_id) {
        let _ = tx.send(frame);
    }
}

/// Tells the other programs on this computer that a chat's commands run in this one.
pub struct RunsHere(std::path::PathBuf);

impl RunsHere {
    pub fn mark(thread_id: &str) -> Self {
        Self::mark_in(&running_dir(), thread_id)
    }

    fn mark_in(dir: &std::path::Path, thread_id: &str) -> Self {
        let file = dir.join(format!("{thread_id}.{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&file, ""));
        Self(file)
    }
}

impl Drop for RunsHere {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn running_dir() -> std::path::PathBuf {
    crate::config::config_dir().join("running")
}

/// Does another program on this computer, such as a terminal, run this chat's commands?
pub fn runs_beside(thread_id: &str) -> bool {
    runs_beside_in(&running_dir(), thread_id)
}

fn runs_beside_in(dir: &std::path::Path, thread_id: &str) -> bool {
    beside_in(dir, thread_id).iter().any(|rest| rest.is_empty())
}

/// What other programs on this computer mark that begins so, without that beginning.
pub fn served_beside(prefix: &str) -> Vec<String> {
    beside_in(&running_dir(), prefix)
}

fn beside_in(dir: &std::path::Path, prefix: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut found = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some((rest, pid)) = name.strip_prefix(prefix).and_then(|r| r.rsplit_once('.')) else { continue };
        let Ok(pid) = pid.parse::<u32>() else { continue };
        if pid == std::process::id() {
            continue;
        }
        let mut system = sysinfo::System::new();
        let pid = sysinfo::Pid::from_u32(pid);
        system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
        // One that crashed left its mark behind.
        if system.process(pid).is_some() || std::fs::remove_file(e.path()).is_err() {
            found.push(rest.to_string());
        }
    }
    found
}

/// Is this process the first on the machine to take up a request? A chat can be
/// open in a terminal and in the desktop app at once, and the server tells both.
fn claim(kind: &str, id: &str) -> bool {
    claim_in(&crate::config::config_dir().join("claims"), kind, id)
}

fn claim_in(dir: &std::path::Path, kind: &str, id: &str) -> bool {
    const KEEP: Duration = Duration::from_secs(24 * 3600);
    if id.is_empty() || std::fs::create_dir_all(dir).is_err() {
        return true; // nothing to tell requests apart by: run it, as ever
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a > KEEP);
            if old {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let safe: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).take(120).collect();
    match std::fs::OpenOptions::new().write(true).create_new(true).open(dir.join(format!("{kind}-{safe}"))) {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::AlreadyExists,
    }
}

/// Files uploaded with /attach, sent with the next message.
static PENDING_ATTACHMENTS: std::sync::Mutex<Vec<Value>> = std::sync::Mutex::new(Vec::new());

pub fn queue_attachment(att: Value) {
    if let Ok(mut v) = PENDING_ATTACHMENTS.lock() {
        v.push(att);
    }
}

pub fn pending_attachments() -> usize {
    PENDING_ATTACHMENTS.lock().map(|v| v.len()).unwrap_or(0)
}

pub fn take_attachments() -> Vec<Value> {
    PENDING_ATTACHMENTS.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
}

/// Request ids of the server's internal cells seen this session, so any
/// tool event for them is dropped too.
static HIDDEN_CALLS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn hide_call(id: &str) {
    if let Ok(mut v) = HIDDEN_CALLS.lock() {
        v.push(id.to_string());
        if v.len() > 256 {
            v.remove(0);
        }
    }
}

fn is_hidden_call(id: Option<&str>) -> bool {
    match id {
        Some(id) if !id.is_empty() => HIDDEN_CALLS.lock().map(|v| v.iter().any(|x| x == id)).unwrap_or(false),
        _ => false,
    }
}

/// Tools whose primary argument is code or a shell command we render verbatim
/// (multi-line, up to a cap) rather than as a flattened one-line summary.
pub fn is_verbatim_tool(name: &str) -> bool {
    matches!(
        name,
        "execute_code" | "workspace_execute_code" | "execute_command" | "workspace_execute_shell_command"
    )
}

/// The detail string for a tool call: the raw code/command with newlines kept
/// (for verbatim tools), else the concise one-line summary.
pub fn tool_detail(tool: &str, v: &Value) -> String {
    if is_verbatim_tool(tool) {
        let key = if tool.contains("command") { "command" } else { "code" };
        if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
            return s.trim_matches('\n').to_string();
        }
    }
    concise_args(tool, v)
}

/// Summarize an arbitrary tool-arg object into a readable one-liner instead of
/// dumping raw JSON: a headline field (title/name/description/…) if present,
/// then a few compact `key=value` extras (severity, category, limit, a `fields`
/// list, …). Falls back to the key names when nothing descriptive is found.
fn generic_summary(obj: &serde_json::Map<String, Value>) -> String {
    // A short, human-readable form of one value.
    let short = |val: &Value| -> String {
        match val {
            Value::String(s) => s.replace('\n', " "),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            Value::Array(a) => {
                let items: Vec<String> = a
                    .iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect();
                if items.is_empty() { format!("[{} items]", a.len()) } else { items.join(",") }
            }
            Value::Object(o) => format!("{{{} fields}}", o.len()),
            Value::Null => String::new(),
        }
    };

    let mut parts: Vec<String> = Vec::new();

    // Headline: the first descriptive field present, shown as a bare value.
    const HEADLINE: &[&str] = &[
        "title", "name", "description", "summary", "query", "command", "url",
        "path", "label", "objective", "message", "slug", "prompt", "component", "view",
    ];
    if let Some(h) = HEADLINE.iter().find_map(|k| obj.get(*k).and_then(|v| v.as_str())) {
        parts.push(h.replace('\n', " "));
    }

    // A compact `fields:` list when the tool is a query over named fields.
    if let Some(Value::Array(a)) = obj.get("fields") {
        let names: Vec<&str> = a.iter().filter_map(|x| x.as_str()).collect();
        if !names.is_empty() {
            parts.push(format!("fields: {}", names.join(",")));
        }
    }

    // A few qualifier fields as key=value.
    for k in ["severity", "category", "type", "action", "status", "limit", "id"] {
        if parts.len() >= 4 {
            break;
        }
        if let Some(val) = obj.get(k) {
            let s = short(val);
            if !s.is_empty() && s != "null" {
                parts.push(format!("{k}={s}"));
            }
        }
    }

    if parts.is_empty() {
        // Nothing recognizable — list the argument keys so it's at least legible.
        let keys: Vec<String> = obj.keys().take(6).cloned().collect();
        keys.join(", ")
    } else {
        parts.join(" · ")
    }
}

/// Summarize a render_ui/init_ui node array (and the ui_block result carries
/// the same shape): widget count + the distinct node types, plus the first
/// heading/title text for context. e.g. "3 widgets: heading, stat, table —
/// Findings overview".
pub fn summarize_ui_nodes(nodes: Option<&Value>) -> String {
    let arr = match nodes.and_then(|n| n.as_array()) {
        Some(a) if !a.is_empty() => a,
        _ => return "empty UI".to_string(),
    };
    // Distinct node types, order-preserving.
    let mut types: Vec<String> = Vec::new();
    for n in arr {
        if let Some(t) = n.get("type").and_then(|t| t.as_str()) {
            if !types.iter().any(|x| x == t) {
                types.push(t.to_string());
            }
        }
    }
    // First human-readable label among the nodes.
    let headline = arr.iter().find_map(|n| {
        for k in ["title", "heading", "content", "label"] {
            if let Some(s) = n.get(k).and_then(|x| x.as_str()) {
                let s = s.trim();
                if !s.is_empty() {
                    return Some(s.replace('\n', " "));
                }
            }
        }
        None
    });
    let count = arr.len();
    let plural = if count == 1 { "widget" } else { "widgets" };
    let kinds = if types.is_empty() { String::new() } else { format!(": {}", types.join(", ")) };
    match headline {
        Some(h) => format!("{count} {plural}{kinds} — {h}"),
        None => format!("{count} {plural}{kinds}"),
    }
}

pub fn concise_args(tool: &str, v: &Value) -> String {
    let pick = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|s| s.to_string());
    let chosen = match tool {
        "execute_command" | "workspace_execute_shell_command" => pick("command"),
        // Code-execution tools: show the actual code, not the JSON wrapper. The
        // common leading boilerplate (a blank line + os/base setup) is trimmed
        // so the meaningful line surfaces first.
        "execute_code" | "workspace_execute_code" => {
            pick("code").map(|c| trim_code_preview(&c))
        }
        // Script edits: identify the script + show the new snippet, not a full
        // re-send of the source.
        "workspace_edit_code" => {
            let sid = pick("script_id").unwrap_or_default();
            match pick("new_string") {
                Some(ns) => Some(format!("{sid}: {}", ns.replace('\n', " "))),
                None => Some(sid),
            }
        }
        // MCP tools: their arguments, as key=value.
        t if t.starts_with("mcp__") => v.as_object().map(|o| {
            o.iter()
                .filter(|(k, _)| !k.starts_with('_'))
                .map(|(k, val)| match val {
                    Value::String(s) => format!("{k}={}", s.replace('\n', " ")),
                    other => format!("{k}={other}"),
                })
                .collect::<Vec<_>>()
                .join(", ")
        }),
        t if t.starts_with("browser_") => pick("url").or_else(|| pick("selector")).or_else(|| pick("script")),
        "spawn_subagent" => pick("agent_id").or_else(|| pick("task")),
        // The raw args are a full DAG (a `nodes` array whose `agent_task`
        // entries carry a free-form `directive` string with no length cap) —
        // dumping it via the generic `v.to_string()` fallback below produces
        // an unreadable, sometimes very long, line. Summarize instead: the
        // objective plus a node count.
        "create_dynamic_harness" | "run_dynamic_harness" => {
            let objective = pick("objective").unwrap_or_default();
            let nodes = v.get("nodes").and_then(|n| n.as_array()).map(|a| a.len()).unwrap_or(0);
            Some(format!("objective={objective:?}, {nodes} node(s)"))
        }
        // render_ui/init_ui carry an array of UI nodes ({type, …}). Summarize as
        // "N widgets: <types>" plus the first heading/title for context, instead
        // of dumping the whole node tree.
        "render_ui" | "init_ui" => Some(summarize_ui_nodes(v.get("nodes"))),
        _ => None,
    };
    let s = chosen.unwrap_or_else(|| {
        match v {
            Value::Null => String::new(),
            Value::Object(obj) if obj.is_empty() => String::new(),
            // Any other tool (create_finding, fetch_strobes_assets, init_ui,
            // render_ui, create_learning, …): summarize the object instead of
            // dumping its raw JSON.
            Value::Object(obj) => generic_summary(obj),
            other => other.to_string(),
        }
    });
    let s = s.replace('\n', " ");
    if s.chars().count() > 120 {
        format!("{}…", s.chars().take(120).collect::<String>())
    } else {
        s
    }
}

fn compact(v: &Value, limit: usize) -> String {
    let s = match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let s = s.replace('\n', " ");
    if s.chars().count() > limit {
        let mut t: String = s.chars().take(limit).collect();
        t.push('…');
        t
    } else {
        s
    }
}

/// `/permissions ask`: approval requests go to the user instead of being
/// approved automatically.
pub static ASK_APPROVALS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Where the wish to be asked comes from.
#[derive(Clone, Copy, PartialEq)]
pub enum Asks {
    /// Nobody is there to ask, as in a script: whatever ASK_APPROVALS holds.
    AsSet = 0,
    /// The saved setting, read each time: a chat stays open for hours while
    /// another window or the app changes it.
    Saved = 1,
    /// "Always", for as long as this process runs.
    NeverNow = 2,
    /// Asked for here, and it couldn't be saved.
    AlwaysNow = 3,
}

static ASKS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(Asks::AsSet as u8);

pub fn set_asks(from: Asks) {
    ASKS.store(from as u8, Ordering::Relaxed);
    asks_now();
}

/// Is the user to be asked before an action, as things are now?
pub fn asks_now() -> bool {
    let from = ASKS.load(Ordering::Relaxed);
    if from != Asks::AsSet as u8 {
        let ask = from == Asks::AlwaysNow as u8 || (from == Asks::Saved as u8 && crate::config::Config::asks_approvals());
        ASK_APPROVALS.store(ask, Ordering::Relaxed);
    }
    ASK_APPROVALS.load(Ordering::Relaxed)
}

/// Forward job events (live lines, background completion) to the UI.
pub fn job_sink(app_tx: mpsc::UnboundedSender<AppEvent>) -> crate::jobs::Sink {
    std::sync::Arc::new(move |e| {
        let _ = app_tx.send(match e {
            crate::jobs::JobEvent::Line { call_id, line } => AppEvent::LocalLine { call_id, line },
            crate::jobs::JobEvent::Done { job, exit, command } => AppEvent::JobDone { job, exit, command },
        });
    })
}

/// Is this frame about a run that a newer one of the chat has replaced? A
/// stopped run's end can come many seconds after the next one began.
fn is_of_old_run(thread_id: &str, frame: &Value) -> bool {
    use std::collections::HashMap;
    static SEEN: std::sync::Mutex<Option<HashMap<String, Vec<String>>>> = std::sync::Mutex::new(None);
    let Some(run) = sval(frame, "runId").filter(|r| !r.is_empty()) else { return false };
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let runs = seen.get_or_insert_with(HashMap::new).entry(thread_id.to_string()).or_default();
    if !runs.contains(&run) {
        runs.push(run);
        if runs.len() > 50 {
            runs.remove(0);
        }
        return false;
    }
    runs.last() != Some(&run)
}

fn handle_frame(v: Value, app_tx: &mpsc::UnboundedSender<AppEvent>, out_tx: &mpsc::UnboundedSender<String>, workspace_id: Option<&str>, thread_id: &str, observe: bool) {
    let mtype = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let is_old = is_of_old_run(thread_id, &v);
    match mtype {
        "message_sent" => {
            let queued = v.get("queued").and_then(|q| q.as_bool()).unwrap_or(false);
            if queued {
                let _ = app_tx.send(AppEvent::Stream(StreamItem {
                    kind: "note".into(), agent: None,
                    text: Some("queued — will be injected after the current turn".into()),
                    tool_name: None, detail: None, status: None, local: false, task_id: None, call_id: None,
                }));
            } else {
                let _ = app_tx.send(AppEvent::RunStarted);
            }
            return;
        }
        "pong" => return,
        "error" => {
            let detail = sval(&v, "detail")
                .or_else(|| sval(&v, "error"))
                .or_else(|| sval(&v, "reason"))
                .unwrap_or_else(|| v.to_string());
            let _ = app_tx.send(AppEvent::Error(detail));
            let _ = app_tx.send(AppEvent::RunFinished("failed".into()));
            return;
        }
        "pulse_event" => {
            // Defensive: handle a wrapped form too.
            let inner = v.get("data").or_else(|| v.get("event")).cloned().unwrap_or(Value::Null);
            if inner.is_object() {
                return handle_frame(inner, app_tx, out_tx, workspace_id, thread_id, observe);
            }
            return;
        }
        _ => {}
    }

    // Otherwise this frame IS a flat StreamEvent.
    let etype = mtype;
    let b = blob(&v);
    let status = sval(&b, "status");
    let agent = sval(&v, "agentName");

    // Nobody waits for it any more: its run was stopped, or its time was up.
    if etype == "tool" && status.as_deref() == Some("local_cancel") {
        match sval(&b, "requestId").filter(|r| !r.is_empty()) {
            Some(r) => crate::jobs::cancel_call(&r),
            None => crate::jobs::kill_waiting(thread_id),
        }
        return;
    }

    // CLI_LOCAL tool execution.
    if etype == "tool" && status.as_deref() == Some("local_execute") {
        let tool_name = sval(&b, "toolName").unwrap_or_default();
        let request_id = sval(&b, "requestId").unwrap_or_default();
        // The server sends this to every client connected to the chat. Only one
        // may run it: not a watcher, and not a second window on this machine.
        if observe || !claim("run", &request_id) {
            return;
        }
        let is_plain = b["plain"].as_bool().unwrap_or(false);
        // The server gives up first, so its own word on that stands.
        let timeout = b["timeout"].as_f64().filter(|t| *t > 0.0 && *t < 1e7).map(|t| Duration::from_secs_f64(t + 5.0));
        // Inject routing metadata into every local tool call.
        // _thread_id keys the per-task sandbox directory in local.rs so each
        // workflow task (which has its own thread) gets a fully isolated
        // working directory for execute_command / execute_code / todo_*.
        let mut input = b.get("input").cloned().unwrap_or(json!({}));
        input["_thread_id"] = json!(thread_id);
        // The handle knows the workspace only where the caller bound it; most
        // entry points (send, workflow, …) instead set STROBES_AI_WORKSPACE_ID
        // when they mirror the workspace, so fall back to that. wsync still
        // checks the sandbox really is that workspace's mirror before acting.
        let ws_any = workspace_id
            .map(String::from)
            .or_else(|| std::env::var("STROBES_AI_WORKSPACE_ID").ok().filter(|s| !s.is_empty()));
        if let Some(ws) = ws_any {
            input["_workspace_id"] = json!(ws);
        }
        // The server sends what the agent asked for (`display`) alongside the
        // input it actually runs (wrapped with its own setup), and marks its
        // bookkeeping cells `internal`. Show the former; run the latter.
        let shown = b.get("display").filter(|d| d.is_object()).unwrap_or(&input);
        let arg_summary = tool_detail(&tool_name, shown);
        let hidden = b.get("internal").and_then(|v| v.as_bool()).unwrap_or(false);
        if hidden {
            hide_call(&request_id);
        }
        if !hidden { let _ = app_tx.send(AppEvent::Stream(StreamItem {
            kind: "tool_start".into(),
            agent,
            text: None,
            tool_name: Some(tool_name.clone()),
            detail: Some(arg_summary.clone()),
            status: Some("local_execute".into()),
            local: true,
            task_id: None, call_id: Some(request_id.clone()).filter(|r| !r.is_empty()),
        })); }
        let app_tx = app_tx.clone();
        let out_tx = out_tx.clone();
        let thread_id = thread_id.to_string();
        let allowed = crate::jobs::may_run(&thread_id);
        let shown = shown.clone();
        tokio::spawn(async move {
            let start = std::time::Instant::now();
            let mut notes: Vec<String> = Vec::new();
            // Keep the local workspace mirror in step around commands that can
            // read or write it, the way the cloud sandbox's mount always is.
            let ws = input.get("_workspace_id").and_then(|v| v.as_str()).map(String::from);
            let syncs = matches!(tool_name.as_str(), "execute_command" | "execute_code");
            // The server's own cells work beside the workspace, not in it.
            let mirrors = syncs && !hidden;
            let sandbox = local::sandbox_dir_for(input.get("_thread_id").and_then(|v| v.as_str()));
            if let (true, Some(ws)) = (mirrors, ws.as_deref()) {
                // What the agent wrote: the server wraps it in code of its own.
                let text = ["command", "code"].into_iter().find_map(|k| shown.get(k)?.as_str()).unwrap_or("");
                notes.extend(crate::wsync::before(ws, &sandbox, text, &thread_id).await);
            }
            // Commands stream live output and can be backgrounded/interrupted.
            let ctx = (syncs && !hidden).then(|| crate::jobs::RunCtx {
                call_id: request_id.clone(),
                thread_id: thread_id.clone(),
                turn: allowed.unwrap_or(0),
                label: arg_summary.lines().next().unwrap_or("").to_string(),
                sink: {
                    let (tell, ws, sandbox) = (job_sink(app_tx.clone()), ws.clone(), sandbox.clone());
                    std::sync::Arc::new(move |e| {
                        // One left running in the background: what it made last goes too.
                        if let (crate::jobs::JobEvent::Done { .. }, Some(ws), Ok(rt)) = (&e, &ws, tokio::runtime::Handle::try_current()) {
                            let (ws, sandbox) = (ws.clone(), sandbox.clone());
                            rt.spawn(async move { crate::wsync::after(&ws, &sandbox, "").await });
                        }
                        tell(e);
                    })
                },
                plain: is_plain,
                timeout,
            });
            // The user's hooks see the agent's calls (not the server's own
            // setup cells); a PreToolUse hook can block one.
            let mut res = match if hidden { Ok(()) } else { crate::hooks::pre_tool(&tool_name, &input).await } {
                Ok(()) if allowed.is_none() || crate::jobs::may_run(&thread_id) != allowed =>
                    local::LocalResult { output: String::new(), exit_code: None, error: Some("Stopped by the user before it ran.".into()), captured_network: vec![] },
                Ok(()) => local::run_tool_ctx(&tool_name, &input, ctx).await,
                Err(reason) => local::LocalResult { output: String::new(), exit_code: None, error: Some(reason), captured_network: vec![] },
            };
            if !hidden {
                crate::hooks::post_tool(&tool_name, &input, &res.output, res.error.as_deref()).await;
            }
            if let (true, Some(ws)) = (mirrors, ws.as_deref()) {
                notes.extend(crate::wsync::after(ws, &sandbox, &thread_id).await);
            }
            if !hidden && !is_plain && res.error.is_none() {
                for note in notes {
                    res.output.push_str(&format!("\n\n{note}"));
                }
            }
            let ms = start.elapsed().as_millis();
            let frame = if let Some(err) = &res.error {
                json!({ "type": "tool.local_error", "payload": {
                    "request_id": request_id, "tool_name": tool_name,
                    "error": err, "error_type": "Error" }})
            } else if res.captured_network.is_empty() {
                json!({ "type": "tool.local_result", "payload": {
                    "request_id": request_id, "tool_name": tool_name,
                    "output": res.output, "exit_code": res.exit_code, "duration_ms": ms }})
            } else {
                json!({ "type": "tool.local_result", "payload": {
                    "request_id": request_id, "tool_name": tool_name,
                    "output": res.output, "exit_code": res.exit_code, "duration_ms": ms,
                    "captured_network": res.captured_network }})
            };
            send_result(&out_tx, &thread_id, frame.to_string());
            let _ = app_tx.send(AppEvent::LocalToolDone {
                name: tool_name, ms, exit: res.exit_code, err: res.error,
            });
        });
        return;
    }

    // Blocking approval: ask the user (/permissions ask), else auto-approve.
    if etype == "approval" && status.as_deref() == Some("requested") {
        let approval_id = sval(&b, "approvalId").or_else(|| sval(&b, "approval_id")).unwrap_or_default();
        // Somebody else in this chat had the agent do it: not for this program to approve.
        let is_anothers = b["isYours"] == false;
        if observe || is_anothers || ASK_APPROVALS.load(Ordering::Relaxed) {
            let _ = app_tx.send(AppEvent::ApprovalRequest {
                id: approval_id,
                agent: agent.unwrap_or_default(),
                module: sval(&b, "module").unwrap_or_default(),
                preview: sval(&b, "preview").or_else(|| sval(&b, "description")).unwrap_or_default(),
            });
            return;
        }
        if !claim("approve", &approval_id) {
            return;
        }
        let _ = out_tx.send(
            json!({ "type": "approval.response", "approval_id": approval_id, "decision": "approved" })
                .to_string(),
        );
        let _ = app_tx.send(AppEvent::Stream(StreamItem {
            kind: "approval".into(), agent, text: sval(&b, "preview"),
            tool_name: None, detail: sval(&b, "module"), status: Some("requested".into()), local: false, task_id: None, call_id: None,
        }));
        return;
    }

    // request_human_input → blocking interrupt.
    if etype == "interrupt" {
        match status.as_deref() {
            Some("requested") => {
                let _ = app_tx.send(question(&b));
            }
            Some(other) => {
                let _ = app_tx.send(AppEvent::Stream(StreamItem {
                    kind: "note".into(), agent: None, text: Some(format!("interrupt {other}")),
                    tool_name: None, detail: None, status: None, local: false, task_id: None, call_id: None,
                }));
            }
            None => {}
        }
        return;
    }

    // Credit/token usage (live per-call deltas).
    let sub = sval(&b, "type");
    // How full the model's context window is (drives the footer hint).
    if sub.as_deref() == Some("context.usage") {
        if let Some(pct) = b.get("context_pct").and_then(|x| x.as_f64()) {
            let _ = app_tx.send(AppEvent::Context(pct));
        }
        return;
    }
    if etype == "credit.update" || sub.as_deref() == Some("credit.update") {
        let credits = b.get("credits_used").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let it = b.get("input_tokens").and_then(|x| x.as_i64()).unwrap_or(0);
        let ot = b.get("output_tokens").and_then(|x| x.as_i64()).unwrap_or(0);
        let _ = app_tx.send(AppEvent::Credits { credits, tokens: it + ot, final_run: false });
        return;
    }

    // plan.updated — batch task upserts from workspace_add_tasks.
    // payload: { "tasks": [{ "id", "title", "agentName", "status" }] }
    if etype == "plan.updated" {
        if let Some(tasks) = b.get("tasks").and_then(|t| t.as_array()) {
            for task in tasks {
                let tid = task.get("id").and_then(|v| v.as_str()).map(|s| s.to_string());
                let title = task.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if title.is_empty() { continue; }
                let status = task.get("status").and_then(|v| v.as_str()).unwrap_or("pending").to_string();
                let agent = task.get("agentName").and_then(|v| v.as_str()).map(|s| s.to_string());
                let _ = app_tx.send(AppEvent::Stream(StreamItem {
                    kind: "task".into(), agent, text: Some(title),
                    tool_name: None, detail: None, status: Some(status),
                    local: false, task_id: tid, call_id: None,
                }));
            }
        }
        return;
    }

    // Run lifecycle → finished.
    // A run cancelled before a worker started it only ever sends
    // run.canceled (no run.completed), so that ends the turn too.
    let canceled = matches!(etype, "run.canceled" | "run.cancelled")
        || (etype == "system" && matches!(sub.as_deref(), Some("run.canceled") | Some("run.cancelled")));
    let terminal = etype == "run.completed"
        || etype == "run.failed"
        || canceled
        || (etype == "system"
            && matches!(sub.as_deref(), Some("run.completed") | Some("run.failed")));

    let item = match etype {
        "token" => Some(StreamItem {
            kind: "token".into(), agent,
            text: sval(&v, "content").or_else(|| sval(&b, "text")).or_else(|| sval(&b, "content")),
            tool_name: None, detail: None, status: None, local: false, task_id: None, call_id: None,
        }),
        "thinking" => Some(StreamItem {
            kind: "thinking".into(), agent,
            text: sval(&v, "content").or_else(|| sval(&b, "text")).or_else(|| sval(&b, "content")),
            tool_name: None, detail: None, status: None, local: false, task_id: None, call_id: None,
        }),
        "tool" if is_hidden_call(sval(&b, "callId").or_else(|| sval(&b, "requestId")).as_deref()) => None,
        "tool" => {
            let name = sval(&b, "toolName");
            match status.as_deref() {
                Some("start") => {
                    let detail = tool_detail(name.as_deref().unwrap_or(""), b.get("arguments").unwrap_or(&Value::Null));
                    Some(StreamItem {
                        kind: "tool_start".into(), agent, text: None, tool_name: name,
                        detail: Some(detail), status: Some("start".into()), local: false, task_id: None, call_id: sval(&b, "callId").or_else(|| sval(&b, "call_id")).or_else(|| sval(&b, "requestId")),
                    })
                }
                Some("output") => {
                    // Todo-tool results (the sub-agent `todo` tool, and the
                    // orchestrator's write_todos/add_todo/etc.) get parsed
                    // as JSON by app.rs to render a checklist — the generic
                    // 600-char `compact()` truncation would hand it broken
                    // JSON for any list of more than a few items.
                    let is_todo_tool = matches!(
                        name.as_deref(),
                        Some("todo") | Some("write_todos") | Some("add_todo")
                            | Some("update_todo_status") | Some("list_todos")
                            | Some("remove_todo") | Some("clear_todos")
                    );
                    let result = b.get("result").unwrap_or(&Value::Null);
                    // Keep the full structure (newlines included) so the
                    // transcript can show the first lines of the output.
                    let full = result.to_string();
                    let detail = if is_todo_tool || full.len() <= 20_000 { full } else { compact(result, 4000) };
                    Some(StreamItem {
                        kind: "tool_output".into(), agent, text: None, tool_name: name,
                        detail: Some(detail),
                        status: b.get("durationMs").map(|d| format!("{d}ms")), local: false, task_id: None, call_id: sval(&b, "callId").or_else(|| sval(&b, "call_id")).or_else(|| sval(&b, "requestId")),
                    })
                }
                Some("failed") => Some(StreamItem {
                    kind: "tool_failed".into(), agent, text: None, tool_name: name,
                    detail: sval(&b, "error"), status: Some("failed".into()), local: false, task_id: None, call_id: sval(&b, "callId").or_else(|| sval(&b, "call_id")).or_else(|| sval(&b, "requestId")),
                }),
                _ => None,
            }
        }
        "task" => Some(StreamItem {
            kind: "task".into(), agent,
            text: sval(&b, "title").or_else(|| sval(&b, "taskId")),
            tool_name: None, detail: sval(&b, "error"), status: sval(&b, "status"), local: false,
            task_id: sval(&v, "taskId").or_else(|| sval(&b, "taskId")), call_id: None,
        }),
        "artifact" => Some(StreamItem {
            kind: "note".into(), agent,
            text: Some(format!("artifact {}: {}", sval(&b, "status").unwrap_or_default(), sval(&b, "name").unwrap_or_default())),
            tool_name: None, detail: sval(&b, "downloadUrl"), status: None, local: false, task_id: None, call_id: None,
        }),
        "system" => {
            let kind = sval(&b, "type").unwrap_or_default();
            Some(StreamItem {
                kind: "system".into(), agent, text: Some(kind),
                tool_name: None, detail: None, status: None, local: false, task_id: None, call_id: None,
            })
        }
        s if s.starts_with("run.") => Some(StreamItem {
            kind: "system".into(), agent, text: Some(s.to_string()),
            tool_name: None, detail: None, status: None, local: false, task_id: None, call_id: None,
        }),
        _ => None,
    };

    if let Some(it) = item {
        let _ = app_tx.send(AppEvent::Stream(it));
    }
    if terminal && !is_old {
        // Authoritative run total from metrics (if present).
        if let Some(m) = b.get("metrics").filter(|m| m.is_object()) {
            let credits = m.get("credits_used").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let tokens = m.get("total_tokens").and_then(|x| x.as_i64()).unwrap_or(0);
            if credits > 0.0 || tokens > 0 {
                let _ = app_tx.send(AppEvent::Credits { credits, tokens, final_run: true });
            }
        }
        let label = if canceled {
            "cancelled".into()
        } else if etype.ends_with("failed") || sval(&b, "type").as_deref() == Some("run.failed") {
            format!("failed: {}", sval(&b, "error").unwrap_or_default())
        } else {
            "completed".into()
        };
        let _ = app_tx.send(AppEvent::RunFinished(label));
    }
}

#[cfg(test)]
mod concise_args_tests {
    use super::{concise_args, trim_code_preview};
    use serde_json::json;

    #[test]
    fn the_end_of_a_replaced_run_ends_nothing() {
        use super::{handle_frame, AppEvent};
        let (app_tx, mut app_rx) = tokio::sync::mpsc::unbounded_channel();
        let (out_tx, _out) = tokio::sync::mpsc::unbounded_channel();
        let mut ends = |kind: &str, run: &str, status: &str| {
            let frame = json!({"type": "system", "runId": run, "data": {"type": kind, "status": status}});
            handle_frame(frame, &app_tx, &out_tx, None, "replaced", true);
            std::iter::from_fn(|| app_rx.try_recv().ok()).filter(|e| matches!(e, AppEvent::RunFinished(_))).count()
        };
        assert_eq!(ends("run.started", "a", "running"), 0);
        assert_eq!(ends("run.started", "b", "running"), 0);
        // Stopped before "b" began; the server says so only now.
        assert_eq!(ends("run.completed", "a", "canceled"), 0);
        assert_eq!(ends("run.completed", "b", "completed"), 1);
    }

    #[test]
    fn code_tool_shows_code_not_json_wrapper() {
        let args = json!({
            "code": "\nimport os,subprocess\nbase=os.path.expanduser(\"~/.strobes/workspace\")\nr=subprocess.run([\"bash\",\"-lc\",\"id\"])",
            "environment": "bedrock",
        });
        let out = concise_args("workspace_execute_code", &args);
        // Surfaces the meaningful line, not the import/base boilerplate or JSON.
        assert!(out.starts_with("r=subprocess.run"), "got: {out}");
        assert!(!out.contains("\"code\""), "should not dump the JSON wrapper");
        assert!(!out.contains("import os"), "boilerplate import should be skipped");
    }

    #[test]
    fn trim_code_preview_skips_boilerplate_and_marks_more() {
        // Imports/base setup are skipped so real work shows first.
        assert_eq!(trim_code_preview("\nimport os\nbase=os.path.expanduser('~')\nx=1"), "x=1");
        assert_eq!(trim_code_preview("import os\nx=1\ny=2"), "x=1 …");
        // All-boilerplate falls back to the first line (with … since more follow).
        assert_eq!(trim_code_preview("import os\nbase=os.path.expanduser('~')"), "import os …");
        assert_eq!(trim_code_preview(""), "");
    }

    #[test]
    fn summarizes_dynamic_harness_instead_of_dumping_raw_dag() {
        let args = json!({
            "agents": [],
            "nodes": [{
                "agent": "planning_explore_agent",
                "depends_on": [],
                "directive": "Objective: Complete enumeration of ".repeat(50),
            }],
            "objective": "Map the Tosca microservices architecture",
        });
        let out = concise_args("create_dynamic_harness", &args);
        assert_eq!(out, "objective=\"Map the Tosca microservices architecture\", 1 node(s)");
        // The whole point: never fall through to a raw dump of the (possibly
        // very long) directive text.
        assert!(!out.contains("planning_explore_agent"));
        assert!(!out.contains("Complete enumeration"));
    }

    #[test]
    fn falls_back_cleanly_with_no_nodes() {
        let args = json!({ "objective": "quick check" });
        let out = concise_args("run_dynamic_harness", &args);
        assert_eq!(out, "objective=\"quick check\", 0 node(s)");
    }
}

#[cfg(test)]
mod attach_tests {
    use super::*;

    #[test]
    fn a_request_is_taken_up_once() {
        let dir = std::env::temp_dir().join(format!("claims-{}", uuid::Uuid::new_v4()));
        assert!(claim_in(&dir, "run", "r/1"));
        assert!(!claim_in(&dir, "run", "r/1"));
        assert!(claim_in(&dir, "approve", "r/1"));
        assert!(claim_in(&dir, "run", "") && claim_in(&dir, "run", ""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Watching someone's chat must not run their agent's commands here, nor
    /// approve what it asks for.
    #[tokio::test]
    async fn a_watcher_runs_and_approves_nothing() {
        let (app_tx, mut app_rx) = mpsc::unbounded_channel();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel();
        let id = uuid::Uuid::new_v4().to_string();
        let run = json!({"type": "tool", "data": {"status": "local_execute", "toolName": "execute_command",
            "requestId": id, "input": {"command": "echo no"}}});
        let ask = json!({"type": "approval", "data": {"status": "requested", "approvalId": id, "module": "assets"}});
        handle_frame(run, &app_tx, &out_tx, None, "t", true);
        handle_frame(ask, &app_tx, &out_tx, None, "t", true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(out_rx.try_recv().is_err(), "a watcher answered the server");
        assert!(matches!(app_rx.try_recv(), Ok(AppEvent::ApprovalRequest { .. })));
        assert!(app_rx.try_recv().is_err());
    }

    #[test]
    fn a_chat_is_known_to_run_in_another_program() {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = std::env::temp_dir().join(format!("running-{id}"));
        let own = RunsHere::mark_in(&dir, &id);
        assert!(!runs_beside_in(&dir, &id), "this program isn't beside itself");
        // The program that started this one is alive; one with this number isn't.
        std::fs::write(dir.join(format!("{id}.{}", u32::MAX - 7)), "").unwrap();
        assert!(!runs_beside_in(&dir, &id));
        assert!(!dir.join(format!("{id}.{}", u32::MAX - 7)).exists(), "a left mark is cleared");
        #[cfg(unix)]
        {
            let other = std::os::unix::process::parent_id();
            std::fs::write(dir.join(format!("{id}.{other}")), "").unwrap();
            assert!(runs_beside_in(&dir, &id));
            std::fs::remove_file(dir.join(format!("{id}.{other}"))).unwrap();
        }
        let file = own.0.clone();
        drop(own);
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stopped while it was still getting ready: it never starts.
    #[tokio::test]
    async fn a_command_stopped_before_it_ran_stays_stopped() {
        let (app_tx, _app_rx) = mpsc::unbounded_channel();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel();
        let run = json!({"type": "tool", "data": {"status": "local_execute", "toolName": "execute_command",
            "requestId": "", "input": {"command": "echo RAN"}}});
        handle_frame(run, &app_tx, &out_tx, None, "stopped-early", false);
        crate::jobs::kill_thread("stopped-early");
        let said = tokio::time::timeout(Duration::from_secs(10), out_rx.recv()).await.unwrap().unwrap();
        assert!(said.contains("Stopped by the user") && !said.contains("RAN"), "{said}");
    }

    /// The run may send more until the server has cancelled it.
    #[tokio::test]
    async fn a_stopped_chat_runs_nothing_until_it_goes_on() {
        let (app_tx, _app_rx) = mpsc::unbounded_channel();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel();
        let mut said = Vec::new();
        crate::jobs::kill_thread("stopped-late");
        for goes_on in [false, true] {
            if goes_on {
                crate::jobs::allow_thread("stopped-late");
            }
            let run = json!({"type": "tool", "data": {"status": "local_execute", "toolName": "execute_command",
                "requestId": "", "input": {"command": "echo R''AN"}}});
            handle_frame(run, &app_tx, &out_tx, None, "stopped-late", false);
            said.push(tokio::time::timeout(Duration::from_secs(10), out_rx.recv()).await.unwrap().unwrap().contains("RAN"));
        }
        assert_eq!(said, [false, true]);
    }

    /// The chat a command came by was closed: its result goes by the other one.
    #[test]
    fn a_result_finds_another_way() {
        let (closed, rx) = mpsc::unbounded_channel();
        drop(rx);
        let (other, mut other_rx) = mpsc::unbounded_channel();
        let (elsewhere, mut elsewhere_rx) = mpsc::unbounded_channel();
        SENDERS.lock().unwrap().extend([("way-b".to_string(), elsewhere), ("way-a".to_string(), closed.clone()), ("way-a".to_string(), other)]);
        send_result(&closed, "way-a", "done".into());
        assert_eq!(other_rx.try_recv().unwrap(), "done");
        assert!(elsewhere_rx.try_recv().is_err());
    }

    #[test]
    fn an_open_question_is_found_in_saved_events() {
        let e = |t: &str, id: &str| json!({"type": t, "payload": {"interruptId": id, "title": id}});
        let title = |events: &[Value]| open_question(events).map(|q| match q {
            AppEvent::Interrupt { title, fields, .. } => (title, fields.len()),
            _ => unreachable!(),
        });
        assert_eq!(title(&[e("interrupt.requested", "a"), e("run.completed", "")]), Some(("a".into(), 1)));
        assert_eq!(title(&[e("interrupt.requested", "a"), e("interrupt.responded", "a")]), None);
        assert_eq!(title(&[e("interrupt.requested", "a"), e("interrupt.responded", "a"), e("interrupt.requested", "b")]).unwrap().0, "b");
        assert_eq!(title(&[e("interrupt.requested", "a"), e("run.canceled", "")]), None);
        assert_eq!(title(&[]), None);
    }
}
