//! Strobes desktop: the agents CLI with a window.
//!
//! Everything that matters — sign-in, API calls, streaming, running an agent's
//! commands — is `strobes_core`, the same code as the terminal client. The page
//! only gets the commands below: it never sees an API key, and can't make a
//! request of its own.

pub mod adb;
pub mod android;
pub mod backend;
pub mod browsers;
pub mod chats;
pub mod follow;
pub mod handoff;
pub mod history;
pub mod library;
pub mod mcps;
pub mod notify;
pub mod proxy;
pub mod recorder;
pub mod session;
pub mod setup;
pub mod updates;
pub mod watcher;

use backend::{Backend, Job, Login, Res, SessionInfo};
use chats::{ChatEvent, Notice, Sink};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

type App<'a> = State<'a, Arc<Backend>>;

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ChatMessage<'a> {
    thread_id: &'a str,
    #[serde(flatten)]
    event: ChatEvent,
}

/// Events to the page, and system notifications while the window is not in front.
struct Window(AppHandle);

/// The task on screen, and one to open because its notification was clicked.
#[derive(Default)]
struct Attention {
    on_screen: Mutex<Option<String>>,
    to_open: Mutex<Option<notify::Place>>,
}

impl Sink for Window {
    fn event(&self, thread_id: &str, event: ChatEvent) {
        let _ = self.0.emit("chat", ChatMessage { thread_id, event });
    }

    fn notice(&self, workspace_id: &str, thread_id: &str, title: &str, notice: Notice) {
        let focused = self.0.get_webview_window("main").and_then(|w| w.is_focused().ok()).unwrap_or(false);
        let is_seen = self.0.state::<Attention>().on_screen.lock().unwrap_or_else(|e| e.into_inner()).as_deref() == Some(thread_id);
        // What needs the person is also said when they look at something else here.
        if focused && (is_seen || matches!(notice, Notice::Finished(_))) {
            return;
        }
        let has_sound = matches!(notice, Notice::NeedsYou { .. });
        let (head, body, approval_id) = match notice {
            Notice::NeedsYou { what, approval_id } => ("Strobes needs you", format!("{title}\n{what}"), approval_id),
            Notice::Finished(s) if s == "completed" => ("Task finished", title.to_string(), None),
            Notice::Finished(s) => ("Task stopped", format!("{title}\n{s}"), None),
        };
        let place = notify::Place { org_id: self.0.state::<Arc<Backend>>().org_id(), workspace_id: workspace_id.into(), thread_id: thread_id.into(), approval_id };
        notify::send(notify::Note { title: head.into(), body: body.trim().into(), place: Some(place), has_sound });
    }
}

/// A notification was clicked, or decided on.
fn follow(app: &AppHandle, place: notify::Place, said: notify::Said) {
    let backend = app.state::<Arc<Backend>>().inner().clone();
    let is_here = backend.org_id() == place.org_id;
    let approval_id = match (said, &place.approval_id) {
        (notify::Said::Approve | notify::Said::Reject, Some(id)) if is_here => id.clone(),
        _ => {
            show(app);
            // One of another organization only brings the window.
            if is_here {
                *app.state::<Attention>().to_open.lock().unwrap_or_else(|e| e.into_inner()) = Some(place);
                let _ = app.emit("open-task", ());
            }
            return;
        }
    };
    tauri::async_runtime::spawn(async move {
        if let Err(why) = backend.decide_approval(&place.workspace_id, &place.thread_id, &approval_id, said == notify::Said::Approve).await {
            let title = if said == notify::Said::Approve { "It wasn’t approved" } else { "It wasn’t rejected" };
            let place = notify::Place { approval_id: None, ..place };
            notify::send(notify::Note { title: title.into(), body: why, place: Some(place), has_sound: true });
        }
    });
}

/// Which task the page shows; none on its other pages.
#[tauri::command]
fn task_on_screen(attention: State<'_, Attention>, thread_id: Option<String>) {
    *attention.on_screen.lock().unwrap_or_else(|e| e.into_inner()) = thread_id;
}

