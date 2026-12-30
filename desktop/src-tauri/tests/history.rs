//! The file of a workspace's HTTP history, by itself: it needs a home of its own.

use serde_json::{json, Value};
use std::io::Write;
use strobes_desktop::history::{self, Exchange};

#[test]
fn written_and_read_in_pages() {
    let dir = std::env::temp_dir().join(format!("history-{}", uuid::Uuid::new_v4()));
    std::env::set_var("STROBES_AI_HOME", &dir);
    let ws = uuid::Uuid::new_v4().to_string();
    let file = dir.join("homes").join(&ws).join(".strobes/evidence/http_history.jsonl");
    assert_eq!(history::page(&ws, None, None, 10).unwrap()["rows"], json!([]));
    let put = |n: usize| {
        let headers = vec![("Set-Cookie".into(), "a=1".into()), ("Set-Cookie".into(), "b=2".into())];
        history::record(&ws, &Exchange { method: "GET".into(), url: format!("https://a.example/{n}"), from: "proxy".into(), status: 200, response_headers: headers, response_body: "é".repeat(3000), ..Default::default() }).unwrap();
    };
    (0..5).for_each(put);
    let urls = |p: &Value| p["rows"].as_array().unwrap().iter().map(|r| r["data"]["url"].as_str().unwrap().rsplit('/').next().unwrap().to_string()).collect::<String>();
    let newest = history::page(&ws, None, None, 2).unwrap();
    assert_eq!(urls(&newest), "43");
    assert_eq!(newest["rows"][0]["data"]["response_headers"], r#"{"Set-Cookie":"a=1, b=2"}"#);
    assert_eq!(newest["rows"][0]["data"]["body_preview"].as_str().unwrap().chars().count(), history::MOST_BODY);
    let older = history::page(&ws, newest["start"].as_u64(), None, 10).unwrap();
    assert_eq!((urls(&older).as_str(), older["start"].as_u64()), ("210", Some(0)));
    // Only what came since, and never half a line.
    let end = newest["end"].as_u64();
    assert_eq!(urls(&history::page(&ws, None, end, 10).unwrap()), "");
    put(5);
    std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(b"{\"url\":").unwrap();
    let fresh = history::page(&ws, None, end, 10).unwrap();
    assert_eq!(urls(&fresh), "5");
    std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(b"\"x/6\"}\n").unwrap();
    assert_eq!(urls(&history::page(&ws, None, fresh["end"].as_u64(), 10).unwrap()), "6");
    assert!(history::page("../../etc", None, None, 1).is_err());
    let _ = std::fs::remove_dir_all(dir);
}
