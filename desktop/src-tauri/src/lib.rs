//! Strobes desktop: the agents CLI with a window.
//!
//! Everything that matters — sign-in, API calls, streaming, running an agent's
//! commands — is `strobes_core`, the same code as the terminal client. The page
//! only gets the commands below: it never sees an API key, and can't make a
//! request of its own.

pub mod backend;
pub mod browsers;
pub mod chats;
pub mod handoff;
pub mod mcps;
pub mod session;
pub mod setup;

use backend::{Backend, Job, Login, Res, SessionInfo};
use chats::{ChatEvent, Notice, Sink};
use serde_json::Value;
use std::sync::Arc;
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

impl Sink for Window {
    fn event(&self, thread_id: &str, event: ChatEvent) {
        let _ = self.0.emit("chat", ChatMessage { thread_id, event });
    }

    fn notice(&self, _thread_id: &str, title: &str, notice: Notice) {
        let focused = self.0.get_webview_window("main").and_then(|w| w.is_focused().ok()).unwrap_or(false);
        if focused {
            return;
        }
        let (head, body) = match notice {
            Notice::NeedsYou(what) => ("Strobes needs you", format!("{title}\n{what}")),
            Notice::Finished(s) if s == "completed" => ("Task finished", title.to_string()),
            Notice::Finished(s) => ("Task stopped", format!("{title}\n{s}")),
        };
        // The plugin's way says nothing about whether macOS lets them through.
        #[cfg(target_os = "macos")]
        tauri::async_runtime::spawn(setup::mac::notify(head.to_string(), body));
        #[cfg(not(target_os = "macos"))]
        {
            use tauri_plugin_notification::NotificationExt;
            let _ = self.0.notification().builder().title(head).body(body).show();
        }
    }
}

#[tauri::command]
fn session(app: App<'_>) -> SessionInfo {
    app.session()
}

#[tauri::command]
fn use_profile(app: App<'_>, name: String) -> Res<SessionInfo> {
    app.use_profile(&name)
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
async fn finding_evidence(app: App<'_>, finding_id: i64) -> Res<String> {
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

/// Shows the file in the Finder. Never opens it: an agent, or a target, made it.
#[tauri::command]
async fn reveal_file(app: App<'_>, handle: AppHandle, workspace_id: String, path: String) -> Res<()> {
    use tauri_plugin_opener::OpenerExt;
    let saved = app.save_file(&workspace_id, &path).await?;
    handle.opener().reveal_item_in_dir(saved).map_err(|e| e.to_string())
}

/// `data` is base64.
#[tauri::command]
async fn upload(app: App<'_>, workspace_id: String, name: String, data: String) -> Res<String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| "This file couldn't be read.")?;
    app.upload(&workspace_id, &name, bytes).await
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

#[tauri::command]
fn mcp_list() -> Vec<mcps::ServerInfo> {
    mcps::list()
}

#[tauri::command]
async fn mcp_add(name: String, entry: Value) -> Res<Vec<mcps::ServerInfo>> {
    mcps::add(&name, entry)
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
        tauri::async_runtime::spawn(setup::mac::notify("Strobes is still running".into(), body.into()));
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
    let app = tauri::Builder::default();
    #[cfg(not(target_os = "macos"))]
    let app = app.plugin(tauri_plugin_notification::init());
    app.plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            app.manage(Watching::default());
            let sink = Arc::new(Window(app.handle().clone()));
            app.manage(Arc::new(Backend::new(sink)));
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
            stop_task,
            decide_approval,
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
            stop_all,
            files,
            read_file,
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
            mcp_list,
            mcp_add,
            mcp_add_json,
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
                strobes_core::jobs::kill_all_and_wait();
                // Results on their way to the workspace still arrive.
                tauri::async_runtime::block_on(strobes_core::wsync::finish(std::time::Duration::from_secs(5)));
                app.state::<Arc<Backend>>().chats.detach_all();
                tauri::async_runtime::block_on(browsers::close_started());
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            _ => {}
        });
}
