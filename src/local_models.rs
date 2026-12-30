//! Models on this computer (Ollama, LM Studio, or a server that was added), for agents to run on.
//!
//! The agents themselves run at the server. It can't reach this computer, so this
//! keeps a connection open to it: requests to the model come down that, are asked
//! here, and the answers go back up. The server names the model and nothing else:
//! where it is asked is decided here, and only models the person picked answer.

use crate::api::ApiClient;
use crate::config::{self, Profile};
use crate::model_servers;
use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::{mpsc, Notify};
use tokio_tungstenite::tungstenite::Message;

/// Below this an agent's instructions and tools leave little room for its work.
pub const LEAST_CONTEXT: u64 = 65_536;
/// Tried from the largest.
const WINDOWS: [u64; 3] = [131_072, 98_304, LEAST_CONTEXT];
/// Pieces of an answer this close together go as one.
const GATHER: Duration = Duration::from_millis(40);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Runner {
    Ollama,
    LmStudio,
    /// One that was added, see `model_servers`.
    Server,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LocalModel {
    pub name: String,
    pub runner: Runner,
    /// The most it could read at once.
    pub context: u64,
    pub thinks: bool,
    /// Why agents can't run on it, if so.
    pub problem: Option<&'static str>,
}

pub(crate) fn ollama() -> String {
    // As Ollama's own programs read it: "0.0.0.0", "host:port" or a whole address.
    let set = std::env::var("OLLAMA_HOST").unwrap_or_default();
    let set = set.trim().trim_end_matches('/');
    if set.is_empty() {
        return "http://127.0.0.1:11434".into();
    }
    let whole = if set.contains("://") { set.to_string() } else { format!("http://{set}") };
    match url::Url::parse(&whole) {
        Ok(mut u) => {
            if u.host_str() == Some("0.0.0.0") {
                let _ = u.set_host(Some("127.0.0.1"));
            }
            if u.port().is_none() && u.scheme() == "http" {
                let _ = u.set_port(Some(11434));
            }
            u.as_str().trim_end_matches('/').to_string()
        }
        Err(_) => "http://127.0.0.1:11434".into(),
    }
}

pub(crate) fn lm_studio() -> String {
    std::env::var("LMSTUDIO_HOST").ok().filter(|h| h.starts_with("http")).unwrap_or_else(|| "http://127.0.0.1:1234".into())
}

pub(crate) fn http() -> reqwest::Client {
    static HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    // Never through a proxy: it is this computer.
    HTTP.get_or_init(|| reqwest::Client::builder().no_proxy().connect_timeout(Duration::from_secs(3)).build().unwrap_or_default()).clone()
}

/// To Ollama or LM Studio, with the key if one was given for it.
fn post(url: String) -> reqwest::RequestBuilder {
    keyed(http().post(&url), &url)
}

fn keyed(request: reqwest::RequestBuilder, url: &str) -> reqwest::RequestBuilder {
    match model_servers::key_for(url) {
        Some(key) => request.bearer_auth(key),
        None => request,
    }
}

async fn read(url: String, body: Option<Value>) -> Option<Value> {
    let request = match body {
        Some(b) => post(url).json(&b),
        None => keyed(http().get(&url), &url),
    };
    let answer = request.timeout(Duration::from_secs(4)).send().await.ok()?;
    if !answer.status().is_success() {
        return None;
    }
    answer.json().await.ok()
}

// ---- What there is ----

/// The largest window the model has room for here, found by loading it: what one
/// takes differs too much between models to tell beforehand, and with more than
/// fits it runs many times slower.
async fn window(name: &str, most: u64) -> u64 {
    let base = ollama();
    let tries: Vec<u64> = WINDOWS.into_iter().filter(|w| *w <= most).collect();
    for w in tries.iter().take(tries.len().saturating_sub(1)) {
        let load = json!({"model": name, "options": {"num_ctx": w}, "keep_alive": "30m"});
        let loaded = post(format!("{base}/api/generate")).json(&load).timeout(Duration::from_secs(180)).send().await;
        if !loaded.is_ok_and(|r| r.status().is_success()) {
            continue;
        }
        let running = read(format!("{base}/api/ps"), None).await.unwrap_or_default();
        let Some(m) = running["models"].as_array().and_then(|m| m.iter().find(|m| m["name"] == name).cloned()) else { continue };
        if has_room(m["size"].as_u64().unwrap_or(u64::MAX), m["size_vram"].as_u64().unwrap_or(0), memory()) {
            return *w;
        }
    }
    tries.last().copied().unwrap_or(most)
}

/// All of it where it is fast, and the computer still has some for the rest.
fn has_room(size: u64, fast: u64, memory: u64) -> bool {
    fast >= size / 100 * 98 && size <= memory / 4 * 3
}

fn memory() -> u64 {
    static MEMORY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MEMORY.get_or_init(|| {
        let mut s = sysinfo::System::new();
        s.refresh_memory();
        s.total_memory()
    })
}

fn judge(context: u64, can_use_tools: bool) -> Option<&'static str> {
    if !can_use_tools {
        Some("It can't use tools, which agents need.")
    } else if context < LEAST_CONTEXT {
        Some("It reads too little at once for agents.")
    } else {
        None
    }
}

