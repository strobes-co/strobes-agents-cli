//! Writes down what the browsers in the app send, whoever drives them and
//! whether or not anyone looks. An agent's own code notes some of it again when
//! it ends, without headers: the page shows such a pair once (model/traffic.ts).

use crate::history::{self, Exchange};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

static ON: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Looks for browsers for as long as the app runs, agents' new ones too.
pub async fn watch_all() {
    loop {
        for (workspace_id, name, url) in crate::browsers::all() {
            follow(workspace_id, name, url);
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
}

/// Records this browser until it closes. Asked for again and again; one is enough.
pub fn follow(workspace_id: String, name: String, url: String) {
    let on = || ON.lock().unwrap_or_else(|e| e.into_inner());
    if !on().get_or_insert_with(Default::default).insert(url.clone()) {
        return;
    }
    tokio::spawn(async move {
        let _ = run(&workspace_id, &name, &url).await;
        if let Some(on) = on().as_mut() {
            on.remove(&url);
        }
    });
}

fn headers(v: &Value) -> Vec<(String, String)> {
    v.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), String::from))).collect()
}

/// Images and the like by what Chrome calls them: known before the answer is.
fn is_noise(kind: &str) -> bool {
    matches!(kind, "Image" | "Font" | "Stylesheet" | "Media" | "Manifest" | "Ping" | "CSPViolationReport" | "Preflight")
}

async fn run(workspace_id: &str, name: &str, url: &str) -> Option<()> {
    let (ws, _) = tokio_tungstenite::connect_async(url).await.ok()?;
    let (mut write, mut read) = ws.split();
    let mut next = 0u64;
    let mut open: HashMap<String, (Exchange, Instant)> = HashMap::new();
    let mut bodies: HashMap<u64, (Exchange, Instant)> = HashMap::new();
    let attach = json!({"id": 0, "method": "Target.setAutoAttach", "params": {"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true, "filter": [{"type": "page"}, {"type": "iframe"}]}});
    write.send(Message::Text(attach.to_string())).await.ok()?;
    while let Some(Ok(message)) = read.next().await {
        let Message::Text(text) = message else { continue };
        let v: Value = serde_json::from_str(&text).unwrap_or_default();
        let (p, session) = (&v["params"], v["sessionId"].as_str().unwrap_or(""));
        let id = format!("{session}/{}", p["requestId"].as_str().unwrap_or(""));
        if let Some((mut e, _)) = v["id"].as_u64().and_then(|n| bodies.remove(&n)) {
            let body = v["result"]["body"].as_str().unwrap_or("");
            e.response_body = if v["result"]["base64Encoded"] == true { "(not text)".into() } else { body.into() };
            let _ = history::record(workspace_id, &e);
            continue;
        }
        match v["method"].as_str().unwrap_or("") {
            "Target.attachedToTarget" => {
                let session = &p["sessionId"];
                for (method, params) in [
                    ("Network.enable", json!({"maxPostDataSize": 65536})),
                    // Frames of other sites are targets of their own, under the page.
                    ("Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true})),
                ] {
                    next += 1;
                    write.send(Message::Text(json!({"id": next, "sessionId": session, "method": method, "params": params}).to_string())).await.ok()?;
                }
            }
            "Network.requestWillBeSent" => {
                let r = &p["request"];
                // Sent elsewhere: the first answer is what the redirect was.
                if let Some((mut e, began)) = open.remove(&id).filter(|_| p["redirectResponse"].is_object()) {
                    e.status = p["redirectResponse"]["status"].as_u64().unwrap_or(0) as u16;
                    e.response_headers = headers(&p["redirectResponse"]["headers"]);
                    e.ms = began.elapsed().as_millis() as u64;
                    let _ = history::record(workspace_id, &e);
                }
                let url = r["url"].as_str().unwrap_or("");
                if !url.starts_with("http") || is_noise(p["type"].as_str().unwrap_or("")) {
                    continue;
                }
                let e = Exchange {
                    method: r["method"].as_str().unwrap_or("GET").into(),
                    url: url.into(),
                    from: name.into(),
                    request_headers: headers(&r["headers"]),
                    request_body: r["postData"].as_str().unwrap_or("").into(),
                    ..Default::default()
                };
                open.insert(id, (e, Instant::now()));
            }
            // The headers as they went over the wire, cookies too.
            "Network.requestWillBeSentExtraInfo" => {
                if let Some((e, _)) = open.get_mut(&id) {
                    e.request_headers = headers(&p["headers"]);
                }
            }
            "Network.responseReceived" => {
                let r = &p["response"];
                if history::is_noise(r["mimeType"].as_str().unwrap_or("")) {
                    open.remove(&id);
                } else if let Some((e, began)) = open.get_mut(&id) {
                    e.status = r["status"].as_u64().unwrap_or(0) as u16;
                    e.response_headers = headers(&r["headers"]);
                    e.ms = began.elapsed().as_millis() as u64;
                }
            }
            "Network.responseReceivedExtraInfo" => {
                if let Some((e, _)) = open.get_mut(&id).filter(|(e, _)| e.status == 0 || p["statusCode"] == e.status) {
                    e.response_headers = headers(&p["headers"]);
                }
            }
            "Network.loadingFinished" => {
                if let Some(done) = open.remove(&id) {
                    next += 1;
                    bodies.insert(next, done);
                    let ask = json!({"id": next, "sessionId": session, "method": "Network.getResponseBody", "params": {"requestId": p["requestId"]}});
                    write.send(Message::Text(ask.to_string())).await.ok()?;
                }
            }
            "Network.loadingFailed" => {
                if let Some((mut e, began)) = open.remove(&id) {
                    // Left by the page itself, before there was an answer.
                    if p["canceled"] == true && e.status == 0 {
                        continue;
                    }
                    e.ms = began.elapsed().as_millis() as u64;
                    e.response_body = format!("No answer: {}", p["errorText"].as_str().unwrap_or("it failed"));
                    let _ = history::record(workspace_id, &e);
                }
            }
            _ => {}
        }
    }
    Some(())
}
