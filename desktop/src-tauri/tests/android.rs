//! The real phone, from download to a second start. Needs a release of
//! strobes-android-sandbox served somewhere, and a computer that can run it:
//!
//!   STROBES_ANDROID_FROM=http://127.0.0.1:18888#<sha256 of manifest.json> \
//!   STROBES_TEST_APK=some.apk cargo test --test android -- --ignored --nocapture

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use strobes_desktop::android::{self, Agents, Input, Phase, State, View};

/// Pairs it with a real organization, from a profile of the terminal client.
/// Adds a test device there, and removes it again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs a phone and signs in"]
async fn agents_reach_it() {
    let Ok(name) = std::env::var("STROBES_TEST_PROFILE") else { return };
    let profile = strobes_core::config::Config::load().profile_for(&name);
    let dir = std::env::temp_dir().join(format!("android-test-{}", uuid::Uuid::new_v4()));
    std::env::set_var("STROBES_AI_HOME", &dir);
    let api = Arc::new(strobes_core::api::ApiClient::new(profile).unwrap());
    android::get().await.unwrap();

    // As an agent does it.
    let own = api.clone();
    android::offer_to_agents(move || Some(own.clone()));
    let began = Instant::now();
    let said = strobes_core::own_tools::call("android_start", &serde_json::json!({})).await.unwrap();
    println!("{said:?} in {:?}", began.elapsed());
    let said: serde_json::Value = serde_json::from_str(&said.unwrap()).unwrap();
    let id = said["device_id"].as_str().unwrap().to_string();

    // Off and on: it connects by itself, as the same device.
    android::stop().await;
    let began = Instant::now();
    let again = strobes_core::own_tools::call("android_start", &serde_json::json!({})).await.unwrap();
    if again.is_err() && std::env::var_os("STROBES_TEST_HOLD").is_some() {
        println!("{again:?}: {:?} in {dir:?}", android::status());
        tokio::time::sleep(Duration::from_secs(400)).await;
    }
    let again = again.unwrap();
    println!("again in {:?}", began.elapsed());
    assert!(again.contains(&id));

    // Cut off, as when the computer loses power: the bridge's proxy stays set.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let pid = std::fs::read_to_string(dir.join("android/phone/pid")).unwrap();
    let killed = if cfg!(windows) { std::process::Command::new("taskkill").args(["/F", "/PID", pid.trim()]).status() } else { std::process::Command::new("kill").args(["-9", pid.trim()]).status() };
    assert!(killed.unwrap().success());
    tokio::time::sleep(Duration::from_secs(3)).await;
    let began = Instant::now();
    let after = strobes_core::own_tools::call("android_start", &serde_json::json!({})).await.unwrap().unwrap();
    println!("again after a cut in {:?}", began.elapsed());
    assert!(after.contains(&id));

    if let Ok(seconds) = std::env::var("STROBES_TEST_HOLD") {
        println!("holding {id}");
        tokio::time::sleep(Duration::from_secs(seconds.parse().unwrap())).await;
    }
    let url = api.resolve_api_path(&format!("/cli/test-devices/{id}/")).unwrap();
    println!("device: {:?}", api.raw("GET", &url, None).await.unwrap());
    assert_eq!(api.raw("DELETE", &url, None).await.unwrap().0, 204);
    android::remove().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads and runs a phone"]
async fn a_phone_from_nothing() {
    let dir = std::env::temp_dir().join(format!("android-test-{}", uuid::Uuid::new_v4()));
    std::env::set_var("STROBES_AI_HOME", &dir);
    assert!(matches!(android::status().state, State::Missing { .. }), "{:?}", android::status());
    assert!(android::start(None).await.unwrap_err().contains("Set it up"));

    let began = Instant::now();
    android::get().await.unwrap();
    println!("got it in {:?}", began.elapsed());
    assert_eq!(android::status().state, State::Off);

    // Given up while starting: off again, and nothing left running.
    let starting = tokio::spawn(android::start(None));
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(matches!(android::status().state, State::Starting { is_first: true, .. }), "{:?}", android::status());
    android::stop().await;
    assert_eq!(starting.await.unwrap(), Err(String::new()));
    assert_eq!(android::status().state, State::Off);

    let began = Instant::now();
    android::start(None).await.unwrap();
    println!("started in {:?}", began.elapsed());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let State::On { agents, .. } = android::status().state else { panic!("{:?}", android::status()) };
    assert!(matches!(agents, Agents::Failed { ref why } if why.contains("Sign in")), "{agents:?}");

    // The screen comes, and changes when touched.
    let frames = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let seen = frames.clone();
    let watching = tokio::spawn(android::watch(rx, move |v| {
        if let View::Frame { data, width, height } = v {
            assert_eq!((width, height), (720, 1280));
            seen.lock().unwrap().push((Instant::now(), data));
        }
        true
    }));
    tokio::time::sleep(Duration::from_secs(4)).await;
    let before = frames.lock().unwrap().len();
    assert!(before > 0);
    // From the home screen up: the list of apps slides in.
    let touch = |phase, y| tx.send(Input::Touch { phase, x: 0.5, y }).unwrap();
    touch(Phase::Down, 0.8);
    for i in 0..12 {
        touch(Phase::Move, 0.8 - 0.05 * i as f64);
        tokio::time::sleep(Duration::from_millis(16)).await;
    }
    touch(Phase::Up, 0.2);
    tokio::time::sleep(Duration::from_secs(2)).await;
    {
        let f = frames.lock().unwrap();
        println!("{} pictures while swiping, {} KB each", f.len() - before, f.last().unwrap().1.len() * 3 / 4096);
        assert!(f.len() - before > 8);
    }
    drop(tx);
    tokio::time::timeout(Duration::from_secs(2), watching).await.expect("ends with the page's end").unwrap();

    if let Some(apk) = std::env::var_os("STROBES_TEST_APK") {
        let began = Instant::now();
        android::install(apk.as_ref()).await.unwrap();
        println!("installed in {:?}", began.elapsed());
    }
    let not_an_app = dir.join("not.apk");
    std::fs::write(&not_an_app, b"hello").unwrap();
    println!("not an app: {}", android::install(&not_an_app).await.unwrap_err());

    android::stop().await;
    let began = Instant::now();
    android::start(None).await.unwrap();
    println!("a second start in {:?}", began.elapsed());
    android::reset().await.unwrap();
    assert_eq!(android::status().state, State::Off);
    android::remove().await.unwrap();
    assert!(matches!(android::status().state, State::Missing { .. }));
    let _ = std::fs::remove_dir_all(dir);
}