/// Once: the task a notification asked for, maybe before the page was there.
#[tauri::command]
fn task_to_open(attention: State<'_, Attention>) -> Option<notify::Place> {
    attention.to_open.lock().unwrap_or_else(|e| e.into_inner()).take()
}

#[tauri::command]
fn session(app: App<'_>) -> SessionInfo {
    app.session()
}

#[tauri::command]
fn use_profile(app: App<'_>, name: String) -> Res<SessionInfo> {
    let session = app.use_profile(&name)?;
    // The phone goes with the person, to the organization they are in now.
    tauri::async_runtime::spawn(android::connect_agents(app.client()));
    Ok(session)
}

#[tauri::command]
async fn login_start(app: App<'_>, handle: AppHandle, url: String) -> Res<Login> {
    let login = app.login_start(&url).await?;
    open_url(&handle, &login.link)?;
    Ok(login)
}

#[tauri::command]
async fn login_poll(app: App<'_>) -> Res<Option<SessionInfo>> {
    app.login_poll().await
}

#[tauri::command]
fn login_cancel(app: App<'_>) {
    app.login_cancel()
}

#[tauri::command]
async fn login_key(app: App<'_>, url: String, org_id: String, key: String) -> Res<SessionInfo> {
    app.login_key(&url, &org_id, &key).await
}

#[tauri::command]
fn sign_out(app: App<'_>) -> Res<SessionInfo> {
    app.sign_out()
}

#[tauri::command]
fn set_ask_approvals(app: App<'_>, ask: bool) -> Res<SessionInfo> {
    app.set_ask_approvals(ask)
}

#[tauri::command]
async fn workspaces(app: App<'_>) -> Res<Value> {
    app.workspaces().await
}

#[tauri::command]
async fn create_workspace(app: App<'_>, name: String) -> Res<String> {
    app.create_workspace(&name).await
}

#[tauri::command]
fn opened_workspace(app: App<'_>, workspace_id: String) {
    app.opened_workspace(&workspace_id)
}

/// Lists the page reads: `what` is one of the names in `Backend::list`.
#[tauri::command]
async fn list(app: App<'_>, what: String, workspace_id: Option<String>) -> Res<Value> {
    app.list(&what, workspace_id.as_deref()).await
}

#[tauri::command]
async fn thread_events(app: App<'_>, thread_id: String, after_seq: i64) -> Res<Vec<Value>> {
    app.thread_events(&thread_id, after_seq).await
}

#[tauri::command]
async fn start_task(
    app: App<'_>,
    workspace_id: String,
    text: String,
    model: Option<i64>,
    effort: Option<String>,
) -> Res<String> {
    app.start_task(&workspace_id, &text, model, effort).await
}

#[tauri::command]
async fn send_message(
    app: App<'_>,
    workspace_id: String,
    thread_id: String,
    title: String,
    text: String,
    model: Option<i64>,
    effort: Option<String>,
) -> Res<()> {
    app.send_message(&workspace_id, &thread_id, &title, &text, model, effort).await
}

#[tauri::command]
async fn run_here(app: App<'_>, workspace_id: String, thread_id: String, title: String) -> Res<()> {
    app.run_here(&workspace_id, &thread_id, &title).await
}

#[tauri::command]
fn attached(app: App<'_>) -> Vec<String> {
    app.chats.attached()
}

/// In a terminal on this computer, rather than on another one.
#[tauri::command]
fn runs_beside(thread_id: String) -> bool {
    strobes_core::pulse::runs_beside(&thread_id)
}

#[tauri::command]
async fn stop_task(app: App<'_>, workspace_id: String, thread_id: String) -> Res<()> {
    app.stop_task(&workspace_id, &thread_id).await
}

#[tauri::command]
async fn decide_approval(app: App<'_>, workspace_id: String, thread_id: String, approval_id: String, approve: bool) -> Res<()> {
    app.decide_approval(&workspace_id, &thread_id, &approval_id, approve).await
}

