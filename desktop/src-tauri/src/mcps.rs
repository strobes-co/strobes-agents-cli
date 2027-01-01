//! MCP servers, as the page sees them. Values of environment variables and
//! headers stay here: they are usually tokens. The page gets their names.

use serde::Serialize;
use serde_json::{json, Map, Value};
use strobes_core::mcp::{self, Status};

use crate::backend::Res;

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    name: String,
    description: String,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    pub name: String,
    /// The command line or address.
    pub runs: String,
    pub is_remote: bool,
    /// Names of its variables or headers.
    pub secrets: Vec<String>,
    /// off, starting, ready, failed, untrusted, signin
    pub state: &'static str,
    pub error: String,
    /// Someone signed in to it through the browser here.
    pub signed_in: bool,
    pub tools: Vec<Tool>,
    /// In the user's own file, so it can be changed here.
    pub can_edit: bool,
}

fn text(e: impl std::fmt::Display) -> String {
    let mut s = format!("{e:#}");
    if let Some(first) = s.get(..1) {
        s = first.to_uppercase() + &s[1..];
    }
    if s.ends_with('.') { s } else { s + "." }
}

/// `--api-key abc`, `--token=abc`, `KEY=abc`: tokens are passed as arguments too.
fn hide_secrets<'a>(args: impl Iterator<Item = &'a str>) -> Vec<String> {
    let is_secret = |name: &str| {
        let n = name.to_lowercase();
        ["key", "token", "secret", "password", "passwd", "auth", "bearer", "credential"].iter().any(|w| n.contains(w))
    };
    let mut hide_next = false;
    args.map(|a| {
        let hidden = std::mem::take(&mut hide_next);
        if let Some((name, _)) = a.split_once('=').filter(|(n, _)| is_secret(n) && !n.contains(['/', ' '])) {
            return format!("{name}=\u{2022}\u{2022}\u{2022}");
        }
        if a.starts_with('-') {
            hide_next = is_secret(a);
            return a.to_string();
        }
        // "Authorization: Bearer abc", as mcp-remote takes its headers.
        if let Some((name, _)) = a.split_once(':').filter(|(n, _)| is_secret(n) && !n.contains(['/', ' '])) {
            return format!("{name}:\u{2022}\u{2022}\u{2022}");
        }
        if hidden { "\u{2022}\u{2022}\u{2022}".into() } else { bare_url(a) }
    })
    .collect()
}

