//! Who the app is signed in as.
//!
//! Profiles live in the CLI's config.json, so signing in on either side works
//! for both. Which one the app shows is its own choice (desktop.json): picking
//! an organization here never changes where the terminal's next command goes.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use strobes_core::auth::{self, DeviceLogin};
use strobes_core::config::{self, Config, Profile};

#[derive(Default, Serialize, Deserialize)]
struct Prefs {
    #[serde(default)]
    profile: String,
    /// Agents' Chrome gets a window of its own. Off, it is only in the app.
    #[serde(default)]
    browser_window: bool,
    /// New versions of the app are only looked for when asked.
    #[serde(default)]
    updates_by_hand: bool,
    /// Where each workspace's code is, to fix findings in.
    #[serde(default)]
    repos: std::collections::BTreeMap<String, std::path::PathBuf>,
    /// What macOS was made to ask about, and by which build of the app.
    #[serde(default)]
    asked: std::collections::BTreeMap<String, String>,
}

fn prefs_path() -> std::path::PathBuf {
    config::config_dir().join("desktop.json")
}

/// The profile the app opens with: the one last used here, else the CLI's.
pub fn initial() -> (String, Profile) {
    let cfg = Config::load();
    let saved = prefs();
    let names = cfg.tenants();
    let name = [saved.profile, cfg.current_profile.clone()]
        .into_iter()
        .find(|n| names.contains(n))
        .or_else(|| names.first().cloned())
        .unwrap_or_else(|| "default".into());
    let profile = cfg.profile_for(&name);
    (name, profile)
}

