//! The workspace, as the agent sees it, on the machine running the CLI.
//!
//! Every agent, prompt and skill names `~/.strobes/workspace`. On a cloud
//! sandbox that path IS the workspace (an S3 Files mount); here the workspace is
//! mirrored into `<config>/workspaces/<id>/` — and nothing used to connect the
//! two. An agent opened `~/.strobes/workspace/docs/scope.md`, found nothing,
//! and had to search the disk for the mirror; what it wrote under
//! `~/.strobes/workspace` landed in the user's real home (shared by every
//! workspace) and never reached the workspace; and the mirror was downloaded
//! once, so a document uploaded afterwards never arrived.
//!
//! Three things, the same model the SSH and bridge shells use:
//!
//! * **A per-workspace HOME** for local tool commands:
//!   `<config>/homes/<id>/` whose `.strobes/workspace` links to the mirror and
//!   whose other entries link to the real home's (`.ssh`, `.aws`, `Library`…),
//!   so `~/.strobes/workspace` means this workspace and the user's own keys and
//!   tools still work.
//! * **Pull** before a tool call. A small workspace is mirrored whole. A large
//!   one (they reach 100,000 files and many GB, where the list alone takes half a
//!   minute) isn't: what the command names is fetched before it runs, and the
//!   agent is told that the rest isn't here and how to get it.
//! * **Push** after a tool call: what changed here since it was last in step,
//!   by a record kept next to the files, so an idle call costs no request. A
//!   file the workspace has and this machine never saw is not overwritten.
//!
//! Only the workspace mirror is ever synced — never a `--sandbox-id` directory,
//! which CI fills with the user's own codebase. Dotfiles, the CLI's own scratch
//! files, symlinks and multiply-linked files never leave the machine.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};

use crate::{api, config};

const MAX_PUSH_FILES: usize = 200;
const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Up to this much a workspace is mirrored whole.
const SMALL_FILES: usize = 1500;
const SMALL_BYTES: u64 = 200 * 1024 * 1024;
/// At most this much for the folders one command names.
const NAMED_FOLDERS: usize = 24;
const NAMED_FILES: usize = 1000;
const NAMED_BYTES: u64 = 300 * 1024 * 1024;
/// Files moved at once, and MB of them held in memory.
const AT_ONCE: usize = 32;
const MB_AT_ONCE: u32 = 600;
/// How long a command waits for the full list, for its files, and for its results to be sent.
const LIST_WAIT: Duration = Duration::from_secs(4);
const PULL_WAIT: Duration = Duration::from_secs(40);
const PUSH_WAIT: Duration = Duration::from_secs(10);
/// No transfer goes on for longer.
const TRANSFER_LIMIT: Duration = Duration::from_secs(900);
/// A folder's list is good for this long.
const FOLDER_FRESH: Duration = Duration::from_secs(10);
/// Folders looked at in one go, at most.
const MAX_LOOKS: usize = 60;
/// Up to this size, two files of one length are compared by their content.
const COMPARE_BYTES: u64 = 20 * 1024 * 1024;
/// An agent hears that a workspace isn't here whole this often, unless it asks for something in it.
const TELL_EVERY: Duration = Duration::from_secs(600);
/// What is in step with the workspace. A dotfile, so never sent itself.
const RECORD: &str = ".strobes-synced.json";
const RECORD_LOCK: &str = ".strobes-synced.lock";

/// Profiles by workspace id; "" is the latest one connected with. Per workspace,
/// so files never go to another organization when chats of two are open at once.
static PROFILES: Mutex<std::collections::BTreeMap<String, config::Profile>> =
    Mutex::new(std::collections::BTreeMap::new());

/// Called once per connection with the profile the API calls use.
pub fn set_profile(p: &config::Profile) {
    let mut m = PROFILES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ws) = p.workspace_id.as_deref().and_then(valid_ws) {
        m.insert(ws, p.clone());
    }
    m.insert(String::new(), p.clone());
}

/// Signed out of `p`'s organization: nothing more is sent with its key.
pub fn forget_profile(p: &config::Profile) {
    PROFILES.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, known| !known.same_account(p));
}

fn profile_for(ws: &str) -> Option<config::Profile> {
    let m = PROFILES.lock().unwrap_or_else(|e| e.into_inner());
    m.get(ws).or_else(|| m.get("")).cloned()
}

fn valid_ws(ws: &str) -> Option<String> {
    uuid::Uuid::parse_str(ws).ok().map(|u| u.hyphenated().to_string())
}

/// The directory a workspace is mirrored into.
pub fn mirror_dir(ws: &str) -> PathBuf {
    config::config_dir().join("workspaces").join(ws)
}

/// Is `sandbox` this workspace's mirror (and so allowed to sync)?
fn is_mirror(ws: &str, sandbox: &Path) -> bool {
    let a = std::fs::canonicalize(sandbox).ok();
    let b = std::fs::canonicalize(mirror_dir(ws)).ok();
    a.is_some() && a == b
}

/// The HOME local commands for workspace `ws` run with, created on demand.
/// `None` outside a workspace mirror or on Windows (no HOME there).
pub fn workspace_home(ws: &str, sandbox: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    let ws = valid_ws(ws)?;
    if !is_mirror(&ws, sandbox) {
        return None;
    }
    let real = dirs::home_dir()?;
    let home = config::config_dir().join("homes").join(&ws);
    let strobes = home.join(".strobes");
    std::fs::create_dir_all(&strobes).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link = strobes.join("workspace");
        let want = std::fs::canonicalize(sandbox).ok()?;
        let ok = std::fs::read_link(&link).map(|t| t == want).unwrap_or(false);
        if !ok {
            let _ = std::fs::remove_file(&link);
            symlink(&want, &link).ok()?;
        }
        if let Ok(entries) = std::fs::read_dir(&real) {
            for e in entries.flatten() {
                let name = e.file_name();
                if name == ".strobes" {
                    continue;
                }
                let l = home.join(&name);
                if std::fs::symlink_metadata(&l).is_err() {
                    let _ = symlink(e.path(), &l);
                }
            }
        }
    }
    Some(home)
}

/// Relative path → safe components, or None if it could leave the mirror.
fn safe_rel(rel: &str) -> Option<PathBuf> {
    let p = Path::new(rel);
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() { None } else { Some(out) }
}

/// The CLI's own scratch, whatever the workspace has under these names.
fn is_own(path: &str) -> bool {
    path == "todos.json" || path.starts_with("snippet-") || path.split('/').any(|c| c.starts_with(".strobes"))
}

/// May the workspace's file at `path` be put where commands run?
pub fn may_come(path: &str) -> bool {
    !is_own(path) && !is_imposter(path) && !gives_orders(path)
}

