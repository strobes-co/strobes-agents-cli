//! Live connections to tasks.
//!
//! An attached task runs its agent's commands on this machine, so attaching
//! only follows something the person did: starting a task, sending it a message,
//! or "Run here". Just looking at a task reads its saved events instead (see
//! `thread_events`), and never opens a connection.

use crate::browsers;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use strobes_core::api::ApiClient;
use strobes_core::config::Profile;
use strobes_core::pulse::{self, AppEvent, ConnectOptions, PulseHandle};
use strobes_core::{jobs, local, wsync};
use tokio::sync::mpsc;

/// How long a finished task stays attached, for a queued message to start the
/// next run. Kept short: anyone else's later run must not execute here.
const LINGER: Duration = Duration::from_secs(20);
/// After this long without a word, ask the server whether a run is still going:
/// its end may have been said while the connection was down.
const SILENCE: Duration = Duration::from_secs(120);
/// How long a finished task waits here for an answer to its question. Whether
/// it was answered elsewhere can be missed the same way.
const ANSWER: Duration = Duration::from_secs(8 * 3600);
const MAX_LINES: usize = 500;
const MAX_CALLS: usize = 200;

/// What the page hears about an attached task.
#[derive(Clone, Serialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChatEvent {
    /// Text as it is written; the saved version follows in the task's events.
    #[serde(rename_all = "camelCase")]
    Text { thinking: bool, task_id: Option<String>, text: String },
    /// New saved events are there to be read.
    Changed,
    /// What the run waits for before it can go on; empty once it does.
    #[serde(rename_all = "camelCase")]
    Waiting { message: String },
    Connected,
    Reconnecting,
    #[serde(rename_all = "camelCase")]
    Error { message: String },
    #[serde(rename_all = "camelCase")]
    Finished { status: String },
    Detached,
}

/// Something worth a system notification.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    NeedsYou { what: String, approval_id: Option<String> },
    Finished(String),
}

pub trait Sink: Send + Sync + 'static {
    fn event(&self, thread_id: &str, event: ChatEvent);
    fn notice(&self, workspace_id: &str, thread_id: &str, title: &str, notice: Notice);
}

struct Attached {
    /// Tells this connection from a later one to the same task.
    id: u64,
    workspace_id: String,
    title: String,
    /// Requests the agent is waiting on: it goes on here once answered. Handed
    /// on when the task connects anew.
    waiting: Waiting,
    handle: PulseHandle,
}

type Waiting = Arc<Mutex<HashSet<String>>>;

#[derive(Default)]
struct Output {
    order: VecDeque<String>,
    lines: HashMap<String, VecDeque<String>>,
}

impl Output {
    fn push(&mut self, call_id: &str, line: String) {
        if !self.lines.contains_key(call_id) {
            self.order.push_back(call_id.to_string());
            if self.order.len() > MAX_CALLS {
                if let Some(old) = self.order.pop_front() {
                    self.lines.remove(&old);
                }
            }
        }
        let lines = self.lines.entry(call_id.to_string()).or_default();
        lines.push_back(line);
        if lines.len() > MAX_LINES {
            lines.pop_front();
        }
    }
}

/// What an agent had run here, whole: a job keeps only its first line.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Script {
    pub code: String,
    pub language: String,
    /// When it came, in ms since 1970.
    pub at: u64,
}

/// Longer than this, the rest is of no use on a page.
const MAX_SCRIPT: usize = 60_000;

/// The command a frame has this computer run, by its call's id.
fn script(frame: &Value) -> Option<(String, Script)> {
    let frame = if frame["type"] == "pulse_event" { frame.get("data").or_else(|| frame.get("event"))? } else { frame };
    let b = blob(frame);
    if frame["type"] != "tool" || b["status"] != "local_execute" {
        return None;
    }
    // What the agent wrote, where the server wrapped it in code of its own.
    let input = b.get("display").filter(|d| d.is_object()).or_else(|| b.get("input"))?;
    let (text, language) = match (input["command"].as_str(), input["code"].as_str()) {
        (Some(command), _) => (command, "bash"),
        (_, Some(code)) => (code, input["language"].as_str().unwrap_or("python")),
        _ => return None,
    };
    let code = text.trim_matches('\n').trim_end().chars().take(MAX_SCRIPT).collect();
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    Some((b["requestId"].as_str()?.to_string(), Script { code, language: language.to_string(), at }))
}

