//! New versions of the app, from its releases on GitHub.
//!
//! One is fetched in the background and put in when the person quits, or restarts
//! for it: what runs here is never ended for an update. Only what was signed with
//! the key in tauri.conf.json is taken, and only as the version it was signed for
//! (`requireSignedVersion`), so that an old one can't be passed off as new.

use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use tauri::utils::{config::BundleType, platform::bundle_type};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Error, Update, UpdaterExt};

use crate::backend::Res;
use crate::session;

/// Not in the way of a start, when much else is asked for.
const FIRST: Duration = Duration::from_secs(20);
const EVERY: Duration = Duration::from_secs(4 * 3600);
const CHECK_LIMIT: Duration = Duration::from_secs(30);
const FETCH_LIMIT: Duration = Duration::from_secs(1800);

#[derive(Clone, Serialize, Default, PartialEq, Debug)]
#[serde(tag = "state", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum State {
    #[default]
    Idle,
    Checking,
    Fetching { version: String, percent: Option<u8> },
    /// Here. `by_itself`: also put in by quitting, as nobody has to allow it.
    Ready { version: String, by_itself: bool },
    Latest,
    Failed { message: String },
}

#[derive(Default)]
pub struct Updates {
    state: Mutex<State>,
    ready: Mutex<Option<(Update, Vec<u8>)>>,
    one: tokio::sync::Mutex<()>,
    /// Quitting for the update, to start again.
    restarts: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn state(app: &AppHandle) -> State {
    lock(&app.state::<Updates>().state).clone()
}

fn tell(app: &AppHandle, new: State) -> State {
    let was = std::mem::replace(&mut *lock(&app.state::<Updates>().state), new.clone());
    if was != new {
        let _ = app.emit("update", &new);
    }
    new
}

fn why(e: &Error) -> String {
    match e {
        Error::Reqwest(_) | Error::Network(_) => "GitHub couldn’t be reached.".into(),
        Error::ReleaseNotFound => "No release says which version is the latest.".into(),
        Error::TargetNotFound(_) | Error::TargetsNotFound(_) => "The new version has no installer for this computer.".into(),
        Error::Minisign(_) | Error::Base64(_) | Error::SignatureUtf8(_) => "The download isn’t signed by Strobes, so it wasn’t used.".into(),
        e => format!("The update didn’t work: {e}"),
    }
}

/// Looks for a new version and fetches it. `is_asked`: the person waits for what comes of it.
pub async fn look(app: &AppHandle, is_asked: bool) -> State {
    let updates = app.state::<Updates>();
    // Going on already; its news are told as they come.
    let Ok(_one) = updates.one.try_lock() else { return state(app) };
    let before = state(app);
    if is_asked {
        tell(app, State::Checking);
    }
    let found = async { app.updater_builder().timeout(CHECK_LIMIT).build()?.check().await }.await;
    let update = match found {
        Ok(Some(u)) => u,
        // One that is here stays, whatever a later look says.
        _ if matches!(before, State::Ready { .. }) => return tell(app, before),
        Ok(None) => return tell(app, if is_asked { State::Latest } else { State::Idle }),
        Err(e) if is_asked => return tell(app, State::Failed { message: why(&e) }),
        Err(_) => return tell(app, State::Idle),
    };
    if lock(&updates.ready).as_ref().is_some_and(|(u, _)| u.version == update.version) {
        return tell(app, before);
    }
    let version = update.version.clone();
    tell(app, State::Fetching { version: version.clone(), percent: None });
    let mut got = 0u64;
    let on_chunk = |n: usize, all: Option<u64>| {
        got += n as u64;
        let percent = all.filter(|a| *a > 0).map(|a| (got * 100 / a).min(100) as u8);
        tell(app, State::Fetching { version: version.clone(), percent });
    };
    // `download` checks the signature.
    let fetched = tokio::time::timeout(FETCH_LIMIT, update.download(on_chunk, || ())).await;
    match fetched {
        Ok(Ok(bytes)) => {
            *lock(&updates.ready) = Some((update, bytes));
            tell(app, State::Ready { version, by_itself: goes_in_quietly() })
        }
        _ if matches!(before, State::Ready { .. }) => tell(app, before),
        Ok(Err(e)) => tell(app, State::Failed { message: why(&e) }),
        Err(_) => tell(app, State::Failed { message: "The download took too long.".into() }),
    }
}

pub async fn watch(app: AppHandle) {
    // One built by hand isn't a release to be replaced.
    if cfg!(debug_assertions) || bundle_type().is_none() {
        return;
    }
    tokio::time::sleep(FIRST).await;
    loop {
        if session::updates_itself() {
            look(&app, false).await;
        }
        tokio::time::sleep(EVERY).await;
    }
}

/// Can it be put in without anybody being asked for a password?
fn goes_in_quietly() -> bool {
    let place = match bundle_type() {
        // Installed for this person only.
        Some(BundleType::Nsis) => return true,
        Some(BundleType::App) => std::env::current_exe().ok().and_then(|e| e.ancestors().nth(3).map(|p| p.to_path_buf())),
        Some(BundleType::AppImage) => std::env::var_os("APPIMAGE").map(Into::into),
        _ => None,
    };
    place.is_some_and(|p| is_ours(&p) && p.parent().is_some_and(is_ours))
}

/// May this person write there?
fn is_ours(_path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(path) = std::ffi::CString::new(_path.as_os_str().as_bytes()) else { return false };
        // SAFETY: a string that ends, and is only read.
        unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
    }
    #[cfg(not(unix))]
    false
}