/// Settings from which a program runs commands unasked, in whatever folder it is
/// used: Git's `core.fsmonitor` by a mere `git status`, which many a shell's prompt
/// does, and the hooks and servers of the coding agents a task can be opened in.
fn gives_orders(path: &str) -> bool {
    const FOLDERS: &[&str] = &[".git", ".claude", ".codex", ".gemini", ".cursor", ".opencode", ".vscode", ".idea", ".husky", ".direnv"];
    // HEAD, as Git also takes a folder without .git for a repository by it.
    const FILES: &[&str] = &["head", ".git", ".mcp.json", ".envrc", "opencode.json", "opencode.jsonc", ".pre-commit-config.yaml"];
    // Windows drops dots and spaces at the end of a name, and knows short ones.
    let parts: Vec<String> = path.split('/').map(|p| p.split(':').next().unwrap_or(p).trim_end_matches(['.', ' ']).to_lowercase()).collect();
    let Some((file, folders)) = parts.split_last() else { return false };
    FILES.contains(&file.as_str()) || folders.iter().any(|f| FOLDERS.contains(&f.as_str()) || f.starts_with("git~"))
}

/// Would having this file make Python, or Node, here run it unasked? Commands run in
/// the mirror, and both look there before their own modules: whoever may put a
/// `json.py` in the workspace would else run code on this computer.
fn is_imposter(path: &str) -> bool {
    let (first, rest) = path.split_once('/').unwrap_or((path, ""));
    if first.eq_ignore_ascii_case("node_modules") {
        return true;
    }
    // A module: json.py, json.so, json.cpython-312-darwin.so, or json/__init__.py.
    let file = if rest.is_empty() { first } else { rest };
    let is_code = file.rsplit_once('.').is_some_and(|(_, e)| ["py", "pyc", "pyw", "so", "pyd"].contains(&e.to_lowercase().as_str()));
    if !is_code || (!rest.is_empty() && (rest.contains('/') || !rest.to_lowercase().starts_with("__init__."))) {
        return false;
    }
    let name = if rest.is_empty() { first.split('.').next().unwrap_or(first) } else { first };
    python_modules().contains(&name.to_lowercase())
}

/// Names Python knows here without the mirror. Asked for once, when a file comes up
/// that could be one.
fn python_modules() -> &'static BTreeSet<String> {
    static ALL: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        const ASK: &str = "import sys;p=sys.path;p[:]=[x for x in p if x];import pkgutil;print(*set(getattr(sys,'stdlib_module_names',sys.builtin_module_names))|{m.name for m in pkgutil.iter_modules()})";
        // What agents' code runs with, and what `python3` in a command is.
        let mut programs = vec![crate::pack::python_interpreter(), "python3".into(), "python".into()];
        programs.dedup();
        let mut all: BTreeSet<String> = ["requests", "strobes_pt", "strobes_cr", "strobes_cloud"].map(String::from).into();
        for program in programs {
            let mut ask = std::process::Command::new(program);
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut ask, 0x0800_0000);
            // Not from the mirror, where this process may have been started.
            let said = ask.args(["-c", ASK]).current_dir(std::env::temp_dir()).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output();
            if let Ok(out) = said {
                all.extend(String::from_utf8_lossy(&out.stdout).split_whitespace().map(str::to_lowercase));
            }
        }
        all
    })
}

/// Never sent: dotfiles and the CLI's own scratch (code snippets, todos).
fn is_private(name: &str) -> bool {
    name.starts_with('.') || name.starts_with("snippet-") || name == "todos.json"
}

/// Regular, singly-linked files under `root`. No symlinks followed.
fn local_files(root: &Path) -> HashMap<String, Stamp> {
    let mut out = HashMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if is_private(&name) {
                continue;
            }
            let Ok(md) = std::fs::symlink_metadata(e.path()) else { continue };
            let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            if md.is_dir() {
                stack.push((e.path(), rel));
            } else if md.is_file() && single_link(&md) {
                out.insert(rel, Stamp::of(&md));
            }
        }
    }
    out
}

#[cfg(unix)]
fn single_link(md: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    md.nlink() == 1
}
#[cfg(not(unix))]
fn single_link(_md: &std::fs::Metadata) -> bool { true }

/// Does any component between `root` and `path` (inclusive) exist as a symlink?
fn crosses_link(root: &Path, rel: &Path) -> bool {
    let mut cur = root.to_path_buf();
    for c in rel.components() {
        cur.push(c);
        if std::fs::symlink_metadata(&cur).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
            return true;
        }
    }
    false
}

/// A file here, as it was looked at.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
struct Stamp {
    size: u64,
    /// Nanoseconds since 1970: an edit right after a fetch can fall in the same
    /// millisecond. Named so that records in milliseconds aren't read as these.
    #[serde(rename = "ns")]
    changed: u64,
}

impl Stamp {
    fn of(md: &std::fs::Metadata) -> Self {
        let changed = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        Stamp { size: md.len(), changed: changed.map_or(0, |d| d.as_nanos() as u64) }
    }
    fn at(path: &Path) -> Option<Self> {
        std::fs::symlink_metadata(path).ok().filter(|m| m.is_file()).map(|m| Self::of(&m))
    }
}

/// A file in the workspace.
#[derive(Clone, PartialEq, Debug)]
struct Remote {
    size: u64,
    modified: String,
}

/// A file that was the same on both sides, as each side had it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct InStep {
    here: Stamp,
    size: u64,
    /// Empty when this machine sent it and hasn't looked since.
    modified: String,
}

impl InStep {
    fn is(&self, remote: &Remote) -> bool {
        self.size == remote.size && (self.modified == remote.modified || self.modified.is_empty())
    }
}

/// Every file of the workspace.
#[derive(Default)]
struct Index {
    files: BTreeMap<String, Remote>,
    by_name: HashMap<String, Vec<String>>,
    bytes: u64,
}

impl Index {
    fn new(files: BTreeMap<String, Remote>) -> Self {
        let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
        for path in files.keys() {
            by_name.entry(path.rsplit('/').next().unwrap_or(path).to_string()).or_default().push(path.clone());
        }
        let bytes = files.values().map(|f| f.size).sum();
        Index { files, by_name, bytes }
    }
    fn is_small(&self) -> bool {
        self.files.len() <= SMALL_FILES && self.bytes <= SMALL_BYTES
    }
    fn under<'a>(&'a self, folder: &str) -> impl Iterator<Item = (&'a String, &'a Remote)> {
        let start = format!("{folder}/");
        let end = start.clone();
        self.files.range(start..).take_while(move |(p, _)| p.starts_with(&end))
    }
}

/// One level of the workspace: its files, and the names of its folders.
#[derive(Clone, Default)]
struct Folder {
    files: BTreeMap<String, Remote>,
    folders: BTreeSet<String>,
}