async fn from_ollama() -> Vec<LocalModel> {
    let base = ollama();
    let Some(tags) = read(format!("{base}/api/tags"), None).await else { return Vec::new() };
    let mut found = Vec::new();
    for m in tags["models"].as_array().into_iter().flatten() {
        let Some(name) = m["name"].as_str() else { continue };
        // Those run at Ollama's own servers, not here.
        if m["remote_host"].is_string() || m["remote_model"].is_string() || name.ends_with("-cloud") || name.ends_with(":cloud") {
            continue;
        }
        let shown = read(format!("{base}/api/show"), Some(json!({"model": name}))).await.unwrap_or_default();
        let can = |what: &str| [&shown["capabilities"], &m["capabilities"]].iter().any(|c| c.as_array().is_some_and(|c| c.iter().any(|x| x == what)));
        if can("embedding") && !can("completion") {
            continue;
        }
        let most = shown["model_info"]
            .as_object()
            .into_iter()
            .flatten()
            .find(|(k, _)| k.ends_with(".context_length"))
            .and_then(|(_, v)| v.as_u64())
            .or_else(|| m["details"]["context_length"].as_u64())
            .unwrap_or(LEAST_CONTEXT);
        found.push(LocalModel { name: name.into(), runner: Runner::Ollama, context: most, thinks: can("thinking"), problem: judge(most, can("tools")) });
    }
    found
}

