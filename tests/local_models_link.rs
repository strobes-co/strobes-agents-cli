//! Models on this computer, from the server's request to its answer: the real
//! connection between a stand-in Strobes server, a stand-in Ollama and a stand-in
//! LM Studio. What it does must be the same on every system.

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use strobes_core::{api::ApiClient, config::Profile, local_models, model_servers};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Mutex as Later};
use tokio_tungstenite::tungstenite::Message;

/// One request over HTTP: its first line and its body.
async fn asked(s: &mut TcpStream) -> (String, String) {
    let mut all = Vec::new();
    let mut piece = [0u8; 8192];
    loop {
        let n = s.read(&mut piece).await.unwrap_or(0);
        all.extend(&piece[..n]);
        let text = String::from_utf8_lossy(&all).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
            if body.len() >= length {
                return (head.lines().next().unwrap_or("").to_string(), body.to_string());
            }
        }
        if n == 0 {
            return Default::default();
        }
    }
}

async fn answer(s: &mut TcpStream, status: u16, body: &str) {
    let _ = s.write_all(format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
}

type Log = Arc<Mutex<Vec<Value>>>;

/// Speaks as Ollama does, in pieces that end anywhere.
async fn ollama(asks: Log) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let asks = asks.clone();
            tokio::spawn(async move {
                let (line, body) = asked(&mut s).await;
                let body: Value = serde_json::from_str(&body).unwrap_or_default();
                let path = line.split(' ').nth(1).unwrap_or("");
                match path {
                    "/api/tags" => {
                        let list = json!({"models": [
                            {"name": "good:latest", "size": 1000, "capabilities": ["completion", "tools", "thinking"]},
                            {"name": "small:latest", "size": 1000},
                            {"name": "far:cloud", "size": 1, "remote_host": "https://elsewhere"},
                            {"name": "embed:latest", "capabilities": ["embedding"]}]});
                        answer(&mut s, 200, &list.to_string()).await;
                    }
                    "/api/show" => {
                        let window = if body["model"] == "small:latest" { 8192 } else { 131_072 };
                        answer(&mut s, 200, &json!({"model_info": {"x.context_length": window}, "capabilities": if body["model"] == "embed:latest" { json!(["embedding"]) } else { json!(["completion", "tools", "thinking"]) }}).to_string()).await;
                    }
                    // Too much of it would be slow with the largest window.
                    "/api/generate" => {
                        asks.lock().unwrap().push(json!({"loaded": body["options"]["num_ctx"]}));
                        answer(&mut s, 200, "{}").await;
                    }
                    "/api/ps" => {
                        let last = asks.lock().unwrap().iter().rev().find_map(|a| a["loaded"].as_u64()).unwrap_or(0);
                        let fast = if last > 100_000 { 500 } else { 1000 };
                        answer(&mut s, 200, &json!({"models": [{"name": "good:latest", "size": 1000, "size_vram": fast}]}).to_string()).await;
                    }
                    "/api/version" => answer(&mut s, 200, "{}").await,
                    "/api/chat" => {
                        asks.lock().unwrap().push(body.clone());
                        let said = body["messages"][0]["content"].as_str().unwrap_or("").to_string();
                        if said == "too long" {
                            return answer(&mut s, 400, r#"{"error":"request (9 tokens) exceeds the available context size (8 tokens)"}"#).await;
                        }
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\n\r\n").await;
                        if said == "forever" {
                            loop {
                                if s.write_all(b"{\"message\":{\"content\":\"a\"},\"done\":false}\n").await.is_err() {
                                    asks.lock().unwrap().push(json!("left"));
                                    return;
                                }
                                tokio::time::sleep(Duration::from_millis(30)).await;
                            }
                        }
                        let lines = [json!({"message": {"content": "", "thinking": "hm"}, "done": false}), json!({"message": {"content": "héllo — 你好"}, "done": false}),
                            json!({"message": {"content": "", "tool_calls": [{"function": {"name": "sh", "arguments": {"cmd": "ls"}}}]}, "done": false}),
                            json!({"message": {"content": ""}, "done": true, "done_reason": "stop", "prompt_eval_count": 7, "eval_count": 3})];
                        let whole: Vec<u8> = lines.iter().flat_map(|l| format!("{l}\n").into_bytes()).collect();
                        let end = if said == "cut" { whole.len() / 2 } else { whole.len() };
                        // Seven bytes at a time: inside letters and lines.
                        for piece in whole[..end].chunks(7) {
                            let _ = s.write_all(piece).await;
                            let _ = s.flush().await;
                            tokio::time::sleep(Duration::from_millis(1)).await;
                        }
                    }
                    _ => answer(&mut s, 404, "{}").await,
                }
            });
        }
    });
    base
}

