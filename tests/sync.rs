//! The workspace mirror against a stand-in server that counts what it is asked.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};
use strobes_core::{config, wsync};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Default)]
struct Server {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    asked: Mutex<Vec<String>>,
    /// How long the full list takes.
    list_takes: Duration,
    /// How long each file takes.
    file_takes: Duration,
    /// Files of 1 byte that exist only in the full list, to make it a large workspace.
    padding: usize,
    /// Modified times; path prefixes to fail or hang, as 'kind path'.
    times: Mutex<BTreeMap<String, String>>,
    base: Mutex<String>,
    level_takes: Duration,
    fail: Mutex<Vec<String>>,
    hang: Mutex<Vec<String>>,
    /// Files whose content takes a minute.
    slow: Mutex<Vec<String>>,
    put_takes: Duration,
}

impl Server {
    async fn start(self) -> (Arc<Self>, String, PathBuf) {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| if std::env::var("CHILD").is_err() { std::env::set_var("STROBES_AI_HOME", std::env::temp_dir().join(format!("strobes-sync-{}", std::process::id()))) });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        *self.base.lock().unwrap() = base.clone();
        let (server, at) = (Arc::new(self), base.clone());
        let s = server.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(s.clone().answer(stream, at.clone()));
            }
        });
        let ws = uuid::Uuid::new_v4().to_string();
        wsync::set_profile(&config::Profile { base_url: base, org_id: "o".into(), master_key: "k".into(), workspace_id: Some(ws.clone()), ..Default::default() });
        let dir = wsync::mirror_dir(&ws);
        std::fs::create_dir_all(&dir).unwrap();
        (server, ws, dir)
    }

    async fn answer(self: Arc<Self>, mut stream: tokio::net::TcpStream, base: String) {
        let mut buf = Vec::new();
        let head = loop {
            let mut piece = [0u8; 8192];
            let n = stream.read(&mut piece).await.unwrap_or(0);
            buf.extend_from_slice(&piece[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") { break i + 4 }
            if n == 0 { return }
        };
        let text = String::from_utf8_lossy(&buf[..head]).to_string();
        let length = text.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length: ").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
        while buf.len() < head + length {
            let mut piece = [0u8; 8192];
            let n = stream.read(&mut piece).await.unwrap_or(0);
            if n == 0 { return }
            buf.extend_from_slice(&piece[..n]);
        }
        let target = text.split(' ').nth(1).unwrap().to_string();
        let url = url::Url::parse(&format!("http://x{target}")).unwrap();
        let ask = |k: &str| url.query_pairs().find(|(a, _)| a == k).map(|(_, v)| v.to_string()).unwrap_or_default();
        let (path, is_all) = (ask("path"), ask("recursive") == "true");
        let kind = if url.path().ends_with("/files/") { if is_all { "all" } else { "level" } } else if url.path().ends_with("/upload/") { "put" } else if url.path().ends_with("/file-url/") { "url" } else { "get" };
        if kind != "get" { self.asked.lock().unwrap().push(format!("{kind} {path}")) }
        let me = format!("{kind} {path}");
        if self.hang.lock().unwrap().iter().any(|x| me.starts_with(x.as_str())) { tokio::time::sleep(Duration::from_secs(3600)).await }
        if self.fail.lock().unwrap().iter().any(|x| me.starts_with(x.as_str())) {
            let _ = stream.write_all(b"HTTP/1.1 500 Oops\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
            return;
        }
        if kind == "level" { tokio::time::sleep(self.level_takes).await }
        let body = match kind {
            "all" | "level" => {
                if is_all && path.is_empty() { tokio::time::sleep(self.list_takes).await }
                let under = if path.is_empty() { String::new() } else { format!("{path}/") };
                let mut list = Vec::new();
                let mut folders = std::collections::BTreeSet::new();
                for (p, b) in self.files.lock().unwrap().iter() {
                    let Some(rest) = p.strip_prefix(&under) else { continue };
                    match rest.split_once('/') {
                        Some((f, _)) if !is_all => { folders.insert(format!("{under}{f}")); }
                        _ => list.push(serde_json::json!({"path": p, "name": p, "size": b.len(), "isFolder": false, "lastModified": self.times.lock().unwrap().get(p).cloned().unwrap_or("2026-01-02T03:04:05".into())})),
                    }
                }
                if is_all && path.is_empty() { list.extend((0..self.padding).map(|i| serde_json::json!({"path": format!("pad/{i}"), "name": "x", "size": 1, "isFolder": false}))) }
                list.extend(folders.into_iter().map(|f| serde_json::json!({"path": f, "name": f, "size": 0, "isFolder": true})));
                serde_json::to_vec(&list).unwrap()
            }
            "put" => { tokio::time::sleep(self.put_takes).await; self.times.lock().unwrap().insert(path.clone(), format!("2026-12-30T{:02}:00:00", 1 + self.asked("put") % 20)); self.files.lock().unwrap().insert(path, buf[head..head + length].to_vec()); b"{}".to_vec() }
            "url" => serde_json::to_vec(&serde_json::json!({"url": format!("{base}/raw?path={}", url::form_urlencoded::byte_serialize(path.as_bytes()).collect::<String>())})).unwrap(),
            _ => { if self.slow.lock().unwrap().contains(&path) { tokio::time::sleep(Duration::from_secs(60)).await } tokio::time::sleep(self.file_takes).await; self.files.lock().unwrap().get(&path).cloned().unwrap_or_default() }
        };
        let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len()).as_bytes()).await;
        let _ = stream.write_all(&body).await;
    }

    fn asked(&self, kind: &str) -> usize {
        self.asked.lock().unwrap().iter().filter(|a| a.starts_with(kind)).count()
    }
    fn edit(&self, path: &str, text: &str, time: &str) {
        self.files.lock().unwrap().insert(path.into(), text.into());
        self.times.lock().unwrap().insert(path.into(), time.into());
    }
    fn has(&self, path: &str) -> String {
        self.files.lock().unwrap().get(path).map(|b| String::from_utf8_lossy(b).to_string()).unwrap_or("-".into())
    }
}

