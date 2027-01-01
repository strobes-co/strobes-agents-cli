//! Signing in to hosted MCP servers through the browser (OAuth 2.1, as the MCP
//! specification has it): find out who signs people in for a server, register
//! with them where they allow it, send the person there, and keep what comes
//! back next to the other settings, readable by this user only.
//!
//! A token is kept for the exact address it was given for and is never sent to
//! another one.

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Where the browser comes back to. Fixed, so that it can be entered by hand
/// where an administrator has to register this app.
pub const PORT: u16 = 41957;
/// How long someone may take to sign in.
const PATIENCE: Duration = Duration::from_secs(300);
/// Renewed this long before it ends.
const MARGIN: u64 = 60;

pub fn redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}/callback")
}

/// What the configuration says about signing in: `"oauth": {"clientId": …}`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Client {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    /// Asked for instead of what the server suggests.
    pub scopes: Option<String>,
    pub callback_port: Option<u16>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Kept {
    url: String,
    resource: String,
    token_endpoint: String,
    client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_secret: Option<String>,
    #[serde(default)]
    secret_in_body: bool,
    access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    /// Unix seconds; 0 when it wasn't said.
    #[serde(default)]
    expires_at: u64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// ---- What is kept ----

fn file() -> std::path::PathBuf {
    // Tests share a process, and others count what is in the settings folder.
    #[cfg(test)]
    return std::env::temp_dir().join(format!("mcp-auth-{}", std::process::id())).join("mcp-auth.json");
    #[cfg(not(test))]
    crate::config::config_dir().join("mcp-auth.json")
}

fn read() -> BTreeMap<String, Kept> {
    std::fs::read_to_string(file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn change(edit: impl FnOnce(&mut BTreeMap<String, Kept>)) -> Result<()> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read();
    edit(&mut all);
    crate::mcp::write_private(&file(), &serde_json::to_string_pretty(&all)?)
}

/// The sign-in kept for this server, if it is still for this address.
fn kept(name: &str, url: &str) -> Option<Kept> {
    read().remove(name).filter(|k| k.url == url)
}

pub fn is_signed_in(name: &str, url: &str) -> bool {
    kept(name, url).is_some()
}

pub fn forget(name: &str) -> Result<()> {
    if read().contains_key(name) {
        change(|all| {
            all.remove(name);
        })?;
    }
    Ok(())
}

// ---- Talking to who signs people in ----

/// Follows nothing: an answer from elsewhere is not the answer.
fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).user_agent(concat!("strobes/", env!("CARGO_PKG_VERSION"))).timeout(Duration::from_secs(20)).build()?)
}

