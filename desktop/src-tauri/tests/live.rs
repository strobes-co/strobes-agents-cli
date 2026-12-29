//! Reads from a real server through the app's backend, and changes nothing there.
//! `STROBES_LIVE_PROFILE=<profile> cargo test --test live -- --ignored --nocapture`

use std::sync::Arc;
use strobes_core::config::Config;
use strobes_desktop::backend::Backend;
use strobes_desktop::chats::{ChatEvent, Notice, Sink};

struct Quiet;
impl Sink for Quiet {
    fn event(&self, _: &str, _: ChatEvent) {}
    fn notice(&self, _: &str, _: &str, _: Notice) {}
}

#[tokio::test]
#[ignore = "needs a signed-in profile"]
async fn everything_the_window_reads() {
    let name = std::env::var("STROBES_LIVE_PROFILE").expect("STROBES_LIVE_PROFILE names a profile");
    let app = Backend::with_profile(Arc::new(Quiet), name.clone(), Config::load().profile_for(&name));
    let workspaces = app.workspaces().await.unwrap();
    let models = app.list("models", None).await.unwrap();
    let sai = models["models"].as_array().unwrap().iter().find(|m| m["id"] == 46);
    assert!(sai.is_none_or(|m| m["name"] == "SAI"), "{sai:?}");
    for what in ["runs", "recent"] {
        app.list(what, None).await.unwrap_or_else(|e| panic!("{what}: {e}"));
    }
    let mut seen = (0, 0, 0);
    // The task that takes longest to open: (milliseconds, events).
    let mut slowest = (0, 0);
    for ws in workspaces.as_array().unwrap().iter().take(6) {
        let id = ws["id"].as_str().unwrap();
        for what in ["findings", "approvals", "credits", "workflow"] {
            app.list(what, Some(id)).await.unwrap_or_else(|e| panic!("{what}: {e}"));
        }
        for thread in app.list("threads", Some(id)).await.unwrap().as_array().unwrap().iter().take(4) {
            seen.0 += 1;
            let at = std::time::Instant::now();
            let n = app.thread_events(thread["id"].as_str().unwrap(), 0).await.unwrap().len();
            seen.1 += n;
            slowest = slowest.max((at.elapsed().as_millis(), n));
        }
        let files = app.files(id, "").await.unwrap();
        for file in files.as_array().unwrap().iter().filter(|f| f["isFolder"] == false).take(2) {
            app.read_file(id, file["path"].as_str().unwrap()).await.unwrap_or_else(|e| panic!("{file}: {e}"));
            seen.2 += 1;
        }
    }
    println!("{} workspaces, {} tasks, {} events, {} files; slowest task {slowest:?}", workspaces.as_array().unwrap().len(), seen.0, seen.1, seen.2);
    assert!(app.chats.attached().is_empty(), "reading attached to a task");
}