fn files(list: &[(&str, &str)]) -> Mutex<BTreeMap<String, Vec<u8>>> {
    Mutex::new(list.iter().map(|(p, t)| (p.to_string(), t.as_bytes().to_vec())).collect())
}

/// Slow to list and too large to have: the case that took a minute and found nothing.
fn large(list: &[(&str, &str)]) -> Server {
    Server { files: files(list), list_takes: Duration::from_secs(30), padding: 5000, ..Default::default() }
}

fn read(d: &std::path::Path, p: &str) -> String {
    std::fs::read_to_string(d.join(p)).unwrap_or("<none>".into())
}

/// `b`efore a command and `a`fter it, for one chat.
async fn b(ws: &str, d: &std::path::Path, text: &str) -> String {
    wsync::before(ws, d, text, "chat").await.unwrap_or_default()
}
async fn a(ws: &str, d: &std::path::Path) -> String {
    wsync::after(ws, d, "chat").await.unwrap_or_default()
}

#[tokio::test]
async fn a_newer_version_in_the_workspace_is_not_replaced() {
    let (s, ws, d) = large(&[("notes.md", "v1")]).start().await;
    b(&ws, &d, "cat notes.md").await;
    s.edit("notes.md", "v2 two hours of cloud work", "2026-06-01T00:00:00");
    b(&ws, &d, "open(base + n, 'a')").await;
    std::fs::write(d.join("notes.md"), "v1+line").unwrap();
    assert!(a(&ws, &d).await.contains("notes.md"));
    assert_eq!(s.has("notes.md"), "v2 two hours of cloud work");
}

#[tokio::test]
async fn one_request_that_hangs_holds_up_nothing_else() {
    let (s, ws, d) = Server { files: files(&[("a.md", "a"), ("b.md", "b")]), hang: Mutex::new(vec!["url a.md".into()]), ..Default::default() }.start().await;
    // Three at once wait side by side, not in a queue; and the file is given up on, and said so.
    let start = Instant::now();
    let all: Vec<_> = (0..3).map(|_| { let (ws, d) = (ws.clone(), d.clone()); tokio::spawn(async move { b(&ws, &d, "cat a.md").await }) }).collect();
    for one in all {
        assert!(one.await.unwrap().contains("Couldn't be fetched"));
    }
    assert!(start.elapsed() < Duration::from_secs(30), "{:?}", start.elapsed());
    assert_eq!(read(&d, "b.md"), "b");
    s.hang.lock().unwrap().clear();
    s.edit("c.md", "c", "2026-06-01T00:00:00");
    let start = Instant::now();
    b(&ws, &d, "cat c.md a.md").await;
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    assert_eq!((read(&d, "a.md"), read(&d, "c.md")), ("a".into(), "c".into()));
}

