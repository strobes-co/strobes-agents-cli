//! Connects this computer to the tasks of workflows that run on it, as the server
//! starts them.

use crate::backend::Backend;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use strobes_core::{jobs, local_work};

/// The server gives a task half a minute to find its computer.
const EVERY: Duration = Duration::from_secs(4);
const OLD_SERVER: Duration = Duration::from_secs(300);

pub async fn follow(app: Arc<Backend>) {
    let mut seen = HashSet::new();
    loop {
        let wait = if app.org_id().is_empty() { EVERY } else { look(&app, &mut seen).await };
        tokio::time::sleep(wait).await;
    }
}

pub async fn look(app: &Backend, seen: &mut HashSet<String>) -> Duration {
    let found = match app.local_work(false).await {
        Ok(f) => f,
        Err(e) if local_work::is_old_server(&e) => return OLD_SERVER,
        Err(_) => return EVERY,
    };
    for t in found["threads"].as_array().into_iter().flatten() {
        let of = |k: &str| t[k].as_str().unwrap_or("");
        let (thread, run) = (of("thread_id"), of("run_id"));
        // Stopped here, while the server is still ending it.
        let is_stopped = seen.contains(run) && jobs::may_run(thread).is_none();
        if thread.is_empty() || is_stopped || app.chats.is_attached(thread) {
            continue;
        }
        if app.run_here(of("workspace_id"), thread, of("title")).await.is_ok() {
            seen.insert(run.to_string());
        }
    }
    EVERY
}
