//! What the app needs from this computer: macOS's permissions, Chrome and the
//! security tools. Commands an agent runs count as the app's own to macOS, so
//! what is refused here fails there. Folders macOS guards are not asked for here:
//! agents work in their own, and macOS asks when a task names one of those.

use serde::Serialize;

/// `Ask`: nobody was asked yet, as far as can be told without asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    On,
    Off,
    Ask,
}

#[derive(Debug, Serialize)]
pub struct Need {
    id: &'static str,
    state: State,
}

/// This build of the app. macOS ties what was granted to an app signed without
/// a certificate to that one build: after an update it has to ask again.
#[cfg(target_os = "macos")]
fn build() -> String {
    let changed = std::env::current_exe().and_then(|p| p.metadata()).and_then(|m| m.modified()).ok();
    let secs = changed.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    format!("{} {secs}", env!("CARGO_PKG_VERSION"))
}

fn installed(yes: bool) -> State {
    if yes { State::On } else { State::Ask }
}

/// Never makes macOS ask: what can't be looked up without that is looked up
/// only once the person had it asked.
pub async fn check() -> Vec<Need> {
    let mut needs = Vec::new();
    #[cfg(target_os = "macos")]
    {
        let network = if crate::session::was_asked("network", &build()) { blocking(mac::network).await } else { State::Ask };
        needs.push(Need { id: "network", state: network });
        needs.push(Need { id: "notifications", state: mac::notifications().await });
    }
    needs.push(Need { id: "chrome", state: installed(crate::browsers::chrome().is_some()) });
    needs.push(Need { id: "tools", state: installed(strobes_core::pack::find_pack().is_some()) });
    needs
}

/// Have macOS ask, or install what is missing. Ends when it is answered.
pub async fn ask(id: &str) -> Result<(), String> {
    match id {
        "tools" => {
            // Asked for twice, it is still one download.
            static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let _one = ONE.lock().await;
            if strobes_core::pack::find_pack().is_some() {
                return Ok(());
            }
            strobes_core::pack::install(None).await.map(|_| ()).map_err(|e| format!("{e:#}"))
        }
        #[cfg(target_os = "macos")]
        "network" => {
            crate::session::set_asked(id, &build());
            blocking(mac::network).await;
            Ok(())
        }
        #[cfg(target_os = "macos")]
        "notifications" => {
            mac::ask_notifications().await;
            Ok(())
        }
        _ => Err("There is nothing to ask for that.".into()),
    }
}

/// Where the person changes it.
pub fn page(id: &str) -> Option<&'static str> {
    if id == "chrome" {
        return Some("https://www.google.com/chrome/");
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    Some(match id {
        "network" => "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork",
        "notifications" => "x-apple.systempreferences:com.apple.Notifications-Settings.extension?id=co.strobes.agents.desktop",
        _ => return None,
    })
}

#[cfg(target_os = "macos")]
async fn blocking(look: fn() -> State) -> State {
    // Waits for as long as macOS's question is open.
    tokio::task::spawn_blocking(look).await.unwrap_or(State::Off)
}

#[cfg(target_os = "macos")]
pub mod mac {
    use super::State;
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotificationRequest, UNNotificationSettings, UNUserNotificationCenter,
    };
    use std::ptr::NonNull;
    use std::sync::Mutex;

    /// Asks the local network which services it has: the smallest thing macOS
    /// guards. It says "no route to host" when that is not allowed.
    pub fn network() -> State {
        const QUESTION: &[u8] = b"\0\0\0\0\0\x01\0\0\0\0\0\0\x09_services\x07_dns-sd\x04_udp\x05local\0\0\x0c\0\x01";
        let sent = std::net::UdpSocket::bind("0.0.0.0:0").and_then(|s| s.send_to(QUESTION, "224.0.0.251:5353"));
        match sent {
            Err(e) if e.kind() == std::io::ErrorKind::HostUnreachable => State::Off,
            _ => State::On,
        }
    }

    /// Outside an app bundle (tests, `cargo run`) asking for it ends the process.
    fn center() -> Option<objc2::rc::Retained<UNUserNotificationCenter>> {
        let bundle = NSBundle::mainBundle();
        let is_app = bundle.bundleIdentifier().is_some() && bundle.bundlePath().to_string().ends_with(".app");
        is_app.then(UNUserNotificationCenter::currentNotificationCenter)
    }

    pub async fn notifications() -> State {
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let Some(center) = center() else { return State::Off };
            let tx = Mutex::new(Some(tx));
            center.getNotificationSettingsWithCompletionHandler(&RcBlock::new(move |s: NonNull<UNNotificationSettings>| {
                let state = match unsafe { s.as_ref() }.authorizationStatus() {
                    UNAuthorizationStatus::NotDetermined => State::Ask,
                    UNAuthorizationStatus::Denied => State::Off,
                    _ => State::On,
                };
                if let Some(tx) = tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(state);
                }
            }));
        }
        rx.await.unwrap_or(State::Off)
    }

    pub async fn ask_notifications() {
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let Some(center) = center() else { return };
            let tx = Mutex::new(Some(tx));
            let wants = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound | UNAuthorizationOptions::Badge;
            center.requestAuthorizationWithOptions_completionHandler(wants, &RcBlock::new(move |_: Bool, _: *mut NSError| {
                if let Some(tx) = tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(());
                }
            }));
        }
        let _ = rx.await;
    }

    /// Asks first when nobody did: macOS drops what comes before that.
    pub async fn notify(title: String, body: String) {
        ask_notifications().await;
        let Some(center) = center() else { return };
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&title));
        content.setBody(&NSString::from_str(&body));
        let id = NSString::from_str(&uuid::Uuid::new_v4().to_string());
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &content, None);
        center.addNotificationRequest_withCompletionHandler(&request, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_pages_open() {
        assert!(page("chrome").unwrap().starts_with("https://"));
        assert_eq!(page("network").is_some(), cfg!(target_os = "macos"));
        for other in ["disk", "https://evil.test"] {
            assert_eq!(page(other), None);
        }
    }
}
