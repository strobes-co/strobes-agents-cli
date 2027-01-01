//! Local browser automation for the CLI_LOCAL `browser_*` tools, driving a
//! real Chrome/Chromium via the DevTools Protocol (chromiumoxide).
//!
//! When the agent (running in CLI_LOCAL mode) calls `browser_navigate`,
//! `browser_click`, etc., the pulse client routes them here so the user's
//! local browser is the agent's browser. A single persistent page is reused
//! across calls. Set `STROBES_AI_BROWSER_HEADLESS=1` for headless.

use anyhow::{anyhow, Result};
use base64::Engine;
use chromiumoxide::browser::Browser;
use chromiumoxide::page::Page;
use futures_util::StreamExt;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use tokio::sync::Mutex;

// --- Passive CDP network capture ---

const SKIP_EXTS: &[&str] = &[
    ".js", ".css", ".png", ".jpg", ".jpeg", ".gif", ".svg",
    ".ico", ".woff", ".woff2", ".ttf", ".eot", ".map",
];
const BODY_MAX: usize = 32 * 1024;

/// Truncate `s` to at most `max_bytes` bytes without splitting a multi-byte
/// UTF-8 character. A plain `&s[..max_bytes]` panics whenever the cut lands
/// mid-character — routine on any captured response body with non-ASCII
/// content (unicode text, emoji, …) once it crosses `BODY_MAX`.
fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod truncate_utf8_tests {
    use super::truncate_utf8;

    #[test]
    fn leaves_short_bodies_untouched() {
        assert_eq!(truncate_utf8("hello", 10), "hello");
    }

    #[test]
    fn does_not_panic_when_the_cut_lands_mid_character() {
        // A response body full of multi-byte chars, the way a real captured
        // network body with non-ASCII content (unicode text, emoji, a
        // non-English page) would be. Every offset near BODY_MAX must be
        // handled without panicking — this used to crash with "byte index N
        // is not a char boundary" on any body crossing the 32KB cutoff.
        let s = "€".repeat(20_000); // 3 bytes each, 60,000 bytes total
        for max in 32_760..32_775 {
            let out = truncate_utf8(&s, max);
            assert!(out.len() <= max);
        }
    }

    #[test]
    fn never_splits_a_multi_byte_character() {
        let s = "€".repeat(20_000);
        let out = truncate_utf8(&s, 32 * 1024);
        assert!(out.len() % 3 == 0, "must cut on a whole '€' (3 bytes)");
        assert!(std::str::from_utf8(out.as_bytes()).is_ok());
    }
}
const BODY_MIMES: &[&str] = &[
    "application/json",
    "application/xml",
    "application/x-www-form-urlencoded",
    "text/",
];

struct CaptureGuard {
    stop_tx: tokio::sync::oneshot::Sender<()>,
    result_rx: tokio::sync::oneshot::Receiver<Vec<Value>>,
}

impl CaptureGuard {
    async fn finish(self) -> Vec<Value> {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let _ = self.stop_tx.send(());
        self.result_rx.await.unwrap_or_default()
    }
}