#[tauri::command]
async fn answer(app: App<'_>, thread_id: String, interrupt_id: String, response: Value) -> Res<()> {
    app.answer(&thread_id, &interrupt_id, response).await
}

#[tauri::command]
async fn workflow_action(app: App<'_>, workspace_id: String, action: String) -> Res<()> {
    app.workflow_action(&workspace_id, &action).await
}

#[tauri::command]
fn jobs(app: App<'_>) -> Vec<Job> {
    app.jobs()
}

#[tauri::command]
fn job_output(app: App<'_>, id: u32) -> Vec<String> {
    app.chats.job_output(id)
}

#[tauri::command]
fn job_script(app: App<'_>, id: u32) -> Option<chats::Script> {
    app.chats.job_script(id)
}

#[tauri::command]
fn job_stop(id: u32) -> bool {
    strobes_core::jobs::kill(id)
}

fn open_url(handle: &AppHandle, url: &str) -> Res<()> {
    use tauri_plugin_opener::OpenerExt;
    let url = backend::web_url(url)?;
    handle.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

/// Links in what an agent wrote open in the browser, never in this window.
#[tauri::command]
fn open_link(handle: AppHandle, url: String) -> Res<()> {
    open_url(&handle, &url)
}

#[tauri::command]
async fn assets(app: App<'_>, workspace_id: String) -> Res<Vec<Value>> {
    app.assets(&workspace_id).await
}

#[tauri::command]
async fn finding_evidence(app: App<'_>, finding_id: i64) -> Res<Value> {
    app.finding_evidence(finding_id).await
}

/// The records behind evidence ids an agent cites.
#[tauri::command]
async fn evidence(app: App<'_>, workspace_id: String, refs: Vec<String>) -> Res<Value> {
    app.evidence(&workspace_id, &refs).await
}

/// The same task in the web console.
#[tauri::command]
fn open_task_on_web(app: App<'_>, handle: AppHandle, thread_id: String) -> Res<()> {
    open_url(&handle, &app.task_url(&thread_id)?)
}

/// A run the server paused goes on from where it stopped.
#[tauri::command]
async fn resume_run(app: App<'_>, run_id: String) -> Res<()> {
    app.resume_run(&run_id).await
}

#[tauri::command]
fn open_folder(handle: AppHandle, workspace_id: String) -> Res<()> {
    use tauri_plugin_opener::OpenerExt;
    let dir = backend::workspace_folder(&workspace_id)?;
    handle.opener().open_path(dir.display().to_string(), None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_updates_itself(app: App<'_>, on: bool) -> SessionInfo {
    session::set_updates_itself(on);
    app.session()
}

#[tauri::command]
fn update_state(handle: AppHandle) -> updates::State {
    updates::state(&handle)
}

#[tauri::command]
async fn update_look(handle: AppHandle) -> updates::State {
    updates::look(&handle, true).await
}

/// False when something runs here that this would end, unless that is meant.
#[tauri::command]
async fn update_restart(app: App<'_>, handle: AppHandle, is_sure: bool) -> Res<bool> {
    if app.is_busy() && !is_sure {
        return Ok(false);
    }
    updates::restart(handle).await.map(|()| true)
}

#[tauri::command]
fn set_hide_browser(app: App<'_>, hide: bool) -> SessionInfo {
    session::set_hide_browser(hide);
    app.session()
}

#[tauri::command]
async fn stop_all(app: App<'_>, workspace_id: String) -> Res<()> {
    app.stop_all(&workspace_id).await
}

#[tauri::command]
async fn files(app: App<'_>, workspace_id: String, folder: String) -> Res<Value> {
    app.files(&workspace_id, &folder).await
}

#[tauri::command]
async fn read_file(app: App<'_>, workspace_id: String, path: String) -> Res<Option<String>> {
    app.read_file(&workspace_id, &path).await
}

/// A picture as a data URL; None when it isn't one that can be shown.
#[tauri::command]
async fn read_picture(app: App<'_>, workspace_id: String, path: String) -> Res<Option<String>> {
    app.read_picture(&workspace_id, &path).await
}

/// Shows the file in the Finder. Never opens it: an agent, or a target, made it.
#[tauri::command]
async fn reveal_file(app: App<'_>, handle: AppHandle, workspace_id: String, path: String) -> Res<()> {
    use tauri_plugin_opener::OpenerExt;
    let saved = app.save_file(&workspace_id, &path).await?;
    handle.opener().reveal_item_in_dir(saved).map_err(|e| e.to_string())
}

/// `data` is base64.
#[tauri::command]
async fn upload(app: App<'_>, workspace_id: String, name: String, data: String, folder: Option<String>) -> Res<String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| "This file couldn't be read.")?;
    app.upload(&workspace_id, &name, bytes, folder.as_deref()).await
}

#[tauri::command]
async fn list_browsers(workspace_id: String) -> Res<Vec<browsers::BrowserInfo>> {
    Ok(browsers::list(&backend::uuid(&workspace_id)?).await)
}

/// The person opens one themselves, to sign in somewhere before an agent goes on.
#[tauri::command]
async fn browser_open(workspace_id: String, name: String) -> Res<String> {
    browsers::start(&backend::uuid(&workspace_id)?, name.trim()).await
}

/// Browsers used before and closed now: opened again, they are still signed in.
#[tauri::command]
async fn browser_saved(workspace_id: String) -> Res<Vec<String>> {
    Ok(browsers::saved(&backend::uuid(&workspace_id)?).await)
}

/// Browsers being shown, by the id the page made up for each.
#[derive(Default)]
struct Watching(std::sync::Mutex<std::collections::HashMap<String, tokio::sync::mpsc::UnboundedSender<browsers::Input>>>);

#[tauri::command]
async fn browser_watch(
    handle: tauri::AppHandle,
    watching: State<'_, Watching>,
    id: String,
    workspace_id: String,
    name: String,
    on_view: tauri::ipc::Channel<browsers::View>,
) -> Res<()> {
    let workspace_id = backend::uuid(&workspace_id)?;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    // Weak: the view ends when the page lets go of its end, file window or not.
    let files = tx.downgrade();
    watching.0.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
    let show = move |v| match v {
        browsers::View::Copied { text } => {
            let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(text));
            true
        }
        browsers::View::ChooseFiles { multiple } => {
            use tauri_plugin_dialog::DialogExt;
            let (files, window) = (files.clone(), handle.dialog().file().set_title("Choose what to give this website"));
            let give = move |chosen: Vec<tauri_plugin_dialog::FilePath>| {
                let paths = chosen.into_iter().filter_map(|f| f.into_path().ok()).collect();
                if let Some(tx) = files.upgrade() {
                    let _ = tx.send(browsers::Input::Files { paths });
                }
            };
            if multiple {
                window.pick_files(move |f| give(f.unwrap_or_default()));
            } else {
                window.pick_file(move |f| give(f.into_iter().collect()));
            }
            true
        }
        v => on_view.send(v).is_ok(),
    };
    tokio::spawn(async move { browsers::watch(&workspace_id, &name, rx, show).await });
    Ok(())
}

#[tauri::command]
fn browser_unwatch(watching: State<'_, Watching>, id: String) {
    // Dropping its end stops the video.
    watching.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
}

#[tauri::command]
fn browser_input(watching: State<'_, Watching>, id: String, input: browsers::Input) {
    let input = match input {
        browsers::Input::Paste => match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
            Ok(text) => browsers::Input::Text { text },
            Err(_) => return,
        },
        other => other,
    };
    if let Some(tx) = watching.0.lock().unwrap_or_else(|e| e.into_inner()).get(&id) {
        let _ = tx.send(input);
    }
}

#[tauri::command]
async fn browser_show(workspace_id: String, name: String) -> Res<()> {
    browsers::show(&backend::uuid(&workspace_id)?, &name).await
}

#[tauri::command]
async fn browser_close(workspace_id: String, name: String) -> Res<()> {
    browsers::close(&backend::uuid(&workspace_id)?, &name).await
}

/// What a message can start with: the server's commands and skills.
#[tauri::command]
async fn slash_commands(app: App<'_>) -> Res<Vec<Value>> {
    app.slash_commands().await
}

/// The history kept on this computer: the newest rows before a place, or those after one.
#[tauri::command]
fn history_page(workspace_id: String, before: Option<u64>, after: Option<u64>) -> Res<Value> {
    history::page(&workspace_id, before, after, 200)
}

#[tauri::command]
fn proxy_status() -> Option<proxy::Status> {
    proxy::status()
}

#[tauri::command]
async fn proxy_start(workspace_id: String, is_shared: bool) -> Res<proxy::Status> {
    proxy::start(&workspace_id, is_shared).await
}

#[tauri::command]
fn proxy_stop() {
    proxy::stop();
}

/// Saves the certificate a program needs to trust. Gives its path.
#[tauri::command]
fn proxy_certificate() -> Res<String> {
    proxy::save_certificate()
}

/// The models on this computer agents could run on.
#[tauri::command]
async fn local_models(app: App<'_>) -> Res<Vec<Value>> {
    app.local_models().await
}

/// Gives the id to pick it by.
#[tauri::command]
async fn use_local_model(app: App<'_>, name: String) -> Res<i64> {
    app.use_local_model(&name).await
}

#[tauri::command]
fn model_servers(app: App<'_>) -> Vec<Value> {
    app.model_servers()
}

#[tauri::command]
async fn look_at_model_server(app: App<'_>, url: String, key: String) -> Res<Value> {
    app.look_at_model_server(&url, &key).await
}

/// Gives the name to pick it by; none if its models are listed anyway.
#[tauri::command]
async fn add_model_server(app: App<'_>, url: String, key: String, model: String, context: Option<u64>) -> Res<Option<String>> {
    app.add_model_server(&url, &key, &model, context).await
}

#[tauri::command]
fn remove_model_server(app: App<'_>, name: String) -> Res<Vec<Value>> {
    app.remove_model_server(&name)
}

/// See `library::Ask` for what there is.
#[tauri::command]
async fn library(app: App<'_>, ask: library::Ask) -> Res<Value> {
    app.library(ask).await
}

/// Shows a file this app just saved.
#[tauri::command]
fn show_download(handle: AppHandle, path: String) -> Res<()> {
    use tauri_plugin_opener::OpenerExt;
    let path = std::path::PathBuf::from(path);
    let is_ours = dirs::download_dir().or_else(dirs::home_dir).is_some_and(|d| path.parent() == Some(d.as_path()));
    if !is_ours {
        return Err("That file isn't in Downloads.".into());
    }
    handle.opener().reveal_item_in_dir(path).map_err(|e| e.to_string())
}

#[tauri::command]
fn android_status() -> android::Status {
    android::status()
}

/// Downloads it, then starts it: people ask for a phone, not for a download.
#[tauri::command]
async fn android_get(app: App<'_>) -> Res<()> {
    android::get().await?;
    android::start(app.client()).await
}

#[tauri::command]
async fn android_start(app: App<'_>) -> Res<()> {
    android::start(app.client()).await
}

#[tauri::command]
fn android_cancel() {
    android::cancel();
}

#[tauri::command]
async fn android_stop() {
    android::stop().await;
}

#[tauri::command]
async fn android_reset() -> Res<()> {
    android::reset().await
}

#[tauri::command]
async fn android_remove() -> Res<()> {
    android::remove().await
}

/// Tries again to let agents use it.
#[tauri::command]
async fn android_connect(app: App<'_>) -> Res<()> {
    android::connect_agents(app.client()).await;
    Ok(())
}

/// The one screen being shown, by the id the page made up for it.
#[derive(Default)]
struct Phone(std::sync::Mutex<Option<(String, tokio::sync::mpsc::UnboundedSender<android::Input>)>>);

#[tauri::command]
async fn android_watch(phone: State<'_, Phone>, id: String, on_view: tauri::ipc::Channel<android::View>) -> Res<()> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    *phone.0.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, tx));
    tokio::spawn(android::watch(rx, move |v| on_view.send(v).is_ok()));
    Ok(())
}

#[tauri::command]
fn android_unwatch(phone: State<'_, Phone>, id: String) {
    let mut now = phone.0.lock().unwrap_or_else(|e| e.into_inner());
    if now.as_ref().is_some_and(|(shown, _)| *shown == id) {
        *now = None;
    }
}

#[tauri::command]
fn android_input(phone: State<'_, Phone>, input: android::Input) {
    let input = match input {
        android::Input::Paste => match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
            Ok(text) => android::Input::Text { text },
            Err(_) => return,
        },
        other => other,
    };
    if let Some((_, tx)) = phone.0.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.send(input);
    }
}