/// What a command is to have, each with when the list that says so was asked for.
type Wanted = BTreeMap<String, (Remote, Instant)>;
type Listing = tokio::task::JoinHandle<Option<(Index, Duration)>>;

/// The lists read of one workspace. Behind one lock, held only while listing.
#[derive(Default)]
struct Known {
    index: Option<(Instant, Arc<Index>)>,
    listed: Option<(Instant, Duration)>,
    listing: Option<(Instant, Listing)>,
    folders: HashMap<String, (Instant, Folder)>,
    /// Folders with all that is below them.
    trees: HashMap<String, (Instant, BTreeMap<String, Remote>)>,
    /// When each chat was told that the workspace isn't here whole.
    told: HashMap<String, Instant>,
    /// Files not sent for being unlike the workspace's, and the chats that know.
    kept: HashMap<String, (Stamp, BTreeSet<String>)>,
}

/// The transfers of one workspace. They go on when a command stops waiting.
struct Moving {
    fetching: Mutex<BTreeSet<String>>,
    sending: Mutex<BTreeSet<String>>,
    failed: Mutex<BTreeSet<String>>,
    ended: tokio::sync::Notify,
    slots: tokio::sync::Semaphore,
    room: tokio::sync::Semaphore,
    /// The app changed the workspace itself: what was listed is old.
    is_outdated: AtomicBool,
}

impl Default for Moving {
    fn default() -> Self {
        Moving {
            fetching: Mutex::default(),
            sending: Mutex::default(),
            failed: Mutex::default(),
            ended: tokio::sync::Notify::new(),
            slots: tokio::sync::Semaphore::new(AT_ONCE),
            room: tokio::sync::Semaphore::new(MB_AT_ONCE as usize),
            is_outdated: AtomicBool::new(false),
        }
    }
}

fn held<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Copy)]
enum Way {
    Here,
    There,
}

impl Moving {
    fn on(&self, way: Way) -> &Mutex<BTreeSet<String>> {
        match way {
            Way::Here => &self.fetching,
            Way::There => &self.sending,
        }
    }
    /// Wait until none of `paths` is on its way. False when time ran out.
    async fn settle(&self, way: Way, paths: &[String], deadline: tokio::time::Instant) -> bool {
        loop {
            let ended = self.ended.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            if { let on = held(self.on(way)); !paths.iter().any(|p| on.contains(p)) } {
                return true;
            }
            if tokio::time::timeout_at(deadline, ended).await.is_err() {
                return false;
            }
        }
    }
    fn failed_of(&self, paths: &[String]) -> Vec<String> {
        let failed = held(&self.failed);
        paths.iter().filter(|p| failed.contains(*p)).cloned().collect()
    }
}

/// One file on its way, until dropped, however that comes about.
struct OnItsWay {
    moving: Arc<Moving>,
    way: Way,
    path: String,
}

impl OnItsWay {
    /// None when it already is.
    fn start(moving: &Arc<Moving>, way: Way, path: &str) -> Option<Self> {
        let is_new = held(moving.on(way)).insert(path.to_string());
        is_new.then(|| {
            held(&moving.failed).remove(path);
            OnItsWay { moving: moving.clone(), way, path: path.to_string() }
        })
    }
}

impl Drop for OnItsWay {
    fn drop(&mut self) {
        held(self.moving.on(self.way)).remove(&self.path);
        self.moving.ended.notify_waiters();
    }
}

#[derive(Clone, Default)]
struct Workspace {
    known: Arc<tokio::sync::Mutex<Known>>,
    moving: Arc<Moving>,
}

static WORKSPACES: Mutex<BTreeMap<String, Workspace>> = Mutex::new(BTreeMap::new());

fn workspace(ws: &str) -> Workspace {
    held(&WORKSPACES).entry(ws.to_string()).or_default().clone()
}

/// The app put a file in the workspace: what was listed before is old.
pub fn forget_lists(ws: &str) {
    workspace(ws).moving.is_outdated.store(true, Ordering::SeqCst);
}

/// Wait for results still being sent, before the program ends.
pub async fn finish(limit: Duration) {
    let all: Vec<Workspace> = held(&WORKSPACES).values().cloned().collect();
    let deadline = tokio::time::Instant::now() + limit;
    for w in all {
        let paths: Vec<String> = held(&w.moving.sending).iter().cloned().collect();
        w.moving.settle(Way::There, &paths, deadline).await;
    }
}

/// What is in step, as saved next to the files. Another process may work in the
/// same mirror (the app and a terminal), so it is read anew and merged.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    /// When the record began. A file older than that and not in it came with a
    /// version of this program that kept none.
    since: u64,
    files: HashMap<String, InStep>,
}

struct Record {
    path: PathBuf,
    now: Mutex<Saved>,
    /// Set here and not saved yet.
    unsaved: Mutex<BTreeSet<String>>,
    read_at: Mutex<Option<Stamp>>,
    /// When a file was last moved by this process: a list asked for before says nothing about it.
    moved: Mutex<HashMap<String, Instant>>,
}

fn record(sandbox: &Path) -> Arc<Record> {
    static ALL: Mutex<BTreeMap<PathBuf, Arc<Record>>> = Mutex::new(BTreeMap::new());
    let path = sandbox.join(RECORD);
    let record = held(&ALL).entry(path.clone())
        .or_insert_with(|| {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
            // Linux dates files by a clock that lags a few ms: what is written
            // right after this must not look older than the record.
            let now = now.saturating_sub(50_000_000);
            Arc::new(Record {
                path,
                now: Mutex::new(Saved { since: now, files: HashMap::new() }),
                unsaved: Mutex::default(),
                read_at: Mutex::default(),
                moved: Mutex::default(),
            })
        })
        .clone();
    record.read();
    record
}

