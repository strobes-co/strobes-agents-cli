//! Local command jobs: live output, interrupt, and "run in background".
//!
//! Every local `execute_command` / `execute_code` (and the user's `!cmd`)
//! runs through [`run_streaming`], which
//!   * streams stdout/stderr line by line to the UI (the live tail under a
//!     running `⏺ Shell(…)` call),
//!   * can be **backgrounded** (Ctrl-B): the caller gets the output so far plus
//!     a note naming the job's log file right away, while the process keeps
//!     running and writes the rest to that log,
//!   * can be **killed** (Esc / Ctrl-C interrupt, `/jobs` → x), together with
//!     every child it spawned (it runs in its own process group).
//!
//! The registry is process-global so the UI can list and control jobs that
//! were started from a WebSocket task.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::oneshot;

/// What the UI hears about jobs.
#[derive(Debug, Clone)]
pub enum JobEvent {
    /// A new output line from a running job (keyed by the tool call's id).
    Line { call_id: String, line: String },
    /// A backgrounded job finished.
    Done { job: u32, exit: Option<i32>, command: String },
}

pub type Sink = Arc<dyn Fn(JobEvent) + Send + Sync>;

/// How a run is reported: which tool call it belongs to and where events go.
#[derive(Clone)]
pub struct RunCtx {
    pub call_id: String,
    /// The chat it belongs to; empty for the user's own `!cmd`.
    pub thread_id: String,
    /// What [`may_run`] said when it was asked for.
    pub turn: u64,
    pub label: String,
    pub sink: Sink,
    /// Its output is read by a program: no notes for a reader in it.
    pub plain: bool,
    /// Ended after this, unless the user moved it to the background.
    pub timeout: Option<Duration>,
}

#[derive(Debug, Clone)]
pub struct JobInfo {
    pub id: u32,
    pub call_id: String,
    pub thread_id: String,
    pub command: String,
    pub started: Instant,
    pub finished: Option<Instant>,
    pub exit: Option<i32>,
    pub background: bool,
    pub stopped: bool,
    pub log: Option<PathBuf>,
}

impl JobInfo {
    pub fn running(&self) -> bool {
        self.finished.is_none()
    }
}

struct Ctl {
    detach: Option<oneshot::Sender<()>>,
    kill: Option<oneshot::Sender<()>>,
    pid: Option<u32>,
}

#[derive(Default)]
struct Registry {
    next: u32,
    jobs: Vec<JobInfo>,
    ctl: HashMap<u32, Ctl>,
}

fn reg() -> &'static Mutex<Registry> {
    static R: std::sync::OnceLock<Mutex<Registry>> = std::sync::OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

/// Snapshot of all jobs, newest first.
pub fn list() -> Vec<JobInfo> {
    let mut v = reg().lock().unwrap().jobs.clone();
    v.reverse();
    v
}

/// Running jobs the agent is still waiting on (not backgrounded).
pub fn foreground_running() -> usize {
    reg().lock().unwrap().jobs.iter().filter(|j| j.running() && !j.background).count()
}

pub fn background_running() -> usize {
    reg().lock().unwrap().jobs.iter().filter(|j| j.running() && j.background).count()
}

/// Ctrl-B: move the newest foreground job to the background. Returns its id.
pub fn detach_latest() -> Option<u32> {
    let mut r = reg().lock().unwrap();
    let id = r.jobs.iter().rev().find(|j| j.running() && !j.background).map(|j| j.id)?;
    let tx = r.ctl.get_mut(&id).and_then(|c| c.detach.take())?;
    let _ = tx.send(());
    Some(id)
}

/// Stop one job (and its children).
pub fn kill(id: u32) -> bool {
    let mut r = reg().lock().unwrap();
    match r.ctl.get_mut(&id).and_then(|c| c.kill.take()) {
        Some(tx) => tx.send(()).is_ok(),
        None => false,
    }
}

