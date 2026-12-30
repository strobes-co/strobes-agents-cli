//! REST client for the Strobes backend (MasterKey auth).
//!
//! `Authorization: token <key>` — matches strobes/app/authentication.py.

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::Profile;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Workspace {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub created_at: Option<String>,
}

/// AI credit usage totals (and optional per-workspace breakdown).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreditsSummary {
    #[serde(default)]
    pub credits: f64,
    #[serde(default)]
    pub tokens: i64,
    #[serde(default)]
    pub runs: i64,
    #[serde(default)]
    pub by_workspace: Vec<WorkspaceCredits>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct WorkspaceCredits {
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub credits: f64,
    #[serde(default)]
    pub tokens: i64,
    #[serde(default)]
    pub runs: i64,
}


#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Thread {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub last_message: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct WorkspaceFile_ {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(default, rename = "isFolder")]
    pub is_folder: bool,
    #[serde(default)]
    pub size: u64,
    #[serde(default, rename = "lastModified")]
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HistMsg {
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ActiveRun {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ThreadHistory {
    #[serde(default)]
    pub messages: Vec<HistMsg>,
    #[serde(default)]
    pub active_run: Option<ActiveRun>,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize, Default)]
pub struct Finding {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub severity_label: String,
    #[serde(default)]
    pub state_label: String,
    #[serde(default)]
    pub cvss: Option<f64>,
    #[serde(default)]
    pub asset: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub mitigation: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Approval {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub action_type: String,
    #[serde(default)]
    pub module: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub target_ids: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct SlashCmd {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub argument_hint: String,
    /// "skill", or one of the server's own.
    #[serde(default)]
    pub source: String,
}

/// Built-in model IDs from the backend's `llm_model_choices` constant.
/// ID `0` is the sentinel that means "use the org's configured default"
/// (no `llm_model` key is sent in the context).
pub const BUILTIN_MODELS: &[(i64, &str)] = &[
    // Synced with strobes/app/models/connectors_models.py llm_model_choices
    // (2026-11-19). Retired ids (10, 11, 22, 23, 25, 26, 29) are gone.
    (0,   "Default (org setting)"),
    (46,  "SAI"),
    (999, "Smart Router"),
    (42,  "Claude Haiku 5.5"),
    (4,   "Claude Haiku 4.5"),
    (18,  "Claude Sonnet 4.6"),
    (40,  "Claude Sonnet 5.5"),
    (43,  "Claude Sonnet 5.5 (Claude Platform on AWS)"),
    (14,  "Claude Opus 4.6"),
    (21,  "Claude Opus 4.7"),
    (24,  "Claude Opus 4.8"),
    (33,  "Claude Opus 5"),
    (41,  "Claude Opus 5.5 (Claude Platform on AWS)"),
    (45,  "Claude Mythos 5.1 (Claude Platform on AWS)"),
    (12,  "Nova 2 Lite"),
    (15,  "DeepSeek-R1"),
    (16,  "MiniMax M2"),
    (19,  "MiniMax M2.5"),
    (17,  "Kimi K2 Thinking"),
    (34,  "Kimi K3"),
    (47,  "Kimi K3.1 Pro"),
    (48,  "Claude Mythos 5.2"),
    (49,  "Amazon Ergo 1.0"),
    (30,  "GPT-5.6 Sol"),
    (31,  "GPT-5.6 Terra"),
    (32,  "GPT-5.6 Luna"),
    (35,  "Daybreak Blue (GPT-5.6 Sol)"),
    (36,  "GPT-6 Sol"),
    (37,  "GPT-6 Luna"),
    (38,  "GPT-6.1 Sol"),
    (39,  "Grok 4.7"),
    (20,  "GLM 5"),
    (44,  "GLM 5.3"),
    (27,  "Gemma 4 31B"),
    (28,  "Gemma 4 26B-A4B"),
];

/// Give built-in models their names. The server has none for some of them and
/// sends the engine's id with no provider ("deepseek-v4.1-flash" for SAI).
pub fn name_models(list: &mut serde_json::Value) {
    for m in list.get_mut("models").and_then(|m| m.as_array_mut()).into_iter().flatten() {
        if !m["provider"].is_null() {
            continue;
        }
        let id = m["id"].as_i64();
        if let Some((_, name)) = BUILTIN_MODELS.iter().find(|(known, _)| Some(*known) == id) {
            m["name"] = serde_json::json!(name);
        }
    }
}

/// The org's models as the server lists them (`/cli/models/`), once loaded;
/// `BUILTIN_MODELS` until then (or against a server without the route).
static LIVE_MODELS: std::sync::RwLock<Vec<(i64, String)>> = std::sync::RwLock::new(Vec::new());

/// Models to offer: (id, name), "Default" first.
pub fn models() -> Vec<(i64, String)> {
    let live = LIVE_MODELS.read().map(|m| m.clone()).unwrap_or_default();
    if live.is_empty() {
        return BUILTIN_MODELS.iter().map(|&(id, n)| (id, n.to_string())).collect();
    }
    live
}

/// Those on this computer, listed right after the default. Replaces the ones there.
pub fn add_models(own: Vec<(i64, String)>) {
    if let Ok(mut all) = LIVE_MODELS.write() {
        if all.is_empty() {
            *all = BUILTIN_MODELS.iter().map(|&(id, n)| (id, n.to_string())).collect();
        }
        all.retain(|(_, n)| crate::local_models::is_offered(n).is_none());
        let at = all.len().min(1);
        all.splice(at..at, own);
    }
}

/// `/model <query>`: an exact id, else the matching model with the highest
/// version number (ties → the plainer, shorter name). "sonnet" → Sonnet 5.5,
/// "opus" → Opus 5.5, "sai" → SAI.
pub fn find_model(query: &str) -> Option<(i64, String)> {
    let q = query.trim().to_lowercase();
    let all = models();
    if let Some(hit) = all.iter().find(|(id, _)| id.to_string() == q) {
        return Some(hit.clone());
    }
    // Its whole name, of a model on this computer without where it is.
    let plain = |n: &str| crate::local_models::is_offered(n).unwrap_or(n).to_lowercase();
    if let Some(hit) = all.iter().find(|(_, n)| plain(n) == q || format!("{}:latest", plain(n)) == q) {
        return Some(hit.clone());
    }
    let version = |name: &str| -> f64 {
        name.split(|c: char| c == ' ' || c == '(' || c == ')')
            .find_map(|t| t.trim_start_matches(|c: char| !c.is_ascii_digit()).parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    all.into_iter()
        .filter(|(_, n)| n.to_lowercase().contains(&q))
        .max_by(|a, b| {
            version(&a.1)
                .partial_cmp(&version(&b.1))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.1.len().cmp(&a.1.len()))
        })
}

/// Display name for a model id, or "Default" when None/0.
pub fn model_name(id: Option<i64>) -> String {
    match id {
        None | Some(0) => "Default".to_string(),
        Some(id) => models()
            .into_iter()
            .find(|(mid, _)| *mid == id)
            .map(|(_, name)| name)
            .or_else(|| BUILTIN_MODELS.iter().find(|(mid, _)| *mid == id).map(|(_, n)| n.to_string()))
            .unwrap_or_else(|| format!("model:{id}")),
    }
}

/// The server has no such thing, or is older than it. By the start of what
/// `cli_error` writes: "404" may also be in an address or an id.
pub fn is_missing(e: &anyhow::Error) -> bool {
    e.to_string().starts_with("HTTP 404")
}

/// An error with what caused it: reqwest's own words stop at "error sending
/// request", whether it was the address, the network or the certificate.
pub fn why(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        let said = c.to_string();
        if !text.contains(&said) {
            text.push_str(&format!(": {said}"));
        }
        cause = c.source();
    }
    text
}

#[derive(Clone)]
pub struct ApiClient {
    pub profile: Profile,
    http: reqwest::Client,
}

impl ApiClient {
    pub fn new(profile: Profile) -> Result<Self> {
        let mut builder = reqwest::Client::builder()
            .danger_accept_invalid_certs(!profile.verify_tls)
            .user_agent("strobes-cli/0.1");
        // Dev fast path: pin the host to a static IP to skip slow (.local/mDNS) DNS.
        if let (Some(ip), Some(host), Ok(base)) =
            (profile.resolve_override(), profile.host(), profile.http_base())
        {
            let port = url::Url::parse(&base)
                .ok()
                .and_then(|u| u.port_or_known_default())
                .unwrap_or(80);
            builder = builder.resolve(&host, std::net::SocketAddr::new(ip, port));
        }
        let http = builder.build()?;
        Ok(Self { profile, http })
    }

    fn url(&self, path: &str) -> Result<String> {
        Ok(format!("{}{}", self.profile.http_base()?, path))
    }

    /// `strobes api` path resolution: a full URL as-is; `/v1/…` under the API
    /// root; anything else relative to the org (`/cli/workspaces/` →
    /// `<root>/organizations/<org>/cli/workspaces/`). `{org}` is filled in.
    pub fn resolve_api_path(&self, path: &str) -> Result<String> {
        let p = path.trim().replace("{org}", &self.profile.org_id);
        if p.starts_with("http://") || p.starts_with("https://") {
            return Ok(p);
        }
        let p = if p.starts_with('/') { p } else { format!("/{p}") };
        for v in ["/v1/", "/v2/"] {
            if let Some(rest) = p.strip_prefix(v) {
                let root = self.profile.api_prefix().trim_end_matches("/v1");
                return self.url(&format!("{root}{}{rest}", &v[..v.len()]));
            }
        }
        self.url(&self.org_path(&p))
    }

    /// One raw authenticated request (for `strobes api`): (status, body).
    pub async fn raw(&self, method: &str, url: &str, body: Option<serde_json::Value>) -> Result<(u16, String)> {
        let m = reqwest::Method::from_bytes(method.to_uppercase().as_bytes())
            .map_err(|_| anyhow!("unknown HTTP method {method}"))?;
        let mut req = self
            .http
            .request(m, url)
            .header("Authorization", format!("token {}", self.profile.master_key))
            .header("Accept", "application/json")
            .timeout(std::time::Duration::from_secs(120));
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.map_err(|e| anyhow!("{method} {url}: {}", why(&e)))?;
        let status = resp.status().as_u16();
        Ok((status, resp.text().await.unwrap_or_default()))
    }

    async fn get_json(&self, path: &str) -> Result<serde_json::Value> {
        self.get_json_timeout(
            path,
            std::time::Duration::from_secs(20),
            &format!("GET {path} timed out or failed to connect"),
        )
        .await
    }

    /// Same as `get_json`, but with a caller-supplied timeout and connect/timeout
    /// error message instead of the default 20s — for endpoints known to run
    /// long server-side work (e.g. the workspace zip download, which builds
    /// the archive inline before responding) so they aren't cut off by the
    /// generic short timeout. Only the connect/timeout failure gets the custom
    /// message — a non-2xx HTTP response (e.g. 404 "no files") still surfaces
    /// as-is, since callers pattern-match on that text.
    async fn get_json_timeout(
        &self,
        path: &str,
        timeout: std::time::Duration,
        timeout_context: &str,
    ) -> Result<serde_json::Value> {
        let url = self.url(path)?;
        let resp = self
            .http
            .get(&url)
            .header("Authorization", format!("token {}", self.profile.master_key))
            .header("Accept", "application/json")
            .timeout(timeout)
            .send()
            .await
            .with_context(|| timeout_context.to_string())?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(Self::cli_error(status.as_u16(), &body));
        }
        Ok(serde_json::from_str(&body).unwrap_or(serde_json::Value::Null))
    }

    fn org_path(&self, suffix: &str) -> String {
        format!(
            "{}/organizations/{}{}",
            self.profile.api_prefix(),
            self.profile.org_id,
            suffix
        )
    }

    /// Load the org's model list (custom models included) for /model.
    pub async fn load_models(&self) -> Result<()> {
        let mut v = self.cli_json("GET", "/cli/models/", None).await?;
        name_models(&mut v);
        let default_name = v
            .get("default_id")
            .and_then(|d| d.as_i64())
            .and_then(|d| v["models"].as_array()?.iter().find(|m| m["id"].as_i64() == Some(d)))
            .and_then(|m| m["name"].as_str())
            .map(|n| format!("Default (org setting: {n})"))
            .unwrap_or_else(|| "Default (org setting)".into());
        let mut list = vec![(0, default_name)];
        for m in v.get("models").and_then(|m| m.as_array()).cloned().unwrap_or_default() {
            if let (Some(id), Some(name)) = (m.get("id").and_then(|i| i.as_i64()), m.get("name").and_then(|n| n.as_str())) {
                list.push((id, name.to_string()));
            }
        }
        if list.len() > 1 {
            if let Ok(mut w) = LIVE_MODELS.write() {
                *w = list;
            }
        }
        Ok(())
    }

    /// `{"error","message"}` → a readable error, else the status line.
    fn cli_error(status: u16, body: &str) -> anyhow::Error {
        let v: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
        let msg = v.get("message").or_else(|| v.get("detail")).or_else(|| v.get("error"))
            .and_then(|m| m.as_str()).map(str::to_string)
            .unwrap_or_else(|| html_error_reason(body));
        anyhow!("HTTP {status}: {msg}")
    }

    /// JSON call to an org-relative CLI route (`/cli/...`).
    pub async fn cli_json(&self, method: &str, suffix: &str, body: Option<serde_json::Value>) -> Result<serde_json::Value> {
        let url = self.url(&self.org_path(suffix))?;
        let (status, text) = self.raw(method, &url, body).await?;
        if !(200..300).contains(&status) {
            return Err(Self::cli_error(status, &text));
        }
        Ok(serde_json::from_str(&text).unwrap_or(serde_json::Value::Null))
    }

    /// Multipart upload (one `file` plus text fields) to a CLI route.
    pub async fn cli_upload(
        &self,
        suffix: &str,
        fields: &[(&str, String)],
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<serde_json::Value> {
        let url = self.url(&self.org_path(suffix))?;
        let mime = mime_for(filename);
        let part = reqwest::multipart::Part::bytes(bytes).file_name(filename.to_string()).mime_str(mime)?;
        let mut form = reqwest::multipart::Form::new().part("file", part);
        for (k, v) in fields {
            form = form.text(k.to_string(), v.clone());
        }
        let resp = self
            .http
            .post(&url)
            .header("Authorization", format!("token {}", self.profile.master_key))
            .header("Accept", "application/json")
            .multipart(form)
            .timeout(std::time::Duration::from_secs(300))
            .send()
            .await?;
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if !(200..300).contains(&status) {
            return Err(Self::cli_error(status, &text));
        }
        Ok(serde_json::from_str(&text).unwrap_or(serde_json::Value::Null))
    }

    /// Raw bytes from a CLI route (downloads).
    pub async fn cli_bytes(&self, suffix: &str, query: &[(&str, &str)]) -> Result<Vec<u8>> {
        let url = self.url(&self.org_path(suffix))?;
        let resp = self
            .http
            .get(&url)
            .query(query)
            .header("Authorization", format!("token {}", self.profile.master_key))
            .timeout(std::time::Duration::from_secs(300))
            .send()
            .await?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await?.to_vec();
        if !(200..300).contains(&status) {
            return Err(Self::cli_error(status, &String::from_utf8_lossy(&bytes)));
        }
        Ok(bytes)
    }

    /// Fetch all workspaces, paging through the backend's limit/offset
    /// cursor so orgs with more than one page's worth aren't truncated.
    pub async fn list_workspaces(&self) -> Result<Vec<Workspace>> {
        const PAGE_SIZE: usize = 200;
        let mut all = Vec::new();
        let mut offset = 0usize;
        loop {
            let path = self.org_path(&format!(
                "/cli/workspaces/?limit={PAGE_SIZE}&offset={offset}"
            ));
            let v = self.get_json(&path).await?;
            let page: Vec<Workspace> = serde_json::from_value(v).unwrap_or_default();
            let got = page.len();
            all.extend(page);
            if got < PAGE_SIZE {
                break;
            }
            offset += PAGE_SIZE;
        }
        Ok(all)
    }

    pub async fn list_threads(&self, workspace_id: Option<&str>) -> Result<Vec<Thread>> {
        let mut path = self.org_path("/cli/threads/");
        if let Some(ws) = workspace_id {
            path.push_str(&format!("?workspace_id={ws}"));
        }
        let v = self.get_json(&path).await?;
        Ok(serde_json::from_value(v).unwrap_or_default())
    }


    /// Existing conversation + active-run state for a thread (for chat startup).
    pub async fn get_thread_history(&self, thread_id: &str, limit: u32) -> Result<ThreadHistory> {
        let path = self.org_path(&format!("/cli/threads/{thread_id}/messages/?limit={limit}"));
        let v = self.get_json(&path).await?;
        Ok(serde_json::from_value(v).unwrap_or_default())
    }

    /// Full-fidelity event history (messages, tools, tasks) ordered by seq.
    pub async fn get_thread_events(&self, thread_id: &str, after_seq: i64, limit: u32) -> Result<Vec<serde_json::Value>> {
        let path = self.org_path(&format!(
            "/cli/threads/{thread_id}/events/?after_seq={after_seq}&limit={limit}"
        ));
        let v = self.get_json(&path).await?;
        Ok(v.as_array().cloned().unwrap_or_default())
    }

    /// All of a chat's saved events, oldest first.
    pub async fn get_all_thread_events(&self, thread_id: &str) -> Result<Vec<serde_json::Value>> {
        let (mut all, mut after) = (Vec::new(), 0);
        loop {
            let page = self.get_thread_events(thread_id, after, 2000).await?;
            let count = page.len();
            let last = page.last().and_then(|e| e["seq"].as_i64()).unwrap_or(after);
            all.extend(page);
            // A round number may be a full page, where the server gives fewer.
            if last <= after || count % 100 != 0 {
                return Ok(all);
            }
            after = last;
        }
    }

    /// The files in one folder of the workspace ("" is all of it), or everything
    /// below it: that takes half a minute for a workspace of 100,000 files.
    pub async fn list_workspace_folder(&self, workspace_id: &str, folder: &str, recursive: bool) -> Result<Vec<WorkspaceFile_>> {
        let query: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("recursive", if recursive { "true" } else { "false" })
            .append_pair("path", folder)
            .finish();
        let path = self.org_path(&format!("/cli/workspaces/{workspace_id}/files/?{query}"));
        let limit = std::time::Duration::from_secs(if recursive { 180 } else { 20 });
        let v = self.get_json_timeout(&path, limit, "the workspace's files couldn't be listed").await?;
        Ok(serde_json::from_value(v)?)
    }

    pub async fn list_workspace_files(&self, workspace_id: &str, recursive: bool) -> Result<Vec<WorkspaceFile_>> {
        let path = self.org_path(&format!(
            "/cli/workspaces/{workspace_id}/files/?recursive={recursive}"
        ));
        let v = self.get_json(&path).await?;
        Ok(serde_json::from_value(v).unwrap_or_default())
    }

    pub async fn list_workspace_findings(&self, workspace_id: &str) -> Result<Vec<Finding>> {
        let path = self.org_path(&format!("/cli/workspaces/{workspace_id}/findings/?limit=500"));
        let v = self.get_json(&path).await?;
        Ok(serde_json::from_value(v).unwrap_or_default())
    }

    pub async fn list_workspace_approvals(&self, workspace_id: &str) -> Result<Vec<Approval>> {
        let path = self.org_path(&format!("/cli/workspaces/{workspace_id}/approvals/?limit=500"));
        let v = self.get_json(&path).await?;
        Ok(serde_json::from_value(v).unwrap_or_default())
    }

    /// Upload one file's bytes to the workspace at `dest_path` (relative).
    pub async fn upload_workspace_file(
        &self,
        workspace_id: &str,
        dest_path: &str,
        content: Vec<u8>,
    ) -> Result<()> {
        let url = self.url(&self.org_path(&format!("/cli/workspaces/{workspace_id}/upload/")))?;
        let size = content.len() as u64;
        let resp = self
            .http
            .post(&url)
            .query(&[("path", dest_path)])
            .header("Authorization", format!("token {}", self.profile.master_key))
            .header("Content-Type", "application/octet-stream")
            .body(content)
            // Room for a slow line, but an end: a request that hangs would hold up its file for good.
            .timeout(std::time::Duration::from_secs(60 + size / 50_000))
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            let reason = html_error_reason(&body);
            // A bare 400 on this endpoint is almost always the server's request
            // body-size limit (Django DATA_UPLOAD_MAX_MEMORY_SIZE, ~2.5 MB by
            // default) rejecting a large file — surface that instead of a wall
            // of HTML.
            let hint = if status.as_u16() == 400 {
                " — the file may exceed the server's upload size limit"
            } else {
                ""
            };
            return Err(anyhow!("HTTP {} ({reason}){hint}", status.as_u16()));
        }
        Ok(())
    }

    /// Bytes of ONE workspace file (presigned URL → GET), for incremental
    /// refreshes of the local mirror. `Ok(None)` when the file is gone.
    pub async fn download_workspace_file(&self, workspace_id: &str, path: &str) -> Result<Option<Vec<u8>>> {
        match self.open_workspace_file(workspace_id, path).await? {
            Some(resp) => Ok(Some(resp.bytes().await?.to_vec())),
            None => Ok(None),
        }
    }

    /// The same into a file, a piece at a time: they can be hundreds of MB.
    /// `Ok(false)` when it is gone.
    pub async fn download_workspace_file_to(&self, workspace_id: &str, path: &str, dest: &std::path::Path) -> Result<bool> {
        use tokio::io::AsyncWriteExt;
        let Some(mut resp) = self.open_workspace_file(workspace_id, path).await? else { return Ok(false) };
        let mut file = tokio::fs::File::create(dest).await?;
        while let Some(piece) = resp.chunk().await? {
            file.write_all(&piece).await?;
        }
        file.flush().await?;
        Ok(true)
    }

    async fn open_workspace_file(&self, workspace_id: &str, path: &str) -> Result<Option<reqwest::Response>> {
        let url = self.url(&self.org_path(&format!("/cli/workspaces/{workspace_id}/file-url/")))?;
        let resp = self
            .http
            .get(&url)
            .query(&[("path", path)])
            .header("Authorization", format!("token {}", self.profile.master_key))
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await?;
        if resp.status().as_u16() == 404 {
            return Ok(None);
        }
        if !resp.status().is_success() {
            let s = resp.status().as_u16();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("file url failed: HTTP {s}: {}", trunc(&body, 200)));
        }
        let v: serde_json::Value = resp.json().await?;
        let presigned = v.get("url").and_then(|u| u.as_str())
            .ok_or_else(|| anyhow!("no url in file-url response"))?;
        // One client for all: a new one would shake hands with the storage anew for each file.
        static STORAGE: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
        let storage = STORAGE.get_or_init(|| {
            reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(15))
                .read_timeout(std::time::Duration::from_secs(60))
                .build()
                .unwrap_or_default()
        });
        Ok(Some(storage.get(presigned).send().await?.error_for_status()?))
    }

    /// Download the workspace zip bytes (presigned URL → GET).
    pub async fn download_workspace_bytes(&self, workspace_id: &str) -> Result<Vec<u8>> {
        let url = self.workspace_download_url(workspace_id).await?;
        let bytes = reqwest::Client::new().get(&url).send().await?.bytes().await?;
        Ok(bytes.to_vec())
    }

    /// Presigned S3 URL to a zip of the workspace (for local download).
    ///
    /// The backend builds this zip synchronously (fetching every file, then
    /// uploading the archive) before responding, so large workspaces can take
    /// well over the generic 20s request timeout — use a longer one here
    /// rather than the shared default.
    pub async fn workspace_download_url(&self, workspace_id: &str) -> Result<String> {
        let path = self.org_path(&format!("/cli/workspaces/{workspace_id}/download/"));
        let v = self
            .get_json_timeout(
                &path,
                std::time::Duration::from_secs(180),
                "workspace download is taking longer than 3 minutes to prepare — \
                 it may still be generating server-side; try again shortly",
            )
            .await?;
        v.get("url")
            .and_then(|u| u.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow!("no download url returned: {v}"))
    }

    /// AI credit usage totals, optionally scoped to a workspace and/or thread.
    pub async fn get_credits(
        &self,
        workspace_id: Option<&str>,
        thread_id: Option<&str>,
    ) -> Result<CreditsSummary> {
        let mut qs: Vec<String> = Vec::new();
        if let Some(w) = workspace_id {
            qs.push(format!("workspace_id={w}"));
        }
        if let Some(t) = thread_id {
            qs.push(format!("thread_id={t}"));
        }
        let mut path = self.org_path("/cli/credits/");
        if !qs.is_empty() {
            path.push('?');
            path.push_str(&qs.join("&"));
        }
        let v = self.get_json(&path).await?;
        Ok(serde_json::from_value(v).unwrap_or_default())
    }

    pub async fn create_thread(
        &self,
        title: &str,
        workspace_id: Option<&str>,
        agent_id: Option<&str>,
    ) -> Result<String> {
        let mut body = serde_json::json!({ "title": title });
        if let Some(w) = workspace_id {
            body["workspace_id"] = serde_json::json!(w);
        }
        if let Some(aid) = agent_id {
            body["agent_ids"] = serde_json::json!([aid]);
        }
        let v = self.post_json(&self.org_path("/cli/threads/create/"), body).await?;
        v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string())
            .ok_or_else(|| anyhow!("create thread failed: {v}"))
    }

    pub async fn create_workspace(&self, name: &str) -> Result<(String, Option<String>)> {
        let body = serde_json::json!({ "name": name });
        let v = self.post_json(&self.org_path("/cli/workspaces/create/"), body).await?;
        let id = v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string())
            .ok_or_else(|| anyhow!("create workspace failed: {v}"))?;
        let setup = v.get("setup_thread_id").and_then(|x| x.as_str()).map(|s| s.to_string());
        Ok((id, setup))
    }

    async fn post_json(&self, path: &str, body: serde_json::Value) -> Result<serde_json::Value> {
        let url = self.url(path)?;
        let resp = self
            .http
            .post(&url)
            .header("Authorization", format!("token {}", self.profile.master_key))
            .header("Accept", "application/json")
            .json(&body)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .with_context(|| format!("POST {path} timed out or failed to connect"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(Self::cli_error(status.as_u16(), &text));
        }
        Ok(serde_json::from_str(&text).unwrap_or(serde_json::Value::Null))
    }

    /// Available slash commands for the org (native + skill-backed).
    pub async fn list_slash_commands(&self) -> Result<Vec<SlashCmd>> {
        let v = self.get_json(&self.org_path("/slash-commands/")).await?;
        let arr = v.get("commands").cloned().unwrap_or(serde_json::Value::Null);
        Ok(serde_json::from_value(arr).unwrap_or_default())
    }


    /// Cheap auth/connectivity check.
    pub async fn ping(&self) -> Result<()> {
        self.list_workspaces().await.map(|_| ())
    }

    // ── Findings ingest (`strobes cicd`) ─────────────────────────────────────
    //
    // POST /api/v1/webhook/ — the same endpoint every third-party scanner
    // connector posts to. A 2xx here only means the platform *queued* a
    // Celery task to parse the payload, NOT that it was actually ingested —
    // see `wait_for_scan_log` below, which is the only reliable confirmation.

    pub async fn submit_webhook_finding(&self, payload: serde_json::Value) -> Result<()> {
        let path = format!("{}/webhook/", self.profile.api_prefix());
        self.post_json(&path, payload).await.map(|_| ())
    }

    // ── GraphQL (real) ────────────────────────────────────────────────────────
    //
    // Lives at a fixed path off the HTTP origin, NOT under `api_prefix()` —
    // confirmed against a live backend (`/api/public/graphql/` regardless of
    // deployment mode). Note: despite the section header two below this one,
    // nothing under "GraphQL (workflow API)" is actually GraphQL — it's all
    // plain REST. This is the CLI's only real GraphQL client.

    async fn graphql_query(&self, query: &str) -> Result<serde_json::Value> {
        self.graphql(query, serde_json::json!({})).await
    }

    /// The public GraphQL API. Its answer as it came: errors are in `errors`.
    pub async fn graphql(&self, query: &str, variables: serde_json::Value) -> Result<serde_json::Value> {
        // Browser sign-in stores the origin with "/api" on it.
        let base = self.profile.http_base()?;
        let url = format!("{}/api/public/graphql/", base.trim_end_matches("/api"));
        let resp = self
            .http
            .post(&url)
            .header("Authorization", format!("token {}", self.profile.master_key))
            .header("Accept", "application/json")
            .json(&serde_json::json!({ "query": query, "variables": variables }))
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .context("GraphQL query timed out or failed to connect")?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(anyhow!("GraphQL POST -> HTTP {}: {}", status.as_u16(), trunc(&text, 300)));
        }
        Ok(serde_json::from_str(&text).unwrap_or(serde_json::Value::Null))
    }

    /// The highest `ScanLog` id currently in the org (0 if none) — the
    /// watermark to diff against after submitting a finding, so
    /// `wait_for_scan_log` knows which row is actually new.
    pub async fn latest_scan_log_id(&self) -> Result<i64> {
        let query = format!(
            r#"{{ allLogs(organizationId: "{}") {{ objects {{ id }} }} }}"#,
            self.profile.org_id
        );
        let v = self.graphql_query(&query).await?;
        Ok(v.pointer("/data/allLogs/objects/0/id").and_then(|x| x.as_i64()).unwrap_or(0))
    }

    /// Poll until a `ScanLog` newer than `after_id` stops being
    /// Pending(0)/Running(1), or `timeout` elapses.
    ///
    /// `ScanLog.status` alone is NOT a reliable success signal — confirmed
    /// against a live backend, a run that successfully ingested every
    /// finding can still report `status=3` (Failed). Callers MUST judge
    /// success by `bugs_count`/`assets_count`, never by `status`.
    pub async fn wait_for_scan_log(&self, after_id: i64, timeout: std::time::Duration) -> Option<ScanLogStatus> {
        let query = format!(
            r#"{{ allLogs(organizationId: "{}") {{ objects {{ id status bugs assets }} }} }}"#,
            self.profile.org_id
        );
        let deadline = tokio::time::Instant::now() + timeout;
        let mut last: Option<ScanLogStatus> = None;
        loop {
            if let Ok(v) = self.graphql_query(&query).await {
                let objs = v
                    .pointer("/data/allLogs/objects")
                    .and_then(|x| x.as_array())
                    .cloned()
                    .unwrap_or_default();
                if let Some(fresh) = objs
                    .iter()
                    .find(|o| o.get("id").and_then(|x| x.as_i64()).unwrap_or(0) > after_id)
                {
                    let status = fresh.get("status").and_then(|x| x.as_i64()).unwrap_or(-1);
                    last = Some(ScanLogStatus {
                        id: fresh.get("id").and_then(|x| x.as_i64()).unwrap_or(0),
                        status,
                        bugs_count: json_string_list_len(fresh.get("bugs")),
                        assets_count: json_string_list_len(fresh.get("assets")),
                    });
                    if status != 0 && status != 1 {
                        return last;
                    }
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return last;
            }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    }

    // ── GraphQL (workflow API) ────────────────────────────────────────────────

    /// DELETE a REST path (MasterKey token auth). Returns the parsed body.
    async fn delete_req(&self, path: &str) -> Result<serde_json::Value> {
        let url = self.url(path)?;
        let resp = self
            .http
            .delete(&url)
            .header("Authorization", format!("token {}", self.profile.master_key))
            .header("Accept", "application/json")
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(Self::cli_error(status.as_u16(), &text));
        }
        Ok(serde_json::from_str(&text).unwrap_or(serde_json::Value::Null))
    }

    // ── Queries ───────────────────────────────────────────────────────────────

    pub async fn workflow_templates(&self) -> Result<Vec<WorkflowTemplate>> {
        let v = self.get_json(&self.org_path("/cli/workflow-templates/")).await?;
        Ok(serde_json::from_value(v).unwrap_or_default())
    }

    pub async fn workspace_workflow(
        &self,
        workspace_id: &str,
    ) -> Result<Option<WorkflowState>> {
        let path = self.org_path(&format!("/cli/workspaces/{workspace_id}/workflow/"));
        let v = self.get_json(&path).await?;
        if v.is_null() {
            return Ok(None);
        }
        Ok(serde_json::from_value(v).ok())
    }

    // ── Template mutations ────────────────────────────────────────────────────

    pub async fn attach_workflow_template(
        &self,
        workspace_id: &str,
        template_slug: &str,
        variables: &serde_json::Value,
    ) -> Result<WorkflowState> {
        let path = self.org_path(&format!("/cli/workspaces/{workspace_id}/workflow/"));
        let body = serde_json::json!({
            "template_slug": template_slug,
            "variables": variables,
        });
        let data = self.post_json(&path, body).await?;
        Ok(serde_json::from_value(data).unwrap_or_default())
    }

    pub async fn save_workflow_as_template(
        &self,
        workspace_id: &str,
        name: &str,
        description: &str,
        icon: &str,
    ) -> Result<String> {
        let path = self.org_path(&format!(
            "/cli/workspaces/{workspace_id}/workflow/save-as-template/"
        ));
        let body = serde_json::json!({
            "name": name,
            "description": description,
            "icon": icon,
        });
        let data = self.post_json(&path, body).await?;
        Ok(data
            .get("templateSlug")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string())
    }

    pub async fn delete_custom_workflow_template(&self, template_slug: &str) -> Result<bool> {
        let path = self.org_path(&format!("/cli/workflow-templates/{template_slug}/"));
        let data = self.delete_req(&path).await?;
        Ok(data
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(false))
    }

    // ── Execution control mutations ───────────────────────────────────────────

    /// POST a workflow control action (pause/resume/cancel/restart/advance/...).
    async fn workflow_action(
        &self,
        workspace_id: &str,
        action: &str,
        body: serde_json::Value,
    ) -> Result<()> {
        let path = self.org_path(&format!(
            "/cli/workspaces/{workspace_id}/workflow/{action}/"
        ));
        self.post_json(&path, body).await?;
        Ok(())
    }

    pub async fn pause_workflow(&self, workspace_id: &str) -> Result<()> {
        self.workflow_action(workspace_id, "pause", serde_json::json!({})).await
    }

    /// Pause because this CLI is leaving (TUI closed / lost). Tagged so the
    /// server knows it may auto-resume when a CLI reattaches — unlike a manual
    /// `pause`, which stays paused until the user resumes.
    pub async fn pause_workflow_on_exit(&self, workspace_id: &str) -> Result<()> {
        self.workflow_action(workspace_id, "pause", serde_json::json!({ "reason": "cli_exit" })).await
    }

    pub async fn resume_workflow(&self, workspace_id: &str) -> Result<()> {
        self.workflow_action(workspace_id, "resume", serde_json::json!({})).await
    }

    pub async fn cancel_workflow(&self, workspace_id: &str) -> Result<()> {
        self.workflow_action(workspace_id, "cancel", serde_json::json!({})).await
    }

    pub async fn restart_workflow(&self, workspace_id: &str) -> Result<()> {
        self.workflow_action(workspace_id, "restart", serde_json::json!({})).await
    }

    pub async fn restart_workflow_from_phase(
        &self,
        workspace_id: &str,
        phase_key: &str,
    ) -> Result<()> {
        self.workflow_action(
            workspace_id,
            "restart-from-phase",
            serde_json::json!({ "phase_key": phase_key }),
        )
        .await
    }

    pub async fn advance_workflow_phase(&self, workspace_id: &str) -> Result<()> {
        self.workflow_action(workspace_id, "advance", serde_json::json!({})).await
    }

    /// Presence heartbeat for a CLI-local workflow. The CLI is the execution
    /// surface (it services `tool.local_execute`), so the server pauses the
    /// workflow if these stop arriving. Sent periodically while attached.
    pub async fn heartbeat_workflow(&self, workspace_id: &str) -> Result<()> {
        self.workflow_action(workspace_id, "heartbeat", serde_json::json!({})).await
    }

    pub async fn detach_workflow(&self, workspace_id: &str) -> Result<()> {
        let path = self.org_path(&format!("/cli/workspaces/{workspace_id}/workflow/"));
        self.delete_req(&path).await?;
        Ok(())
    }
}

