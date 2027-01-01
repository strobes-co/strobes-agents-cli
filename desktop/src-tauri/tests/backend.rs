//! The app's backend against a stand-in Strobes server: real HTTP, real
//! WebSocket, real commands in a temporary folder.

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;
use strobes_core::config::Profile;
use strobes_desktop::backend::Backend;
use strobes_desktop::chats::{ChatEvent, Notice, Sink};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;

#[derive(Default)]
struct Server {
    /// `METHOD path` of every request, in order.
    requests: Mutex<Vec<String>>,
    /// Frames clients sent.
    frames: Mutex<Vec<Value>>,
    /// Frames sent to a client as soon as it connects.
    on_connect: Mutex<Vec<Value>>,
    approvals: Mutex<Vec<Value>>,
    runs: Mutex<Vec<Value>>,
    events: Mutex<Vec<Value>>,
    new_thread: String,
    /// Hang up on the first client right after greeting it.
    drops_first: std::sync::atomic::AtomicBool,
    /// Runs whose cancelling is refused.
    refuses: Mutex<Vec<String>>,
    /// Names of the files put in the workspace.
    files: Mutex<Vec<String>>,
    /// How many times the approvals can't be read.
    hiccups: Mutex<u32>,
    /// Milliseconds the list of runs takes.
    slow_runs: Mutex<u64>,
    /// What runs here, as the server says; none on one before that.
    local_work: Mutex<Option<Value>>,
    /// What starting a workflow answers.
    workflow: Mutex<Value>,
    /// Bodies sent with requests that have one.
    bodies: Mutex<Vec<(String, Value)>>,
    /// The opening request of each connection.
    connects: Mutex<Vec<String>>,
}

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl Server {
    async fn start(self) -> (Arc<Self>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = Arc::new(self);
        let s = server.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(s.clone().serve(stream));
            }
        });
        (server, base)
    }

    async fn serve(self: Arc<Self>, mut stream: TcpStream) {
        let mut head = [0u8; 4096];
        let n = stream.peek(&mut head).await.unwrap_or(0);
        if String::from_utf8_lossy(&head[..n]).to_lowercase().contains("upgrade: websocket") {
            self.connects.lock().unwrap().push(String::from_utf8_lossy(&head[..n]).into_owned());
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let first: Vec<Value> = self.on_connect.lock().unwrap().clone();
            for frame in first {
                ws.send(Message::Text(frame.to_string())).await.unwrap();
            }
            if self.drops_first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                self.on_connect.lock().unwrap().clear();
                let _ = ws.close(None).await;
                return;
            }
            while let Some(Ok(Message::Text(t))) = ws.next().await {
                let frame: Value = serde_json::from_str(&t).unwrap();
                if frame["type"] == "approval.response" {
                    self.approvals.lock().unwrap().retain(|a| a["id"] != frame["approval_id"]);
                }
                self.frames.lock().unwrap().push(frame);
            }
            return;
        }
        // One request per connection, headers and body in one read.
        let mut buf = vec![0u8; 65536];
        let n = stream.read(&mut buf).await.unwrap_or(0);
        let line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string();
        let mut parts = line.split(' ');
        let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        self.requests.lock().unwrap().push(format!("{method} {path}"));
        let is_old = path.contains("/local-work/") && self.local_work.lock().unwrap().is_none();
        if let Some(Ok(sent)) = String::from_utf8_lossy(&buf[..n]).split_once("\r\n\r\n").map(|(_, b)| serde_json::from_str(b)) {
            self.bodies.lock().unwrap().push((path.to_string(), sent));
        }
        let body = if path.contains("/threads/create/") {
            json!({"id": self.new_thread})
        } else if path.contains("/local-work/") {
            json!(*self.local_work.lock().unwrap())
        } else if path.ends_with("/workflow/") {
            self.workflow.lock().unwrap().clone()
        } else if path.contains("/approvals/") {
            json!(*self.approvals.lock().unwrap())
        } else if path.contains("/files/?") {
            let there: Vec<Value> = self.files.lock().unwrap().iter().map(|n| json!({"name": n})).collect();
            tokio::time::sleep(Duration::from_millis(100)).await;
            json!(there)
        } else if let Some(name) = path.split("/upload/?path=uploads%2F").nth(1) {
            self.files.lock().unwrap().push(name.into());
            json!({})
        } else if path.contains("/runs/?") {
            let ms = *self.slow_runs.lock().unwrap();
            tokio::time::sleep(Duration::from_millis(ms)).await;
            json!({"runs": *self.runs.lock().unwrap()})
        } else if path.contains("/events/") {
            let after: i64 = path.split("after_seq=").nth(1).and_then(|s| s.split('&').next()).unwrap().parse().unwrap();
            let all = self.events.lock().unwrap();
            json!(all.iter().filter(|e| e["seq"].as_i64().unwrap() > after).take(1000).collect::<Vec<_>>())
        } else {
            json!([])
        }
        .to_string();
        let hiccup = path.contains("/approvals/") && {
            let mut left = self.hiccups.lock().unwrap();
            let is_one = *left > 0;
            *left = left.saturating_sub(1);
            is_one
        };
        let status = if is_old { "404 Not Found" } else if hiccup { "503 Service Unavailable" } else if path.contains("/cancel/") && self.refuses.lock().unwrap().iter().any(|r| path.contains(r)) { "409 Conflict" } else { "200 OK" };
        let _ = stream
            .write_all(format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes())
            .await;
    }

    fn sent(&self, kind: &str) -> Vec<Value> {
        self.frames.lock().unwrap().iter().filter(|f| f["type"] == kind).cloned().collect()
    }
}