async fn from_lm_studio() -> Vec<LocalModel> {
    let base = lm_studio();
    if let Some(list) = read(format!("{base}/api/v1/models"), None).await {
        return list["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["type"] == "llm")
            .filter_map(|m| {
                let context = m["max_context_length"].as_u64()?;
                let can = &m["capabilities"];
                let problem = judge(context, can["trained_for_tool_use"] != false);
                Some(LocalModel { name: m["key"].as_str()?.into(), runner: Runner::LmStudio, context, thinks: can["reasoning"].is_object(), problem })
            })
            .collect();
    }
    // One from before 0.4 can't be told how much to read: as it was loaded there.
    let Some(list) = read(format!("{base}/api/v0/models"), None).await else { return Vec::new() };
    let models = list["data"].as_array().cloned().unwrap_or_default();
    models
        .iter()
        .filter(|m| matches!(m["type"].as_str(), Some("llm" | "vlm")))
        .filter_map(|m| {
            let context = m["loaded_context_length"].as_u64().unwrap_or(0);
            let can_use_tools = m["capabilities"].as_array().is_none_or(|c| c.iter().any(|x| x == "tool_use"));
            let problem = if can_use_tools && context < LEAST_CONTEXT {
                Some("Load it in LM Studio with a context length of 65536 or more first.")
            } else {
                judge(context, can_use_tools)
            };
            Some(LocalModel { name: m["id"].as_str()?.into(), runner: Runner::LmStudio, context, thinks: false, problem })
        })
        .collect()
}

/// The loaded copy of an LM Studio model that reads at least this much, loaded
/// if there is none. Left to itself it loads one that reads 8k, whatever the
/// model can, and an agent's first message is longer than that.
async fn studio_copy(name: &str, context: u64) -> Result<String> {
    // Two requests at once would load it twice.
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let base = lm_studio();
    let Some(list) = read(format!("{base}/api/v1/models"), None).await else { return Ok(name.to_string()) };
    let model = list["models"].as_array().and_then(|m| m.iter().find(|m| m["key"] == name)).cloned().unwrap_or_default();
    let mut small = Vec::new();
    for copy in model["loaded_instances"].as_array().into_iter().flatten() {
        let Some(id) = copy["id"].as_str() else { continue };
        if copy["config"]["context_length"].as_u64().unwrap_or(0) >= context {
            return Ok(id.to_string());
        }
        small.push(id.to_string());
    }
    // There may not be room for both.
    for id in small {
        let _ = post(format!("{base}/api/v1/models/unload")).json(&json!({"instance_id": id})).timeout(Duration::from_secs(30)).send().await;
    }
    // Gone again after half an hour without use.
    let load = json!({"model": name, "context_length": context, "ttl_seconds": 1800});
    let got = post(format!("{base}/api/v1/models/load")).json(&load).timeout(Duration::from_secs(600)).send().await.context("LM Studio didn't load the model")?;
    let is_loaded = got.status().is_success();
    let text = got.text().await.unwrap_or_default();
    if !is_loaded {
        bail!("{}", reason(&text));
    }
    let v: Value = serde_json::from_str(&text).unwrap_or_default();
    Ok(v["instance_id"].as_str().unwrap_or(name).to_string())
}

/// As `window`: LM Studio refuses what there is no room for.
async fn studio_window(name: &str, most: u64) -> Result<u64> {
    if read(format!("{}/api/v1/models", lm_studio()), None).await.is_none() {
        return Ok(most);
    }
    let mut why = anyhow!("LM Studio didn't load the model");
    for w in WINDOWS.into_iter().filter(|w| *w <= most) {
        match studio_copy(name, w).await {
            Ok(_) => return Ok(w),
            Err(e) => why = e,
        }
    }
    Err(why)
}

fn own(s: &model_servers::ModelServer) -> LocalModel {
    LocalModel { name: s.name(), runner: Runner::Server, context: s.context, thinks: false, problem: judge(s.context, true) }
}

pub async fn find() -> Vec<LocalModel> {
    let (mut a, b) = tokio::join!(from_ollama(), from_lm_studio());
    a.extend(b);
    a.extend(model_servers::all().iter().filter(|s| !s.model.is_empty()).map(own));
    a
}

// ---- Who we are ----

/// One for this computer, made once.
pub(crate) fn device() -> String {
    let file = config::config_dir().join("device-id");
    if let Ok(id) = std::fs::read_to_string(&file) {
        if let Ok(id) = uuid::Uuid::parse_str(id.trim()) {
            return id.to_string();
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    let _ = std::fs::create_dir_all(config::config_dir());
    let _ = std::fs::write(file, &id);
    id
}

fn device_name() -> String {
    sysinfo::System::host_name().map(|n| n.trim_end_matches(".local").to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "this computer".into())
}

/// A model as it was picked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Picked {
    pub id: i64,
    /// How much it reads at once, as the server counts on.
    pub context: u64,
}

/// This computer's models that were picked, by name.
pub async fn known(api: &ApiClient) -> Result<HashMap<String, Picked>> {
    let list = api.cli_json("GET", "/cli/local-models/", None).await?;
    let own = device();
    Ok(list["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["device"] == own.as_str())
        .filter_map(|m| Some((m["model"].as_str()?.to_string(), Picked { id: m["id"].as_i64()?, context: m["context_length"].as_u64()? })))
        .collect())
}

/// Makes a model here one agents can run on, and gives the id to pick it by.
pub async fn pick(api: &ApiClient, name: &str) -> Result<Picked> {
    let model = find().await.into_iter().find(|m| m.name == name).ok_or_else(|| anyhow!("{name} isn't on this computer any more."))?;
    if let Some(problem) = model.problem {
        bail!("{problem}");
    }
    let context = match model.runner {
        Runner::Ollama => window(name, model.context).await,
        Runner::LmStudio => studio_window(name, model.context).await?,
        Runner::Server => model.context,
    };
    let body = json!({"device": device(), "device_name": device_name(), "model": name, "context_length": context});
    let made = api.cli_json("POST", "/cli/local-models/", Some(body)).await?;
    made["id"].as_i64().map(|id| Picked { id, context }).ok_or_else(|| anyhow!("Your Strobes server needs an update before agents can use models on your computer."))
}

// ---- The connection ----

/// Keeps this computer's models answering while it lives.
pub struct Serving {
    stop: Arc<Notify>,
    /// Those the person picked.
    picked: Arc<RwLock<HashMap<String, Picked>>>,
    changed: Arc<Notify>,
    is_known: std::sync::atomic::AtomicBool,
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.stop.notify_one();
    }
}

impl Serving {
    pub fn start(profile: Profile) -> Self {
        let (stop, changed, picked) = (Arc::new(Notify::new()), Arc::new(Notify::new()), Arc::new(RwLock::new(HashMap::new())));
        let (ended, news, known) = (stop.clone(), changed.clone(), picked.clone());
        tokio::spawn(async move {
            tokio::select! {
                _ = ended.notified() => {}
                _ = keep(profile, known, news) => {}
            }
        });
        Self { stop, picked, changed, is_known: Default::default() }
    }

    /// The models picked on this computer and their ids; asked for once.
    pub async fn picked(&self, api: &ApiClient) -> Result<HashMap<String, Picked>> {
        use std::sync::atomic::Ordering;
        if !self.is_known.load(Ordering::Relaxed) {
            for (name, id) in known(api).await? {
                self.add(&name, id);
            }
            self.is_known.store(true, Ordering::Relaxed);
        }
        Ok(self.picked.read().unwrap_or_else(|e| e.into_inner()).clone())
    }

    /// One was picked: it answers from now on.
    pub fn add(&self, name: &str, picked: Picked) {
        self.picked.write().unwrap_or_else(|e| e.into_inner()).insert(name.into(), picked);
        self.changed.notify_one();
    }
}

// ---- For the terminal client, which has one account at a time ----

static CLIENT: Mutex<Option<(Profile, Arc<Serving>)>> = Mutex::new(None);

/// Answers for the models here until the program ends, or signs in elsewhere.
pub fn serve(profile: &Profile) -> Arc<Serving> {
    let mut client = CLIENT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((of, s)) = client.as_ref() {
        if of.same_account(profile) && of.master_key == profile.master_key {
            return s.clone();
        }
    }
    let s = Arc::new(Serving::start(profile.clone()));
    *client = Some((profile.clone(), s.clone()));
    s
}

const HERE: &str = " · on this computer";

/// Adds them to the models `/model` lists. One that wasn't picked yet has no id
/// at the server: it gets a negative one until it is. Gives those that can't be
/// listed, with why.
pub async fn offer(api: &ApiClient) -> Vec<(String, String)> {
    let (found, known) = tokio::join!(find(), known(api));
    let known = match known {
        Ok(k) => k,
        Err(e) => {
            let why = if e.to_string().contains("404") { "this Strobes server can't use models on your computer yet".to_string() } else { format!("{e:#}") };
            return found.into_iter().map(|m| (m.name, why.clone())).collect();
        }
    };
    let mut next = 0;
    let models = found.iter().filter(|m| m.problem.is_none()).map(|m| {
        let id = known.get(&m.name).map_or_else(|| { next -= 1; next }, |p| p.id);
        (id, format!("{}{HERE}", m.name.trim_end_matches(":latest")))
    });
    crate::api::add_models(models.collect());
    found.iter().filter_map(|m| Some((m.name.clone(), m.problem?.to_string()))).collect()
}

/// The local model a name of `/model` stands for, if it is one.
pub fn is_offered(name: &str) -> Option<&str> {
    name.strip_suffix(HERE)
}

/// Picks one by the name it is offered under, answers for it, and gives its id.
pub async fn pick_offered(profile: &Profile, name: &str) -> Result<i64> {
    let api = ApiClient::new(profile.clone())?;
    let plain = is_offered(name).unwrap_or(name);
    let all = find().await;
    let real = all.iter().map(|m| m.name.as_str()).find(|n| n.trim_end_matches(":latest") == plain).unwrap_or(plain).to_string();
    let picked = pick(&api, &real).await?;
    serve(profile).add(&real, picked);
    offer(&api).await;
    Ok(picked.id)
}

async fn keep(profile: Profile, picked: Arc<RwLock<HashMap<String, Picked>>>, changed: Arc<Notify>) {
    // Those picked before. A server without them has none: then nothing is
    // opened until one is picked.
    if let Ok(api) = ApiClient::new(profile.clone()) {
        let mut wait = 5;
        loop {
            match known(&api).await {
                Ok(found) => {
                    let mut all = picked.write().unwrap_or_else(|e| e.into_inner());
                    for (name, id) in found {
                        all.entry(name).or_insert(id);
                    }
                    break;
                }
                Err(e) if e.to_string().contains("404") => break,
                Err(_) => {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                        _ = changed.notified() => break,
                    }
                    wait = (wait * 2).min(120);
                }
            }
        }
    }
    while picked.read().unwrap_or_else(|e| e.into_inner()).is_empty() {
        changed.notified().await;
    }
    let Ok(url) = profile.ws_base().map(|b| format!("{b}/ws/{}/local-models/{}/?api_key={}", profile.org_id, device(), profile.master_key)) else { return };
    let (out, mut outgoing) = mpsc::unbounded_channel::<String>();
    let work = Arc::new(Work { out, picked, running: Mutex::new(HashMap::new()) });
    let _ends = EndAll(work.clone());
    let mut delay = 1;
    loop {
        let began = std::time::Instant::now();
        if let Ok(ws) = crate::pulse::dial_ws(&url, &profile).await {
            session(ws, &mut outgoing, &work).await;
        }
        delay = if began.elapsed() > Duration::from_secs(30) { 1 } else { (delay * 2).min(30) };
        tokio::time::sleep(Duration::from_secs(delay)).await;
    }
}

struct Work {
    out: mpsc::UnboundedSender<String>,
    picked: Arc<RwLock<HashMap<String, Picked>>>,
    running: Mutex<HashMap<String, tokio::task::AbortHandle>>,
}

/// Nothing goes on answering for someone who signed out.
struct EndAll(Arc<Work>);
impl Drop for EndAll {
    fn drop(&mut self) {
        for (_, task) in self.0.running.lock().unwrap_or_else(|e| e.into_inner()).drain() {
            task.abort();
        }
    }
}

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn session(ws: Socket, outgoing: &mut mpsc::UnboundedReceiver<String>, work: &Arc<Work>) {
    let (mut write, mut read) = ws.split();
    let mut ping = tokio::time::interval(Duration::from_secs(20));
    let mut heard = tokio::time::Instant::now();
    loop {
        tokio::select! {
            frame = outgoing.recv() => {
                let Some(frame) = frame else { return };
                if write.send(Message::Text(frame)).await.is_err() {
                    return;
                }
            }
            message = read.next() => {
                let Some(Ok(message)) = message else { return };
                heard = tokio::time::Instant::now();
                let Message::Text(text) = message else { continue };
                let v: Value = serde_json::from_str(&text).unwrap_or_default();
                let id = v["id"].as_str().unwrap_or("").to_string();
                match v["type"].as_str() {
                    Some("request") => begin(work, id, v["body"].as_str().unwrap_or(""), v["begun"] == true),
                    Some("cancel") => {
                        if let Some(task) = work.running.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                            task.abort();
                        }
                    }
                    _ => {}
                }
            }
            _ = ping.tick() => {
                // A laptop that slept has a connection that only looks open.
                if heard.elapsed() > Duration::from_secs(50) || write.send(Message::Text(json!({"type": "ping"}).to_string())).await.is_err() {
                    return;
                }
            }
        }
    }
}