async fn start_capture(page: &Page) -> Option<CaptureGuard> {
    use chromiumoxide::cdp::browser_protocol::network::{
        EnableParams, EventLoadingFinished, EventRequestWillBeSent, EventResponseReceived,
        GetResponseBodyParams,
    };

    let _ = page.execute(EnableParams::default()).await;

    let shared: Arc<StdMutex<Vec<Value>>> = Arc::new(StdMutex::new(Vec::new()));
    let cap = Arc::clone(&shared);
    let page_inner = page.clone();

    let mut req_ev = page.event_listener::<EventRequestWillBeSent>().await.ok()?;
    let mut resp_ev = page.event_listener::<EventResponseReceived>().await.ok()?;
    let mut fin_ev = page.event_listener::<EventLoadingFinished>().await.ok()?;

    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    let (result_tx, result_rx) = tokio::sync::oneshot::channel::<Vec<Value>>();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = &mut stop_rx => break,
                Some(ev) = req_ev.next() => {
                    let url = ev.request.url.clone();
                    if SKIP_EXTS.iter().any(|s| url.ends_with(s)) { continue; }
                    if url.starts_with("data:") || url.starts_with("blob:") || url.starts_with("chrome:") { continue; }
                    let entry = serde_json::json!({
                        "requestId": ev.request_id.inner(),
                        "method": &ev.request.method,
                        "url": url,
                        "headers": ev.request.headers.inner(),
                        "type": serde_json::to_value(&ev.r#type).unwrap_or_default(),
                        "body": "",
                        "bodyTruncated": false,
                    });
                    cap.lock().unwrap().push(entry);
                }
                Some(ev) = resp_ev.next() => {
                    let rid = ev.request_id.inner().clone();
                    let url = ev.response.url.clone();
                    let status = ev.response.status;
                    let mime = ev.response.mime_type.clone();
                    let resp_headers = ev.response.headers.inner().clone();
                    let mut entries = cap.lock().unwrap();
                    for entry in entries.iter_mut() {
                        if entry["requestId"].as_str() == Some(&rid)
                            || (entry["url"].as_str() == Some(&url) && entry.get("status").map_or(true, |s| s.is_null()))
                        {
                            entry["status"] = serde_json::json!(status);
                            entry["responseHeaders"] = resp_headers;
                            entry["mimeType"] = serde_json::json!(&mime);
                            break;
                        }
                    }
                }
                Some(ev) = fin_ev.next() => {
                    let rid = ev.request_id.inner().clone();
                    let mime_lc = cap.lock().unwrap()
                        .iter()
                        .find(|e| e["requestId"].as_str() == Some(&rid))
                        .and_then(|e| e["mimeType"].as_str().map(|s| s.to_lowercase()));
                    if let Some(mime) = mime_lc {
                        if BODY_MIMES.iter().any(|ok| mime.starts_with(ok)) {
                            if let Ok(resp) = page_inner.execute(
                                GetResponseBodyParams::new(ev.request_id.clone())
                            ).await {
                                let raw = resp.body.clone();
                                let decoded = if resp.base64_encoded {
                                    base64::engine::general_purpose::STANDARD
                                        .decode(&raw)
                                        .ok()
                                        .and_then(|b| String::from_utf8(b).ok())
                                        .unwrap_or(raw)
                                } else {
                                    raw
                                };
                                let truncated = decoded.len() > BODY_MAX;
                                let body_out = if truncated {
                                    truncate_utf8(&decoded, BODY_MAX).to_string()
                                } else {
                                    decoded
                                };
                                let mut entries = cap.lock().unwrap();
                                for entry in entries.iter_mut() {
                                    if entry["requestId"].as_str() == Some(&rid) {
                                        entry["body"] = serde_json::json!(body_out);
                                        entry["bodyTruncated"] = serde_json::json!(truncated);
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let _ = result_tx.send(shared.lock().unwrap().clone());
    });

    Some(CaptureGuard { stop_tx, result_rx })
}

// --- Pool-based session management ---
//
// Each concurrent browser operation is assigned its own slot — a Chrome process
// with a dedicated user-data-dir. Slots are managed entirely by the CLI:
//
//   • When a browser tool call arrives, `acquire_slot()` finds the first idle
//     slot or creates a brand-new one (new Chrome process + profile).
//   • The slot is marked busy for the duration of the call.
//   • `release_slot()` marks it idle again.
//
// This guarantees that N concurrent sub-agents (spawned via spawn_subagent)
// automatically get N isolated Chrome processes — no server-side agent ID
// required. Sequential calls within the same quiet period reuse an idle slot,
// preserving browsing state (cookies, session) across steps.

struct AgentSession {
    _browser: Browser,
    /// None when attached to the user's own Chrome (never kill that).
    _child: Option<std::process::Child>,
    page: Page,
}

impl Drop for AgentSession {
    fn drop(&mut self) {
        if let Some(c) = self._child.as_mut() {
            let _ = c.kill();
        }
    }
}

// --- User controls (/browser in the chat) ---

#[derive(Clone, Default)]
struct Mode {
    /// None → STROBES_AI_BROWSER_HEADLESS decides.
    headless: Option<bool>,
    /// DevTools endpoint of the user's own Chrome to drive instead of launching one.
    attach: Option<String>,
}

fn mode() -> &'static StdMutex<Mode> {
    static M: OnceLock<StdMutex<Mode>> = OnceLock::new();
    M.get_or_init(|| StdMutex::new(Mode { headless: None, attach: std::env::var("STROBES_AI_BROWSER_CDP").ok() }))
}

fn headless_now() -> bool {
    mode().lock().unwrap().headless.unwrap_or_else(|| std::env::var("STROBES_AI_BROWSER_HEADLESS").as_deref() == Ok("1"))
}

/// Close every browser the agent opened (attached Chrome is left running).
pub async fn close_all() -> usize {
    let state = pool().lock().await;
    let mut n = 0;
    for cell in &state.sessions {
        let mut g = cell.lock().await;
        if g.take().is_some() {
            n += 1;
        }
    }
    n
}

/// Show (headed) or hide (headless) the agent's browser. Takes effect on the
/// next launch, so running browsers are closed.
pub async fn set_headless(headless: bool) -> usize {
    mode().lock().unwrap().headless = Some(headless);
    close_all().await
}

/// Drive the user's own Chrome (started with --remote-debugging-port).
pub async fn attach(endpoint: &str) -> Result<String> {
    let ep = if endpoint.chars().all(|c| c.is_ascii_digit()) {
        format!("http://127.0.0.1:{endpoint}")
    } else {
        endpoint.trim_end_matches('/').to_string()
    };
    let v: Value = reqwest::get(format!("{ep}/json/version"))
        .await
        .map_err(|_| anyhow!(
            "no Chrome DevTools at {ep}. Start Chrome with remote debugging, e.g.\n  \
             \"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome\" --remote-debugging-port=9222 --user-data-dir=$HOME/.strobes-chrome"
        ))?
        .json()
        .await
        .unwrap_or_default();
    close_all().await;
    mode().lock().unwrap().attach = Some(ep.clone());
    Ok(v.get("Browser").and_then(|b| b.as_str()).unwrap_or("Chrome").to_string())
}

pub async fn detach() {
    mode().lock().unwrap().attach = None;
    close_all().await;
}

/// Open the agent's browser at `url` (visible), e.g. so the user can sign in
/// to a target; later browser_* calls reuse the session's cookies.
pub async fn open_for_user(url: &str) -> Result<()> {
    if mode().lock().unwrap().attach.is_none() && headless_now() {
        set_headless(false).await;
    }
    let (idx, cell) = acquire_slot().await;
    let res = async {
        let mut g = cell.lock().await;
        let s = ensure(&mut g, idx).await?;
        s.page.goto(url).await.map_err(|e| anyhow!("navigate failed: {e}"))?;
        let _ = s.page.bring_to_front().await;
        Ok::<(), anyhow::Error>(())
    }
    .await;
    release_slot(idx).await;
    res
}

/// One-paragraph status for `/browser`.
pub async fn status() -> String {
    let m = mode().lock().unwrap().clone();
    let how = match &m.attach {
        Some(ep) => format!("attached to your Chrome at {ep}"),
        None if headless_now() => "headless (hidden)".into(),
        None => "visible window".into(),
    };
    let state = pool().lock().await;
    let mut pages = Vec::new();
    for (i, cell) in state.sessions.iter().enumerate() {
        if let Ok(g) = cell.try_lock() {
            if let Some(s) = g.as_ref() {
                let url = s.page.url().await.ok().flatten().unwrap_or_default();
                pages.push(format!("#{} {}", i + 1, if url.is_empty() { "about:blank".into() } else { url }));
            }
        } else {
            pages.push(format!("#{} (busy)", i + 1));
        }
    }
    let open = if pages.is_empty() { "no browser open".to_string() } else { pages.join(" · ") };
    format!("browser: {how} · {open}")
}

struct PoolState {
    sessions: Vec<Arc<Mutex<Option<AgentSession>>>>,
    busy: Vec<bool>,
}

static POOL: OnceLock<Mutex<PoolState>> = OnceLock::new();

fn pool() -> &'static Mutex<PoolState> {
    POOL.get_or_init(|| {
        Mutex::new(PoolState {
            sessions: Vec::new(),
            busy: Vec::new(),
        })
    })
}

/// Acquire an idle slot, or create a new one if all are busy.
async fn acquire_slot() -> (usize, Arc<Mutex<Option<AgentSession>>>) {
    let mut state = pool().lock().await;
    for i in 0..state.busy.len() {
        if !state.busy[i] {
            state.busy[i] = true;
            return (i, state.sessions[i].clone());
        }
    }
    // All slots busy — spin up a new Chrome process for this concurrent call.
    let cell = Arc::new(Mutex::new(None::<AgentSession>));
    state.sessions.push(cell.clone());
    state.busy.push(true);
    (state.sessions.len() - 1, cell)
}

/// Return a slot to the idle pool.
async fn release_slot(index: usize) {
    let mut state = pool().lock().await;
    if let Some(b) = state.busy.get_mut(index) {
        *b = false;
    }
}

/// Grab a free TCP port by briefly binding to 0 then releasing it.
fn free_port() -> Result<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(l.local_addr()?.port())
}

/// Profile dir for a pool slot — each slot index gets its own subdirectory so
/// cookies, localStorage, and auth state are fully isolated between concurrent
/// browser sessions.
fn slot_profile_dir(slot_index: usize) -> PathBuf {
    if let Ok(base) = std::env::var("STROBES_AI_BROWSER_PROFILE") {
        return PathBuf::from(base).join(format!("slot-{slot_index}"));
    }
    crate::config::config_dir()
        .join("browser-profile")
        .join(format!("slot-{slot_index}"))
}

async fn ensure<'a>(guard: &'a mut Option<AgentSession>, slot_index: usize) -> Result<&'a mut AgentSession> {
    if guard.is_none() {
        let chrome = match find_chrome() {
            Some(p) => p,
            None => {
                if std::env::var("STROBES_AI_BROWSER_AUTOINSTALL").as_deref() == Ok("1") {
                    autoinstall_chrome().await.map_err(|e| {
                        anyhow!("Chrome auto-install failed: {e}\n\n{}", install_instructions())
                    })?
                } else {
                    return Err(anyhow!("{}", install_instructions()));
                }
            }
        };

        // Attached to the user's Chrome: drive it instead of launching one.
        let attach = mode().lock().unwrap().attach.clone();
        if let Some(ep) = attach {
            let (browser, mut handler) = Browser::connect(&ep).await
                .map_err(|e| anyhow!("couldn't attach to your Chrome at {ep}: {e} — /browser detach to go back"))?;
            tokio::spawn(async move {
                while let Some(_event) = handler.next().await {}
            });
            let page = browser.new_page("about:blank").await
                .map_err(|e| anyhow!("could not open a tab in your Chrome: {e}"))?;
            *guard = Some(AgentSession { _browser: browser, _child: None, page });
            return Ok(guard.as_mut().unwrap());
        }
        let headless = headless_now();
        let profile = slot_profile_dir(slot_index);
        let _ = std::fs::create_dir_all(&profile);

        // Kill any existing Chrome using this profile — on macOS a stale or
        // previous session's Chrome will "adopt" the new launch and never bind
        // our --remote-debugging-port.
        let _ = std::process::Command::new("pkill")
            .args(["-f", &format!("user-data-dir={}", profile.display())])
            .output();
        // Remove Chromium singleton lock files left by a killed instance so
        // Chrome doesn't try to forward to a dead process.
        for lock in &["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let _ = std::fs::remove_file(profile.join(lock));
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;

        let port = free_port()?;

        // Launch Chrome as a plain subprocess — no automation flags injected.
        // This keeps the TLS/H2 fingerprint clean so Akamai-class WAFs don't
        // block the connection the way they do when Playwright/chromiumoxide
        // launch Chrome (which always adds --enable-automation et al.).
        let mut cmd = std::process::Command::new(&chrome);
        cmd.arg(format!("--remote-debugging-port={port}"))
           .arg(format!("--user-data-dir={}", profile.display()))
           .arg("--no-first-run")
           .arg("--no-default-browser-check")
           .arg("--disable-dev-shm-usage")
           .arg("--disable-extensions");
        if headless {
            cmd.arg("--headless=new");
        }
        cmd.stdout(std::process::Stdio::null())
           .stderr(std::process::Stdio::null());
        let child = cmd.spawn().map_err(|e| anyhow!("failed to launch Chrome: {e}"))?;

        // Poll until Chrome's CDP endpoint is ready (usually < 1 s).
        let cdp_url = format!("http://127.0.0.1:{port}");
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if tokio::time::Instant::now() > deadline {
                return Err(anyhow!(
                    "Chrome CDP not ready after 15 s (port {port}, profile {})",
                    profile.display()
                ));
            }
            if reqwest::get(format!("{cdp_url}/json/version")).await.is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }

        let (browser, mut handler) = Browser::connect(&cdp_url).await
            .map_err(|e| anyhow!("CDP connect failed on port {port}: {e}"))?;
        tokio::spawn(async move {
            while let Some(_event) = handler.next().await {}
        });
        // Open the agent's single tab immediately so it's ready on first use.
        let page = browser.new_page("about:blank").await
            .map_err(|e| anyhow!("could not open initial tab: {e}"))?;
        *guard = Some(AgentSession { _browser: browser, _child: Some(child), page });
    }
    Ok(guard.as_mut().unwrap())
}

