//! Connects this computer to the tasks of workflows that run on it, as the server
//! starts them.

use crate::backend::Backend;
use crate::chats::is_over;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use strobes_core::api::ApiClient;
use strobes_core::{jobs, local_work};

/// The server gives a task half a minute to find its computer.
const EVERY: Duration = Duration::from_secs(4);
const OLD_SERVER: Duration = Duration::from_secs(300);

struct Followed {
    run: String,
    workspace: String,
    api: Arc<ApiClient>,
    /// How often in a row the server didn't name it.
    missed: u32,
}

#[derive(Default)]
pub struct Seen {
    /// What was connected to here, by task.
    runs: HashMap<String, Followed>,
    /// Servers that don't know of this, by address, and until when to leave them be.
    old: HashMap<String, Instant>,
}

pub async fn follow(app: Arc<Backend>) {
    let mut seen = Seen::default();
    loop {
        look(&app, &mut seen).await;
        tokio::select! {
            _ = tokio::time::sleep(EVERY) => {}
            _ = app.news.notified() => {}
        }
    }
}

pub async fn look(app: &Backend, seen: &mut Seen) {
    let mut named = Vec::new();
    let mut knows_all = true;
    for (profile, api) in app.accounts() {
        // One that has a workflow here was updated since.
        if !app.works_for(&profile.org_id) && seen.old.get(&profile.base_url).is_some_and(|until| *until > Instant::now()) {
            continue;
        }
        let found = match app.local_work(&profile, &api).await {
            Ok(f) => f,
            Err(e) => {
                if local_work::is_old_server(&e) {
                    seen.old.insert(profile.base_url.clone(), Instant::now() + OLD_SERVER);
                }
                knows_all = false;
                continue;
            }
        };
        for t in found["threads"].as_array().into_iter().flatten() {
            let of = |k: &str| t[k].as_str().unwrap_or("");
            let (thread, run) = (of("thread_id"), of("run_id"));
            if thread.is_empty() {
                continue;
            }
            named.push(thread.to_string());
            // Stopped here, while the server is still ending it.
            let is_stopped = seen.runs.get(thread).is_some_and(|f| f.run == run) && jobs::may_run(thread).is_none();
            if is_stopped {
                continue;
            }
            if app.chats.is_attached(thread) || app.run_here_as(&profile, of("workspace_id"), thread, of("title")).await.is_ok() {
                seen.runs.insert(thread.to_string(), Followed { run: run.into(), workspace: of("workspace_id").into(), api: api.clone(), missed: 0 });
            }
        }
    }
    if !knows_all {
        return;
    }
    // A run that ended without a word, as when its worker was, leaves its command
    // going, and nobody waits for that. One not named may also go on: the setup
    // isn't waited for any more once the workspace is ready.
    let mut gone = Vec::new();
    for (thread, f) in seen.runs.iter_mut() {
        f.missed = if named.contains(thread) { 0 } else { f.missed + 1 };
        if f.missed > 0 && f.missed % 3 == 0 {
            gone.push((thread.clone(), f.workspace.clone(), f.api.clone()));
        }
    }
    for (thread, workspace, api) in gone {
        if is_over(Some(&api), &workspace, &thread).await {
            jobs::kill_waiting(&thread);
            seen.runs.remove(&thread);
        }
    }
}