/// Lets the person pick an app to install. False when they cancel.
#[tauri::command]
async fn android_install(handle: AppHandle) -> Res<bool> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    handle.dialog().file().set_title("Choose an Android app").add_filter("Android apps", &["apk", "apks", "xapk", "apkm"]).pick_file(move |f| {
        let _ = tx.send(f);
    });
    let Some(file) = rx.await.ok().flatten().and_then(|f| f.into_path().ok()) else { return Ok(false) };
    android::install(&file).await?;
    Ok(true)
}

/// An app dropped on the screen: its bytes, with the file's name in a header.
#[tauri::command]
async fn android_install_dropped(request: tauri::ipc::Request<'_>) -> Res<()> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else { return Err("This file couldn't be read.".into()) };
    let kind = request.headers().get("kind").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !matches!(kind, "apk" | "apks" | "xapk" | "apkm") {
        return Err("Drop an .apk, .apks or .xapk file.".into());
    }
    let file = std::env::temp_dir().join(format!("strobes-{}.{kind}", uuid::Uuid::new_v4()));
    tokio::fs::write(&file, bytes).await.map_err(|e| e.to_string())?;
    let done = android::install(&file).await;
    let _ = tokio::fs::remove_file(&file).await;
    done
}

#[tauri::command]
fn mcp_list() -> Vec<mcps::ServerInfo> {
    mcps::list()
}