#[derive(Default)]
struct Log {
    events: Mutex<Vec<ChatEvent>>,
    notices: Mutex<Vec<Notice>>,
}

impl Sink for Log {
    fn event(&self, _: &str, event: ChatEvent) {
        self.events.lock().unwrap().push(event);
    }
    fn notice(&self, _: &str, _: &str, _: &str, notice: Notice) {
        self.notices.lock().unwrap().push(notice);
    }
}

/// All tests share one throwaway home, set before anything reads it.
fn home() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!("strobes-desktop-test-{}", std::process::id()));
        std::env::set_var("STROBES_AI_HOME", &dir);
    });
}

fn backend(base: &str) -> (Backend, Arc<Log>) {
    home();
    let log = Arc::new(Log::default());
    let profile = Profile { base_url: base.into(), org_id: "org".into(), master_key: "k".into(), ..Default::default() };
    (Backend::with_profile(log.clone(), "test".into(), profile), log)
}

async fn until(what: &str, check: impl Fn() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never happened: {what}");
}

fn local(command: &str) -> Value {
    json!({"type": "tool", "data": {"status": "local_execute", "toolName": "execute_command",
        "requestId": id(), "input": {"command": command}}})
}

#[tokio::test]
async fn a_task_has_a_page_on_the_web() {
    let (app, _) = backend("https://a.strobes.co/api");
    let thread = id();
    assert_eq!(app.task_url(&thread).unwrap(), format!("https://a.strobes.co/organizations/org/apps/ctem/ai/chat/{thread}"));
    assert!(app.task_url("../x").is_err());
}

#[tokio::test]
async fn a_started_task_runs_here_in_its_workspace() {
    let (thread, ws) = (id(), id());
    let server = Server {
        new_thread: thread.clone(),
        on_connect: Mutex::new(vec![
            json!({"type": "token", "content": "Hello"}),
            local("pwd; echo RAN > made-here.txt"),
        ]),
        ..Default::default()
    };
    let (server, base) = server.start().await;
    let (app, log) = backend(&base);

    let started = app.start_task(&ws, "Look around\nplease", Some(46), Some("high".into())).await.unwrap();
    assert_eq!(started, thread);
    until("the result came back", || !server.sent("tool.local_result").is_empty()).await;

    let message = &server.sent("send_message")[0];
    assert_eq!(message["text"], "Look around\nplease");
    assert_eq!(message["context"]["workspace_id"], ws);
    assert_eq!(message["context"]["llm_model"], 46);
    assert_eq!(message["context"]["reasoning_effort"], "high");

    let folder = strobes_desktop::backend::workspace_folder(&ws).unwrap();
    let output = server.sent("tool.local_result")[0]["payload"]["output"].as_str().unwrap().to_string();
    assert!(output.contains(&ws), "ran in {output}");
    assert_eq!(std::fs::read_to_string(folder.join("made-here.txt")).unwrap().trim(), "RAN");

    let jobs = json!(app.jobs());
    let job = jobs.as_array().unwrap().iter().find(|j| j["threadId"] == thread).expect("listed");
    assert_eq!((&job["running"], &job["exit"]), (&json!(false), &json!(0)));
    let shown = app.chats.job_output(job["id"].as_u64().unwrap() as u32);
    assert!(shown.iter().any(|l| l.contains(&ws)), "{shown:?}");
    let hello = ChatEvent::Text { thinking: false, task_id: None, text: "Hello".into() };
    assert!(log.events.lock().unwrap().contains(&hello));
}