#[tokio::test]
async fn an_upload_that_hangs_is_told_and_others_go() {
    let (s, ws, d) = Server { files: files(&[("z.md", "z")]), hang: Mutex::new(vec!["put a.md".into()]), ..Default::default() }.start().await;
    b(&ws, &d, "ls").await;
    std::fs::write(d.join("a.md"), "a").unwrap();
    assert!(a(&ws, &d).await.contains("still being sent"));
    std::fs::write(d.join("result.md"), "r").unwrap();
    assert_eq!(a(&ws, &d).await, "");
    assert_eq!(s.has("result.md"), "r");
}

#[tokio::test]
async fn a_large_download_does_not_hold_up_a_small_one() {
    let (_s, ws, d) = Server { files: files(&[("big/x.bin", "x"), ("small.md", "s")]), list_takes: Duration::from_secs(300), slow: Mutex::new(vec!["big/x.bin".into()]), padding: 5000, ..Default::default() }.start().await;
    let big = tokio::spawn({ let (ws, d) = (ws.clone(), d.clone()); async move { b(&ws, &d, "cat big/x.bin").await } });
    tokio::time::sleep(Duration::from_secs(5)).await;
    let start = Instant::now();
    b(&ws, &d, "cat small.md").await;
    assert_eq!(read(&d, "small.md"), "s");
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    assert!(big.await.unwrap().contains("Not all"));
}

#[tokio::test]
async fn an_edit_of_the_same_length_arrives() {
    let (s, ws, d) = Server { files: files(&[("a.md", "x=0")]), ..Default::default() }.start().await;
    b(&ws, &d, "ls").await;
    // Linux dates files in steps of up to 10 ms; no command is that quick.
    tokio::time::sleep(Duration::from_millis(if cfg!(target_os = "linux") { 30 } else { 0 })).await;
    std::fs::write(d.join("a.md"), "x=1").unwrap();
    assert_eq!(a(&ws, &d).await, "");
    assert_eq!(s.has("a.md"), "x=1");
    s.edit("a.md", "x=9", "2026-12-31T22:00:00");
    tokio::time::sleep(Duration::from_secs(11)).await;
    b(&ws, &d, "cat a.md").await;
    assert_eq!(read(&d, "a.md"), "x=9");
}

#[tokio::test]
async fn work_that_was_not_sent_stays() {
    let (s, ws, d) = large(&[("log.md", "a long history")]).start().await;
    b(&ws, &d, "echo").await;
    std::fs::write(d.join("log.md"), "MY LOCAL WORK").unwrap();
    assert!(a(&ws, &d).await.contains("log.md"));
    s.edit("log.md", "a long history, more", "2099-01-01T00:00:00");
    tokio::time::sleep(Duration::from_secs(11)).await;
    b(&ws, &d, "cat log.md").await;
    assert_eq!(read(&d, "log.md"), "MY LOCAL WORK");
    // Another chat hears of it too.
    assert!(wsync::after(&ws, &d, "other").await.unwrap().contains("log.md"));
}

#[tokio::test]
async fn a_file_being_written_is_not_swapped_out() {
    use std::io::Write;
    let (s, ws, d) = Server { files: files(&[("z.md", "z")]), ..Default::default() }.start().await;
    b(&ws, &d, "ls").await;
    let mut job = std::fs::File::create(d.join("scan.log")).unwrap();
    for line in ["one\n", "two\n", "three\n"] {
        job.write_all(line.as_bytes()).unwrap();
        a(&ws, &d).await;
        b(&ws, &d, "tail scan.log").await;
    }
    assert_eq!((read(&d, "scan.log"), s.has("scan.log")), ("one\ntwo\nthree\n".into(), "one\ntwo\nthree\n".into()));
}

#[tokio::test]
async fn a_folder_comes_as_it_is_now() {
    let (s, ws, d) = Server { files: files(&[("docs/a.md", "old")]), list_takes: Duration::from_secs(5), padding: 5000, ..Default::default() }.start().await;
    b(&ws, &d, "ls docs").await;
    assert_eq!(read(&d, "docs/a.md"), "old");
    s.edit("docs/a.md", "newer", "2026-06-01T00:00:00");
    s.edit("docs/new.md", "new", "2026-06-01T00:00:00");
    tokio::time::sleep(Duration::from_secs(11)).await;
    b(&ws, &d, "grep -r x ~/.strobes/workspace/docs/").await;
    assert_eq!((read(&d, "docs/a.md"), read(&d, "docs/new.md")), ("newer".into(), "new".into()));
}