#[tauri::command]
async fn mcp_add(name: String, entry: Value) -> Res<Vec<mcps::ServerInfo>> {
    mcps::add(&name, entry)
}

#[tauri::command]
fn mcp_form(name: String) -> Res<mcps::Form> {
    mcps::form(&name)
}

#[tauri::command]
async fn mcp_change(name: String, entry: Value) -> Res<Vec<mcps::ServerInfo>> {
    mcps::change(&name, &entry)
}

#[tauri::command]
async fn mcp_add_json(json: String) -> Res<Vec<mcps::ServerInfo>> {
    mcps::add_json(&json)
}

#[tauri::command]
async fn mcp_remove(name: String) -> Res<Vec<mcps::ServerInfo>> {
    mcps::remove(&name)
}

#[tauri::command]
async fn mcp_enable(name: String, enabled: bool) -> Res<Vec<mcps::ServerInfo>> {
    mcps::enable(&name, enabled)
}

/// Opens the server's own sign-in page in the browser and waits for the person.
#[tauri::command]
async fn mcp_sign_in(handle: AppHandle, name: String) -> Res<Vec<mcps::ServerInfo>> {
    let done = mcps::sign_in(&name, |page| {
        let _ = open_url(&handle, page);
    })
    .await;
    if done.is_ok() {
        show(&handle);
    }
    done
}