/// Its tasks are begun by the server; their commands run here, and stopping one
/// is not undone by its workflow.
#[tokio::test]
async fn a_workflow_runs_here_after_the_setup() {
    let (setup, task, ws, run) = (id(), id(), id(), id());
    let server = Server {
        local_work: Mutex::new(Some(json!({"workflows": 0, "threads": []}))),
        workflow: Mutex::new(json!({"workflowId": "f", "status": "pending", "setupThreadId": setup, "setupStatus": "idle"})),
        ..Default::default()
    };
    let (server, base) = server.start().await;
    let (app, _) = backend(&base);
    app.start_workflow(&ws, "web-app-pentest-fast", "Web App Pentest", &json!({"target": "https://a.example.com"})).await.unwrap();
    let sent = server.bodies.lock().unwrap().clone();
    let (_, started) = sent.iter().find(|(p, _)| p.ends_with("/workflow/")).expect("started");
    assert_eq!((&started["template_slug"], &started["variables"]["target"]), (&json!("web-app-pentest-fast"), &json!("https://a.example.com")));
    assert!(uuid::Uuid::parse_str(started["device"].as_str().unwrap()).is_ok(), "says which computer");
    until("the setup was begun", || !server.sent("send_message").is_empty()).await;
    assert!(server.sent("send_message")[0]["text"].as_str().unwrap().contains("https://a.example.com"));
    assert!(app.chats.is_attached(&setup));

    // The setup is done, and the server begins the first task.
    server.on_connect.lock().unwrap().push(local("echo HERE"));
    *server.local_work.lock().unwrap() = Some(json!({"workflows": 1, "threads": [{"thread_id": task, "run_id": run, "workspace_id": ws, "title": "Task: Recon"}]}));
    let mut seen = Default::default();
    strobes_desktop::follow::look(&app, &mut seen).await;
    assert!(app.chats.is_attached(&task) && app.is_busy());
    until("its command ran here", || !server.sent("tool.local_result").is_empty()).await;
    app.stop_task(&ws, &task).await.unwrap();
    strobes_desktop::follow::look(&app, &mut seen).await;
    assert!(!app.chats.is_attached(&task), "a stopped task stays stopped");
    // Tried again by the workflow: another run.
    server.local_work.lock().unwrap().as_mut().unwrap()["threads"][0]["run_id"] = json!(id());
    strobes_desktop::follow::look(&app, &mut seen).await;
    assert!(app.chats.is_attached(&task));
    // Between tasks it still goes on.
    app.chats.detach_all();
    assert!(app.is_busy());
    // Closing the app says so, and nothing says the opposite after it.
    app.leave().await;
    strobes_desktop::follow::look(&app, &mut seen).await;
    let (_, last) = server.bodies.lock().unwrap().last().unwrap().clone();
    assert_eq!((&last["leaving"], &last["except"]), (&json!(true), &json!([])));
}

/// A run can end without a word: its worker was. Its command must not go on beside
/// the next try.
#[tokio::test]
async fn a_command_of_a_run_that_is_over_ends() {
    let (task, ws) = (id(), id());
    let marker = std::env::temp_dir().join(format!("must-not-exist-{}", id()));
    let server = Server {
        on_connect: Mutex::new(vec![local(&format!("echo up; sleep 4; touch {}", marker.display()))]),
        local_work: Mutex::new(Some(json!({"workflows": 1, "threads": [{"thread_id": task, "run_id": id(), "workspace_id": ws, "title": "Task: Recon"}]}))),
        ..Default::default()
    };
    let (server, base) = server.start().await;
    let (app, _) = backend(&base);
    let mut seen = Default::default();
    strobes_desktop::follow::look(&app, &mut seen).await;
    let goes = || strobes_core::jobs::list().iter().any(|j| j.thread_id == task && j.running());
    until("its command runs", goes).await;
    *server.local_work.lock().unwrap() = Some(json!({"workflows": 1, "threads": []}));
    // Not named any more, but the run goes on, as the setup's does at its end.
    server.runs.lock().unwrap().push(json!({"thread_id": task}));
    for _ in 0..4 {
        strobes_desktop::follow::look(&app, &mut seen).await;
    }
    assert!(goes());
    server.runs.lock().unwrap().clear();
    *server.local_work.lock().unwrap() = Some(json!({"workflows": 1, "threads": [{"thread_id": task, "run_id": id(), "workspace_id": ws, "title": "Task: Recon"}]}));
    strobes_desktop::follow::look(&app, &mut seen).await;
    *server.local_work.lock().unwrap() = Some(json!({"workflows": 1, "threads": []}));
    for _ in 0..3 {
        assert!(goes());
        strobes_desktop::follow::look(&app, &mut seen).await;
    }
    until("it was ended", || !goes()).await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(!marker.exists());
}

/// Never in the cloud instead, without a word.
#[tokio::test]
async fn a_server_without_local_workflows_starts_none() {
    let (server, base) = Server::default().start().await;
    let (app, _) = backend(&base);
    let why = app.start_workflow(&id(), "x", "X", &json!({})).await.unwrap_err();
    assert!(why.contains("needs an update"), "{why}");
    assert!(!server.requests.lock().unwrap().iter().any(|r| r.ends_with("/workflow/")));
}