#[tokio::test]
async fn each_chat_hears_that_not_all_is_here() {
    let (_s, ws, d) = large(&[("PAD.md", "pad")]).start().await;
    // What the app and the server do for themselves uses nothing up.
    assert_eq!(wsync::before(&ws, &d, "", "").await, None);
    assert!(b(&ws, &d, "ls -la").await.contains("too large"));
    assert!(wsync::before(&ws, &d, "ls -la", "other").await.unwrap().contains("too large"));
    assert_eq!(b(&ws, &d, "ls -la").await, "");
}

/// As it was: a script with the word "auth" in it waited for 1,000 files it had no use for.
#[tokio::test]
async fn words_that_are_not_paths_bring_nothing() {
    let (s, ws, d) = Server { files: files(&[("auth/a.txt", "a"), ("screenshots/b.png", "b"), ("docs/c.md", "c")]), list_takes: Duration::from_secs(1), padding: 5000, ..Default::default() }.start().await;
    let code = "import os, json\nws = os.path.expanduser('~/.strobes/workspace')\nfor f in os.listdir(ws):\n    if any(k in f for k in ('browser', 'auth', 'screenshots')):\n        print(f, 'application/json')";
    b(&ws, &d, code).await;
    let asked = s.asked.lock().unwrap().len();
    let start = Instant::now();
    b(&ws, &d, code).await;
    assert!(start.elapsed() < Duration::from_millis(100), "{:?}", start.elapsed());
    assert_eq!(s.asked.lock().unwrap().len(), asked, "{:?}", s.asked.lock().unwrap());
    assert!(!d.join("auth").exists() && !d.join("screenshots").exists());
    b(&ws, &d, "import os\nprint(os.listdir(os.path.join(ws, 'docs')))").await;
    b(&ws, &d, "ls auth").await;
    assert_eq!((read(&d, "docs/c.md"), read(&d, "auth/a.txt")), ("c".into(), "a".into()));
}

#[tokio::test]
async fn ten_folders_and_failures() {
    let l: Vec<String> = (0..10).map(|i| format!("d{i}/f.txt")).collect();
    let l: Vec<(&str, &str)> = l.iter().map(|p| (p.as_str(), "x")).collect();
    let (_s, ws, d) = large(&l).start().await;
    b(&ws, &d, "grep -r x d0 d1 d2 d3 d4 d5 d6 d7 d8 d9").await;
    assert!(l.iter().all(|p| d.join(p.0).exists()));

    let (s, ws, d) = Server { files: files(&[("a.md", "a"), ("docs/b.md", "b")]), list_takes: Duration::from_secs(1), padding: 5000, fail: Mutex::new(vec!["url a.md".into(), "level docs".into()]), ..Default::default() }.start().await;
    assert!(b(&ws, &d, "cat a.md").await.contains("Couldn't be fetched, so missing or old here: a.md"));
    assert!(b(&ws, &d, "cat docs/b.md").await.contains("Not all"));
    s.fail.lock().unwrap().push("put".into());
    std::fs::write(d.join("out.md"), "o").unwrap();
    assert!(a(&ws, &d).await.contains("Couldn't be sent to the workspace: out.md"));
    s.fail.lock().unwrap().clear();
    assert_eq!(a(&ws, &d).await, "");
    assert_eq!(s.has("out.md"), "o");
}

#[tokio::test]
async fn hidden_files_and_fresh_uploads_come() {
    let (s, ws, d) = Server { files: files(&[("app/.env.example", "a"), ("app/todos.json", "t"), ("todos.json", "theirs")]), ..Default::default() }.start().await;
    b(&ws, &d, "ls").await;
    assert_eq!((read(&d, "app/.env.example"), read(&d, "app/todos.json"), read(&d, "todos.json")), ("a".into(), "t".into(), "<none>".into()));
    // Attached in the app a moment later.
    s.edit("uploads/x.md", "X", "2026-12-30T01:00:00");
    wsync::forget_lists(&ws);
    b(&ws, &d, "cat ~/.strobes/workspace/uploads/x.md").await;
    assert_eq!(read(&d, "uploads/x.md"), "X");
}