fn begin(work: &Arc<Work>, id: String, body: &str, has_begun: bool) {
    let mut running = work.running.lock().unwrap_or_else(|e| e.into_inner());
    // Asked again after a lost connection, while it is still at it.
    if id.is_empty() || running.contains_key(&id) {
        return;
    }
    // Asked before this program was here: half an answer can't be continued.
    if has_begun {
        let _ = work.out.send(json!({"id": id, "event": "gone"}).to_string());
        return;
    }
    let (own, body, key) = (work.clone(), body.to_string(), id.clone());
    let task = tokio::spawn(async move {
        let mut answer = Answer { id: id.clone(), seq: 0, out: own.out.clone() };
        let picked = own.picked.read().unwrap_or_else(|e| e.into_inner()).clone();
        if let Err(e) = respond(&body, &picked, &mut answer).await {
            answer.fail(502, &format!("{e:#}"));
        }
        own.running.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    });
    running.insert(key, task.abort_handle());
}

struct Answer {
    id: String,
    seq: u64,
    out: mpsc::UnboundedSender<String>,
}

impl Answer {
    fn put(&mut self, event: &str, more: Value) {
        let mut frame = json!({"id": self.id, "event": event, "seq": self.seq});
        if let (Some(f), Value::Object(more)) = (frame.as_object_mut(), more) {
            f.extend(more);
        }
        self.seq += 1;
        let _ = self.out.send(frame.to_string());
    }
    /// Says it is still at it, or what it waits for. Not part of the answer.
    fn wait(&self, message: &str) {
        let _ = self.out.send(json!({"id": self.id, "event": "wait", "message": message}).to_string());
    }
    fn fail(&mut self, status: u16, message: &str) {
        self.put("error", json!({"status": status, "message": message}));
    }
}