// ── GraphQL type structs ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize, Default)]
pub struct WorkflowTemplate {
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub version: String,
    #[serde(default, rename = "phaseCount")]
    pub phase_count: i64,
    #[serde(default, rename = "requiredVariables")]
    pub required_variables: Vec<String>,
    #[serde(default)]
    pub phases: Vec<WorkflowTemplatePhase>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct WorkflowTemplatePhase {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub order: i64,
    #[serde(default, rename = "taskCount")]
    pub task_count: i64,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct WorkflowState {
    #[serde(default, rename = "workflowId")]
    pub workflow_id: String,
    #[serde(default, rename = "templateSlug")]
    pub template_slug: Option<String>,
    #[serde(default, rename = "templateVersion")]
    pub template_version: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default, rename = "currentPhaseKey")]
    pub current_phase_key: Option<String>,
    #[serde(default, rename = "totalTasks")]
    pub total_tasks: i64,
    #[serde(default, rename = "completedTasks")]
    pub completed_tasks: i64,
    #[serde(default, rename = "startedAt")]
    pub started_at: Option<String>,
    #[serde(default, rename = "completedAt")]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub phases: Vec<WorkflowStatePhase>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct WorkflowStatePhase {
    #[serde(default, rename = "phaseKey")]
    pub phase_key: String,
    #[serde(default, rename = "phaseName")]
    pub phase_name: String,
    #[serde(default)]
    pub order: i64,
    #[serde(default)]
    pub status: String,
    #[serde(default, rename = "startedAt")]
    pub started_at: Option<String>,
    #[serde(default, rename = "completedAt")]
    pub completed_at: Option<String>,
}

