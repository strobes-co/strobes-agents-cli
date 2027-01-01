//! The HTTP history of a workspace on this computer: one line of JSON for each
//! request, in the file agents' own tools (strobes_pt) write. What the app adds
//! to it, from the proxy and from browsers the person drives, reaches the
//! workspace's shared table the same way theirs does: with an agent's next code.

use crate::backend::{uuid, Res};
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use strobes_core::config;

/// As strobes_pt cuts them, or one long answer would crowd out an agent's output.
pub const MOST_BODY: usize = 2000;
const MOST_FIELD: usize = 8000;
/// How much of the file one page looks through.
const CHUNK: u64 = 4 << 20;

fn file(workspace_id: &str) -> Res<PathBuf> {
    Ok(config::config_dir().join("homes").join(uuid(workspace_id)?).join(".strobes").join("evidence").join("http_history.jsonl"))
}

#[derive(Default, Clone)]
pub struct Exchange {
    pub method: String,
    pub url: String,
    /// Which browser, or "proxy".
    pub from: String,
    pub status: u16,
    pub ms: u64,
    pub request_headers: Vec<(String, String)>,
    pub request_body: String,
    pub response_headers: Vec<(String, String)>,
    pub response_body: String,
}

/// Characters, not bytes: half a letter would break the line.
fn cut(s: &str, most: usize) -> String {
    s.chars().take(most).collect()
}

/// Repeated ones, like Set-Cookie, in one: the table has an object.
fn object(headers: &[(String, String)]) -> String {
    let mut all = serde_json::Map::new();
    for (name, value) in headers {
        match all.get_mut(name) {
            Some(Value::String(s)) => {
                s.push_str(", ");
                s.push_str(value);
            }
            _ => {
                all.insert(name.clone(), json!(value));
            }
        }
    }
    let mut text = Value::Object(all.clone()).to_string();
    // Whole JSON or nothing: the longest go first.
    while text.len() > MOST_FIELD {
        let Some(longest) = all.iter().max_by_key(|(_, v)| v.as_str().map_or(0, str::len)).map(|(k, _)| k.clone()) else { break };
        all.remove(&longest);
        text = Value::Object(all.clone()).to_string();
    }
    text
}

/// Without the port everyone means anyway.
fn plain(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(u) => u.to_string(),
        Err(_) => url.to_string(),
    }
}

fn now() -> String {
    time::OffsetDateTime::now_utc().format(&time::macros::format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]Z")).unwrap_or_default()
}

pub fn record(workspace_id: &str, e: &Exchange) -> Res<()> {
    let row = json!({
        "method": e.method, "url": cut(&plain(&e.url), MOST_FIELD), "profile": e.from, "status_code": e.status, "response_time_ms": e.ms,
        "request_headers": object(&e.request_headers), "request_body": cut(&e.request_body, MOST_FIELD),
        "response_headers": object(&e.response_headers), "body_preview": cut(&e.response_body, MOST_BODY), "timestamp": now(),
    });
    let path = file(workspace_id)?;
    std::fs::create_dir_all(path.parent().unwrap_or(&path)).map_err(|e| e.to_string())?;
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    // It holds people's sessions.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    // One write, so a line of an agent's tool never lands inside it.
    options.open(path).and_then(|mut f| f.write_all(format!("{row}\n").as_bytes())).map_err(|e| e.to_string())
}

/// What a page or program loads around what it does; Burp leaves these out too.
pub fn is_noise(content_type: &str) -> bool {
    let kind = content_type.to_lowercase();
    ["image/", "font/", "text/css", "audio/", "video/", "application/font", "application/x-font"].iter().any(|k| kind.starts_with(k))
}

/// The newest rows before a place in the file, or those after one. Each has the
/// place it starts at as its id. `start` and `end` are where to go on.
pub fn page(workspace_id: &str, before: Option<u64>, after: Option<u64>, limit: usize) -> Res<Value> {
    let none = json!({"rows": [], "start": 0, "end": 0});
    let Ok(mut f) = std::fs::File::open(file(workspace_id)?) else { return Ok(none) };
    let size = f.metadata().map_err(|e| e.to_string())?.len();
    // Emptied or replaced since: what the page knew is no longer in it.
    let after = after.filter(|a| *a <= size);
    let to = if after.is_some() { size } else { before.unwrap_or(size).min(size) };
    let from = after.unwrap_or_else(|| to.saturating_sub(CHUNK)).max(to.saturating_sub(CHUNK));
    f.seek(SeekFrom::Start(from)).map_err(|e| e.to_string())?;
    let mut bytes = vec![0u8; (to - from) as usize];
    f.read_exact(&mut bytes).map_err(|e| e.to_string())?;

    let mut lines: Vec<(u64, &[u8])> = Vec::new();
    let mut at = 0;
    // From the middle of a line, unless it is where one is known to begin.
    if from > 0 && after != Some(from) {
        at = bytes.iter().position(|b| *b == b'\n').map_or(bytes.len(), |n| n + 1);
    }
    let first = at;
    while let Some(n) = bytes[at..].iter().position(|b| *b == b'\n') {
        lines.push((from + at as u64, &bytes[at..at + n]));
        at += n + 1;
    }
    // One still being written is for the next time.
    let end = from + at as u64;
    let skip = if after.is_some() { 0 } else { lines.len().saturating_sub(limit) };
    let start = lines.get(skip).map_or(from + first as u64, |l| l.0);
    let rows: Vec<Value> = lines[skip..]
        .iter()
        .rev()
        .filter_map(|(id, line)| {
            let data: Value = serde_json::from_slice(line).ok().filter(Value::is_object)?;
            let created = data["timestamp"].clone();
            Some(json!({"id": format!("here-{id}"), "data": data, "createdAt": created}))
        })
        .collect();
    Ok(json!({"rows": rows, "start": start, "end": end}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_headers_stay_json() {
        let text = object(&[("A".into(), "x".repeat(9000)), ("B".into(), "y".into())]);
        assert_eq!(text, r#"{"B":"y"}"#);
    }
}
