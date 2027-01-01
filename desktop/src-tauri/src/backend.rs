//! What the page can ask for, without anything of the window in it, so it can be
//! tested against a stand-in server.

use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use strobes_core::api::ApiClient;
use strobes_core::auth::{DeviceLogin, Poll};
use strobes_core::config::{Config, Profile};
use strobes_core::pulse::{self, ConnectOptions, PulseHandle};
use strobes_core::{local_models, local_work, model_servers, jobs, pack, wsync};
use tokio::sync::mpsc;

use crate::chats::{Chats, Sink, Target};
use crate::handoff;
use crate::session::{self, ProfileInfo};

pub type Res<T> = Result<T, String>;

pub(crate) fn text(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

/// Longest text, and most rows, of one part of a tool's call or result.
const MAX_TEXT: usize = 40_000;
const MAX_ROWS: usize = 300;
/// The most the server gives at once.
const EVENTS_PAGE: u32 = 2000;
/// Longest file shown in the page.
const MAX_PREVIEW: usize = 400_000;
const MAX_PICTURE: usize = 15 << 20;

fn picture_kind(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

/// The path of the file with this name in a list of files; one in the top folder first.
fn newest_named(list: &Value, name: &str) -> Option<String> {
    let files = list.as_array()?.iter().filter(|f| f["isFolder"] != true && f["name"] == name);
    let best = files.max_by_key(|f| (f["path"] == name, f["lastModified"].as_str().unwrap_or("").to_string()))?;
    best["path"].as_str().map(String::from)
}
/// Where files added in the app go.
const UPLOADS: &str = "uploads";

struct Active {
    name: String,
    profile: Profile,
    api: Option<Arc<ApiClient>>,
}

impl Active {
    fn new(name: String, profile: Profile) -> Self {
        let api = profile.is_complete().then(|| ApiClient::new(profile.clone()).ok().map(Arc::new)).flatten();
        Self { name, profile, api }
    }
}

struct Working {
    profile: Profile,
    api: Arc<ApiClient>,
    /// Tells a terminal that this app serves the organization's workflows.
    _here: pulse::RunsHere,
}

pub struct Backend {
    active: RwLock<Active>,
    /// Answers for the models on this computer, for whoever is signed in.
    serving: Mutex<Option<(Profile, Arc<local_models::Serving>)>>,
    login: Mutex<Option<DeviceLogin>>,
    pub chats: Arc<Chats>,
    /// Accounts with a workflow that runs here, by organization: it goes on while
    /// another one is shown.
    working: Mutex<HashMap<String, Working>>,
    /// Held while the server is told that this computer is there.
    telling: tokio::sync::Mutex<()>,
    is_leaving: AtomicBool,
    /// Wakes `follow` when there is something new to look for.
    pub news: tokio::sync::Notify,
    /// One upload at a time: each looks for a free name first.
    uploading: tokio::sync::Mutex<()>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    signed_in: bool,
    current: String,
    org_id: String,
    profiles: Vec<ProfileInfo>,
    /// Ask before each action that needs approval; else they are approved as they come.
    ask_approvals: bool,
    /// The bundled security tools are installed.
    has_tools: bool,
    /// Agents' Chrome runs without a window.
    hide_browser: bool,
    /// New versions of the app come by themselves.
    updates_itself: bool,
    version: &'static str,
}

#[derive(Serialize)]
pub struct Login {
    pub link: String,
    pub code: String,
    /// Seconds between polls.
    pub interval: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    id: u32,
    thread_id: String,
    /// None for one whose task isn't known here any more.
    workspace_id: Option<String>,
    command: String,
    running: bool,
    stopped: bool,
    exit: Option<i32>,
    seconds: u64,
}

/// An http(s) address, normalized; anything else is refused.
pub fn web_url(raw: &str) -> Res<String> {
    let url = url::Url::parse(raw).map_err(|_| "That is not a web address.".to_string())?;
    if matches!(url.scheme(), "http" | "https") { Ok(url.into()) } else { Err("Only web links can be opened.".into()) }
}

pub fn uuid(id: &str) -> Res<String> {
    uuid::Uuid::parse_str(id).map(|u| u.hyphenated().to_string()).map_err(|_| "That is not a valid id.".into())
}

pub fn workspace_folder(workspace_id: &str) -> Res<PathBuf> {
    let dir = wsync::mirror_dir(&uuid(workspace_id)?);
    std::fs::create_dir_all(&dir).map_err(text)?;
    Ok(dir)
}

/// `path` inside `root`, with its folders made. Refuses to leave it, also
/// through a link something put there.
fn inside(root: &std::path::Path, path: &str) -> Res<PathBuf> {
    let refuse = || "This file can't be saved here.".to_string();
    let rel = std::path::Path::new(path);
    if path.is_empty() || !rel.components().all(|c| matches!(c, std::path::Component::Normal(_))) {
        return Err(refuse());
    }
    let dest = root.join(rel);
    let parent = dest.parent().ok_or_else(refuse)?;
    std::fs::create_dir_all(parent).map_err(text)?;
    let (real, home) = (parent.canonicalize().map_err(text)?, root.canonicalize().map_err(text)?);
    let is_link = std::fs::symlink_metadata(&dest).is_ok_and(|m| m.file_type().is_symlink());
    if !real.starts_with(home) || is_link { Err(refuse()) } else { Ok(dest) }
}

/// "scope.md", or "scope-2.md" when that is taken.
fn free_name(name: &str, taken: &[&str]) -> String {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let names = std::iter::once(name.to_string()).chain((2..).map(|n| format!("{stem}-{n}{ext}")));
    names.into_iter().find(|n| !taken.contains(&n.as_str())).unwrap_or_else(|| name.into())
}

/// An app started from the Finder or a menu gets neither the user's PATH nor a
/// useful working directory; agents' commands and MCP servers need the first,
/// and project files (STROBES.md, .strobes) are looked up from the second.
pub fn prepare_process() {
    if let Some(home) = dirs::home_dir() {
        let _ = std::env::set_current_dir(home);
    }
    session::apply_hide_browser();
    #[cfg(unix)]
    if let Some(path) = login_path() {
        std::env::set_var("PATH", path);
    }
}

#[cfg(unix)]
fn login_path() -> Option<String> {
    const MARK: &str = "__STROBES_PATH__";
    let shell = std::env::var("SHELL").ok().filter(|s| s.starts_with('/')).unwrap_or_else(|| "/bin/zsh".into());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let out = std::process::Command::new(shell)
            .args(["-ilc", &format!("printf '{MARK}%s{MARK}' \"$PATH\"")])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let _ = tx.send(out.ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()));
    });
    // A profile that waits for something must not hold up the window.
    let out = rx.recv_timeout(Duration::from_secs(3)).ok()??;
    out.split(MARK).nth(1).filter(|p| !p.is_empty()).map(String::from)
}