/// Looking at a task, and deciding something for it, must leave its commands
/// to whoever started it: it can be a teammate's.
#[tokio::test]
async fn deciding_for_someone_elses_task_runs_nothing_here() {
    let (thread, ws, mine, other) = (id(), id(), id(), id());
    let marker = std::env::temp_dir().join(format!("must-not-exist-{}", id()));
    let server = Server {
        on_connect: Mutex::new(vec![
            local(&format!("touch {}", marker.display())),
            json!({"type": "approval", "data": {"status": "requested", "approvalId": other}}),
        ]),
        approvals: Mutex::new(vec![json!({"id": mine}), json!({"id": other})]),
        ..Default::default()
    };
    let (server, base) = server.start().await;
    let (app, _) = backend(&base);

    app.thread_events(&thread, 0).await.unwrap();
    assert!(server.frames.lock().unwrap().is_empty(), "reading opened a connection");

    app.decide_approval(&ws, &thread, &mine, true).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let sent = server.sent("approval.response");
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!((&sent[0]["approval_id"], &sent[0]["decision"]), (&json!(mine), &json!("approved")));
    assert!(server.sent("tool.local_result").is_empty() && !marker.exists(), "it ran a command");
    assert!(app.chats.attached().is_empty());
}

#[tokio::test]
async fn stopping_a_task_leaves_the_others() {
    let (thread, ws, run, other) = (id(), id(), id(), id());
    let server = Server {
        on_connect: Mutex::new(vec![local("echo up; sleep 60")]),
        runs: Mutex::new(vec![
            json!({"run_id": run, "thread_id": thread}),
            json!({"run_id": other, "thread_id": id()}),
        ]),
        ..Default::default()
    };
    let (server, base) = server.start().await;
    let (app, _) = backend(&base);
    app.run_here(&ws, &thread, "t").await.unwrap();
    let is_running = || json!(app.jobs()).as_array().unwrap().iter().any(|j| j["threadId"] == thread && j["running"] == true);
    until("the command started", is_running).await;

    app.stop_task(&ws, &thread).await.unwrap();
    until("the command stopped", || !is_running()).await;
    let cancelled: Vec<String> =
        server.requests.lock().unwrap().iter().filter(|r| r.contains("/cancel/")).cloned().collect();
    assert_eq!(cancelled.len(), 1);
    assert!(cancelled[0].contains(&run));
}

#[tokio::test]
async fn a_question_is_noticed_and_answered() {
    let (thread, ws, question) = (id(), id(), id());
    let server = Server {
        on_connect: Mutex::new(vec![
            json!({"type": "interrupt", "data": {"status": "requested", "interruptId": question, "title": "Code?"}}),
            json!({"type": "run.completed", "payload": {}}),
        ]),
        ..Default::default()
    };
    let (server, base) = server.start().await;
    let (app, log) = backend(&base);
    app.run_here(&ws, &thread, "t").await.unwrap();
    until("the run ended", || log.events.lock().unwrap().iter().any(|e| matches!(e, ChatEvent::Finished { .. }))).await;
    // A run that stops to ask hasn't finished.
    assert_eq!(*log.notices.lock().unwrap(), vec![Notice::NeedsYou { what: "Code?".into(), approval_id: None }]);

    app.answer(&thread, &question, json!({"otp": "1"})).await.unwrap();
    let sent = server.sent("interrupt.response");
    assert_eq!((&sent[0]["interrupt_id"], &sent[0]["response_data"]["otp"]), (&json!(question), &json!("1")));
}

#[tokio::test]
async fn long_conversations_load_whole() {
    let events = (1..=2500).map(|n| json!({"id": n.to_string(), "seq": n, "type": if n == 7 { "agent.input" } else { "x" }, "payload": {}}));
    let (_, base) = Server { events: Mutex::new(events.collect()), ..Default::default() }.start().await;
    let (app, _) = backend(&base);
    let all = app.thread_events(&id(), 0).await.unwrap();
    assert_eq!(all.len(), 2499);
    assert_eq!(all.last().unwrap()["seq"], 2500);
    assert_eq!(app.thread_events(&id(), 2490).await.unwrap().len(), 10);
}

/// Each event once and in order, from a server that gives fewer at once than
/// asked for, also where numbers were skipped and the end is a page's edge.
#[tokio::test]
async fn pages_fit_together() {
    for (count, gap) in [(0, 1), (1000, 1), (5000, 1), (5001, 1), (9300, 1), (7300, 3), (6200, 400)] {
        let seqs: Vec<i64> = (1..=count).map(|n| n + n / gap * (gap - 1)).collect();
        let events = seqs.iter().map(|n| json!({"id": n.to_string(), "seq": n, "type": "x", "payload": {}}));
        let (_, base) = Server { events: Mutex::new(events.collect()), ..Default::default() }.start().await;
        let (app, _) = backend(&base);
        let got: Vec<i64> = app.thread_events(&id(), 0).await.unwrap().iter().map(|e| e["seq"].as_i64().unwrap()).collect();
        assert!(got == seqs, "{count} by {gap}: {} events", got.len());
    }
}