// ── GraphQL input literal serialisation ──────────────────────────────────────

/// Recursively convert a `serde_json::Value` to an inline GraphQL input literal.
/// Strings are serialized with proper escaping (block strings for multi-line content).
pub fn json_to_gql_input(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Object(map) if map.is_empty() => "{}".to_string(),
        serde_json::Value::Object(map) => {
            let pairs: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{k}: {}", json_to_gql_input(v)))
                .collect();
            format!("{{ {} }}", pairs.join(", "))
        }
        serde_json::Value::Array(arr) => {
            let items: Vec<String> = arr.iter().map(json_to_gql_input).collect();
            format!("[{}]", items.join(", "))
        }
        serde_json::Value::String(s) => gql_string(s),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Null => "null".to_string(),
    }
}

/// Encode a string as a GraphQL string literal.
/// Uses block strings (`"""..."""`) for multi-line or special-char content
/// to avoid character-by-character escaping; falls back to regular escaping
/// when the content itself contains `"""`.
pub fn gql_string(s: &str) -> String {
    if s.contains("\"\"\"") {
        // Block strings can't contain """; fall back to regular escaped string.
        let escaped = s
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t");
        format!("\"{escaped}\"")
    } else {
        format!("\"\"\"{}\"\"\"", s)
    }
}