/// Cut what is too long to read, and leave the shape: the page draws from it.
fn trim(v: &mut Value) {
    match v {
        Value::String(s) if s.len() > MAX_TEXT => {
            let end = (0..=MAX_TEXT).rev().find(|i| s.is_char_boundary(*i)).unwrap_or(0);
            s.truncate(end);
            s.push_str("\n… (cut)");
        }
        Value::Array(a) => {
            a.truncate(MAX_ROWS);
            a.iter_mut().for_each(trim);
        }
        Value::Object(o) => o.values_mut().for_each(trim),
        _ => {}
    }
}

/// What the page shows of a saved event, or None for the server's own notes.
fn slim(mut e: Value) -> Option<Value> {
    let kind = e.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string();
    if matches!(kind.as_str(), "agent.input" | "seq.reserved") {
        return None;
    }
    for part in ["/payload/result", "/payload/arguments"] {
        if let Some(v) = e.pointer_mut(part) {
            trim(v);
        }
    }
    Some(e)
}

fn old_server(e: anyhow::Error) -> String {
    let e = text(e);
    if e.starts_with("HTTP 404") { "Your Strobes server needs an update before agents can use models on your computer.".into() } else { e }
}

fn is_evidence(id: &str) -> bool {
    id.strip_prefix("ev-").is_some_and(|hash| hash.len() == 12 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// A run that isn't there is named; a server older than this has no such address.
fn why_not_resumed(e: String) -> String {
    if e.starts_with("HTTP 404") && !e.contains("Run not found") {
        return "This server can’t resume a task from the app yet. Open it on the web and click “Resume run” there.".into();
    }
    e
}

impl Backend {
    pub fn new(sink: Arc<dyn Sink>) -> Self {
        let (name, profile) = session::initial();
        pulse::set_asks(pulse::Asks::Saved);
        Self::with_profile(sink, name, profile)
    }

    pub fn with_profile(sink: Arc<dyn Sink>, name: String, profile: Profile) -> Self {
        Self { active: RwLock::new(Active::new(name, profile)), serving: Mutex::new(None), login: Mutex::new(None), chats: Chats::new(sink), working: Mutex::default(), telling: Default::default(), is_leaving: AtomicBool::new(false), news: Default::default(), uploading: Default::default() }
    }

    fn profile(&self) -> Profile {
        self.active.read().unwrap_or_else(|e| e.into_inner()).profile.clone()
    }

    pub(crate) fn api(&self) -> Res<Arc<ApiClient>> {
        self.active.read().unwrap_or_else(|e| e.into_inner()).api.clone().ok_or_else(|| "Sign in first.".into())
    }

    /// None while signed out.
    pub fn client(&self) -> Option<Arc<ApiClient>> {
        self.api().ok()
    }

    fn switch(&self, name: &str) -> SessionInfo {
        let profile = Config::load().profile_for(name);
        *self.active.write().unwrap_or_else(|e| e.into_inner()) = Active::new(name.to_string(), profile);
        // Nothing goes on answering for the one before.
        *self.serving.lock().unwrap_or_else(|e| e.into_inner()) = None;
        session::remember(name);
        self.news.notify_one();
        self.session()
    }

    // ---- Models on this computer ----

    /// Starts to answer for them, if that isn't going on.
    pub fn serve_models(&self) -> Res<Arc<local_models::Serving>> {
        self.api()?;
        let profile = self.profile();
        let mut serving = self.serving.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((of, s)) = serving.as_ref() {
            if *of == profile {
                return Ok(s.clone());
            }
        }
        let s = Arc::new(local_models::Serving::start(profile.clone()));
        *serving = Some((profile, s.clone()));
        Ok(s)
    }

    /// What there is, with the id of those picked before. Those that aren't there
    /// now stay in it: a task on one must not go to another model unnoticed.
    pub async fn local_models(&self) -> Res<Vec<Value>> {
        let (api, serving) = (self.api()?, self.serve_models()?);
        let (found, picked) = tokio::join!(local_models::find(), serving.picked(&api));
        let mut picked = match picked {
            Ok(p) => p,
            // A server older than this.
            Err(e) if strobes_core::api::is_missing(&e) => return Ok(Vec::new()),
            Err(e) => return Err(text(e)),
        };
        let mut all: Vec<Value> = found
            .iter()
            .map(|m| json!({"name": m.name, "id": picked.remove(&m.name).map(|p| p.id), "runner": m.runner, "problem": m.problem}))
            .collect();
        let mut gone: Vec<_> = picked.into_iter().collect();
        gone.sort_by(|a, b| a.0.cmp(&b.0));
        all.extend(gone.into_iter().map(|(name, p)| {
            let was_added = name.ends_with(')');
            let problem = if was_added { "You removed this server." } else { "Not running. Start Ollama or LM Studio to use it." };
            json!({"name": name, "id": p.id, "runner": null, "problem": problem, "isRemoved": was_added})
        }));
        Ok(all)
    }

    /// Those that were added, without their keys.
    pub fn model_servers(&self) -> Vec<Value> {
        model_servers::all().iter().map(|s| json!({"name": s.name(), "hasKey": !s.key.is_empty()})).collect()
    }

    pub async fn look_at_model_server(&self, url: &str, key: &str) -> Res<Value> {
        // Said before the person fills in more.
        let api = self.api()?;
        self.serve_models()?.picked(&api).await.map_err(old_server)?;
        model_servers::look(url, key).await.map(|l| json!(l)).map_err(text)
    }

    pub async fn add_model_server(&self, url: &str, key: &str, model: &str, context: Option<u64>) -> Res<Option<String>> {
        model_servers::add(url, key, model, context).await.map_err(text)
    }

    pub fn remove_model_server(&self, name: &str) -> Res<Vec<Value>> {
        model_servers::remove(name).map_err(text)?;
        Ok(self.model_servers())
    }

    pub async fn use_local_model(&self, name: &str) -> Res<i64> {
        let (api, serving) = (self.api()?, self.serve_models()?);
        let picked = local_models::pick(&api, name).await.map_err(old_server)?;
        serving.add(name, picked);
        Ok(picked.id)
    }

    // ---- Session ----

    /// Empty while nobody is signed in.
    pub fn org_id(&self) -> String {
        let a = self.active.read().unwrap_or_else(|e| e.into_inner());
        if a.api.is_some() { a.profile.org_id.clone() } else { String::new() }
    }

    pub fn session(&self) -> SessionInfo {
        let a = self.active.read().unwrap_or_else(|e| e.into_inner());
        SessionInfo {
            signed_in: a.api.is_some(),
            current: a.name.clone(),
            org_id: a.profile.org_id.clone(),
            profiles: session::profiles(),
            ask_approvals: Config::asks_approvals(),
            has_tools: pack::find_pack().is_some(),
            hide_browser: session::hides_browser(),
            updates_itself: session::updates_itself(),
            version: env!("CARGO_PKG_VERSION"),
        }
    }

    pub fn use_profile(&self, name: &str) -> Res<SessionInfo> {
        if !Config::load().tenants().iter().any(|t| t == name) {
            return Err(format!("There is no profile named {name}."));
        }
        Ok(self.switch(name))
    }

    pub async fn login_start(&self, url: &str) -> Res<Login> {
        let url = if url.trim().is_empty() { "https://app.strobes.co" } else { url.trim() };
        let web = std::env::var("STROBES_WEB_URL").ok().filter(|w| !w.is_empty());
        let insecure = std::env::var("STROBES_INSECURE").is_ok();
        let login = DeviceLogin::start(url, web.as_deref(), insecure).await.map_err(text)?;
        let info =
            Login { link: login.link.clone(), code: login.user_code.clone(), interval: login.interval.as_secs() };
        *self.login.lock().unwrap_or_else(|e| e.into_inner()) = Some(login);
        Ok(info)
    }

    pub async fn login_poll(&self) -> Res<Option<SessionInfo>> {
        let current = || self.login.lock().unwrap_or_else(|e| e.into_inner());
        let login = current().clone().ok_or("The sign-in was cancelled.")?;
        match login.poll().await {
            Ok(Poll::Pending) => Ok(None),
            Ok(Poll::Authorized(creds)) => {
                // Cancelled while the answer was on its way.
                if current().take().is_none_or(|l| l.user_code != login.user_code) {
                    return Err("The sign-in was cancelled.".into());
                }
                let name = session::save_device_login(&login, &creds).map_err(text)?;
                let session = self.switch(&name);
                self.chats.renew(&self.profile()).await;
                Ok(Some(session))
            }
            Err(e) => {
                current().take();
                Err(text(e))
            }
        }
    }

    pub fn login_cancel(&self) {
        self.login.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    pub async fn login_key(&self, url: &str, org_id: &str, key: &str) -> Res<SessionInfo> {
        let profile = session::key_profile(url, &uuid(org_id.trim())?, key);
        if profile.master_key.is_empty() {
            return Err("Paste a MasterKey.".into());
        }
        let api = ApiClient::new(profile.clone()).map_err(text)?;
        api.cli_json("GET", "/cli/workspaces/?limit=1", None).await.map_err(text)?;
        let name = session::save_key_profile(profile).map_err(text)?;
        let session = self.switch(&name);
        self.chats.renew(&self.profile()).await;
        Ok(session)
    }

    pub fn sign_out(&self) -> Res<SessionInfo> {
        let name = self.active.read().unwrap_or_else(|e| e.into_inner()).name.clone();
        let profile = self.profile();
        self.working().remove(&profile.org_id);
        self.chats.sign_out(&profile);
        session::sign_out(&name).map_err(text)?;
        let next = Config::load().tenants().into_iter().next().unwrap_or(name);
        Ok(self.switch(&next))
    }

    pub fn set_ask_approvals(&self, ask: bool) -> Res<SessionInfo> {
        Config::update(|cfg| cfg.approvals = if ask { "ask".into() } else { String::new() }).map_err(text)?;
        pulse::set_asks(pulse::Asks::Saved);
        Ok(self.session())
    }

    // ---- Reading ----

    /// All workspaces, the ones opened most recently on this machine first.
    pub async fn workspaces(&self) -> Res<Value> {
        let mut all = self.api()?.list_workspaces().await.map_err(text)?;
        let cfg = Config::load();
        all.sort_by_key(|w| std::cmp::Reverse(cfg.workspace_last_opened(&w.id)));
        Ok(json!(all
            .iter()
            .map(|w| json!({
                "id": w.id, "name": w.name, "status": w.status, "created_at": w.created_at,
                "last_opened": cfg.workspace_last_opened(&w.id),
            }))
            .collect::<Vec<_>>()))
    }

    pub async fn create_workspace(&self, name: &str) -> Res<String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Give the workspace a name.".into());
        }
        self.api()?.create_workspace(name).await.map(|(id, _)| id).map_err(text)
    }

    pub fn opened_workspace(&self, workspace_id: &str) {
        let _ = Config::update(|cfg| cfg.record_workspace_open(workspace_id));
    }

    pub async fn list(&self, what: &str, workspace_id: Option<&str>) -> Res<Value> {
        let ws = || workspace_id.ok_or_else(|| "Pick a workspace first.".to_string()).and_then(uuid);
        let path = match what {
            "threads" => format!("/cli/threads/?workspace_id={}", ws()?),
            "findings" => format!("/cli/workspaces/{}/findings/?limit=1000", ws()?),
            "approvals" => format!("/cli/workspaces/{}/approvals/?state=pending&limit=200", ws()?),
            "credits" => format!("/cli/credits/?workspace_id={}", ws()?),
            "workflow" => format!("/cli/workspaces/{}/workflow/?device={}", ws()?, local_models::device()),
            "models" => "/cli/models/".into(),
            // Across the organization, for the sidebar.
            "runs" => "/cli/runs/?active=true&limit=200".into(),
            "recent" => "/cli/threads/".into(),
            _ => return Err(format!("There is no list named {what}.")),
        };
        let mut list = self.api()?.cli_json("GET", &path, None).await.map_err(text)?;
        if let ("findings", Value::Array(all)) = (what, &mut list) {
            // Page after page, up to more than anyone goes through by hand.
            while all.len() % 1000 == 0 && !all.is_empty() && all.len() < 10_000 {
                let more = self.api()?.cli_json("GET", &format!("{path}&offset={}", all.len()), None).await.map_err(text)?;
                let Value::Array(more) = more else { break };
                // An older server starts from the beginning again.
                if more.is_empty() || more[0]["id"] == all[0]["id"] {
                    break;
                }
                all.extend(more);
            }
        }
        if what == "models" {
            strobes_core::api::name_models(&mut list);
        }
        Ok(list)
    }

    /// A task's saved events after `after_seq`, oldest first.
    pub async fn thread_events(&self, thread_id: &str, after_seq: i64) -> Res<Vec<Value>> {
        let (api, thread_id) = (self.api()?, uuid(thread_id)?);
        let mut after = after_seq;
        let mut all = Vec::new();
        loop {
            let page = api.get_thread_events(&thread_id, after, EVENTS_PAGE).await.map_err(text)?;
            let count = page.len();
            let last = page.last().and_then(|e| e.get("seq")).and_then(|s| s.as_i64()).unwrap_or(after);
            all.extend(page.into_iter().filter_map(slim));
            // A round number may be a full page, where the server gives fewer.
            if last <= after || count % 100 != 0 {
                return Ok(all);
            }
            after = last;
        }
    }

    // ---- Files ----

    /// One folder of the workspace's files.
    pub async fn files(&self, workspace_id: &str, folder: &str) -> Res<Value> {
        let query: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("recursive", "false")
            .append_pair("path", folder)
            .finish();
        let path = format!("/cli/workspaces/{}/files/?{query}", uuid(workspace_id)?);
        self.api()?.cli_json("GET", &path, None).await.map_err(text)
    }

    async fn file(&self, workspace_id: &str, path: &str) -> Res<Vec<u8>> {
        let bytes = self.api()?.download_workspace_file(&uuid(workspace_id)?, path).await.map_err(text)?;
        bytes.ok_or_else(|| "This file is gone.".into())
    }

    /// Where a file is that is only known by its name: the server announces some
    /// that way. The newest, when folders have one each.
    async fn place_of(&self, workspace_id: &str, path: &str) -> Res<String> {
        if path.contains('/') {
            return Ok(path.to_string());
        }
        let query: String = url::form_urlencoded::Serializer::new(String::new()).append_pair("recursive", "true").append_pair("search", path).finish();
        let list = self.api()?.cli_json("GET", &format!("/cli/workspaces/{}/files/?{query}", uuid(workspace_id)?), None).await.map_err(text)?;
        Ok(newest_named(&list, path).unwrap_or_else(|| path.to_string()))
    }

    /// A picture as the page can show it, or None when it isn't one. What it is
    /// is told by its first bytes, never its name; SVG is not among them.
    pub async fn read_picture(&self, workspace_id: &str, path: &str) -> Res<Option<String>> {
        use base64::Engine;
        let bytes = self.file(workspace_id, &self.place_of(workspace_id, path).await?).await?;
        let Some(kind) = picture_kind(&bytes).filter(|_| bytes.len() <= MAX_PICTURE) else { return Ok(None) };
        Ok(Some(format!("data:{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))))
    }

    /// A file's text, or None when it isn't text or is too long to read here.
    pub async fn read_file(&self, workspace_id: &str, path: &str) -> Res<Option<String>> {
        let bytes = self.file(workspace_id, path).await?;
        if bytes.len() > MAX_PREVIEW || bytes.contains(&0) {
            return Ok(None);
        }
        Ok(String::from_utf8(bytes).ok())
    }

    /// Put a file in the workspace's folder here, and say where.
    pub async fn save_file(&self, workspace_id: &str, path: &str) -> Res<PathBuf> {
        let path = &self.place_of(workspace_id, path).await?;
        let dest = inside(&workspace_folder(workspace_id)?, path)?;
        // What a command here is writing is newer than what the server has.
        if dest.exists() && jobs::list().iter().any(|j| j.running()) {
            return Ok(dest);
        }
        wsync::bring(&self.profile(), &uuid(workspace_id)?, path).await.map_err(text)?;
        Ok(dest)
    }

    pub async fn slash_commands(&self) -> Res<Vec<Value>> {
        let all = self.api()?.list_slash_commands().await.map_err(text)?;
        Ok(all.iter().map(|c| json!({"name": c.name, "description": c.description, "argument_hint": c.argument_hint, "source": c.source})).collect())
    }

    /// Add a file for the agent to read, or to `folder` of the workspace. Returns
    /// its path there; never replaces one that is there.
    pub async fn upload(&self, workspace_id: &str, name: &str, bytes: Vec<u8>, folder: Option<&str>) -> Res<String> {
        let folder = folder.unwrap_or(UPLOADS).trim_matches('/');
        if folder.split('/').any(|part| part == ".." || part == ".") {
            return Err("This folder can't be used.".into());
        }
        let name = std::path::Path::new(name).file_name().and_then(|n| n.to_str()).ok_or("This file has no name.")?;
        let _one = self.uploading.lock().await;
        let name = match self.files(workspace_id, folder).await {
            Ok(there) => {
                let taken: Vec<&str> = there.as_array().into_iter().flatten().filter_map(|f| f["name"].as_str()).collect();
                free_name(name, &taken)
            }
            // Not knowing what is there: a name nothing has.
            Err(_) => format!("{}-{name}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
        };
        let path = if folder.is_empty() { name } else { format!("{folder}/{name}") };
        self.api()?.upload_workspace_file(&uuid(workspace_id)?, &path, bytes).await.map_err(text)?;
        wsync::forget_lists(&uuid(workspace_id)?);
        Ok(path)
    }

    // ---- Tasks ----

    pub async fn start_task(
        &self,
        workspace_id: &str,
        message: &str,
        model: Option<i64>,
        effort: Option<String>,
    ) -> Res<String> {
        let message = message.trim();
        if message.is_empty() {
            return Err("Describe the task first.".into());
        }
        let title: String = message.lines().next().unwrap_or("").chars().take(80).collect();
        let workspace_id = uuid(workspace_id)?;
        let thread_id =
            self.api()?.create_thread(&title, Some(&workspace_id), None).await.map_err(text)?;
        self.send_message(&workspace_id, &thread_id, &title, message, model, effort).await?;
        Ok(thread_id)
    }

    pub async fn send_message(
        &self,
        workspace_id: &str,
        thread_id: &str,
        title: &str,
        message: &str,
        model: Option<i64>,
        effort: Option<String>,
    ) -> Res<()> {
        self.run_here(workspace_id, thread_id, title).await?;
        self.chats
            .with(thread_id, |h| {
                h.set_model(model.filter(|m| *m != 0));
                h.set_reasoning(effort);
                h.send_user_message(message);
            })
            .ok_or_else(|| "The connection was lost. Send it again.".into())
    }

    /// On this computer: the server starts its tasks, and `follow` connects them.
    pub async fn start_workflow(&self, workspace_id: &str, slug: &str, name: &str, variables: &Value) -> Res<Value> {
        let workspace_id = uuid(workspace_id)?;
        let (profile, api) = (self.profile(), self.api()?);
        let started = local_work::start(&api, &workspace_id, slug, variables).await.map_err(text)?;
        self.is_working(profile, api, true);
        self.news.notify_one();
        if let Some(setup) = started["setupThreadId"].as_str() {
            // It waits for this one, which may be going on already.
            if !matches!(started["setupStatus"].as_str(), Some("queued" | "running" | "interrupted")) {
                self.send_message(&workspace_id, setup, "Workspace Setup", &local_work::setup_message(name, &started, variables), None, None).await?;
            }
        }
        Ok(started)
    }

    fn working(&self) -> std::sync::MutexGuard<'_, HashMap<String, Working>> {
        self.working.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_working(&self, profile: Profile, api: Arc<ApiClient>, is: bool) {
        let org = profile.org_id.clone();
        let mut all = self.working();
        if !is {
            all.remove(&org);
        } else if all.get(&org).is_none_or(|w| w.profile != profile) {
            let _here = pulse::RunsHere::mark(&local_work::mark_of(&org));
            all.insert(org, Working { profile, api, _here });
        }
    }

    /// Is a workflow of that organization known to run here?
    pub fn works_for(&self, org: &str) -> bool {
        self.working().contains_key(org)
    }

    /// The account that is shown, and the others with a workflow that runs here.
    pub fn accounts(&self) -> Vec<(Profile, Arc<ApiClient>)> {
        let shown = self.api().ok().map(|api| (self.profile(), api));
        let org = shown.as_ref().map(|(p, _)| p.org_id.clone());
        let others: Vec<_> = self.working().values().filter(|w| Some(&w.profile.org_id) != org.as_ref()).map(|w| (w.profile.clone(), w.api.clone())).collect();
        shown.into_iter().chain(others).collect()
    }

    /// The tasks of workflows that run here, and that this computer is there.
    pub async fn local_work(&self, profile: &Profile, api: &Arc<ApiClient>) -> anyhow::Result<Value> {
        let _one = self.telling.lock().await;
        // Else it went on with what was just paused for leaving.
        anyhow::ensure!(!self.is_leaving.load(Ordering::SeqCst), "the app is closing");
        let found = local_work::look(api, false).await?;
        // Signed out while it was asked.
        let is_current = self.accounts().iter().any(|(p, _)| p == profile);
        anyhow::ensure!(is_current, "signed out");
        self.is_working(profile.clone(), api.clone(), found["workflows"].as_u64().unwrap_or(0) > 0);
        Ok(found)
    }

    /// The workflows here wait until this computer is back.
    pub async fn leave(&self) {
        self.is_leaving.store(true, Ordering::SeqCst);
        let _one = self.telling.lock().await;
        let all: Vec<Working> = self.working().drain().map(|(_, w)| w).collect();
        // One a terminal here goes on with isn't left alone.
        let served = pulse::served_beside(&local_work::mark_of(""));
        futures_util::future::join_all(all.iter().filter(|w| !served.contains(&w.profile.org_id)).map(|w| local_work::leave_all_but(&w.api, &served))).await;
    }

    pub async fn run_here(&self, workspace_id: &str, thread_id: &str, title: &str) -> Res<()> {
        self.run_here_as(&self.profile(), workspace_id, thread_id, title).await
    }

    pub async fn run_here_as(&self, profile: &Profile, workspace_id: &str, thread_id: &str, title: &str) -> Res<()> {
        let workspace_id = uuid(workspace_id)?;
        jobs::allow_thread(thread_id);
        let target = Target { profile, workspace_id: &workspace_id, thread_id: &uuid(thread_id)?, title };
        self.chats.attach(target).await.map_err(|e| format!("Couldn't connect to the task: {e:#}"))
    }

    pub(crate) async fn graphql(&self, query: &str, variables: Value) -> Res<Value> {
        let mut said = self.api()?.graphql(query, variables).await.map_err(text)?;
        if let Some(why) = said["errors"][0]["message"].as_str() {
            return Err(why.to_string());
        }
        Ok(said["data"].take())
    }

    pub async fn assets(&self, workspace_id: &str) -> Res<Vec<Value>> {
        const PAGE: usize = 200;
        const QUERY: &str = "query($w: UUID!, $p: Int) { workspaceAssets(workspaceId: $w, page: $p, pageSize: 200) { id name type typeLabel target sensitivity sensitivityLabel created } }";
        let workspace = uuid(workspace_id)?;
        let mut all = Vec::new();
        // More than this is nothing to page through by hand.
        for page in 1..=25 {
            let mut got = self.graphql(QUERY, json!({"w": workspace, "p": page})).await?;
            let Value::Array(rows) = got["workspaceAssets"].take() else { break };
            let count = rows.len();
            all.extend(rows);
            if count < PAGE {
                break;
            }
        }
        Ok(all)
    }

    /// How a finding is reproduced and what proves it, as its author wrote them. The
    /// list of findings leaves them out.
    pub async fn finding_evidence(&self, finding_id: i64) -> Res<Value> {
        const QUERY: &str = "query($o: UUID!, $q: String) { allBugs(organizationId: $o, searchQuery: $q, pageSize: 1) { objects { id evidence stepsToReproduce } } }";
        let org = self.profile().org_id;
        let got = self.graphql(QUERY, json!({"o": org, "q": format!("id = {finding_id}")})).await?;
        let finding = &got["allBugs"]["objects"][0];
        let mut proof = json!({"steps": finding["stepsToReproduce"].as_str().unwrap_or(""), "evidence": finding["evidence"].as_str().unwrap_or("")});
        trim(&mut proof);
        Ok(proof)
    }

    pub async fn evidence(&self, workspace_id: &str, refs: &[String]) -> Res<Value> {
        let workspace = uuid(workspace_id)?;
        let refs: Vec<&str> = refs.iter().map(String::as_str).filter(|r| is_evidence(r)).take(200).collect();
        if refs.is_empty() {
            return Ok(json!({"evidence": {}}));
        }
        let path = format!("/cli/evidence/?workspace_id={workspace}&refs={}", refs.join(","));
        let mut found = self.api()?.cli_json("GET", &path, None).await.map_err(text)?;
        trim(&mut found);
        Ok(found)
    }

    pub fn task_url(&self, thread_id: &str) -> Res<String> {
        let profile = self.profile();
        let base = profile.http_base().map_err(text)?;
        let site = base.trim_end_matches('/').trim_end_matches("/api");
        Ok(format!("{site}/organizations/{}/apps/ctem/ai/chat/{}", profile.org_id, uuid(thread_id)?))
    }

    pub async fn resume_run(&self, run_id: &str) -> Res<()> {
        let path = format!("/cli/runs/{}/resume/", uuid(run_id)?);
        self.api()?.cli_json("POST", &path, Some(json!({}))).await.map(|_| ()).map_err(|e| why_not_resumed(text(e)))
    }

    /// Stop the task's runs wherever they execute, and its commands here.
    pub async fn stop_task(&self, workspace_id: &str, thread_id: &str) -> Res<()> {
        jobs::kill_thread(thread_id);
        let api = self.api()?;
        let path = format!("/cli/runs/?active=true&limit=200&workspace_id={}", uuid(workspace_id)?);
        let runs = api.cli_json("GET", &path, None).await.map_err(text)?;
        // All of them, also when one refuses: it may just have ended by itself.
        let mut refused = Ok(());
        for run in runs["runs"].as_array().into_iter().flatten().filter(|r| r["thread_id"] == thread_id) {
            let Ok(id) = uuid(run["run_id"].as_str().unwrap_or("")) else { continue };
            if let Err(e) = api.cli_json("POST", &format!("/cli/runs/{id}/cancel/"), Some(json!({}))).await {
                refused = refused.and(Err((id, text(e))));
            }
        }
        let Err((id, why)) = refused else {
            self.chats.let_go(thread_id);
            return Ok(());
        };
        let left = api.cli_json("GET", &path, None).await.map_err(text)?;
        let is_going = left["runs"].as_array().into_iter().flatten().any(|r| r["run_id"] == id.as_str());
        if is_going {
            return Err(why);
        }
        self.chats.let_go(thread_id);
        Ok(())
    }

    /// Stop every task of the workspace that is going, and this machine's part in them.
    pub async fn stop_all(&self, workspace_id: &str) -> Res<()> {
        // First what needs no server.
        let here = self.chats.stop_here(workspace_id);
        let path = format!("/cli/runs/?active=true&limit=200&workspace_id={}", uuid(workspace_id)?);
        let runs = self.api()?.cli_json("GET", &path, None).await.map_err(text)?;
        let threads: std::collections::BTreeSet<&str> =
            runs["runs"].as_array().into_iter().flatten().filter_map(|r| r["thread_id"].as_str()).collect();
        // Finished ones, still attached for a moment: no run of theirs is left to end.
        for thread in here.iter().filter(|t| !threads.contains(t.as_str())) {
            self.chats.let_go(thread);
        }
        let mut result = Ok(());
        for thread in threads {
            result = result.and(self.stop_task(workspace_id, thread).await);
        }
        result
    }

    /// Say something on a task's connection. One that isn't attached gets a
    /// watch-only connection for as long as `sent` needs it.
    async fn on_connection<F, Fut>(&self, thread_id: &str, say: impl Fn(&PulseHandle), sent: F) -> Res<()>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Res<()>>,
    {
        if self.chats.with(thread_id, &say).is_some() {
            return sent().await;
        }
        let (tx, _rx) = mpsc::unbounded_channel();
        let opts = ConnectOptions { observe: true, ..Default::default() };
        let handle = pulse::connect_with(&self.profile(), &uuid(thread_id)?, tx, None, None, opts)
            .await
            .map_err(|e| format!("Couldn't connect to the task: {e:#}"))?;
        say(&handle);
        let result = sent().await;
        drop(handle);
        result
    }

    pub async fn decide_approval(&self, workspace_id: &str, thread_id: &str, approval_id: &str, approve: bool) -> Res<()> {
        if approve {
            jobs::allow_thread(thread_id);
        }
        let settled = || async {
            // The server doesn't answer a decision, so look until it shows.
            for _ in 0..16 {
                tokio::time::sleep(Duration::from_millis(500)).await;
                // It was sent: a list that didn't load says nothing about it.
                let Ok(pending) = self.list("approvals", Some(workspace_id)).await else { continue };
                if !pending.as_array().into_iter().flatten().any(|a| a["id"] == approval_id) {
                    return Ok(());
                }
            }
            Err("The decision wasn't saved. You may not have permission to approve in this workspace.".into())
        };
        self.on_connection(thread_id, |h| h.respond_approval(approval_id, approve), settled).await
    }

    pub async fn answer(&self, thread_id: &str, interrupt_id: &str, response: Value) -> Res<()> {
        jobs::allow_thread(thread_id);
        // Nothing confirms an answer; give the frame time to leave.
        let sent = || async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            Ok(())
        };
        self.on_connection(thread_id, |h| h.respond_interrupt(interrupt_id, response.clone()), sent).await
    }

    pub async fn workflow_action(&self, workspace_id: &str, action: &str) -> Res<()> {
        let (api, ws) = (self.api()?, uuid(workspace_id)?);
        match action {
            "pause" => api.pause_workflow(&ws).await,
            "resume" => api.resume_workflow(&ws).await,
            "cancel" => api.cancel_workflow(&ws).await,
            _ => return Err(format!("There is no workflow action named {action}.")),
        }
        .map_err(text)
    }

    // ---- Other agents ----

    /// Continue a task in another app on this machine.
    pub async fn open_task_in(&self, app: &str, workspace_id: &str, thread_id: &str, title: &str) -> Res<()> {
        let (ws, thread_id) = (uuid(workspace_id)?, uuid(thread_id)?);
        let folder = workspace_folder(&ws)?;
        if app == "strobes" {
            let name = self.active.read().unwrap_or_else(|e| e.into_inner()).name.clone();
            // The terminal takes over; two of us would both run its commands.
            self.chats.detach(&thread_id);
            return handoff::open_in_strobes(&folder, &name, &thread_id);
        }
        let events = self.thread_events(&thread_id, 0).await?;
        // The files too, as far as they come in a moment.
        wsync::set_profile(&Profile { workspace_id: Some(ws.clone()), ..self.profile() });
        let _ = tokio::time::timeout(Duration::from_secs(10), wsync::before(&ws, &folder, "", "")).await;
        handoff::open_task(app, &folder, &thread_id, title, &events)
    }

    pub async fn fix_finding_in(&self, app: &str, workspace_id: &str, finding_id: i64) -> Res<()> {
        let repo = session::repo(&uuid(workspace_id)?).ok_or("Choose the folder with the code first.")?;
        let all = self.list("findings", Some(workspace_id)).await?;
        let finding = all.as_array().into_iter().flatten().find(|f| f["id"] == finding_id).ok_or("This finding is gone.")?;
        let mut finding = finding.clone();
        // Helpful, not needed.
        if let Ok(proof) = self.finding_evidence(finding_id).await {
            finding["steps"] = proof["steps"].clone();
        }
        handoff::open_finding(app, &repo, &finding)
    }

    // ---- Commands on this machine ----

    pub fn has_workflow(&self) -> bool {
        !self.working().is_empty()
    }

    /// Tasks or commands go on here that quitting would end.
    pub fn is_busy(&self) -> bool {
        // Between two tasks of a workflow nothing is attached.
        self.has_workflow() || !self.chats.attached().is_empty() || jobs::list().iter().any(|j| j.running())
    }

    pub fn jobs(&self) -> Vec<Job> {
        jobs::list()
            .into_iter()
            // Without a call it is the server's own setup, not an agent's.
            .filter(|j| !j.call_id.is_empty())
            .map(|j| Job {
                running: j.running(),
                seconds: j.finished.unwrap_or_else(std::time::Instant::now).duration_since(j.started).as_secs(),
                id: j.id,
                workspace_id: self.chats.workspace_of(&j.thread_id),
                thread_id: j.thread_id,
                command: j.command,
                stopped: j.stopped,
                exit: j.exit,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_evidence_ids_are_asked_for() {
        assert!(is_evidence("ev-4177d6f32c5a"));
        for bad in ["ev-", "ev-4177d6f32c5", "ev-4177d6f32c5a&x=1", "EV-4177d6f32c5a", "sai-ev-b9"] {
            assert!(!is_evidence(bad), "{bad}");
        }
    }

    #[test]
    fn an_older_server_sends_to_the_web() {
        assert!(why_not_resumed("HTTP 404 — POST https://x/resume/\nNot Found".into()).contains("on the web"));
        for other in ["HTTP 404: Run not found", "HTTP 409: This run is not paused."] {
            assert_eq!(why_not_resumed(other.into()), other);
        }
    }

    #[test]
    fn only_web_links_open() {
        assert!(web_url("https://strobes.co/x").is_ok());
        for bad in ["file:///etc/passwd", "javascript:alert(1)", "vscode://x", "/etc/passwd"] {
            assert!(web_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ids_cannot_reach_other_paths() {
        assert!(uuid("../../x").is_err());
        assert!(workspace_folder("../../../tmp").is_err());
    }

    #[test]
    fn files_stay_in_their_folder() {
        let root = std::env::temp_dir().join(format!("inside-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(inside(&root, "docs/a.md").unwrap(), root.join("docs/a.md"));
        for bad in ["", "../x", "/etc/x", "a/../../x"] {
            assert!(inside(&root, bad).is_err(), "{bad}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/tmp", root.join("out")).unwrap();
            assert!(inside(&root, "out/x").is_err());
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_name_finds_its_file() {
        let f = |path: &str, at: &str| json!({"name": path.rsplit('/').next(), "path": path, "isFolder": false, "lastModified": at});
        let list = json!([f("old/a.png", "2026-01-01"), f("screenshots/a.png", "2026-02-01"), f("x/ba.png", "2026-03-01"), {"name": "a.png", "path": "a.png/", "isFolder": true}]);
        assert_eq!(newest_named(&list, "a.png").unwrap(), "screenshots/a.png");
        assert_eq!(newest_named(&list, "c.png"), None);
        assert_eq!(newest_named(&json!([f("a.png", "2025-01-01"), f("b/a.png", "2026-01-01")]), "a.png").unwrap(), "a.png");
        assert_eq!(picture_kind(b"\x89PNG\r\n"), Some("image/png"));
        assert_eq!(picture_kind(b"<svg onload=x>"), None);
    }

    #[test]
    fn uploads_get_a_free_name() {
        assert_eq!(free_name("a.md", &[]), "a.md");
        assert_eq!(free_name("a.md", &["a.md", "a-2.md"]), "a-3.md");
        assert_eq!(free_name(".env", &[".env"]), ".env-2");
    }

    #[test]
    fn events_are_slimmed() {
        assert!(slim(json!({"type": "agent.input", "payload": {}})).is_none());
        let big = json!({"type": "tool.output", "payload": {"result": {"out": ["é".repeat(MAX_TEXT)], "ok": true}}});
        let big = slim(big).unwrap();
        assert!(big["payload"]["result"]["out"][0].as_str().unwrap().ends_with("… (cut)"));
        assert_eq!(big["payload"]["result"]["ok"], true);
        let rows = json!({"type": "tool.output", "payload": {"result": vec![1; MAX_ROWS + 9]}});
        assert_eq!(slim(rows).unwrap()["payload"]["result"].as_array().unwrap().len(), MAX_ROWS);
    }
}
