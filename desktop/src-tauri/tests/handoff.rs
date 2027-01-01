//! Opens a real terminal with a stand-in for Claude Code. Shows a window for a
//! moment, so it only runs when asked: `cargo test --test handoff -- --ignored`.
#![cfg(target_os = "macos")]

use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;
use strobes_desktop::handoff;

#[test]
#[ignore = "opens a terminal window"]
fn claude_code_opens_in_the_repository_with_the_finding() {
    let dir = std::env::temp_dir().join(format!("handoff test {}", uuid::Uuid::new_v4()));
    let (bin, repo, home) = (dir.join("bin"), dir.join("my repo"), dir.join("home"));
    for d in [&bin, &repo, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let record = dir.join("record");
    let stub = format!("#!/bin/sh\n{{ pwd; for a in \"$@\"; do echo \"arg: $a\"; done; }} > '{}.part'\nmv '{0}.part' '{0}'\nkill -HUP $PPID\n", record.display());
    let claude = bin.join("claude");
    std::fs::write(&claude, stub).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("STROBES_AI_HOME", &home);
    std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    assert!(handoff::apps().iter().any(|a| a.id == "claude"));

    let finding = json!({"id": 7, "title": "It's $(whoami) `id`", "severity_label": "High", "description": "D"});
    handoff::open_finding("claude", &repo, &finding).unwrap();
    for _ in 0..100 {
        if record.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let said = std::fs::read_to_string(&record).expect("the terminal never ran it");
    let report = home.join("handoffs/finding-7.md");
    assert!(said.lines().next().unwrap().ends_with("my repo"), "{said}");
    assert!(said.contains(&format!("arg: Read {}", report.display())) && said.contains("arg: --add-dir"), "{said}");
    // What the finding says never reaches the command line.
    assert!(!said.contains("whoami"), "{said}");
    assert!(std::fs::read_to_string(&report).unwrap().contains("$(whoami)"));
    let left = std::fs::read_dir(home.join("handoffs")).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "command")).count();
    assert_eq!(left, 0, "the script stayed behind");
    let _ = std::fs::remove_dir_all(&dir);
}