fn prefs() -> Prefs {
    std::fs::read_to_string(prefs_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save_prefs(change: impl FnOnce(&mut Prefs)) {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut p = prefs();
    change(&mut p);
    let _ = std::fs::create_dir_all(config::config_dir());
    if let Ok(json) = serde_json::to_string(&p) {
        // Whole or not at all, as half a file reads as no choices made.
        let part = prefs_path().with_extension("json.part");
        let _ = std::fs::write(&part, json).and_then(|_| std::fs::rename(&part, prefs_path()));
    }
}

pub fn remember(name: &str) {
    save_prefs(|p| p.profile = name.into());
}

pub fn hides_browser() -> bool {
    !prefs().browser_window
}

pub fn updates_itself() -> bool {
    !prefs().updates_by_hand
}

pub fn set_updates_itself(on: bool) {
    save_prefs(|p| p.updates_by_hand = !on);
}

pub fn was_asked(id: &str, build: &str) -> bool {
    prefs().asked.get(id).is_some_and(|b| b == build)
}

pub fn set_asked(id: &str, build: &str) {
    save_prefs(|p| {
        p.asked.insert(id.into(), build.into());
    });
}

pub fn repo(workspace_id: &str) -> Option<std::path::PathBuf> {
    prefs().repos.get(workspace_id).cloned()
}

pub fn set_repo(workspace_id: &str, folder: std::path::PathBuf) {
    save_prefs(|p| {
        p.repos.insert(workspace_id.into(), folder);
    });
}

/// Applies to browsers agents start from now on (strobes_pt reads the variable).
pub fn set_hide_browser(hide: bool) {
    save_prefs(|p| p.browser_window = !hide);
    apply_hide_browser();
}

pub fn apply_hide_browser() {
    if hides_browser() {
        std::env::set_var("STROBES_BROWSER_HEADLESS", "1");
    } else {
        std::env::remove_var("STROBES_BROWSER_HEADLESS");
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileInfo {
    pub name: String,
    pub host: String,
    /// Where it was signed in, with scheme and port.
    pub url: String,
    pub email: Option<String>,
}

pub fn profiles() -> Vec<ProfileInfo> {
    let cfg = Config::load();
    cfg.tenants()
        .into_iter()
        .map(|name| {
            let p = cfg.profile_for(&name);
            let url = p.login_url.clone().filter(|u| !u.is_empty()).unwrap_or_else(|| p.base_url.clone());
            ProfileInfo { host: p.host().unwrap_or_default(), url: auth::web_for(&url), email: p.email.clone(), name }
        })
        .collect()
}

/// The profile to save a sign-in under: the one already used for that
/// organization, else a new name. Another organization's key is never replaced.
fn name_for(cfg: &Config, org_id: &str, host: &str) -> String {
    let same_org = cfg.profiles.iter().find(|(_, p)| {
        !org_id.is_empty() && p.org_id == org_id && p.host().as_deref().is_none_or(|h| h == host)
    });
    if let Some((name, _)) = same_org {
        return name.clone();
    }
    let is_free = |n: &str| cfg.profiles.get(n).is_none_or(|p| !p.is_complete());
    if is_free("default") {
        return "default".into();
    }
    let base = host.split('.').next().filter(|s| !s.is_empty()).unwrap_or("strobes").to_string();
    let mut name = base.clone();
    let mut n = 2;
    while !is_free(&name) {
        name = format!("{base}-{n}");
        n += 1;
    }
    name
}

fn host_of(url: &str) -> String {
    let probe = Profile { base_url: url.into(), ..Default::default() };
    probe.host().unwrap_or_default()
}

/// Save what a browser sign-in returned. Returns the profile's name.
pub fn save_device_login(login: &DeviceLogin, creds: &Value) -> anyhow::Result<String> {
    let org = creds.get("organization_id").and_then(|v| v.as_str()).unwrap_or("");
    let url = creds.get("api_base_url").and_then(|v| v.as_str()).unwrap_or(&login.url);
    Config::update(|cfg| {
        let name = name_for(cfg, org, &host_of(url));
        auth::apply(cfg, &name, login, creds)?;
        Ok(name)
    })?
}

/// A profile from a pasted MasterKey, not saved yet.
pub fn key_profile(url: &str, org_id: &str, key: &str) -> Profile {
    let api = auth::api_v1_for(url);
    Profile {
        base_url: api.trim_end_matches("/v1").to_string(),
        deployment: "direct".into(),
        org_id: org_id.trim().into(),
        master_key: key.trim().into(),
        verify_tls: true,
        login_url: Some(url.trim().into()),
        ..Default::default()
    }
}

pub fn save_key_profile(profile: Profile) -> anyhow::Result<String> {
    Config::update(|cfg| {
        let name = name_for(cfg, &profile.org_id, &profile.host().unwrap_or_default());
        let had_default = cfg.has_default();
        *cfg.profile_mut(&name) = profile;
        if !had_default {
            cfg.current_profile = name.clone();
        }
        name
    })
}

pub fn sign_out(name: &str) -> anyhow::Result<()> {
    Config::update(|cfg| {
        let p = cfg.profile_mut(name);
        p.master_key.clear();
        p.thread_id = None;
        p.email = None;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(org: &str, host: &str) -> Profile {
        Profile {
            base_url: format!("https://{host}/api"),
            org_id: org.into(),
            master_key: "k".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_sign_in_never_replaces_another_organization() {
        let mut cfg = Config::default();
        assert_eq!(name_for(&cfg, "org-1", "app.strobes.co"), "default");
        cfg.profiles.insert("default".into(), profile("org-1", "app.strobes.co"));
        assert_eq!(name_for(&cfg, "org-1", "app.strobes.co"), "default");
        assert_eq!(name_for(&cfg, "org-2", "app.strobes.co"), "app");
        cfg.profiles.insert("app".into(), profile("org-2", "app.strobes.co"));
        assert_eq!(name_for(&cfg, "org-3", "app.strobes.co"), "app-2");
        // The same organization id on another server is another place.
        assert_eq!(name_for(&cfg, "org-1", "eu.strobes.co"), "eu");
    }

    /// Choices made at once all stay. The only unit test here that needs a home.
    #[test]
    fn preferences_made_at_once_all_stay() {
        let dir = std::env::temp_dir().join(format!("strobes-desktop-prefs-{}", std::process::id()));
        std::env::set_var("STROBES_AI_HOME", &dir);
        std::thread::scope(|s| {
            for t in 0..4 {
                s.spawn(move || (0..20).for_each(|i| set_repo(&format!("{t}-{i}"), "/code".into())));
            }
        });
        let kept = prefs().repos.len();
        std::env::remove_var("STROBES_AI_HOME");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(kept, 80);
    }

    #[test]
    fn a_sign_in_address_keeps_its_port() {
        assert_eq!(auth::web_for("https://strobes.corp:8443/api"), "https://strobes.corp:8443");
        assert_eq!(auth::web_for("http://10.0.0.5:8000"), "http://10.0.0.5:8000");
    }
}
