//! Requests through the proxy, as a browser or script sends them.

use serde_json::Value;
use strobes_desktop::{history, proxy};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Answers each request with the same, on a port of its own.
async fn server(answer: Vec<u8>) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let answer = answer.clone();
            tokio::spawn(async move {
                let mut asked = vec![0; 65536];
                let _ = s.read(&mut asked).await;
                let _ = s.write_all(&answer).await;
            });
        }
    });
    port
}

fn gzip(text: &str) -> Vec<u8> {
    use std::io::Write;
    let mut z = flate2::write::GzEncoder::new(Vec::new(), Default::default());
    z.write_all(text.as_bytes()).unwrap();
    z.finish().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn what_goes_through_is_written_down() {
    let dir = std::env::temp_dir().join(format!("proxy-test-{}", uuid::Uuid::new_v4()));
    std::env::set_var("STROBES_AI_HOME", &dir);
    let ws = uuid::Uuid::new_v4().to_string();
    assert_eq!(proxy::status(), None);
    proxy::start(&ws, false).await.unwrap();
    let port = serde_json::to_value(proxy::status()).unwrap()["address"].as_str().unwrap().rsplit(':').next().unwrap().to_string();
    let client = reqwest::Client::builder().proxy(reqwest::Proxy::all(format!("http://127.0.0.1:{port}")).unwrap()).build().unwrap();

    let body = gzip(r#"{"ok":true}"#);
    let mut answer = format!("HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
    answer.extend(&body);
    let api = server(answer).await;
    let said = client.post(format!("http://127.0.0.1:{api}/login?x=1")).header("Accept-Encoding", "gzip, br").body(r#"{"user":"a"}"#).send().await.unwrap();
    assert_eq!(said.status(), 201);
    // Untouched for the one who asked.
    assert_eq!(said.bytes().await.unwrap(), body);

    let picture = server(b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx".to_vec()).await;
    client.get(format!("http://127.0.0.1:{picture}/logo.png")).send().await.unwrap().bytes().await.unwrap();
    // Nobody there: said to the caller, and written down as well.
    let gone = client.get("http://127.0.0.1:1/").send().await.unwrap();
    assert_eq!(gone.status(), 502);
    let _ = gone.text().await;

    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let rows = history::page(&ws, None, None, 10).unwrap()["rows"].clone();
    let rows: Vec<&Value> = rows.as_array().unwrap().iter().map(|r| &r["data"]).collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    let login = rows[1];
    assert_eq!((login["method"].as_str(), login["status_code"].as_i64(), login["profile"].as_str()), (Some("POST"), Some(201), Some("proxy")));
    assert!(login["url"].as_str().unwrap().ends_with("/login?x=1"));
    assert_eq!((login["request_body"].as_str(), login["body_preview"].as_str()), (Some(r#"{"user":"a"}"#), Some(r#"{"ok":true}"#)));
    assert!(rows[0]["body_preview"].as_str().unwrap().starts_with("No answer:") && rows[0]["status_code"] == 0);

    // The key is for this user only, and the certificate stays the same.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.join("proxy/key.pem")).unwrap().permissions().mode() & 0o077, 0);
    }
    let first = std::fs::read(dir.join("proxy/certificate.pem")).unwrap();
    // Another workspace takes it over, on the same port.
    let other = uuid::Uuid::new_v4().to_string();
    proxy::start(&other, false).await.unwrap();
    assert_eq!(first, std::fs::read(dir.join("proxy/certificate.pem")).unwrap());
    let client = reqwest::Client::builder().proxy(reqwest::Proxy::all(format!("http://127.0.0.1:{port}")).unwrap()).build().unwrap();
    client.get(format!("http://127.0.0.1:{api}/there")).send().await.unwrap().bytes().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(history::page(&other, None, None, 10).unwrap()["rows"].as_array().unwrap().len(), 1);

    // A browser the person drives, without the proxy.
    if strobes_desktop::browsers::chrome().is_some() {
        let page = server(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: s=1\r\nConnection: close\r\n\r\n<img src=/logo.png><script>fetch('/api/me',{method:'POST',body:'hi'})</script>".to_vec()).await;
        let third = uuid::Uuid::new_v4().to_string();
        strobes_desktop::session::set_hide_browser(true);
        let name = strobes_desktop::browsers::start(&third, "default").await.unwrap();
        // Nobody looks at it: it is found by itself.
        tokio::spawn(strobes_desktop::recorder::watch_all());
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let ws = third.clone();
        let shown = tokio::spawn(async move { strobes_desktop::browsers::watch(&ws, &name, rx, |_| true).await });
        tx.send(strobes_desktop::browsers::Input::Go { url: format!("http://127.0.0.1:{page}/start") }).unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        let rows = history::page(&third, None, None, 20).unwrap()["rows"].clone();
        let seen: Vec<String> = rows.as_array().unwrap().iter().map(|r| format!("{} {} {}", r["data"]["method"].as_str().unwrap(), r["data"]["url"].as_str().unwrap().rsplit('/').next().unwrap(), r["data"]["status_code"])).collect();
        assert!(seen.contains(&"GET start 200".into()) && seen.contains(&"POST me 200".into()), "{seen:?}");
        assert!(!seen.iter().any(|s| s.contains("logo")), "{seen:?}");
        assert_eq!(seen.iter().filter(|s| s.contains("start")).count(), 1, "{seen:?}");
        let me = rows.as_array().unwrap().iter().find(|r| r["data"]["url"].as_str().unwrap().ends_with("/me")).unwrap();
        assert_eq!(me["data"]["request_body"], "hi");
        assert!(me["data"]["request_headers"].as_str().unwrap().contains("s=1"), "{me}");
        drop(tx);
        let _ = shown.await;
        strobes_desktop::browsers::close(&third, "default").await.unwrap();
    }

    if std::env::var_os("STROBES_TEST_NETWORK").is_some() {
        let ca = reqwest::Certificate::from_pem(&first).unwrap();
        let client = reqwest::Client::builder().proxy(reqwest::Proxy::all(format!("http://127.0.0.1:{port}")).unwrap()).add_root_certificate(ca).build().unwrap();
        assert!(client.get("https://example.com/secure").send().await.unwrap().text().await.unwrap().contains("Example"));
        // One nobody vouches for is let through, for the tester to judge.
        assert_eq!(client.get("https://self-signed.badssl.com/").send().await.unwrap().status(), 200);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let rows = history::page(&other, None, None, 10).unwrap();
        println!("{} {}", rows["rows"][0]["data"]["url"], rows["rows"][1]["data"]["url"]);
        assert!(rows["rows"][1]["data"]["body_preview"].as_str().unwrap().contains("Example"));
    }
    proxy::stop();
    assert_eq!(proxy::status(), None);
    let _ = std::fs::remove_dir_all(dir);
}
