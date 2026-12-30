//! Local execution — the user's machine is the agent's sandbox.
//!
//! Handles the CLI_LOCAL proxied tools the backend asks the client to run:
//! `execute_command`, `execute_code`, and `workspace_get_meta`. Browser tools
//! are reported as unsupported by this TUI build (shell sandbox is the core).

use std::path::PathBuf;
use tokio::process::Command;

/// Result of a local tool execution, shaped for the `tool.local_result` /
/// `tool.local_error` reply payload consumed by the cloud LocalProxyTool.
pub struct LocalResult {
    pub output: String,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub captured_network: Vec<serde_json::Value>,
}

/// Point a command at the workspace's own HOME, remembering the real one.
fn with_workspace_home(cmd: &mut Command, home: Option<&std::path::Path>) {
    if let Some(h) = home {
        if let Some(real) = dirs::home_dir() {
            cmd.env("STROBES_REAL_HOME", real);
        }
        cmd.env("HOME", h);
    }
}


/// Directories bound to one chat. The terminal client runs one chat per process
/// and uses `STROBES_AI_SANDBOX`; the desktop app runs many at once.
static BOUND: std::sync::RwLock<std::collections::BTreeMap<String, PathBuf>> =
    std::sync::RwLock::new(std::collections::BTreeMap::new());

/// Run `thread_id`'s commands in `dir`, whatever the environment says.
pub fn bind_sandbox(thread_id: &str, dir: PathBuf) {
    if let Ok(mut b) = BOUND.write() {
        b.insert(thread_id.to_string(), dir);
    }
}

/// Return the sandbox directory for a given thread.
///
/// A directory bound with [`bind_sandbox`] comes first.
///
/// When a `thread_id` is present (injected by pulse.rs) each thread gets its
/// own isolated working directory under `~/.strobes-ai/sandboxes/<thread_id>/`.
/// This ensures workflow tasks can't clobber each other's files.
/// Falls back to the global `STROBES_AI_SANDBOX` env override or the legacy
/// single `~/.strobes-ai/sandbox/` path when no thread_id is available.
pub fn sandbox_dir_for(thread_id: Option<&str>) -> PathBuf {
    if let Some(dir) = thread_id.and_then(|t| BOUND.read().ok()?.get(t).cloned()) {
        return dir;
    }
    if let Ok(d) = std::env::var("STROBES_AI_SANDBOX") {
        return PathBuf::from(d);
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    if let Some(tid) = thread_id {
        let safe: String = tid
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        home.join(".strobes-ai").join("sandboxes").join(safe)
    } else {
        home.join(".strobes-ai").join("sandbox")
    }
}

/// Convenience wrapper — used by callers that don't have a thread_id.
pub fn sandbox_dir() -> PathBuf {
    sandbox_dir_for(None)
}


/// Route a proxied tool call to the right local executor.
#[allow(dead_code)]
pub async fn run_tool(tool_name: &str, input: &serde_json::Value) -> LocalResult {
    run_tool_ctx(tool_name, input, None).await
}

/// `run_tool` with live output / background / kill support for commands
/// (see `crate::jobs`).
pub async fn run_tool_ctx(tool_name: &str, input: &serde_json::Value, ctx: Option<crate::jobs::RunCtx>) -> LocalResult {
    // Each task runs in its own thread; the thread_id is injected by pulse.rs.
    // We use it to key an isolated sandbox directory per task.
    let thread_id = input.get("_thread_id").and_then(|v| v.as_str());
    let sandbox = sandbox_dir_for(thread_id);
    // Inside a workspace mirror, commands run with that workspace's own HOME so
    // `~/.strobes/workspace` is the workspace (see wsync).
    let home = input
        .get("_workspace_id")
        .and_then(|v| v.as_str())
        .and_then(|ws| crate::wsync::workspace_home(ws, &sandbox));

    match tool_name {
        "execute_command" => {
            let cmd = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
            run_shell(cmd, &sandbox, home.as_deref(), ctx).await
        }
        "execute_code" => {
            let code = input.get("code").and_then(|v| v.as_str()).unwrap_or("");
            let lang = input
                .get("language")
                .and_then(|v| v.as_str())
                .unwrap_or("python");
            run_code(code, lang, &sandbox, home.as_deref(), ctx).await
        }
        "workspace_get_meta" => LocalResult {
            output: meta_json(&sandbox),
            exit_code: Some(0),
            error: None,
            captured_network: vec![],
        },
        // The agent loading one of this project's skills (`local:<slug>`).
        "load_local_skill" => {
            let slug = input.get("slug").and_then(|v| v.as_str()).unwrap_or("");
            match crate::project::load_skill(slug) {
                Ok(text) => LocalResult { output: text, exit_code: Some(0), error: None, captured_network: vec![] },
                Err(e) => LocalResult { output: String::new(), exit_code: None, error: Some(e), captured_network: vec![] },
            }
        }
        // A tool from one of the user's MCP servers.
        t if crate::mcp::is_mcp_tool(t) => match crate::mcp::call(t, input).await {
            Ok(text) => LocalResult { output: text, exit_code: Some(0), error: None, captured_network: vec![] },
            Err(e) => LocalResult { output: String::new(), exit_code: None, error: Some(format!("{e:#}")), captured_network: vec![] },
        },
        "todo_write" => todo_write(input, &sandbox),
        "todo_read" => todo_read(&sandbox),
        b if b.starts_with("browser_") => match crate::browser::handle(b, input).await {
            Ok((output, captured_network)) => LocalResult {
                output,
                exit_code: Some(0),
                error: None,
                captured_network,
            },
            Err(e) => LocalResult {
                output: String::new(),
                exit_code: None,
                error: Some(e),
                captured_network: vec![],
            },
        },
        other => match crate::own_tools::call(other, input).await {
            Some(Ok(output)) => LocalResult { output, exit_code: Some(0), error: None, captured_network: vec![] },
            Some(Err(e)) => LocalResult { output: String::new(), exit_code: None, error: Some(e), captured_network: vec![] },
            None => LocalResult {
                output: String::new(),
                exit_code: None,
                error: Some(format!("unsupported local tool in TUI build: {other}")),
                captured_network: vec![],
            },
        },
    }
}


/// Single-quote a value for POSIX sh, so a pack path containing spaces or shell
/// metacharacters cannot break (or reshape) the command it is prepended to.
fn shell_quote(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}

/// No console window of its own on Windows: the desktop app has none to share, and
/// each command would flash one.
pub(crate) fn unseen(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd
}

/// Git's Bash on Windows. Agents write for a Unix shell and aren't told which
/// computer it is; `cmd` knows neither `;` nor `ls`. Not the `bash` on PATH: that
/// can be WSL's, which has other files and programs.
#[cfg(windows)]
fn git_bash() -> Option<std::path::PathBuf> {
    static BASH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    BASH.get_or_init(|| {
        let folder = |v: &str| std::env::var_os(v).map(std::path::PathBuf::from);
        let mut roots: Vec<_> = [folder("ProgramFiles"), folder("ProgramW6432"), folder("ProgramFiles(x86)"), folder("LOCALAPPDATA").map(|p| p.join("Programs"))].into_iter().flatten().map(|p| p.join("Git")).collect();
        // Installed elsewhere: git.exe is in its cmd or bin folder.
        roots.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).filter(|d| d.join("git.exe").is_file()).filter_map(|d| d.parent().map(|p| p.to_path_buf())));
        roots.into_iter().map(|r| r.join("bin").join("bash.exe")).find(|b| b.is_file())
    })
    .clone()
}