/// A `ScanLog` row's ingest outcome, as reported by GraphQL. `status` is
/// the raw enum (0=Pending, 1=Running, 2=Completed, 3=Failed, 4=Aborted) —
/// callers should treat `bugs_count`/`assets_count` as the real signal (see
/// `ApiClient::wait_for_scan_log`'s doc comment for why).
#[derive(Debug, Clone)]
pub struct ScanLogStatus {
    pub id: i64,
    pub status: i64,
    pub bugs_count: usize,
    pub assets_count: usize,
}

/// Length of a GraphQL `bugs`/`assets` field, which comes back as a JSON
/// *string* (e.g. `"[]"` or `"[{...}]"`) rather than a nested array — the
/// backend stores it as serialized text, so this needs a second parse.
fn json_string_list_len(v: Option<&serde_json::Value>) -> usize {
    let Some(s) = v.and_then(|x| x.as_str()) else { return 0 };
    serde_json::from_str::<Vec<serde_json::Value>>(s)
        .map(|a| a.len())
        .unwrap_or(0)
}

fn trunc(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        // Byte-index slicing panics if `n` lands mid-character — routine on
        // any non-ASCII error body (e.g. an internationalized message).
        // Back off to the nearest char boundary at or before `n`.
        let mut end = n;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &s[..end])
    }
}