#[tauri::command]
fn mcp_sign_in_cancel() {
    mcps::sign_in_cancel();
}

#[tauri::command]
fn mcp_sign_out(name: String) -> Res<Vec<mcps::ServerInfo>> {
    mcps::sign_out(&name)
}

/// Is this program on the computer? Asked before offering what runs on it.
#[tauri::command]
fn has_program(name: String) -> bool {
    matches!(name.as_str(), "uvx" | "npx" | "docker") && handoff::is_installed(&name)
}

#[tauri::command]
async fn mcp_restart() -> Vec<mcps::ServerInfo> {
    mcps::restart()
}

#[tauri::command]
fn mcp_importable() -> Vec<Value> {
    mcps::importable()
}

#[tauri::command]
async fn mcp_import(names: Vec<String>) -> Res<Vec<mcps::ServerInfo>> {
    mcps::import(&names)
}

#[tauri::command]
fn handoff_apps() -> Vec<handoff::App> {
    handoff::apps()
}

#[tauri::command]
async fn open_task_in(app: App<'_>, target: String, workspace_id: String, thread_id: String, title: String) -> Res<()> {
    app.open_task_in(&target, &workspace_id, &thread_id, &title).await
}

#[tauri::command]
async fn fix_finding_in(app: App<'_>, target: String, workspace_id: String, finding_id: i64) -> Res<()> {
    app.fix_finding_in(&target, &workspace_id, finding_id).await
}

