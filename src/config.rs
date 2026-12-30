//! Profile/config storage — shares `~/.config/strobes-ai/config.json` with the
//! Python CLI, so `strobes-ai login` already configures this Rust client too.

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub org_id: String,
    #[serde(default)]
    pub master_key: String,
    #[serde(default = "default_deployment")]
    pub deployment: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub shell_bridge_id: Option<String>,
    #[serde(default)]
    pub browser_id: Option<String>,
    #[serde(default = "default_true")]
    pub verify_tls: bool,
    /// Base URL of the analyzer-registry ("maze") service that mints
    /// short-lived ECR pull credentials for `strobes cicd`. Separate from
    /// `base_url` — in practice these are different hosts (e.g.
    /// `test.in.strobes.test` for the main app vs `maze.in.strobes.co` for
    /// the analyzer registry), with no reliable way to derive one from the
    /// other, so this is its own explicit field rather than a guess.
    #[serde(default)]
    pub analyzer_registry_url: Option<String>,
    /// The Strobes URL last used with `strobes login` (e.g.
    /// https://app.strobes.co) — the default next time.
    #[serde(default)]
    pub login_url: Option<String>,
    /// Signed-in user (from browser login), shown by `strobes status`.
    #[serde(default)]
    pub email: Option<String>,
}

fn default_deployment() -> String {
    "saas".into()
}
fn default_true() -> bool {
    true
}

/// As an empty JSON object reads: notably, certificates are checked.
impl Default for Profile {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            org_id: String::new(),
            master_key: String::new(),
            deployment: default_deployment(),
            workspace_id: None,
            thread_id: None,
            shell_bridge_id: None,
            browser_id: None,
            verify_tls: true,
            analyzer_registry_url: None,
            login_url: None,
            email: None,
        }
    }
}

impl Profile {
    /// The same organization on the same server.
    pub fn same_account(&self, other: &Profile) -> bool {
        self.org_id == other.org_id && self.base_url == other.base_url
    }

    pub fn is_complete(&self) -> bool {
        !self.base_url.is_empty() && !self.org_id.is_empty() && !self.master_key.is_empty()
    }

    /// REST path prefix. Real Strobes deployments are fronted by nginx/ALB and
    /// expose the API under `/api/v1` — so that's the default and you don't need
    /// to set anything. Use `deployment=direct` only when hitting the Django app
    /// directly (no proxy), which serves at the bare `/v1`.
    pub fn api_prefix(&self) -> &'static str {
        match self.deployment.as_str() {
            "direct" | "v1" => "/v1",
            _ => "/api/v1",
        }
    }

    /// Normalized HTTP origin+scheme (adds https:// if missing, trims slash).
    pub fn http_base(&self) -> Result<String> {
        let mut base = self.base_url.trim().trim_end_matches('/').to_string();
        if base.is_empty() {
            return Err(anyhow!("base_url is empty — run `strobes login` first"));
        }
        if !base.contains("://") {
            base = format!("https://{base}");
        }
        Ok(base)
    }

    /// Normalized analyzer-registry ("maze") origin, for `strobes cicd`.
    /// Separate host from `base_url` — see the field doc for why there's no
    /// derivation between them.
    pub fn analyzer_registry_base(&self) -> Result<String> {
        let raw = self.analyzer_registry_url.as_deref().unwrap_or("").trim();
        if raw.is_empty() {
            return Err(anyhow!(
                "analyzer_registry_url is not set — run `strobes login --analyzer-registry-url <url>` first"
            ));
        }
        let mut base = raw.trim_end_matches('/').to_string();
        if !base.contains("://") {
            base = format!("https://{base}");
        }
        Ok(base)
    }

    /// ws:// or wss:// origin derived from the configured base URL.
    pub fn ws_base(&self) -> Result<String> {
        let http = self.http_base()?;
        let parsed = url::Url::parse(&http)?;
        let scheme = if parsed.scheme() == "https" { "wss" } else { "ws" };
        let host = parsed
            .host_str()
            .ok_or_else(|| anyhow!("base_url has no host"))?;
        let port = parsed
            .port()
            .map(|p| format!(":{p}"))
            .unwrap_or_default();
        Ok(format!("{scheme}://{host}{port}"))
    }

    /// Pulse WebSocket URL for a thread, with the api_key query param.
    pub fn pulse_ws_url(&self, thread_id: &str) -> Result<String> {
        Ok(format!(
            "{}/ws/{}/pulse/{}/?api_key={}",
            self.ws_base()?,
            self.org_id,
            thread_id,
            self.master_key
        ))
    }

    /// Host portion of the base URL (no scheme or port).
    pub fn host(&self) -> Option<String> {
        let base = self.http_base().ok()?;
        url::Url::parse(&base).ok()?.host_str().map(|s| s.to_string())
    }

    /// Dev-mode fast path: a static IP to dial for the configured host,
    /// bypassing the OS resolver. This sidesteps the ~5s macOS mDNS timeout for
    /// `.local` names (which `getaddrinfo` resolves via multicast and which
    /// ignore `/etc/hosts`). Resolution order:
    ///   1. `STROBES_AI_RESOLVE` env — `"1.2.3.4"` or `"host:1.2.3.4"`.
    ///   2. for a `.local` host, the IP read straight out of `/etc/hosts`.
    /// Returns `None` for ordinary hosts, so normal DNS is used unchanged.
    pub fn resolve_override(&self) -> Option<std::net::IpAddr> {
        let host = self.host()?;
        if let Ok(raw) = std::env::var("STROBES_AI_RESOLVE") {
            let raw = raw.trim();
            if !raw.is_empty() {
                // "host:ip" (host must match) or bare "ip".
                let ip_str = match raw.rsplit_once(':') {
                    Some((h, ip)) if h.eq_ignore_ascii_case(&host) => ip,
                    Some((h, _)) if !h.is_empty() => return None, // override targets another host
                    _ => raw,
                };
                if let Ok(ip) = ip_str.trim().parse() {
                    return Some(ip);
                }
            }
        }
        if host.ends_with(".local") {
            return hosts_file_lookup(&host);
        }
        None
    }
}