/// An address without what can carry a token: its sign-in, query and fragment.
fn bare_url(raw: &str) -> String {
    let Ok(mut url) = url::Url::parse(raw) else { return raw.into() };
    let carries = !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some();
    if !matches!(url.scheme(), "http" | "https") || !carries {
        return raw.into();
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    url.into()
}

fn describe(entry: &Value) -> (String, bool, Vec<String>) {
    let keys = |k: &str| entry[k].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
    if let Some(url) = entry["url"].as_str() {
        return (bare_url(url), true, keys("headers"));
    }
    let args = entry["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str());
    let line: Vec<String> = entry["command"].as_str().map(String::from).into_iter().chain(hide_secrets(args)).collect();
    (line.join(" "), false, keys("env"))
}

fn user_entries() -> Map<String, Value> {
    std::fs::read_to_string(mcp::user_file())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["mcpServers"].as_object().cloned())
        .unwrap_or_default()
}

pub fn list() -> Vec<ServerInfo> {
    let mine = user_entries();
    let running = mcp::snapshot();
    let mut all: Vec<ServerInfo> = Vec::new();
    for (name, entry) in &mine {
        let (runs, is_remote, secrets) = describe(entry);
        let live = running.iter().find(|(n, _, _, project)| n == name && !project);
        let (state, error) = match live.map(|(_, s, _, _)| s) {
            _ if entry["disabled"] == true => ("off", String::new()),
            Some(Status::Starting) => ("starting", String::new()),
            Some(Status::Ready) => ("ready", String::new()),
            Some(Status::Failed(e)) => ("failed", e.clone()),
            Some(Status::NeedsTrust) => ("untrusted", String::new()),
            Some(Status::NeedsSignIn) => ("signin", String::new()),
            None => ("failed", mcp::check_entry(name, entry).err().map(text).unwrap_or_else(|| "It hasn\u{2019}t been started.".into())),
        };
        let tools = live
            .filter(|_| state == "ready")
            .map(|(_, _, t, _)| t.iter().map(|t| Tool { name: t.tool.clone(), description: t.description.clone() }).collect())
            .unwrap_or_default();
        all.push(ServerInfo { name: name.clone(), runs, is_remote, secrets, state, error, signed_in: entry["url"].as_str().is_some_and(|u| strobes_core::mcp_auth::is_signed_in(name, u)), tools, can_edit: true });
    }
    all
}

fn changed(result: anyhow::Result<()>) -> Res<Vec<ServerInfo>> {
    result.map_err(text)?;
    mcp::start_all();
    Ok(list())
}

/// Servers in what people paste: a whole config, only its `mcpServers`, or one entry.
fn parse(raw: &str) -> Res<Map<String, Value>> {
    let v: Value = serde_json::from_str(raw).map_err(|e| format!("This isn\u{2019}t valid JSON: {e}."))?;
    let found = v.get("mcpServers").or_else(|| v.get("servers")).unwrap_or(&v);
    let map = found.as_object().filter(|m| !m.is_empty() && m.values().all(|e| e.is_object()));
    map.cloned().ok_or_else(|| "There is no server in this. Paste an object like {\"name\": {\"command\": \"\u{2026}\"}}.".into())
}

pub fn add_json(raw: &str) -> Res<Vec<ServerInfo>> {
    changed(mcp::add_servers(&parse(raw)?))
}

pub fn add(name: &str, entry: Value) -> Res<Vec<ServerInfo>> {
    changed(mcp::add_servers(&Map::from_iter([(name.trim().to_string(), entry)])))
}

/// What stands for a value that stays here. Sent back, it means "as it was".
const KEPT: &str = "\u{2022}\u{2022}\u{2022}";

/// A server as its form shows it.
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Form {
    pub is_remote: bool,
    /// The command and its arguments, or only the address.
    pub words: Vec<String>,
    /// Names of its variables or headers.
    pub names: Vec<String>,
    /// The address has a part that isn't shown, as it can be a key.
    pub is_address_cut: bool,
}

fn shown(entry: &Value) -> Form {
    let (_, is_remote, names) = describe(entry);
    if let Some(url) = entry["url"].as_str() {
        let bare = bare_url(url);
        return Form { is_remote, is_address_cut: bare != url, words: vec![bare], names };
    }
    let args = entry["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str());
    let words = entry["command"].as_str().map(String::from).into_iter().chain(hide_secrets(args)).collect();
    Form { is_remote, words, names, is_address_cut: false }
}

pub fn form(name: &str) -> Res<Form> {
    user_entries().get(name).map(shown).ok_or_else(|| format!("There is no server named {name}."))
}

/// `new` with the values the page was never given put back from `old`. What the
/// form doesn't have, such as `oauth`, stays.
fn filled(old: &Value, new: &Value) -> anyhow::Result<Value> {
    let mut entry = old.clone();
    let as_it_was = |key: &str| -> anyhow::Result<Value> {
        let mut pairs = Map::new();
        for (name, value) in new[key].as_object().into_iter().flatten() {
            let value = if value == KEPT { old[key].get(name).cloned().ok_or_else(|| anyhow::anyhow!("type the value of {name}"))? } else { value.clone() };
            pairs.insert(name.clone(), value);
        }
        Ok(Value::Object(pairs))
    };
    if let Some(url) = new["url"].as_str() {
        let before = old["url"].as_str().unwrap_or("");
        entry["url"] = json!(if bare_url(before) == url { before } else { url });
        entry["headers"] = as_it_was("headers")?;
        return Ok(entry);
    }
    let words = |v: &Value| -> Vec<String> { v["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect() };
    let (before, now) = (words(old), words(new));
    let masked = hide_secrets(before.iter().map(String::as_str));
    let mut is_used = vec![false; before.len()];
    let mut args = Vec::new();
    for (i, word) in now.iter().enumerate() {
        let is_hidden = word.contains(KEPT);
        // Alone it says nothing of which one it is: the word before it does.
        let found = (0..before.len()).find(|n| {
            let follows = || i > 0 && *n > 0 && masked[n - 1] == now[i - 1];
            !is_used[*n] && masked[*n] == *word && before[*n] != *word && (word != KEPT || follows())
        });
        match found {
            Some(n) => {
                is_used[n] = true;
                args.push(before[n].clone());
            }
            None if is_hidden => anyhow::bail!("type the value after {} again", if i > 0 { &now[i - 1] } else { "the command" }),
            None => args.push(word.clone()),
        }
    }
    entry["command"] = new["command"].clone();
    entry["args"] = json!(args);
    entry["env"] = as_it_was("env")?;
    Ok(entry)
}

pub fn change(name: &str, new: &Value) -> Res<Vec<ServerInfo>> {
    changed(mcp::change_server(name, |old| {
        anyhow::ensure!(old["url"].is_string() == new["url"].is_string(), "a command can't become an address: add it as another server");
        filled(old, new)
    }))
}

pub fn remove(name: &str) -> Res<Vec<ServerInfo>> {
    changed(mcp::remove_server(name))
}

pub fn enable(name: &str, enabled: bool) -> Res<Vec<ServerInfo>> {
    changed(mcp::set_enabled(name, enabled))
}

/// The sign-in going on, to be called off by another or by the person.
static SIGNING_IN: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>> = std::sync::Mutex::new(None);

pub async fn sign_in(name: &str, open: impl FnOnce(&str)) -> Res<Vec<ServerInfo>> {
    let (stop, stopped) = tokio::sync::oneshot::channel();
    // Dropping the last one ends it.
    drop(SIGNING_IN.lock().unwrap_or_else(|e| e.into_inner()).replace(stop));
    tokio::select! {
        done = mcp::sign_in(name, open) => changed(done),
        _ = stopped => Err("You called it off.".into()),
    }
}

pub fn sign_in_cancel() {
    SIGNING_IN.lock().unwrap_or_else(|e| e.into_inner()).take();
}

pub fn sign_out(name: &str) -> Res<Vec<ServerInfo>> {
    changed(strobes_core::mcp_auth::forget(name))
}

pub fn restart() -> Vec<ServerInfo> {
    mcp::start_all();
    list()
}

/// Claude Code's own servers (for every project), when it has any.
fn claude_entries() -> Map<String, Value> {
    dirs::home_dir()
        .and_then(|h| std::fs::read_to_string(h.join(".claude.json")).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["mcpServers"].as_object().cloned())
        .unwrap_or_default()
}

/// The ones that could be brought over: (name, what it runs).
pub fn importable() -> Vec<Value> {
    let mine = user_entries();
    claude_entries()
        .iter()
        .filter(|(n, e)| !mine.contains_key(*n) && mcp::check_entry(n, e).is_ok())
        .map(|(n, e)| json!({"name": n, "runs": describe(e).0}))
        .collect()
}

pub fn import(names: &[String]) -> Res<Vec<ServerInfo>> {
    let picked = claude_entries().into_iter().filter(|(n, _)| names.contains(n)).collect();
    changed(mcp::add_servers(&picked))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_what_people_paste() {
        let entry = r#"{"burp": {"command": "burp"}}"#;
        assert_eq!(parse(entry).unwrap().len(), 1);
        assert_eq!(parse(&format!("{{\"mcpServers\": {entry}}}")).unwrap().len(), 1);
        for bad in ["", "{}", "[1]", r#"{"command": "burp"}"#, r#"{"mcpServers": {}}"#] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    /// Edited in a form that never had its tokens.
    #[test]
    fn a_change_keeps_the_values_it_did_not_see() {
        let old = json!({"command": "npx", "args": ["-y", "pkg", "--api-key", "one", "--token", "two", "KEY=three", "https://a.test/?k=four"], "env": {"A": "five", "B": "six"}, "startTimeout": 90});
        let form = shown(&old);
        assert!(!serde_json::to_string(&form).unwrap().contains("three") && form.words[1..3] == ["-y", "pkg"]);
        let with = |args: &[&str], env: Value| filled(&old, &json!({"command": "npx", "args": args, "env": env}));
        // As it was shown, it is as it was.
        let words: Vec<&str> = form.words[1..].iter().map(String::as_str).collect();
        assert_eq!(with(&words, json!({"A": KEPT, "B": KEPT})).unwrap(), old);
        // One gone and one changed: the others keep their own.
        let new = with(&["-y", "pkg@2", "--token", KEPT, "--port", "9"], json!({"B": "new"})).unwrap();
        assert_eq!((&new["args"], &new["env"], &new["startTimeout"]), (&json!(["-y", "pkg@2", "--token", "two", "--port", "9"]), &json!({"B": "new"}), &json!(90)));
        // Never the wrong one, nor the dots themselves.
        assert!(with(&["--other", KEPT], json!({})).is_err());
        assert!(with(&["--token", KEPT, "--token", KEPT], json!({})).is_err());
        assert!(with(&[], json!({"C": KEPT})).is_err());

        let old = json!({"type": "http", "url": "https://a.test/mcp?key=one", "headers": {"Authorization": "two"}, "oauth": {"clientId": "c"}});
        assert!(shown(&old).is_address_cut);
        assert_eq!(filled(&old, &json!({"url": "https://a.test/mcp", "headers": {"Authorization": KEPT}})).unwrap(), old);
        assert_eq!(filled(&old, &json!({"url": "https://b.test/mcp", "headers": {}})).unwrap()["url"], "https://b.test/mcp");
    }

    #[test]
    fn values_of_secrets_stay_here() {
        let shown = describe(&json!({"command": "x", "args": ["-y", "pkg"], "env": {"TOKEN": "s3cret"}}));
        assert_eq!(shown, ("x -y pkg".into(), false, vec!["TOKEN".into()]));
        let remote = describe(&json!({"url": "https://a.test/mcp?key=s3cret", "headers": {"Authorization": "Bearer s3cret"}}));
        assert_eq!(remote, ("https://a.test/mcp".into(), true, vec!["Authorization".into()]));
        let args = json!({"command": "npx", "args": ["-y", "pkg", "--api-key", "s3cret", "--token=s3cret", "--header", "Authorization: Bearer s3cret", "API_KEY=s3cret",
            "https://me:s3cret@a.test/mcp?key=s3cret", "--port", "9876", "@scope/pkg"]});
        let line = describe(&args).0;
        assert!(!line.contains("s3cret"), "{line}");
        assert!(line.starts_with("npx -y pkg --api-key") && line.ends_with("https://a.test/mcp --port 9876 @scope/pkg"), "{line}");
    }
}