/// The server says "ready"; the browser really runs, and shows, before any code uses it.
#[tokio::test]
async fn a_browser_an_agent_asked_for_opens() {
    home();
    if strobes_core::browser::find_chrome().is_none() {
        return;
    }
    let thread = id();
    let result = json!({"success": true, "name": "te-1", "environment": "local", "message": "ready"});
    let ready = json!({"type": "tool", "data": {"status": "output", "toolName": "browser_init", "callId": "c", "result": result.to_string()}});
    let server = Server { new_thread: thread.clone(), on_connect: Mutex::new(vec![ready]), ..Default::default() };
    let (_server, base) = server.start().await;
    let (app, log) = backend(&base);
    let ws = id();
    app.start_task(&ws, "Open the browser once", None, None).await.unwrap();
    let mut found = Vec::new();
    // Longer than the app waits for it, which then says why.
    for _ in 0..300 {
        found = strobes_desktop::browsers::list(&ws).await;
        if !found.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(found.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["te_1"], "{:?}", log.events.lock().unwrap());
    // Asked for again, it is the same one.
    let port = || std::fs::read_to_string(strobes_core::config::config_dir().join("homes").join(&ws).join(".strobes/browsers/te_1/DevToolsActivePort")).unwrap();
    let before = port();
    assert_eq!(strobes_desktop::browsers::start(&ws, "te-1").await.unwrap(), "te_1");
    assert_eq!(before, port());
    // Quitting leaves none behind.
    strobes_desktop::browsers::close_started().await;
    for _ in 0..50 {
        if strobes_desktop::browsers::list(&ws).await.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("it outlived the app");
}

/// Against a real Chrome, found the way an agent's is. Skipped without one.
#[tokio::test]
async fn an_agents_browser_can_be_watched() {
    home();
    let chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
    if !std::path::Path::new(chrome).exists() {
        return;
    }
    let ws = id();
    let profile = strobes_core::config::config_dir().join("homes").join(&ws).join(".strobes/browsers/codemode");
    std::fs::create_dir_all(&profile).unwrap();
    assert!(strobes_desktop::browsers::list(&ws).await.is_empty());
    let mut child = std::process::Command::new(chrome)
        .args(["--headless=new", "--remote-debugging-port=0", "--no-first-run"])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("data:text/html,<title>Target</title><body style='margin:0'><input id=i autofocus style='width:400px;height:100px;display:block'><button style='display:block;width:400px;height:100px' onclick='document.title=confirm(1)?String.fromCharCode(121):String.fromCharCode(110)'>x</button><select style='display:block;width:400px;height:100px' onchange='document.title=value'><option>one<option disabled>two<option>three</select><input type=date style='width:400px;height:80px;display:block;box-sizing:border-box' onchange='document.title=value'><label style='display:block;height:60px'>file<input type=file hidden onchange='document.title=files[0].name'></label><script>i.oninput=()=>document.title='typed '+i.value</script>")
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut found = Vec::new();
    for _ in 0..100 {
        found = strobes_desktop::browsers::list(&ws).await;
        if found.iter().any(|b| b.title == "Target") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    // Watched and used: a click into the field, then typing, seen by the page itself.
    use strobes_desktop::browsers::{watch, Input, View};
    let views: Arc<Mutex<Vec<View>>> = Arc::default();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (seen, w) = (views.clone(), ws.clone());
    let watching = tokio::spawn(async move { watch(&w, "codemode", rx, |v| { seen.lock().unwrap().push(v); true }).await });
    let mut problem = String::new();
    let has = |f: &dyn Fn(&View) -> bool| views.lock().unwrap().iter().any(f);
    let mut wait = async |what: &str, f: &dyn Fn(&View) -> bool| {
        for _ in 0..120 {
            if has(f) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        problem.push_str(&format!("never saw {what}; "));
    };
    tx.send(serde_json::from_value::<Input>(json!({"kind": "fit", "width": 700, "height": 700})).unwrap()).unwrap();
    wait("a page of the panel's shape", &|v| matches!(v, View::Frame { width, height, .. } if *width == 1024.0 && *height == 1024.0)).await;
    wait("a frame", &|v| matches!(v, View::Frame { data, width, .. } if data.starts_with("/9j/") && *width > 100.0)).await;
    let input = |v: Value| tx.send(serde_json::from_value::<Input>(v).unwrap()).unwrap();
    for event in ["down", "up"] {
        input(json!({"kind": "mouse", "event": event, "x": 50, "y": 50, "button": "left", "clicks": 1}));
    }
    for down in [true, false] {
        input(json!({"kind": "key", "down": down, "key": "h", "code": "KeyH", "keyCode": 72}));
    }
    input(json!({"kind": "text", "text": "ello"}));
    wait("what was typed", &|v| matches!(v, View::Page { title, .. } if title == "typed hello")).await;
    input(json!({"kind": "key", "down": true, "key": "a", "code": "KeyA", "keyCode": 65, "modifiers": 4}));
    input(json!({"kind": "copy"}));
    wait("what was copied", &|v| matches!(v, View::Copied { text } if text == "hello")).await;
    input(json!({"kind": "copy", "cut": true}));
    wait("the field emptied by a cut", &|v| matches!(v, View::Page { title, .. } if title.trim() == "typed")).await;
    assert_eq!(views.lock().unwrap().iter().filter(|v| matches!(v, View::Copied { text } if text == "hello")).count(), 2);
    // A page that asks stands still until it is answered.
    for event in ["down", "up"] {
        input(json!({"kind": "mouse", "event": event, "x": 50, "y": 150, "button": "left", "clicks": 1}));
    }
    wait("the question", &|v| matches!(v, View::Dialog { r#type, message, .. } if r#type == "confirm" && message == "1")).await;
    input(json!({"kind": "answer", "accept": true}));
    wait("the page going on", &|v| matches!(v, View::Page { title, .. } if title == "y")).await;
    // A drop-down, opened by a click and then by a key.
    for event in ["down", "up"] {
        input(json!({"kind": "mouse", "event": event, "x": 50, "y": 250, "button": "left", "clicks": 1}));
    }
    wait("the options", &|v| matches!(v, View::Choices { y, selected: 0, options, .. } if options.len() == 3 && (*y - 200.0).abs() < 8.0)).await;
    input(json!({"kind": "choose", "index": 2}));
    wait("the choice", &|v| matches!(v, View::Page { title, .. } if title == "three")).await;
    for down in [true, false] {
        input(json!({"kind": "key", "down": down, "key": "ArrowDown", "code": "ArrowDown", "keyCode": 40}));
    }
    wait("the options again", &|v| matches!(v, View::Choices { selected: 2, .. })).await;
    input(json!({"kind": "choose", "index": 0}));
    wait("the second choice", &|v| matches!(v, View::Page { title, .. } if title == "one")).await;
    // A date, then a file: only what was chosen, and only after a click here.
    let click = |y: u32| {
        for event in ["down", "up"] {
            input(json!({"kind": "mouse", "event": event, "x": 20, "y": y, "button": "left", "clicks": 1}));
        }
    };
    click(340);
    wait("the date field", &|v| matches!(v, View::Field { r#type, .. } if r#type == "date")).await;
    input(json!({"kind": "fill", "value": "2026-03-04"}));
    wait("the date", &|v| matches!(v, View::Page { title, .. } if title == "2026-03-04")).await;
    click(400);
    wait("the wish for a file", &|v| matches!(v, View::ChooseFiles { multiple: false })).await;
    let file = profile.join("proof.txt");
    std::fs::write(&file, "x").unwrap();
    tx.send(Input::Files { paths: vec![file] }).unwrap();
    wait("the file", &|v| matches!(v, View::Page { title, .. } if title == "proof.txt")).await;
    drop(tx);
    let stopped = tokio::time::timeout(Duration::from_secs(5), watching).await.is_ok();
    let closed = strobes_desktop::browsers::close(&ws, "codemode").await;
    if closed.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    assert_eq!(found.first().map(|b| b.title.as_str()), Some("Target"));
    assert_eq!(problem, "");
    assert!(stopped, "the video went on with nobody watching");
    closed.unwrap();
}

/// The network drops while a command runs: its result still gets there, once.
#[tokio::test]
async fn a_result_survives_a_lost_connection() {
    let (thread, ws) = (id(), id());
    let server = Server { on_connect: Mutex::new(vec![local("sleep 2; echo SURVIVED")]), drops_first: true.into(), ..Default::default() };
    let (server, base) = server.start().await;
    let (app, log) = backend(&base);
    app.run_here(&ws, &thread, "t").await.unwrap();
    until("the result came back", || !server.sent("tool.local_result").is_empty()).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let results = server.sent("tool.local_result");
    assert_eq!(results.len(), 1);
    assert!(results[0]["payload"]["output"].as_str().unwrap().contains("SURVIVED"));
    assert!(log.events.lock().unwrap().contains(&ChatEvent::Reconnecting) && app.chats.is_attached(&thread));
}

/// One task that can't be stopped doesn't keep the rest going.
#[tokio::test]
async fn stop_all_reaches_every_task() {
    let runs: Vec<Value> = (0..3).map(|_| json!({"run_id": id(), "thread_id": id()})).collect();
    let server = Server {
        refuses: Mutex::new(runs.iter().map(|r| r["run_id"].as_str().unwrap().to_string()).collect()),
        runs: Mutex::new(runs.clone()),
        ..Default::default()
    };
    let (server, base) = server.start().await;
    let (app, _) = backend(&base);
    assert!(app.stop_all(&id()).await.is_err());
    let asked = server.requests.lock().unwrap().join(" ");
    for r in &runs {
        assert!(asked.contains(&format!("{}/cancel/", r["run_id"].as_str().unwrap())), "{asked}");
    }
}

/// The run ended while nobody was told: this machine lets go of the task.
#[tokio::test]
async fn a_run_that_ended_unheard_is_let_go() {
    let (thread, ws) = (id(), id());
    let server = Server { runs: Mutex::new(vec![json!({"run_id": id(), "thread_id": thread})]), ..Default::default() };
    let (server, base) = server.start().await;
    let (app, log) = backend(&base);
    *app.chats.patience.lock().unwrap() = (Duration::from_millis(200), Duration::from_millis(300));
    app.run_here(&ws, &thread, "t").await.unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(app.chats.is_attached(&thread), "let go of a run that is going");
    server.runs.lock().unwrap().clear();
    until("it let go", || !app.chats.is_attached(&thread)).await;
    assert!(log.events.lock().unwrap().contains(&ChatEvent::Detached));
}

/// Two screenshots pasted at once are both called image.png.
#[tokio::test]
async fn files_of_one_name_are_all_kept() {
    let (server, base) = Server::default().start().await;
    let (app, _) = backend(&base);
    let ws = id();
    let (a, b, c) = tokio::join!(app.upload(&ws, "image.png", vec![1], None), app.upload(&ws, "image.png", vec![2], None), app.upload(&ws, "image.png", vec![3], None));
    let mut paths = [a.unwrap(), b.unwrap(), c.unwrap()];
    paths.sort();
    assert_eq!(paths, ["uploads/image-2.png", "uploads/image-3.png", "uploads/image.png"]);
    assert_eq!(server.files.lock().unwrap().len(), 3);
}

/// A list that didn't load says nothing about a decision that was sent.
#[tokio::test]
async fn a_decision_outlasts_a_hiccup() {
    let (thread, ws) = (id(), id());
    let server = Server { approvals: Mutex::new(vec![json!({"id": "ap"})]), hiccups: Mutex::new(2), ..Default::default() };
    let (server, base) = server.start().await;
    let (app, _) = backend(&base);
    app.decide_approval(&ws, &thread, "ap", true).await.unwrap();
    assert_eq!(server.sent("approval.response").len(), 1);
}

/// Showing a file doesn't replace what a command here is writing.
#[tokio::test]
async fn a_shown_file_keeps_what_is_being_written() {
    let (thread, ws) = (id(), id());
    let server = Server { on_connect: Mutex::new(vec![local("echo newer > out.txt; sleep 60")]), ..Default::default() };
    let (_server, base) = server.start().await;
    let (app, _) = backend(&base);
    app.run_here(&ws, &thread, "t").await.unwrap();
    let file = strobes_core::wsync::mirror_dir(&ws).join("out.txt");
    until("the command wrote", || std::fs::read_to_string(&file).is_ok_and(|t| t == "newer\n")).await;
    assert_eq!(app.save_file(&ws, "out.txt").await.unwrap(), file);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "newer\n");
    app.stop_task(&ws, &thread).await.unwrap();
}

/// Signing out ends what that organization runs here, and nobody else's work.
#[tokio::test]
async fn signing_out_stops_its_own_and_only_that() {
    let mine = Server { on_connect: Mutex::new(vec![local("echo made > made.txt; sleep 60")]), ..Default::default() };
    let theirs = Server { on_connect: Mutex::new(vec![local("sleep 60")]), ..Default::default() };
    let ((mine, a), (_theirs, b)) = (mine.start().await, theirs.start().await);
    let ((app, _), (other, _)) = (backend(&a), backend(&b));
    let (t1, t2) = (id(), id());
    app.run_here(&id(), &t1, "t").await.unwrap();
    other.run_here(&id(), &t2, "t").await.unwrap();
    let running = |t: &str| json!(app.jobs()).as_array().unwrap().iter().any(|j| j["threadId"] == t && j["running"] == true);
    until("both run", || running(&t1) && running(&t2)).await;
    app.sign_out().unwrap();
    until("it stopped", || !running(&t1)).await;
    assert!(!app.chats.is_attached(&t1));
    assert!(strobes_core::jobs::may_run(&t1).is_none(), "one still getting ready would start");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!mine.requests.lock().unwrap().iter().any(|r| r.contains("/upload/")));
    assert!(running(&t2) && other.chats.is_attached(&t2), "another organization's work was stopped");
    other.stop_task(&id(), &t2).await.unwrap();
    assert!(!other.chats.is_attached(&t2), "stopped, and still in a terminal's way");
}

/// Asking turned on elsewhere (the terminal) counts here at once.
#[tokio::test]
async fn asking_turned_on_in_the_terminal_counts_here() {
    use strobes_core::config::Config;
    let ask = |ap: &str| json!({"type": "approval", "data": {"status": "requested", "approvalId": ap, "module": "assets"}});
    let (first, second) = (id(), id());
    let server = Server { on_connect: Mutex::new(vec![ask(&first)]), ..Default::default() };
    let (server, base) = server.start().await;
    let (app, log) = backend(&base);
    Config::update(|c| c.approvals = "ask".into()).unwrap();
    app.run_here(&id(), &id(), "t").await.unwrap();
    until("the person is asked", || !log.notices.lock().unwrap().is_empty()).await;
    Config::update(|c| c.approvals.clear()).unwrap();
    *server.on_connect.lock().unwrap() = vec![ask(&second)];
    app.run_here(&id(), &id(), "t").await.unwrap();
    until("it is approved", || !server.sent("approval.response").is_empty()).await;
    let sent = server.sent("approval.response");
    assert_eq!((sent.len(), &sent[0]["approval_id"]), (1, &json!(second)));
}

/// Approving goes on with a stopped task; rejecting doesn't.
#[tokio::test]
async fn approving_goes_on_with_a_stopped_task() {
    use strobes_core::jobs;
    let (thread, ws) = (id(), id());
    let server = Server { approvals: Mutex::new(vec![json!({"id": "no"}), json!({"id": "yes"})]), ..Default::default() };
    let (_server, base) = server.start().await;
    let (app, _) = backend(&base);
    jobs::kill_thread(&thread);
    app.decide_approval(&ws, &thread, "no", false).await.unwrap();
    assert!(jobs::may_run(&thread).is_none());
    app.decide_approval(&ws, &thread, "yes", true).await.unwrap();
    assert!(jobs::may_run(&thread).is_some());
}

/// "Stop, no: do it this way", on a slow network: the new message keeps its connection.
#[tokio::test]
async fn going_on_right_after_a_stop_stays_attached() {
    let (thread, ws) = (id(), id());
    let (server, base) = Server { slow_runs: Mutex::new(500), ..Default::default() }.start().await;
    let (app, _) = backend(&base);
    app.run_here(&ws, &thread, "t").await.unwrap();
    let (stopped, sent) = tokio::join!(app.stop_task(&ws, &thread), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        app.send_message(&ws, &thread, "t", "this way", None, None).await
    });
    stopped.unwrap();
    sent.unwrap();
    assert!(app.chats.is_attached(&thread));
    // Stop all lets go of one that has no run left.
    *server.slow_runs.lock().unwrap() = 0;
    app.stop_all(&ws).await.unwrap();
    assert!(!app.chats.is_attached(&thread));
}

/// Signed in again with a new key while a command runs: the task connects with
/// it, and the command's result gets there.
#[tokio::test]
async fn a_new_key_takes_over_running_work() {
    let (thread, ws, org) = (id(), id(), id());
    let (server, base) = Server { on_connect: Mutex::new(vec![local("sleep 1.5; echo FINISHED")]), ..Default::default() }.start().await;
    let (app, _) = backend(&base);
    app.login_key(&base, &org, "old-key").await.unwrap();
    app.run_here(&ws, &thread, "t").await.unwrap();
    until("it runs", || json!(app.jobs()).as_array().unwrap().iter().any(|j| j["threadId"] == thread && j["running"] == true)).await;
    app.login_key(&base, &org, "old-key").await.unwrap();
    assert_eq!(server.connects.lock().unwrap().len(), 1, "the same key again changes nothing");
    app.login_key(&base, &org, "new-key").await.unwrap();
    assert!(app.chats.is_attached(&thread));
    let connects = server.connects.lock().unwrap().clone();
    assert!(connects.len() == 2 && connects[0].contains("old-key") && connects[1].contains("new-key"), "{connects:?}");
    until("the result came", || server.sent("tool.local_result").iter().any(|r| r["payload"]["output"].as_str().is_some_and(|o| o.contains("FINISHED")))).await;
    assert_eq!(server.sent("tool.local_result").len(), 1);
}

/// A question asked before signing in again still holds the task here.
#[tokio::test]
async fn a_question_outlasts_a_new_key() {
    let (thread, ws, org) = (id(), id(), id());
    let ask = json!({"type": "interrupt", "data": {"status": "requested", "interruptId": "q", "title": "Which?"}});
    let (server, base) = Server { on_connect: Mutex::new(vec![ask]), ..Default::default() }.start().await;
    let (app, log) = backend(&base);
    *app.chats.patience.lock().unwrap() = (Duration::from_millis(200), Duration::from_millis(300));
    app.login_key(&base, &org, "old-key").await.unwrap();
    app.run_here(&ws, &thread, "t").await.unwrap();
    until("it was asked", || !log.notices.lock().unwrap().is_empty()).await;
    server.on_connect.lock().unwrap().clear();
    app.login_key(&base, &org, "new-key").await.unwrap();
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert!(app.chats.is_attached(&thread), "let go while a question is open");
}
