//! Sign in through the browser (device flow): approve, pick the organization
//! and workspace in the web app, and this machine is configured.
//! (Server side: strobes/agents/views/cli_auth_views.py.)

use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::time::Duration;

use crate::config::Config;

fn with_scheme(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    if u.starts_with("http://") || u.starts_with("https://") { u.to_string() } else { format!("https://{u}") }
}

/// API root (`…/api/v1`) for a Strobes URL the user typed.
pub fn api_v1_for(url: &str) -> String {
    let u = with_scheme(url);
    if u.ends_with("/api") { format!("{u}/v1") } else { format!("{u}/api/v1") }
}

/// Web app URL for a Strobes URL (same host unless overridden).
pub fn web_for(url: &str) -> String {
    with_scheme(url).trim_end_matches("/api").to_string()
}

/// `user@host`, shown on the approval page.
fn client_name() -> String {
    let host = std::process::Command::new("hostname").output().ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let who = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
    match (who.is_empty(), host.is_empty()) {
        (false, false) => format!("{who}@{host}"),
        (true, false) => host,
        _ => "strobes CLI".into(),
    }
}

/// A sign-in waiting for approval in the browser.
#[derive(Clone)]
pub struct DeviceLogin {
    http: reqwest::Client,
    api: String,
    device_code: String,
    insecure: bool,
    /// The Strobes URL the user typed.
    pub url: String,
    /// Where to approve it.
    pub link: String,
    /// Shown on both sides, for the user to compare.
    pub user_code: String,
    pub interval: Duration,
    pub expires_in: Duration,
}

pub enum Poll {
    Pending,
    /// The credentials, for [`apply`].
    Authorized(Value),
}

impl DeviceLogin {
    pub async fn start(url: &str, web_url: Option<&str>, insecure: bool) -> Result<Self> {
        let api = api_v1_for(url);
        let web = web_url.map(|w| w.trim_end_matches('/').to_string()).unwrap_or_else(|| web_for(url));
        let http = reqwest::Client::builder()
            .danger_accept_invalid_certs(insecure)
            .user_agent(concat!("strobes-cli/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(20))
            .build()?;
        let start: Value = match http
            .post(format!("{api}/cli/auth/device/"))
            .json(&json!({ "client_name": client_name() }))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r.json().await?,
            Ok(r) if r.status().as_u16() == 404 => {
                return Err(anyhow!(
                    "{url} doesn't support browser sign-in yet — use `strobes login --key` with a MasterKey"
                ))
            }
            Ok(r) => return Err(anyhow!("couldn't start sign-in at {url} (HTTP {})", r.status())),
            Err(e) => return Err(anyhow!("couldn't reach {url}: {}", crate::api::why(&e))),
        };
        let s = |k: &str| start.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let n = |k: &str, default: u64| start.get(k).and_then(|v| v.as_u64()).unwrap_or(default);
        Ok(Self {
            http,
            api,
            insecure,
            device_code: s("device_code"),
            url: url.to_string(),
            link: format!("{web}{}", s("verification_path")),
            user_code: s("user_code"),
            interval: Duration::from_secs(n("interval", 2).max(1)),
            expires_in: Duration::from_secs(n("expires_in", 600)),
        })
    }

    /// Ask once whether it has been approved. An error means it never will be.
    pub async fn poll(&self) -> Result<Poll> {
        let resp = self
            .http
            .post(format!("{}/cli/auth/device/token/", self.api))
            .json(&json!({ "device_code": self.device_code }))
            .send()
            .await;
        let Ok(resp) = resp else { return Ok(Poll::Pending) }; // transient network error: keep waiting
        let ok = resp.status().is_success();
        let body: Value = resp.json().await.unwrap_or_default();
        if ok {
            return Ok(Poll::Authorized(body));
        }
        match body.get("error").and_then(|e| e.as_str()).unwrap_or("") {
            "authorization_pending" | "" => Ok(Poll::Pending),
            "access_denied" => Err(anyhow!("sign-in was denied in the browser")),
            "expired_token" => Err(anyhow!("sign-in expired — start it again")),
            other => Err(anyhow!("sign-in failed: {other}")),
        }
    }
}

/// Save approved credentials as profile `tenant`.
pub fn apply(cfg: &mut Config, tenant: &str, login: &DeviceLogin, creds: &Value) -> Result<()> {
    let g = |k: &str| creds.get(k).and_then(|v| v.as_str()).map(String::from);
    let api_base = g("api_base_url").unwrap_or_else(|| login.api.trim_end_matches("/v1").to_string());
    let had_default = cfg.has_default();
    let p = cfg.profile_mut(tenant);
    let same_org = p.org_id == g("organization_id").unwrap_or_default();
    p.base_url = api_base.trim_end_matches('/').to_string();
    // The API root ends in /api, so requests go to <root>/v1/…
    p.deployment = if p.base_url.ends_with("/api") { "direct".into() } else { String::new() };
    p.org_id = g("organization_id").unwrap_or_default();
    p.master_key = g("master_key").unwrap_or_default();
    p.workspace_id = g("workspace_id");
    if !same_org {
        p.thread_id = None;
    }
    // A sign-in that had to skip certificate checks needs the same afterwards.
    // One that passed them has no need to skip them, whatever was saved before.
    p.verify_tls = !login.insecure;
    p.login_url = Some(login.url.clone());
    p.email = g("email");
    if !had_default {
        cfg.current_profile = tenant.to_string();
    }
    cfg.save()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_from_what_the_user_types() {
        assert_eq!(api_v1_for("app.strobes.co/"), "https://app.strobes.co/api/v1");
        assert_eq!(api_v1_for("http://x.test/api"), "http://x.test/api/v1");
        assert_eq!(web_for("app.strobes.co/api"), "https://app.strobes.co");
    }
}
