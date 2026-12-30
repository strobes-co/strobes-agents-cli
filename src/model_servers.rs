//! Servers with models the person runs themselves (vLLM, llama.cpp and others that
//! speak OpenAI's language), added by address, with an API key if they need one.
//!
//! Address and key stay in a file here that only this user can read. The Strobes
//! server gets the model's name; the request is made from this computer.

use crate::local_models::{error_in, http, lm_studio, ollama, reason, LEAST_CONTEXT};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelServer {
    /// Where "/chat/completions" is under.
    pub url: String,
    /// As the server calls it. Empty when only the key is kept, for an Ollama or
    /// LM Studio that asks for one: those list their models themselves.
    pub model: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub context: u64,
}

impl ModelServer {
    pub fn host(&self) -> String {
        host(&self.url)
    }

    /// One model may be at several servers.
    pub fn name(&self) -> String {
        if self.model.is_empty() { self.host() } else { format!("{} ({})", self.model, self.host()) }
    }
}

fn host(url: &str) -> String {
    let Ok(u) = url::Url::parse(url) else { return url.into() };
    let host = u.host_str().unwrap_or(url);
    u.port().map_or(host.to_string(), |p| format!("{host}:{p}"))
}

fn file() -> PathBuf {
    crate::config::config_dir().join("model-servers.json")
}