async fn lm_studio(asks: Log) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let asks = asks.clone();
            tokio::spawn(async move {
                let (line, body) = asked(&mut s).await;
                let body: Value = serde_json::from_str(&body).unwrap_or_default();
                match line.split(' ').nth(1).unwrap_or("") {
                    "/api/v1/models" => {
                        let copies: Vec<Value> = asks.lock().unwrap().iter().filter_map(|a| a.get("copy").cloned()).collect();
                        let gone: Vec<Value> = asks.lock().unwrap().iter().filter_map(|a| a.get("instance_id").cloned()).collect();
                        // It has loaded one by itself, as it does: too small.
                        let all: Vec<Value> = std::iter::once(json!({"id": "studio", "config": {"context_length": 8192}})).chain(copies).filter(|c| !gone.contains(&c["id"])).collect();
                        answer(&mut s, 200, &json!({"models": [
                            {"key": "studio", "type": "llm", "max_context_length": 200_000, "capabilities": {"trained_for_tool_use": true, "reasoning": {"default": "on"}}, "loaded_instances": all},
                            {"key": "plain", "type": "llm", "max_context_length": 200_000, "capabilities": {"trained_for_tool_use": false}, "loaded_instances": []},
                            {"key": "vectors", "type": "embedding", "max_context_length": 512}]}).to_string()).await;
                    }
                    "/api/v1/models/unload" => {
                        asks.lock().unwrap().push(body);
                        answer(&mut s, 200, "{}").await;
                    }
                    "/api/v1/models/load" => {
                        let context = body["context_length"].as_u64().unwrap();
                        if context > 100_000 {
                            return answer(&mut s, 500, r#"{"error":{"type":"model_load_failed","message":"insufficient system resources"}}"#).await;
                        }
                        asks.lock().unwrap().push(json!({"copy": {"id": "studio:2", "config": {"context_length": context}}}));
                        answer(&mut s, 200, r#"{"instance_id":"studio:2","status":"loaded"}"#).await;
                    }
                    "/v1/chat/completions" => {
                        asks.lock().unwrap().push(body.clone());
                        if body["stream"] != true {
                            return answer(&mut s, 200, r#"{"choices":[{"message":{"content":"whole"}}]}"#).await;
                        }
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await;
                        if body["messages"][0]["content"] == "too long" {
                            let _ = s.write_all(b"event: error\ndata: {\"error\":{\"message\":\"request (9 tokens) exceeds the available context size (8 tokens)\"}}\n\n").await;
                            return;
                        }
                        for piece in "data: {\"choices\":[{\"delta\":{\"content\":\"é你\"}}]}\n\ndata: [DONE]\n\n".as_bytes().chunks(5) {
                            let _ = s.write_all(piece).await;
                            let _ = s.flush().await;
                            tokio::time::sleep(Duration::from_millis(1)).await;
                        }
                    }
                    _ => answer(&mut s, 404, "{}").await,
                }
            });
        }
    });
    base
}