#[derive(Default)]
struct Scripts {
    order: VecDeque<String>,
    by_call: HashMap<String, Script>,
}

impl Scripts {
    fn keep(&mut self, call_id: String, script: Script) {
        if self.by_call.insert(call_id.clone(), script).is_none() {
            self.order.push_back(call_id);
        }
        // As many as there are jobs to show.
        if self.order.len() > 250 {
            if let Some(old) = self.order.pop_front() {
                self.by_call.remove(&old);
            }
        }
    }
}

pub struct Chats {
    sink: Arc<dyn Sink>,
    attached: Mutex<HashMap<String, Attached>>,
    /// One connection attempt at a time, so a double click can't attach twice.
    connecting: tokio::sync::Mutex<()>,
    next_id: std::sync::atomic::AtomicU64,
    /// Whose each task is that was ever attached, also after it was let go: a
    /// command in the background goes on.
    owners: Mutex<HashMap<String, Profile>>,
    /// A connection begun before a sign-out is not wanted after it.
    signed_out: Mutex<Vec<Profile>>,
    output: Mutex<Output>,
    scripts: Mutex<Scripts>,
    /// `(LINGER, SILENCE)`, shorter in tests.
    pub patience: Mutex<(Duration, Duration)>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What to call the task in a notification.
fn short(title: &str) -> String {
    let line = title.lines().next().unwrap_or("").trim();
    if line.chars().count() > 80 { format!("{}…", line.chars().take(80).collect::<String>()) } else { line.into() }
}

pub struct Target<'a> {
    pub profile: &'a Profile,
    pub workspace_id: &'a str,
    pub thread_id: &'a str,
    pub title: &'a str,
}

impl Chats {
    pub fn new(sink: Arc<dyn Sink>) -> Arc<Self> {
        Arc::new(Self {
            sink,
            attached: Mutex::default(),
            connecting: tokio::sync::Mutex::default(),
            next_id: Default::default(),
            owners: Mutex::default(),
            signed_out: Mutex::default(),
            output: Mutex::default(),
            scripts: Mutex::default(),
            patience: Mutex::new((LINGER, SILENCE)),
        })
    }

    pub fn attached(&self) -> Vec<String> {
        lock(&self.attached).keys().cloned().collect()
    }

    pub fn is_attached(&self, thread_id: &str) -> bool {
        lock(&self.attached).contains_key(thread_id)
    }

    /// Of a task that was connected here at some time.
    pub fn workspace_of(&self, thread_id: &str) -> Option<String> {
        lock(&self.owners).get(thread_id)?.workspace_id.clone()
    }

    /// Do something with the task's connection, when it has one.
    pub fn with<T>(&self, thread_id: &str, f: impl FnOnce(&PulseHandle) -> T) -> Option<T> {
        lock(&self.attached).get(thread_id).map(|a| f(&a.handle))
    }

    pub fn detach(&self, thread_id: &str) {
        if lock(&self.attached).remove(thread_id).is_some() {
            self.sink.event(thread_id, ChatEvent::Detached);
        }
    }

    pub fn detach_all(&self) {
        for t in self.attached() {
            self.detach(&t);
        }
    }

    /// Signed in to the same organization with another key: what is attached
    /// with the last one connects anew, so a command that is running can still
    /// report. The old connection goes when the new one is there.
    pub async fn renew(self: &Arc<Self>, profile: &Profile) {
        let old: Vec<(String, String, String)> = {
            let owners = lock(&self.owners);
            lock(&self.attached)
                .iter()
                .filter(|(t, _)| owners.get(*t).is_some_and(|p| p.same_account(profile) && p.master_key != profile.master_key))
                .map(|(t, a)| (t.clone(), a.workspace_id.clone(), a.title.clone()))
                .collect()
        };
        for (thread, workspace, title) in old {
            let target = Target { profile, workspace_id: &workspace, thread_id: &thread, title: &title };
            if self.attach(target).await.is_err() {
                self.detach(&thread);
            }
        }
    }