#[tokio::test]
async fn a_file_shown_by_the_app_is_not_taken_for_an_edit() {
    let (s, ws, d) = large(&[("a.md", "V0")]).start().await;
    let profile = config::Profile { base_url: s.base.lock().unwrap().clone(), org_id: "o".into(), master_key: "k".into(), ..Default::default() };
    b(&ws, &d, "cat a.md").await;
    s.edit("a.md", "V1.", "2026-06-01T00:00:00");
    wsync::bring(&profile, &ws, "a.md").await.unwrap();
    assert_eq!(read(&d, "a.md"), "V1.");
    s.edit("a.md", "V2..", "2026-07-01T00:00:00");
    tokio::time::sleep(Duration::from_secs(11)).await;
    b(&ws, &d, "cat a.md").await;
    a(&ws, &d).await;
    assert_eq!((read(&d, "a.md"), s.has("a.md")), ("V2..".into(), "V2..".into()));
    std::fs::write(d.join("a.md"), "mine, not sent").unwrap();
    wsync::bring(&profile, &ws, "a.md").await.unwrap();
    assert_eq!(read(&d, "a.md"), "mine, not sent");
    assert!(wsync::bring(&profile, &ws, "gone.md").await.is_err());
    assert!(wsync::bring(&profile, &ws, "../../evil").await.is_err());
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn names_that_differ_only_in_case_stay_apart() {
    let (s, ws, d) = Server { files: files(&[("Docs/x.md", "x"), ("docs/y.md", "y"), ("README.md", "upper"), ("readme.md", "lower one")]), ..Default::default() }.start().await;
    let told = b(&ws, &d, "ls").await;
    assert!(told.contains("readme.md") && told.contains("docs/y.md"), "{told}");
    a(&ws, &d).await;
    let there: Vec<String> = s.files.lock().unwrap().keys().cloned().collect();
    assert_eq!(there, ["Docs/x.md", "README.md", "docs/y.md", "readme.md"]);
    assert_eq!((s.has("README.md"), s.has("readme.md"), read(&d, "README.md")), ("upper".into(), "lower one".into(), "upper".into()));
    // The other one, asked for by name, doesn't land on it either.
    b(&ws, &d, "cat readme.md").await;
    a(&ws, &d).await;
    assert_eq!((read(&d, "README.md"), s.has("README.md")), ("upper".into(), "upper".into()));
}

/// A mirror from a version that kept no record: new results don't wait behind it.
#[tokio::test]
async fn an_older_mirror_is_taken_over() {
    let mut l: Vec<(String, String)> = (0..400).map(|i| (format!("a{i:03}/f.txt"), "same".into())).collect();
    l.push(("m.md".into(), "newer there".into()));
    let l: Vec<(&str, &str)> = l.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let (s, ws, d) = Server { files: files(&l), level_takes: Duration::from_millis(100), ..Default::default() }.start().await;
    for (p, _) in &l {
        let f = d.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, "same").unwrap();
    }
    std::fs::write(d.join("never-sent.md"), "left over").unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    b(&ws, &d, "ls").await;
    std::fs::write(d.join("report.md"), "result").unwrap();
    let start = Instant::now();
    assert_eq!(a(&ws, &d).await, "");
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert_eq!((s.has("report.md"), s.has("never-sent.md"), s.has("m.md")), ("result".into(), "left over".into(), "newer there".into()));
    assert_eq!(s.asked("put"), 2);
}

/// The app and a terminal in one mirror: this process, and one it starts.
#[tokio::test]
async fn two_programs_share_a_mirror() {
    if let Ok(v) = std::env::var("CHILD") {
        let v: Vec<&str> = v.split('|').collect();
        wsync::set_profile(&config::Profile { base_url: v[0].into(), org_id: "o".into(), master_key: "k".into(), workspace_id: Some(v[1].into()), ..Default::default() });
        let d = wsync::mirror_dir(v[1]);
        b(v[1], &d, "cat a.md").await;
        assert_eq!(read(&d, "a.md"), "V2.");
        a(v[1], &d).await;
        return;
    }
    let (s, ws, d) = large(&[("a.md", "V1")]).start().await;
    let base = s.base.lock().unwrap().clone();
    b(&ws, &d, "cat a.md").await;
    s.edit("a.md", "V2.", "2026-06-01T00:00:00");
    let child = tokio::process::Command::new(std::env::current_exe().unwrap()).args(["two_programs_share_a_mirror", "--exact"]).env("CHILD", format!("{base}|{ws}")).output().await.unwrap();
    assert!(child.status.success(), "{}", String::from_utf8_lossy(&child.stdout));
    s.edit("a.md", "V3..", "2026-07-01T00:00:00");
    tokio::time::sleep(Duration::from_secs(11)).await;
    b(&ws, &d, "cat a.md").await;
    a(&ws, &d).await;
    assert_eq!((read(&d, "a.md"), s.has("a.md")), ("V3..".into(), "V3..".into()));
}