/// Requests the server no longer waits for, latest last.
static CANCELLED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Ends the command of a request, also one that is still getting ready.
pub fn cancel_call(call_id: &str) {
    if call_id.is_empty() {
        return;
    }
    {
        let mut all = CANCELLED.lock().unwrap_or_else(|e| e.into_inner());
        all.push(call_id.to_string());
        if all.len() > 100 {
            all.remove(0);
        }
    }
    let ids: Vec<u32> = list().iter().filter(|j| j.running() && !j.background && j.call_id == call_id).map(|j| j.id).collect();
    ids.into_iter().for_each(|id| {
        kill(id);
    });
}

/// Ends what an agent waited for in a chat whose run is over.
pub fn kill_waiting(thread_id: &str) {
    let ids: Vec<u32> = list().iter().filter(|j| j.running() && !j.background && j.thread_id == thread_id).map(|j| j.id).collect();
    ids.into_iter().for_each(|id| {
        kill(id);
    });
}

/// Interrupt: stop every job the agent is waiting on.
pub fn kill_foreground() -> usize {
    let ids: Vec<u32> = reg().lock().unwrap().jobs.iter().filter(|j| j.running() && !j.background).map(|j| j.id).collect();
    ids.into_iter().filter(|id| kill(*id)).count()
}

/// Chats the user stopped: how often, and whether that still holds.
static STOPS: Mutex<BTreeMap<String, (u64, bool)>> = Mutex::new(BTreeMap::new());

/// How often a chat was stopped, or None while it is: nothing of it may start
/// until the user goes on with it. A command still getting ready when the
/// number changes has no job to kill yet, and must not start either.
pub fn may_run(thread_id: &str) -> Option<u64> {
    let (count, stopped) = STOPS.lock().unwrap_or_else(|e| e.into_inner()).get(thread_id).copied().unwrap_or_default();
    // Both only grow, so their sum tells any change of either.
    (!stopped && !is_quitting()).then(|| count + CLOSED.load(std::sync::atomic::Ordering::SeqCst))
}

/// The user goes on with a chat they had stopped.
pub fn allow_thread(thread_id: &str) {
    if let Some(s) = STOPS.lock().unwrap_or_else(|e| e.into_inner()).get_mut(thread_id) {
        s.1 = false;
    }
}

/// Stop everything one chat started here, backgrounded jobs included, and
/// start nothing more for it until [`allow_thread`]: its run may still send
/// commands until the server has cancelled it.
pub fn kill_thread(thread_id: &str) -> usize {
    {
        let mut stops = STOPS.lock().unwrap_or_else(|e| e.into_inner());
        let s = stops.entry(thread_id.to_string()).or_default();
        *s = (s.0 + 1, true);
    }
    let ids: Vec<u32> = reg().lock().unwrap().jobs.iter().filter(|j| j.running() && j.thread_id == thread_id).map(|j| j.id).collect();
    ids.into_iter().filter(|id| kill(*id)).count()
}

static QUITTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn is_quitting() -> bool {
    QUITTING.load(std::sync::atomic::Ordering::SeqCst)
}

