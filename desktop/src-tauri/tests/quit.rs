//! Quitting ends every command, also one that ignores being asked. By itself:
//! it stops everything of the process.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;
use strobes_core::jobs::{self, RunCtx};

#[tokio::test(flavor = "multi_thread")]
async fn quitting_ends_a_stubborn_command() {
    let mark = format!("91{}", std::process::id());
    let mut cmd = tokio::process::Command::new("sh");
    cmd.args(["-c", &format!("trap '' TERM; echo up; while true; do sleep 0.{mark}; done")]);
    let up = Arc::new(tokio::sync::Notify::new());
    let said = up.clone();
    let ctx = RunCtx { call_id: "q".into(), thread_id: "quit".into(), turn: 0, label: "stubborn".into(), sink: Arc::new(move |_| said.notify_one()), plain: false, timeout: None };
    tokio::spawn(async move { jobs::run_streaming(cmd, Some(ctx), &std::env::temp_dir()).await });
    tokio::time::timeout(Duration::from_secs(5), up.notified()).await.unwrap();
    tokio::task::spawn_blocking(jobs::kill_all_and_wait).await.unwrap();
    // One that was still getting ready doesn't start after all.
    assert!(jobs::may_run("another").is_none());
    let mut late = tokio::process::Command::new("sh");
    late.args(["-c", "sleep 20; echo RAN"]);
    let late = tokio::time::timeout(Duration::from_secs(5), jobs::run_streaming(late, None, &std::env::temp_dir())).await.unwrap();
    assert!(!late.output.contains("RAN"));
    // Only a chat was closed: the next one runs its commands.
    let before = jobs::may_run("fresh");
    jobs::end_chat();
    assert!(jobs::may_run("another").is_some());
    // But not what was let through for the closed one.
    assert_ne!(jobs::may_run("fresh"), before);
    let mut next = tokio::process::Command::new("sh");
    next.args(["-c", "echo RAN"]);
    assert!(jobs::run_streaming(next, None, &std::env::temp_dir()).await.output.contains("RAN"));
    // Back to the workflow it was opened from: that one's commands go on.
    let mut other = tokio::process::Command::new("sh");
    other.args(["-c", "sleep 1; echo WENT ON"]);
    let ctx = RunCtx { call_id: "o".into(), thread_id: "other".into(), turn: jobs::may_run("other").unwrap(), label: "other".into(), sink: Arc::new(|_| {}), plain: false, timeout: None };
    let other = tokio::spawn(async move { jobs::run_streaming(other, Some(ctx), &std::env::temp_dir()).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    jobs::keep_others(true);
    jobs::end_chat();
    jobs::keep_others(false);
    assert!(other.await.unwrap().output.contains("WENT ON"));
    let left = std::process::Command::new("pgrep").args(["-f", &format!("sleep 0.{mark}")]).output().unwrap();
    assert!(left.stdout.is_empty(), "still there: {}", String::from_utf8_lossy(&left.stdout));
}