#[cfg(windows)]
pub(crate) fn shell(command: &str) -> Command {
    match git_bash() {
        Some(bash) => {
            let mut c = Command::new(bash);
            // Not a login shell: that one would set PATH anew.
            c.arg("-c").arg(command);
            c
        }
        None => {
            let mut c = Command::new("cmd");
            // Else a program in the folder comes before the one of that name on PATH.
            c.env("NoDefaultCurrentDirectoryInExePath", "1");
            // As it is: quoted for other programs, its quotes would not be cmd's.
            c.raw_arg(format!("/S /C \"{command}\""));
            c
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn shell(command: &str) -> Command {
    let mut c = Command::new("/bin/bash");
    c.arg("-lc").arg(command);
    c
}

/// What scripts in Bash are run with.
fn bash_program() -> String {
    #[cfg(windows)]
    if let Some(bash) = git_bash() {
        return bash.display().to_string();
    }
    "bash".into()
}

async fn run_shell(command: &str, sandbox: &std::path::Path, home: Option<&std::path::Path>, ctx: Option<crate::jobs::RunCtx>) -> LocalResult {
    let _ = std::fs::create_dir_all(sandbox);
    // A login bash; on Windows Git's Bash, or cmd.exe without it.
    // Prepend the pack INSIDE the shell, not via `Command::env`.
    //
    // `bash -lc` is a LOGIN shell: it sources the user's profile, which re-sets
    // PATH and discards anything the parent process exported. Measured — with the
    // env-var approach `nmap` resolved to the pack (Homebrew has none) while
    // `nuclei`, `httpx` and `python3` all came from /opt/homebrew and
    // CommandLineTools. Exporting after profile load is what actually wins.
    let effective = match crate::pack::pack_path_prefix() {
        Some(path) if !cfg!(windows) => {
            format!("export PATH={}:\"$PATH\"; {}", shell_quote(&path), command)
        }
        _ => command.to_string(),
    };
    let mut cmd = shell(&effective);
    // Put the sandbox pack's tools in front on PATH so nmap/nuclei/httpx/… resolve
    // to the bundled copies, exactly as the bridge daemon does. No-op without a pack.
    if let Some(path) = crate::pack::path_with_pack() {
        cmd.env("PATH", path);
    }
    // See the matching comment in run_code — unlike PATH, a login shell doesn't
    // reset arbitrary env vars, so this one does survive `bash -lc`.
    cmd.env("STROBES_SURFACE", "cli_local");
    with_workspace_home(&mut cmd, home);
    cmd.current_dir(sandbox);
    streamed(cmd, ctx, sandbox).await
}

/// Run through the job runner (live output, Ctrl-B background, interrupt).
async fn streamed(cmd: Command, ctx: Option<crate::jobs::RunCtx>, sandbox: &std::path::Path) -> LocalResult {
    let r = crate::jobs::run_streaming(cmd, ctx, sandbox).await;
    LocalResult { output: r.output, exit_code: r.exit_code, error: r.error, captured_network: vec![] }
}

async fn run_code(code: &str, lang: &str, sandbox: &std::path::Path, home: Option<&std::path::Path>, ctx: Option<crate::jobs::RunCtx>) -> LocalResult {
    // The pack's standalone interpreter when one is installed (it has boto3,
    // curl_cffi, reportlab, strobes_pt … baked in); otherwise the host launcher,
    // `python` on Windows and `python3` elsewhere.
    let python = crate::pack::python_interpreter();
    let bash = bash_program();
    let (program, args, suffix): (&str, Vec<&str>, &str) = match lang.to_lowercase().as_str() {
        "python" | "python3" | "py" => (python.as_str(), vec![], ".py"),
        "bash" | "sh" | "shell" => (bash.as_str(), vec![], ".sh"),
        "javascript" | "js" | "node" => ("node", vec![], ".js"),
        "ruby" => ("ruby", vec![], ".rb"),
        _ => {
            return LocalResult {
                output: String::new(),
                exit_code: Some(127),
                error: Some(format!("unsupported language: {lang}")),
                captured_network: vec![],
            }
        }
    };
    let _ = std::fs::create_dir_all(sandbox);
    let file = sandbox.join(format!("snippet-{}{}", uuid::Uuid::new_v4().simple(), suffix));
    if let Err(e) = tokio::fs::write(&file, code).await {
        return LocalResult {
            output: String::new(),
            exit_code: Some(1),
            error: Some(format!("write temp failed: {e}")),
            captured_network: vec![],
        };
    }
    let mut cmd = Command::new(program);
    with_workspace_home(&mut cmd, home);
    cmd
        .args(&args)
        .arg(&file)
        .envs(
            crate::pack::path_with_pack()
                .map(|p| vec![("PATH".to_string(), p)])
                .unwrap_or_default(),
        )
        // strobes_pt._surface.is_local_host() is designed to read an explicit
        // answer rather than infer one (see its docstring) — without this, it
        // only resolves correctly for the CLI by falling through a "no marker
        // present, assume local" safety net, which a stray inherited
        // STROBES_SANDBOX=1 could silently defeat.
        .env("STROBES_SURFACE", "cli_local")
        .current_dir(sandbox);
    let r = streamed(cmd, ctx, sandbox).await;
    let _ = tokio::fs::remove_file(&file).await;
    r
}

fn finish(out: std::io::Result<std::process::Output>) -> LocalResult {
    match out {
        Ok(o) => {
            let mut text = String::new();
            text.push_str(&String::from_utf8_lossy(&o.stdout));
            let err = String::from_utf8_lossy(&o.stderr);
            if !err.trim().is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&err);
            }
            LocalResult {
                output: text.trim_end().to_string(),
                exit_code: o.status.code(),
                error: None,
                captured_network: vec![],
            }
        }
        Err(e) => LocalResult {
            output: String::new(),
            exit_code: Some(127),
            error: Some(e.to_string()),
            captured_network: vec![],
        },
    }
}

/// Persist the agent's todo list to `<sandbox>/todos.json`.
/// Input: `{ "todos": [{ "id", "content", "status", "priority" }] }`
fn todo_write(input: &serde_json::Value, sandbox: &std::path::Path) -> LocalResult {
    let todos = input.get("todos").cloned().unwrap_or(serde_json::json!([]));
    let _ = std::fs::create_dir_all(sandbox);
    let path = sandbox.join("todos.json");
    match serde_json::to_string_pretty(&todos) {
        Ok(json) => match std::fs::write(&path, &json) {
            Ok(_) => LocalResult {
                output: json,
                exit_code: Some(0),
                error: None,
                captured_network: vec![],
            },
            Err(e) => LocalResult {
                output: String::new(),
                exit_code: Some(1),
                error: Some(format!("todo_write: {e}")),
                captured_network: vec![],
            },
        },
        Err(e) => LocalResult {
            output: String::new(),
            exit_code: Some(1),
            error: Some(format!("todo_write serialize: {e}")),
            captured_network: vec![],
        },
    }
}

/// Read the agent's persisted todo list from `<sandbox>/todos.json`.
fn todo_read(sandbox: &std::path::Path) -> LocalResult {
    let path = sandbox.join("todos.json");
    let content = std::fs::read_to_string(&path).unwrap_or_else(|_| "[]".to_string());
    LocalResult {
        output: content,
        exit_code: Some(0),
        error: None,
        captured_network: vec![],
    }
}

fn meta_json(sandbox: &std::path::Path) -> String {
    let file_count = std::fs::read_dir(sandbox).map(|d| d.count()).unwrap_or(0);
    // Shell + user vary by platform (Windows has no SHELL/USER).
    let (shell, user) = if cfg!(windows) {
        (
            Some(bash_program()).filter(|b| b != "bash").or_else(|| std::env::var("COMSPEC").ok()).unwrap_or_else(|| "cmd.exe".into()),
            std::env::var("USERNAME").unwrap_or_default(),
        )
    } else {
        (
            std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into()),
            std::env::var("USER").unwrap_or_default(),
        )
    };
    let mut meta = serde_json::json!({
        "working_directory": sandbox.to_string_lossy(),
        "platform": std::env::consts::OS,
        "shell": shell,
        "user": user,
        "entry_count": file_count,
        "note": "Isolated sandbox for this task. Files here are private to this thread.",
    });
    if let Ok(ws) = std::env::var("STROBES_AI_WORKSPACE_ID") {
        meta["workspace_id"] = serde_json::Value::from(ws);
    }
    meta.to_string()
}