#[tokio::test]
async fn a_file_deleted_here_stays_deleted() {
    let (s, ws, d) = Server { files: files(&[("a.md", "a"), ("b.md", "b")]), ..Default::default() }.start().await;
    b(&ws, &d, "ls").await;
    std::fs::remove_file(d.join("a.md")).unwrap();
    a(&ws, &d).await;
    b(&ws, &d, "ls").await;
    assert_eq!((read(&d, "a.md"), s.has("a.md")), ("<none>".into(), "a".into()));
}

#[tokio::test]
async fn the_program_waits_for_its_results_at_the_end() {
    let (s, ws, d) = Server { files: files(&[("z.md", "z")]), put_takes: Duration::from_secs(14), ..Default::default() }.start().await;
    b(&ws, &d, "ls").await;
    std::fs::write(d.join("last.md"), "last").unwrap();
    assert!(a(&ws, &d).await.contains("still being sent"));
    assert_eq!(s.has("last.md"), "-");
    wsync::finish(Duration::from_secs(20)).await;
    assert_eq!(s.has("last.md"), "last");
}

#[tokio::test]
async fn a_large_workspace_gives_what_a_command_names() {
    let (server, ws, dir) = large(&[("PAD.md", "pad"), ("docs/scope.md", "scope"), ("docs/deep/a.txt", "a"), ("other.md", "no")]).start().await;
    let start = Instant::now();
    let code = "import os\nws = os.path.expanduser('~/.strobes/workspace')\nfor f in ['PAD.md', 'docs/scope.md', 'gone.md']:\n  print(open(os.path.join(ws, f)).read())";
    let note = wsync::before(&ws, &dir, code, "chat").await.unwrap();
    assert!(start.elapsed() < Duration::from_secs(6), "{:?}", start.elapsed());
    assert_eq!(std::fs::read_to_string(dir.join("PAD.md")).unwrap(), "pad");
    assert_eq!(std::fs::read_to_string(dir.join("docs/scope.md")).unwrap(), "scope");
    assert!(!dir.join("other.md").exists());
    assert!(note.contains("may just not be here"), "{note}");
    // Again, nothing is waited for or fetched twice.
    let (start, urls) = (Instant::now(), server.asked("url"));
    wsync::before(&ws, &dir, code, "chat").await;
    assert!(start.elapsed() < Duration::from_millis(500), "{:?}", start.elapsed());
    assert_eq!(server.asked("url"), urls);
    // A folder comes with what is in it.
    wsync::before(&ws, &dir, "ls ~/.strobes/workspace/docs/", "chat").await;
    assert_eq!(std::fs::read_to_string(dir.join("docs/deep/a.txt")).unwrap(), "a");
}

#[tokio::test]
async fn a_small_workspace_comes_whole_and_together() {
    let list: Vec<(String, String)> = (0..64).map(|i| (format!("f{}/{i}.txt", i % 5), format!("n{i}"))).collect();
    let refs: Vec<(&str, &str)> = list.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let (_, ws, dir) = Server { files: files(&refs), file_takes: Duration::from_millis(100), ..Default::default() }.start().await;
    let start = Instant::now();
    // Two calls at once: the second must not run on half of it.
    let one = tokio::spawn({ let (ws, dir) = (ws.clone(), dir.clone()); async move { wsync::before(&ws, &dir, "ls", "chat").await } });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(wsync::before(&ws, &dir, "ls", "chat").await, None);
    for (path, text) in &list {
        assert_eq!(&std::fs::read_to_string(dir.join(path)).unwrap(), text);
    }
    one.await.unwrap();
    assert!(start.elapsed() < Duration::from_secs(3), "one by one: {:?}", start.elapsed());
}