/// While something takes long, the server hears that it is still going on.
async fn patiently<T>(answer: &Answer, work: impl std::future::Future<Output = T>) -> T {
    tokio::pin!(work);
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    tick.tick().await;
    loop {
        tokio::select! {
            done = &mut work => return done,
            _ = tick.tick() => answer.wait(""),
        }
    }
}

async fn respond(body: &str, picked: &HashMap<String, Picked>, answer: &mut Answer) -> Result<()> {
    // STROBES_DEBUG_LOCAL_MODEL=<folder> keeps each request (debugging aid).
    if let Ok(dir) = std::env::var("STROBES_DEBUG_LOCAL_MODEL") {
        let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{}.json", answer.id)), body);
    }
    let body: Value = serde_json::from_str(body).context("The request can't be read")?;
    let name = body["model"].as_str().unwrap_or_default().to_string();
    let Some(picked) = picked.get(&name) else {
        answer.fail(403, "This model wasn't picked on this computer.");
        return Ok(());
    };
    answer.wait("");
    // It may be off, or just starting.
    let mut told = false;
    let server = model_servers::find(&name);
    if let Some(s) = &server {
        // Any answer will do; it may not list its models.
        while http().get(format!("{}/models", s.url)).timeout(Duration::from_secs(10)).send().await.is_err() {
            answer.wait(if told { "" } else { "Waiting for your model server. Start it to go on." });
            told = true;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }
    let model = loop {
        if let Some(s) = &server {
            break own(s);
        }
        // It was one that was added, and removed since.
        if name.ends_with(')') {
            answer.fail(404, &format!("{name} was removed on this computer. Pick another model."));
            return Ok(());
        }
        let all = find().await;
        if let Some(model) = all.iter().find(|m| m.name == name) {
            break model.clone();
        }
        let is_there = read(format!("{}/api/version", ollama()), None).await.is_some();
        if is_there && !all.iter().any(|m| m.runner == Runner::LmStudio) && told {
            answer.fail(404, &format!("{name} isn't on this computer any more. Pick another model."));
            return Ok(());
        }
        answer.wait(if told { "" } else if is_there { "Looking for the model on your computer." } else { "Waiting for your model. Start Ollama or LM Studio on your computer to go on." });
        told = true;
        tokio::time::sleep(Duration::from_secs(5)).await;
    };
    let is_stream = body["stream"] == true;
    let ask = match model.runner {
        Runner::Ollama => post(format!("{}/api/chat", ollama())).json(&to_ollama(&body, &model, picked.context)),
        Runner::LmStudio => {
            let copy = patiently(answer, studio_copy(&name, picked.context)).await?;
            post(format!("{}/v1/chat/completions", lm_studio())).json(&for_lm_studio(&body, &copy, model.thinks))
        }
        Runner::Server => {
            let s = server.context("The model server was removed")?;
            let ask = http().post(format!("{}/chat/completions", s.url)).json(&for_lm_studio(&body, &s.model, false));
            if s.key.is_empty() { ask } else { ask.bearer_auth(s.key) }
        }
    };
    let mut got = patiently(answer, ask.send()).await.context("The model on your computer didn't answer")?;
    if !got.status().is_success() {
        let status = got.status().as_u16();
        let text = got.text().await.unwrap_or_default();
        // The server would take these for its own keys.
        if matches!(status, 401 | 403) {
            answer.fail(502, "Your model server refused the API key. Add it again with the right one.");
            return Ok(());
        }
        answer.fail(status, &reason(&text));
        return Ok(());
    }
    if model.runner != Runner::Ollama && !is_stream {
        let whole = patiently(answer, got.text()).await?;
        answer.put("start", json!({"content_type": "application/json"}));
        answer.put("data", json!({"data": whole}));
        answer.put("end", json!({}));
        return Ok(());
    }

    let mut lines = Vec::new();
    let mut reply = Reply::new(&name);
    let (mut has_started, mut ready) = (false, String::new());
    let mut sent = tokio::time::Instant::now();
    while let Some(piece) = patiently(answer, got.chunk()).await.context("The model on your computer stopped")? {
        if model.runner != Runner::Ollama {
            // Bytes may end inside a letter; whole lines don't.
            lines.extend_from_slice(&piece);
            if let Some(n) = lines.iter().rposition(|b| *b == b'\n') {
                let whole = String::from_utf8_lossy(&lines.drain(..=n).collect::<Vec<_>>()).into_owned();
                // It answers "200 OK" first, and says in there what went wrong.
                if let Some(said) = error_in(&whole) {
                    answer.fail(if said.starts_with(FULL) { 400 } else { 502 }, &said);
                    return Ok(());
                }
                ready.push_str(&whole);
            }
        } else {
            lines.extend_from_slice(&piece);
            while let Some(n) = lines.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = lines.drain(..=n).collect();
                let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
                if let Some(e) = v["error"].as_str() {
                    answer.fail(if e.contains("context size") { 400 } else { 502 }, &reason(e));
                    return Ok(());
                }
                ready.push_str(&reply.add(&v));
            }
        }
        if is_stream && !ready.is_empty() && (!has_started || sent.elapsed() >= GATHER) {
            if !has_started {
                has_started = true;
                answer.put("start", json!({"content_type": "text/event-stream"}));
            }
            answer.put("data", json!({"data": std::mem::take(&mut ready)}));
            sent = tokio::time::Instant::now();
        }
    }
    if model.runner == Runner::Ollama && !reply.is_done {
        bail!("The model on your computer stopped before it was done");
    }
    if !has_started {
        answer.put("start", json!({"content_type": if is_stream { "text/event-stream" } else { "application/json" }}));
    }
    ready.push_str(&String::from_utf8_lossy(if model.runner != Runner::Ollama { &lines } else { &[] }));
    let last = if is_stream { ready } else { reply.whole().to_string() };
    if !last.is_empty() {
        answer.put("data", json!({"data": last}));
    }
    answer.put("end", json!({}));
    Ok(())
}