/// Where auto-installed Chrome for Testing lives.
fn chrome_cache_dir() -> PathBuf {
    crate::config::config_dir().join("chrome")
}

/// Chrome for Testing platform key + the binary path inside its zip.
fn cft_platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("mac-arm64"),
        ("macos", "x86_64") => Some("mac-x64"),
        ("linux", "x86_64") => Some("linux64"),
        ("windows", "x86_64") => Some("win64"),
        _ => None,
    }
}

fn cft_binary_rel(platform: &str) -> PathBuf {
    match platform {
        "mac-arm64" | "mac-x64" => PathBuf::from(format!("chrome-{platform}"))
            .join("Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"),
        "win64" => PathBuf::from("chrome-win64").join("chrome.exe"),
        _ => PathBuf::from(format!("chrome-{platform}")).join("chrome"),
    }
}

/// First Chrome/Chromium found: `STROBES_AI_CHROME`, our cached install, common
/// system locations, then `PATH`.
pub fn find_chrome() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("STROBES_AI_CHROME") {
        let p = PathBuf::from(p);
        if p.exists() {
            return Some(p);
        }
    }
    if let Some(plat) = cft_platform() {
        let p = chrome_cache_dir().join(cft_binary_rel(plat));
        if p.exists() {
            return Some(p);
        }
    }
    for p in system_candidates() {
        if p.exists() {
            return Some(p);
        }
    }
    for name in ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "chrome"] {
        if let Some(p) = which(name) {
            return Some(p);
        }
    }
    None
}