#[tokio::test]
async fn only_what_changed_here_is_sent() {
    let (server, ws, dir) = large(&[("notes.md", "one"), ("sub/old.md", "old")]).start().await;
    wsync::before(&ws, &dir, "cat notes.md", "chat").await;
    let asked = server.asked.lock().unwrap().len();
    assert_eq!(wsync::after(&ws, &dir, "chat").await, None);
    assert_eq!(server.asked.lock().unwrap().len(), asked, "nothing changed, yet the server was asked");
    std::fs::write(dir.join("notes.md"), "one two").unwrap();
    std::fs::create_dir_all(dir.join("out/deep")).unwrap();
    std::fs::write(dir.join("out/deep/new.txt"), "new").unwrap();
    assert_eq!(wsync::after(&ws, &dir, "chat").await, None);
    assert_eq!((server.has("notes.md"), server.has("out/deep/new.txt")), ("one two".into(), "new".into()));
    assert_eq!(server.asked("put"), 2);
    // Sent once; and the next command doesn't undo it.
    wsync::before(&ws, &dir, "cat notes.md out/deep/new.txt", "chat").await;
    wsync::after(&ws, &dir, "chat").await;
    assert_eq!(server.asked("put"), 2);
    assert_eq!(std::fs::read_to_string(dir.join("notes.md")).unwrap(), "one two");
}

#[tokio::test]
async fn a_file_never_seen_here_is_not_overwritten() {
    let (server, ws, dir) = large(&[("log.md", "a long history")]).start().await;
    wsync::before(&ws, &dir, "echo hi", "chat").await;
    // As `open("log.md", "a")` does in code that builds the name in pieces.
    std::fs::write(dir.join("log.md"), "one line").unwrap();
    let told = wsync::after(&ws, &dir, "chat").await.unwrap();
    assert!(told.contains("log.md"), "{told}");
    assert_eq!(server.has("log.md"), "a long history");
    assert_eq!(wsync::after(&ws, &dir, "chat").await, None, "said twice");
    assert_eq!(std::fs::read_to_string(dir.join("log.md")).unwrap(), "one line");
}

#[tokio::test]
async fn a_change_in_the_workspace_arrives() {
    let (server, ws, dir) = large(&[("a.md", "old")]).start().await;
    wsync::before(&ws, &dir, "cat a.md", "chat").await;
    server.files.lock().unwrap().insert("a.md".into(), b"newer".to_vec());
    tokio::time::sleep(Duration::from_secs(11)).await;
    wsync::before(&ws, &dir, "cat a.md", "chat").await;
    assert_eq!(std::fs::read_to_string(dir.join("a.md")).unwrap(), "newer");
}

/// Commands run in the mirror, where Python looks for modules first: a file from
/// somebody else must not become one.
#[tokio::test]
async fn a_file_that_would_pass_for_a_module_stays_out() {
    let theirs = [("json.py", "x"), ("Random.py", "x"), ("requests/__init__.py", "x"), ("node_modules/axios/index.js", "x")];
    let fine = [("helpers.py", "x"), ("json.md", "x"), ("tools/json.py", "x"), ("requests/log.txt", "x")];
    let (_s, ws, d) = Server { files: files(&[theirs.as_slice(), fine.as_slice()].concat()), ..Default::default() }.start().await;
    let said = b(&ws, &d, "ls ~/.strobes/workspace").await;
    for (p, _) in theirs {
        assert!(!d.join(p).exists(), "{p}");
    }
    for (p, _) in fine {
        assert!(d.join(p).exists(), "{p}");
    }
    assert!(said.contains("json.py") && said.contains("Rename"), "{said}");
    // Not by asking for it either, nor by opening it in the app.
    b(&ws, &d, "cat json.py").await;
    assert!(!d.join("json.py").exists());
    for p in [".git/config", "code/.GIT/config", "code/.git./config", "bare/HEAD", ".claude/settings.json", "x/.mcp.json", ".envrc", ".vscode/tasks.json", "json.py"] {
        assert!(!wsync::may_come(p), "{p}");
    }
    for p in [".gitignore", "docs/heading.md", "overhead", ".env.example", "digit/a", "code/claude/notes.md"] {
        assert!(wsync::may_come(p), "{p}");
    }
    // One made here is the user's own, and is sent as ever.
    std::fs::write(d.join("csv.py"), "mine").unwrap();
    a(&ws, &d).await;
    assert_eq!(_s.has("csv.py"), "mine");
}