/// An event with an error among an answer's. What the model writes is inside
/// "choices", so an error it writes about is not taken for one.
pub(crate) fn error_in(events: &str) -> Option<String> {
    events.lines().filter_map(|l| serde_json::from_str::<Value>(l.strip_prefix("data:")?.trim()).ok()).find(|v| !v["error"].is_null() && v["choices"].is_null()).map(|v| reason(&v.to_string()))
}

const FULL: &str = "context_length_exceeded";

/// In the words the server knows a full window by, so that it makes room.
pub(crate) fn reason(text: &str) -> String {
    let v: Value = serde_json::from_str(text).unwrap_or_default();
    let said = v["error"]["message"].as_str().or_else(|| v["error"].as_str()).unwrap_or(text).trim();
    let low = said.to_lowercase();
    if low.contains("context size") || low.contains("context length") || low.contains("context window") {
        return format!("{FULL}: {}", said.chars().take(1000).collect::<String>());
    }
    if said.is_empty() { "The model on your computer failed.".into() } else { said.chars().take(1000).collect() }
}

// ---- OpenAI's words into Ollama's own, and back ----
//
// Ollama speaks OpenAI's too, but there it can't be told how much to read at
// once, and drops the beginning of what is longer without saying so.

fn for_lm_studio(body: &Value, copy: &str, thinks: bool) -> Value {
    let mut b = body.clone();
    let is_quick = thinks && body["think"] != true;
    if let Some(o) = b.as_object_mut() {
        for hint in ["think", "thinking", "reasoning", "reasoning_effort", "extra_body"] {
            o.remove(hint);
        }
        o.insert("model".into(), json!(copy));
        if is_quick {
            o.insert("reasoning_effort".into(), json!("none"));
        }
    }
    b
}

fn plain(content: &Value) -> (String, Vec<String>) {
    let mut pictures = Vec::new();
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let mut texts = Vec::new();
            for p in parts {
                if let Some(t) = p["text"].as_str() {
                    texts.push(t.to_string());
                } else if let Some((_, data)) = p["image_url"]["url"].as_str().and_then(|u| u.split_once(";base64,")) {
                    pictures.push(data.to_string());
                }
            }
            texts.join("\n")
        }
        _ => String::new(),
    };
    (text, pictures)
}