fn is_loopback(url: &url::Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

/// Encrypted, or on this computer.
fn safe_url(raw: &str) -> Result<url::Url> {
    let url = url::Url::parse(raw).map_err(|_| anyhow!("the server gave an address that isn't one"))?;
    if url.scheme() == "https" || (url.scheme() == "http" && is_loopback(&url)) {
        return Ok(url);
    }
    bail!("the server wants to sign you in over an address that isn't encrypted")
}

/// `name="value"` or `name=value` in a WWW-Authenticate header.
fn challenge_part(header: &str, name: &str) -> Option<String> {
    let mut rest = header;
    while let Some(i) = rest.find(name) {
        let is_start = rest[..i].chars().next_back().is_none_or(|c| c == ' ' || c == ',' || c == '\t');
        let after = &rest[i + name.len()..];
        if let (true, Some(value)) = (is_start, after.strip_prefix('=')) {
            return Some(match value.strip_prefix('"') {
                Some(quoted) => quoted.split('"').next().unwrap_or("").to_string(),
                None => value.split([',', ' ']).next().unwrap_or("").to_string(),
            })
            .filter(|v| !v.is_empty());
        }
        rest = after;
    }
    None
}

async fn get_json(http: &reqwest::Client, url: url::Url) -> Option<Value> {
    let resp = http.get(url).header("Accept", "application/json").send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok().filter(|v| v.is_object())
}

/// `https://host/path` with the well-known name put before its path, as the
/// standards want it, and at the root, where many have it.
fn well_known(base: &url::Url, name: &str) -> Vec<url::Url> {
    let path = base.path().trim_end_matches('/');
    let at = |p: String| {
        let mut u = base.clone();
        u.set_path(&p);
        u.set_query(None);
        u.set_fragment(None);
        u
    };
    let mut all = vec![at(format!("/.well-known/{name}{path}"))];
    if !path.is_empty() {
        all.push(at(format!("/.well-known/{name}")));
    }
    all
}

#[derive(Debug)]
struct Found {
    resource: String,
    issuer: String,
    authorize: url::Url,
    token: url::Url,
    register: Option<url::Url>,
    scopes: Option<String>,
    secret_in_body: bool,
    says_issuer: bool,
}

/// Who signs people in for this server, and how.
async fn discover(http: &reqwest::Client, server: &str) -> Result<Found> {
    let url = safe_url(server)?;
    let probe = json!({"jsonrpc": "2.0", "id": 0, "method": "ping"});
    let resp = http
        .post(url.clone())
        .header("Accept", "application/json, text/event-stream")
        .json(&probe)
        .send()
        .await
        .map_err(|e| anyhow!("the server can't be reached: {}", e.without_url()))?;
    let challenge = resp.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();

    let mut places: Vec<url::Url> = challenge_part(&challenge, "resource_metadata").and_then(|u| safe_url(&u).ok()).into_iter().collect();
    places.extend(well_known(&url, "oauth-protected-resource"));
    let mut about = Value::Null;
    for place in places {
        // Only the server speaks for itself.
        if place.origin() != url.origin() {
            continue;
        }
        if let Some(v) = get_json(http, place).await {
            about = v;
            break;
        }
    }
    let resource = about["resource"].as_str().unwrap_or(server).to_string();
    if safe_url(&resource)?.origin() != url.origin() {
        bail!("the server says it is another one, so its sign-in isn't safe to use");
    }
    let mut origin = url.clone();
    origin.set_path("");
    origin.set_query(None);
    let issuer = about["authorization_servers"][0].as_str().map(String::from).unwrap_or_else(|| origin.to_string());
    let base = safe_url(&issuer)?;
    let mut places = well_known(&base, "oauth-authorization-server");
    places.extend(well_known(&base, "openid-configuration"));
    let mut after = base.clone();
    after.set_path(&format!("{}/.well-known/openid-configuration", base.path().trim_end_matches('/')));
    places.push(after);
    let mut how = Value::Null;
    for place in places {
        if let Some(v) = get_json(http, place).await.filter(|v| v["authorization_endpoint"].is_string()) {
            how = v;
            break;
        }
    }
    if how.is_null() {
        bail!("this server doesn't offer signing in through the browser. Use a token instead");
    }
    let same = |a: &str, b: &str| a.trim_end_matches('/') == b.trim_end_matches('/');
    if how["issuer"].as_str().is_some_and(|i| !same(i, &issuer)) {
        bail!("the sign-in page belongs to someone else than the server says");
    }
    let has = |key: &str, what: &str| how[key].as_array().is_some_and(|a| a.iter().any(|v| v == what));
    if !has("code_challenge_methods_supported", "S256") {
        bail!("its sign-in lacks a protection this app needs (PKCE)");
    }
    let endpoint = |key: &str| how[key].as_str().map(safe_url).transpose();
    let mut scopes = challenge_part(&challenge, "scope").or_else(|| {
        about["scopes_supported"].as_array().map(|a| a.iter().filter_map(|s| s.as_str()).collect::<Vec<_>>().join(" ")).filter(|s| !s.is_empty())
    });
    // Else it ends within the hour, and one has to sign in again.
    if has("scopes_supported", "offline_access") {
        let asked = scopes.unwrap_or_default();
        scopes = Some(if asked.split(' ').any(|s| s == "offline_access") { asked } else { format!("{asked} offline_access").trim().to_string() });
    }
    Ok(Found {
        resource,
        authorize: endpoint("authorization_endpoint")?.context("it has no sign-in page")?,
        token: endpoint("token_endpoint")?.context("it has no token address")?,
        register: endpoint("registration_endpoint")?,
        scopes,
        secret_in_body: has("token_endpoint_auth_methods_supported", "client_secret_post"),
        says_issuer: how["authorization_response_iss_parameter_supported"] == true,
        issuer,
    })
}

/// Short and on one line: it is shown, and someone else wrote it.
fn plain(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}

async fn register(http: &reqwest::Client, at: &url::Url, redirect: &str, scopes: Option<&str>) -> Result<(String, Option<String>)> {
    let mut about = json!({
        "client_name": "Strobes",
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    if let Some(s) = scopes {
        about["scope"] = json!(s);
    }
    let resp = http.post(at.clone()).json(&about).send().await.map_err(|e| e.without_url())?;
    let status = resp.status();
    let said: Value = resp.json().await.unwrap_or(Value::Null);
    match said["client_id"].as_str() {
        Some(id) if status.is_success() => Ok((id.to_string(), said["client_secret"].as_str().map(String::from))),
        _ => bail!("it didn't let this app register ({}): {}", status.as_u16(), plain(said["error_description"].as_str().or(said["error"].as_str()).unwrap_or("no reason given"))),
    }
}

async fn ask_token(http: &reqwest::Client, k: &Kept, mut form: Vec<(&str, String)>) -> Result<Value> {
    let mut req = http.post(safe_url(&k.token_endpoint)?).header("Accept", "application/json");
    form.push(("resource", k.resource.clone()));
    match &k.client_secret {
        Some(secret) if !k.secret_in_body => req = req.basic_auth(&k.client_id, Some(secret)),
        secret => {
            form.push(("client_id", k.client_id.clone()));
            if let Some(s) = secret {
                form.push(("client_secret", s.clone()));
            }
        }
    }
    let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
    let resp = req.header("Content-Type", "application/x-www-form-urlencoded").body(body).send().await.map_err(|e| e.without_url())?;
    let status = resp.status();
    let said: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() || !said["access_token"].is_string() {
        bail!("{} ({})", plain(said["error_description"].as_str().or(said["error"].as_str()).unwrap_or("no token was given")), status.as_u16());
    }
    if said["token_type"].as_str().is_some_and(|t| !t.eq_ignore_ascii_case("bearer")) {
        bail!("it gave a kind of token this app can't use");
    }
    Ok(said)
}

fn take(k: &mut Kept, said: &Value) {
    k.access_token = said["access_token"].as_str().unwrap_or("").to_string();
    // Not every renewal gives a new one; the last stays good then.
    if let Some(r) = said["refresh_token"].as_str() {
        k.refresh_token = Some(r.to_string());
    }
    let lasts = said["expires_in"].as_u64().or_else(|| said["expires_in"].as_str()?.parse().ok());
    k.expires_at = lasts.map_or(0, |s| now() + s);
}

// ---- Signing in ----

/// 256 bits of randomness, in characters every server takes.
fn random() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

const DONE: &str = "<!doctype html><meta charset=utf-8><title>Strobes</title><body style=\"font:16px system-ui;margin:20vh auto;max-width:28em;padding:0 1em\"><h1 style=\"font-weight:400\">HEAD</h1><p>TEXT</p>";

async fn answer(stream: &mut tokio::net::TcpStream, status: &str, head: &str, text: &str) {
    let page = DONE.replace("HEAD", head).replace("TEXT", text);
    let _ = stream
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-security-policy: default-src 'none'; style-src 'unsafe-inline'\r\nreferrer-policy: no-referrer\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
                page.len()
            )
            .as_bytes(),
        )
        .await;
    let _ = stream.shutdown().await;
}

/// The code the browser brings back. Anything else that knocks is turned away.
async fn wait_for_code(listener: &tokio::net::TcpListener, state: &str, found: &Found) -> Result<String> {
    loop {
        let (mut stream, _) = listener.accept().await?;
        let mut buf = vec![0u8; 16 * 1024];
        let mut n = 0;
        // The first line is all that matters; it can come in pieces.
        while n < buf.len() && !buf[..n].contains(&b'\n') {
            match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf[n..])).await {
                Ok(Ok(read)) if read > 0 => n += read,
                _ => break,
            }
        }
        let head = String::from_utf8_lossy(&buf[..n]);
        let path = head.lines().next().and_then(|l| l.strip_prefix("GET ")).and_then(|l| l.split(' ').next()).unwrap_or("");
        let Ok(url) = url::Url::parse(&format!("http://127.0.0.1{path}")) else {
            answer(&mut stream, "400 Bad Request", "Nothing here", "").await;
            continue;
        };
        let part = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
        if url.path() != "/callback" || part("state").as_deref() != Some(state) {
            answer(&mut stream, "404 Not Found", "Nothing here", "This page is only for signing in from Strobes.").await;
            continue;
        }
        let issuer = part("iss");
        let is_other = issuer.as_deref().is_some_and(|i| i.trim_end_matches('/') != found.issuer.trim_end_matches('/'));
        if is_other || (found.says_issuer && issuer.is_none()) {
            answer(&mut stream, "400 Bad Request", "That didn’t work", "Go back to Strobes and try again.").await;
            bail!("the answer came from someone else than the sign-in page");
        }
        if let Some(code) = part("code") {
            answer(&mut stream, "200 OK", "You’re signed in", "You can close this tab and go back to Strobes.").await;
            return Ok(code);
        }
        answer(&mut stream, "200 OK", "You weren’t signed in", "Go back to Strobes to try again.").await;
        bail!("{}", plain(&part("error_description").or(part("error")).unwrap_or_else(|| "it was called off".into())));
    }
}