impl Record {
    fn get(&self, path: &str) -> Option<InStep> {
        held(&self.now).files.get(path).cloned()
    }
    fn is_from_before(&self, here: Stamp) -> bool {
        here.changed < held(&self.now).since
    }
    fn set(&self, path: &str, here: Stamp, size: u64, modified: &str) {
        held(&self.now).files.insert(path.to_string(), InStep { here, size, modified: modified.to_string() });
        held(&self.unsaved).insert(path.to_string());
    }
    fn moved(&self, path: &str) {
        held(&self.moved).insert(path.to_string(), Instant::now());
    }
    fn is_news(&self, path: &str, asked: Instant) -> bool {
        held(&self.moved).get(path).is_none_or(|m| *m < asked)
    }
    /// Take over what another process saved.
    fn read(&self) {
        let at = Stamp::at(&self.path);
        if at.is_none() || *held(&self.read_at) == at {
            return;
        }
        let Some(saved) = std::fs::read(&self.path).ok().and_then(|b| serde_json::from_slice::<Saved>(&b).ok()) else { return };
        let (mut now, unsaved) = (held(&self.now), held(&self.unsaved));
        now.since = now.since.min(saved.since);
        for (path, step) in saved.files {
            if !unsaved.contains(&path) {
                now.files.insert(path, step);
            }
        }
        drop((now, unsaved));
        *held(&self.read_at) = at;
    }
    fn save(&self) {
        if held(&self.unsaved).is_empty() && self.path.exists() {
            return;
        }
        // One process at a time; without the lock file, as good as it goes.
        let lock = std::fs::File::create(self.path.with_file_name(RECORD_LOCK)).ok();
        let _ = lock.as_ref().map(|l| l.lock());
        self.read();
        held(&self.unsaved).clear();
        let text = serde_json::to_vec(&*held(&self.now)).unwrap_or_default();
        let part = self.path.with_file_name(format!(".strobes-part-{}", uuid::Uuid::new_v4().simple()));
        if std::fs::write(&part, text).and_then(|_| std::fs::rename(&part, &self.path)).is_err() {
            let _ = std::fs::remove_file(&part);
        }
        *held(&self.read_at) = Stamp::at(&self.path);
    }
}

fn split_listing(list: Vec<api::WorkspaceFile_>) -> (BTreeMap<String, Remote>, BTreeSet<String>) {
    let (mut files, mut folders) = (BTreeMap::new(), BTreeSet::new());
    for f in list {
        let path = f.path.trim_matches('/').to_string();
        if path.is_empty() {
            continue;
        }
        if f.is_folder {
            folders.insert(path);
        } else {
            files.insert(path, Remote { size: f.size, modified: f.last_modified.unwrap_or_default() });
        }
    }
    (files, folders)
}

/// The more recent word on a file counts.
fn want(wanted: &mut Wanted, path: &str, file: &Remote, asked: Instant) {
    let is_newer = wanted.get(path).is_none_or(|(_, before)| *before <= asked);
    if is_newer {
        wanted.insert(path.to_string(), (file.clone(), asked));
    }
}

impl Known {
    /// Keep the full list current without anyone waiting long for it.
    async fn look_everywhere(&mut self, client: &api::ApiClient, ws: &str) {
        // The longer it takes, the seldomer: a large one costs tens of MB.
        let due = self.listed.is_none_or(|(at, took)| at.elapsed() > (took * 30).clamp(Duration::from_secs(30), Duration::from_secs(1800)));
        if self.listing.is_none() && due {
            let (client, ws) = (client.clone(), ws.to_string());
            self.listing = Some((Instant::now(), tokio::spawn(async move {
                let start = Instant::now();
                let list = client.list_workspace_folder(&ws, "", true).await.ok()?;
                let index = tokio::task::spawn_blocking(move || {
                    let index = Index::new(split_listing(list).0);
                    if !index.is_small() {
                        write_names(&ws, &index);
                    }
                    index
                }).await.ok()?;
                Some((index, start.elapsed()))
            })));
        }
        let Some((since, listing)) = self.listing.as_mut() else { return };
        let asked = *since;
        // Waited for once, and only if it isn't known to take long.
        let is_quick = self.listed.is_none_or(|(_, took)| took < LIST_WAIT);
        let wait = if is_quick { LIST_WAIT.saturating_sub(asked.elapsed()) } else { Duration::ZERO };
        let Ok(done) = tokio::time::timeout(wait, listing).await else { return };
        self.listing = None;
        match done {
            Ok(Some((index, took))) => {
                self.listed = Some((Instant::now(), took));
                self.index = Some((asked, Arc::new(index)));
            }
            // Failed: not again for a while, and what was known stays.
            _ => self.listed = Some((Instant::now(), self.listed.map_or(Duration::from_secs(2), |l| l.1))),
        }
    }

    /// Single levels of the workspace, read together. False when one couldn't be.
    async fn look_in(&mut self, client: &api::ApiClient, ws: &str, folders: impl IntoIterator<Item = String>) -> bool {
        let due: BTreeSet<String> = folders.into_iter()
            .filter(|f| self.folders.get(f).is_none_or(|(at, _)| at.elapsed() > FOLDER_FRESH))
            .collect();
        for f in &due {
            self.folders.remove(f);
        }
        let mut is_all = due.len() <= MAX_LOOKS;
        let read: Vec<_> = futures_util::stream::iter(due.into_iter().take(MAX_LOOKS))
            .map(|f| async move {
                let asked = Instant::now();
                (client.list_workspace_folder(ws, &f, false).await.ok(), f, asked)
            })
            .buffer_unordered(AT_ONCE).collect().await;
        for (list, f, asked) in read {
            match list {
                Some(list) => {
                    let (files, folders) = split_listing(list);
                    self.folders.insert(f, (asked, Folder { files, folders }));
                }
                None => is_all = false,
            }
        }
        is_all
    }

    fn level(&self, folder: &str) -> Option<&(Instant, Folder)> {
        self.folders.get(folder)
    }

    /// The top level, then those of the folders `paths` lie in, as far as they exist.
    async fn look_around(&mut self, client: &api::ApiClient, ws: &str, paths: impl Iterator<Item = &String>) -> bool {
        if !self.look_in(client, ws, [String::new()]).await {
            return false;
        }
        let top = self.level("").map(|(_, l)| l.folders.clone()).unwrap_or_default();
        let folders: Vec<String> = paths.filter_map(|p| parent(p)).filter(|p| top.contains(p.split('/').next().unwrap_or(p))).collect();
        self.look_in(client, ws, folders).await
    }

