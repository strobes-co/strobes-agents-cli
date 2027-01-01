//! The agents' own browser code (strobes_pt), as a task here runs it, watched by
//! the app. Opens example.com; needs the toolkit's folder:
//! `STROBES_PT_DIR=<…/web-code-toolkit/scripts> cargo test --test toolkit -- --ignored`

use std::time::Duration;
use strobes_core::{config, local, wsync};
use strobes_desktop::browsers::{self, View};

#[tokio::test]
#[ignore = "needs strobes_pt and the network"]
async fn an_agents_browser_shows_in_the_app_and_nowhere_else() {
    let toolkit = std::env::var("STROBES_PT_DIR").expect("STROBES_PT_DIR");
    let dir = std::env::temp_dir().join(format!("toolkit-{}", uuid::Uuid::new_v4()));
    std::env::set_var("STROBES_AI_HOME", &dir);
    strobes_desktop::session::apply_hide_browser();
    let (ws, thread) = (uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(wsync::mirror_dir(&ws)).unwrap();
    local::bind_sandbox(&thread, wsync::mirror_dir(&ws));
    let code = format!("import sys\nsys.path.insert(0, {toolkit:?})\nimport strobes_pt as s\nwith s.browser.session('codemode') as p:\n    p.goto('https://example.com')\n    print('AT', p.url)\n");
    let input = serde_json::json!({"code": code, "language": "python", "_thread_id": thread, "_workspace_id": ws});
    // Started by the app first, as when the agent only asks for one: its code goes on in it.
    browsers::start(&ws, "codemode").await.unwrap();
    let port = || std::fs::read_to_string(config::config_dir().join("homes").join(&ws).join(".strobes/browsers/codemode/DevToolsActivePort")).unwrap();
    let first = port();
    let ran = tokio::time::timeout(Duration::from_secs(90), local::run_tool("execute_code", &input)).await.expect("it hung");
    println!("{} {:?}", ran.output, ran.error);

    let is_same = first == port();
    let found = browsers::list(&ws).await;
    println!("{found:?}");
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let frames = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (n, w) = (frames.clone(), ws.clone());
    let watch = tokio::spawn(async move {
        browsers::watch(&w, "codemode", rx, |v| {
            if matches!(v, View::Frame { .. }) {
                n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            true
        })
        .await
    });
    tokio::time::sleep(Duration::from_secs(4)).await;
    drop(tx);
    let _ = watch.await;
    let headless = std::process::Command::new("ps").args(["-axww", "-o", "command"]).output().unwrap();
    let headless = String::from_utf8_lossy(&headless.stdout).lines().any(|l| l.contains(&ws) && l.contains("--headless=new"));
    let closed = browsers::close(&ws, "codemode").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = std::fs::remove_dir_all(config::config_dir());
    assert!(ran.output.contains("AT https://example.com"), "{}", ran.output);
    assert!(found.iter().any(|b| b.url.starts_with("https://example.com")), "{found:?}");
    assert!(headless, "it has a window of its own");
    assert!(frames.load(std::sync::atomic::Ordering::SeqCst) > 0, "no picture");
    closed.unwrap();
    assert!(is_same, "the agent's code started another one");
}
