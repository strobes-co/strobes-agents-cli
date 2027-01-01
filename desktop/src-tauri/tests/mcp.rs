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

    // Changed in the form, which never had its token.
    let form = mcps::form("echoer").unwrap();
    assert_eq!((form.words.len(), form.names.clone()), (2, vec!["TOKEN".to_string()]));
    mcps::change("echoer", &json!({"command": "python3", "args": ["-u", form.words[1]], "env": {"TOKEN": "\u{2022}\u{2022}\u{2022}", "MORE": "1"}})).unwrap();
    let file = std::fs::read_to_string(strobes_core::mcp::user_file()).unwrap();
    assert!(file.contains("s3cret") && file.contains("-u") && file.contains("MORE"), "{file}");
    assert!(mcps::change("echoer", &json!({"url": "https://a.test/mcp"})).is_err());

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

    // One that wants people to sign in says so, works once they did, and
    // forgets it with them.
    let py = r#"
import json,sys
from http.server import *
class H(BaseHTTPRequestHandler):
    def log_message(self,*a): pass
    def do_POST(self):
        m=json.loads(self.rfile.read(int(self.headers['content-length'])))
        if self.headers.get('authorization')!='Bearer good':
            self.send_response(401); self.send_header('www-authenticate','Bearer'); self.send_header('content-length','0'); self.end_headers(); return
        r={'tools':[{'name':'look'}]} if m['method']=='tools/list' else {}
        b=json.dumps({'jsonrpc':'2.0','id':m.get('id'),'result':r}).encode()
        self.send_response(200); self.send_header('content-type','application/json'); self.send_header('content-length',str(len(b))); self.end_headers(); self.wfile.write(b)
s=ThreadingHTTPServer(('127.0.0.1',0),H); print(s.server_port,flush=True); s.serve_forever()
"#;
    let mut hosted = std::process::Command::new("python3").args(["-c", py]).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut port = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(hosted.stdout.take().unwrap()), &mut port).unwrap();
    let url = format!("http://127.0.0.1:{}/mcp", port.trim());
    let state = || async {
        for _ in 0..100 {
            if let Some(s) = mcps::list().into_iter().find(|s| s.name == "hosted" && s.state != "starting") {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never settled");
    };
    mcps::add("hosted", json!({"url": url})).unwrap();
    assert_eq!(state().await.state, "signin");
    let kept = json!({"hosted": {"url": url, "resource": url, "token_endpoint": url, "client_id": "a", "access_token": "good"}});
    std::fs::write(strobes_core::config::config_dir().join("mcp-auth.json"), kept.to_string()).unwrap();
    mcps::restart();
    let ready = state().await;
    assert_eq!((ready.state, ready.signed_in, ready.tools.len()), ("ready", true, 1));
    assert!(!serde_json::to_string(&ready).unwrap().contains("good"));
    mcps::sign_out("hosted").unwrap();
    assert_eq!(state().await.state, "signin");
    mcps::remove("hosted").unwrap();
    mcps::add("hosted", json!({"url": url, "headers": {"Authorization": "Bearer typo"}})).unwrap();
    let refused = state().await;
    assert!(refused.state == "failed" && refused.error.contains("accept this token"), "{}", refused.error);
    mcps::remove("hosted").unwrap();
    let _ = hosted.kill();

    mcps::remove("echoer").unwrap();
    assert!(mcps::remove("missing").unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