pub fn all() -> Vec<ModelServer> {
    std::fs::read_to_string(file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(all: &[ModelServer]) -> Result<()> {
    crate::mcp::write_private(&file(), &serde_json::to_string_pretty(all)?)
}

pub fn find(name: &str) -> Option<ModelServer> {
    all().into_iter().find(|s| !s.model.is_empty() && s.name() == name)
}

pub fn remove(name: &str) -> Result<()> {
    let mut list = all();
    let before = list.len();
    list.retain(|s| s.name() != name);
    if list.len() == before {
        bail!("There is no model server {name}.");
    }
    save(&list)
}

fn origin(url: &str) -> Option<(String, String, u16)> {
    let u = url::Url::parse(url).ok()?;
    let host = match u.host_str()? {
        "localhost" | "[::1]" => "127.0.0.1",
        h => h,
    };
    Some((u.scheme().into(), host.into(), u.port_or_known_default()?))
}

fn is_same(a: &str, b: &str) -> bool {
    origin(a).is_some_and(|a| origin(b) == Some(a))
}

/// The key for Ollama's or LM Studio's own address, if one was given.
pub(crate) fn key_for(url: &str) -> Option<String> {
    all().into_iter().find(|s| s.model.is_empty() && !s.key.is_empty() && is_same(&s.url, url)).map(|s| s.key)
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Offered {
    pub model: String,
    /// How much it reads at once, where the server says so.
    pub context: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct Looked {
    pub url: String,
    pub models: Vec<Offered>,
    /// "LM Studio" or "Ollama": found without being added, once its key is known.
    pub is: Option<&'static str>,
}

/// The address as it may be typed: "localhost:8000", with or without "/v1".
fn address(typed: &str) -> Result<String> {
    let typed = typed.trim().trim_end_matches('/');
    let typed = typed.strip_suffix("/chat/completions").or_else(|| typed.strip_suffix("/models")).unwrap_or(typed);
    if typed.is_empty() || typed.ends_with(':') {
        bail!("That isn't an address. It looks like http://localhost:8000/v1.");
    }
    let whole = if typed.contains("://") { typed.to_string() } else { format!("http://{typed}") };
    let u = url::Url::parse(&whole).map_err(|_| anyhow!("That isn't an address. It looks like http://localhost:8000/v1."))?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none_or(str::is_empty) {
        bail!("That isn't an address. It looks like http://localhost:8000/v1.");
    }
    if !u.username().is_empty() || u.password().is_some() {
        bail!("Put the key in its own field, not in the address.");
    }
    if u.query().is_some() || u.fragment().is_some() {
        bail!("Give the address without what follows “?” or “#”.");
    }
    Ok(u.as_str().trim_end_matches('/').to_string())
}

fn with_key(request: reqwest::RequestBuilder, key: &str) -> reqwest::RequestBuilder {
    if key.is_empty() { request } else { request.bearer_auth(key) }
}

fn refused(key: &str) -> anyhow::Error {
    if key.is_empty() { anyhow!("This server needs an API key.") } else { anyhow!("The server refused this API key.") }
}

/// Said without the address's details, and never with the key.
fn unreachable(url: &str, e: &reqwest::Error) -> anyhow::Error {
    if e.is_timeout() {
        return anyhow!("{} takes too long to answer.", host(url));
    }
    let why = crate::api::why(e);
    if why.contains("certificate") {
        return anyhow!("{} has a certificate this computer doesn't trust.", host(url));
    }
    anyhow!("Nothing answers at {}. Is the server running?", host(url))
}

fn context_of(m: &Value) -> Option<u64> {
    ["/max_model_len", "/loaded_context_length", "/meta/n_ctx", "/context_length", "/context_window", "/max_context_length"].iter().find_map(|p| m.pointer(p)?.as_u64()).filter(|c| *c > 0)
}

/// What there is at an address, and that the key is right.
pub async fn look(typed: &str, key: &str) -> Result<Looked> {
    let (given, key) = (address(typed)?, key.trim());
    let mut tries = vec![given.clone()];
    if url::Url::parse(&given).is_ok_and(|u| u.path() == "/") {
        // Nearly all have it under this.
        tries.insert(0, format!("{given}/v1"));
    }
    let mut found = None;
    let mut last = None;
    for url in tries {
        let got = with_key(http().get(format!("{url}/models")), key).timeout(Duration::from_secs(15)).send().await.map_err(|e| unreachable(&url, &e))?;
        let status = got.status().as_u16();
        if matches!(status, 401 | 403) {
            return Err(refused(key));
        }
        let list: Value = got.json().await.unwrap_or_default();
        if let Some(models) = list["data"].as_array() {
            let models: Vec<Offered> = models.iter().filter_map(|m| Some(Offered { model: m["id"].as_str()?.into(), context: context_of(m) })).collect();
            found = Some((url, models));
            break;
        }
        last = Some(status);
    }
    let Some((url, mut models)) = found else {
        bail!("{} answers, but not as a model server ({}). Its address usually ends in /v1.", host(&given), last.unwrap_or(0));
    };
    let is = if is_same(&url, &lm_studio()) { Some("LM Studio") } else if is_same(&url, &ollama()) { Some("Ollama") } else { None };
    // llama.cpp says elsewhere how much it was started with.
    if is.is_none() && models.len() == 1 && models[0].context.is_none() {
        let root = url.trim_end_matches("/v1");
        if let Ok(got) = with_key(http().get(format!("{root}/props")), key).timeout(Duration::from_secs(5)).send().await {
            let props: Value = got.json().await.unwrap_or_default();
            models[0].context = props["default_generation_settings"]["n_ctx"].as_u64().filter(|c| *c > 0);
        }
    }
    Ok(Looked { url, models, is })
}

/// Adds one, after it answered a small request the way agents make theirs. Gives
/// the name it is picked by; none for LM Studio and Ollama, whose models are
/// listed anyway.
pub async fn add(typed: &str, key: &str, model: &str, context: Option<u64>) -> Result<Option<String>> {
    let (key, model) = (key.trim(), model.trim());
    let looked = look(typed, key).await?;
    let mut own = ModelServer { url: looked.url, model: model.into(), key: key.into(), context: 0 };
    if looked.is.is_some() {
        own.model.clear();
        let mut list = all();
        list.retain(|s| !(s.model.is_empty() && is_same(&s.url, &own.url)));
        list.push(own);
        save(&list)?;
        return Ok(None);
    }
    let offered = looked.models.iter().find(|m| m.model == model);
    if model.is_empty() {
        bail!("Choose a model.");
    }
    if offered.is_none() && !looked.models.is_empty() {
        bail!("{} has no model {model}.", own.host());
    }
    let known = offered.and_then(|m| m.context);
    own.context = match (known, context) {
        (Some(k), Some(c)) => k.min(c),
        (Some(c), None) | (None, Some(c)) => c,
        (None, None) => bail!("This server doesn't say how much the model reads at once. Give it in tokens."),
    };
    if own.context < LEAST_CONTEXT {
        bail!("It reads {} tokens at once, and agents need at least {LEAST_CONTEXT}. Start the server with more (--max-model-len for vLLM, -c for llama.cpp).", own.context);
    }
    if own.name().chars().count() > 200 {
        bail!("The model's name is too long.");
    }
    check(&own).await?;
    let mut list = all();
    list.retain(|s| s.name() != own.name());
    let name = own.name();
    list.push(own);
    save(&list)?;
    Ok(Some(name))
}

/// Streaming and with a tool: some servers have to be started for that.
async fn check(own: &ModelServer) -> Result<()> {
    let ask = json!({
        "model": own.model, "stream": true, "messages": [{"role": "user", "content": "Say hi."}],
        "tools": [{"type": "function", "function": {"name": "say", "description": "Says something", "parameters": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}}}],
    });
    // The first request may load the model.
    let sent = with_key(http().post(format!("{}/chat/completions", own.url)), &own.key).json(&ask).timeout(Duration::from_secs(300)).send().await;
    let mut got = sent.map_err(|e| unreachable(&own.url, &e))?;
    let status = got.status();
    if matches!(status.as_u16(), 401 | 403) {
        return Err(refused(&own.key));
    }
    if !status.is_success() {
        bail!("The model refused a test request with a tool, which agents need: {}", reason(&got.text().await.unwrap_or_default()));
    }
    let mut text = Vec::new();
    while let Some(piece) = got.chunk().await.map_err(|e| unreachable(&own.url, &e))? {
        text.extend_from_slice(&piece);
        let said = String::from_utf8_lossy(&text);
        if let Some(e) = said.rfind('\n').and_then(|n| error_in(&said[..n])) {
            bail!("The model failed a test request: {e}");
        }
        if said.contains("\"choices\"") && said.ends_with('\n') {
            return Ok(());
        }
    }
    bail!("The model answered a test request with nothing.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_as_it_may_be_typed() {
        for (typed, is) in [("localhost:8000", "http://localhost:8000"), (" http://10.0.0.4:8000/v1/ ", "http://10.0.0.4:8000/v1"), ("https://x.example.com/v1/chat/completions", "https://x.example.com/v1")] {
            assert_eq!(address(typed).unwrap(), is);
        }
        for bad in ["", "ftp://x", "http://", "http://me:key@host/v1", "http://h/v1?key=1"] {
            assert!(address(bad).is_err(), "{bad}");
        }
        assert!(is_same("http://localhost:1234/v1", "http://127.0.0.1:1234") && !is_same("http://localhost:1235", "http://127.0.0.1:1234"));
        let s = ModelServer { url: "http://localhost:8000/v1".into(), model: "org/m".into(), key: "k".into(), context: 1 };
        assert_eq!(s.name(), "org/m (localhost:8000)");
    }
}