    /// Stop everything that organization's tasks do here, and let go of them.
    /// Those of others go on.
    pub fn sign_out(&self, profile: &Profile) {
        lock(&self.signed_out).push(profile.clone());
        let theirs: Vec<String> = lock(&self.owners).iter().filter(|(_, p)| p.same_account(profile)).map(|(t, _)| t.clone()).collect();
        for t in theirs {
            jobs::kill_thread(&t);
            self.detach(&t);
        }
        wsync::forget_profile(profile);
    }

    /// A stopped task is over here: whoever goes on with it, in this window or
    /// in a terminal, attaches anew. Unless somebody already went on with it.
    pub fn let_go(&self, thread_id: &str) {
        if jobs::may_run(thread_id).is_none() {
            self.detach(thread_id);
        }
    }

    /// Stop what the workspace's attached tasks run here. Returns those tasks.
    pub fn stop_here(&self, workspace_id: &str) -> Vec<String> {
        let threads: Vec<String> =
            lock(&self.attached).iter().filter(|(_, a)| a.workspace_id == workspace_id).map(|(t, _)| t.clone()).collect();
        for t in &threads {
            jobs::kill_thread(t);
        }
        threads
    }

    /// Make this machine the one that runs the task's commands.
    pub async fn attach(self: &Arc<Self>, t: Target<'_>) -> anyhow::Result<()> {
        let before = lock(&self.signed_out).len();
        let _one = self.connecting.lock().await;
        let has_this_key = lock(&self.owners).get(t.thread_id).is_some_and(|p| p.master_key == t.profile.master_key);
        if self.is_attached(t.thread_id) && has_this_key {
            return Ok(());
        }
        // Commands run in this workspace's mirror, which wsync keeps in step.
        let mirror: PathBuf = wsync::mirror_dir(t.workspace_id);
        // Agents write there without looking whether it is there.
        std::fs::create_dir_all(mirror.join("docs"))?;
        local::bind_sandbox(t.thread_id, mirror);

        let profile = Profile { workspace_id: Some(t.workspace_id.to_string()), ..t.profile.clone() };
        let (app_tx, app_rx) = mpsc::unbounded_channel();
        let (raw_tx, raw_rx) = mpsc::unbounded_channel();
        pulse::set_asks(pulse::Asks::Saved);
        lock(&self.owners).insert(t.thread_id.to_string(), profile.clone());
        let opts = ConnectOptions { observe: false, raw: Some(raw_tx) };
        let handle = pulse::connect_with(&profile, t.thread_id, app_tx, None, None, opts).await?;
        if lock(&self.signed_out)[before..].iter().any(|p| p.same_account(&profile)) {
            jobs::kill_thread(t.thread_id);
            wsync::forget_profile(&profile);
            anyhow::bail!("you signed out");
        }
        let waiting: Waiting = lock(&self.attached).get(t.thread_id).map(|a| a.waiting.clone()).unwrap_or_default();
        let id = self.next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        lock(&self.attached).insert(t.thread_id.to_string(), Attached { id, workspace_id: t.workspace_id.to_string(), title: t.title.to_string(), waiting: waiting.clone(), handle });
        // Read what is in the workspace now, not when the first command waits for it.
        let (ws, mirror) = (t.workspace_id.to_string(), wsync::mirror_dir(t.workspace_id));
        tokio::spawn(async move { wsync::before(&ws, &mirror, "", "").await });
        let api = ApiClient::new(profile.clone()).ok();
        tokio::spawn(self.clone().forward(id, waiting, api, t.workspace_id.to_string(), t.thread_id.to_string(), short(t.title), app_rx, raw_rx));
        Ok(())
    }