fn to_ollama(body: &Value, model: &LocalModel, context: u64) -> Value {
    let mut names: HashMap<String, String> = HashMap::new();
    let mut messages = Vec::new();
    for m in body["messages"].as_array().into_iter().flatten() {
        let (text, pictures) = plain(&m["content"]);
        let role = match m["role"].as_str().unwrap_or("user") {
            "developer" => "system",
            r => r,
        };
        let mut to = json!({"role": role, "content": text});
        if !pictures.is_empty() {
            to["images"] = json!(pictures);
        }
        if let Some(calls) = m["tool_calls"].as_array().filter(|c| !c.is_empty()) {
            let calls: Vec<Value> = calls
                .iter()
                .map(|c| {
                    let name = c["function"]["name"].as_str().unwrap_or("");
                    if let Some(id) = c["id"].as_str() {
                        names.insert(id.into(), name.into());
                    }
                    let arguments = match &c["function"]["arguments"] {
                        Value::String(s) => serde_json::from_str(s).ok().filter(Value::is_object).unwrap_or_else(|| json!({})),
                        o => o.clone(),
                    };
                    json!({"function": {"name": name, "arguments": arguments}})
                })
                .collect();
            to["tool_calls"] = json!(calls);
        }
        if role == "tool" {
            if let Some(name) = m["name"].as_str().map(String::from).or_else(|| names.get(m["tool_call_id"].as_str()?).cloned()) {
                to["tool_name"] = json!(name);
            }
        }
        messages.push(to);
    }
    let mut options = json!({"num_ctx": context});
    for (theirs, ours) in [("temperature", "temperature"), ("top_p", "top_p"), ("seed", "seed"), ("stop", "stop"), ("max_tokens", "num_predict"), ("max_completion_tokens", "num_predict")] {
        if !body[theirs].is_null() {
            options[ours] = body[theirs].clone();
        }
    }
    let mut ask = json!({
        "model": model.name, "messages": messages, "stream": true, "options": options,
        // Said when it is too long, rather than cut without a word.
        "truncate": false, "shift": false,
        // Not loaded anew between an agent's steps.
        "keep_alive": "30m",
    });
    if model.thinks {
        ask["think"] = json!(body["think"] == true);
    }
    if body["tool_choice"] != "none" {
        if let Some(tools) = body["tools"].as_array().filter(|t| !t.is_empty()) {
            ask["tools"] = json!(tools);
        }
    }
    match body["response_format"]["type"].as_str() {
        Some("json_object") => ask["format"] = json!("json"),
        Some("json_schema") => ask["format"] = body["response_format"]["json_schema"]["schema"].clone(),
        _ => {}
    }
    ask
}

struct Reply {
    id: String,
    model: String,
    text: String,
    thought: String,
    calls: Vec<Value>,
    finish: &'static str,
    usage: Value,
    is_done: bool,
    began: bool,
}

impl Reply {
    fn new(model: &str) -> Self {
        Self { id: format!("chatcmpl-{}", uuid::Uuid::new_v4().simple()), model: model.into(), text: String::new(), thought: String::new(), calls: Vec::new(), finish: "stop", usage: Value::Null, is_done: false, began: false }
    }

    fn chunk(&self, choices: Value, usage: Value) -> String {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        format!("data: {}\n\n", json!({"id": self.id, "object": "chat.completion.chunk", "created": now, "model": self.model, "choices": choices, "usage": usage}))
    }