/// Send the person to the server's sign-in page (`open` shows it) and keep what
/// comes back. Ends when they are done, or after five minutes.
pub async fn sign_in(name: &str, url: &str, client: &Client, open: impl FnOnce(&str)) -> Result<()> {
    let http = http()?;
    let found = discover(&http, url).await?;
    let known = client.client_id.clone().filter(|c| !c.trim().is_empty());
    let port = client.callback_port.unwrap_or(PORT);
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        // Registered by hand with this very address.
        Err(_) if known.is_some() => bail!("port {port} is taken on this computer. Close what uses it, or finish the other sign-in first"),
        Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?,
    };
    let redirect = redirect_uri(listener.local_addr()?.port());
    let scopes = client.scopes.clone().or(found.scopes.clone()).filter(|s| !s.trim().is_empty());
    let (client_id, client_secret) = match (known, &found.register) {
        (Some(id), _) => (id.trim().to_string(), client.client_secret.clone().filter(|s| !s.trim().is_empty())),
        (None, Some(at)) => register(&http, at, &redirect, scopes.as_deref()).await?,
        (None, None) => bail!("it needs a client ID that one of its administrators creates, or a token"),
    };
    let (state, verifier) = (random(), random());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut page = found.authorize.clone();
    {
        let mut q = page.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", &client_id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("resource", &found.resource);
        if let Some(s) = &scopes {
            q.append_pair("scope", s);
        }
    }
    open(page.as_str());
    let code = tokio::time::timeout(PATIENCE, wait_for_code(&listener, &state, &found)).await.map_err(|_| anyhow!("nobody signed in within five minutes"))??;
    let mut k = Kept {
        url: url.to_string(),
        resource: found.resource,
        token_endpoint: found.token.to_string(),
        client_id,
        client_secret,
        secret_in_body: found.secret_in_body,
        ..Default::default()
    };
    let said = ask_token(&http, &k, vec![("grant_type", "authorization_code".into()), ("code", code), ("redirect_uri", redirect), ("code_verifier", verifier)]).await?;
    take(&mut k, &said);
    change(|all| {
        all.insert(name.to_string(), k);
    })
}