/// Quit: stop everything still running, let nothing more start, and make sure
/// of it before returning. The usual second, harder signal comes from a thread
/// that quitting ends.
pub fn kill_all_and_wait() {
    QUITTING.store(true, std::sync::atomic::Ordering::SeqCst);
    // Looked up each time: one may have been starting just now.
    let mut pids = std::collections::BTreeSet::new();
    let look = |pids: &mut std::collections::BTreeSet<u32>| -> Vec<u32> {
        let r = reg().lock().unwrap();
        let now: Vec<u32> = r.jobs.iter().filter(|j| j.running()).filter_map(|j| r.ctl.get(&j.id)?.pid).collect();
        now.into_iter().filter(|p| pids.insert(*p)).collect()
    };
    for round in 0..20 {
        for pid in look(&mut pids) {
            end_group(pid, false);
        }
        // A moment for what was let through before the flag was up.
        if round > 1 && !pids.iter().any(|p| is_alive(*p)) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    look(&mut pids);
    pids.iter().filter(|p| is_alive(**p)).for_each(|p| end_group(*p, true));
}

/// Counts closed chats: what was let through for one doesn't start after it.
static CLOSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

static KEEP_OTHERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The next chat is opened from a screen whose own tasks run commands here.
pub fn keep_others(keep: bool) {
    KEEP_OTHERS.store(keep, std::sync::atomic::Ordering::SeqCst);
}

/// A chat was closed, and the process goes on: to another chat after `/login`,
/// or back to the workflow it was opened from. What comes next may run again.
pub fn end_chat() {
    if KEEP_OTHERS.load(std::sync::atomic::Ordering::SeqCst) {
        // The workflow it was opened from goes on, and its tasks' commands with
        // it. Only what the user typed in this chat ends.
        let own: Vec<u32> = reg().lock().unwrap().jobs.iter().filter(|j| j.running() && j.thread_id.is_empty()).map(|j| j.id).collect();
        own.into_iter().for_each(|id| {
            kill(id);
        });
        return;
    }
    CLOSED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    kill_all_and_wait();
    QUITTING.store(false, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(unix)]
fn is_alive(pid: u32) -> bool {
    unsafe { libc::kill(-(pid as i32), 0) == 0 }
}

#[cfg(unix)]
fn end_group(pid: u32, hard: bool) {
    unsafe {
        libc::kill(-(pid as i32), if hard { libc::SIGKILL } else { libc::SIGTERM });
    }
}

/// Ended at once, with all it started: there is nothing to wait for.
#[cfg(not(unix))]
fn is_alive(_pid: u32) -> bool {
    false
}

/// A command and all it started. Without this what is left of one that ended can't
/// be found: Windows doesn't say who started a program once that is gone.
#[cfg(windows)]
mod group {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject};

    static ALL: Mutex<Option<HashMap<u32, isize>>> = Mutex::new(None);

    pub fn hold(pid: u32, process: std::os::windows::io::RawHandle) {
        // SAFETY: the process handle is the child's, open while it is borrowed here;
        // the job's is closed once, in `forget`, or right here.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return;
            }
            if AssignProcessToJobObject(job, process as HANDLE) == 0 {
                CloseHandle(job);
                return;
            }
            ALL.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(pid, job as isize);
        }
    }

    pub fn end(pid: u32) -> bool {
        let all = ALL.lock().unwrap_or_else(|e| e.into_inner());
        let Some(job) = all.as_ref().and_then(|a| a.get(&pid)) else { return false };
        // SAFETY: open, as `forget` takes it out under the same lock.
        unsafe { TerminateJobObject(*job as HANDLE, 1) != 0 }
    }

    /// Lets go of it; what still runs goes on.
    pub fn forget(pid: u32) {
        let job = ALL.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|a| a.remove(&pid));
        if let Some(job) = job {
            // SAFETY: taken out, so nobody uses it any more.
            unsafe { CloseHandle(job as HANDLE) };
        }
    }
}

#[cfg(not(unix))]
fn end_group(pid: u32, _hard: bool) {
    #[cfg(windows)]
    if group::end(pid) {
        return;
    }
    let mut end = std::process::Command::new("taskkill");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut end, 0x0800_0000);
    let _ = end
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Quit: stop everything still running.
pub fn kill_all() -> usize {
    let ids: Vec<u32> = reg().lock().unwrap().jobs.iter().filter(|j| j.running()).map(|j| j.id).collect();
    ids.into_iter().filter(|id| kill(*id)).count()
}

/// Last `n` lines of a job's log (backgrounded jobs), for `/jobs`.
pub fn tail(id: u32, n: usize) -> Vec<String> {
    let log = reg().lock().unwrap().jobs.iter().find(|j| j.id == id).and_then(|j| j.log.clone());
    let Some(log) = log else { return Vec::new() };
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<String> = text.lines().map(String::from).collect();
    lines[lines.len().saturating_sub(n)..].to_vec()
}

/// It is over: nothing is left to steer.
fn forget(id: u32, _pid: Option<u32>) {
    reg().lock().unwrap().ctl.remove(&id);
    #[cfg(windows)]
    if let Some(pid) = _pid {
        group::forget(pid);
    }
}