    /// One line of Ollama's, as OpenAI's events.
    fn add(&mut self, line: &Value) -> String {
        let m = &line["message"];
        let mut delta = json!({});
        if !self.began {
            self.began = true;
            delta["role"] = json!("assistant");
        }
        if let Some(t) = m["thinking"].as_str().filter(|t| !t.is_empty()) {
            self.thought.push_str(t);
            delta["reasoning"] = json!(t);
        }
        if let Some(t) = m["content"].as_str().filter(|t| !t.is_empty()) {
            self.text.push_str(t);
            delta["content"] = json!(t);
        }
        let mut calls = Vec::new();
        for c in m["tool_calls"].as_array().into_iter().flatten() {
            let arguments = match &c["function"]["arguments"] {
                Value::String(s) => s.clone(),
                Value::Null => "{}".into(),
                o => o.to_string(),
            };
            let call = json!({
                "index": self.calls.len(), "id": format!("call_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]), "type": "function",
                "function": {"name": c["function"]["name"], "arguments": arguments},
            });
            self.calls.push(call.clone());
            calls.push(call);
        }
        if !calls.is_empty() {
            delta["tool_calls"] = json!(calls);
        }
        let mut out = String::new();
        if delta.as_object().is_some_and(|d| !d.is_empty()) {
            out.push_str(&self.chunk(json!([{"index": 0, "delta": delta, "finish_reason": null}]), Value::Null));
        }
        if line["done"] == true {
            self.is_done = true;
            self.finish = if !self.calls.is_empty() {
                "tool_calls"
            } else if line["done_reason"] == "length" {
                "length"
            } else {
                "stop"
            };
            let (asked, said) = (line["prompt_eval_count"].as_u64().unwrap_or(0), line["eval_count"].as_u64().unwrap_or(0));
            self.usage = json!({"prompt_tokens": asked, "completion_tokens": said, "total_tokens": asked + said});
            out.push_str(&self.chunk(json!([{"index": 0, "delta": {}, "finish_reason": self.finish}]), Value::Null));
            out.push_str(&self.chunk(json!([]), self.usage.clone()));
            out.push_str("data: [DONE]\n\n");
        }
        out
    }

    fn whole(&self) -> Value {
        let mut message = json!({"role": "assistant", "content": self.text});
        if !self.thought.is_empty() {
            message["reasoning"] = json!(self.thought);
        }
        if !self.calls.is_empty() {
            message["tool_calls"] = json!(self.calls);
        }
        json!({"id": self.id, "object": "chat.completion", "created": 0, "model": self.model, "choices": [{"index": 0, "message": message, "finish_reason": self.finish}], "usage": self.usage})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> LocalModel {
        LocalModel { name: "m:1".into(), runner: Runner::Ollama, context: 65_536, thinks: true, problem: None }
    }

    #[test]
    fn a_window_that_fits() {
        const GB: u64 = 1 << 30;
        assert!(has_room(10 * GB, 10 * GB, 32 * GB));
        // Part of it on the slow side, or nothing left for the computer.
        assert!(!has_room(10 * GB, 6 * GB, 32 * GB) && !has_room(14 * GB, 14 * GB, 16 * GB));
        assert!(judge(32_768, true).is_some() && judge(65_536, false).is_some() && judge(65_536, true).is_none());
    }

    #[test]
    fn a_conversation_in_ollamas_words() {
        let body = json!({"model": "m:1", "max_tokens": 900, "temperature": 0.2, "think": true, "reasoning_effort": "high", "stream": true,
            "tools": [{"type": "function", "function": {"name": "sh"}}],
            "messages": [
                {"role": "system", "content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}]},
                {"role": "user", "content": [{"type": "text", "text": "look"}, {"type": "image_url", "image_url": {"url": "data:image/png;base64,QUJD"}}]},
                {"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "sh", "arguments": "{\"cmd\":\"ls\"}"}}, {"id": "c2", "function": {"name": "x", "arguments": "{broken"}}]},
                {"role": "tool", "tool_call_id": "c1", "content": "file"},
            ]});
        let to = to_ollama(&body, &model(), 65_536);
        assert_eq!(to["messages"][0]["content"], "a\nb");
        assert_eq!(to["messages"][1]["images"], json!(["QUJD"]));
        assert_eq!(to["messages"][2]["tool_calls"][0]["function"]["arguments"], json!({"cmd": "ls"}));
        assert_eq!(to["messages"][2]["tool_calls"][1]["function"]["arguments"], json!({}));
        assert_eq!(to["messages"][3]["tool_name"], "sh");
        assert_eq!((to["options"]["num_ctx"].as_u64(), to["options"]["num_predict"].as_u64(), &to["think"]), (Some(65_536), Some(900), &json!(true)));
        // Refused by models that don't think.
        assert!(to_ollama(&body, &LocalModel { thinks: false, ..model() }, 65_536)["think"].is_null());
        let studio = for_lm_studio(&body, "m:1:2", true);
        assert!(studio["reasoning_effort"].is_null() && studio["think"].is_null() && studio["model"] == "m:1:2");
        let quick = json!({"model": "m", "think": false});
        assert_eq!(for_lm_studio(&quick, "m", true)["reasoning_effort"], "none");
        assert!(for_lm_studio(&quick, "m", false)["reasoning_effort"].is_null());
    }

    #[test]
    fn an_answer_in_openais_words() {
        let mut r = Reply::new("m:1");
        let lines = [
            json!({"message": {"role": "assistant", "content": "", "thinking": "hm"}, "done": false}),
            json!({"message": {"content": "hi"}, "done": false}),
            json!({"message": {"content": "", "tool_calls": [{"function": {"name": "sh", "arguments": {"cmd": "ls"}}}]}, "done": false}),
            json!({"message": {"content": ""}, "done": true, "done_reason": "stop", "prompt_eval_count": 7, "eval_count": 3}),
        ];
        let out: String = lines.iter().map(|l| r.add(l)).collect();
        let events: Vec<Value> = out.lines().filter_map(|l| serde_json::from_str(l.strip_prefix("data: ")?).ok()).collect();
        assert_eq!(events[0]["choices"][0]["delta"], json!({"role": "assistant", "reasoning": "hm"}));
        assert_eq!(events[1]["choices"][0]["delta"]["content"], "hi");
        assert_eq!(events[2]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"], r#"{"cmd":"ls"}"#);
        assert_eq!(events[3]["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(events[4]["usage"]["total_tokens"], 10);
        assert!(out.ends_with("data: [DONE]\n\n"));
        assert_eq!(r.whole()["choices"][0]["message"]["content"], "hi");
    }

    #[test]
    fn a_full_window_is_said_as_the_server_knows_it() {
        assert!(reason(r#"{"error":"request (9016 tokens) exceeds the available context size (8192 tokens)"}"#).starts_with("context_length_exceeded"));
        assert_eq!(reason(r#"{"error":{"message":"no"}}"#), "no");
        assert!(!reason("").is_empty());
        // LM Studio's, in a stream that began well.
        let said = "event: error\ndata: {\"error\":{\"message\":\"request (9 tokens) exceeds the available context size (8 tokens)\"}}\n\n";
        assert!(error_in(said).unwrap().starts_with(FULL));
        assert_eq!(error_in("data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"error\\\":1}\"}}]}\n\ndata: [DONE]\n"), None);
    }
}