fn system_candidates() -> Vec<PathBuf> {
    match std::env::consts::OS {
        "macos" => vec![
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into(),
            "/Applications/Chromium.app/Contents/MacOS/Chromium".into(),
            "/Applications/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing".into(),
        ],
        "windows" => vec![
            r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe".into(),
        ],
        _ => vec![
            "/usr/bin/google-chrome".into(),
            "/usr/bin/google-chrome-stable".into(),
            "/usr/bin/chromium".into(),
            "/usr/bin/chromium-browser".into(),
            "/snap/bin/chromium".into(),
        ],
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let name = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    std::env::split_paths(&path)
        .map(|d| d.join(&name))
        .find(|p| p.is_file())
}

/// Platform-specific guidance returned when no browser is available.
fn install_instructions() -> String {
    let how = match std::env::consts::OS {
        "macos" => "Install Google Chrome:\n  • brew install --cask google-chrome\n  • or download https://www.google.com/chrome/",
        "windows" => "Install Google Chrome:\n  • winget install -e --id Google.Chrome\n  • or download https://www.google.com/chrome/",
        "linux" => "Install Chrome/Chromium:\n  • Debian/Ubuntu: sudo apt install -y chromium   (or google-chrome-stable)\n  • Fedora: sudo dnf install -y chromium\n  • or download https://www.google.com/chrome/",
        _ => "Install Google Chrome / Chromium from https://www.google.com/chrome/",
    };
    format!(
        "Google Chrome / Chromium is required for browser_* tools but none was found.\n\n{how}\n\n\
         Already installed elsewhere? Point at it: STROBES_AI_CHROME=/path/to/chrome\n\
         Or auto-download a self-contained Chrome for Testing: set STROBES_AI_BROWSER_AUTOINSTALL=1 and retry."
    )
}

/// Download + cache a self-contained Chrome for Testing build (opt-in).
async fn autoinstall_chrome() -> Result<PathBuf> {
    let plat = cft_platform().ok_or_else(|| {
        anyhow!("auto-install is unavailable on {}/{}", std::env::consts::OS, std::env::consts::ARCH)
    })?;
    let dest = chrome_cache_dir().join(cft_binary_rel(plat));
    if dest.exists() {
        return Ok(dest);
    }
    let manifest: Value = reqwest::get(
        "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json",
    )
    .await?
    .json()
    .await?;
    let url = manifest["channels"]["Stable"]["downloads"]["chrome"]
        .as_array()
        .and_then(|arr| arr.iter().find(|d| d["platform"].as_str() == Some(plat)))
        .and_then(|d| d["url"].as_str())
        .ok_or_else(|| anyhow!("no Chrome for Testing build for {plat}"))?
        .to_string();

    let bytes = reqwest::get(&url).await?.bytes().await?;
    let dir = chrome_cache_dir();
    std::fs::create_dir_all(&dir)?;
    let cursor = std::io::Cursor::new(bytes.to_vec());
    let mut zip = zip::ZipArchive::new(cursor)?;
    zip.extract(&dir)?;

    #[cfg(unix)]
    if dest.exists() {
        use std::os::unix::fs::PermissionsExt;
        let mut perm = std::fs::metadata(&dest)?.permissions();
        perm.set_mode(0o755);
        std::fs::set_permissions(&dest, perm)?;
    }
    if !dest.exists() {
        return Err(anyhow!("extracted Chrome for Testing but binary missing at {}", dest.display()));
    }
    Ok(dest)
}

fn s<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

/// Dispatch a `browser_*` command. Returns `(output, captured_network)` on success
/// or an error string on failure (incl. "Chrome not found").
///
/// Session slots are managed entirely by the local pool — no server-side agent
/// identifier is needed. Concurrent calls get separate Chrome processes; idle
/// slots are reused by sequential calls to preserve browsing state.
pub async fn handle(cmd: &str, input: &Value) -> std::result::Result<(String, Vec<Value>), String> {
    let (slot_index, cell) = acquire_slot().await;

    // Ensure Chrome is up for this slot, clone the page handle (cheap Arc).
    let page = {
        let mut guard = cell.lock().await;
        match ensure(&mut guard, slot_index).await {
            Ok(sess) => sess.page.clone(),
            Err(e) => {
                release_slot(slot_index).await;
                return Err(e.to_string());
            }
        }
    };

    let capture = start_capture(&page).await;
    let result = run(cmd, input, &page).await.map_err(|e| e.to_string());
    let captured = match capture {
        Some(g) => g.finish().await,
        None => vec![],
    };
    release_slot(slot_index).await;
    result.map(|output| (output, captured))
}

async fn run(cmd: &str, input: &Value, page: &Page) -> Result<String> {
    match cmd {
        "browser_init" => Ok("browser ready".into()),
        "browser_navigate" => {
            let url = {
                let u = s(input, "url");
                if u.is_empty() { "about:blank" } else { u }
            };
            page.goto(url).await?;
            let _ = page.wait_for_navigation().await;
            let title = page.get_title().await?.unwrap_or_default();
            let cur = page.url().await?.unwrap_or_default();
            Ok(format!("{title} — {cur}").trim_matches([' ', '—']).to_string())
        }
        "browser_snapshot" => {
            let js = r#"(() => {
                const out=[];
                document.querySelectorAll('a,button,input,textarea,select,[role],h1,h2,h3,label').forEach((el,i)=>{
                    if(i>300)return;
                    const tag=el.tagName.toLowerCase();
                    const t=(el.innerText||el.value||el.getAttribute('aria-label')||el.getAttribute('placeholder')||'').trim().slice(0,80);
                    const id=el.id?('#'+el.id):'';
                    out.push(tag+id+' :: '+t);
                });
                return out.join('\n');
            })()"#;
            let v: String = page.evaluate(js).await?.into_value().unwrap_or_default();
            let title = page.get_title().await?.unwrap_or_default();
            Ok(format!("# {title}\n{v}"))
        }
        "browser_click" => {
            let sel = s(input, "selector");
            page.find_element(sel).await?.click().await?;
            Ok(format!("clicked {sel}"))
        }
        "browser_type" => {
            let sel = s(input, "selector");
            let text = s(input, "text");
            let el = page.find_element(sel).await?;
            el.click().await?;
            el.type_str(text).await?;
            Ok(format!("typed into {sel}"))
        }
        "browser_scroll" => {
            let amount = input.get("amount").and_then(|v| v.as_i64()).unwrap_or(600);
            let dir = s(input, "direction");
            let dy = if dir == "up" { -amount } else { amount };
            page.evaluate(format!("window.scrollBy(0,{dy})")).await?;
            Ok(format!("scrolled {} {amount}px", if dir.is_empty() { "down" } else { dir }))
        }
        "browser_execute_script" => {
            let script = s(input, "script");
            let v: Value = page.evaluate(script).await?.into_value().unwrap_or(Value::Null);
            Ok(serde_json::to_string(&v).unwrap_or_default())
        }
        "browser_screenshot" => {
            let params = chromiumoxide::page::ScreenshotParams::builder().build();
            let png = page.screenshot(params).await?;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
            Ok(format!("data:image/png;base64,{b64}"))
        }
        "browser_get_cookies" => {
            let cookies = page.get_cookies().await?;
            Ok(serde_json::to_string(&cookies).unwrap_or_default())
        }
        other => Err(anyhow!("unknown browser command: {other}")),
    }
}