/// Parse the OS hosts file for the first IP statically mapped to `host`.
fn hosts_file_lookup(host: &str) -> Option<std::net::IpAddr> {
    let path = if cfg!(windows) {
        r"C:\Windows\System32\drivers\etc\hosts"
    } else {
        "/etc/hosts"
    };
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        let mut cols = line.split_whitespace();
        let ip = match cols.next() {
            Some(ip) => ip,
            None => continue,
        };
        if cols.any(|name| name.eq_ignore_ascii_case(host)) {
            if let Ok(addr) = ip.parse() {
                return Some(addr);
            }
        }
    }
    None
}

/// How often (and how recently) a workspace has been opened from this machine,
/// used to surface frequently-used workspaces at the top of the picker.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceUsage {
    #[serde(default)]
    pub count: u64,
    /// Unix seconds of the most recent open (0 if never recorded).
    #[serde(default)]
    pub last_opened: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_profile_name")]
    pub current_profile: String,
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    /// Local folders bound to workspaces (workspace_id -> absolute path).
    #[serde(default)]
    pub workspace_dirs: BTreeMap<String, String>,
    /// Per-workspace open counts (workspace_id -> usage), for "recent" ranking.
    #[serde(default)]
    pub workspace_usage: BTreeMap<String, WorkspaceUsage>,
    /// "ask" → confirm each action the agent needs approval for; anything
    /// else (default) approves automatically.
    #[serde(default)]
    pub approvals: String,
}

fn default_profile_name() -> String {
    "default".into()
}

pub fn config_dir() -> PathBuf {
    if let Ok(home) = std::env::var("STROBES_AI_HOME") {
        return PathBuf::from(home);
    }
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("strobes-ai")
}

/// Closes the folder to the computer's other accounts: it has browsers' sign-ins,
/// recorded requests with their sessions, and files of workspaces, written by many
/// programs that don't all think of it. Called once, as a program starts.
pub fn keep_private() {
    keep_private_in(&config_dir());
}

fn keep_private_in(_dir: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::create_dir_all(_dir);
        let Ok(now) = std::fs::metadata(_dir).map(|m| m.permissions().mode()) else { return };
        if now & 0o077 != 0 {
            let _ = std::fs::set_permissions(_dir, std::fs::Permissions::from_mode(now & 0o700));
        }
    }
}

fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

impl Config {
    pub fn load() -> Self {
        let path = config_path();
        let mut cfg: Config = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if cfg.profiles.is_empty() {
            cfg.profiles.insert("default".into(), Profile::default());
        }
        if cfg.current_profile.is_empty() {
            cfg.current_profile = "default".into();
        }
        cfg
    }