#[cfg(test)]
mod surface_marker_tests {
    use super::*;

    #[tokio::test]
    async fn quotes_pipes_and_several_commands() {
        let dir = std::env::temp_dir().join(format!("shell-{}", uuid::Uuid::new_v4()));
        let r = run_shell(r#"echo "one  two" > "a b.txt"; cat "a b.txt" | tr a-z A-Z; exit 3"#, &dir, None, None).await;
        assert!(r.output.contains("ONE  TWO"), "{:?} {:?}", r.output, r.error);
        assert_eq!(r.exit_code, Some(3));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn sandbox() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("strobes-cli-surface-test-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// strobes_pt._surface.is_local_host() is documented to read an explicit
    /// STROBES_SURFACE answer rather than infer one — without this, a local
    /// tool call only resolves correctly by falling through a "no marker
    /// present, assume local" default, which a stray inherited
    /// STROBES_SANDBOX=1 could silently defeat.
    #[tokio::test]
    async fn run_code_sets_the_cli_local_surface_marker() {
        let result = run_code("echo \"$STROBES_SURFACE\"", "bash", &sandbox(), None, None).await;
        assert_eq!(result.error, None, "unexpected error: {:?}", result.error);
        assert_eq!(result.output.trim(), "cli_local");
    }

    #[tokio::test]
    async fn run_shell_sets_the_cli_local_surface_marker() {
        // run_shell uses a LOGIN shell (`bash -lc`), which sources the user's
        // own profile and may add its own output — assert containment, not an
        // exact match, so this doesn't depend on the test environment's shell
        // profile being silent.
        let result = run_shell("echo \"STROBES_SURFACE=$STROBES_SURFACE\"", &sandbox(), None, None).await;
        assert_eq!(result.error, None, "unexpected error: {:?}", result.error);
        assert!(
            result.output.contains("STROBES_SURFACE=cli_local"),
            "expected STROBES_SURFACE=cli_local in output, got: {:?}",
            result.output
        );
    }
}

#[cfg(test)]
mod bound_sandbox_tests {
    use super::*;

    #[test]
    fn a_bound_thread_uses_its_own_directory() {
        bind_sandbox("bound-a", PathBuf::from("/tmp/a"));
        bind_sandbox("bound-b", PathBuf::from("/tmp/b"));
        assert_eq!(sandbox_dir_for(Some("bound-a")), PathBuf::from("/tmp/a"));
        assert_eq!(sandbox_dir_for(Some("bound-b")), PathBuf::from("/tmp/b"));
        assert_ne!(sandbox_dir_for(Some("other")), PathBuf::from("/tmp/a"));
    }
}