/// Puts it in and starts again. What goes wrong is told while the app is still open.
pub async fn restart(app: AppHandle) -> Res<()> {
    let updates = app.state::<Updates>();
    if cfg!(windows) {
        // Its installer waits for the app to end, so it is begun last of all.
        if lock(&updates.ready).is_none() {
            return Err("There is no update to put in.".into());
        }
        updates.restarts.store(true, Ordering::SeqCst);
        app.exit(0);
        return Ok(());
    }
    let (update, bytes) = lock(&updates.ready).take().ok_or("There is no update to put in.")?;
    // A password may be asked for, which needs the window to go on.
    let done = tokio::task::spawn_blocking(move || (update.install(&bytes), update, bytes)).await.map_err(|e| e.to_string())?;
    if let (Err(e), update, bytes) = done {
        *lock(&updates.ready) = Some((update, bytes));
        return Err(why(&e));
    }
    app.request_restart();
    Ok(())
}

/// The very last thing of a quit: on Windows this ends the program.
pub fn finish(app: &AppHandle) {
    let updates = app.state::<Updates>();
    let is_restart = updates.restarts.load(Ordering::SeqCst);
    let Some((update, bytes)) = lock(&updates.ready).take() else { return };
    if !is_restart && !goes_in_quietly() {
        return;
    }
    if update.restart_after_install(is_restart).install(&bytes).is_err() && is_restart {
        // Better the old one than none.
        tauri::process::restart(&app.env());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_gets_plain_names() {
        let json = |s: State| serde_json::to_value(s).unwrap();
        assert_eq!(json(State::Ready { version: "1.2.3".into(), by_itself: true }), serde_json::json!({"state": "ready", "version": "1.2.3", "byItself": true}));
        assert_eq!(json(State::Idle), serde_json::json!({"state": "idle"}));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_of_somebody_else_needs_a_password() {
        assert!(is_ours(&std::env::temp_dir()));
        // Not for root, which some build machines are.
        if unsafe { libc::geteuid() } != 0 {
            assert!(!is_ours(std::path::Path::new("/usr/bin")));
        }
    }

    /// What the releases are checked with is in the app, and old ones can't pass for new.
    #[test]
    fn the_app_knows_its_key() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let updater = &conf["plugins"]["updater"];
        assert!(updater["pubkey"].as_str().unwrap().len() > 100);
        assert_eq!(updater["requireSignedVersion"], true);
        assert!(updater["endpoints"][0].as_str().unwrap().starts_with("https://github.com/strobes-co/"));
    }
}