    /// False when there are settings and they can't be read: what `load` gives
    /// then is not what the user chose.
    fn is_readable() -> bool {
        match std::fs::read(config_path()) {
            Ok(text) => text.is_empty() || serde_json::from_slice::<Config>(&text).is_ok(),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        }
    }

    /// Does the user want to be asked before actions? Settings that are there
    /// and can't be read mean yes: never approve on a guess.
    pub fn asks_approvals() -> bool {
        match std::fs::read(config_path()) {
            Ok(text) => serde_json::from_slice::<Config>(&text).map_or(true, |c| c.approvals == "ask"),
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        }
    }

    /// Written whole or not at all: another client reading half a file would see
    /// no profiles, and save that.
    pub fn save(&self) -> Result<()> {
        use std::io::Write;
        std::fs::create_dir_all(config_dir())?;
        // Through a link, for those who keep their settings elsewhere.
        let path = std::fs::canonicalize(config_path()).unwrap_or_else(|_| config_path());
        let mut json = serde_json::to_value(self)?;
        if !Self::is_readable() {
            // Not readable as settings, but it may hold somebody's sign-ins, and
            // the wish to be asked before actions.
            let _ = std::fs::copy(&path, path.with_extension("json.unreadable"));
            json["approvals"] = "ask".into();
        }
        let part = path.with_extension(format!("{}.part", uuid::Uuid::new_v4().simple()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // It holds a plaintext master_key per tenant: the owner's only, from the start.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let written = options
            .open(&part)
            .and_then(|mut f| f.write_all(serde_json::to_string_pretty(&json)?.as_bytes()).and_then(|_| f.sync_all()))
            .and_then(|_| std::fs::rename(&part, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        Ok(written?)
    }

    /// Change the saved settings; changes made at once in this process all stay.
    pub fn update<T>(change: impl FnOnce(&mut Self) -> T) -> Result<T> {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        // The app and a terminal change them too. Let go of when it is closed.
        let _all = std::fs::create_dir_all(config_dir()).and_then(|_| std::fs::File::create(config_dir().join("config.lock"))).and_then(|f| f.lock().map(|_| f));
        if !Self::is_readable() {
            anyhow::bail!("{} can't be read. Fix it, or move it away and sign in again", config_path().display());
        }
        let mut cfg = Self::load();
        let result = change(&mut cfg);
        cfg.save()?;
        Ok(result)
    }

    /// Change the saved settings, and take them over as they are now. This copy
    /// may be hours old, as a chat keeps it: saving it whole would undo what
    /// was changed elsewhere since, from sign-ins to being asked for approval.
    pub fn change<T>(&mut self, change: impl FnOnce(&mut Self) -> T) -> Result<T> {
        let result = Self::update(change)?;
        *self = Self::load();
        Ok(result)
    }

    /// Record that a workspace was opened (bumps its count + last-opened time).
    pub fn record_workspace_open(&mut self, ws_id: &str) {
        if ws_id.is_empty() {
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let u = self.workspace_usage.entry(ws_id.to_string()).or_default();
        u.count += 1;
        u.last_opened = now;
    }

    /// How many times a workspace has been opened from this machine.
    pub fn workspace_open_count(&self, ws_id: &str) -> u64 {
        self.workspace_usage.get(ws_id).map(|u| u.count).unwrap_or(0)
    }

    /// Most-recent-open timestamp for a workspace (0 if never opened).
    pub fn workspace_last_opened(&self, ws_id: &str) -> u64 {
        self.workspace_usage.get(ws_id).map(|u| u.last_opened).unwrap_or(0)
    }

    /// Active profile with environment-variable overrides applied.
    pub fn current(&self) -> Profile {
        self.profile_for(&self.current_profile)
    }

    /// Resolve a named tenant's profile with environment-variable overrides
    /// applied. Unknown names yield an empty profile (overridable by env).
    pub fn profile_for(&self, name: &str) -> Profile {
        let mut p = self.profiles.get(name).cloned().unwrap_or_default();
        if let Ok(v) = std::env::var("STROBES_AI_BASE_URL") {
            p.base_url = v;
        }
        if let Ok(v) = std::env::var("STROBES_AI_ORG_ID") {
            p.org_id = v;
        }
        if let Ok(v) = std::env::var("STROBES_AI_MASTER_KEY") {
            p.master_key = v;
        }
        if let Ok(v) = std::env::var("STROBES_AI_DEPLOYMENT") {
            p.deployment = v;
        }
        if let Ok(v) = std::env::var("STROBES_AI_ANALYZER_REGISTRY_URL") {
            p.analyzer_registry_url = Some(v);
        }
        p
    }

    /// Names of configured (credential-complete) tenants, sorted.
    pub fn tenants(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .profiles
            .iter()
            .filter(|(_, p)| p.is_complete())
            .map(|(n, _)| n.clone())
            .collect();
        names.sort();
        names
    }

    /// Whether the current default tenant has usable credentials.
    pub fn has_default(&self) -> bool {
        self.profiles
            .get(&self.current_profile)
            .map(|p| p.is_complete())
            .unwrap_or(false)
    }

    pub fn profile_mut(&mut self, name: &str) -> &mut Profile {
        self.profiles.entry(name.to_string()).or_default()
    }
}

pub fn redact(secret: &str) -> String {
    if secret.is_empty() {
        return "(unset)".into();
    }
    if secret.len() <= 8 {
        return "*".repeat(secret.len());
    }
    format!("{}…{}", &secret[..4], &secret[secret.len() - 4..])
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    #[test]
    fn a_new_profile_checks_certificates() {
        assert!(Profile::default().verify_tls);
        let read: Profile = serde_json::from_str("{}").unwrap();
        assert!(read.verify_tls);
        assert_eq!(read.deployment, Profile::default().deployment);
    }

    #[test]
    fn records_and_counts_opens() {
        let mut c = Config::default();
        assert_eq!(c.workspace_open_count("a"), 0);
        c.record_workspace_open("a");
        c.record_workspace_open("a");
        c.record_workspace_open("b");
        assert_eq!(c.workspace_open_count("a"), 2);
        assert_eq!(c.workspace_open_count("b"), 1);
        assert!(c.workspace_last_opened("a") > 0);
        // empty ids are ignored
        c.record_workspace_open("");
        assert_eq!(c.workspace_open_count(""), 0);
    }

    #[test]
    fn ranks_most_opened_first() {
        let mut c = Config::default();
        c.record_workspace_open("low");
        c.record_workspace_open("mid");
        c.record_workspace_open("mid");
        for _ in 0..3 {
            c.record_workspace_open("high");
        }
        let mut ids = vec!["never", "low", "high", "mid"];
        ids.sort_by(|a, b| {
            c.workspace_open_count(b)
                .cmp(&c.workspace_open_count(a))
                .then(c.workspace_last_opened(b).cmp(&c.workspace_last_opened(a)))
        });
        assert_eq!(ids, vec!["high", "mid", "low", "never"]);
    }
}

#[cfg(test)]
pub(crate) mod save_permissions_tests {
    use super::*;
    use std::sync::Mutex;

    /// STROBES_AI_HOME is process-global and cargo runs tests in parallel — see
    /// pack.rs's ENV mutex for the flaky-test history that pattern exists to
    /// avoid. Every test touching it takes this lock.
    pub(crate) static ENV: Mutex<()> = Mutex::new(());

    #[test]
    #[cfg(unix)]
    fn save_restricts_config_file_to_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("strobes-cli-config-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::env::set_var("STROBES_AI_HOME", &tmp);

        let cfg = Config::default();
        let result = cfg.save();

        let path = config_path();
        let mode = std::fs::metadata(&path).map(|m| m.permissions().mode() & 0o777);

        std::env::remove_var("STROBES_AI_HOME");
        let _ = std::fs::remove_dir_all(&tmp);

        result.expect("save should succeed");
        assert_eq!(mode.expect("config.json should exist"), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn others_on_the_computer_do_not_get_in() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let tmp = std::env::temp_dir().join(format!("strobes-cli-private-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        super::keep_private_in(&tmp);
        assert_eq!(mode(&tmp), 0o700);
        // Made when it isn't there yet.
        super::keep_private_in(&tmp.join("new"));
        assert_eq!(mode(&tmp.join("new")), 0o700);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Saving and reading at once: nobody ever sees half a file, no change is
    /// lost, and an unreadable file is kept rather than written over.
    #[test]
    fn saving_never_loses_a_sign_in() {
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("strobes-cli-config-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::env::set_var("STROBES_AI_HOME", &tmp);
        Config::update(|c| c.profile_mut("acme").master_key = "k".repeat(200_000)).unwrap();
        let lost = std::thread::scope(|s| {
            for t in 0..4 {
                s.spawn(move || (0..15).for_each(|i| Config::update(|c| c.record_workspace_open(&format!("{t}-{i}"))).unwrap()));
            }
            s.spawn(|| (0..200).filter(|_| Config::load().profile_for("acme").master_key.is_empty()).count()).join().unwrap()
        });
        let opened = Config::load().workspace_usage.len();
        std::fs::write(tmp.join("config.json"), "{ half").unwrap();
        let refused = Config::update(|c| c.record_workspace_open("x")).is_err();
        let untouched = std::fs::read_to_string(tmp.join("config.json")).unwrap();
        Config::load().save().unwrap();
        let asks = Config::asks_approvals();
        let kept = std::fs::read_to_string(tmp.join("config.json.unreadable"));
        let files = std::fs::read_dir(&tmp).unwrap().count();
        std::env::remove_var("STROBES_AI_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!((lost, opened, files), (0, 60, 3));
        assert_eq!(kept.unwrap(), "{ half");
        assert_eq!((refused, untouched.as_str(), asks), (true, "{ half", true));
    }

    /// Signing in with certificate checks on turns them back on for good.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn a_checked_sign_in_ends_skipping_checks() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("strobes-cli-config-tls-{}", std::process::id()));
        std::env::set_var("STROBES_AI_HOME", &tmp);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let _ = s.read(&mut [0u8; 4096]).await;
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}").await;
            }
        });
        let mut verified = Vec::new();
        for insecure in [true, false] {
            let login = crate::auth::DeviceLogin::start(&url, None, insecure).await.unwrap();
            let mut cfg = Config::load();
            crate::auth::apply(&mut cfg, "acme", &login, &serde_json::json!({"master_key": "k", "organization_id": "o"})).unwrap();
            verified.push(Config::load().profile_for("acme").verify_tls);
        }
        std::env::remove_var("STROBES_AI_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!(verified, [false, true]);
    }

    /// Settings that can't be read never turn into "approve everything".
    #[test]
    fn unreadable_settings_ask() {
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("strobes-cli-config-ask-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("STROBES_AI_HOME", &tmp);
        let mut asks = vec![Config::asks_approvals()];
        for text in [r#"{"approvals": "ask"}"#, "{}", "{ half", ""] {
            std::fs::write(tmp.join("config.json"), text).unwrap();
            asks.push(Config::asks_approvals());
        }
        std::env::remove_var("STROBES_AI_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!(asks, [false, true, false, true, true]);
    }

    /// A chat open for hours signs out: what was changed elsewhere since stays.
    #[test]
    fn an_old_copy_undoes_nothing() {
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("strobes-cli-config-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::env::set_var("STROBES_AI_HOME", &tmp);
        Config::update(|c| c.profile_mut("mine").master_key = "k".into()).unwrap();
        let mut old = Config::load();
        Config::update(|c| {
            c.approvals = "ask".into();
            c.profile_mut("added").master_key = "k2".into();
        })
        .unwrap();
        old.change(|c| c.profile_mut("mine").master_key.clear()).unwrap();
        let now = Config::load();
        std::env::remove_var("STROBES_AI_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!((now.approvals.as_str(), now.profile_for("added").master_key.as_str(), now.profile_for("mine").master_key.as_str()), ("ask", "k2", ""));
        assert_eq!(old.approvals, "ask");
    }

    /// A chat that stays open follows the setting, whoever changes it; "always"
    /// said in it holds, and what a script was given isn't touched.
    #[test]
    fn an_open_chat_follows_the_setting() {
        use crate::pulse::{asks_now, set_asks, Asks};
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("strobes-cli-config-follow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::env::set_var("STROBES_AI_HOME", &tmp);
        let save = |ask: &str| Config::update(|c| c.approvals = ask.into()).unwrap();
        save("ask");
        let mut asks = vec![asks_now()];
        set_asks(Asks::Saved);
        asks.push(asks_now());
        save("");
        asks.push(asks_now());
        save("ask");
        asks.push(asks_now());
        set_asks(Asks::NeverNow);
        asks.push(asks_now());
        save("");
        set_asks(Asks::AlwaysNow);
        asks.push(asks_now());
        set_asks(Asks::NeverNow);
        set_asks(Asks::AsSet);
        std::env::remove_var("STROBES_AI_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!(asks, [false, true, false, true, false, true]);
    }
}