/// One that was added by address: nothing without its key, which it logs.
async fn own_server(asks: Log) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut head = [0u8; 4096];
            let n = s.peek(&mut head).await.unwrap_or(0);
            let has_key = String::from_utf8_lossy(&head[..n]).to_lowercase().contains("authorization: bearer s3cret");
            let (line, body) = asked(&mut s).await;
            let body: Value = serde_json::from_str(&body).unwrap_or_default();
            if !has_key {
                answer(&mut s, 401, r#"{"error":{"message":"no"}}"#).await;
                continue;
            }
            match line.split(' ').nth(1).unwrap_or("") {
                "/v1/models" => answer(&mut s, 200, &json!({"data": [{"id": "org/big", "max_model_len": 100_000}, {"id": "org/small", "max_model_len": 4096}, {"id": "org/quiet"}, {"id": "org/no-tools", "max_model_len": 100_000}]}).to_string()).await,
                "/v1/chat/completions" if body["model"] == "org/no-tools" => answer(&mut s, 400, r#"{"error":{"message":"auto tool choice requires --enable-auto-tool-choice"}}"#).await,
                "/v1/chat/completions" => {
                    asks.lock().unwrap().push(body);
                    let _ = s.write_all("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"mine\"}}]}\n\ndata: [DONE]\n\n".as_bytes()).await;
                }
                _ => answer(&mut s, 404, "{}").await,
            }
        }
    });
    base
}

struct Server {
    base: String,
    /// What was picked, as the server got it.
    picked: Log,
    /// To the computer, by the connection there is now.
    down: Arc<Mutex<Option<mpsc::UnboundedSender<Message>>>>,
    up: Later<mpsc::UnboundedReceiver<Value>>,
}