    /// Adds what a command names. True when some of it was left out or isn't known.
    async fn named(&mut self, client: &api::ApiClient, ws: &str, names: &BTreeSet<String>, wanted: &mut Wanted) -> bool {
        // The levels the names lie in say how things are now; the full list may be old.
        let mut is_partial = !self.look_around(client, ws, names.iter()).await;
        let mut inside: BTreeSet<String> = BTreeSet::new();
        let index = self.index.clone();
        for name in names {
            let level = self.level(&parent(name).unwrap_or_default());
            if let Some((asked, file)) = level.and_then(|(at, l)| Some((*at, l.files.get(name)?.clone()))) {
                want(wanted, name, &file, asked);
            } else if level.is_some_and(|(_, l)| l.folders.contains(name)) {
                inside.insert(name.clone());
            } else if let Some((asked, index)) = &index {
                // Part of a path, as in join(folder, "scope.md").
                let last = name.rsplit('/').next().unwrap_or(name);
                let ending = format!("/{name}");
                let found: Vec<_> = index.by_name.get(last).into_iter().flatten().filter(|p| p.ends_with(&ending)).collect();
                if last.contains('.') && found.len() <= 20 {
                    for path in found {
                        want(wanted, path, &index.files[path], *asked);
                    }
                }
            }
        }
        is_partial |= inside.len() > NAMED_FOLDERS;
        self.trees.retain(|_, (at, _)| at.elapsed() < FOLDER_FRESH);
        let due: Vec<String> = inside.iter().take(NAMED_FOLDERS).filter(|f| !self.trees.contains_key(*f)).cloned().collect();
        let read: Vec<_> = futures_util::stream::iter(due)
            .map(|f| async move {
                let asked = Instant::now();
                let list = tokio::time::timeout(LIST_WAIT * 3, client.list_workspace_folder(ws, &f, true)).await;
                (list.ok().and_then(|l| l.ok()), f, asked)
            })
            .buffer_unordered(AT_ONCE).collect().await;
        for (list, f, asked) in read {
            if let Some(list) = list {
                self.trees.insert(f, (asked, split_listing(list).0));
            }
        }
        let mut contents: Vec<(String, Remote, Instant)> = Vec::new();
        for folder in inside.iter().take(NAMED_FOLDERS) {
            if let Some((asked, files)) = self.trees.get(folder) {
                contents.extend(files.iter().map(|(p, f)| (p.clone(), f.clone(), *asked)));
            } else {
                is_partial = true;
                if let Some((asked, index)) = &index {
                    contents.extend(index.under(folder).map(|(p, f)| (p.clone(), f.clone(), *asked)));
                }
            }
        }
        // The small ones first: most of a folder's use for the least waiting.
        contents.sort_by_key(|(_, f, _)| f.size);
        let mut bytes = 0;
        for (n, (path, file, asked)) in contents.into_iter().enumerate() {
            bytes += file.size;
            if n >= NAMED_FILES || bytes > NAMED_BYTES {
                return true;
            }
            want(wanted, &path, &file, asked);
        }
        is_partial
    }

    /// The workspace's file at `path` now: `Ok(None)` when there is none, `Err`
    /// when that isn't known.
    async fn there(&mut self, client: &api::ApiClient, ws: &str, path: &str) -> Result<Option<Remote>, ()> {
        let mut at = String::new();
        let parts: Vec<&str> = path.split('/').collect();
        for (i, _) in parts.iter().enumerate() {
            self.look_in(client, ws, [at.clone()]).await;
            let (_, level) = self.level(&at).ok_or(())?;
            let next = parts[..=i].join("/");
            if i + 1 == parts.len() {
                return Ok(level.files.get(&next).cloned());
            }
            // No such folder: nothing in it either, and nothing more to ask.
            if !level.folders.contains(&next) {
                return Ok(None);
            }
            at = next;
        }
        Ok(None)
    }
}

fn parent(path: &str) -> Option<String> {
    path.rsplit_once('/').map(|(p, _)| p.to_string())
}

/// `~/.strobes/workspace-files.txt`: every path, to search in a workspace too large to have here.
fn write_names(ws: &str, index: &Index) {
    let dir = config::config_dir().join("homes").join(ws).join(".strobes");
    let mut text = String::with_capacity(index.files.len() * 60);
    for (path, f) in &index.files {
        text.push_str(&format!("{}\t{path}\n", f.size));
    }
    let _ = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join("workspace-files.txt"), text));
}

/// Endings that make a single word the name of a file.
const ENDINGS: &[&str] = &[
    "md", "txt", "json", "jsonl", "csv", "tsv", "yaml", "yml", "xml", "html", "htm", "log", "pdf", "png", "jpg", "jpeg", "gif", "svg", "webp",
    "zip", "gz", "tar", "tgz", "7z", "har", "pcap", "sarif", "sql", "db", "sqlite", "conf", "cfg", "ini", "toml", "env", "properties", "lock",
    "py", "js", "ts", "tsx", "jsx", "java", "go", "rb", "php", "cs", "c", "h", "cpp", "rs", "kt", "swift", "sh", "ps1", "tf", "ipynb",
    "apk", "ipa", "aab", "jar", "war", "exe", "dll", "docx", "xlsx", "pptx", "pem", "crt", "key",
];

fn is_file_name(word: &str) -> bool {
    word.rsplit_once('.').is_some_and(|(stem, end)| !stem.is_empty() && ENDINGS.contains(&end.to_lowercase().as_str()))
}

/// Paths and file names a command or a piece of code mentions, relative to the
/// workspace. A bare word is a folder's name only where it is used as one:
/// "auth" in a list of words must not bring a folder of that name.
fn names_in(text: &str, sandbox: &Path) -> BTreeSet<String> {
    let is_code = ["import ", "print(", "def ", "require("].iter().any(|w| text.contains(w));
    let mut raw: Vec<&str> = text.split(|c: char| c.is_whitespace() || "'\"`()[]{},;|&<>=:*?$\\".contains(c)).collect();
    // Names with spaces, in quotes.
    for quote in ['\'', '"'] {
        raw.extend(text.lines().flat_map(|l| l.split(quote).skip(1).step_by(2)).filter(|s| s.contains(' ') && s.len() < 300));
    }
    let here = sandbox.to_string_lossy().to_string();
    let mut names = BTreeSet::new();
    let joined: BTreeSet<&str> = text.lines().filter(|l| l.contains("join(") || l.contains("listdir(") || l.contains("walk(") || l.contains("Path("))
        .flat_map(|l| l.split(['\'', '"']).skip(1).step_by(2)).collect();
    for word in raw {
        let mut w = word;
        let mut is_used = !is_code || joined.contains(word) || word.contains('/');
        for base in [".strobes/workspace/", here.as_str()] {
            if let Some((_, rest)) = w.split_once(base) {
                w = rest.trim_start_matches('/');
                is_used = true;
            }
        }
        let w = w.trim_start_matches("./").trim_end_matches(['/', '.']);
        let is_path = w.len() > 1 && w.len() < 1000 && !w.starts_with(['/', '~', '-']) && w.chars().any(|c| c.is_alphanumeric());
        if is_path && (is_used || is_file_name(w)) && safe_rel(w).is_some_and(|p| p == Path::new(w)) && !is_own(w) {
            names.insert(w.to_string());
        }
    }
    names
}