/// Turn an error response body into one concise line. HTML error pages (e.g.
/// Django's "Bad Request (400)") collapse to their <title>; anything else is
/// just trimmed/truncated. Keeps a wall of HTML out of the UI.
fn html_error_reason(body: &str) -> String {
    let b = body.trim();
    let lower = b.to_ascii_lowercase();
    if let (Some(s), Some(e)) = (lower.find("<title>"), lower.find("</title>")) {
        let inner = b[s + 7..e].trim();
        if !inner.is_empty() {
            return inner.to_string();
        }
    }
    if b.is_empty() {
        "no response body".to_string()
    } else {
        trunc(b, 120)
    }
}

#[cfg(test)]
mod trunc_tests {
    use super::{html_error_reason, trunc};

    #[test]
    fn html_error_reason_extracts_title() {
        let body = "<!doctype html><html lang=\"en\"><head>  <title>Bad Request (400)</title></head><body><h1>Bad Request (400)</h1></body></html>";
        assert_eq!(html_error_reason(body), "Bad Request (400)");
        assert_eq!(html_error_reason(""), "no response body");
        assert_eq!(html_error_reason("plain text error"), "plain text error");
    }


    #[test]
    fn leaves_short_strings_untouched() {
        assert_eq!(trunc("hello", 10), "hello");
    }

