//! Connects this computer to the tasks of workflows that run on it, as the server
//! starts them.

use crate::backend::Backend;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use strobes_core::{jobs, local_work};

/// The server gives a task half a minute to find its computer.
const EVERY: Duration = Duration::from_secs(4);
const OLD_SERVER: Duration = Duration::from_secs(300);

#[derive(Default)]
pub struct Seen {
    /// The runs connected to here, by task, and how often in a row the server
    /// didn't name each.
    runs: HashMap<String, (String, u32)>,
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
        if seen.old.get(&profile.base_url).is_some_and(|until| *until > Instant::now()) {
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
            let is_stopped = seen.runs.get(thread).is_some_and(|(r, _)| r == run) && jobs::may_run(thread).is_none();
            if is_stopped {
                continue;
            }
            if app.chats.is_attached(thread) || app.run_here_as(&profile, of("workspace_id"), thread, of("title")).await.is_ok() {
                seen.runs.insert(thread.to_string(), (run.to_string(), 0));
            }
        }
    }
    if !knows_all {
        return;
    }
    // A run that ended without a word, as when its worker was, leaves its command
    // going, and nobody waits for that.
    seen.runs.retain(|thread, (_, missed)| {
        *missed = if named.contains(thread) { 0 } else { *missed + 1 };
        if *missed == 3 {
            jobs::kill_waiting(thread);
        }
        *missed < 3
    });
}