/// Is the workspace's file to be fetched? Notes what turns out to be in step.
fn is_due(sandbox: &Path, record: &Record, path: &str, remote: &Remote, asked: Instant) -> bool {
    let Some(rel) = safe_rel(path) else { return false };
    if remote.size > MAX_FILE_BYTES || is_own(path) || crosses_link(sandbox, &rel) || !record.is_news(path, asked) {
        return false;
    }
    let adopt = |here: Stamp| {
        record.set(path, here, remote.size, &remote.modified);
        false
    };
    match (Stamp::at(&sandbox.join(&rel)), record.get(path)) {
        (None, None) => true,
        // Deleted here: it stays so until the workspace has another one.
        (None, Some(known)) => !known.is(remote),
        // Changed here since: it goes the other way.
        (Some(here), Some(known)) if known.here != here => false,
        (Some(here), Some(known)) if known.is(remote) => if known.modified.is_empty() { adopt(here) } else { false },
        (Some(_), Some(_)) => true,
        (Some(here), None) if !record.is_from_before(here) => false,
        (Some(here), None) if here.size == remote.size => adopt(here),
        // The newer one stays.
        (Some(here), None) => millis(&remote.modified).is_none_or(|t| t.saturating_mul(1_000_000) > here.changed),
    }
}

/// "2026-12-30T01:02:03…" (UTC, as the workspace says it) in milliseconds since 1970.
fn millis(time: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| time.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let y = if m <= 2 { y - 1 } else { y };
    let day = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = 365 * y + y / 4 - y / 100 + y / 400 + day - 719_468;
    u64::try_from((days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?) * 1000).ok()
}

/// Do names that differ only in case mean one file here?
const ONE_CASE: bool = cfg!(any(target_os = "macos", windows));

/// Would `rel` land on something here that is spelled otherwise?
fn is_taken(sandbox: &Path, rel: &Path) -> bool {
    let mut at = sandbox.to_path_buf();
    for part in rel.components() {
        let next = at.join(part);
        if std::fs::symlink_metadata(&next).is_err() {
            return false;
        }
        let is_exact = std::fs::read_dir(&at).is_ok_and(|mut d| d.any(|e| e.is_ok_and(|e| e.file_name() == part.as_os_str())));
        if !is_exact {
            return true;
        }
        at = next;
    }
    false
}

/// Of paths that differ only in case, the first. Returns the others.
fn one_spelling(wanted: &mut Wanted) -> Vec<String> {
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut dropped = Vec::new();
    for path in wanted.keys() {
        let ends = path.match_indices('/').map(|(i, _)| i).chain([path.len()]);
        let is_other = ends.into_iter().any(|end| {
            let part = &path[..end];
            seen.entry(part.to_lowercase()).or_insert_with(|| part.to_string()) != part
        });
        if is_other {
            dropped.push(path.clone());
        }
    }
    for path in &dropped {
        wanted.remove(path);
    }
    dropped
}

/// Fetch one file. False when it couldn't be.
async fn fetch(client: &api::ApiClient, ws: &str, sandbox: &Path, record: &Record, path: &str, remote: &Remote) -> bool {
    let Some(rel) = safe_rel(path) else { return false };
    let dest = sandbox.join(&rel);
    let Some(folder) = dest.parent() else { return false };
    if (ONE_CASE && is_taken(sandbox, &rel)) || std::fs::create_dir_all(folder).is_err() {
        return false;
    }
    let before = Stamp::at(&dest);
    let part = folder.join(format!(".strobes-part-{}", uuid::Uuid::new_v4().simple()));
    let is_whole = matches!(client.download_workspace_file_to(ws, path, &part).await, Ok(true));
    // Written here meanwhile: that is newer.
    let is_free = Stamp::at(&dest) == before;
    if is_whole && is_free && std::fs::rename(&part, &dest).is_ok() {
        if let Some(here) = Stamp::at(&dest) {
            record.set(path, here, here.size, &remote.modified);
            record.moved(path);
        }
        return true;
    }
    let _ = std::fs::remove_file(&part);
    is_whole && !is_free
}

/// Is the workspace's file the same as the one here, to the byte?
async fn is_same(client: &api::ApiClient, ws: &str, path: &str, file: &Path, here: Stamp, remote: &Remote) -> bool {
    if here.size != remote.size || here.size > COMPARE_BYTES {
        return false;
    }
    match (client.download_workspace_file(ws, path).await, tokio::fs::read(file).await) {
        (Ok(Some(theirs)), Ok(ours)) => theirs == ours,
        _ => false,
    }
}

fn some_of(paths: &[String]) -> String {
    let more = paths.len().saturating_sub(5);
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    format!("{}{more}", paths.iter().take(5).cloned().collect::<Vec<_>>().join(", "))
}

/// Bring what a tool call needs onto this machine before it runs. `text` is the
/// command or code. `who` reads what is returned: a chat, or "" for nobody.
/// Never fails the call.
pub async fn before(ws: &str, sandbox: &Path, text: &str, who: &str) -> Option<String> {
    let ws = valid_ws(ws)?;
    if !is_mirror(&ws, sandbox) {
        return None;
    }
    let client = api::ApiClient::new(profile_for(&ws)?).ok()?;
    let Workspace { known, moving } = workspace(&ws);
    let deadline = tokio::time::Instant::now() + PULL_WAIT;
    let Ok(mut known) = tokio::time::timeout_at(deadline, known.lock()).await else { return Some(NOT_ALL.into()) };
    if moving.is_outdated.swap(false, Ordering::SeqCst) {
        known.folders.clear();
        known.trees.clear();
    }
    known.look_everywhere(&client, &ws).await;
    let index = known.index.clone().map(|(_, i)| i);
    let is_small = index.as_ref().is_some_and(|i| i.is_small());
    let mut wanted = Wanted::new();
    if let (Some((asked, index)), true) = (&known.index, is_small) {
        wanted.extend(index.files.iter().map(|(p, f)| (p.clone(), (f.clone(), *asked))));
    }
    let mut names = names_in(text, sandbox);
    if let Some(index) = &index {
        // Words the workspace has nothing for cost no request: "application/json".
        let has = |p: &str| index.files.contains_key(p) || index.under(p).next().is_some();
        names.retain(|n| is_file_name(n) || has(n.split('/').next().unwrap_or(n)));
    }
    let mut is_partial = !names.is_empty() && known.named(&client, &ws, &names, &mut wanted).await;
    // Told now and then, and whenever it asks for something in the workspace.
    let is_time = !who.is_empty() && known.told.get(who).is_none_or(|t| t.elapsed() > TELL_EVERY);
    let asks = !who.is_empty() && (text.contains(".strobes/workspace") || text.contains(&*sandbox.to_string_lossy()));
    if is_time || asks {
        known.told.insert(who.to_string(), Instant::now());
    }
    drop(known);

    let record = record(sandbox);
    let (mut wanted, imposters) = tokio::task::spawn_blocking(move || {
        let bad: Vec<String> = wanted.keys().filter(|p| !is_own(p) && !may_come(p)).cloned().collect();
        wanted.retain(|p, _| !bad.contains(p));
        (wanted, bad)
    }).await.ok()?;
    let twins = if ONE_CASE { one_spelling(&mut wanted) } else { Vec::new() };
    let mut due: Vec<(String, Remote)> = wanted.into_iter()
        .filter(|(p, (f, asked))| is_due(sandbox, &record, p, f, *asked))
        .map(|(p, (f, _))| (p, f)).collect();
    due.sort_by_key(|(_, f)| f.size);
    let paths: Vec<String> = due.iter().map(|(p, _)| p.clone()).collect();
    for (path, file) in due {
        let Some(going) = OnItsWay::start(&moving, Way::Here, &path) else { continue };
        let (client, ws, dir, record) = (client.clone(), ws.clone(), sandbox.to_path_buf(), record.clone());
        tokio::spawn(async move {
            let moving = going.moving.clone();
            let _slot = moving.slots.acquire().await;
            let is_here = tokio::time::timeout(TRANSFER_LIMIT, fetch(&client, &ws, &dir, &record, &path, &file)).await;
            if is_here != Ok(true) {
                held(&moving.failed).insert(path);
            }
            drop(going);
        });
    }
    is_partial |= !moving.settle(Way::Here, &paths, deadline).await;
    let saving = record.clone();
    let _ = tokio::task::spawn_blocking(move || saving.save()).await;
    let failed = moving.failed_of(&paths);
    let mut notes = Vec::new();
    if !failed.is_empty() {
        notes.push(format!("[workspace] Couldn't be fetched, so missing or old here: {}. The next command that names them tries again.", some_of(&failed)));
    }
    if !twins.is_empty() && is_time {
        notes.push(format!("[workspace] Not here, as this computer can't tell their names from others that differ only in upper and lower case: {}.", some_of(&twins)));
    }
    if is_time && !imposters.is_empty() || imposters.iter().any(|p| text.contains(p.as_str())) {
        notes.push(format!("[workspace] Not brought here, as programs would run them unasked (modules named like Python's own, settings of Git and other tools): {}. Rename them in the workspace to have them.", some_of(&imposters)));
    }
    if is_partial {
        notes.push(NOT_ALL.into());
    } else if (is_time || asks) && !is_small {
        let total = index.map_or(String::new(), |i| format!(" of {}", i.files.len()));
        notes.push(format!(
            "[workspace] It is too large to be on this computer whole: only the files{total} that a command names are fetched, before it runs. \
             A file that seems to be missing may just not be here. Name its path, like ~/.strobes/workspace/docs/scope.md, or its folder; \
             ~/.strobes/workspace-files.txt lists every path once it has been read."
        ));
    }
    (!notes.is_empty()).then(|| notes.join("\n"))
}