    #[test]
    fn does_not_panic_when_the_cut_lands_mid_character() {
        // Each "é" is 2 bytes (0xC3 0xA9); a naive byte-index cut at an odd
        // offset lands inside one of them. This used to panic with "byte
        // index N is not a char boundary". The loop completing at all (for
        // every n, including odd ones that used to panic) is the test; the
        // assertion below just adds a sanity check on the shape of the result.
        let s = "é".repeat(200); // 400 bytes, all multi-byte chars
        for n in 0..8 {
            let out = trunc(&s, n); // must not panic for any n near a boundary
            assert!(out.ends_with('…'));
        }
    }

    #[test]
    fn truncates_to_at_most_n_bytes_plus_ellipsis() {
        let s = "é".repeat(200);
        let out = trunc(&s, 101); // 101 lands mid-character (chars are 2 bytes)
        // The ellipsis is appended after backing off to a valid boundary at
        // or before 101, so the pre-ellipsis part is <= 101 bytes.
        let body = out.strip_suffix('…').unwrap();
        assert!(body.len() <= 101);
        assert!(body.len() % 2 == 0); // never split a 2-byte "é"
    }
}

#[cfg(test)]
mod model_tests {
    use super::{find_model, name_models};

    #[test]
    fn engine_ids_get_their_names() {
        let mut v = serde_json::json!({"models": [
            {"id": 46, "name": "deepseek-v4.1-flash", "provider": null},
            {"id": 49, "name": "us.amazon.ergo-1.0", "provider": null},
            {"id": 44, "name": "GLM 5.3", "provider": "bedrock"},
            {"id": 1006, "name": "Mine", "provider": "byom"},
            {"id": 777, "name": "new-engine", "provider": null},
        ]});
        name_models(&mut v);
        let names: Vec<_> = v["models"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["SAI", "Amazon Ergo 1.0", "GLM 5.3", "Mine", "new-engine"]);
    }

    #[test]
    fn model_queries_pick_the_newest_plain_match() {
        assert_eq!(find_model("sai").map(|m| m.0), Some(46));
        assert_eq!(find_model("46").map(|m| m.0), Some(46));
        assert_eq!(find_model("sonnet").map(|m| m.0), Some(40));
        assert_eq!(find_model("haiku").map(|m| m.0), Some(42));
        assert_eq!(find_model("gpt").map(|m| m.0), Some(38));
        assert_eq!(find_model("nope"), None);
    }
}

/// Content type from a file name, for uploads.
pub fn mime_for(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "json" | "har" => "application/json",
        "xml" => "application/xml",
        "zip" => "application/zip",
        "csv" => "text/csv",
        "md" => "text/markdown",
        "txt" | "log" => "text/plain",
        _ => "application/octet-stream",
    }
}