#[tauri::command]
fn code_folder(workspace_id: String) -> Option<String> {
    session::repo(&workspace_id).map(|p| p.display().to_string())
}

/// Lets the person pick where the workspace's code is. None when they cancel.
#[tauri::command]
async fn choose_code_folder(handle: AppHandle, workspace_id: String) -> Res<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    let workspace_id = backend::uuid(&workspace_id)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    handle.dialog().file().set_title("Choose the folder with the code").pick_folder(move |f| {
        let _ = tx.send(f);
    });
    let Some(folder) = rx.await.ok().flatten().and_then(|f| f.into_path().ok()) else { return Ok(None) };
    session::set_repo(&workspace_id, folder.clone());
    Ok(Some(folder.display().to_string()))
}

/// How many tasks wait for the person, on the Dock icon.
#[tauri::command]
fn set_badge(window: tauri::WebviewWindow, count: i64) {
    let _ = window.set_badge_count((count > 0).then_some(count));
}

/// What the app needs from this computer, and whether it has it.
#[tauri::command]
async fn setup_check() -> Vec<setup::Need> {
    setup::check().await
}

#[tauri::command]
async fn setup_ask(id: String) -> Res<()> {
    setup::ask(&id).await
}

#[tauri::command]
fn setup_open(handle: AppHandle, id: String) -> Res<()> {
    use tauri_plugin_opener::OpenerExt;
    let page = setup::page(&id).ok_or("There is no page for that.")?;
    handle.opener().open_url(page, None::<&str>).map_err(|e| e.to_string())
}

/// Out of sight, with tasks going on. Said once, as the app looks closed.
#[cfg(target_os = "macos")]
fn put_away(window: tauri::Window) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        let body = "Your tasks go on. Click Strobes in the Dock to see them, or quit it there to stop them.";
        notify::send(notify::Note { title: "Strobes is still running".into(), body: body.into(), place: None, has_sound: false });
    });
    if !window.is_fullscreen().unwrap_or(false) {
        let _ = window.hide();
        return;
    }
    // Hidden in full screen, it leaves a black one behind.
    let _ = window.set_fullscreen(false);
    tauri::async_runtime::spawn(async move {
        for _ in 0..30 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if !window.is_fullscreen().unwrap_or(false) {
                break;
            }
        }
        // The way out is still being drawn.
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        let _ = window.hide();
    });
}

fn show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