fn update(id: u32, f: impl FnOnce(&mut JobInfo)) {
    if let Some(j) = reg().lock().unwrap().jobs.iter_mut().find(|j| j.id == id) {
        f(j);
    }
}

/// Kill a process group (the job and everything it started).
fn kill_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
        let p = pid as i32;
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            unsafe {
                libc::kill(-p, libc::SIGKILL);
            }
        });
    }
    #[cfg(not(unix))]
    if let Some(pid) = pid {
        #[cfg(windows)]
        if group::end(pid) {
            return;
        }
        std::thread::spawn(move || end_group(pid, true));
    }
}

/// How long a command that ended may take to hand over its last output.
const LAST_WORDS: Duration = Duration::from_millis(700);

async fn until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// The next line, also of a program that writes other than UTF-8. None at the end.
pub async fn next_line(from: &mut (impl tokio::io::AsyncBufRead + Unpin)) -> Option<String> {
    let mut line = Vec::new();
    match from.read_until(b'\n', &mut line).await {
        Ok(n) if n > 0 => {}
        _ => return None,
    }
    if line.last() == Some(&b'\n') {
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
    }
    Some(String::from_utf8_lossy(&line).into_owned())
}

/// Result of a streamed run.
pub struct RunOutput {
    pub output: String,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
}