    async fn forward(
        self: Arc<Self>,
        id: u64,
        waiting: Waiting,
        api: Option<ApiClient>,
        workspace_id: String,
        thread_id: String,
        title: String,
        mut app_rx: mpsc::UnboundedReceiver<AppEvent>,
        mut raw_rx: mpsc::UnboundedReceiver<Value>,
    ) {
        let (linger_for, silence) = *lock(&self.patience);
        let mut idle_since: Option<tokio::time::Instant> = None;
        // When the run ended, however often its questions were looked at since.
        let mut over_since: Option<tokio::time::Instant> = None;
        let mut heard = tokio::time::Instant::now();
        loop {
            let linger = async {
                match idle_since {
                    Some(at) => tokio::time::sleep_until(at + linger_for).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                // What a frame says comes before what follows from it: a run that
                // stops to ask would else be told as finished.
                biased;
                frame = raw_rx.recv() => {
                    let Some(frame) = frame else { break };
                    // The keep-alive's answer says nothing about the run.
                    if frame["type"] != "pong" {
                        heard = tokio::time::Instant::now();
                    }
                    if let Some((call, script)) = script(&frame) {
                        lock(&self.scripts).keep(call, script);
                    }
                    if let Some((request, open)) = request_change(&frame) {
                        let mut w = lock(&waiting);
                        if open { w.insert(request); } else { w.remove(&request); }
                    }
                    if let Some(name) = browsers::asked_for(&frame).filter(|_| jobs::may_run(&thread_id).is_some()) {
                        let (sink, thread, workspace) = (self.sink.clone(), thread_id.clone(), workspace_id.clone());
                        tokio::spawn(async move {
                            if let Err(message) = browsers::start(&workspace, &name).await {
                                sink.event(&thread, ChatEvent::Error { message });
                            }
                        });
                    }
                    if is_work(&frame) {
                        idle_since = None;
                        over_since = None;
                    }
                    if let Some(e) = page_event(&frame) {
                        self.sink.event(&thread_id, e);
                    }
                }
                event = app_rx.recv() => {
                    let Some(event) = event else { break };
                    match event {
                        AppEvent::Connected => self.sink.event(&thread_id, ChatEvent::Connected),
                        AppEvent::Disconnected(_) => self.sink.event(&thread_id, ChatEvent::Reconnecting),
                        AppEvent::Error(message) => self.sink.event(&thread_id, ChatEvent::Error { message }),
                        AppEvent::RunStarted => (idle_since, over_since) = (None, None),
                        AppEvent::LocalLine { call_id, line } => lock(&self.output).push(&call_id, line),
                        AppEvent::Interrupt { title: question, .. } =>
                            self.sink.notice(&workspace_id, &thread_id, &title, Notice::NeedsYou { what: question, approval_id: None }),
                        AppEvent::ApprovalRequest { id, preview, .. } =>
                            self.sink.notice(&workspace_id, &thread_id, &title, Notice::NeedsYou { what: preview, approval_id: Some(id).filter(|i| !i.is_empty()) }),
                        AppEvent::RunFinished(status) => {
                            idle_since = Some(tokio::time::Instant::now());
                            over_since = over_since.or(idle_since);
                            if lock(&waiting).is_empty() {
                                self.sink.notice(&workspace_id, &thread_id, &title, Notice::Finished(status.clone()));
                            }
                            self.sink.event(&thread_id, ChatEvent::Finished { status });
                        }
                        _ => {}
                    }
                }
                _ = tokio::time::sleep_until(heard + silence), if idle_since.is_none() => {
                    heard = tokio::time::Instant::now();
                    if !is_busy(&thread_id) && is_over(api.as_ref(), &workspace_id, &thread_id).await {
                        idle_since = Some(tokio::time::Instant::now());
                        over_since = idle_since;
                        self.sink.event(&thread_id, ChatEvent::Changed);
                    }
                }
                _ = linger => {
                    let is_forgotten = over_since.is_some_and(|at| at.elapsed() > ANSWER);
                    if (lock(&waiting).is_empty() || is_forgotten) && !is_busy(&thread_id) {
                        let mut all = lock(&self.attached);
                        if all.get(&thread_id).is_some_and(|a| a.id == id) {
                            all.remove(&thread_id);
                            drop(all);
                            self.sink.event(&thread_id, ChatEvent::Detached);
                        }
                        break;
                    }
                    // Look again: an answer given elsewhere settles it without a run here.
                    idle_since = Some(tokio::time::Instant::now());
                }
            }
        }
    }

    /// What a command is, whole.
    pub fn job_script(&self, job_id: u32) -> Option<Script> {
        let job = jobs::list().into_iter().find(|j| j.id == job_id)?;
        lock(&self.scripts).by_call.get(&job.call_id).cloned()
    }

    /// A command's latest output lines.
    pub fn job_output(&self, job_id: u32) -> Vec<String> {
        let logged = jobs::tail(job_id, MAX_LINES);
        if !logged.is_empty() {
            return logged;
        }
        let Some(job) = jobs::list().into_iter().find(|j| j.id == job_id) else { return Vec::new() };
        lock(&self.output).lines.get(&job.call_id).map(|l| l.iter().cloned().collect()).unwrap_or_default()
    }
}

/// Is a command of this task running here that its agent waits for?
fn is_busy(thread_id: &str) -> bool {
    jobs::list().iter().any(|j| j.running() && !j.background && j.thread_id == thread_id)
}

/// Does the server say none of the task's runs is going? Not knowing is no.
pub(crate) async fn is_over(api: Option<&ApiClient>, workspace_id: &str, thread_id: &str) -> bool {
    let Some(api) = api else { return false };
    let path = format!("/cli/runs/?active=true&limit=200&workspace_id={workspace_id}");
    let asked = tokio::time::timeout(Duration::from_secs(15), api.cli_json("GET", &path, None)).await;
    let Ok(Ok(list)) = asked else { return false };
    // A full page may have left it out.
    list["runs"].as_array().is_some_and(|runs| runs.len() < 200 && !runs.iter().any(|r| r["thread_id"] == thread_id))
}

fn blob(frame: &Value) -> &Value {
    frame.get("data").filter(|d| d.is_object()).or_else(|| frame.get("payload")).unwrap_or(&Value::Null)
}

/// `(request id, still open)` when a frame opens or settles a question or approval.
fn request_change(frame: &Value) -> Option<(String, bool)> {
    let kind = frame.get("type")?.as_str()?.split('.').next()?;
    if !matches!(kind, "interrupt" | "approval") {
        return None;
    }
    let b = blob(frame);
    let id = b.get("interruptId").or_else(|| b.get("approvalId"))?.as_str()?.to_string();
    Some((id, b.get("status")?.as_str()? == "requested"))
}

/// Does this frame mean a run is going? A run can open with a long command and
/// say nothing for minutes, so text alone doesn't tell.
fn is_work(frame: &Value) -> bool {
    let b = blob(frame);
    match frame.get("type").and_then(|t| t.as_str()).unwrap_or("") {
        "token" | "thinking" | "tool" => true,
        "task" => matches!(b["status"].as_str(), Some("started" | "running")),
        "run.started" | "run.created" => true,
        "system" => b["type"] == "run.started",
        _ => false,
    }
}

/// What the page needs from a frame. The saved events carry the content, so
/// most frames only say there is something new to read.
fn page_event(frame: &Value) -> Option<ChatEvent> {
    let kind = frame.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let b = blob(frame);
    let s = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
    match kind {
        "token" | "thinking" => {
            let text = s(frame, "content").or_else(|| s(b, "text")).filter(|t| !t.is_empty());
            // A finished block of thinking comes whole, and is already saved.
            if s(b, "status").as_deref() == Some("completed") {
                return Some(ChatEvent::Changed);
            }
            Some(ChatEvent::Text {
                thinking: kind == "thinking",
                task_id: s(frame, "taskId").or_else(|| s(b, "taskId")).filter(|t| t != "supervisor"),
                text: text?,
            })
        }
        "pong" | "credit.update" | "error" => None,
        // The command as it runs here is in the Commands list.
        "tool" if s(b, "status").as_deref() == Some("local_execute") => None,
        "system" if matches!(s(b, "type").as_deref(), Some("credit.update" | "context.usage")) => None,
        "system" if b["type"] == "model.waiting" => Some(ChatEvent::Waiting { message: s(b, "message")? }),
        "system" if b["type"] == "model.ready" => Some(ChatEvent::Waiting { message: String::new() }),
        _ => Some(ChatEvent::Changed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_command_is_kept_whole_as_the_agent_wrote_it() {
        let frame = |input: Value| json!({"type": "tool", "data": {"status": "local_execute", "requestId": "r", "toolName": "execute_code", "input": {"code": "wrapped"}, "display": input}});
        let of = |f: &Value| script(f).map(|(id, s)| (id, s.code, s.language));
        assert_eq!(of(&frame(json!({"code": "\nimport os\n# Look\nls()\n\n"}))), Some(("r".into(), "import os\n# Look\nls()".into(), "python".into())));
        assert_eq!(of(&frame(json!({"command": "ls"}))).unwrap().2, "bash");
        assert_eq!(of(&json!({"type": "pulse_event", "data": frame(json!({"command": "ls"}))})).unwrap().1, "ls");
        assert_eq!(of(&json!({"type": "tool", "data": {"status": "output", "requestId": "r"}})), None);
        let mut all = Scripts::default();
        for n in 0..300 {
            all.keep(n.to_string(), Script { code: String::new(), language: String::new(), at: 0 });
        }
        assert_eq!((all.by_call.len(), all.by_call.contains_key("299"), all.by_call.contains_key("0")), (250, true, false));
    }

    #[test]
    fn frames_become_page_events() {
        let token = json!({"type": "token", "content": "Hi", "taskId": null, "data": null});
        assert_eq!(page_event(&token), Some(ChatEvent::Text { thinking: false, task_id: None, text: "Hi".into() }));
        let local = json!({"type": "tool", "data": {"status": "local_execute", "internal": true}});
        assert_eq!(page_event(&local), None);
        let waits = json!({"type": "system", "data": {"type": "model.waiting", "message": "Start it"}});
        assert_eq!(page_event(&waits), Some(ChatEvent::Waiting { message: "Start it".into() }));
        assert_eq!(page_event(&json!({"type": "tool", "data": {"status": "output"}})), Some(ChatEvent::Changed));
    }

    #[test]
    fn a_silent_command_is_work_and_the_end_of_a_run_is_not() {
        for going in [json!({"type": "tool", "data": {"status": "local_execute"}}), json!({"type": "system", "data": {"type": "run.started"}}), json!({"type": "task", "data": {"status": "started"}})] {
            assert!(is_work(&going), "{going}");
        }
        for over in [json!({"type": "task", "data": {"status": "completed"}}), json!({"type": "run.completed", "payload": {}}), json!({"type": "system", "data": {"type": "run.completed"}}), json!({"type": "pong"})] {
            assert!(!is_work(&over), "{over}");
        }
    }

    #[test]
    fn requests_open_and_settle() {
        let f = |status: &str| json!({"type": "interrupt", "data": {"status": status, "interruptId": "i"}});
        assert_eq!(request_change(&f("requested")), Some(("i".into(), true)));
        assert_eq!(request_change(&f("responded")), Some(("i".into(), false)));
        assert_eq!(request_change(&json!({"type": "tool", "data": {}})), None);
    }

    #[test]
    fn output_is_bounded() {
        let mut o = Output::default();
        for i in 0..MAX_LINES + 10 {
            o.push("a", i.to_string());
        }
        assert_eq!(o.lines["a"].len(), MAX_LINES);
        assert_eq!(o.lines["a"].front().unwrap(), "10");
        for i in 0..MAX_CALLS {
            o.push(&format!("c{i}"), "x".into());
        }
        assert!(!o.lines.contains_key("a"));
    }
}
