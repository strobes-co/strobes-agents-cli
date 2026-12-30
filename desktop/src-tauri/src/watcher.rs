//! Requests of tasks that aren't connected to this app: in the cloud, or in
//! another workspace. Connected ones tell of theirs at once, see `chats`.

use crate::backend::Backend;
use crate::chats::{Notice, Sink};
use serde_json::Value;
use chrono::{DateTime, TimeDelta, Utc};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(20);
/// Workspaces with something going on that are looked into each time.
const MOST: usize = 12;
const ASKS: &str = "asks ";

fn question(thread_id: &str) -> String {
    format!("{ASKS}{thread_id}")
}

#[derive(Clone, Debug, PartialEq)]
struct Request {
    workspace_id: String,
    thread_id: String,
    title: String,
    what: String,
    approval_id: Option<String>,
    since: Option<DateTime<Utc>>,
}

impl Request {
    fn key(&self) -> String {
        self.approval_id.clone().unwrap_or_else(|| question(&self.thread_id))
    }
}

/// What waits for the person, from the tasks and the approvals of each workspace.
fn requests(threads: &Value, approvals: &HashMap<String, Value>) -> Vec<Request> {
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    let rows = || threads.as_array().into_iter().flatten();
    let title = |id: &str| rows().find(|t| t["id"] == id).map(|t| text(t, "title")).unwrap_or_default();
    let mut all: Vec<Request> = Vec::new();
    for (workspace_id, list) in approvals {
        for a in list.as_array().into_iter().flatten() {
            let thread_id = text(a, "thread_id");
            // Only who began a task may decide, and the list is of one's own.
            if !rows().any(|t| t["id"] == *thread_id) {
                continue;
            }
            all.push(Request { workspace_id: workspace_id.clone(), title: title(&thread_id), what: text(a, "summary"), approval_id: Some(text(a, "id")), since: a["created_at"].as_str().and_then(|t| t.parse().ok()), thread_id });
        }
    }
    let asked: HashSet<String> = all.iter().map(|r| r.thread_id.clone()).collect();
    for t in rows().filter(|t| t["status"] == "interrupted") {
        let (thread_id, workspace_id) = (text(t, "id"), text(t, "workspace_id"));
        // Not known to be a question while its approvals couldn't be read.
        if !asked.contains(&thread_id) && approvals.contains_key(&workspace_id) {
            all.push(Request { workspace_id, title: text(t, "title"), what: "It has a question for you.".into(), approval_id: None, since: None, thread_id });
        }
    }
    all
}

/// Those told of, or there before the app was: they may have waited for months.
#[derive(Default)]
struct Told {
    has_looked: bool,
    keys: HashSet<String>,
}

impl Told {
    fn news(&mut self, threads: &Value, now: Vec<Request>, clock: DateTime<Utc>) -> Vec<Request> {
        let asking: HashSet<String> = threads.as_array().into_iter().flatten().filter(|t| t["status"] == "interrupted").filter_map(|t| Some(question(t["id"].as_str()?))).collect();
        // One that was answered may ask again.
        self.keys.retain(|k| !k.starts_with(ASKS) || asking.contains(k));
        if !self.has_looked {
            self.has_looked = true;
            self.keys.extend(asking);
            self.keys.extend(now.iter().map(Request::key));
            return Vec::new();
        }
        // Old ones come into view when something else starts in their workspace.
        let is_recent = |r: &Request| r.since.is_none_or(|at| clock - at < TimeDelta::minutes(15));
        now.into_iter().filter(|r| self.keys.insert(r.key()) && is_recent(r)).collect()
    }
}

pub async fn watch(app: Arc<Backend>, sink: Arc<dyn Sink>) {
    let (mut account, mut told) = (String::new(), Told::default());
    loop {
        let org = app.org_id();
        if org != account {
            (account, told) = (org, Told::default());
        }
        if !account.is_empty() {
            look(&app, &sink, &mut told, &account).await;
        }
        tokio::time::sleep(EVERY).await;
    }
}

async fn look(app: &Backend, sink: &Arc<dyn Sink>, told: &mut Told, account: &str) {
    let (Ok(threads), Ok(runs)) = tokio::join!(app.list("recent", None), app.list("runs", None)) else { return };
    let waiting = threads.as_array().into_iter().flatten().filter(|t| t["status"] == "interrupted");
    let runs = runs.get("runs").unwrap_or(&runs).as_array().into_iter().flatten();
    // Those where something runs first: an approval may come up in them any time.
    let mut busy: Vec<&str> = Vec::new();
    for ws in runs.chain(waiting).filter_map(|t| t["workspace_id"].as_str()) {
        if !busy.contains(&ws) && busy.len() < MOST {
            busy.push(ws);
        }
    }
    let read = busy.into_iter().map(|ws| async move { Some((ws.to_string(), app.list("approvals", Some(ws)).await.ok()?)) });
    let approvals = futures_util::future::join_all(read).await.into_iter().flatten().collect();
    // Another organization by now: these are nobody's here.
    if app.org_id() != account {
        return;
    }
    for r in told.news(&threads, requests(&threads, &approvals), Utc::now()) {
        // It told of it itself.
        if !app.chats.is_attached(&r.thread_id) {
            sink.notice(&r.workspace_id, &r.thread_id, &r.title, Notice::NeedsYou { what: r.what, approval_id: r.approval_id });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_what_is_new_is_told_and_once() {
        let clock = Utc::now();
        let ago = |minutes| (clock - TimeDelta::minutes(minutes)).to_rfc3339();
        let thread = |id: &str, status: &str| json!({"id": id, "title": format!("Task {id}"), "status": status, "workspace_id": "w"});
        let approval = |id: &str, thread: &str, minutes| json!({"id": id, "thread_id": thread, "summary": "Run a scan", "created_at": ago(minutes)});
        let mut told = Told::default();
        let mut look = |threads: Value, list: Value| -> Vec<String> {
            let approvals = HashMap::from([("w".to_string(), list)]);
            told.news(&threads, requests(&threads, &approvals), clock).iter().map(|r| format!("{} {} {}", r.key(), r.title, r.what)).collect()
        };
        // There before the app was, a moment ago or not.
        assert!(look(json!([thread("a", "interrupted"), thread("b", "running")]), json!([approval("1", "b", 1)])).is_empty());
        let both = json!([approval("1", "b", 1), approval("2", "b", 1), approval("3", "b", 9000)]);
        assert_eq!(look(json!([thread("a", "interrupted"), thread("b", "running")]), both.clone()), ["2 Task b Run a scan"]);
        assert!(look(json!([thread("a", "interrupted"), thread("b", "running")]), both).is_empty());
        // Answered, and asks again.
        assert!(look(json!([thread("a", "running")]), json!([])).is_empty());
        assert_eq!(look(json!([thread("a", "interrupted")]), json!([])), ["asks a Task a It has a question for you."]);
        // Of someone else's task.
        assert!(look(json!([thread("c", "running")]), json!([approval("9", "theirs", 0)])).is_empty());
        // An approval is one thing to do, not two.
        assert_eq!(look(json!([thread("c", "interrupted")]), json!([approval("4", "c", 0)])), ["4 Task c Run a scan"]);
    }

    #[test]
    fn a_list_that_could_not_be_read_says_nothing() {
        let threads = json!([{"id": "a", "status": "interrupted", "workspace_id": "w"}]);
        assert!(requests(&threads, &HashMap::new()).is_empty());
    }
}