/// Run `cmd` with live output, background and kill support.
pub async fn run_streaming(mut cmd: Command, ctx: Option<RunCtx>, sandbox: &Path) -> RunOutput {
    use std::process::Stdio;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null());
    #[cfg(unix)]
    cmd.process_group(0);
    crate::local::unseen(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return RunOutput { output: String::new(), exit_code: None, error: Some(format!("spawn failed: {e}")) },
    };
    let pid = child.id();
    #[cfg(windows)]
    if let (Some(pid), Some(process)) = (pid, child.raw_handle()) {
        group::hold(pid, process);
    }
    let (detach_tx, mut detach_rx) = oneshot::channel::<()>();
    let (kill_tx, mut kill_rx) = oneshot::channel::<()>();
    let label = ctx.as_ref().map(|c| c.label.clone()).unwrap_or_default();
    let call_id = ctx.as_ref().map(|c| c.call_id.clone()).unwrap_or_default();
    let id = {
        let mut r = reg().lock().unwrap();
        r.next += 1;
        let id = r.next;
        r.jobs.push(JobInfo {
            id,
            call_id: call_id.clone(),
            thread_id: ctx.as_ref().map(|c| c.thread_id.clone()).unwrap_or_default(),
            command: label.clone(),
            started: Instant::now(),
            finished: None,
            exit: None,
            background: false,
            stopped: false,
            log: None,
        });
        r.ctl.insert(id, Ctl { detach: Some(detach_tx), kill: Some(kill_tx), pid });
        // Keep the registry from growing without bound in long sessions.
        if r.jobs.len() > 200 {
            let drop_ids: Vec<u32> = r.jobs.iter().filter(|j| !j.running()).take(50).map(|j| j.id).collect();
            r.jobs.retain(|j| !drop_ids.contains(&j.id));
            for d in drop_ids {
                r.ctl.remove(&d);
            }
        }
        id
    };

    // Stopped in the moment before there was a job to stop.
    let is_cancelled = CANCELLED.lock().unwrap_or_else(|e| e.into_inner()).contains(&call_id) && !call_id.is_empty();
    if is_cancelled || is_quitting() || ctx.as_ref().is_some_and(|c| !c.thread_id.is_empty() && may_run(&c.thread_id) != Some(c.turn)) {
        kill(id);
    }

    // Both streams feed one channel so lines keep their arrival order.
    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    if let Some(out) = child.stdout.take() {
        let tx = line_tx.clone();
        tokio::spawn(async move {
            let mut from = BufReader::new(out);
            while let Some(l) = next_line(&mut from).await {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
    }
    if let Some(err) = child.stderr.take() {
        let tx = line_tx.clone();
        tokio::spawn(async move {
            let mut from = BufReader::new(err);
            while let Some(l) = next_line(&mut from).await {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
    }
    drop(line_tx);

    let mut buf = String::new();
    let emit = |line: &str| {
        if let Some(c) = &ctx {
            (c.sink)(JobEvent::Line { call_id: c.call_id.clone(), line: line.to_string() });
        }
    };
    let is_plain = ctx.as_ref().is_some_and(|c| c.plain);
    let limit = ctx.as_ref().and_then(|c| c.timeout).map(|t| tokio::time::Instant::now() + t);
    let mut streams_open = true;
    // It ended, but something it started still holds its output open.
    let mut ended: Option<(Option<i32>, tokio::time::Instant)> = None;
    loop {
        if let (Some((exit, _)), false) = (ended, streams_open) {
            update(id, |j| { j.finished = Some(Instant::now()); j.exit = exit; });
            forget(id, pid);
            return RunOutput { output: buf.trim_end().to_string(), exit_code: exit, error: None };
        }
        // Why it is killed, or None for one that goes on in the background.
        let why = tokio::select! {
            l = line_rx.recv(), if streams_open => {
                match l {
                    Some(l) => {
                        emit(&l);
                        buf.push_str(&l);
                        buf.push('\n');
                    }
                    None => streams_open = false,
                }
                continue;
            }
            status = child.wait(), if ended.is_none() => {
                ended = Some((status.ok().and_then(|s| s.code()), tokio::time::Instant::now() + LAST_WORDS));
                continue;
            }
            _ = until(ended.map(|e| e.1)) => None,
            _ = &mut detach_rx => None,
            _ = until(limit), if ended.is_none() => Some("[stopped: it reached its time limit]"),
            _ = &mut kill_rx => Some("[stopped by the user]"),
        };
        match why {
            Some(why) => {
                kill_group(pid);
                let exit = child.wait().await.ok().and_then(|s| s.code());
                // Drain what was already buffered.
                while let Ok(l) = line_rx.try_recv() {
                    buf.push_str(&l);
                    buf.push('\n');
                }
                update(id, |j| { j.finished = Some(Instant::now()); j.exit = exit; j.stopped = true; });
                forget(id, pid);
                let mut out = buf.trim_end().to_string();
                out.push('\n');
                out.push_str(why);
                return RunOutput { output: out, exit_code: None, error: None };
            }
            None => {
                // Background: hand back what we have, keep running into a log.
                let dir = sandbox.join(".strobes-jobs");
                let _ = std::fs::create_dir_all(&dir);
                let log = dir.join(format!("job-{id}.log"));
                let mut file = match tokio::fs::File::create(&log).await {
                    Ok(f) => Some(f),
                    Err(_) => None,
                };
                if let Some(f) = file.as_mut() {
                    let _ = f.write_all(buf.as_bytes()).await;
                }
                update(id, |j| { j.background = true; j.log = Some(log.clone()); });
                let sink = ctx.as_ref().map(|c| c.sink.clone());
                let command = label.clone();
                tokio::spawn(async move {
                    let mut child = child;
                    let mut streams_open = true;
                    loop {
                        tokio::select! {
                            l = line_rx.recv(), if streams_open => match l {
                                Some(l) => {
                                    if let Some(f) = file.as_mut() {
                                        let _ = f.write_all(format!("{l}\n").as_bytes()).await;
                                    }
                                }
                                None => streams_open = false,
                            },
                            status = child.wait(), if !streams_open => {
                                let exit = status.ok().and_then(|s| s.code());
                                update(id, |j| { j.finished = Some(Instant::now()); j.exit = exit; });
                                forget(id, pid);
                                if let Some(s) = &sink { s(JobEvent::Done { job: id, exit, command: command.clone() }); }
                                break;
                            }
                            _ = &mut kill_rx => {
                                kill_group(pid);
                                let exit = child.wait().await.ok().and_then(|s| s.code());
                                if let Some(f) = file.as_mut() {
                                    let _ = f.write_all(b"[stopped by the user]\n").await;
                                }
                                update(id, |j| { j.finished = Some(Instant::now()); j.exit = exit; j.stopped = true; });
                                forget(id, pid);
                                if let Some(s) = &sink { s(JobEvent::Done { job: id, exit, command: command.clone() }); }
                                break;
                            }
                        }
                    }
                });
                let mut out = buf.trim_end().to_string();
                if let (Some((exit, _)), true) = (ended, is_plain) {
                    return RunOutput { output: out, exit_code: exit, error: None };
                }
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                if let Some((exit, _)) = ended {
                    out.push_str(&format!("[What it started goes on in the background as job #{id}. Its output is being written to {}.]", log.display()));
                    return RunOutput { output: out, exit_code: exit, error: None };
                }
                out.push_str(&format!(
                    "[The user moved this command to the background — it is still running as job #{id}. \
                     Its full output is being written to {}. Continue with other work; read that file \
                     (e.g. tail it) to check progress or results later.]",
                    log.display()
                ));
                return RunOutput { output: out, exit_code: None, error: None };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(cmd: &str) -> Command {
        #[cfg(windows)]
        return crate::local::shell(cmd);
        #[cfg(not(windows))]
        {
            let mut c = Command::new("/bin/sh");
            c.arg("-c").arg(cmd);
            c
        }
    }

    fn ctx(lines: Arc<Mutex<Vec<String>>>) -> RunCtx {
        RunCtx {
            call_id: "c1".into(),
            thread_id: "t".into(),
            turn: 0,
            label: "test".into(),
            sink: Arc::new(move |e| {
                if let JobEvent::Line { line, .. } = e {
                    lines.lock().unwrap().push(line);
                }
            }),
            plain: false,
            timeout: None,
        }
    }

    /// One that isn't UTF-8 neither ends the reading nor the command.
    #[tokio::test]
    async fn any_bytes_are_output() {
        let r = run_streaming(sh("echo first; printf 'caf\\351\\n'; echo last"), Some(ctx(Default::default())), &std::env::temp_dir()).await;
        assert_eq!((r.exit_code, r.output.as_str()), (Some(0), "first\ncaf\u{fffd}\nlast"));
    }

    /// Also when only what it left in the background still runs.
    #[tokio::test]
    async fn stopping_ends_what_a_finished_command_left() {
        let marker = std::env::temp_dir().join(format!("left-{}", std::process::id()));
        let c = RunCtx { call_id: "left".into(), label: "left".into(), ..ctx(Default::default()) };
        let cmd = format!("(sleep 4; echo x > '{}') & echo up", marker.display().to_string().replace('\\', "/"));
        let r = tokio::time::timeout(Duration::from_secs(20), run_streaming(sh(&cmd), Some(c), &std::env::temp_dir())).await.unwrap();
        assert!(r.output.starts_with("up"), "{}", r.output);
        let job = list().into_iter().find(|j| j.command == "left").unwrap();
        assert!(job.running() && job.background, "{job:?}");
        assert!(kill(job.id));
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert!(!marker.exists(), "it went on");
        assert!(!list().into_iter().find(|j| j.command == "left").unwrap().running());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn what_it_leaves_running_does_not_hold_it_up() {
        let c = RunCtx { call_id: "amp".into(), label: "amp".into(), ..ctx(Default::default()) };
        let dir = std::env::temp_dir();
        let run = run_streaming(sh("echo up; sleep 30 & exit 4"), Some(c), &dir);
        let r = tokio::time::timeout(Duration::from_secs(5), run).await.unwrap();
        assert!(r.exit_code == Some(4) && r.output.starts_with("up\n\n[What it started"), "{}", r.output);
        let job = list().into_iter().find(|j| j.command == "amp").unwrap();
        // Still there to be stopped, with the app too.
        assert!(job.running() && job.background && kill(job.id));
        let c = RunCtx { call_id: "amp2".into(), plain: true, ..ctx(Default::default()) };
        let r = run_streaming(sh("echo up; sleep 2 &"), Some(c), &std::env::temp_dir()).await;
        assert_eq!((r.exit_code, r.output.as_str()), (Some(0), "up"));
    }

    #[tokio::test]
    async fn it_ends_at_its_limit_and_when_nobody_waits_for_it() {
        let c = RunCtx { timeout: Some(Duration::from_millis(300)), ..ctx(Default::default()) };
        let r = tokio::time::timeout(Duration::from_secs(8), run_streaming(sh("echo a; sleep 30"), Some(c), &std::env::temp_dir())).await.unwrap();
        assert!(r.exit_code.is_none() && r.output.contains("time limit"), "{}", r.output);
        // Asked for before there was a job.
        cancel_call("gone");
        let c = RunCtx { call_id: "gone".into(), ..ctx(Default::default()) };
        let r = tokio::time::timeout(Duration::from_secs(8), run_streaming(sh("sleep 30; echo RAN"), Some(c), &std::env::temp_dir())).await.unwrap();
        assert!(r.exit_code.is_none() && !r.output.contains("RAN"));
    }

    #[tokio::test]
    async fn streams_lines_and_returns_output() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let dir = std::env::temp_dir();
        let r = run_streaming(sh("echo one; echo two 1>&2; exit 3"), Some(ctx(seen.clone())), &dir).await;
        assert_eq!(r.exit_code, Some(3));
        assert!(r.output.contains("one") && r.output.contains("two"));
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn kill_stops_the_whole_group() {
        let dir = std::env::temp_dir();
        let h = tokio::spawn(async move {
            let c = RunCtx { call_id: "k".into(), thread_id: "t".into(), turn: 0, label: "killtest".into(), sink: Arc::new(|_| {}), plain: false, timeout: None };
            run_streaming(sh("echo started; sleep 30 & sleep 30; echo never"), Some(c), &dir).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        let id = list().into_iter().find(|j| j.running() && j.command == "killtest").map(|j| j.id).unwrap();
        assert!(kill(id));
        let r = tokio::time::timeout(std::time::Duration::from_secs(5), h).await.unwrap().unwrap();
        assert!(r.output.contains("started") && r.output.contains("[stopped by the user]"));
        assert!(!r.output.contains("never"));
    }

    #[tokio::test]
    async fn detach_returns_early_and_keeps_logging() {
        let dir = std::env::temp_dir().join(format!("jobs-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let d2 = dir.clone();
        let h = tokio::spawn(async move {
            let c = RunCtx { call_id: "bg".into(), thread_id: "t".into(), turn: 0, label: "bgtest".into(), sink: Arc::new(|_| {}), plain: false, timeout: None };
            run_streaming(sh("echo first; sleep 3; echo second"), Some(c), &d2).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        // Detach this test's job specifically (other tests may run jobs too).
        let id = list().into_iter().find(|j| j.running() && j.command == "bgtest").map(|j| j.id).expect("bg job");
        {
            let mut r = reg().lock().unwrap();
            let tx = r.ctl.get_mut(&id).and_then(|c| c.detach.take()).unwrap();
            let _ = tx.send(());
        }
        let r = tokio::time::timeout(std::time::Duration::from_secs(2), h).await.unwrap().unwrap();
        assert!(r.output.contains("first") && r.output.contains(&format!("job #{id}")));
        tokio::time::sleep(std::time::Duration::from_millis(3500)).await;
        let job = list().into_iter().find(|j| j.id == id).unwrap();
        assert!(!job.running() && job.background);
        assert!(tail(id, 10).iter().any(|l| l == "second"));
    }

    /// Stopped between being let through and having a job: it doesn't go on.
    #[tokio::test]
    async fn a_stop_before_the_job_was_there_counts() {
        let turn = may_run("just-late").unwrap();
        kill_thread("just-late");
        let c = RunCtx { call_id: "l".into(), thread_id: "just-late".into(), turn, label: "late".into(), sink: Arc::new(|_| {}), plain: false, timeout: None };
        let out = tokio::time::timeout(std::time::Duration::from_secs(5), run_streaming(sh("sleep 30; echo RAN"), Some(c), &std::env::temp_dir())).await.unwrap();
        assert!(out.output.contains("stopped by the user") && !out.output.contains("RAN"), "{}", out.output);
    }
}
