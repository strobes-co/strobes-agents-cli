//! What becomes of a command when its connection or its run is lost.

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use strobes_core::{config::Profile, pulse};
use tokio_tungstenite::tungstenite::Message;

fn home() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::env::set_var("STROBES_AI_HOME", std::env::temp_dir().join(format!("lost-{}", std::process::id())));
        pulse::PATIENCE.store(5, std::sync::atomic::Ordering::Relaxed);
    });
}

/// The server says when nobody waits for a command any more.
#[tokio::test]
async fn a_stopped_runs_command_ends_here() {
    home();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let profile = Profile { base_url: format!("http://{at}"), org_id: "o".into(), master_key: "k".into(), ..Default::default() };
    let (tx, _events) = tokio::sync::mpsc::unbounded_channel();
    let (ws, handle) = tokio::join!(
        async { tokio_tungstenite::accept_async(listener.accept().await.unwrap().0).await.unwrap() },
        pulse::connect(&profile, "stopped", tx, None, None)
    );
    let (mut ws, _handle) = (ws, handle.unwrap());
    let run = json!({"type": "tool", "data": {"status": "local_execute", "toolName": "execute_command", "requestId": format!("s-{}", std::process::id()), "input": {"command": "echo up; sleep 30"}, "plain": true}});
    ws.send(Message::Text(run.to_string())).await.unwrap();
    while !strobes_core::jobs::list().iter().any(|j| j.thread_id == "stopped" && j.running()) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    ws.send(Message::Text(json!({"type": "tool", "data": {"status": "local_cancel", "requestId": ""}}).to_string())).await.unwrap();
    let said = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let Some(Ok(Message::Text(m))) = ws.next().await else { panic!("closed") };
            let m: Value = serde_json::from_str(&m).unwrap();
            if m["type"] == "tool.local_result" {
                return m["payload"].clone();
            }
        }
    })
    .await
    .unwrap();
    assert!(said["exit_code"].is_null() && said["output"].as_str().unwrap().contains("stopped"), "{said}");
}

/// One that carries nothing any more, as after sleep, is given up, and what it may
/// have lost arrives by the next one, once.
#[tokio::test]
async fn a_result_survives_a_connection_that_went_silent() {
    home();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel::<(usize, Value)>();
    tokio::spawn(async move {
        for n in 0.. {
            let (s, _) = listener.accept().await.unwrap();
            let tell = tell.clone();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
                if n == 0 {
                    let run = json!({"type": "tool", "data": {"status": "local_execute", "toolName": "execute_command", "requestId": format!("r-{}", std::process::id()), "input": {"command": "echo HERE"}, "internal": true}});
                    ws.send(Message::Text(run.to_string())).await.unwrap();
                }
                while let Some(Ok(Message::Text(m))) = ws.next().await {
                    let m: Value = serde_json::from_str(&m).unwrap();
                    // The first one takes everything and says nothing.
                    if n > 0 && m["type"] == "ping" {
                        ws.send(Message::Text(json!({"type": "pong"}).to_string())).await.unwrap();
                    }
                    let _ = tell.send((n, m));
                }
            });
        }
    });
    let profile = Profile { base_url: format!("http://{at}"), org_id: "o".into(), master_key: "k".into(), ..Default::default() };
    let (tx, _events) = tokio::sync::mpsc::unbounded_channel();
    let _handle = pulse::connect(&profile, "t", tx, None, None).await.unwrap();
    let mut got = Vec::new();
    while let Ok(Some((n, m))) = tokio::time::timeout(Duration::from_secs(30), told.recv()).await {
        if m["type"] == "tool.local_result" {
            assert!(m["payload"]["output"].as_str().unwrap().contains("HERE"));
            got.push(n);
        }
        if n == 1 && m["type"] == "ping" {
            break;
        }
    }
    assert_eq!(got, [0, 1]);
}

/// Without the wish to be asked a client approves by itself, but only what its
/// own user had the agent do.
#[tokio::test]
async fn what_somebody_else_asked_for_is_not_approved_here() {
    home();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let profile = Profile { base_url: format!("http://{at}"), org_id: "o".into(), master_key: "k".into(), ..Default::default() };
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (mut ws, handle) = tokio::join!(
        async { tokio_tungstenite::accept_async(listener.accept().await.unwrap().0).await.unwrap() },
        pulse::connect(&profile, "approvals", tx, None, None)
    );
    let _handle = handle.unwrap();
    let ask = |id: &str, is_yours: bool| json!({"type": "approval", "data": {"status": "requested", "approvalId": format!("{id}-{}", std::process::id()), "isYours": is_yours}});
    for frame in [ask("theirs", false), ask("mine", true)] {
        ws.send(Message::Text(frame.to_string())).await.unwrap();
    }
    // The first answer is for the second.
    let answer = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let Some(Ok(Message::Text(m))) = ws.next().await else { panic!("closed") };
            let m: Value = serde_json::from_str(&m).unwrap();
            if m["type"] == "approval.response" {
                return m["approval_id"].as_str().unwrap().to_string();
            }
        }
    });
    assert!(answer.await.unwrap().starts_with("mine"));
    let mut asked = Vec::new();
    while let Ok(e) = events.try_recv() {
        if let pulse::AppEvent::ApprovalRequest { id, .. } = e {
            asked.push(id);
        }
    }
    assert!(asked.len() == 1 && asked[0].starts_with("theirs"), "{asked:?}");
}