pub fn run() {
    backend::prepare_process();
    strobes_core::config::keep_private();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            app.manage(Watching::default());
            app.manage(Phone::default());
            app.manage(updates::Updates::default());
            tauri::async_runtime::spawn(updates::watch(app.handle().clone()));
            let sink = Arc::new(Window(app.handle().clone()));
            let backend = Arc::new(Backend::new(sink.clone()));
            app.manage(backend.clone());
            app.manage(Attention::default());
            let handle = app.handle().clone();
            notify::listen(move |place, said| follow(&handle, place, said));
            tauri::async_runtime::spawn(follow::follow(backend.clone()));
            tauri::async_runtime::spawn(watcher::watch(backend.clone(), sink));
            tauri::async_runtime::spawn(recorder::watch_all());
            // Tasks started earlier may be on a model here.
            let own = backend.clone();
            tauri::async_runtime::spawn(async move { own.serve_models().map(drop) });
            android::offer_to_agents(move || backend.client());
            // The user's MCP servers, offered to the agent as in the terminal.
            tauri::async_runtime::spawn(async { strobes_core::mcp::start_all() });
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window leaves tasks running, Quit ends them. With nothing
            // running there is nothing to stay for.
            #[cfg(target_os = "macos")]
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if window.state::<Arc<Backend>>().is_busy() {
                    put_away(window.clone());
                } else {
                    window.app_handle().exit(0);
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (window, event);
        })
        .invoke_handler(tauri::generate_handler![
            session,
            use_profile,
            login_start,
            login_poll,
            login_cancel,
            login_key,
            sign_out,
            set_ask_approvals,
            workspaces,
            create_workspace,
            opened_workspace,
            list,
            thread_events,
            start_task,
            send_message,
            run_here,
            attached,
            runs_beside,
            stop_task,
            decide_approval,
            task_on_screen,
            task_to_open,
            answer,
            workflow_action,
            jobs,
            job_output,
            job_script,
            job_stop,
            open_link,
            open_folder,
            open_task_on_web,
            assets,
            finding_evidence,
            evidence,
            resume_run,
            set_hide_browser,
            set_updates_itself,
            update_state,
            update_look,
            update_restart,
            stop_all,
            files,
            read_file,
            read_picture,
            reveal_file,
            upload,
            list_browsers,
            browser_open,
            browser_saved,
            browser_watch,
            browser_unwatch,
            browser_input,
            browser_show,
            browser_close,
            library,
            local_models,
            use_local_model,
            model_servers,
            look_at_model_server,
            add_model_server,
            remove_model_server,
            history_page,
            proxy_status,
            proxy_start,
            proxy_stop,
            proxy_certificate,
            slash_commands,
            show_download,
            android_status,
            android_get,
            android_start,
            android_cancel,
            android_stop,
            android_reset,
            android_remove,
            android_connect,
            android_watch,
            android_unwatch,
            android_input,
            android_install,
            android_install_dropped,
            mcp_list,
            mcp_add,
            mcp_add_json,
            mcp_form,
            mcp_change,
            mcp_remove,
            mcp_enable,
            mcp_restart,
            mcp_sign_in,
            mcp_sign_in_cancel,
            mcp_sign_out,
            has_program,
            mcp_importable,
            mcp_import,
            handoff_apps,
            open_task_in,
            fix_finding_in,
            code_folder,
            choose_code_folder,
            set_badge,
            setup_check,
            setup_ask,
            setup_open
        ])
        .build(tauri::generate_context!())
        .expect("the app could not start")
        .run(|app, event| match event {
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => show(app),
            // Nothing an agent started here outlives the app.
            tauri::RunEvent::Exit => {
                // What follows can take seconds; a window that no longer answers looks stuck.
                app.webview_windows().values().for_each(|w| {
                    let _ = w.hide();
                });
                // First, so that no command that ends now is taken for a result.
                let backend = app.state::<Arc<Backend>>().inner().clone();
                if backend.has_workflow() {
                    // A timer can only be made inside the runtime.
                    let _ = tauri::async_runtime::block_on(async { tokio::time::timeout(std::time::Duration::from_secs(6), backend.leave()).await });
                }
                strobes_core::jobs::kill_all_and_wait();
                // Results on their way to the workspace still arrive.
                tauri::async_runtime::block_on(strobes_core::wsync::finish(std::time::Duration::from_secs(5)));
                app.state::<Arc<Backend>>().chats.detach_all();
                tauri::async_runtime::block_on(async { tokio::join!(browsers::close_started(), android::stop()) });
                std::thread::sleep(std::time::Duration::from_millis(200));
                updates::finish(app);
            }
            _ => {}
        });
}