/// The token to use now, renewed when it is about to end. `refused`: one the
/// server just turned down, whatever it said about how long it lasts.
pub async fn token(name: &str, url: &str, refused: Option<&str>) -> Option<String> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let is_good = |k: &Kept| refused != Some(k.access_token.as_str()) && (k.expires_at == 0 || k.expires_at > now() + MARGIN);
    let mut k = kept(name, url)?;
    if is_good(&k) {
        return Some(k.access_token);
    }
    let refresh = k.refresh_token.clone()?;
    match ask_token(&http().ok()?, &k, vec![("grant_type", "refresh_token".into()), ("refresh_token", refresh)]).await {
        Ok(said) => {
            take(&mut k, &said);
            let token = k.access_token.clone();
            let _ = change(|all| {
                all.insert(name.to_string(), k);
            });
            Some(token)
        }
        // The app or a terminal may have renewed it at the same moment.
        Err(_) => kept(name, url).filter(is_good).map(|k| k.access_token),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn reads_what_servers_say() {
        let cf = r#"Bearer realm="OAuth", resource_metadata="https://a.example/.well-known/x/mcp", scope="user:read account:read""#;
        assert_eq!(challenge_part(cf, "resource_metadata").as_deref(), Some("https://a.example/.well-known/x/mcp"));
        assert_eq!(challenge_part(cf, "scope").as_deref(), Some("user:read account:read"));
        assert_eq!(challenge_part("Bearer resource_metadata=https://b.example/x", "resource_metadata").as_deref(), Some("https://b.example/x"));
        assert_eq!(challenge_part("Bearer", "scope"), None);
        let at = |u: &str| well_known(&url::Url::parse(u).unwrap(), "n").iter().map(|u| u.to_string()).collect::<Vec<_>>();
        assert_eq!(at("https://a.example/login/oauth"), ["https://a.example/.well-known/n/login/oauth", "https://a.example/.well-known/n"]);
        assert_eq!(at("https://a.example/"), ["https://a.example/.well-known/n"]);
    }

    #[test]
    fn only_encrypted_addresses() {
        assert!(safe_url("https://a.example/x").is_ok() && safe_url("http://127.0.0.1:1/x").is_ok());
        for bad in ["http://a.example", "javascript:alert(1)", "file:///etc/passwd", "http://127.0.0.1.evil.example/"] {
            assert!(safe_url(bad).is_err(), "{bad}");
        }
    }

    /// A server with its own sign-in, as strict as the real ones.
    #[derive(Default)]
    struct Fake {
        challenge: Mutex<String>,
        seen: Mutex<Vec<(String, String)>>,
        resource: Mutex<Option<String>>,
        renewals: std::sync::atomic::AtomicU32,
    }

    async fn serve(fake: Arc<Fake>) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let b = base.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let (fake, base) = (fake.clone(), b.clone());
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 8192];
                    loop {
                        let n = s.read(&mut buf).await.unwrap_or(0);
                        raw.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&raw).to_string();
                        let Some((head, body)) = text.split_once("\r\n\r\n") else { if n == 0 { return } else { continue } };
                        let len = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length: ").and_then(|v| v.parse::<usize>().ok())).unwrap_or(0);
                        if body.len() < len && n > 0 {
                            continue;
                        }
                        let path = head.split(' ').nth(1).unwrap_or("").to_string();
                        fake.seen.lock().unwrap().push((path.clone(), body.to_string()));
                        let form: std::collections::HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
                        let resource = fake.resource.lock().unwrap().clone().unwrap_or(format!("{base}/mcp"));
                        let (status, extra, out) = match path.as_str() {
                            "/mcp" => ("401 Unauthorized", format!("www-authenticate: Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\", scope=\"read\"\r\n"), json!({})),
                            "/.well-known/oauth-protected-resource/mcp" => ("200 OK", String::new(), json!({"resource": resource, "authorization_servers": [base]})),
                            "/.well-known/oauth-authorization-server" => ("200 OK", String::new(), json!({"issuer": base, "authorization_endpoint": format!("{base}/authorize"), "token_endpoint": format!("{base}/token"), "registration_endpoint": format!("{base}/register"), "code_challenge_methods_supported": ["S256"], "scopes_supported": ["read", "offline_access"]})),
                            "/register" => ("201 Created", String::new(), json!({"client_id": "app"})),
                            "/token" if form["grant_type"] == "authorization_code" => {
                                let hash = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes()));
                                let ok = form["code"] == "good" && hash == *fake.challenge.lock().unwrap() && form["resource"] == resource && form["client_id"] == "app";
                                if ok { ("200 OK", String::new(), json!({"access_token": "first", "refresh_token": "r1", "expires_in": 3600, "token_type": "Bearer"})) } else { ("400 Bad Request", String::new(), json!({"error": "invalid_grant"})) }
                            }
                            "/token" => {
                                fake.renewals.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                if form["refresh_token"] == "r1" { ("200 OK", String::new(), json!({"access_token": "second", "expires_in": "3600"})) } else { ("400 Bad Request", String::new(), json!({"error": "invalid_grant"})) }
                            }
                            _ => ("404 Not Found", String::new(), json!({})),
                        };
                        let out = out.to_string();
                        let _ = s.write_all(format!("HTTP/1.1 {status}\r\n{extra}content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{out}", out.len()).as_bytes()).await;
                        return;
                    }
                });
            }
        });
        base
    }

    /// What the browser would do: note the challenge, then come back.
    fn browser(fake: &Arc<Fake>, page: &str, back: impl Fn(&str, &str) -> Vec<String>) {
        let page = url::Url::parse(page).unwrap();
        let q: std::collections::HashMap<String, String> = page.query_pairs().into_owned().collect();
        *fake.challenge.lock().unwrap() = q["code_challenge"].clone();
        assert_eq!((q["code_challenge_method"].as_str(), q["scope"].as_str()), ("S256", "read offline_access"));
        let visits = back(&q["redirect_uri"], &q["state"]);
        tokio::spawn(async move {
            for v in visits {
                let _ = reqwest::get(v).await;
            }
        });
    }

    #[tokio::test]
    async fn signs_in_renews_and_forgets() {
        let fake = Arc::new(Fake::default());
        let base = serve(fake.clone()).await;
        let url = format!("{base}/mcp");
        let client = Client { callback_port: Some(0), ..Default::default() };
        // Others knocking on the way back change nothing.
        let f = fake.clone();
        sign_in("s", &url, &client, |p| browser(&f, p, |r, s| vec![format!("{r}?code=evil&state=wrong"), r.replace("/callback", "/favicon.ico"), format!("{r}?code=good&state={s}")])).await.unwrap();
        assert_eq!(token("s", &url, None).await.as_deref(), Some("first"));
        // Never for another address.
        assert_eq!(token("s", "https://elsewhere.example/mcp", None).await, None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(file()).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Turned down before its time: renewed once, for everyone who waits.
        let (a, b) = tokio::join!(token("s", &url, Some("first")), token("s", &url, Some("first")));
        assert_eq!((a.as_deref(), b.as_deref()), (Some("second"), Some("second")));
        assert_eq!(fake.renewals.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Called off on the page.
        let f = fake.clone();
        let e = sign_in("t", &url, &client, |p| browser(&f, p, |r, s| vec![format!("{r}?error=access_denied&state={s}")])).await.unwrap_err();
        assert!(e.to_string().contains("access_denied") && !is_signed_in("t", &url), "{e}");
        // An answer that names someone else.
        let f = fake.clone();
        assert!(sign_in("t", &url, &client, |p| browser(&f, p, |r, s| vec![format!("{r}?code=good&state={s}&iss=https://evil.example")])).await.is_err());
        // A server that says it is another one.
        *fake.resource.lock().unwrap() = Some("https://bank.example/mcp".into());
        assert!(sign_in("t", &url, &client, |_| panic!("sent to sign in")).await.is_err());

        forget("s").unwrap();
        assert!(!is_signed_in("s", &url));
    }

    /// Goes as far as the sign-in page of the real servers, and no further.
    /// `cargo test --lib real_servers -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "needs the network, and registers this app with them"]
    async fn real_servers_take_people_to_their_page() {
        for (name, url, id) in [
            ("cloudflare", "https://mcp.cloudflare.com/mcp", None),
            ("wiz", "https://mcp.app.wiz.io/", None),
            ("crowdstrike", "https://mcp.crowdstrike.com/v1", Some("example")),
            ("crowdstrike-us2", "https://mcp.us-2.crowdstrike.com/v1", Some("example")),
        ] {
            let page = std::cell::RefCell::new(String::new());
            let client = Client { client_id: id.map(String::from), callback_port: Some(0), ..Default::default() };
            let went = tokio::time::timeout(Duration::from_secs(8), sign_in(name, url, &client, |p| *page.borrow_mut() = p.to_string())).await;
            assert!(!page.borrow().is_empty(), "{name}: {went:?}");
            let u = url::Url::parse(&page.borrow()).unwrap();
            println!("{name}: {}{} {:?}", u.host_str().unwrap(), u.path(), u.query_pairs().filter(|(k, _)| k == "scope" || k == "resource").collect::<Vec<_>>());
        }
        // These don't let apps register themselves: said plainly.
        for (name, url) in [("github", "https://api.githubcopilot.com/mcp/"), ("greynoise", "https://mcp.greynoise.io/mcp")] {
            println!("{name}: {}", sign_in(name, url, &Client::default(), |_| panic!("{name}")).await.unwrap_err());
        }
    }
}