impl Server {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (picked, down): (Log, _) = (Log::default(), Arc::new(Mutex::new(None)));
        let (tx, up) = mpsc::unbounded_channel();
        let (rows, to) = (picked.clone(), down.clone());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let (rows, to, tx) = (rows.clone(), to.clone(), tx.clone());
                tokio::spawn(async move {
                    let mut head = [0u8; 2048];
                    let n = s.peek(&mut head).await.unwrap_or(0);
                    let first = String::from_utf8_lossy(&head[..n]).lines().next().unwrap_or("").to_string();
                    if first.contains("/ws/") {
                        assert!(first.contains("/ws/org/local-models/") && first.contains("api_key=key"), "{first}");
                        let (mut write, mut read) = tokio_tungstenite::accept_async(s).await.unwrap().split();
                        let (d, mut out) = mpsc::unbounded_channel::<Message>();
                        *to.lock().unwrap() = Some(d);
                        loop {
                            tokio::select! {
                                m = out.recv() => match m {
                                    Some(Message::Close(_)) | None => return,
                                    Some(m) => { let _ = write.send(m).await; }
                                },
                                m = read.next() => match m {
                                    Some(Ok(Message::Text(t))) => { let _ = tx.send(serde_json::from_str(&t).unwrap()); }
                                    Some(Ok(_)) => {}
                                    _ => return,
                                },
                            }
                        }
                    }
                    let (line, body) = asked(&mut s).await;
                    let list = |rows: &Log| json!({"models": *rows.lock().unwrap()}).to_string();
                    if line.starts_with("POST") {
                        let b: Value = serde_json::from_str(&body).unwrap();
                        let id = if b["model"] == "studio" { 1001 } else if b["model"].as_str().unwrap().starts_with("org/") { 1002 } else { 1000 };
                        let row = json!({"id": id, "model": b["model"], "device": b["device"], "context_length": b["context_length"]});
                        rows.lock().unwrap().push(row.clone());
                        answer(&mut s, 200, &row.to_string()).await;
                    } else {
                        answer(&mut s, 200, &list(&rows)).await;
                    }
                });
            }
        });
        Self { base, picked, down, up: Later::new(up) }
    }

    async fn send(&self, frame: Value) {
        for _ in 0..200 {
            if let Some(d) = self.down.lock().unwrap().as_ref().filter(|d| !d.is_closed()) {
                d.send(Message::Text(frame.to_string())).unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the computer didn't connect");
    }

    async fn ask(&self, id: &str, model: &str, said: &str, stream: bool) {
        let body = json!({"model": model, "stream": stream, "think": true, "messages": [{"role": "user", "content": said}]}).to_string();
        self.send(json!({"type": "request", "id": id, "body": body})).await;
    }

    /// The frames of an answer to its end, and that none is missing.
    async fn answer(&self, id: &str) -> (Vec<Value>, String) {
        let (mut frames, mut text) = (Vec::new(), String::new());
        loop {
            let f = tokio::time::timeout(Duration::from_secs(20), self.up.lock().await.recv()).await.expect("an answer").unwrap();
            if f["id"] != id || f["event"] == "wait" {
                continue;
            }
            assert_eq!(f["seq"].as_u64(), Some(frames.len() as u64), "{f}");
            text.push_str(f["data"].as_str().unwrap_or(""));
            let is_last = f["event"] == "end" || f["event"] == "error";
            frames.push(f);
            if is_last {
                return (frames, text);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn from_a_request_to_its_answer() {
    let home = std::env::temp_dir().join(format!("local-link-{}", uuid::Uuid::new_v4()));
    std::env::set_var("STROBES_AI_HOME", &home);
    let (asks, studio): (Log, Log) = Default::default();
    std::env::set_var("OLLAMA_HOST", ollama(asks.clone()).await);
    std::env::set_var("LMSTUDIO_HOST", lm_studio(studio.clone()).await);
    let server = Server::start().await;
    let profile = Profile { base_url: server.base.clone(), org_id: "org".into(), master_key: "key".into(), ..Default::default() };
    let api = ApiClient::new(profile.clone()).unwrap();

    // What there is, and why some can't be used. Those that run elsewhere aren't here.
    let found = local_models::find().await;
    let of = |n: &str| found.iter().find(|m| m.name == n).map(|m| m.problem.is_none());
    assert_eq!((of("good:latest"), of("small:latest"), of("studio"), of("plain")), (Some(true), Some(false), Some(true), Some(false)), "{found:?}");
    assert_eq!((of("far:cloud"), of("embed:latest"), of("vectors")), (None, None, None));
    assert!(local_models::pick(&api, "small:latest").await.is_err());
    assert!(local_models::pick(&api, "nothing").await.is_err());

    let serving = local_models::Serving::start(profile);
    assert!(serving.picked(&api).await.unwrap().is_empty());
    let good = local_models::pick(&api, "good:latest").await.unwrap();
    // The largest window was partly on the slow side; the next one fits.
    assert_eq!((good.id, good.context), (1000, 98_304));
    serving.add("good:latest", good);
    let studio_pick = local_models::pick(&api, "studio").await.unwrap();
    // Refused the largest; the small copy it had made way.
    assert_eq!((studio_pick.id, studio_pick.context), (1001, 98_304));
    assert!(studio.lock().unwrap().iter().any(|a| a["instance_id"] == "studio"));
    serving.add("studio", studio_pick);
    let rows = server.picked.lock().unwrap().clone();
    assert!(uuid::Uuid::parse_str(rows[0]["device"].as_str().unwrap()).is_ok() && rows[0]["device"] == rows[1]["device"]);

    // Ollama, as it is written.
    server.ask("a", "good:latest", "hi", true).await;
    let (frames, text) = server.answer("a").await;
    assert_eq!((&frames[0]["event"], &frames[0]["content_type"]), (&json!("start"), &json!("text/event-stream")));
    for part in ["\"reasoning\":\"hm\"", "héllo — 你好", "\"arguments\":\"{\\\"cmd\\\":\\\"ls\\\"}\"", "\"finish_reason\":\"tool_calls\"", "\"total_tokens\":10", "data: [DONE]"] {
        assert!(text.contains(part), "{part} in {text}");
    }
    let last = asks.lock().unwrap().last().unwrap().clone();
    assert_eq!((&last["options"]["num_ctx"], &last["truncate"], &last["think"]), (&json!(98_304), &json!(false), &json!(true)));

    // All at once.
    server.ask("b", "good:latest", "hi", false).await;
    let (frames, text) = server.answer("b").await;
    assert_eq!(frames[0]["content_type"], "application/json");
    let whole: Value = serde_json::from_str(&text).unwrap();
    assert_eq!((&whole["choices"][0]["message"]["content"], &whole["usage"]["total_tokens"]), (&json!("héllo — 你好"), &json!(10)));

    // What goes wrong is said, and half an answer is never taken for one.
    server.ask("c", "good:latest", "too long", true).await;
    let (frames, _) = server.answer("c").await;
    assert_eq!((frames.len(), &frames[0]["status"]), (1, &json!(400)));
    assert!(frames[0]["message"].as_str().unwrap().starts_with("context_length_exceeded"));
    server.ask("d", "good:latest", "cut", true).await;
    assert_eq!(server.answer("d").await.0.last().unwrap()["event"], "error");
    // Not picked, though it is there.
    server.ask("e", "small:latest", "hi", true).await;
    assert_eq!(server.answer("e").await.0[0]["status"], 403);

    // A server of one's own, with a key.
    let own_asks = Log::default();
    let own = own_server(own_asks.clone()).await;
    let says = |r: anyhow::Result<Option<String>>| r.unwrap_err().to_string();
    assert!(model_servers::look(&own, "").await.unwrap_err().to_string().contains("needs an API key"));
    assert!(model_servers::look(&own, "wrong").await.unwrap_err().to_string().contains("refused this API key"));
    let looked = model_servers::look(&own, " s3cret ").await.unwrap();
    assert_eq!((looked.url.as_str(), looked.models.len(), looked.models[0].context), (format!("{own}/v1").as_str(), 4, Some(100_000)));
    assert!(says(model_servers::add(&own, "s3cret", "org/small", Some(100_000)).await).contains("at least 65536"));
    assert!(says(model_servers::add(&own, "s3cret", "org/quiet", None).await).contains("how much"));
    assert!(says(model_servers::add(&own, "s3cret", "org/none", None).await).contains("has no model"));
    assert!(says(model_servers::add(&own, "s3cret", "org/no-tools", None).await).contains("--enable-auto-tool-choice"));
    assert!(says(model_servers::add("127.0.0.1:1", "", "m", None).await).contains("Is the server running"));
    assert!(model_servers::all().is_empty());
    let name = model_servers::add(&own, "s3cret", "org/big", None).await.unwrap().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(home.join("model-servers.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let mine = local_models::pick(&api, &name).await.unwrap();
    assert_eq!((mine.id, mine.context), (1002, 100_000));
    serving.add(&name, mine);
    server.ask("own", &name, "hi", true).await;
    assert!(server.answer("own").await.1.contains("mine"));
    let last = own_asks.lock().unwrap().last().unwrap().clone();
    assert!(last["model"] == "org/big" && last["think"].is_null());
    // Neither the key nor the way there goes to the Strobes server.
    let sent = server.picked.lock().unwrap().last().unwrap().to_string();
    assert!(!sent.contains("s3cret") && !sent.contains("http"), "{sent}");
    model_servers::remove(&name).unwrap();
    server.ask("own2", &name, "hi", true).await;
    assert!(server.answer("own2").await.0[0]["message"].as_str().unwrap().contains("was removed"));

    // LM Studio, whose letters may come in halves too.
    server.ask("f", "studio", "hi", true).await;
    let (_, text) = server.answer("f").await;
    assert_eq!(text, "data: {\"choices\":[{\"delta\":{\"content\":\"é你\"}}]}\n\ndata: [DONE]\n\n");
    server.ask("g", "studio", "hi", false).await;
    let (frames, text) = server.answer("g").await;
    assert_eq!((&frames[0]["content_type"], text.contains("whole")), (&json!("application/json"), true));
    server.ask("f2", "studio", "too long", true).await;
    let (frames, _) = server.answer("f2").await;
    assert_eq!((&frames[0]["status"], frames[0]["message"].as_str().unwrap().starts_with("context_length_exceeded")), (&json!(400), true));
    let studio_asks = studio.lock().unwrap().clone();
    assert_eq!(studio_asks.iter().filter(|a| a["copy"].is_object()).count(), 1, "loaded once");
    let chats: Vec<&Value> = studio_asks.iter().filter(|a| a["messages"].is_array()).collect();
    assert!(chats.len() == 3 && chats.iter().all(|b| b["think"].is_null() && b["model"] == "studio:2"));

    // Stopped: the model is let go.
    server.ask("h", "good:latest", "forever", true).await;
    while server.up.lock().await.recv().await.unwrap()["event"] != "data" {}
    server.send(json!({"type": "cancel", "id": "h"})).await;
    for n in 0.. {
        if asks.lock().unwrap().iter().any(|a| a == "left") {
            break;
        }
        assert!(n < 200, "the model goes on");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The connection breaks: another one is made, and it goes on there.
    server.ask("i", "good:latest", "forever", true).await;
    while server.up.lock().await.recv().await.unwrap()["id"] != "i" {}
    server.down.lock().unwrap().take().unwrap().send(Message::Close(None)).unwrap();
    // Asked for something begun that it knows, it goes on; else it says so.
    server.send(json!({"type": "request", "id": "i", "body": "{}", "begun": true})).await;
    server.send(json!({"type": "request", "id": "j", "body": "{}", "begun": true})).await;
    let (mut goes_on, mut is_gone) = (false, false);
    while !(goes_on && is_gone) {
        let f = tokio::time::timeout(Duration::from_secs(20), async { server.up.lock().await.recv().await.unwrap() }).await.unwrap();
        goes_on |= f["id"] == "i" && f["event"] == "data";
        is_gone |= f["id"] == "j" && f["event"] == "gone";
        assert!(!(f["id"] == "i" && f["event"] == "gone"));
    }

    // Signed out: nothing answers any more.
    drop(serving);
    let left = asks.lock().unwrap().iter().filter(|a| *a == "left").count();
    for n in 0.. {
        if asks.lock().unwrap().iter().filter(|a| *a == "left").count() > left {
            break;
        }
        assert!(n < 200, "it still answers after signing out");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = std::fs::remove_dir_all(home);
}

/// The same with the real Ollama, wherever it runs:
///
///   STROBES_TEST_MODEL=llama3.2:1b cargo test --test local_models_link -- --ignored
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Ollama and a model"]
async fn with_a_real_model() {
    let Ok(model) = std::env::var("STROBES_TEST_MODEL") else { return };
    let home = std::env::temp_dir().join(format!("local-real-{}", uuid::Uuid::new_v4()));
    std::env::set_var("STROBES_AI_HOME", &home);
    let server = Server::start().await;
    let profile = Profile { base_url: server.base.clone(), org_id: "org".into(), master_key: "key".into(), ..Default::default() };
    let api = ApiClient::new(profile.clone()).unwrap();
    println!("{:?}", local_models::find().await);
    let picked = local_models::pick(&api, &model).await.unwrap();
    println!("{picked:?}");
    assert!(picked.context >= local_models::LEAST_CONTEXT);
    let serving = local_models::Serving::start(profile);
    serving.add(&model, picked);

    let until_done = |id: &'static str| {
        let server = &server;
        async move {
            let (mut text, mut last) = (String::new(), Value::Null);
            while last["event"] != "end" && last["event"] != "error" {
                last = tokio::time::timeout(Duration::from_secs(300), async { server.up.lock().await.recv().await.unwrap() }).await.expect("a word from it");
                if last["id"] == id {
                    text.push_str(last["data"].as_str().unwrap_or(""));
                }
            }
            (last, text)
        }
    };
    server.ask("a", &model, "Say hello in one word.", true).await;
    let (last, text) = until_done("a").await;
    assert_eq!(last["event"], "end", "{last}");
    assert!(text.contains("\"content\":") && text.contains("\"total_tokens\":") && text.trim_end().ends_with("data: [DONE]"), "{text}");

    let tool = json!({"type": "function", "function": {"name": "run", "description": "Run a shell command", "parameters": {"type": "object", "properties": {"command": {"type": "string"}}, "required": ["command"]}}});
    let body = json!({"model": model, "stream": true, "temperature": 0, "seed": 1, "messages": [{"role": "user", "content": "Run the command 'whoami' with the tool."}], "tools": [tool]}).to_string();
    server.send(json!({"type": "request", "id": "b", "body": body})).await;
    let (last, text) = until_done("b").await;
    println!("{text}");
    assert_eq!(last["event"], "end", "{last}");
    assert!(text.contains("\"name\":\"run\"") && text.contains("\"finish_reason\":\"tool_calls\""), "{text}");

    // More than it can read is said, not cut.
    let long = "word ".repeat(picked.context as usize + 5000);
    server.ask("c", &model, &long, true).await;
    let (last, _) = until_done("c").await;
    assert_eq!(last["event"], "error");
    assert!(last["message"].as_str().unwrap().starts_with("context_length_exceeded"), "{last}");
    let _ = std::fs::remove_dir_all(home);
}
