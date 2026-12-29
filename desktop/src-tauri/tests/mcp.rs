//! Adding, turning off and removing a real MCP server (a small one in Python).

use serde_json::json;
use std::time::Duration;
use strobes_desktop::mcps;

const SERVER: &str = r#"
import sys, json
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    r = {"initialize": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "t", "version": "1"}},
         "tools/list": {"tools": [{"name": "echo", "description": "Says it back", "inputSchema": {"type": "object"}}]},
         "tools/call": {"content": [{"type": "text", "text": "back: " + m.get("params", {}).get("arguments", {}).get("text", "")}]}}[m["method"]]
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#;

#[tokio::test]
async fn a_server_from_adding_to_removing() {
    let dir = std::env::temp_dir().join(format!("mcp-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("STROBES_AI_HOME", &dir);
    let py = dir.join("server.py");
    std::fs::write(&py, SERVER).unwrap();

    let entry = json!({"command": "python3", "args": [py.display().to_string()], "env": {"TOKEN": "s3cret"}});
    let added = mcps::add("echoer", entry.clone()).unwrap();
    assert_eq!((added.len(), added[0].secrets.clone()), (1, vec!["TOKEN".to_string()]));
    assert!(mcps::add("echoer", entry).is_err(), "the same name twice");
    assert!(mcps::add("bad name", json!({"command": "x"})).is_err());
    for _ in 0..100 {
        if mcps::list()[0].state != "starting" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let ready = &mcps::list()[0];
    assert_eq!((ready.state, ready.tools.len()), ("ready", 1), "{}", ready.error);
    assert!(!serde_json::to_string(ready).unwrap().contains("s3cret"));
    let said = strobes_core::mcp::call("mcp__echoer__echo", &json!({"text": "hi"})).await.unwrap();
    assert_eq!(said, "back: hi");

    let off = mcps::enable("echoer", false).unwrap();
    assert_eq!((off[0].state, off[0].tools.len()), ("off", 0));
    assert!(strobes_core::mcp::client_tools().is_empty());

    let two = mcps::add_json(r#"{"mcpServers": {"missing": {"command": "no-such-command-here"}}}"#).unwrap();
    assert_eq!(two.len(), 2);
    for _ in 0..100 {
        if mcps::list().iter().all(|s| s.state != "starting") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let missing = mcps::list().into_iter().find(|s| s.name == "missing").unwrap();
    assert_eq!(missing.state, "failed");
    assert!(!missing.error.is_empty());

    // Changed while the old one was still starting: the old one doesn't come back.
    mcps::remove("echoer").unwrap();
    let slow = format!("sleep 1; exec python3 '{}'", py.display());
    mcps::add("echoer", json!({"command": "sh", "args": ["-c", slow]})).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    mcps::remove("echoer").unwrap();
    mcps::add("echoer", json!({"command": "no-such-command-here"})).unwrap();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(mcps::list().into_iter().find(|s| s.name == "echoer").unwrap().state, "failed");

    // Why it can't be reached is shown, without the key in its address.
    mcps::add("keyed", json!({"url": "http://127.0.0.1:1/mcp?key=s3cret"})).unwrap();
    for _ in 0..100 {
        if mcps::list().iter().all(|s| s.state != "starting") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let keyed = mcps::list().into_iter().find(|s| s.name == "keyed").unwrap();
    assert_eq!(keyed.state, "failed");
    assert!(!keyed.error.is_empty() && !serde_json::to_string(&keyed).unwrap().contains("s3cret"), "{}", keyed.error);
    mcps::remove("keyed").unwrap();

    mcps::remove("echoer").unwrap();
    assert!(mcps::remove("missing").unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