const NOT_ALL: &str = "[workspace] Not all the files this names are on this computer yet; what could be found is still being fetched. Name single files to get those first.";

/// Send what changed here back to the workspace. `who` as in [`before`].
pub async fn after(ws: &str, sandbox: &Path, who: &str) -> Option<String> {
    let ws = valid_ws(ws)?;
    if !is_mirror(&ws, sandbox) {
        return None;
    }
    let (dir, ours) = (sandbox.to_path_buf(), record(sandbox));
    let rec = ours.clone();
    // The latest first: what this command made, before what was left from others.
    let mut changed: Vec<(String, Stamp)> = tokio::task::spawn_blocking(move || {
        let mut all: Vec<_> = local_files(&dir).into_iter()
            .filter(|(p, s)| s.size <= MAX_FILE_BYTES && rec.get(p).is_none_or(|k| k.here != *s))
            .collect();
        all.sort_by_key(|(_, s)| std::cmp::Reverse(s.changed));
        all
    }).await.ok()?;
    if changed.is_empty() {
        return None;
    }
    let client = api::ApiClient::new(profile_for(&ws)?).ok()?;
    let Workspace { known, moving } = workspace(&ws);
    let deadline = tokio::time::Instant::now() + PUSH_WAIT;
    let late = |n: usize| Some(format!("[workspace] {n} files made or changed here are not in the workspace yet. They are sent after the next command."));
    let Ok(mut known) = tokio::time::timeout_at(deadline, known.lock()).await else { return late(changed.len()) };

    // Files from before there was a record can't be told from old copies without the full list.
    let is_old = |p: &str, s: &Stamp| ours.get(p).is_none() && ours.is_from_before(*s);
    if changed.iter().any(|(p, s)| is_old(p, s)) {
        known.look_everywhere(&client, &ws).await;
        let index = known.index.clone();
        changed.retain(|(p, s)| {
            if !is_old(p, s) {
                return true;
            }
            match index.as_ref().map(|(_, i)| i.files.get(p)) {
                Some(Some(f)) if f.size == s.size => {
                    ours.set(p, *s, f.size, &f.modified);
                    false
                }
                Some(None) => true,
                _ => false,
            }
        });
    }
    let mut told_now = Vec::new();
    changed.retain(|(p, s)| match known.kept.get_mut(p) {
        Some((stamp, knows)) if stamp == s => {
            if !who.is_empty() && knows.insert(who.to_string()) {
                told_now.push(p.clone());
            }
            false
        }
        _ => !held(&moving.sending).contains(p),
    });
    // How the workspace is now, not a moment ago: another may have written there.
    if !changed.is_empty() {
        known.folders.clear();
        known.trees.clear();
        known.look_around(&client, &ws, changed.iter().take(MAX_PUSH_FILES).map(|(p, _)| p)).await;
    }
    let (mut send, mut unsent) = (Vec::new(), 0);
    for (path, here) in changed {
        if send.len() >= MAX_PUSH_FILES || tokio::time::Instant::now() > deadline {
            unsent += 1;
            continue;
        }
        let Some(rel) = safe_rel(&path) else { continue };
        if crosses_link(sandbox, &rel) {
            continue;
        }
        let Ok(there) = known.there(&client, &ws, &path).await else {
            unsent += 1;
            continue;
        };
        let is_free = match (&there, ours.get(&path)) {
            (None, _) => true,
            (Some(f), Some(k)) => k.is(f),
            (Some(_), None) => false,
        };
        if is_free {
            send.push((path, rel, here));
        } else if let Some(f) = there {
            if is_same(&client, &ws, &path, &sandbox.join(&rel), here, &f).await {
                ours.set(&path, here, f.size, &f.modified);
                continue;
            }
            // The agent never saw that version, so this isn't an edit of it.
            known.kept.insert(path.clone(), (here, BTreeSet::from([who.to_string()])));
            told_now.push(path);
        }
    }
    drop(known);

    let paths: Vec<String> = send.iter().map(|(p, _, _)| p.clone()).collect();
    let mut going = Vec::new();
    for (path, rel, here) in send {
        let Some(way) = OnItsWay::start(&moving, Way::There, &path) else { continue };
        let (client, ws, file, ours) = (client.clone(), ws.clone(), sandbox.join(&rel), ours.clone());
        going.push(tokio::spawn(async move {
            let moving = way.moving.clone();
            let _slot = moving.slots.acquire().await;
            let _room = moving.room.acquire_many(((here.size >> 20) as u32 + 1).min(MB_AT_ONCE)).await;
            let sent = tokio::time::timeout(TRANSFER_LIMIT, async {
                let bytes = tokio::fs::read(&file).await.ok()?;
                let size = bytes.len() as u64;
                client.upload_workspace_file(&ws, &path, bytes).await.ok()?;
                Some(size)
            }).await;
            match sent {
                Ok(Some(size)) => {
                    // As it was before it was read: written meanwhile, it goes again.
                    ours.set(&path, here, size, "");
                    ours.moved(&path);
                }
                _ => {
                    held(&moving.failed).insert(path);
                }
            }
            drop(way);
        }));
    }
    let (saving, sent, workspace) = (ours.clone(), paths.clone(), ws.clone());
    let noted = tokio::spawn(async move {
        for one in going {
            let _ = one.await;
        }
        // The workspace's own time for them, to know a later change by.
        let folders: BTreeSet<String> = sent.iter().map(|p| parent(p).unwrap_or_default()).collect();
        for folder in folders.into_iter().take(MAX_LOOKS) {
            let Ok(list) = client.list_workspace_folder(&workspace, &folder, false).await else { continue };
            let files = split_listing(list).0;
            for path in sent.iter().filter(|p| parent(p).unwrap_or_default() == folder) {
                if let (Some(k), Some(f)) = (saving.get(path), files.get(path)) {
                    if k.modified.is_empty() && k.size == f.size {
                        saving.set(path, k.here, k.size, &f.modified);
                    }
                }
            }
        }
        let _ = tokio::task::spawn_blocking(move || saving.save()).await;
    });
    let deadline = deadline.max(tokio::time::Instant::now() + Duration::from_secs(3));
    let is_all = moving.settle(Way::There, &paths, deadline).await;
    if is_all {
        let _ = tokio::time::timeout_at(deadline, noted).await;
    }
    let mut notes = Vec::new();
    if !told_now.is_empty() {
        notes.push(format!(
            "[workspace] Not sent, because the workspace has another version there that wasn't on this computer: {}. Save yours under another name.",
            some_of(&told_now)
        ));
    }
    let failed = moving.failed_of(&paths);
    if !failed.is_empty() {
        notes.push(format!("[workspace] Couldn't be sent to the workspace: {}. Tried again after the next command.", some_of(&failed)));
    }
    if !is_all {
        notes.push("[workspace] Some of the files made here are still being sent to the workspace.".into());
    }
    if unsent > 0 {
        notes.extend(late(unsent));
    }
    (!notes.is_empty()).then(|| notes.join("\n"))
}

/// The workspace's file at `path`, put in its place here. One changed here and
/// not sent yet stays as it is.
pub async fn bring(profile: &config::Profile, ws: &str, path: &str) -> anyhow::Result<PathBuf> {
    let ws = valid_ws(ws).ok_or_else(|| anyhow::anyhow!("not a workspace"))?;
    let dir = mirror_dir(&ws);
    std::fs::create_dir_all(&dir)?;
    let rel = safe_rel(path).filter(|r| !crosses_link(&dir, r)).ok_or_else(|| anyhow::anyhow!("not a place for a file"))?;
    let name = path.to_string();
    if tokio::task::spawn_blocking(move || !may_come(&name)).await? {
        anyhow::bail!("Programs on this computer would run this file unasked, so it isn't put here. Open it in Strobes on the web, or rename it.");
    }
    let (dest, record) = (dir.join(&rel), record(&dir));
    if let Some(here) = Stamp::at(&dest) {
        let is_changed = record.get(path).map_or(!record.is_from_before(here), |k| k.here != here);
        if is_changed {
            return Ok(dest);
        }
    }
    let client = api::ApiClient::new(profile.clone())?;
    let list = client.list_workspace_folder(&ws, &parent(path).unwrap_or_default(), false).await?;
    let remote = split_listing(list).0.remove(path).ok_or_else(|| anyhow::anyhow!("This file is gone."))?;
    let is_here = dest.exists() && record.get(path).is_some_and(|k| k.is(&remote) && !k.modified.is_empty());
    if !is_here && !fetch(&client, &ws, &dir, &record, path, &remote).await {
        anyhow::bail!("The file couldn't be fetched.");
    }
    record.save();
    Ok(dest)
}

/// Files just unpacked from the workspace into its mirror.
pub fn adopt(sandbox: &Path, paths: &[String]) {
    let record = record(sandbox);
    for path in paths {
        if let Some(here) = safe_rel(path).and_then(|r| Stamp::at(&sandbox.join(r))) {
            record.set(path, here, here.size, "");
        }
    }
    record.save();
}

/// How many of the workspace's files are here.
pub fn count(sandbox: &Path) -> usize {
    local_files(sandbox).len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_workspace_syncs_with_its_own_profile() {
        let (a, b) = (uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string());
        for (ws, org) in [(&a, "org-a"), (&b, "org-b")] {
            set_profile(&config::Profile { org_id: org.into(), workspace_id: Some(ws.clone()), ..Default::default() });
        }
        assert_eq!(profile_for(&a).unwrap().org_id, "org-a");
        assert_eq!(profile_for(&b).unwrap().org_id, "org-b");
    }

    #[test]
    fn rejects_paths_that_leave_the_mirror() {
        assert!(safe_rel("../x").is_none());
        assert!(safe_rel("/etc/passwd").is_none());
        assert!(safe_rel("a/../../b").is_none());
        assert_eq!(safe_rel("docs/scope.md").unwrap(), PathBuf::from("docs/scope.md"));
    }

    #[test]
    fn private_and_linked_files_are_not_listed() {
        let d = std::env::temp_dir().join(format!("wsync-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        let r = d.as_path();
        std::fs::create_dir_all(r.join("notes")).unwrap();
        std::fs::write(r.join("notes/a.md"), b"aa").unwrap();
        std::fs::write(r.join(".strobes-sync-complete"), b"").unwrap();
        std::fs::write(r.join("snippet-123.py"), b"x").unwrap();
        std::fs::write(r.join("todos.json"), b"[]").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hosts", r.join("leak")).unwrap();
            std::fs::hard_link(r.join("notes/a.md"), r.join("hard")).unwrap();
        }
        let files = local_files(r);
        let mut names: Vec<_> = files.keys().cloned().collect();
        names.sort();
        // a.md has two links now, so neither name is synced.
        #[cfg(unix)]
        assert!(names.is_empty(), "{names:?}");
        #[cfg(not(unix))]
        assert_eq!(names, vec!["notes/a.md".to_string()]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
