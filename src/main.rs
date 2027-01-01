//! `strobes` — a Ratatui terminal client for Strobes Agents AI.
//!
//! Reuses the same `~/.config/strobes-ai/config.json` as the Python CLI, so
//! `strobes-ai login` configures this client too. The `chat` subcommand opens
//! an interactive Ratatui session that streams a remote agent run and executes
//! its tools locally (the user's machine is the sandbox).

mod analyzer_registry;
mod app;
mod commands;
mod mcp_serve;
mod markdown;
mod picker;
mod remote_wf_tui;

// Shared with the desktop app; `crate::api` & co. keep working through these.
use strobes_core::{api, auth, browser, cache, config, hooks, jobs, local, local_models, local_work, mcp, model_servers, pack, project, pulse, wsync};

use anyhow::{anyhow, Context, Result};
use clap::{Args, Parser, Subcommand};
use crossterm::event::{
    Event, EventStream, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind,
};
use futures_util::StreamExt;
use tokio::sync::mpsc;

use app::App;
use config::Config;

/// Capture mouse events so trackpad/wheel scroll reaches the transcript, and
/// enable bracketed paste so a file/folder dragged onto the terminal arrives as
/// a single `Event::Paste` we can act on immediately (auto-upload) instead of
/// waiting for the user to press Enter.
/// (Native click-drag selection still works while holding Option/Shift.)
pub fn enable_mouse() {
    let _ = crossterm::execute!(
        std::io::stdout(),
        crossterm::event::EnableMouseCapture,
        crossterm::event::EnableBracketedPaste,
    );
}

pub fn disable_mouse() {
    let _ = crossterm::execute!(
        std::io::stdout(),
        crossterm::event::DisableBracketedPaste,
        crossterm::event::DisableMouseCapture,
    );
}

/// Alert the user that a response finished, by writing terminal escape codes the
/// emulator interprets — cross-platform (macOS/Linux/Windows terminals) and no
/// external processes. Most terminals only surface these when the window is
/// unfocused. Tunables:
///   STROBES_AI_NOTIFY=off            disable entirely
///   STROBES_AI_NOTIFY_MIN_SECS=<n>   only notify for runs ≥ n seconds (default 4)
fn notify_response_done(secs: u64) {
    let disabled = std::env::var("STROBES_AI_NOTIFY")
        .map(|v| v.eq_ignore_ascii_case("off") || v == "0")
        .unwrap_or(false);
    let min = std::env::var("STROBES_AI_NOTIFY_MIN_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(4);
    if let Some(bytes) = notify_done_bytes(secs, disabled, min) {
        use std::io::Write;
        let mut out = std::io::stdout();
        let _ = out.write_all(&bytes);
        let _ = out.flush();
    }
}

/// The agent is blocked on the user (a question or an approval): notify
/// right away — this is exactly when someone who stepped away needs a ping.
fn notify_needs_you(what: &str) {
    let disabled = std::env::var("STROBES_AI_NOTIFY")
        .map(|v| v.eq_ignore_ascii_case("off") || v == "0")
        .unwrap_or(false);
    if disabled {
        return;
    }
    use std::io::Write;
    let what: String = what.chars().filter(|c| !c.is_control()).take(80).collect();
    let mut out = std::io::stdout();
    let _ = out.write_all(
        format!("\x07\x1b]9;Strobes Agents — {what}\x07\x1b]777;notify;Strobes Agents;{what}\x07").as_bytes(),
    );
    let _ = out.flush();
}

/// The escape bytes for a done-notification, or None when suppressed (disabled,
/// or the run was shorter than `min` seconds). BEL = universal attention;
/// OSC 9 = desktop notification (iTerm2/WezTerm/Windows Terminal); OSC 777 =
/// the notify form used by urxvt and others. Terminals ignore what they can't grok.
fn notify_done_bytes(secs: u64, disabled: bool, min: u64) -> Option<Vec<u8>> {
    if disabled || secs < min {
        return None;
    }
    let msg = "Strobes Agents — response ready";
    Some(
        format!("\x07\x1b]9;{msg}\x07\x1b]777;notify;Strobes Agents;response ready\x07")
            .into_bytes(),
    )
}

#[derive(Parser)]
#[command(
    name = "strobes",
    version,
    about = "Strobes Agents AI in your terminal",
    long_about = "Strobes Agents AI in your terminal.\n\n\
        Run `strobes` to start chatting, or `strobes \"scan example.com\"` to start with a prompt.\n\
        Inside the chat, type / for commands and ? for keyboard shortcuts.",
    after_help = "Examples:\n  \
        strobes                         start a new chat\n  \
        strobes \"find exposed admin panels on example.com\"\n  \
        strobes -c                      continue the last chat\n  \
        strobes -r                      pick a chat to resume\n  \
        strobes -p \"summarize findings\" print the answer and exit (scriptable)\n  \
        cat report.txt | strobes -p \"triage this\"",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Tenant to use for this run (defaults to the configured default tenant).
    #[arg(long, visible_alias = "profile", global = true)]
    tenant: Option<String>,
    /// Start the chat with this prompt (quotes optional).
    #[arg(value_name = "PROMPT")]
    prompt: Vec<String>,
    /// Continue the most recent chat.
    #[arg(short = 'c', long = "continue")]
    cont: bool,
    /// Resume a chat: pick from a list, or pass a thread id.
    #[arg(short = 'r', long, value_name = "THREAD", num_args = 0..=1, default_missing_value = "")]
    resume: Option<String>,
    /// Print mode: send the prompt, print the reply, and exit. Reads stdin too.
    #[arg(short = 'p', long)]
    print: bool,
    /// Use this workspace for the chat.
    #[arg(short = 'w', long, value_name = "ID")]
    workspace: Option<String>,
    /// Model id for the chat (see /model inside the chat).
    #[arg(short = 'm', long, value_name = "ID")]
    model: Option<i64>,
}

/// `strobes --tenant x status` must run the `status` subcommand, but clap
/// gives the trailing PROMPT positional priority once an option precedes the
/// subcommand. If the first bare word is a subcommand name, move it (and what
/// follows) to the front; the leading options are global, so they still apply.
fn subcommand_first(args: Vec<String>) -> Vec<String> {
    use clap::CommandFactory;
    let cmd = Cli::command();
    let is_sub = |w: &str| cmd.get_subcommands().any(|c| c.get_name() == w || c.get_all_aliases().any(|a| a == w));
    let mut i = 1;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            return args;
        }
        if a == "--tenant" || a == "--profile" {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            // Any other flag: the words after it are a prompt, not a command.
            return args;
        }
        if i > 1 && is_sub(a) {
            let mut out = vec![args[0].clone()];
            out.extend_from_slice(&args[i..]);
            out.extend_from_slice(&args[1..i]);
            return out;
        }
        return args;
    }
    args
}

/// A tool output squeezed to one capped line, for `strobes send` logs/JSON.
fn one_line(s: &str, limit: usize) -> String {
    let t = s.replace("\\n", " ").replace('\n', " ");
    if t.chars().count() > limit {
        format!("{}…", t.chars().take(limit).collect::<String>())
    } else {
        t
    }
}

/// Should `-p` read stdin into the prompt? With no prompt given, any
/// non-terminal stdin is the input. With a prompt, only a pipe that already
/// has data (`cat log | strobes -p "triage"`) — never a redirected file a
/// shell loop is reading from, nor an idle pipe that would block forever.
fn piped_stdin_ready(no_prompt: bool) -> bool {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        return false;
    }
    if no_prompt {
        return true;
    }
    #[cfg(unix)]
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        if libc::fstat(0, &mut st) != 0 || (st.st_mode & libc::S_IFMT) != libc::S_IFIFO {
            return false;
        }
        let mut pfd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        libc::poll(&mut pfd, 1, 200) > 0 && (pfd.revents & libc::POLLIN) != 0
    }
    #[cfg(not(unix))]
    false
}

/// How the interactive chat picks its thread at launch.
enum Launch {
    /// A fresh chat in the bound workspace (the default, like `claude`).
    Fresh,
    /// Reopen the most recent chat (`-c`).
    Continue,
    /// Show the workspace → thread pickers (`strobes chat`).
    Pick,
    /// Open the last chat with the resume list on top (`-r`).
    ResumeList,
    /// A specific thread (`-r <id>`, `--thread`).
    Thread(String),
}

#[derive(Subcommand)]
enum McpAction {
    /// Serve Strobes over MCP on stdin/stdout.
    Serve,
    /// Show configured MCP servers and their tools.
    List,
    /// Sign in to a hosted MCP server through the browser.
    Login { name: String },
    /// Forget that sign-in.
    Logout { name: String },
}

#[derive(Subcommand)]
enum ModelsCmd {
    /// Add a model server that speaks OpenAI's API (vLLM, llama.cpp, …). Asks for
    /// its API key, or takes it from STROBES_MODEL_API_KEY.
    Add {
        /// Such as http://localhost:8000/v1
        url: String,
        /// The model there; needed if it has several.
        name: Option<String>,
        /// Tokens it reads at once, if the server doesn't say.
        #[arg(long, value_name = "TOKENS")]
        context: Option<u64>,
    },
    /// Remove a model server, as `strobes models` names it.
    Remove { name: String },
}

#[derive(Subcommand)]
enum Cmd {
    /// Interactive chat TUI (default).
    Chat {
        #[arg(long, short)]
        thread: Option<String>,
        #[arg(long, short)]
        workspace: Option<String>,
        #[arg(long, short)]
        model: Option<i64>,
        /// Reasoning depth: low, medium, high, xhigh, max. Persists on the
        /// thread like the model, so it only needs setting once.
        #[arg(long, value_name = "LEVEL")]
        reasoning: Option<String>,
        /// Force the thread picker / create a new thread instead of resuming.
        #[arg(long)]
        new: bool,
    },
    /// Models on this computer for agents to run on, and your own model servers.
    Models {
        #[command(subcommand)]
        action: Option<ModelsCmd>,
    },
    /// Sign in through the browser (or `--key` to paste a MasterKey).
    Login {
        /// Paste a MasterKey instead of signing in through the browser.
        #[arg(long)]
        key: bool,
        /// Strobes URL to sign in to (default: your last one, else https://app.strobes.co).
        #[arg(long, value_name = "URL")]
        url: Option<String>,
        /// Web app URL, when it isn't the API host (e.g. http://localhost:3000).
        #[arg(long, value_name = "URL")]
        web_url: Option<String>,
        /// Deployment base URL, e.g. https://app.strobes.co (with --key).
        #[arg(long)]
        base_url: Option<String>,
        /// Organization UUID.
        #[arg(long)]
        org_id: Option<String>,
        /// 40-char MasterKey.
        #[arg(long)]
        master_key: Option<String>,
        /// Path style: blank/proxy = /api/v1, `direct` = bare /v1.
        #[arg(long)]
        deployment: Option<String>,
        /// Analyzer-registry ("maze") base URL, for `strobes cicd` — a
        /// separate host from base_url (e.g. https://maze.in.strobes.co).
        #[arg(long)]
        analyzer_registry_url: Option<String>,
        /// Skip the post-save connectivity check.
        #[arg(long)]
        no_verify: bool,
    },
    /// Forget this tenant's credentials.
    Logout,
    /// Run one prompt over many targets, several agents at a time.
    ///
    ///   strobes batch -f targets.txt -j 4 "Assess {target} for exposed admin panels"
    ///   echo -e "a.com\nb.com" | strobes batch "Recon {target}" --out recon/
    Batch {
        /// Prompt template; {target} is replaced by each target.
        prompt: String,
        /// File with one target per line (default: stdin). # comments skipped.
        #[arg(short = 'f', long)]
        file: Option<String>,
        /// How many agents run at once.
        #[arg(short = 'j', long, default_value_t = 3)]
        jobs: usize,
        /// Directory for <target>.md results and index.md.
        #[arg(long, default_value = "strobes-batch")]
        out: String,
        /// Workspace for every run (default: the bound one).
        #[arg(short = 'w', long)]
        workspace: Option<String>,
        /// Model id for every run.
        #[arg(short = 'm', long)]
        model: Option<i64>,
        /// Give up on a target after this many seconds.
        #[arg(long, default_value_t = 1800)]
        timeout: u64,
    },
    /// Call the Strobes API with your credentials (like `gh api`).
    ///
    /// Paths are relative to your organization unless they start with /v1/:
    ///   strobes api /cli/workspaces/
    ///   strobes api -X POST /cli/threads/create/ -d '{"title":"x"}'
    ///   strobes api /v1/organizations/{org}/master_key/
    Api {
        /// API path (org-relative, /v1/…, or a full URL; {org} is filled in).
        path: String,
        /// HTTP method.
        #[arg(short = 'X', long, default_value = "GET")]
        method: String,
        /// JSON body, @file, or @- for stdin.
        #[arg(short = 'd', long)]
        data: Option<String>,
        /// Query parameter key=value (repeatable).
        #[arg(short = 'q', long = "query", value_name = "KEY=VALUE")]
        query: Vec<String>,
        /// Print the body as-is (no pretty-printing).
        #[arg(long)]
        raw: bool,
    },
    /// MCP: `strobes mcp serve` runs Strobes as an MCP server (stdio) for
    /// Claude Code, Cursor, …; `strobes mcp list` shows the MCP servers the
    /// agent can use from here.
    ///
    ///   claude mcp add strobes -- strobes mcp serve
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },
    /// Skills: list · show <slug> · push <dir> · enable|disable <slug>.
    Skills { args: Vec<String> },
    /// Workspace memory: [search <q> · add <text> · rm <id>].
    Memory { args: Vec<String> },
    /// Recurring runs: [list · add <frequency> <HH:MM> <prompt> · pause|resume|run|rm <id>].
    Schedule { args: Vec<String> },
    /// Agent runs: [all · cancel <id>].
    Runs { args: Vec<String> },
    /// Workspace reports: [list · new <csv|threat|cve> · get <name>].
    Report { args: Vec<String> },
    /// List the specialist agents (use one with `--agent <id>` on send).
    Agents,
    /// Files a chat produced: <thread> [list · get|open <path> [--pdf]].
    Artifacts { thread: String, args: Vec<String> },
    /// Request/response behind evidence ids: <thread> <ev-…>…
    Evidence { thread: String, refs: Vec<String> },
    /// Update the CLI to the latest release (downloads + replaces the binary).
    Update {
        /// Reinstall even if already on the latest version.
        #[arg(long)]
        force: bool,
    },
    /// List configured tenants (the default is marked with ★).
    Tenants,
    /// Show AI credit usage (org total + per-workspace breakdown).
    Credits {
        /// Scope to a single workspace.
        #[arg(long, short)]
        workspace: Option<String>,
        /// Scope to a single chat thread.
        #[arg(long, short)]
        thread: Option<String>,
    },
    /// Show the active profile and connectivity.
    Status,
    /// Manage the sandbox pack — the bundled scanners + Python the agent runs with
    Pack {
        /// Download and install the pack for this platform
        #[arg(long)]
        install: bool,
        /// Base URL to fetch from (default: the Strobes bridge's pack release)
        #[arg(long)]
        url: Option<String>,
    },
    /// List remote workspaces.
    Workspaces,
    /// List your chat threads.
    Threads,
    /// Pick (or create) a workspace to bind, optionally downloading it locally.
    Bind {
        #[arg(long, short)]
        workspace: Option<String>,
        #[arg(long)]
        new: bool,
        #[arg(long, default_value = "CLI Workspace")]
        name: String,
        /// Also download the workspace files to a local folder.
        #[arg(long)]
        download: bool,
        #[arg(long)]
        dir: Option<String>,
    },
    /// Download a workspace's files to a local folder (binds the folder).
    Pull {
        #[arg(long, short)]
        workspace: Option<String>,
        #[arg(long)]
        dir: Option<String>,
    },
    /// Upload local file(s) to a workspace.
    Push {
        /// Local file paths to upload.
        files: Vec<String>,
        #[arg(long, short)]
        workspace: Option<String>,
        /// Destination dir/prefix inside the workspace (default: file name at root).
        #[arg(long)]
        dir: Option<String>,
    },
    /// Headless probe: connect, stream events to stdout, run local tools.
    /// Used to verify the WS + local-execution path without the TUI.
    Probe {
        #[arg(long, short)]
        thread: String,
        /// Optionally send a prompt on connect.
        #[arg(long)]
        send: Option<String>,
        /// Seconds to stay connected.
        #[arg(long, default_value = "200")]
        secs: u64,
        /// LLM model picker id (e.g. 4 = Haiku, 18 = Sonnet 4.6).
        #[arg(long, short)]
        model: Option<i64>,
        /// Reasoning depth: low, medium, high, xhigh, max. Persists on the
        /// thread like the model, so it only needs setting once.
        #[arg(long, value_name = "LEVEL")]
        reasoning: Option<String>,
    },
    /// Workflows: start one, watch it live, and control it. Its agents run their
    /// commands and browsers on this computer.
    Workflow {
        #[command(subcommand)]
        sub: WorkflowCmd,
    },
    /// Create a thread, send one message, stream the response to stdout, then exit.
    /// Useful for scripting and for launching orchestrator prompts that spawn sub-agents.
    Send {
        /// Message to send (the full prompt text).
        message: String,
        /// Attach the thread to this existing workspace ID.
        #[arg(long, short)]
        workspace: Option<String>,
        /// Create a new workspace with this name and attach the thread to it.
        #[arg(long)]
        new_workspace: Option<String>,
        /// Thread title (defaults to first 60 chars of the message).
        #[arg(long, short)]
        title: Option<String>,
        /// LLM model picker id.
        #[arg(long, short)]
        model: Option<i64>,
        /// Reasoning depth: low, medium, high, xhigh, max. Persists on the
        /// thread like the model, so it only needs setting once.
        #[arg(long, value_name = "LEVEL")]
        reasoning: Option<String>,
        /// Output format: text (default) or json.
        #[arg(long, default_value = "text", value_name = "FORMAT")]
        output: String,
        /// Do not prompt for human input on interrupts; fail immediately instead (CI-safe).
        #[arg(long)]
        non_interactive: bool,
        /// Abort after this many seconds if the agent has not finished.
        #[arg(long, value_name = "SECS")]
        timeout: Option<u64>,
        /// Exit 1 if any findings at or above this severity exist after the run
        /// (critical, high, medium, low).
        #[arg(long, value_name = "SEVERITY")]
        fail_on_findings: Option<String>,
        /// Pre-populate the agent's local sandbox from this ID.
        /// The sandbox is created at ~/.strobes-ai/sandboxes/<ID>/
        /// Copy your codebase there before calling this command so the
        /// agent can cat / grep / run scripts against it with local tools.
        #[arg(long, value_name = "ID")]
        sandbox_id: Option<String>,
        /// Select a specific system agent for this thread (e.g. pr_security_review_agent).
        /// Corresponds to the agent_id registered on the server.
        #[arg(long, value_name = "AGENT_ID")]
        agent: Option<String>,
    },
    /// List or export workspace findings (JSON / SARIF for CI integration).
    Findings {
        /// Workspace to query (defaults to the bound workspace).
        #[arg(long, short)]
        workspace: Option<String>,
        /// Output format: text (default), json, or sarif.
        #[arg(long, default_value = "text", value_name = "FORMAT")]
        format: String,
        /// Exit 1 if any findings at or above this severity exist
        /// (critical, high, medium, low).
        #[arg(long, value_name = "SEVERITY")]
        fail_on: Option<String>,
    },
    /// CI security scanning — SAST, SCA, DAST, and container image scanning.
    // Hidden from --help: superseded by `cicd` (direct containerized
    // analyzers, no LLM call) for new usage. Still fully functional for any
    // existing scripts/docs that already call `strobes ci`.
    #[command(hide = true)]
    Ci {
        #[command(subcommand)]
        sub: CiCmd,
    },
    /// Direct containerized-analyzer CI/CD scanning — SAST, SCA, container,
    /// IaC, and DAST via Strobes' own scanner images, no LLM call by
    /// default (see `strobes ci` for the agent-driven equivalent).
    Cicd {
        #[command(subcommand)]
        sub: CicdCmd,
    },
    /// Export thread transcripts from a workspace into a single folder.
    Export {
        /// Workspace to export (defaults to the bound workspace).
        #[arg(long, short)]
        workspace: Option<String>,
        /// Export only this thread instead of every thread in the workspace.
        #[arg(long, short)]
        thread: Option<String>,
        /// Destination folder (default: ./strobes-transcripts-<workspace>).
        #[arg(long)]
        dir: Option<String>,
        /// Output format: md (default) or json (raw persisted event stream).
        #[arg(long, default_value = "md", value_name = "FORMAT")]
        format: String,
        /// Markdown only: omit tool calls, tool output, thinking and task markers.
        #[arg(long)]
        messages_only: bool,
    },
}

#[derive(Subcommand)]
enum WorkflowCmd {
    /// List available workflow templates (built-in and custom:).
    Templates,
    /// Show the workflow currently attached to a workspace.
    Status {
        #[arg(long, short)]
        workspace: Option<String>,
    },
    /// Attach a workflow template to a workspace, start it on this computer, and
    /// open the live streaming TUI (use --no-watch to just start it).
    Attach {
        #[arg(long, short)]
        workspace: Option<String>,
        /// Template slug, e.g. "web-pentest" or "custom:my-template".
        /// Omit to pick interactively.
        #[arg(long, short)]
        template: Option<String>,
        /// Set a workflow variable (KEY=VALUE). Repeatable.
        #[arg(long, short = 'v', value_name = "KEY=VALUE")]
        var: Vec<String>,
        /// Start the workflow but do not open the live TUI (CI-safe).
        #[arg(long)]
        no_watch: bool,
    },
    /// Detach (cancel + remove) the workflow from a workspace.
    Detach {
        #[arg(long, short)]
        workspace: Option<String>,
        /// Skip the confirmation prompt (required for non-interactive/scripted use —
        /// without it, no stdin input reads as "no" and silently does nothing).
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Save the current workflow as a reusable custom template.
    Save {
        #[arg(long, short)]
        workspace: Option<String>,
        /// Display name for the template (gets a custom: prefix automatically).
        #[arg(long, short)]
        name: String,
        /// Template description.
        #[arg(long, short = 'd')]
        description: Option<String>,
        /// Emoji icon shown next to the template.
        #[arg(long, short = 'i', default_value = "🔒")]
        icon: String,
    },
    /// Delete a custom workflow template (only custom: slugs can be deleted).
    DeleteTemplate {
        /// Template slug, e.g. "custom:my-template".
        slug: String,
    },
    /// Pause the running workflow.
    Pause {
        #[arg(long, short)]
        workspace: Option<String>,
    },
    /// Resume a paused workflow.
    Resume {
        #[arg(long, short)]
        workspace: Option<String>,
    },
    /// Cancel the running or paused workflow.
    Cancel {
        #[arg(long, short)]
        workspace: Option<String>,
    },
    /// Restart the workflow (from the beginning, or from a specific phase).
    Restart {
        #[arg(long, short)]
        workspace: Option<String>,
        /// Restart from this phase key rather than from the beginning.
        #[arg(long)]
        from_phase: Option<String>,
    },
    /// Advance past a manual-gate phase.
    Advance {
        #[arg(long, short)]
        workspace: Option<String>,
    },
    /// Open the live streaming TUI for a workspace's workflow.
    Watch {
        #[arg(long, short)]
        workspace: Option<String>,
    },
}

#[derive(Subcommand)]
enum CiCmd {
    /// Run a SAST scan on a local directory using Strobes AI.
    ///
    /// Copies the target directory into a local sandbox, sends a default
    /// SAST prompt to the agent, streams the response, and prints a
    /// structured findings summary. Results can also be saved to a file.
    ///
    /// Examples:
    ///   strobes ci sast .
    ///   strobes ci sast ~/myapp --output json --output-file results.json
    ///   strobes ci sast ./src --fail-on high --timeout 600
    Sast {
        /// Directory to scan (defaults to current directory).
        #[arg(default_value = ".")]
        dir: String,
        /// Output format for the summary: text (default), json, or sarif.
        #[arg(long, default_value = "text", value_name = "FORMAT")]
        output: String,
        /// Save scan output to this file (in the chosen format).
        #[arg(long, short = 'o', value_name = "FILE")]
        output_file: Option<String>,
        /// Override the default SAST prompt with a custom one.
        #[arg(long, value_name = "TEXT")]
        prompt: Option<String>,
        /// Attach to an existing workspace by ID (creates a new one if omitted).
        #[arg(long, short, value_name = "UUID")]
        workspace: Option<String>,
        /// LLM model picker id.
        #[arg(long, short)]
        model: Option<i64>,
        /// Reasoning depth: low, medium, high, xhigh, max. Persists on the
        /// thread like the model, so it only needs setting once.
        #[arg(long, value_name = "LEVEL")]
        reasoning: Option<String>,
        /// Abort after this many seconds if the scan has not finished (default: 600).
        #[arg(long, default_value = "600", value_name = "SECS")]
        timeout: u64,
        /// Exit 1 if any findings at or above this severity exist
        /// (critical, high, medium, low).
        #[arg(long, value_name = "SEVERITY")]
        fail_on: Option<String>,
        /// Glob patterns to exclude from the sandbox copy (e.g. "*.lock").
        /// Repeatable. node_modules, .git, and common binary types are always excluded.
        #[arg(long, value_name = "PATTERN")]
        exclude: Vec<String>,
        /// Maximum total size of files to copy into the sandbox (MB, default 100).
        #[arg(long, default_value = "100", value_name = "MB")]
        max_mb: u64,
    },

    /// Scan dependencies for CVEs and use AI to determine true exploitability.
    ///
    /// Parses all supported manifest/lock files in the target directory,
    /// queries OSV.dev for known vulnerabilities (no API key required),
    /// builds the transitive dependency graph, then passes the results and
    /// the codebase to the agent for reachability analysis — so only CVEs
    /// that are genuinely reachable via your code are flagged as findings.
    ///
    /// Supported ecosystems: Python, Node.js, Go, Rust, Ruby, PHP, Java, .NET
    ///
    /// Examples:
    ///   strobes ci sca .
    ///   strobes ci sca ~/myapp --output json -o sca.json
    ///   strobes ci sca . --fail-on high --skip-ai
    ///   strobes ci sca . --min-severity medium
    Sca {
        /// Directory to scan (defaults to current directory).
        #[arg(default_value = ".")]
        dir: String,
        /// Output format: text (default), json, or sarif.
        #[arg(long, default_value = "text", value_name = "FORMAT")]
        output: String,
        /// Save output to this file (in the chosen format).
        #[arg(long, short = 'o', value_name = "FILE")]
        output_file: Option<String>,
        /// Attach to an existing workspace by ID.
        #[arg(long, short, value_name = "UUID")]
        workspace: Option<String>,
        /// LLM model picker id.
        #[arg(long, short)]
        model: Option<i64>,
        /// Reasoning depth: low, medium, high, xhigh, max. Persists on the
        /// thread like the model, so it only needs setting once.
        #[arg(long, value_name = "LEVEL")]
        reasoning: Option<String>,
        /// Abort AI analysis after this many seconds (default: 600).
        #[arg(long, default_value = "600", value_name = "SECS")]
        timeout: u64,
        /// Exit 1 if any findings at or above this severity exist.
        #[arg(long, value_name = "SEVERITY")]
        fail_on: Option<String>,
        /// Skip AI reachability analysis — report all CVEs directly.
        #[arg(long)]
        skip_ai: bool,
        /// Minimum CVE severity to include (default: low).
        #[arg(long, default_value = "low", value_name = "SEVERITY")]
        min_severity: String,
    },
    /// Scan a Docker image for OS-level and app-level CVEs using Strobes AI.
    ///
    /// Pulls the image, creates a temporary container to extract the package
    /// database (dpkg/apk/rpm) and any app-level manifests, queries OSV.dev
    /// for CVEs, then passes the results to the AI for reachability analysis.
    ///
    /// Requires Docker to be installed and running.
    ///
    /// Examples:
    ///   strobes ci container nginx:1.24
    ///   strobes ci container python:3.9-slim --skip-ai
    ///   strobes ci container myapp:latest --fail-on critical
    ///   strobes ci container ubuntu:20.04 --output json -o results.json
    Container {
        /// Docker image to scan (e.g. nginx:1.24, myapp:latest).
        image: String,
        /// Output format: text (default), json, or sarif.
        #[arg(long, default_value = "text", value_name = "FORMAT")]
        output: String,
        /// Save output to this file (in the chosen format).
        #[arg(long, short = 'o', value_name = "FILE")]
        output_file: Option<String>,
        /// Attach to an existing workspace by ID.
        #[arg(long, short, value_name = "UUID")]
        workspace: Option<String>,
        /// LLM model picker id.
        #[arg(long, short)]
        model: Option<i64>,
        /// Reasoning depth: low, medium, high, xhigh, max. Persists on the
        /// thread like the model, so it only needs setting once.
        #[arg(long, value_name = "LEVEL")]
        reasoning: Option<String>,
        /// Abort AI analysis after this many seconds (default: 600).
        #[arg(long, default_value = "600", value_name = "SECS")]
        timeout: u64,
        /// Exit 1 if any findings at or above this severity exist.
        #[arg(long, value_name = "SEVERITY")]
        fail_on: Option<String>,
        /// Skip AI reachability analysis — report all CVEs directly.
        #[arg(long)]
        skip_ai: bool,
        /// Minimum CVE severity to include (default: low).
        #[arg(long, default_value = "low", value_name = "SEVERITY")]
        min_severity: String,
        /// Target platform for multi-arch images (e.g. linux/amd64).
        #[arg(long, value_name = "PLATFORM")]
        platform: Option<String>,
    },

    /// Scan Infrastructure-as-Code files for security misconfigurations.
    ///
    /// Auto-detects Terraform, CloudFormation, Kubernetes, Helm, Dockerfile,
    /// Docker Compose, GitHub Actions, Ansible, and ARM templates. Copies only
    /// the IaC files into a sandbox and uses AI to find real misconfigurations.
    ///
    /// Examples:
    ///   strobes ci iac .
    ///   strobes ci iac ./infra --output json -o iac.json
    ///   strobes ci iac . --fail-on high
    ///   strobes ci iac . --only terraform --only kubernetes
    Iac {
        /// Directory to scan (defaults to current directory).
        #[arg(default_value = ".")]
        dir: String,
        /// Output format: text (default), json, or sarif.
        #[arg(long, default_value = "text", value_name = "FORMAT")]
        output: String,
        /// Save output to this file (in the chosen format).
        #[arg(long, short = 'o', value_name = "FILE")]
        output_file: Option<String>,
        /// Attach to an existing workspace by ID.
        #[arg(long, short, value_name = "UUID")]
        workspace: Option<String>,
        /// LLM model picker id.
        #[arg(long, short)]
        model: Option<i64>,
        /// Reasoning depth: low, medium, high, xhigh, max. Persists on the
        /// thread like the model, so it only needs setting once.
        #[arg(long, value_name = "LEVEL")]
        reasoning: Option<String>,
        /// Abort after this many seconds (default: 600).
        #[arg(long, default_value = "600", value_name = "SECS")]
        timeout: u64,
        /// Exit 1 if any findings at or above this severity exist.
        #[arg(long, value_name = "SEVERITY")]
        fail_on: Option<String>,
        /// Restrict scan to specific IaC types (repeatable).
        /// Values: terraform, cloudformation, kubernetes, helm,
        ///         dockerfile, compose, github-actions, ansible, arm
        #[arg(long, value_name = "TYPE")]
        only: Vec<String>,
    },

    /// Run a DAST scan against a live URL using Strobes AI.
    ///
    /// Sends the target URL to the agent which actively probes it via HTTP
    /// requests, browser navigation, and fuzzing. No files are copied —
    /// the target must be reachable from this machine.
    ///
    /// Examples:
    ///   strobes ci dast http://localhost:5000
    ///   strobes ci dast https://staging.myapp.com --output json -o dast.json
    ///   strobes ci dast http://localhost:3000 --cookie "session=abc123" --fail-on high
    ///   strobes ci dast http://app.local --scope /api --scope /admin
    Dast {
        /// Target base URL to scan (required).
        url: String,
        /// Output format: text (default), json, or sarif.
        #[arg(long, default_value = "text", value_name = "FORMAT")]
        output: String,
        /// Save scan output to this file (in the chosen format).
        #[arg(long, short = 'o', value_name = "FILE")]
        output_file: Option<String>,
        /// Override the default DAST prompt with a custom one.
        #[arg(long, value_name = "TEXT")]
        prompt: Option<String>,
        /// Cookie header value to include in all requests (e.g. "session=abc; csrf=xyz").
        #[arg(long, value_name = "COOKIE")]
        cookie: Option<String>,
        /// Bearer token for Authorization header.
        #[arg(long, value_name = "TOKEN")]
        bearer: Option<String>,
        /// Restrict crawl + testing to these path prefixes (e.g. /api). Repeatable.
        #[arg(long, value_name = "PATH")]
        scope: Vec<String>,
        /// Attach to an existing workspace by ID (creates a new one if omitted).
        #[arg(long, short, value_name = "UUID")]
        workspace: Option<String>,
        /// LLM model picker id.
        #[arg(long, short)]
        model: Option<i64>,
        /// Reasoning depth: low, medium, high, xhigh, max. Persists on the
        /// thread like the model, so it only needs setting once.
        #[arg(long, value_name = "LEVEL")]
        reasoning: Option<String>,
        /// Abort after this many seconds if the scan has not finished (default: 900).
        #[arg(long, default_value = "900", value_name = "SECS")]
        timeout: u64,
        /// Exit 1 if any findings at or above this severity exist
        /// (critical, high, medium, low).
        #[arg(long, value_name = "SEVERITY")]
        fail_on: Option<String>,
    },
}

/// Flags shared by every `strobes cicd <type>` subcommand: output rendering,
/// the fail-on gate, credential/image selection, and the opt-in AI-triage
/// step. Kept as one flattened struct rather than repeated per-variant,
/// since it's identical across all five scan types.
#[derive(Args, Debug, Clone)]
struct CicdCommon {
    /// Output format: text (default), json, sarif, csv, or html.
    #[arg(
        long,
        default_value = "text",
        value_name = "FORMAT",
        value_parser = ["text", "json", "sarif", "csv", "html"]
    )]
    output: String,
    /// Save scan output to this file (in the chosen format).
    #[arg(long, short = 'o', value_name = "FILE")]
    output_file: Option<String>,
    /// Exit 1 if any findings at or above this severity exist
    /// (critical, high, medium, low).
    #[arg(long, value_name = "SEVERITY")]
    fail_on: Option<String>,
    /// How long the minted ECR pull credentials should be valid for. Bumped
    /// automatically if a step runs past this (e.g. a slow `docker pull`).
    #[arg(long, default_value = "900", value_name = "SECS")]
    cred_duration: u64,
    /// Analyzer image tag to pull.
    #[arg(long, default_value = "latest", value_name = "TAG")]
    tag: String,
    /// After the deterministic scan, send its findings to an AI agent for
    /// reachability triage — same idea as `strobes ci <type>`, but as an
    /// opt-in second pass rather than the only path.
    #[arg(long)]
    ai_triage: bool,
    /// Attach the AI-triage step to an existing workspace by ID. Only used
    /// with --ai-triage.
    #[arg(long, short, value_name = "UUID")]
    workspace: Option<String>,
    /// LLM model picker id. Only used with --ai-triage.
    #[arg(long, short)]
    model: Option<i64>,
    /// Reasoning depth for the AI-triage step: low, medium, high, xhigh, max.
    #[arg(long, value_name = "LEVEL")]
    reasoning: Option<String>,
    /// Abort the AI-triage step after this many seconds (default: 600).
    #[arg(long, default_value = "600", value_name = "SECS")]
    ai_timeout: u64,
    /// Don't submit findings to the platform (submission is on by default
    /// for sast/sca — this is a purely local run, same as before this flag
    /// existed).
    #[arg(long)]
    no_submit: bool,
    /// Override/supply the asset identity used when submitting findings —
    /// a repo URL for sast/sca (auto-detected from `git remote get-url
    /// origin` in the scanned dir when omitted) or an image reference for
    /// container (defaults to the scanned `--image` itself). If neither an
    /// explicit value nor auto-detection works, submission is skipped with
    /// a warning rather than failing the scan.
    #[arg(long, value_name = "REF")]
    asset_ref: Option<String>,
    /// Fail the whole command (non-zero exit) if the platform doesn't
    /// verifiably ingest the submitted findings (default: warn only).
    #[arg(long)]
    strict_ingest: bool,
    /// How long to wait for the platform to finish ingesting submitted
    /// findings before giving up (default: 90s).
    #[arg(long, default_value = "90", value_name = "SECS")]
    verify_timeout: u64,
}

/// `strobes cicd <type>` — run Strobes' own containerized scanners directly
/// (pulled on the fly from the tenant's analyzer registry), with no LLM call
/// by default. The deterministic counterpart to `strobes ci <type>`, which
/// is agent-driven. Requires Docker and `analyzer_registry_url` configured
/// (`strobes login --analyzer-registry-url <url>`).
#[derive(Subcommand)]
enum CicdCmd {
    /// SAST scan via the strobessastanalyzer container (opengrep-based).
    ///
    /// Examples:
    ///   strobes cicd sast .
    ///   strobes cicd sast ./src --output sarif -o results.sarif
    ///   strobes cicd sast . --fail-on high
    Sast {
        /// Directory to scan (defaults to current directory).
        #[arg(default_value = ".")]
        dir: String,
        #[command(flatten)]
        common: CicdCommon,
    },
    /// Dependency/SCA scan via the `analyzers/dependency` container.
    ///
    /// The target must be a git repository — the analyzer checks out
    /// branches and reads the `origin` remote for asset metadata. A
    /// placeholder `origin` is added automatically if none exists.
    ///
    /// Examples:
    ///   strobes cicd sca .
    ///   strobes cicd sca ~/myapp --output json -o sca.json
    Sca {
        /// Git repository directory to scan (defaults to current directory).
        #[arg(default_value = ".")]
        dir: String,
        #[command(flatten)]
        common: CicdCommon,
    },
    /// Container image scan via the `analyzers/trivyanalyzer` container.
    ///
    /// The target image is scanned directly by Trivy inside the analyzer
    /// container (pulled by Trivy itself, not mounted) — it must be publicly
    /// reachable, or already present if scanning a local-only image.
    ///
    /// Examples:
    ///   strobes cicd container nginx:1.24
    ///   strobes cicd container myapp:latest --fail-on critical
    Container {
        /// Docker image to scan (e.g. nginx:1.24, myapp:latest).
        image: String,
        #[command(flatten)]
        common: CicdCommon,
    },
    /// IaC scan via the `analyzers/checkovanalyzer` container.
    ///
    /// KNOWN ISSUE: Checkov's own CLI returns a single object instead of a
    /// list when the target has only one IaC framework (e.g. pure
    /// Terraform), which crashes the analyzer's own output parser — the
    /// scan then silently reports zero findings. This command detects that
    /// signature and prints an explicit warning rather than reporting a
    /// clean scan.
    ///
    /// Examples:
    ///   strobes cicd iac .
    ///   strobes cicd iac ./infra --fail-on high
    Iac {
        /// Directory to scan (defaults to current directory).
        #[arg(default_value = ".")]
        dir: String,
        #[command(flatten)]
        common: CicdCommon,
    },
    /// DAST scan via the `analyzers/zapanalyzer` container (full OWASP ZAP).
    ///
    /// Runs ZAP's own bundled daemon inside the analyzer container — no
    /// separate ZAP instance needed.
    ///
    /// Examples:
    ///   strobes cicd dast http://localhost:5000
    ///   strobes cicd dast https://staging.myapp.com --activescan
    Dast {
        /// Target base URL to scan (required).
        url: String,
        /// Cookie header value to include in all requests.
        #[arg(long, value_name = "COOKIE")]
        cookie: Option<String>,
        /// Bearer token for the Authorization header.
        #[arg(long, value_name = "TOKEN")]
        bearer: Option<String>,
        /// Minutes to let ZAP's spider crawl before scanning (default 1).
        #[arg(short = 'm', long, default_value = "1", value_name = "MINS")]
        minutes: String,
        /// Perform an active scan (not just passive) — slower, more thorough.
        #[arg(long)]
        activescan: bool,
        /// Crawl with ZAP's AJAX spider (for JS-heavy SPAs).
        #[arg(long)]
        ajaxspider: bool,
        #[command(flatten)]
        common: CicdCommon,
    },
}

/// `strobes … | head` closes the pipe early, on which `println!` panics. That ends
/// the program quietly. Not by the signal for it: that also comes from the pipes to
/// programs started here, and one of those ending must not end this.
fn end_with_its_reader() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let said = info.payload().downcast_ref::<String>().map(String::as_str).unwrap_or("");
        if said.starts_with("failed printing to std") {
            std::process::exit(141);
        }
        before(info);
    }));
}

#[tokio::main]
async fn main() -> Result<()> {
    let result = run().await;
    // Results still on their way to the workspace.
    wsync::finish(std::time::Duration::from_secs(60)).await;
    mcp::stop_all();
    match result {
        Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) => std::process::exit(141),
        result => result,
    }
}

/// Where an option's value is in the arguments: which one, and from which byte of it
/// (`-m x`, `-mx`, `--model x`, `--model=x`).
fn option_at(args: &[String], short: &str, long: &[&str]) -> Option<(usize, usize)> {
    // What follows `--` is a prompt.
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    args[..end].iter().enumerate().skip(1).find_map(|(i, a)| {
        if (!short.is_empty() && a == short) || long.contains(&a.as_str()) {
            return (i + 1 < end).then_some((i + 1, 0));
        }
        if let Some(l) = long.iter().find(|l| a.starts_with(&format!("{l}="))) {
            return Some((i, l.len() + 1));
        }
        (!short.is_empty() && a.starts_with(short)).then(|| (i, short.len() + usize::from(a[short.len()..].starts_with('='))))
    })
}

/// `-m <name>` as `-m <id>`, for every command. A model on this computer is made
/// ready for it, and answered for while the command runs.
async fn with_model(mut args: Vec<String>, cfg: &Config) -> Result<Vec<String>> {
    let Some((at, from)) = option_at(&args, "-m", &["--model"]) else { return Ok(args) };
    let asked = args[at][from..].to_string();
    let number = asked.parse::<i64>().ok();
    // `watch -m 5` is minutes; an organization's own models begin at 1000.
    if number.is_some_and(|n| n < 1000) || asked.starts_with('-') {
        return Ok(args);
    }
    let tenant = option_at(&args, "", &["--tenant", "--profile"]).map_or_else(|| cfg.current_profile.clone(), |(i, from)| args[i][from..].to_string());
    let profile = cfg.profile_for(&tenant);
    if !profile.is_complete() {
        return Ok(args);
    }
    if number.is_none() {
        let client = api::ApiClient::new(profile.clone())?;
        let _ = client.load_models().await;
        let not_offered = local_models::offer(&client).await;
        let (id, name) = api::find_model(&asked).ok_or_else(|| match not_offered.iter().find(|(n, _)| n.to_lowercase().contains(&asked.to_lowercase())) {
            Some((name, why)) => anyhow!("{name} is on this computer, but {why}"),
            None => anyhow!("no model matches “{asked}” (`/model` in a chat lists them)"),
        })?;
        let id = if id < 0 {
            eprintln!("getting {} ready…", local_models::is_offered(&name).unwrap_or(&name));
            local_models::pick_offered(&profile, &name).await?
        } else {
            id
        };
        args[at].replace_range(from.., &id.to_string());
    }
    local_models::serve(&profile);
    Ok(args)
}

async fn run() -> Result<()> {
    end_with_its_reader();
    config::keep_private();
    let mut cfg = Config::load();
    let cli = Cli::parse_from(subcommand_first(with_model(std::env::args().collect(), &cfg).await?));
    // Select the tenant for this run without mutating the stored default.
    let tenant = cli.tenant.clone().unwrap_or_else(|| cfg.current_profile.clone());
    let profile = cfg.profile_for(&tenant);

    // Bare `strobes [PROMPT] [-c|-r|-p]` — the Claude Code-style entry point.
    if cli.cmd.is_none() {
        let mut prompt = cli.prompt.join(" ").trim().to_string();
        if cli.print {
            // Piped stdin is part of the prompt (`cat log | strobes -p "triage"`).
            use std::io::Read;
            if piped_stdin_ready(prompt.is_empty()) {
                let mut buf = String::new();
                let _ = std::io::stdin().read_to_string(&mut buf);
                if !buf.trim().is_empty() {
                    prompt = if prompt.is_empty() { buf } else { format!("{prompt}\n\n{buf}") };
                }
            }
            if prompt.trim().is_empty() {
                return Err(anyhow!("-p needs a prompt: strobes -p \"your question\""));
            }
            let ws = cli.workspace.clone().or_else(|| profile.workspace_id.clone());
            return cmd_send(&profile, prompt, ws, None, None, cli.model, None, "text", true, None, None, None, None, true).await;
        }
        let launch = match (&cli.resume, cli.cont) {
            (Some(t), _) if !t.is_empty() => Launch::Thread(t.clone()),
            (Some(_), _) => Launch::ResumeList,
            (None, true) => Launch::Continue,
            (None, false) => Launch::Fresh,
        };
        let initial = if prompt.is_empty() { None } else { Some(prompt) };
        {
            use std::io::IsTerminal;
            if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
                return Err(anyhow!(
                    "the chat needs an interactive terminal — for scripts use: strobes -p \"your prompt\""
                ));
            }
        }
        // First run: walk through login instead of erroring out, then
        // continue straight into the chat.
        let mut profile = profile;
        if !profile.is_complete() {
            println!("Welcome to Strobes Agents! Let's sign you in.\n");
            browser_login(&mut cfg, &tenant, None, None).await?;
            cfg = Config::load();
            profile = cfg.profile_for(&tenant);
            if !profile.is_complete() {
                return Err(anyhow!("login incomplete — run `strobes login` to try again"));
            }
            println!();
        }
        let mut terminal = ratatui::init();
        enable_mouse();
        let r = chat_flow(&mut terminal, &mut cfg, &tenant, profile, launch, cli.workspace.clone(), cli.model, None, initial).await;
        return settle_after_chat(&mut terminal, &mut cfg, &tenant, cli.model, r).await;
    }

    match cli.cmd.unwrap() {
        Cmd::Login { key, url, web_url, base_url, org_id, master_key, deployment, analyzer_registry_url, no_verify } => {
            // Any key-style flag (or --key) keeps the paste-a-MasterKey flow.
            if key || base_url.is_some() || org_id.is_some() || master_key.is_some() {
                cmd_login(&mut cfg, &tenant, base_url, org_id, master_key, deployment, analyzer_registry_url, no_verify).await
            } else {
                browser_login(&mut cfg, &tenant, url, web_url).await
            }
        }
        Cmd::Logout => cmd_logout(&mut cfg, &tenant),
        Cmd::Api { path, method, data, query, raw } => cmd_api(&profile, &path, &method, data, query, raw).await,
        Cmd::Batch { prompt, file, jobs, out, workspace, model, timeout } => {
            cmd_batch(&profile, &tenant, prompt, file, jobs, out, workspace, model, timeout).await
        }
        Cmd::Mcp { action: McpAction::Serve } => mcp_serve::serve(profile.clone(), tenant.clone()).await,
        Cmd::Mcp { action: McpAction::List } => {
            mcp::start_all();
            mcp::wait_ready(std::time::Duration::from_secs(20)).await;
            run_command_cli(&profile, "mcp", &[], None).await
        }
        Cmd::Mcp { action: McpAction::Login { name } } => {
            mcp::sign_in(&name, |page| {
                if open_browser(page) {
                    println!("Finish signing in to {name} in your browser. If it didn't open, go to:\n{page}");
                } else {
                    println!("Open this address to sign in to {name}:\n{page}");
                }
            })
            .await?;
            println!("Signed in to {name}.");
            Ok(())
        }
        Cmd::Mcp { action: McpAction::Logout { name } } => {
            strobes_core::mcp_auth::forget(&name)?;
            println!("Signed out of {name} on this computer.");
            Ok(())
        }
        Cmd::Skills { args } => run_command_cli(&profile, "skills", &args, None).await,
        Cmd::Memory { args } => run_command_cli(&profile, "memory", &args, None).await,
        Cmd::Schedule { args } => run_command_cli(&profile, "schedule", &args, None).await,
        Cmd::Runs { args } => run_command_cli(&profile, "runs", &args, None).await,
        Cmd::Report { args } => run_command_cli(&profile, "report", &args, None).await,
        Cmd::Agents => run_command_cli(&profile, "agent", &[], None).await,
        Cmd::Artifacts { thread, args } => run_command_cli(&profile, "artifacts", &args, Some(thread)).await,
        Cmd::Evidence { thread, refs } => run_command_cli(&profile, "evidence", &refs, Some(thread)).await,
        Cmd::Update { force } => cmd_update(force).await,
        Cmd::Tenants => cmd_tenants(&cfg),
        Cmd::Credits { workspace, thread } => cmd_credits(&profile, workspace, thread).await,
        Cmd::Status => cmd_status(&profile).await,
        Cmd::Pack { install, url } => {
            if let Some(u) = url {
                std::env::set_var("STROBES_PACK_URL", u);
            }
            if install {
                pack::install(None).await.map(|_| ())
            } else {
                // Default to reporting, so `strobes pack` is safe to run blind.
                println!("{}", pack::status_line());
                println!("triple      {}", pack::triple());
                println!("python      {}", pack::python_interpreter());
                if pack::find_pack().is_none() {
                    println!("\nInstall with: strobes pack --install");
                }
                Ok(())
            }
        }
        Cmd::Workspaces => cmd_workspaces(&profile).await,
        Cmd::Threads => cmd_threads(&profile).await,
        Cmd::Bind { workspace, new, name, download, dir } => {
            cmd_bind(&mut cfg, &tenant, profile, workspace, new, name, download, dir).await
        }
        Cmd::Pull { workspace, dir } => cmd_pull(&mut cfg, &profile, workspace, dir).await,
        Cmd::Push { files, workspace, dir } => cmd_push(&cfg, &profile, files, workspace, dir).await,
        Cmd::Models { action } => cmd_models(action).await,
        Cmd::Chat { thread, workspace, model, reasoning, new } => {
            let reasoning = reasoning;
            // Enter the alternate screen ONCE for the whole interactive flow
            // (pickers + chat) and restore ONCE, so switching between workspace,
            // thread, and chat never flashes the normal terminal.
            let mut terminal = ratatui::init();
            // Capture the mouse so trackpad/wheel scroll moves the transcript.
            // Native text selection/copy still works via Option/Shift-drag, and
            // ^Y copies the whole transcript.
            //
            // NOTE: we deliberately do NOT enable the kitty keyboard protocol
            // here. On terminals that support it, it changes ESC[-sequence
            // parsing and collides with SGR mouse reports — leaking raw scroll
            // sequences (e.g. `[<64;..M`) into the input. Newlines use Ctrl+J.
            enable_mouse();
            // `strobes chat` keeps the workspace → thread pickers; `--new`
            // jumps straight into a fresh chat, `--thread` into that one.
            let launch = match (thread, new) {
                (_, true) => Launch::Fresh,
                (Some(t), false) => Launch::Thread(t),
                (None, false) => Launch::Pick,
            };
            let r = chat_flow(&mut terminal, &mut cfg, &tenant, profile, launch, workspace, model, reasoning, None).await;
            settle_after_chat(&mut terminal, &mut cfg, &tenant, model, r).await
        }
        Cmd::Probe { thread, send, secs, model, reasoning } => cmd_probe(&profile, &thread, send, secs, model, reasoning).await,
        Cmd::Workflow { sub } => cmd_workflow(profile, sub, &tenant).await,
        Cmd::Send { message, workspace, new_workspace, title, model, reasoning, output, non_interactive, timeout, fail_on_findings, sandbox_id, agent } => {
            cmd_send(&profile, message, workspace, new_workspace, title, model, reasoning, &output, non_interactive, timeout, fail_on_findings, sandbox_id, agent, false).await
        }
        Cmd::Ci { sub } => match sub {
            CiCmd::Sast { dir, output, output_file, prompt, workspace, model, reasoning, timeout, fail_on, exclude, max_mb } => {
                cmd_scan_sast(&profile, dir, output, output_file, prompt, workspace, model, reasoning, timeout, fail_on, exclude, max_mb).await
            }
            CiCmd::Sca { dir, output, output_file, workspace, model, reasoning, timeout, fail_on, skip_ai, min_severity } => {
                cmd_scan_sca(&profile, dir, output, output_file, workspace, model, reasoning, timeout, fail_on, skip_ai, min_severity).await
            }
            CiCmd::Container { image, output, output_file, workspace, model, reasoning, timeout, fail_on, skip_ai, min_severity, platform } => {
                cmd_scan_container(&profile, image, output, output_file, workspace, model, reasoning, timeout, fail_on, skip_ai, min_severity, platform).await
            }
            CiCmd::Iac { dir, output, output_file, workspace, model, reasoning, timeout, fail_on, only } => {
                cmd_ci_iac(&profile, dir, output, output_file, workspace, model, reasoning, timeout, fail_on, only).await
            }
            CiCmd::Dast { url, output, output_file, prompt, cookie, bearer, scope, workspace, model, reasoning, timeout, fail_on } => {
                cmd_scan_dast(&profile, url, output, output_file, prompt, cookie, bearer, scope, workspace, model, reasoning, timeout, fail_on).await
            }
        },
        Cmd::Cicd { sub } => match sub {
            CicdCmd::Sast { dir, common } => cmd_cicd_sast(&profile, dir, common).await,
            CicdCmd::Sca { dir, common } => cmd_cicd_sca(&profile, dir, common).await,
            CicdCmd::Container { image, common } => cmd_cicd_container(&profile, image, common).await,
            CicdCmd::Iac { dir, common } => cmd_cicd_iac(&profile, dir, common).await,
            CicdCmd::Dast { url, cookie, bearer, minutes, activescan, ajaxspider, common } => {
                cmd_cicd_dast(&profile, url, cookie, bearer, minutes, activescan, ajaxspider, common).await
            }
        },
        Cmd::Findings { workspace, format, fail_on } => {
            cmd_findings(&profile, workspace, &format, fail_on).await
        }
        Cmd::Export { workspace, thread, dir, format, messages_only } => {
            cmd_export(&profile, workspace, thread, dir, &format, messages_only).await
        }
    }
}

/// After a chat closed, however it was opened: `/login` and `/logout` leave it to
/// run in the plain terminal, which this restores in any case.
async fn settle_after_chat(terminal: &mut ratatui::DefaultTerminal, cfg: &mut Config, tenant: &str, model: Option<i64>, mut r: Result<()>) -> Result<()> {
    // `/login` / `/logout` leave the TUI to run in the plain terminal.
    loop {
        let after = AFTER_CHAT.lock().unwrap().take();
        match after {
            Some(AfterChat::Login) => {
                disable_mouse();
                ratatui::restore();
                match browser_login(cfg, tenant, None, None).await {
                    Ok(()) => {
                        *cfg = Config::load();
                        let profile = cfg.profile_for(tenant);
                        *terminal = ratatui::init();
                        enable_mouse();
                        r = chat_flow(terminal, cfg, tenant, profile, Launch::Fresh, None, model, None, None).await;
                    }
                    Err(e) => {
                        eprintln!("  {e}");
                        return Ok(());
                    }
                }
            }
            Some(AfterChat::Logout) => {
                disable_mouse();
                ratatui::restore();
                let _ = crossterm::execute!(std::io::stdout(), crossterm::terminal::SetTitle(""));
                return cmd_logout(cfg, tenant);
            }
            None => break,
        }
    }
    disable_mouse();
    ratatui::restore();
    let _ = crossterm::execute!(std::io::stdout(), crossterm::terminal::SetTitle(""));
    r
}

/// Did the chat just closed ask to sign in or out? Whatever it was opened from
/// makes way.
pub fn leaves_after_chat() -> bool {
    AFTER_CHAT.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// The interactive chat flow: pick a workspace → thread (unless given), persist
/// the binding, then run the chat UI — all on one already-initialized terminal.
async fn chat_flow(
    terminal: &mut ratatui::DefaultTerminal,
    cfg: &mut Config,
    tenant: &str,
    mut profile: config::Profile,
    launch: Launch,
    workspace: Option<String>,
    model: Option<i64>,
    reasoning: Option<String>,
    prompt: Option<String>,
) -> Result<()> {
    // An empty chat left over from the last launch is reused instead of
    // piling up blank threads — but only if it belongs to the same workspace.
    let reusable = match &workspace {
        Some(w) if profile.workspace_id.as_deref() != Some(w.as_str()) => None,
        _ => profile.thread_id.clone(),
    };
    if let Some(w) = &workspace {
        profile.workspace_id = Some(w.clone());
    }
    require_complete(&profile)?;
    // `initial_msg` is auto-sent on connect (the launch prompt, or a new
    // workspace's setup prompt).
    let mut initial_msg: Option<String> = prompt;
    let open_resume = matches!(launch, Launch::ResumeList);
    let thread_id = match launch {
        Launch::Thread(t) => t,
        // The last chat only if it belongs to the workspace asked for.
        Launch::Continue => match reusable.clone() {
            Some(t) => t,
            None => fresh_thread(terminal, &profile, None).await?,
        },
        Launch::Fresh => fresh_thread(terminal, &profile, reusable.as_deref()).await?,
        Launch::ResumeList => match reusable.clone() {
            Some(t) => t,
            None => fresh_thread(terminal, &profile, None).await?,
        },
        Launch::Pick => {
            // Esc on the thread picker steps back to the workspace picker; Esc on
            // the workspace picker (or ^C anywhere) quits cleanly.
            let ws_flag = workspace.is_some();
            loop {
                if !ws_flag {
                    match resolve_workspace_interactive(terminal, tenant, &profile, cfg).await? {
                        WsChoice::Pick(w) => {
                            // Count this open for "recent" ranking next time.
                            if let Some(id) = &w {
                                let _ = cfg.change(|c| c.record_workspace_open(id));
                            }
                            profile.workspace_id = w;
                        }
                        WsChoice::Created { id, setup_thread, prompt } => {
                            let _ = cfg.change(|c| c.record_workspace_open(&id));
                            profile.workspace_id = Some(id);
                            if let Some(t) = setup_thread {
                                // Jump straight into the setup chat with the prompt.
                                initial_msg = prompt;
                                break t;
                            }
                            // No setup thread → fall through to the thread picker.
                        }
                        WsChoice::Quit => return Ok(()),
                    }
                }
                match resolve_thread_interactive(terminal, tenant, &profile).await? {
                    ThreadChoice::Pick(t) => break t,
                    ThreadChoice::Quit => return Ok(()),
                    // No workspace picker to go back to when --workspace was given.
                    ThreadChoice::Back if ws_flag => return Ok(()),
                    ThreadChoice::Back => continue,
                }
            }
        }
    };
    // Persist the binding to the selected tenant's profile.
    {
        let _ = cfg.change(|c| {
            let p = c.profile_mut(tenant);
            p.thread_id = Some(thread_id.clone());
            if profile.workspace_id.is_some() {
                p.workspace_id = profile.workspace_id.clone();
            }
        });
    }
    run_chat(terminal, tenant, profile, thread_id, model, reasoning, initial_msg, open_resume).await
}

/// A new chat thread in the profile's workspace, created behind the loader.
/// `reuse` is the last thread this profile opened: if nobody ever sent a
/// message in it, open that instead of creating yet another empty thread.
async fn fresh_thread(
    terminal: &mut ratatui::DefaultTerminal,
    profile: &config::Profile,
    reuse: Option<&str>,
) -> Result<String> {
    let client = api::ApiClient::new(profile.clone())?;
    picker::with_loader(terminal, "Starting chat", async {
        if let Some(t) = reuse {
            if let Ok(h) = client.get_thread_history(t, 1).await {
                if h.messages.is_empty() && h.active_run.is_none() {
                    return Ok(t.to_string());
                }
            }
        }
        client.create_thread("CLI session", profile.workspace_id.as_deref(), None).await
    })
    .await
}

/// Show a workspace picker over the available workspaces and return the chosen
/// workspace id. A leading "No workspace" entry (and an empty list) yields None,
/// leaving the chat unscoped. The currently-bound workspace is marked with ✓.
/// First-screen workspace choice. Esc/^C both quit the app cleanly (there's no
/// earlier screen to step back to).
enum WsChoice {
    Pick(Option<String>),
    /// A freshly-created workspace: bind it, open its setup thread, and send the
    /// optional setup prompt as the first message.
    Created {
        id: String,
        setup_thread: Option<String>,
        prompt: Option<String>,
    },
    Quit,
}

/// One-line "authenticated …" subtitle shown under the banner art.
fn auth_line(p: &config::Profile, tenant: &str) -> String {
    let org = if p.org_id.len() > 8 { &p.org_id[..8] } else { &p.org_id };
    format!("✔ authenticated · tenant: {tenant} · {} · org {org}", p.base_url)
}

/// Order workspaces most-opened then most-recent (never-opened keep server order).
fn sort_ws_by_recency(workspaces: &mut [api::Workspace], cfg: &Config) {
    workspaces.sort_by(|a, b| {
        cfg.workspace_open_count(&b.id)
            .cmp(&cfg.workspace_open_count(&a.id))
            .then(cfg.workspace_last_opened(&b.id).cmp(&cfg.workspace_last_opened(&a.id)))
    });
}

/// Build the workspace picker's live snapshot: two fixed rows ("New" /
/// "No workspace") then one row per workspace, with ids + has-workflow flags
/// parallel to the labels. `wf_states` may be empty (cache render, no badges yet).
fn build_ws_live_list(
    workspaces: &[api::Workspace],
    wf_states: &[Option<api::WorkflowState>],
    cur: Option<&str>,
    cfg: &Config,
    auth: &str,
) -> picker::LiveList {
    let mut labels = vec![
        "➕  New workspace".to_string(),
        "↪  No workspace (all threads)".to_string(),
    ];
    let mut ids = vec!["__new__".to_string(), "__none__".to_string()];
    let mut flags = vec![false, false];
    for (idx, w) in workspaces.iter().enumerate() {
        let wf = wf_states.get(idx).and_then(|s| s.as_ref());
        let name = if w.name.is_empty() { "(unnamed)" } else { &w.name };
        let mark = if Some(w.id.as_str()) == cur { "  ✓" } else { "" };
        let count = cfg.workspace_open_count(&w.id);
        let recent = if count > 0 { format!("  · ↻ ×{count}") } else { String::new() };
        let wf_badge = match wf.map(|s| s.status.as_str()) {
            Some("running") => "  ⚙ running",
            Some("paused") => "  ⚙ paused",
            Some("pending") => "  ⚙ pending",
            Some("failed") => "  ⚙ failed",
            Some("completed") => "  ⚙ done",
            _ => "",
        };
        labels.push(format!("{name}   [{}]{mark}{recent}{wf_badge}", w.status));
        ids.push(w.id.clone());
        flags.push(wf.is_some());
    }
    picker::LiveList { labels, ids, flags, auth: auth.to_string() }
}

async fn resolve_workspace_interactive(
    terminal: &mut ratatui::DefaultTerminal,
    tenant: &str,
    profile: &config::Profile,
    cfg: &Config,
) -> Result<WsChoice> {
    require_complete(profile)?;
    let auth = auth_line(profile, tenant);
    let client = api::ApiClient::new(profile.clone())?;
    // Tab hint shown as a context line below the auth banner.
    let auth_with_hint = format!("{auth}\n↹ Tab on a workspace: open live workflow TUI");
    let cur = profile.workspace_id.clone();

    // Seed the picker from cache so it's actionable INSTANTLY (cold cache → just
    // the New / No-workspace rows). Badges (workflow state) fill in after the
    // background refetch.
    let initial = {
        let mut cached = cache::load_workspaces(tenant).unwrap_or_default();
        sort_ws_by_recency(&mut cached, cfg);
        build_ws_live_list(&cached, &[], cur.as_deref(), cfg, &auth_with_hint)
    };
    let (tx, rx) = tokio::sync::watch::channel(initial);

    // Refetch in the BACKGROUND — never blocks the user. Pull the live list +
    // per-workspace workflow badges, publish them to the picker, and refresh the
    // on-disk cache. If the user has already selected, the picker has returned
    // and this send is simply dropped (no UI rewrite).
    {
        let profile = profile.clone();
        let tenant = tenant.to_string();
        let auth = auth_with_hint.clone();
        let cur = cur.clone();
        tokio::spawn(async move {
            let client = match api::ApiClient::new(profile) { Ok(c) => c, Err(_) => return };
            let mut workspaces = match client.list_workspaces().await { Ok(w) => w, Err(_) => return };
            let cfg = Config::load();
            sort_ws_by_recency(&mut workspaces, &cfg);
            cache::save_workspaces(&tenant, &workspaces);
            let wf_states: Vec<Option<api::WorkflowState>> = {
                let futs: Vec<_> = workspaces.iter().map(|w| client.workspace_workflow(&w.id)).collect();
                futures_util::future::join_all(futs).await.into_iter().map(|r| r.ok().flatten()).collect()
            };
            let list = build_ws_live_list(&workspaces, &wf_states, cur.as_deref(), &cfg, &auth);
            let _ = tx.send(list);
        });
    }

    loop {
        match picker::select_live(terminal, "Select a workspace", rx.clone()).await? {
            picker::LiveNav::Item { id, .. } => match id.as_str() {
                "__new__" => {
                    // Ask for a name + optional setup prompt; Esc on the name
                    // cancels back to the picker.
                    let name = match picker::prompt_text(terminal, "New workspace — name", "", &auth).await? {
                        Some(n) => n.trim().to_string(),
                        None => continue,
                    };
                    let name = if name.is_empty() { "CLI Workspace".to_string() } else { name };
                    let prompt = picker::prompt_text(
                        terminal,
                        "Setup prompt — what should this workspace do? (optional)",
                        "",
                        &auth,
                    )
                    .await?
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty());
                    let (id, setup_thread) =
                        picker::with_loader(terminal, "Creating workspace", client.create_workspace(&name)).await?;
                    return Ok(WsChoice::Created { id, setup_thread, prompt });
                }
                "__none__" => return Ok(WsChoice::Pick(None)),
                other => return Ok(WsChoice::Pick(Some(other.to_string()))),
            },
            // Tab on a workspace row with a live workflow → open the Watch TUI.
            picker::LiveNav::Shortcut { id, flag } => {
                if flag && id != "__new__" && id != "__none__" {
                    let _ = remote_wf_tui::run(terminal, &client, id, profile.clone(), tenant.to_string()).await;
                    if leaves_after_chat() {
                        return Ok(WsChoice::Quit);
                    }
                    terminal.clear()?;
                }
                // else: Tab on New / No-workspace / a workflow-less row — ignore.
            }
            // Esc on the first screen quits cleanly (no prior screen to return to).
            picker::LiveNav::Back | picker::LiveNav::Quit => return Ok(WsChoice::Quit),
        }
    }
}

/// Second-screen thread choice. Esc steps back to the workspace picker; ^C quits.
enum ThreadChoice {
    Pick(String),
    Back,
    Quit,
}

/// Show a thread picker (with a "new thread" option) and return the chosen
/// thread id, creating one via REST if requested.
/// Build the thread picker's live snapshot: a "New thread" row then one row per
/// thread, with thread ids parallel to the labels.
fn build_threads_live_list(threads: &[api::Thread], auth: &str) -> picker::LiveList {
    let mut labels = vec!["➕  New thread".to_string()];
    let mut ids = vec!["__new__".to_string()];
    let mut flags = vec![false];
    for t in threads {
        let title = if t.title.is_empty() { "(untitled)".to_string() } else { t.title.clone() };
        let last = if t.last_message.is_empty() {
            String::new()
        } else {
            format!("  — {}", trunc(&t.last_message, 50))
        };
        labels.push(format!("{title}   [{}]{last}", t.status));
        ids.push(t.id.clone());
        flags.push(false);
    }
    picker::LiveList { labels, ids, flags, auth: auth.to_string() }
}

async fn resolve_thread_interactive(
    terminal: &mut ratatui::DefaultTerminal,
    tenant: &str,
    profile: &config::Profile,
) -> Result<ThreadChoice> {
    require_complete(profile)?;
    let auth = auth_line(profile, tenant);
    let client = api::ApiClient::new(profile.clone())?;
    let ws_scope = profile.workspace_id.clone();

    // Instant paint from cached threads (and the workspace name, if cached) so
    // the user can act right away; the fresh list + full stats subtitle land via
    // the background refetch below.
    let initial = {
        let cached = cache::load_threads(tenant, ws_scope.as_deref()).unwrap_or_default();
        let subtitle = match ws_scope.as_deref() {
            Some(id) => {
                let name = cache::load_workspaces(tenant)
                    .and_then(|ws| ws.into_iter().find(|w| w.id == id).map(|w| w.name))
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| format!("{}…", &id[..8.min(id.len())]));
                format!("{auth}\n⊞ workspace: {name}")
            }
            None => format!("{auth}\n⊞ workspace: (none — all threads)"),
        };
        build_threads_live_list(&cached, &subtitle)
    };
    let (tx, rx) = tokio::sync::watch::channel(initial);

    // Background refetch — never blocks. Pulls threads (+ the workspace's name
    // and headline stats), publishes to the picker, and refreshes the cache.
    {
        let profile = profile.clone();
        let tenant = tenant.to_string();
        let auth = auth.clone();
        let ws_scope = ws_scope.clone();
        tokio::spawn(async move {
            let client = match api::ApiClient::new(profile) { Ok(c) => c, Err(_) => return };
            let threads = match client.list_threads(ws_scope.as_deref()).await { Ok(t) => t, Err(_) => return };
            cache::save_threads(&tenant, ws_scope.as_deref(), &threads);
            let subtitle = match ws_scope.as_deref() {
                Some(id) => {
                    let (workspaces, (credits, findings, files)) =
                        tokio::join!(client.list_workspaces(), fetch_workspace_stats(&client, id));
                    let name = workspaces
                        .ok()
                        .and_then(|ws| ws.into_iter().find(|w| w.id.as_str() == id).map(|w| w.name))
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| format!("{}…", &id[..8.min(id.len())]));
                    let stats = format!(
                        "{} threads  ·  ◈ {credits:.2} credits  ·  ⚠ {findings} findings  ·  {files} files",
                        threads.len()
                    );
                    format!("{auth}\n⊞ workspace: {name}\n{stats}")
                }
                None => format!("{auth}\n⊞ workspace: (none — all threads)"),
            };
            let _ = tx.send(build_threads_live_list(&threads, &subtitle));
        });
    }

    match picker::select_live(terminal, "Select a thread", rx.clone()).await? {
        picker::LiveNav::Item { id, .. } if id == "__new__" => {
            let id = picker::with_loader(
                terminal,
                "Creating thread",
                client.create_thread("CLI session", profile.workspace_id.as_deref(), None),
            )
            .await?;
            Ok(ThreadChoice::Pick(id))
        }
        picker::LiveNav::Item { id, .. } => Ok(ThreadChoice::Pick(id)),
        picker::LiveNav::Back | picker::LiveNav::Shortcut { .. } => Ok(ThreadChoice::Back),
        picker::LiveNav::Quit => Ok(ThreadChoice::Quit),
    }
}

async fn cmd_bind(
    cfg: &mut Config,
    tenant: &str,
    profile: config::Profile,
    workspace: Option<String>,
    new: bool,
    name: String,
    download: bool,
    dir: Option<String>,
) -> Result<()> {
    require_complete(&profile)?;
    let client = api::ApiClient::new(profile.clone())?;

    let ws_id = if new {
        let (id, _setup) = client.create_workspace(&name).await?;
        println!("✔ created workspace {id} ({name})");
        id
    } else if let Some(w) = workspace {
        w
    } else {
        let workspaces = client.list_workspaces().await?;
        if workspaces.is_empty() {
            return Err(anyhow!("no workspaces — use --new to create one"));
        }
        let labels: Vec<String> = workspaces
            .iter()
            .map(|w| format!("{}   [{}]", if w.name.is_empty() { "(unnamed)" } else { &w.name }, w.status))
            .collect();
        match picker::select("Select a workspace", &labels).await? {
            picker::Nav::Item(i) => workspaces[i].id.clone(),
            _ => return Ok(()),
        }
    };

    cfg.change(|c| c.profile_mut(tenant).workspace_id = Some(ws_id.clone()))?;
    println!("✔ bound workspace {ws_id}");

    if download {
        download_workspace(cfg, &profile, &ws_id, dir).await?;
    } else {
        println!("(run `strobes pull` to download its files locally)");
    }
    Ok(())
}

async fn cmd_pull(
    cfg: &mut Config,
    profile: &config::Profile,
    workspace: Option<String>,
    dir: Option<String>,
) -> Result<()> {
    require_complete(profile)?;
    let ws_id = workspace
        .or_else(|| profile.workspace_id.clone())
        .ok_or_else(|| anyhow!("no workspace — pass --workspace <UUID> or run `bind` first"))?;
    download_workspace(cfg, profile, &ws_id, dir).await
}

async fn cmd_push(
    cfg: &Config,
    profile: &config::Profile,
    files: Vec<String>,
    workspace: Option<String>,
    dir: Option<String>,
) -> Result<()> {
    require_complete(profile)?;
    if files.is_empty() {
        return Err(anyhow!("nothing to upload — usage: strobes push <file…> [--workspace <id>] [--dir <dest>]"));
    }
    let ws = workspace
        .or_else(|| profile.workspace_id.clone())
        .ok_or_else(|| anyhow!("no workspace — pass --workspace <UUID> or run `bind` first"))?;
    let client = api::ApiClient::new(profile.clone())?;
    let prefix = dir
        .map(|d| format!("{}/", d.trim_matches('/')))
        .filter(|d| d.len() > 1)
        .unwrap_or_default();
    let sync_roots = workspace_sync_roots(cfg, &ws);
    for f in &files {
        let dest = upload_one(&client, &ws, f, &prefix, &sync_roots).await?;
        println!("✔ {f} → {dest}");
    }
    for root in &sync_roots {
        println!("↕ mirrored into {}", root.display());
    }
    println!("done — {} file(s) → workspace {}", files.len(), &ws[..8.min(ws.len())]);
    Ok(())
}

/// Read a local file and upload it to `ws` under `prefix`. Returns the dest path.
///
/// After the remote upload, the file is mirrored into each of `sync_roots`
/// (the active workspace sandbox and/or a bound local folder) at `dest`, so the
/// local copy the agent sees stays in sync — unless the source already *is*
/// that file.
async fn upload_one(
    client: &api::ApiClient,
    ws: &str,
    local: &str,
    prefix: &str,
    sync_roots: &[std::path::PathBuf],
) -> Result<String> {
    let path = std::path::Path::new(local);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("bad file name: {local}"))?;
    let bytes = std::fs::read(path).map_err(|e| anyhow!("read {local}: {e}"))?;
    let dest = format!("{prefix}{name}");
    client.upload_workspace_file(ws, &dest, bytes.clone()).await?;
    for root in sync_roots {
        mirror_into_folder(root, &dest, path, &bytes);
    }
    Ok(dest)
}

/// Max number of files a single drag-and-drop upload will expand to, so an
/// accidentally-dropped huge tree can't kick off thousands of uploads. Past
/// this the drop is refused with a hint to narrow it or use `strobes push`.
const MAX_DRAG_UPLOAD_FILES: usize = 500;

/// Directory/file names skipped when a dropped folder is expanded — VCS
/// metadata, dependency/build caches and OS cruft that must never be uploaded.
fn is_ignored_upload_name(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".hg" | ".svn" | "node_modules" | "target" | "__pycache__"
            | ".venv" | "venv" | ".mypy_cache" | ".pytest_cache" | ".DS_Store"
            | "dist" | "build" | ".next" | ".idea" | ".vscode" | ".cache"
    )
}

/// Expand dropped paths into concrete `(local_file, dest_prefix)` upload
/// entries. A plain file uploads at the workspace root (empty prefix → dest is
/// just its name). A dropped folder is walked recursively and each file keeps
/// its path relative to the folder's PARENT, so dropping `~/proj` yields
/// `proj/src/main.rs`, `proj/README.md`, … Ignored dirs/files (see
/// `is_ignored_upload_name`) are skipped. Errors if the total exceeds
/// `MAX_DRAG_UPLOAD_FILES`.
fn collect_upload_entries(
    paths: &[std::path::PathBuf],
) -> Result<Vec<(std::path::PathBuf, String)>> {
    let mut out: Vec<(std::path::PathBuf, String)> = Vec::new();
    for p in paths {
        if p.is_file() {
            out.push((p.clone(), String::new()));
        } else if p.is_dir() {
            let base = p.parent().unwrap_or_else(|| std::path::Path::new(""));
            walk_dir_for_upload(p, base, &mut out)?;
        }
        if out.len() > MAX_DRAG_UPLOAD_FILES {
            return Err(anyhow!(
                "too many files to drop at once (> {MAX_DRAG_UPLOAD_FILES}) — \
                 narrow the folder or use `strobes push`"
            ));
        }
    }
    Ok(out)
}

/// Recursive worker for `collect_upload_entries`. `base` is the ancestor the
/// dest path is made relative to (the dropped folder's parent), so the folder's
/// own name is preserved as the top-level prefix in the workspace.
fn walk_dir_for_upload(
    dir: &std::path::Path,
    base: &std::path::Path,
    out: &mut Vec<(std::path::PathBuf, String)>,
) -> Result<()> {
    let rd = std::fs::read_dir(dir).map_err(|e| anyhow!("read dir {}: {e}", dir.display()))?;
    // Stable order so uploads (and the progress readout) are deterministic.
    let mut children: Vec<std::path::PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    children.sort();
    for path in children {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if is_ignored_upload_name(&name) {
            continue;
        }
        if path.is_dir() {
            walk_dir_for_upload(&path, base, out)?;
        } else if path.is_file() {
            // dest prefix = the file's parent relative to `base`, '/'-joined
            // with a trailing '/'. `upload_one` appends the file name.
            let prefix = path
                .parent()
                .and_then(|par| par.strip_prefix(base).ok())
                .map(|rel| {
                    let s = rel.to_string_lossy().replace('\\', "/");
                    if s.is_empty() { String::new() } else { format!("{s}/") }
                })
                .unwrap_or_default();
            out.push((path, prefix));
        }
        if out.len() > MAX_DRAG_UPLOAD_FILES {
            return Err(anyhow!(
                "too many files to drop at once (> {MAX_DRAG_UPLOAD_FILES}) — \
                 narrow the folder or use `strobes push`"
            ));
        }
    }
    Ok(())
}

/// Background multi-file/folder upload: uploads each `(file, prefix)` entry,
/// streaming live progress to the UI via `AppEvent::Progress` (status-bar
/// spinner) and a final summary via `AppEvent::Notice`. Mirrors each file into
/// the workspace sync roots (sandbox + bound folder) exactly like a single-file
/// upload. Runs off the render loop so the UI stays responsive during a big drop.
async fn upload_entries_task(
    profile: config::Profile,
    ws: String,
    entries: Vec<(std::path::PathBuf, String)>,
    tx: mpsc::UnboundedSender<pulse::AppEvent>,
) {
    let client = match api::ApiClient::new(profile) {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(pulse::AppEvent::Progress(None));
            let _ = tx.send(pulse::AppEvent::Error(format!("upload failed: {e}")));
            return;
        }
    };
    let sync_roots = workspace_sync_roots(&Config::load(), &ws);
    let total = entries.len();
    // Pre-measure each file so the progress line can show bytes + a true %.
    let sizes: Vec<u64> = entries
        .iter()
        .map(|(p, _)| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
        .collect();
    let total_bytes: u64 = sizes.iter().sum();
    let mut done_bytes: u64 = 0;
    let (mut ok, mut failed) = (0usize, 0usize);
    let mut uploaded: Vec<String> = Vec::new();
    for (i, (path, prefix)) in entries.iter().enumerate() {
        let shown = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        // % reflects bytes completed so far (not counting the in-flight file),
        // so it only ever moves forward as each file finishes.
        let pct = if total_bytes > 0 {
            (done_bytes as f64 / total_bytes as f64 * 100.0).round() as u64
        } else {
            (i as f64 / total.max(1) as f64 * 100.0).round() as u64
        };
        let _ = tx.send(pulse::AppEvent::Progress(Some(format!(
            "⬆ {}/{total} · {}/{} ({pct}%) — {prefix}{shown}",
            i + 1,
            fmt_bytes(done_bytes),
            fmt_bytes(total_bytes),
        ))));
        let local = path.to_string_lossy().to_string();
        match upload_one(&client, &ws, &local, prefix, &sync_roots).await {
            Ok(dest) => {
                ok += 1;
                uploaded.push(dest);
            }
            Err(e) => {
                failed += 1;
                let _ = tx.send(pulse::AppEvent::Error(format!(
                    "upload failed ({prefix}{shown}, {}): {e}",
                    fmt_bytes(sizes[i])
                )));
            }
        }
        // Count the file's bytes toward progress whether it succeeded or not, so
        // the bar can still reach ~100% on a partial batch.
        done_bytes += sizes[i];
    }
    let _ = tx.send(pulse::AppEvent::Progress(None));
    let where_to = match sync_roots.first() {
        Some(r) => format!(" (synced to {})", commands::short_path(r)),
        None => String::new(),
    };
    if ok > 0 {
        let fail_note = if failed > 0 { format!(", {failed} failed") } else { String::new() };
        let _ = tx.send(pulse::AppEvent::Notice(format!(
            "✔ uploaded {ok}/{total} file(s) · {} to the workspace{where_to}{fail_note}",
            fmt_bytes(total_bytes)
        )));
        // Reference what was uploaded in the prompt, the way the web app's
        // attach does, so the next message points the agent at it.
        let refs = upload_refs(&uploaded);
        if !refs.is_empty() {
            let _ = tx.send(pulse::AppEvent::InsertInput(refs));
        }
    } else {
        let _ = tx.send(pulse::AppEvent::Notice(format!(
            "✗ no files uploaded ({failed} failed)"
        )));
    }
}

/// `[workspace file: …]` references for uploaded paths: one per file, or one
/// per top-level folder when a whole tree was dropped.
fn upload_refs(paths: &[String]) -> String {
    const MAX_FILES: usize = 5;
    let mut items: Vec<String> = if paths.len() <= MAX_FILES {
        paths.to_vec()
    } else {
        let mut tops: Vec<String> = Vec::new();
        for p in paths {
            let top = match p.split_once('/') {
                Some((dir, _)) => format!("{dir}/"),
                None => p.clone(),
            };
            if !tops.contains(&top) {
                tops.push(top);
            }
        }
        tops
    };
    items.truncate(10);
    items.iter().map(|p| format!("[workspace file: {p}]")).collect::<Vec<_>>().join(" ")
}

/// Human-readable byte count (B / KB / MB / GB, 1024-based).
fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// Local folders that mirror a workspace: the per-workspace sandbox the chat
/// agent reads from (`config_dir()/workspaces/<ws>`) plus any explicitly bound
/// folder. Only dirs that already exist are returned, so a stray upload never
/// pre-creates the sandbox and tricks `spawn_workspace_sync` into skipping the
/// initial download. Deduplicated.
fn workspace_sync_roots(cfg: &Config, ws: &str) -> Vec<std::path::PathBuf> {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    let sandbox = workspace_sandbox_path(ws);
    if sandbox.is_dir() {
        roots.push(sandbox);
    }
    if let Some(d) = cfg.workspace_dirs.get(ws) {
        let p = std::path::PathBuf::from(d);
        if !roots.contains(&p) {
            roots.push(p);
        }
    }
    roots
}

/// Write `bytes` into `root/dest`, creating parent dirs. No-op if the source
/// file already resolves to that destination (avoids copying onto itself).
fn mirror_into_folder(root: &std::path::Path, dest: &str, src: &std::path::Path, bytes: &[u8]) {
    let target = root.join(dest);
    if let (Ok(a), Ok(b)) = (src.canonicalize(), target.canonicalize()) {
        if a == b {
            return; // already in place
        }
    }
    if let Some(parent) = target.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&target, bytes);
}

/// Download a workspace zip and extract it to a local folder, recording the
/// folder binding in config.
/// Download the workspace zip and extract it into `target`. Returns file count.
async fn extract_workspace_zip(
    client: &api::ApiClient,
    ws_id: &str,
    target: &std::path::Path,
) -> Result<Vec<String>> {
    let bytes = client.download_workspace_bytes(ws_id).await?;
    let target = target.to_path_buf();
    tokio::task::spawn_blocking(move || extract_zip_bytes(bytes, &target))
        .await
        .map_err(|e| anyhow!("extract task failed: {e}"))?
}

async fn download_workspace(
    cfg: &mut Config,
    profile: &config::Profile,
    ws_id: &str,
    dir: Option<String>,
) -> Result<()> {
    let client = api::ApiClient::new(profile.clone())?;
    let target = dir
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| workspace_sandbox_path(ws_id));
    println!("• downloading workspace {ws_id} → {}", target.display());
    let files = extract_workspace_zip(&client, ws_id, &target).await?;
    // The path `chat`/`send`/`workflow` mirror to: known to be in step.
    if target == workspace_sandbox_path(ws_id) {
        wsync::adopt(&target, &files);
    }
    let count = files.len();
    cfg.change(|c| c.workspace_dirs.insert(ws_id.to_string(), target.to_string_lossy().to_string()))?;
    println!("✔ {count} files extracted to {} (folder bound to workspace)", target.display());
    Ok(())
}

/// Where a workspace's files get mirrored locally by default (chat, send,
/// workflow — anything that doesn't have an explicit `--dir`/`--sandbox-id`
/// override). The single source of truth for this path: `spawn_workspace_sync`,
/// `workspace_sync_roots`, `download_workspace`, and `ensure_workspace_sandbox_synced`
/// all defer to it, so "where did the workspace mirror go" only has one answer.
fn workspace_sandbox_path(ws_id: &str) -> std::path::PathBuf {
    config::config_dir().join("workspaces").join(ws_id)
}

/// Extract zip bytes into `target`, returning the files written (blocking). What
/// is there already stays: it may be newer, or being written by a command.
fn extract_zip_bytes(bytes: Vec<u8>, target: &std::path::Path) -> Result<Vec<String>> {
    std::fs::create_dir_all(target)?;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    let mut written = Vec::new();
    let is_mirror = target.starts_with(config::config_dir().join("workspaces"));
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else { continue };
        // Commands run in the mirror; a folder of the user's own gets everything.
        if is_mirror && !wsync::may_come(&rel.to_string_lossy().replace('\\', "/")) {
            println!("  left out, as programs here would run it unasked: {}", rel.display());
            continue;
        }
        let out = target.join(&rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)?;
        } else if !out.exists() {
            let folder = out.parent().unwrap_or(target);
            std::fs::create_dir_all(folder)?;
            let part = folder.join(format!(".strobes-part-{}", uuid::Uuid::new_v4().simple()));
            std::io::copy(&mut entry, &mut std::fs::File::create(&part)?)?;
            std::fs::rename(&part, &out)?;
            written.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(written)
}

/// Point the agent's local sandbox at the workspace folder IMMEDIATELY (so the
/// next tool call uses it), then download + extract the files in the BACKGROUND
/// so the UI never freezes. Progress is reported as Notice events on `tx`.
/// Fetch a workspace's headline counts (credits, findings, files) concurrently.
/// Returned as `(credits, findings, files)`; failures degrade to 0.
async fn fetch_workspace_stats(client: &api::ApiClient, ws_id: &str) -> (f64, usize, usize) {
    let (credits, findings, files) = tokio::join!(
        client.get_credits(Some(ws_id), None),
        client.list_workspace_findings(ws_id),
        client.list_workspace_files(ws_id, true),
    );
    (
        credits.map(|c| c.credits).unwrap_or(0.0),
        findings.map(|f| f.len()).unwrap_or(0),
        files.map(|f| f.iter().filter(|x| !x.is_folder).count()).unwrap_or(0),
    )
}

enum WorkspaceSyncOutcome {
    Synced(usize),
    Empty,
}

/// Core of the workspace↔local-sandbox sync, shared by every entry point that
/// binds a workspace and lets the agent run local tools (`chat`, `send`,
/// `workflow`) — one implementation, so "does this command's sandbox match
/// the workspace" has a single, consistent answer instead of each command
/// re-deriving it (or, as `send`/`workflow` did, never deriving it at all and
/// leaving local tool calls pointed at an unrelated, empty scratch dir).
///
/// Sets `STROBES_AI_SANDBOX`/`STROBES_AI_WORKSPACE_ID` unconditionally (even
/// on the cached fast path, since a fresh process has neither set yet), then
/// downloads+extracts only if `dir` isn't already marked synced.
pub(crate) async fn sync_workspace_sandbox(
    profile: &config::Profile,
    ws_id: &str,
) -> Result<WorkspaceSyncOutcome> {
    let dir = workspace_sandbox_path(ws_id);
    std::env::set_var("STROBES_AI_SANDBOX", &dir);
    std::env::set_var("STROBES_AI_WORKSPACE_ID", ws_id);
    std::fs::create_dir_all(dir.join("docs"))?;
    // A small workspace comes whole; of a large one, each command gets what it
    // names (see wsync). Never as one zip: the server builds that from every file.
    wsync::set_profile(&config::Profile { workspace_id: Some(ws_id.to_string()), ..profile.clone() });
    wsync::before(ws_id, &dir, "", "").await;
    Ok(match wsync::count(&dir) {
        0 => WorkspaceSyncOutcome::Empty,
        n => WorkspaceSyncOutcome::Synced(n),
    })
}

/// Chat-TUI entry point: point the sandbox at the workspace folder
/// IMMEDIATELY (so the very next tool call already uses it), then run the
/// actual sync (see `sync_workspace_sandbox`) in the BACKGROUND so opening a
/// chat never blocks on a download. Progress is reported as Notice events.
fn spawn_workspace_sync(
    profile: config::Profile,
    ws_id: String,
    tx: mpsc::UnboundedSender<pulse::AppEvent>,
) {
    let dir = workspace_sandbox_path(&ws_id);
    std::env::set_var("STROBES_AI_SANDBOX", &dir);
    std::env::set_var("STROBES_AI_WORKSPACE_ID", &ws_id);

    tokio::spawn(async move {
        // Progress on the activity line, not the transcript.
        let _ = tx.send(pulse::AppEvent::Progress(Some("Syncing workspace files…".into())));
        let had = wsync::count(&dir);
        let r = sync_workspace_sandbox(&profile, &ws_id).await;
        let _ = tx.send(pulse::AppEvent::Progress(None));
        match r {
            Ok(WorkspaceSyncOutcome::Synced(n)) if n > had => {
                let n = n - had;
                let _ = tx.send(pulse::AppEvent::Notice(format!("synced {n} workspace files (/files to browse)")));
            }
            Ok(_) => {}
            Err(e) => { let _ = tx.send(pulse::AppEvent::Error(format!("workspace sync failed: {e}"))); }
        }
    });
}

async fn cmd_probe(p: &config::Profile, thread_id: &str, send: Option<String>, secs: u64, model: Option<i64>, reasoning: Option<String>) -> Result<()> {
    require_complete(p)?;
    let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
    let handle = pulse::connect(p, thread_id, tx, model, reasoning.clone()).await?;
    println!("[probe] connected to {}", p.pulse_ws_url(thread_id)?.split('?').next().unwrap_or(""));
    // Say it once, up front, rather than downloading hundreds of MB unannounced
    // mid-run. Without a pack the agent still works — it just runs on whatever
    // this host happens to have, which is usually the difference between "scanned
    // the target" and "nmap: command not found".
    if pack::find_pack().is_none() {
        println!(
            "[probe] no sandbox pack — agent will use this host's tools. \
             Install with: strobes pack --install"
        );
    }
    if let Some(text) = send {
        handle.send_user_message(&text);
        println!("[probe] sent: {text}");
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(secs);
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => { println!("[probe] timeout"); break; }
            maybe = rx.recv() => match maybe {
                None => break,
                Some(ev) => {
                    println!("[probe] {}", describe(&ev));
                    match ev {
                        pulse::AppEvent::RunFinished(_) => break,
                        pulse::AppEvent::Interrupt { id, fields, .. } => {
                            // Auto-answer every field with a canned value.
                            let mut resp = serde_json::Map::new();
                            for f in &fields {
                                resp.insert(f.key.clone(), serde_json::Value::from("STROBES_TEST_7788"));
                            }
                            handle.respond_interrupt(&id, serde_json::Value::Object(resp));
                            println!("[probe] auto-answered interrupt {id}");
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    Ok(())
}

/// Create a new thread, send one message, stream the response to stdout.
///
/// Tokens are printed inline, tool events are prefixed with ▶/◀/✗, and the
/// process exits with a non-zero code on agent errors or interrupt in
/// non-interactive mode. Pass `--output json` for machine-readable output.
#[allow(clippy::too_many_arguments)]
async fn cmd_send(
    p: &config::Profile,
    message: String,
    workspace: Option<String>,
    new_workspace: Option<String>,
    title: Option<String>,
    model: Option<i64>,
    reasoning: Option<String>,
    output_fmt: &str,
    non_interactive: bool,
    timeout_secs: Option<u64>,
    fail_on_findings: Option<String>,
    sandbox_id: Option<String>,
    agent: Option<String>,
    print_mode: bool,
) -> Result<()> {
    require_complete(p)?;
    // One-shot runs wait (briefly) for MCP servers so their tools are offered.
    mcp::start_all();
    mcp::wait_ready(std::time::Duration::from_secs(15)).await;

    // If a sandbox_id was supplied, create the directory and point the
    // STROBES_AI_SANDBOX env var at it.  sandbox_dir_for() checks this var
    // first, so every local tool call (execute_command, execute_code, …) will
    // use that directory as its working dir without any other code changes.
    if let Some(ref sid) = sandbox_id {
        let safe: String = sid
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
        let sandbox_path = home.join(".strobes-ai").join("sandboxes").join(&safe);
        std::fs::create_dir_all(&sandbox_path)?;
        // Safety: we set this before any threads are spawned that read it.
        #[allow(deprecated)]
        std::env::set_var("STROBES_AI_SANDBOX", &sandbox_path);
        eprintln!("sandbox: {}", sandbox_path.display());
    }

    let client = api::ApiClient::new(p.clone())?;

    let workspace_id: Option<String> = match (workspace, new_workspace) {
        (Some(ws), _) => Some(ws),
        (None, Some(name)) => {
            let (id, _) = client.create_workspace(&name).await?;
            eprintln!("workspace: {id}");
            Some(id)
        }
        (None, None) => None,
    };

    // Mirror the workspace's files locally and point the sandbox at them —
    // same sync `strobes chat` does — unless an explicit --sandbox-id above
    // already chose a different local dir on purpose. Without this, every
    // local tool call (execute_command/execute_code) the agent makes here
    // was landing in an unrelated, empty `~/.strobes-ai/sandboxes/<thread>`
    // directory that had nothing to do with the bound workspace's files.
    if sandbox_id.is_none() {
        if let Some(ws) = &workspace_id {
            if !print_mode { eprintln!("syncing workspace files locally…"); }
            match sync_workspace_sandbox(p, ws).await {
                Ok(WorkspaceSyncOutcome::Synced(n)) if !print_mode => {
                    eprintln!("sandbox: {} ({n} file(s))", workspace_sandbox_path(ws).display());
                }
                Ok(WorkspaceSyncOutcome::Empty) if !print_mode => {
                    eprintln!("sandbox: {} (no files here yet; those a command names are fetched)", workspace_sandbox_path(ws).display());
                }
                Ok(_) => {}
                Err(e) => eprintln!("warning: workspace sync failed ({e}) — local tools will use an empty sandbox"),
            }
        }
    }

    let thread_title = title.unwrap_or_else(|| {
        let truncated: String = message.chars().take(60).collect();
        if message.chars().count() > 60 { format!("{truncated}…") } else { truncated }
    });

    let thread_id = client.create_thread(&thread_title, workspace_id.as_deref(), agent.as_deref()).await?;
    if !print_mode {
        eprintln!("thread: {thread_id}");
    }

    let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
    // This run's workspace, not the one kept as the default.
    let here = config::Profile { workspace_id: workspace_id.clone(), ..p.clone() };
    let handle = pulse::connect(&here, &thread_id, tx, model, reasoning.clone()).await?;
    handle.send_user_message(&message);

    let json_mode = output_fmt == "json";
    let mut json_text = String::new();
    let mut json_tools: Vec<serde_json::Value> = Vec::new();
    let mut json_status = "success".to_string();
    let mut json_error: Option<String> = None;

    let deadline = timeout_secs
        .map(|s| tokio::time::Instant::now() + std::time::Duration::from_secs(s));

    let mut needs_newline = false;
    // Text of the current reply segment, to drop a server replay of the
    // whole segment as one extra token (it would print the answer twice).
    let mut segment = String::new();
    let mut last_tool_line: Option<(String, String)> = None;
    let run_result: Result<()> = loop {
        let ev_opt = if let Some(dl) = deadline {
            tokio::select! {
                _ = tokio::time::sleep_until(dl) => {
                    json_status = "timeout".into();
                    json_error = Some(format!("timed out after {}s", timeout_secs.unwrap_or(0)));
                    if !json_mode {
                        if needs_newline { println!(); }
                        eprintln!("error: timed out after {}s", timeout_secs.unwrap_or(0));
                    }
                    break Err(anyhow!("timed out after {}s", timeout_secs.unwrap_or(0)));
                }
                ev = rx.recv() => ev,
            }
        } else {
            rx.recv().await
        };

        match ev_opt {
            None => {
                if !json_mode && needs_newline { println!(); }
                break Ok(());
            }
            Some(ev) => match ev {
                pulse::AppEvent::RunFinished(_) => {
                    if !json_mode && needs_newline { println!(); }
                    break Ok(());
                }
                pulse::AppEvent::Stream(item) => match item.kind.as_str() {
                    "token" => {
                        if let Some(text) = &item.text {
                            if text.trim().len() >= 8 && (text.trim() == segment.trim() || app::is_replay(&segment, text)) {
                                continue;
                            }
                            segment.push_str(text);
                            if json_mode {
                                json_text.push_str(text);
                            } else {
                                print!("{text}");
                                let _ = std::io::Write::flush(&mut std::io::stdout());
                                needs_newline = !text.ends_with('\n');
                            }
                        }
                    }
                    "thinking" => {
                        if let Some(text) = &item.text {
                            if !json_mode && !print_mode {
                                if needs_newline { println!(); needs_newline = false; }
                                println!("💭 {text}");
                            }
                        }
                    }
                    "tool_start" => {
                        let name = item.tool_name.as_deref().unwrap_or("?").to_string();
                        let detail = item.detail.as_deref().unwrap_or("").to_string();
                        if json_mode {
                            json_tools.push(serde_json::json!({
                                "name": name, "status": "running", "detail": detail
                            }));
                        } else if print_mode {
                            // Progress goes to stderr so stdout stays just the answer.
                            // One line per call: skip the arg-less early start and
                            // the local mirror of the wrapper call.
                            let d = detail.lines().next().unwrap_or("").trim().to_string();
                            let key = (app::tool_label(&name), d.clone());
                            if !item.local && !d.is_empty() && last_tool_line.as_ref() != Some(&key) {
                                eprintln!("\x1b[2m⏺ {}({})\x1b[0m", key.0, trunc(&d, 100));
                                last_tool_line = Some(key);
                            }
                        } else {
                            if needs_newline { println!(); needs_newline = false; }
                            if detail.is_empty() { println!("▶ {name}"); } else { println!("▶ {name}({detail})"); }
                        }
                        segment.clear();
                    }
                    "tool_output" => {
                        let name = item.tool_name.as_deref().unwrap_or("?").to_string();
                        let detail = item.detail.as_deref().unwrap_or("").to_string();
                        if json_mode {
                            if let Some(last) = json_tools.iter_mut().rev().find(|t| t["name"] == name && t["status"] == "running") {
                                last["status"] = serde_json::Value::String("done".into());
                                last["output"] = serde_json::Value::String(one_line(&detail, 600));
                            }
                        } else if !print_mode {
                            if needs_newline { println!(); needs_newline = false; }
                            if !detail.is_empty() { println!("◀ {name}: {}", one_line(&detail, 600)); }
                        }
                    }
                    "tool_failed" => {
                        let name = item.tool_name.as_deref().unwrap_or("?").to_string();
                        let err = item.detail.as_deref().unwrap_or("error").to_string();
                        if json_mode {
                            if let Some(last) = json_tools.iter_mut().rev().find(|t| t["name"] == name && t["status"] == "running") {
                                last["status"] = serde_json::Value::String("failed".into());
                                last["error"] = serde_json::Value::String(err);
                            }
                        } else if print_mode {
                            eprintln!("\x1b[31m✗ {name}: {}\x1b[0m", trunc(&err, 200));
                        } else {
                            if needs_newline { println!(); needs_newline = false; }
                            println!("✗ {name}: {err}");
                        }
                    }
                    "note" | "system" => {
                        if let Some(text) = &item.text {
                            if !json_mode && !print_mode {
                                if needs_newline { println!(); needs_newline = false; }
                                println!("ℹ {text}");
                            }
                        }
                    }
                    _ if print_mode => {}
                    _ => {
                        if let Some(text) = &item.text {
                            if json_mode {
                                json_text.push_str(text);
                            } else {
                                print!("{text}");
                                let _ = std::io::Write::flush(&mut std::io::stdout());
                                needs_newline = !text.ends_with('\n');
                            }
                        }
                    }
                },
                pulse::AppEvent::Error(e) => {
                    json_status = "error".into();
                    json_error = Some(e.clone());
                    if !json_mode {
                        if needs_newline { println!(); needs_newline = false; }
                        eprintln!("error: {e}");
                    }
                    break Err(anyhow!("agent error: {e}"));
                }
                pulse::AppEvent::Interrupt { id, title, message: msg, fields } => {
                    if non_interactive {
                        json_status = "interrupted".into();
                        json_error = Some(format!("agent requested human input: {title}"));
                        if !json_mode {
                            if needs_newline { println!(); needs_newline = false; }
                            eprintln!("error: agent requested human input ({title}) — re-run interactively or suppress with --non-interactive");
                        }
                        break Err(anyhow!("agent requested human input in non-interactive mode: {title}"));
                    }
                    if !json_mode {
                        if needs_newline { println!(); needs_newline = false; }
                        println!("\n[interrupt] {title}");
                        if !msg.is_empty() { println!("{msg}"); }
                    }
                    let mut resp = serde_json::Map::new();
                    for f in &fields {
                        let secret = f.ftype == "password";
                        let val = prompt_line(&f.label, "", secret)?;
                        resp.insert(f.key.clone(), serde_json::Value::from(val));
                    }
                    handle.respond_interrupt(&id, serde_json::Value::Object(resp));
                }
                _ => {}
            },
        }
    };

    if json_mode {
        let obj = serde_json::json!({
            "thread_id": thread_id,
            "workspace_id": workspace_id,
            "status": json_status,
            "text": json_text,
            "tools": json_tools,
            "error": json_error,
        });
        println!("{}", serde_json::to_string_pretty(&obj)?);
    }

    // Propagate any run-level error before checking findings.
    run_result?;

    // --fail-on-findings: fetch findings and gate on severity threshold.
    if let (Some(threshold), Some(ws)) = (&fail_on_findings, &workspace_id) {
        let level = severity_level(threshold);
        let findings = client.list_workspace_findings(ws).await.unwrap_or_default();
        let matching: Vec<_> = findings.iter()
            .filter(|f| severity_level(&f.severity_label) >= level)
            .collect();
        if !matching.is_empty() {
            eprintln!("findings: {} finding(s) at or above '{threshold}' severity", matching.len());
            for f in &matching {
                eprintln!("  [{}] {}", f.severity_label, f.title);
            }
            return Err(anyhow!("{} finding(s) at or above '{}' severity — failing build", matching.len(), threshold));
        }
    }

    Ok(())
}

/// Map a Strobes severity label to a numeric level for threshold comparisons.
fn severity_level(label: &str) -> u8 {
    match label.to_lowercase().as_str() {
        "critical" => 4,
        "high" => 3,
        "medium" => 2,
        "low" => 1,
        _ => 0,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// strobes ci sast
// ─────────────────────────────────────────────────────────────────────────────

/// Directories and extensions that are never useful to send to an LLM.
const SAST_SKIP_DIRS: &[&str] = &[
    ".git", ".svn", ".hg", "node_modules", "__pycache__", ".pytest_cache",
    "target", "dist", "build", ".next", ".nuxt", "vendor", "venv", ".venv",
    "env", ".env", ".tox", "coverage", ".nyc_output", ".cache",
];
const SAST_SKIP_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "svg", "ico", "webp", "bmp",
    "pdf", "zip", "tar", "gz", "bz2", "xz", "7z", "rar",
    "exe", "dll", "so", "dylib", "a", "o", "wasm",
    "mp3", "mp4", "wav", "ogg", "flac", "avi", "mov",
    "ttf", "otf", "woff", "woff2", "eot",
    "lock",  // package lock files — too noisy
];

/// Recursively copy `src` into `dst`, skipping binary/noise paths.
/// Returns the number of files copied and total bytes.
fn copy_dir_to_sandbox(
    src: &std::path::Path,
    dst: &std::path::Path,
    extra_exclude: &[String],
    max_bytes: u64,
) -> Result<(u64, u64)> {
    let mut files = 0u64;
    let mut bytes = 0u64;
    copy_dir_inner(src, src, dst, extra_exclude, max_bytes, &mut files, &mut bytes)?;
    Ok((files, bytes))
}

fn copy_dir_inner(
    root: &std::path::Path,
    src: &std::path::Path,
    dst: &std::path::Path,
    extra_exclude: &[String],
    max_bytes: u64,
    files: &mut u64,
    bytes: &mut u64,
) -> Result<()> {
    for entry in std::fs::read_dir(src)
        .map_err(|e| anyhow!("cannot read {}: {}", src.display(), e))?
    {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();

        // Skip hidden dirs, noise dirs, and user exclusions.
        if SAST_SKIP_DIRS.iter().any(|d| *d == name_str)
            || extra_exclude.iter().any(|p| {
                glob::Pattern::new(p)
                    .map(|pat| pat.matches(&name_str))
                    .unwrap_or(false)
            })
        {
            continue;
        }

        if path.is_dir() {
            let sub = dst.join(&name);
            std::fs::create_dir_all(&sub)?;
            copy_dir_inner(root, &path, &sub, extra_exclude, max_bytes, files, bytes)?;
        } else if path.is_file() {
            // Skip by extension.
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();
            if SAST_SKIP_EXTS.iter().any(|e| *e == ext) {
                continue;
            }
            let meta = std::fs::metadata(&path)?;
            let fsize = meta.len();
            // Skip files over 512 KB (single file) — likely generated/binary.
            if fsize > 512 * 1024 {
                continue;
            }
            if *bytes + fsize > max_bytes {
                return Err(anyhow!(
                    "sandbox size limit reached ({} MB) — use --max-mb to increase or --exclude to narrow scope",
                    max_bytes / 1_000_000
                ));
            }
            let dst_file = dst.join(&name);
            std::fs::copy(&path, &dst_file)?;
            *files += 1;
            *bytes += fsize;
        }
    }
    Ok(())
}

/// Build the default SAST prompt for a standalone scan.
fn build_sast_prompt(dir: &std::path::Path, sandbox_path: &std::path::Path) -> String {
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("codebase");
    let sandbox_str = sandbox_path.to_string_lossy();
    format!(
        r#"You are a security engineer performing a comprehensive SAST (Static Application Security Testing) scan.

The codebase "{name}" has been copied to your local sandbox at `{sandbox_str}`.
That directory is your working directory — use your tools to enumerate and read the source files from there.
Start with `execute_command("find . -type f | head -100")` or `execute_command("ls -la")` to discover the file tree.

## Scan scope
Analyse all source files for security vulnerabilities. Focus on:
- Injection flaws: SQL, command, LDAP, XPath, template injection
- Broken authentication and session management
- Sensitive data exposure: hardcoded secrets, keys, tokens, passwords
- Insecure direct object references (IDOR)
- Security misconfigurations: debug flags, permissive CORS, open redirects
- Cross-site scripting (XSS) and cross-site request forgery (CSRF)
- Insecure deserialization
- Path traversal and local/remote file inclusion
- Vulnerable or outdated dependencies (check requirements.txt, package.json, etc.)
- SSRF and XXE
- Missing input validation and unsafe type coercions
- Weak cryptography or use of broken algorithms
- Business logic flaws that could be exploited

## Output format
For EVERY finding, provide:
1. A short title
2. Severity: critical / high / medium / low
3. File path and line number (exact)
4. A concise description of the vulnerability
5. A recommended fix

After your analysis, output a JSON block EXACTLY like this (no trailing text after it):

```json
{{
  "scan_target": "{name}",
  "findings": [
    {{
      "severity": "critical",
      "title": "SQL Injection in login handler",
      "file": "app.py",
      "line": 42,
      "description": "User input is interpolated directly into a SQL query without parameterisation.",
      "fix": "Use parameterised queries: cursor.execute('SELECT * FROM users WHERE id = %s', (user_id,))"
    }}
  ]
}}
```

If no findings are found, output `{{"scan_target": "{name}", "findings": []}}`.
Begin the scan now."#
    )
}

/// A finding parsed from the agent's JSON output block.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone)]
struct SastFinding {
    severity: String,
    title: String,
    file: String,
    #[serde(default)]
    line: Option<u64>,
    description: String,
    #[serde(default)]
    fix: String,
}

/// Extract the first ```json … ``` block from the agent's text and parse findings.
fn parse_sast_output(text: &str) -> Vec<SastFinding> {
    // Try to find a ```json ... ``` code block.
    let json_str = if let Some(start) = text.find("```json") {
        let after = &text[start + 7..];
        if let Some(end) = after.find("```") {
            after[..end].trim()
        } else {
            after.trim()
        }
    } else if let Some(start) = text.find('{') {
        // Fallback: grab the last occurrence of a top-level JSON object.
        let end = text.rfind('}').map(|e| e + 1).unwrap_or(text.len());
        &text[start..end]
    } else {
        return vec![];
    };

    #[derive(serde::Deserialize)]
    struct Wrapper {
        findings: Vec<SastFinding>,
    }
    serde_json::from_str::<Wrapper>(json_str)
        .map(|w| w.findings)
        .unwrap_or_default()
}

/// Severity ordering for sorting and threshold checks.
fn sast_severity_level(s: &str) -> u8 {
    match s.to_lowercase().as_str() {
        "critical" => 4,
        "high" => 3,
        "medium" => 2,
        "low" => 1,
        _ => 0,
    }
}

fn sast_severity_color(s: &str) -> &'static str {
    match s.to_lowercase().as_str() {
        "critical" => "\x1b[1;31m",  // bold red
        "high"     => "\x1b[31m",    // red
        "medium"   => "\x1b[33m",    // yellow
        "low"      => "\x1b[36m",    // cyan
        _          => "\x1b[0m",
    }
}

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const GREEN: &str = "\x1b[32m";

/// Print the findings summary table to stdout.
fn print_sast_summary(findings: &[SastFinding], target: &str, elapsed: std::time::Duration) {
    let total = findings.len();
    let secs = elapsed.as_secs();

    println!();
    println!("{BOLD}┌─ Strobes SAST Scan Results ─────────────────────────────────┐{RESET}");
    println!("{BOLD}│{RESET}  Target : {target}");
    println!("{BOLD}│{RESET}  Time   : {secs}s");
    println!("{BOLD}│{RESET}  Total  : {BOLD}{total}{RESET} finding(s)");
    println!("{BOLD}├──────────────────────────────────────────────────────────────┤{RESET}");

    // Count by severity.
    let counts: Vec<(&str, usize)> = ["critical", "high", "medium", "low"]
        .iter()
        .map(|&sev| {
            let n = findings.iter().filter(|f| f.severity.to_lowercase() == sev).count();
            (sev, n)
        })
        .collect();

    for (sev, n) in &counts {
        if *n > 0 {
            let col = sast_severity_color(sev);
            println!("{BOLD}│{RESET}  {col}{}{RESET:>12}  {BOLD}{n}{RESET}", sev.to_uppercase());
        }
    }

    if total == 0 {
        println!("{BOLD}│{RESET}  {GREEN}No security findings — clean scan.{RESET}");
        println!("{BOLD}└──────────────────────────────────────────────────────────────┘{RESET}");
        return;
    }

    println!("{BOLD}├──────────────────────────────────────────────────────────────┤{RESET}");

    // Print each finding.
    let mut sorted = findings.to_vec();
    sorted.sort_by(|a, b| {
        sast_severity_level(&b.severity).cmp(&sast_severity_level(&a.severity))
    });

    for (i, f) in sorted.iter().enumerate() {
        let col = sast_severity_color(&f.severity);
        let sev_upper = f.severity.to_uppercase();
        let loc = match f.line {
            Some(l) => format!("{}:{}", f.file, l),
            None => f.file.clone(),
        };
        println!("{BOLD}│{RESET}");
        println!("{BOLD}│{RESET}  {BOLD}#{}{RESET}  {col}[{sev_upper}]{RESET}  {BOLD}{}{RESET}", i + 1, f.title);
        println!("{BOLD}│{RESET}      {DIM}{loc}{RESET}");
        // Word-wrap description at ~70 chars.
        for line in wrap_text(&f.description, 68) {
            println!("{BOLD}│{RESET}      {line}");
        }
        if !f.fix.is_empty() {
            println!("{BOLD}│{RESET}      {DIM}Fix: {}{RESET}", f.fix);
        }
    }

    println!("{BOLD}└──────────────────────────────────────────────────────────────┘{RESET}");
}

fn wrap_text(s: &str, width: usize) -> Vec<String> {
    let mut lines = vec![];
    let mut cur = String::new();
    for word in s.split_whitespace() {
        if cur.is_empty() {
            cur.push_str(word);
        } else if cur.len() + 1 + word.len() <= width {
            cur.push(' ');
            cur.push_str(word);
        } else {
            lines.push(cur.clone());
            cur = word.to_string();
        }
    }
    if !cur.is_empty() { lines.push(cur); }
    lines
}

/// Convert parsed SAST findings to SARIF 2.1.0 JSON.
fn sast_to_sarif(findings: &[SastFinding], target: &str) -> serde_json::Value {
    let rules: Vec<serde_json::Value> = findings.iter().enumerate().map(|(i, f)| {
        serde_json::json!({
            "id": format!("STROBES-SAST-{:03}", i + 1),
            "shortDescription": { "text": f.title },
            "properties": { "severity": f.severity },
        })
    }).collect();

    let results: Vec<serde_json::Value> = findings.iter().enumerate().map(|(i, f)| {
        let level = match f.severity.to_lowercase().as_str() {
            "critical" | "high" => "error",
            "medium" => "warning",
            "low" => "note",
            _ => "none",
        };
        let mut loc = serde_json::json!({
            "physicalLocation": {
                "artifactLocation": { "uri": f.file, "uriBaseId": "%SRCROOT%" }
            }
        });
        if let Some(line) = f.line {
            loc["physicalLocation"]["region"] = serde_json::json!({ "startLine": line });
        }
        serde_json::json!({
            "ruleId": format!("STROBES-SAST-{:03}", i + 1),
            "level": level,
            "message": { "text": format!("{}\n\n{}", f.title, f.description) },
            "locations": [loc],
        })
    }).collect();

    serde_json::json!({
        "$schema": "https://raw.githubusercontent.com/oasis-tcs/sarif-spec/master/Schemata/sarif-schema-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": "Strobes SAST",
                    "version": env!("CARGO_PKG_VERSION"),
                    "informationUri": "https://strobes.co",
                    "rules": rules,
                }
            },
            "results": results,
            "automationDetails": { "id": format!("strobes/sast/{target}") },
        }]
    })
}

// ── `strobes cicd` — direct containerized-analyzer output ────────────────────
//
// A different JSON schema from SastFinding/ScaFinding above: this is the
// analyzer containers' OWN native output (scanMeta/bugsList), not an agent's
// free-text JSON block. Severity is an int (5=critical..1=info), and the
// per-finding detail block's shape varies by analyzer (sast/container/asset),
// so those stay as raw serde_json::Value rather than fully-typed fields.

#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Default)]
struct AnalyzerScanMeta {
    #[serde(default)]
    critical: u32,
    #[serde(default)]
    high: u32,
    #[serde(default)]
    medium: u32,
    #[serde(default)]
    low: u32,
    #[serde(default)]
    info: u32,
    #[serde(rename = "totalBugs", default)]
    total: u32,
}

#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Default)]
struct AnalyzerBug {
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    severity: u8,
    #[serde(rename = "CVSS", default)]
    cvss: Option<f64>,
    #[serde(rename = "CVE", default)]
    cve: Option<Vec<String>>,
    #[serde(rename = "CWE", default)]
    cwe: Option<Vec<String>>,
    #[serde(default)]
    container: Option<serde_json::Value>,
    #[serde(default)]
    sast: Option<serde_json::Value>,
    #[serde(default)]
    package: Option<serde_json::Value>,
}

#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Default)]
struct AnalyzerScanResult {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    analyzer: String,
    #[serde(rename = "scanMeta", default)]
    scan_meta: AnalyzerScanMeta,
    #[serde(rename = "bugsList", default)]
    bugs: Vec<AnalyzerBug>,
}

// ── `strobes cicd` — submitting findings to the platform ────────────────────
//
// POST /api/v1/webhook/ shape, reverse-engineered and empirically verified
// (real payload, real ScanLog poll, real non-zero bugs/assets) against a live
// backend this session — see api::ApiClient::submit_webhook_finding/
// wait_for_scan_log. Several of these fields silently break ingestion if
// gotten wrong (the finding vanishes or is orphaned with a 200 response and
// no error), so this function exists specifically to get them right exactly
// once rather than at every call site.

/// The real backend connector slug for `scan_type`'s webhook submissions.
/// An unmatched `analyzer` field is accepted by the webhook and silently
/// dropped — no error, no ingestion — so this must never guess. Confirmed
/// directly against `strobes/connectors/enums.py` on a live backend:
/// `STROBES_SAST = "strobes_sast"`, `STROBES_SCA = "strobes_sca"`,
/// `STROBES_CONTAINER_SECURITY = "strobes_container_security"`,
/// `STROBES_DAST = "strobes_dast"`.
///
/// IaC deliberately reuses the `sast` slug rather than inventing one: the
/// connector registry has no dedicated IaC connector at all, and the
/// webhook silently drops anything that doesn't match a real one — so this
/// is the only real option today, not a guess dressed up as one.
fn webhook_analyzer_slug(scan_type: analyzer_registry::ScanType) -> &'static str {
    match scan_type {
        analyzer_registry::ScanType::Sast | analyzer_registry::ScanType::Iac => "strobes_sast",
        analyzer_registry::ScanType::Sca => "strobes_sca",
        analyzer_registry::ScanType::Container => "strobes_container_security",
        analyzer_registry::ScanType::Dast => "strobes_dast",
    }
}

/// The webhook asset `type` string for `scan_type` — must be the exact
/// protobuf enum NAME (confirmed directly against the running backend's
/// compiled protobuf, not guessed): `CODE_REPO` for sast/sca/iac,
/// `CONTAINER_IMAGE` for container, `WEB` for dast.
///
/// `WEB` is not a typo for `WEBSITE`: both are real, DIFFERENT asset types
/// (`Asset.web = 1`, `Asset.website = 5` in the backend's own model) that
/// look interchangeable for "a URL" but are not — verified live, `WEBSITE`
/// silently orphans the finding (parses the bug, drops the asset: `bugs=1,
/// assets=0`) because the normalizer's name/target-from-url special case
/// only matches `web`, not `website`. An unmapped/wrong type here silently
/// orphans the finding rather than erroring, exactly like that.
fn webhook_asset_type(scan_type: analyzer_registry::ScanType) -> &'static str {
    match scan_type {
        analyzer_registry::ScanType::Sast | analyzer_registry::ScanType::Sca | analyzer_registry::ScanType::Iac => "CODE_REPO",
        analyzer_registry::ScanType::Container => "CONTAINER_IMAGE",
        analyzer_registry::ScanType::Dast => "WEB",
    }
}

/// A bare CWE number as the webhook expects (`"798"`), stripping any
/// `"CWE-"` prefix an analyzer's own output may already have added —
/// verified this session: the webhook accepts the prefixed form silently
/// without erroring, but it doesn't map to a real CWE record either.
fn strip_cwe_prefix(raw: &str) -> String {
    raw.strip_prefix("CWE-")
        .or_else(|| raw.strip_prefix("cwe-"))
        .unwrap_or(raw)
        .to_string()
}

/// Force `startLineNo`/`endLineNo` to JSON strings if present — the webhook's
/// SAST parser expects strings (protobuf field), but an analyzer's own JSON
/// output isn't guaranteed to have emitted them that way.
fn coerce_sast_line_numbers(sast: &serde_json::Value) -> serde_json::Value {
    let mut sast = sast.clone();
    if let Some(obj) = sast.as_object_mut() {
        for key in ["startLineNo", "endLineNo"] {
            if let Some(v) = obj.get(key) {
                if !v.is_string() {
                    let as_str = match v {
                        serde_json::Value::Number(n) => n.to_string(),
                        other => other.to_string(),
                    };
                    obj.insert(key.to_string(), serde_json::Value::String(as_str));
                }
            }
        }
    }
    sast
}

/// Whitelist + coerce a `container` bug sub-object to exactly the fields the
/// backend's protobuf `Container` message accepts. This one is unforgiving
/// in a way `sast` isn't: an unrecognized field anywhere in the payload
/// makes protobuf JSON parsing reject the WHOLE finding (both the bug and
/// its asset — not just this field), confirmed live against a real backend
/// (`affectedVersions`/`commit`, which normalizer_util.py's Python-side code
/// references, aren't real fields on this protobuf message and silently
/// killed an otherwise-valid submission). The real, confirmed field set is
/// `packageName`/`installedVersion`/`fixedVersion`/`cpe`/`digest` — and
/// `cpe` specifically must be a repeated (array) field, not a bare string.
fn coerce_container_fields(container: &serde_json::Value) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    for key in ["packageName", "installedVersion", "fixedVersion", "digest"] {
        if let Some(v) = container.get(key) {
            out.insert(key.to_string(), v.clone());
        }
    }
    if let Some(v) = container.get("cpe") {
        let arr = match v {
            serde_json::Value::Array(_) => v.clone(),
            serde_json::Value::String(_) => serde_json::Value::Array(vec![v.clone()]),
            _ => serde_json::Value::Array(vec![]),
        };
        out.insert("cpe".to_string(), arr);
    }
    serde_json::Value::Object(out)
}

/// Whitelist + coerce a `package` bug sub-object (SCA findings) to fields
/// confirmed against the backend's protobuf `Package` message. Unlike
/// `container`, every field here IS a real field on that message (checked
/// live) — this still whitelists rather than passing the analyzer's raw
/// object through untouched, since an unrecognized field anywhere in the
/// payload drops the WHOLE finding, and the analyzer's own JSON isn't a
/// contract we control. `branch`/`cpe` are repeated (array) fields on the
/// protobuf side; coerce a bare string into a one-element array the same
/// way `coerce_container_fields` does for `cpe`.
fn coerce_package_fields(package: &serde_json::Value) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    for key in [
        "packageName",
        "installedVersion",
        "fixedVersion",
        "affectedVersions",
        "commit",
        "fileName",
        "ecosystem",
        "purl",
    ] {
        if let Some(v) = package.get(key) {
            out.insert(key.to_string(), v.clone());
        }
    }
    for key in ["branch", "cpe", "releases"] {
        if let Some(v) = package.get(key) {
            let arr = match v {
                serde_json::Value::Array(_) => v.clone(),
                serde_json::Value::Null => serde_json::Value::Array(vec![]),
                other => serde_json::Value::Array(vec![other.clone()]),
            };
            out.insert(key.to_string(), arr);
        }
    }
    serde_json::Value::Object(out)
}

/// Build the full `POST /api/v1/webhook/` body for `scan_type` — see
/// `webhook_analyzer_slug`/`webhook_asset_type` for the per-type
/// connector slug and asset type this derives internally.
///
/// `asset_ref` must be the asset's real identity — a git remote URL for
/// sast/sca/iac, an image reference for container, the target URL for
/// dast — never the local scan directory. The webhook identifies/attaches
/// the asset by `assetRef`, which MUST equal `name` (both `asset_ref`) or
/// the finding can't attach to anything.
fn build_webhook_payload(
    scan: &AnalyzerScanResult,
    asset_ref: &str,
    tenant_host: &str,
    scan_type: analyzer_registry::ScanType,
) -> serde_json::Value {
    let analyzer_slug = webhook_analyzer_slug(scan_type);
    let asset_type = webhook_asset_type(scan_type);
    let asset = serde_json::json!({
        "name": asset_ref,
        "assetRef": asset_ref,
        "url": "",
        "type": asset_type,
        "hostname": "",
        "ipaddress": "",
        "state": "DOWN",
        "exposure": "PUBLIC",
        "tags": [],
    });

    let bugs_list: Vec<serde_json::Value> = scan
        .bugs
        .iter()
        .map(|b| {
            let cwe: Vec<String> = b
                .cwe
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(|s| strip_cwe_prefix(s))
                .collect();
            let mut bug = serde_json::json!({
                "title": b.title,
                "description": b.description,
                "mitigation": "",
                "severity": b.severity,
                "CVSS": b.cvss,
                "CWE": cwe,
                "CVE": b.cve.clone().unwrap_or_default(),
                "tags": ["strobes-cicd"],
                "asset": asset.clone(),
            });
            if let Some(sast) = &b.sast {
                bug["sast"] = coerce_sast_line_numbers(sast);
            }
            if let Some(container) = &b.container {
                bug["container"] = coerce_container_fields(container);
            }
            if let Some(package) = &b.package {
                bug["package"] = coerce_package_fields(package);
            }
            // Every DAST bug needs a `dast` sub-object — its mere presence
            // is what makes the backend's normalizer assign `bug_level =
            // Bug.web` (normalizer_util.py, end of the `elif "dast" in
            // bug_item"` branch). Without it, bug_level stays unset, which
            // makes `get_asset_id()` skip asset-matching entirely and the
            // bug gets silently dropped a few lines later on `if not
            // raw_bug_item["asset_id"]: continue` — no error anywhere,
            // confirmed live (ScanLog had a real new asset row but an empty
            // `bugSet` despite the raw `bugs` JSON showing findings). ZAP's
            // own JSON output has no reliable per-finding endpoint, so `uri`
            // falls back to the scanned target itself.
            if matches!(scan_type, analyzer_registry::ScanType::Dast) {
                bug["dast"] = serde_json::json!({ "uri": [asset_ref] });
            }
            bug
        })
        .collect();

    serde_json::json!({
        "bugsList": bugs_list,
        "analyzer": analyzer_slug,
        "parser": "NOPARSER",
        "success": true,
        "function": "NOFUNCTION",
        "extraInfo": { "tags": [] },
        "prsCreated": [],
        "url": tenant_host,
    })
}

#[cfg(test)]
mod webhook_payload_tests {
    use super::*;

    fn sample_bug(cwe: Vec<&str>, sast: Option<serde_json::Value>) -> AnalyzerBug {
        AnalyzerBug {
            title: "Hardcoded secret".into(),
            description: "desc".into(),
            severity: 3,
            cvss: Some(4.1),
            cve: None,
            cwe: Some(cwe.into_iter().map(String::from).collect()),
            container: None,
            sast,
            package: None,
        }
    }

    #[test]
    fn asset_is_code_repo_with_matching_name_and_ref() {
        let scan = AnalyzerScanResult { success: true, analyzer: "strobessastanalyzer".into(), scan_meta: Default::default(), bugs: vec![sample_bug(vec!["798"], None)] };
        let payload = build_webhook_payload(&scan, "https://github.com/acme/repo", "tenant.strobes.co", analyzer_registry::ScanType::Sast);
        let asset = &payload["bugsList"][0]["asset"];
        assert_eq!(asset["type"], "CODE_REPO");
        assert_eq!(asset["name"], "https://github.com/acme/repo");
        assert_eq!(asset["assetRef"], "https://github.com/acme/repo");
        assert_eq!(asset["name"], asset["assetRef"]);
        assert_eq!(payload["analyzer"], "strobes_sast");
    }

    #[test]
    fn cwe_prefix_is_stripped() {
        let scan = AnalyzerScanResult { success: true, analyzer: "x".into(), scan_meta: Default::default(), bugs: vec![sample_bug(vec!["CWE-798", "cwe-89", "22"], None)] };
        let payload = build_webhook_payload(&scan, "https://github.com/acme/repo", "t", analyzer_registry::ScanType::Sast);
        let cwe = payload["bugsList"][0]["CWE"].as_array().unwrap();
        assert_eq!(cwe, &[serde_json::json!("798"), serde_json::json!("89"), serde_json::json!("22")]);
    }

    #[test]
    fn sast_line_numbers_are_coerced_to_strings() {
        let sast = serde_json::json!({"fileName": "a.py", "startLineNo": 42, "endLineNo": 42});
        let scan = AnalyzerScanResult { success: true, analyzer: "x".into(), scan_meta: Default::default(), bugs: vec![sample_bug(vec![], Some(sast))] };
        let payload = build_webhook_payload(&scan, "https://github.com/acme/repo", "t", analyzer_registry::ScanType::Sast);
        let sast_out = &payload["bugsList"][0]["sast"];
        assert_eq!(sast_out["startLineNo"], serde_json::json!("42"));
        assert_eq!(sast_out["endLineNo"], serde_json::json!("42"));
        assert!(sast_out["startLineNo"].is_string());
    }

    #[test]
    fn already_string_line_numbers_are_left_alone() {
        let sast = serde_json::json!({"startLineNo": "42", "endLineNo": "42"});
        let scan = AnalyzerScanResult { success: true, analyzer: "x".into(), scan_meta: Default::default(), bugs: vec![sample_bug(vec![], Some(sast))] };
        let payload = build_webhook_payload(&scan, "https://github.com/acme/repo", "t", analyzer_registry::ScanType::Sast);
        assert_eq!(payload["bugsList"][0]["sast"]["startLineNo"], serde_json::json!("42"));
    }

    #[test]
    fn analyzer_slugs_match_the_real_backend_connector_registry() {
        assert_eq!(webhook_analyzer_slug(analyzer_registry::ScanType::Sast), "strobes_sast");
        assert_eq!(webhook_analyzer_slug(analyzer_registry::ScanType::Sca), "strobes_sca");
        assert_eq!(webhook_analyzer_slug(analyzer_registry::ScanType::Container), "strobes_container_security");
        assert_eq!(webhook_analyzer_slug(analyzer_registry::ScanType::Dast), "strobes_dast");
        // No dedicated IaC connector exists in the backend — deliberately
        // reuses sast's slug rather than inventing one that would silently
        // no-op.
        assert_eq!(webhook_analyzer_slug(analyzer_registry::ScanType::Iac), "strobes_sast");
    }

    #[test]
    fn asset_types_match_the_real_backend_enum() {
        assert_eq!(webhook_asset_type(analyzer_registry::ScanType::Sast), "CODE_REPO");
        assert_eq!(webhook_asset_type(analyzer_registry::ScanType::Sca), "CODE_REPO");
        assert_eq!(webhook_asset_type(analyzer_registry::ScanType::Iac), "CODE_REPO");
        assert_eq!(webhook_asset_type(analyzer_registry::ScanType::Container), "CONTAINER_IMAGE");
        // WEB, not WEBSITE — verified live that WEBSITE silently orphans the
        // finding (see webhook_asset_type's doc comment).
        assert_eq!(webhook_asset_type(analyzer_registry::ScanType::Dast), "WEB");
    }

    #[test]
    fn asset_is_web_type_for_dast_with_matching_name_and_ref() {
        let scan = AnalyzerScanResult { success: true, analyzer: "zapanalyzer".into(), scan_meta: Default::default(), bugs: vec![sample_bug(vec![], None)] };
        let payload = build_webhook_payload(&scan, "https://target.example.com", "t", analyzer_registry::ScanType::Dast);
        let asset = &payload["bugsList"][0]["asset"];
        assert_eq!(asset["type"], "WEB");
        assert_eq!(asset["name"], "https://target.example.com");
        assert_eq!(asset["assetRef"], "https://target.example.com");
        assert_eq!(payload["analyzer"], "strobes_dast");
    }

    #[test]
    fn dast_bugs_carry_a_dast_subobject_so_bug_level_resolves_to_web() {
        // Without this, the backend's normalizer never assigns `bug_level =
        // Bug.web` (it's only set inside the `elif "dast" in bug_item`
        // branch), which makes asset-matching skip entirely and the bug gets
        // silently dropped with zero errors anywhere — confirmed live
        // against a real backend (asset created, bug never was).
        let scan = AnalyzerScanResult { success: true, analyzer: "zapanalyzer".into(), scan_meta: Default::default(), bugs: vec![sample_bug(vec![], None)] };
        let payload = build_webhook_payload(&scan, "https://target.example.com", "t", analyzer_registry::ScanType::Dast);
        let dast = &payload["bugsList"][0]["dast"];
        assert_eq!(dast["uri"], serde_json::json!(["https://target.example.com"]));
    }

    #[test]
    fn non_dast_bugs_have_no_dast_subobject() {
        let scan = AnalyzerScanResult { success: true, analyzer: "x".into(), scan_meta: Default::default(), bugs: vec![sample_bug(vec![], None)] };
        let payload = build_webhook_payload(&scan, "https://github.com/acme/repo", "t", analyzer_registry::ScanType::Sast);
        assert!(payload["bugsList"][0].get("dast").is_none());
    }

    #[test]
    fn iac_submits_as_code_repo_under_the_sast_slug() {
        let scan = AnalyzerScanResult { success: true, analyzer: "checkovanalyzer".into(), scan_meta: Default::default(), bugs: vec![sample_bug(vec![], None)] };
        let payload = build_webhook_payload(&scan, "https://github.com/acme/infra", "t", analyzer_registry::ScanType::Iac);
        assert_eq!(payload["bugsList"][0]["asset"]["type"], "CODE_REPO");
        assert_eq!(payload["analyzer"], "strobes_sast");
    }

    #[test]
    fn asset_is_container_image_with_matching_name_and_ref() {
        let scan = AnalyzerScanResult { success: true, analyzer: "trivyanalyzer".into(), scan_meta: Default::default(), bugs: vec![sample_bug(vec![], None)] };
        let payload = build_webhook_payload(&scan, "ghcr.io/acme/app:latest", "t", analyzer_registry::ScanType::Container);
        let asset = &payload["bugsList"][0]["asset"];
        assert_eq!(asset["type"], "CONTAINER_IMAGE");
        assert_eq!(asset["name"], "ghcr.io/acme/app:latest");
        assert_eq!(asset["assetRef"], "ghcr.io/acme/app:latest");
        assert_eq!(payload["analyzer"], "strobes_container_security");
    }

    /// The costliest possible mistake for this field: the backend's protobuf
    /// `Container` message has NO `affectedVersions`/`commit` fields at all
    /// (confirmed live — including any unrecognized field here makes
    /// protobuf JSON parsing reject the WHOLE finding, not just this field,
    /// so both the bug and its asset silently vanish). This test exists so
    /// nobody re-adds them by copying the (different) `package`/SCA shape.
    #[test]
    fn container_fields_are_whitelisted_to_the_real_protobuf_schema() {
        let mut bug = sample_bug(vec![], None);
        bug.container = Some(serde_json::json!({
            "packageName": "openssl",
            "installedVersion": "1.1.1",
            "fixedVersion": "1.1.1w",
            "cpe": "cpe:2.3:a:openssl:openssl:1.1.1:*:*:*:*:*:*:*",
            "digest": "sha256:deadbeef",
            "affectedVersions": "<1.1.1w", // must be dropped
            "commit": "",                  // must be dropped
        }));
        let scan = AnalyzerScanResult { success: true, analyzer: "x".into(), scan_meta: Default::default(), bugs: vec![bug] };
        let payload = build_webhook_payload(&scan, "ghcr.io/acme/app:latest", "t", analyzer_registry::ScanType::Container);
        let out = &payload["bugsList"][0]["container"];
        assert_eq!(out.as_object().unwrap().len(), 5, "expected exactly the 5 real fields, got: {out}");
        assert!(out.get("affectedVersions").is_none());
        assert!(out.get("commit").is_none());
        assert_eq!(out["packageName"], "openssl");
        assert_eq!(out["cpe"], serde_json::json!(["cpe:2.3:a:openssl:openssl:1.1.1:*:*:*:*:*:*:*"]));
    }

    #[test]
    fn sca_bugs_carry_a_package_subobject_so_bug_level_resolves_to_package() {
        // Without this, the backend's normalizer never assigns `bug_level =
        // Bug.package` (only set inside `if "package" in bug_item: if
        // packageName: ...`), so the finding gets silently dropped the same
        // way DAST bugs were before the `dast` sub-object fix — confirmed
        // live: a real SCA scan submitted 9 findings, the platform's
        // bugStats showed 0 landed, because `AnalyzerBug` didn't carry the
        // `package` field the analyzer's own JSON output actually emits.
        let mut bug = sample_bug(vec!["20"], None);
        bug.package = Some(serde_json::json!({
            "packageName": "flask",
            "installedVersion": "0.12",
            "fixedVersion": "0.12.3",
            "fileName": "requirements.txt",
            "ecosystem": "PIP",
            "branch": ["main"],
            "purl": "pkg:pypi/flask@0.12",
            "affectedVersions": "",
            "commit": "",
            "cpe": [],
            "isMalicious": false, // not whitelisted — must be dropped
        }));
        let scan = AnalyzerScanResult { success: true, analyzer: "dependency".into(), scan_meta: Default::default(), bugs: vec![bug] };
        let payload = build_webhook_payload(&scan, "https://github.com/acme/repo", "t", analyzer_registry::ScanType::Sca);
        let out = &payload["bugsList"][0]["package"];
        assert_eq!(out["packageName"], "flask");
        assert_eq!(out["ecosystem"], "PIP");
        assert_eq!(out["branch"], serde_json::json!(["main"]));
        assert!(out.get("isMalicious").is_none());
    }

    #[test]
    fn container_cpe_string_is_wrapped_as_a_repeated_field() {
        let mut bug = sample_bug(vec![], None);
        bug.container = Some(serde_json::json!({"packageName": "x", "cpe": "cpe:2.3:a:x:x:1:*:*:*:*:*:*:*"}));
        let scan = AnalyzerScanResult { success: true, analyzer: "x".into(), scan_meta: Default::default(), bugs: vec![bug] };
        let payload = build_webhook_payload(&scan, "ghcr.io/acme/app:latest", "t", analyzer_registry::ScanType::Container);
        assert!(payload["bugsList"][0]["container"]["cpe"].is_array());
    }
}

/// Analyzer severities are ints 5..1 — matches every scan we ran by hand
/// this session (trivy, the dependency analyzer, strobessastanalyzer, and
/// checkov once its wrapper bug was worked around).
/// One-shot startup banner for `strobes cicd <type>` — reuses the same
/// block-letter STROBES wordmark `strobes ci sast`'s live display uses, so
/// the two command families look like one product. Printed once to stderr
/// (never stdout, so `--output json|sarif` stays pipeable) right as a scan
/// kicks off.
fn print_cicd_banner(scan_type: analyzer_registry::ScanType) {
    for (i, line) in SAST_LOGO.iter().enumerate() {
        if i == SAST_LOGO.len() - 1 {
            eprintln!(
                "\x1b[1;32m{line}\x1b[0m  \x1b[2mCI/CD · {} scan\x1b[0m",
                scan_type.label().to_uppercase()
            );
        } else {
            eprintln!("\x1b[1;32m{line}\x1b[0m");
        }
    }
    eprintln!();
}

fn analyzer_severity_label(sev: u8) -> &'static str {
    match sev {
        5 => "critical",
        4 => "high",
        3 => "medium",
        2 => "low",
        1 => "info",
        _ => "unknown",
    }
}

fn print_analyzer_summary(
    result: &AnalyzerScanResult,
    scan_type: analyzer_registry::ScanType,
    target: &str,
    elapsed: std::time::Duration,
) {
    let total = result.bugs.len();
    let secs = elapsed.as_secs();
    let label = format!(" Strobes {} Scan Results ", scan_type.label().to_uppercase());
    // Fixed interior width for the top/divider/bottom borders — the top
    // border embeds `label` in place of leading dashes, so it must add up
    // to exactly `bar_width` chars too, or the right-hand corner drifts
    // (this used to be off-by-one and dropped the closing ┐ entirely).
    let bar_width = 64usize;
    let bar = "─".repeat(bar_width);
    let label_dashes = "─".repeat(bar_width.saturating_sub(1 + label.chars().count()));

    println!();
    println!("{BOLD}┌─{label}{label_dashes}┐{RESET}");
    println!("{BOLD}│{RESET}  Target   : {target}");
    println!("{BOLD}│{RESET}  Analyzer : {}", if result.analyzer.is_empty() { "?" } else { &result.analyzer });
    println!("{BOLD}│{RESET}  Version  : strobes-cli v{}", env!("CARGO_PKG_VERSION"));
    println!("{BOLD}│{RESET}  Duration : {secs}s");
    println!("{BOLD}│{RESET}  Total    : {BOLD}{total}{RESET} finding(s)");
    println!("{BOLD}├{bar}┤{RESET}");
    for sev in ["critical", "high", "medium", "low", "info"] {
        let n = result.bugs.iter().filter(|b| analyzer_severity_label(b.severity) == sev).count();
        if n > 0 {
            let color = sast_severity_color(sev);
            println!("{BOLD}│{RESET}  {color}{:<10}{RESET}{BOLD}{n:>4}{RESET}", sev.to_uppercase());
        }
    }
    println!("{BOLD}└{bar}┘{RESET}");

    if total == 0 {
        println!("\n{GREEN}✓ No vulnerabilities identified — clean scan.{RESET}");
        return;
    }

    println!("\n{BOLD}Vulnerabilities identified:{RESET}");
    let mut sorted = result.bugs.clone();
    sorted.sort_by(|a, b| b.severity.cmp(&a.severity));
    for (i, b) in sorted.iter().enumerate() {
        let sev = analyzer_severity_label(b.severity);
        let color = sast_severity_color(sev);
        println!(
            "\n{BOLD}#{}{RESET}  {color}[{}]{RESET}  {BOLD}{}{RESET}",
            i + 1,
            sev.to_uppercase(),
            b.title
        );
        if let Some(loc) = analyzer_bug_location(b) {
            println!("    {DIM}{loc}{RESET}");
        }
        if !b.description.trim().is_empty() {
            for line in wrap_text(&b.description, 76) {
                println!("    {line}");
            }
        }
        let mut tags = Vec::new();
        if let Some(cvss) = b.cvss {
            tags.push(format!("CVSS {cvss}"));
        }
        if let Some(cve) = &b.cve {
            if !cve.is_empty() {
                tags.push(format!("CVE: {}", cve.join(", ")));
            }
        }
        if let Some(cwe) = &b.cwe {
            if !cwe.is_empty() {
                tags.push(format!("CWE: {}", cwe.join(", ")));
            }
        }
        if !tags.is_empty() {
            println!("    {DIM}{}{RESET}", tags.join("  ·  "));
        }
    }
    println!();
}

/// Convert an analyzer's native findings to SARIF 2.1.0 JSON. Same shape as
/// `sast_to_sarif` above, adapted for int severities and the analyzer's own
/// nested detail blocks (file/line only present for sast-type findings —
/// container/dependency findings have no source location).
fn analyzer_to_sarif(result: &AnalyzerScanResult, scan_type: analyzer_registry::ScanType, target: &str) -> serde_json::Value {
    let rules: Vec<serde_json::Value> = result.bugs.iter().enumerate().map(|(i, b)| {
        serde_json::json!({
            "id": format!("STROBES-{}-{:03}", scan_type.label().to_uppercase(), i + 1),
            "shortDescription": { "text": b.title },
            "properties": { "severity": analyzer_severity_label(b.severity) },
        })
    }).collect();

    let results: Vec<serde_json::Value> = result.bugs.iter().enumerate().map(|(i, b)| {
        let level = match analyzer_severity_label(b.severity) {
            "critical" | "high" => "error",
            "medium" => "warning",
            "low" | "info" => "note",
            _ => "none",
        };
        let mut entry = serde_json::json!({
            "ruleId": format!("STROBES-{}-{:03}", scan_type.label().to_uppercase(), i + 1),
            "level": level,
            "message": { "text": format!("{}\n\n{}", b.title, b.description) },
        });
        if let Some(sast) = &b.sast {
            let file = sast.get("fileName").and_then(|v| v.as_str());
            let line = sast.get("startLineNo").and_then(|v| v.as_str()).and_then(|s| s.parse::<u64>().ok());
            if let Some(f) = file {
                let mut loc = serde_json::json!({
                    "physicalLocation": { "artifactLocation": { "uri": f, "uriBaseId": "%SRCROOT%" } }
                });
                if let Some(l) = line {
                    loc["physicalLocation"]["region"] = serde_json::json!({ "startLine": l });
                }
                entry["locations"] = serde_json::json!([loc]);
            }
        }
        entry
    }).collect();

    serde_json::json!({
        "$schema": "https://raw.githubusercontent.com/oasis-tcs/sarif-spec/master/Schemata/sarif-schema-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": format!("Strobes {}", result.analyzer),
                    "version": env!("CARGO_PKG_VERSION"),
                    "informationUri": "https://strobes.co",
                    "rules": rules,
                }
            },
            "results": results,
            "automationDetails": { "id": format!("strobes/cicd/{}/{target}", scan_type.label()) },
        }]
    })
}

/// Pull the file:line location (SAST) or package/installed/fixed-version
/// (container/SCA) out of a bug's analyzer-specific nested block, if any.
/// Shared by the CSV and HTML renderers so they agree with the text summary
/// on where this data lives.
fn analyzer_bug_location(b: &AnalyzerBug) -> Option<String> {
    if let Some(sast) = &b.sast {
        let file = sast.get("fileName").and_then(|v| v.as_str());
        let line = sast.get("startLineNo").and_then(|v| v.as_str());
        if let (Some(f), Some(l)) = (file, line) {
            return Some(format!("{f}:{l}"));
        }
    }
    if let Some(c) = &b.container {
        if let Some(pkg) = c.get("packageName").and_then(|v| v.as_str()) {
            let installed = c.get("installedVersion").and_then(|v| v.as_str()).unwrap_or("?");
            let fixed = c.get("fixedVersion").and_then(|v| v.as_str()).unwrap_or("?");
            return Some(format!("{pkg} {installed} → fix {fixed}"));
        }
    }
    None
}

fn csv_field(s: &str) -> String {
    if s.contains(['"', ',', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// RFC 4180 CSV export — one row per finding, spreadsheet-friendly for
/// import into Excel/Sheets or bulk triage tools.
fn analyzer_to_csv(result: &AnalyzerScanResult, target: &str) -> String {
    let mut out = String::from("severity,title,location,cvss,cve,cwe,description\n");
    let mut sorted = result.bugs.clone();
    sorted.sort_by(|a, b| b.severity.cmp(&a.severity));
    for b in &sorted {
        let sev = analyzer_severity_label(b.severity);
        let location = analyzer_bug_location(b).unwrap_or_default();
        let cvss = b.cvss.map(|v| v.to_string()).unwrap_or_default();
        let cve = b.cve.clone().unwrap_or_default().join("; ");
        let cwe = b.cwe.clone().unwrap_or_default().join("; ");
        out.push_str(&format!(
            "{},{},{},{},{},{},{}\n",
            csv_field(sev),
            csv_field(&b.title),
            csv_field(&location),
            csv_field(&cvss),
            csv_field(&cve),
            csv_field(&cwe),
            csv_field(&b.description),
        ));
    }
    let _ = target; // kept for signature symmetry with the other renderers
    out
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Self-contained (no external assets) HTML report — safe to open directly
/// or publish as a CI build artifact.
fn analyzer_to_html(
    result: &AnalyzerScanResult,
    scan_type: analyzer_registry::ScanType,
    target: &str,
    elapsed: std::time::Duration,
) -> String {
    let sev_color = |sev: &str| match sev {
        "critical" => "#b91c1c",
        "high" => "#dc2626",
        "medium" => "#d97706",
        "low" => "#0891b2",
        _ => "#6b7280",
    };
    let mut sorted = result.bugs.clone();
    sorted.sort_by(|a, b| b.severity.cmp(&a.severity));

    let mut counts_html = String::new();
    for sev in ["critical", "high", "medium", "low", "info"] {
        let n = result.bugs.iter().filter(|b| analyzer_severity_label(b.severity) == sev).count();
        if n > 0 {
            counts_html.push_str(&format!(
                "<span class=\"badge\" style=\"background:{}\">{} {}</span>",
                sev_color(sev),
                n,
                sev.to_uppercase(),
            ));
        }
    }

    let mut rows = String::new();
    for (i, b) in sorted.iter().enumerate() {
        let sev = analyzer_severity_label(b.severity);
        let location = analyzer_bug_location(b).unwrap_or_default();
        let mut tags = Vec::new();
        if let Some(cvss) = b.cvss {
            tags.push(format!("CVSS {cvss}"));
        }
        if let Some(cve) = &b.cve {
            if !cve.is_empty() {
                tags.push(format!("CVE: {}", cve.join(", ")));
            }
        }
        if let Some(cwe) = &b.cwe {
            if !cwe.is_empty() {
                tags.push(format!("CWE: {}", cwe.join(", ")));
            }
        }
        rows.push_str(&format!(
            r#"<tr>
                <td class="idx">#{}</td>
                <td><span class="sevpill" style="background:{}">{}</span></td>
                <td>
                    <div class="title">{}</div>
                    {}
                    <div class="desc">{}</div>
                    {}
                </td>
            </tr>"#,
            i + 1,
            sev_color(sev),
            sev.to_uppercase(),
            html_escape(&b.title),
            if location.is_empty() { String::new() } else { format!("<div class=\"loc\">{}</div>", html_escape(&location)) },
            html_escape(&b.description),
            if tags.is_empty() { String::new() } else { format!("<div class=\"tags\">{}</div>", html_escape(&tags.join("  ·  "))) },
        ));
    }

    format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Strobes {scan_label} Scan Report</title>
<style>
  body {{ font-family: -apple-system, Segoe UI, Helvetica, Arial, sans-serif; background: #0f1420; color: #e2e8f0; margin: 0; padding: 32px; }}
  .card {{ max-width: 900px; margin: 0 auto; background: #161c2c; border: 1px solid #2a3348; border-radius: 10px; padding: 24px 28px; }}
  h1 {{ font-size: 20px; margin: 0 0 4px; }}
  .meta {{ color: #94a3b8; font-size: 13px; margin-bottom: 16px; }}
  .meta b {{ color: #e2e8f0; }}
  .badge {{ display: inline-block; color: #fff; font-size: 12px; font-weight: 600; padding: 3px 10px; border-radius: 999px; margin: 0 6px 6px 0; }}
  table {{ width: 100%; border-collapse: collapse; margin-top: 16px; }}
  td {{ padding: 12px 10px; border-top: 1px solid #2a3348; vertical-align: top; }}
  td.idx {{ color: #64748b; font-size: 12px; white-space: nowrap; }}
  .sevpill {{ display: inline-block; color: #fff; font-size: 11px; font-weight: 700; padding: 2px 8px; border-radius: 6px; white-space: nowrap; }}
  .title {{ font-weight: 600; margin-bottom: 4px; }}
  .loc {{ font-family: SF Mono, Menlo, monospace; font-size: 12px; color: #64d9c9; margin-bottom: 6px; }}
  .desc {{ font-size: 13px; color: #cbd5e1; line-height: 1.5; }}
  .tags {{ font-size: 12px; color: #94a3b8; margin-top: 6px; }}
  .clean {{ color: #34d399; font-weight: 600; }}
</style>
</head>
<body>
  <div class="card">
    <h1>Strobes {scan_label} Scan Report</h1>
    <div class="meta">
      <b>Target:</b> {target_esc} &nbsp; <b>Analyzer:</b> {analyzer_esc} &nbsp;
      <b>Duration:</b> {secs}s &nbsp; <b>Total:</b> {total} finding(s)
    </div>
    <div>{counts_html}</div>
    {body}
  </div>
</body>
</html>
"#,
        scan_label = scan_type.label().to_uppercase(),
        target_esc = html_escape(target),
        analyzer_esc = html_escape(if result.analyzer.is_empty() { "?" } else { &result.analyzer }),
        secs = elapsed.as_secs(),
        total = result.bugs.len(),
        counts_html = counts_html,
        body = if rows.is_empty() {
            r#"<p class="clean">✓ No vulnerabilities identified — clean scan.</p>"#.to_string()
        } else {
            format!("<table>{rows}</table>")
        },
    )
}

/// `--fail-on SEVERITY` gate for `strobes cicd` — errors (causing a non-zero
/// exit) if any finding is at or above the threshold.
fn check_analyzer_gate(fail_on: &Option<String>, result: &AnalyzerScanResult) -> Result<()> {
    let Some(threshold) = fail_on else { return Ok(()) };
    let threshold_level = sast_severity_level(threshold);
    let matching = result
        .bugs
        .iter()
        .filter(|b| sast_severity_level(analyzer_severity_label(b.severity)) >= threshold_level)
        .count();
    if matching > 0 {
        return Err(anyhow!("{matching} finding(s) at or above '{threshold}' severity — failing build"));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
// ── Live scan display ─────────────────────────────────────────────────────────

const SAST_LOGO: &[&str] = &[
    " ███████╗████████╗██████╗  ██████╗ ██████╗ ███████╗███████╗",
    " ██╔════╝╚══██╔══╝██╔══██╗██╔═══██╗██╔══██╗██╔════╝██╔════╝",
    " ███████╗   ██║   ██████╔╝██║   ██║██████╔╝█████╗  ███████╗",
    " ╚════██║   ██║   ██╔══██╗██║   ██║██╔══██╗██╔══╝  ╚════██║",
    " ███████║   ██║   ██║  ██║╚██████╔╝██████╔╝███████╗███████║",
    " ╚══════╝   ╚═╝   ╚═╝  ╚═╝ ╚═════╝ ╚═════╝ ╚══════╝╚══════╝",
];
const SAST_SPINNER: &[char] = &['⣾', '⣽', '⣻', '⢿', '⡿', '⣟', '⣯', '⣷'];
// Logo(6) + subtitle(1) + blank(1) + stats(1) + blank(1) + bar(1) + blank(1) + msgs(3) = 15
const SAST_DISPLAY_HEIGHT: usize = 15;
const SAST_MSG_ROWS: usize = 3;

struct ScanDisplay {
    target: String,
    file_count: u64,
    byte_count: u64,
    timeout_secs: u64,
    messages: std::collections::VecDeque<String>,
    spinner_idx: usize,
    first_render: bool,
}

impl ScanDisplay {
    fn new(target: &str, file_count: u64, byte_count: u64, timeout_secs: u64) -> Self {
        Self {
            target: target.to_string(),
            file_count,
            byte_count,
            timeout_secs,
            messages: std::collections::VecDeque::new(),
            spinner_idx: 0,
            first_render: true,
        }
    }

    fn push(&mut self, msg: impl Into<String>) {
        self.messages.push_back(msg.into());
        while self.messages.len() > SAST_MSG_ROWS {
            self.messages.pop_front();
        }
    }

    fn render(&mut self, elapsed: std::time::Duration) {
        use std::io::Write as _;
        let mut buf = String::with_capacity(2048);

        // Erase previous block.
        if !self.first_render {
            for _ in 0..SAST_DISPLAY_HEIGHT {
                buf.push_str("\x1b[A\x1b[2K");
            }
        }
        self.first_render = false;

        // Logo — green.
        for (i, line) in SAST_LOGO.iter().enumerate() {
            if i == SAST_LOGO.len() - 1 {
                buf.push_str(&format!("\x1b[1;32m{line}\x1b[0m  \x1b[2mAI Security Scanner\x1b[0m\n"));
            } else {
                buf.push_str(&format!("\x1b[1;32m{line}\x1b[0m\n"));
            }
        }

        // Blank.
        buf.push('\n');

        // Stats row.
        let s = elapsed.as_secs();
        buf.push_str(&format!(
            "  \x1b[2mtarget\x1b[0m  \x1b[1m{:<18}\x1b[0m  \
             \x1b[2melapsed\x1b[0m  \x1b[1m{:02}:{:02}\x1b[0m  \
             \x1b[2mfiles\x1b[0m  {} \x1b[2m({:.1} KB)\x1b[0m\n",
            self.target,
            s / 60, s % 60,
            self.file_count, self.byte_count as f64 / 1024.0,
        ));

        // Blank.
        buf.push('\n');

        // Progress bar (elapsed / timeout, indeterminate feel with bouncing fill).
        let pct = (s as f64 / self.timeout_secs as f64).min(1.0);
        let bar_w = 38usize;
        let filled = (pct * bar_w as f64) as usize;
        let empty = bar_w - filled;
        let spin = SAST_SPINNER[self.spinner_idx % SAST_SPINNER.len()];
        self.spinner_idx += 1;
        buf.push_str(&format!(
            "  \x1b[32m{}\x1b[2m{}\x1b[0m  {} \x1b[2m{:>3.0}%  scanning…\x1b[0m\n",
            "▓".repeat(filled),
            "░".repeat(empty),
            spin,
            pct * 100.0,
        ));

        // Blank.
        buf.push('\n');

        // Last N message lines — always print exactly SAST_MSG_ROWS lines.
        let msgs: Vec<&str> = self.messages.iter().map(|s| s.as_str()).collect();
        for i in 0..SAST_MSG_ROWS {
            if let Some(m) = msgs.get(i) {
                // Trim to ~76 chars so lines never wrap.
                let display: String = m.chars().take(76).collect();
                let pad = if m.chars().count() > 76 { "…" } else { "" };
                buf.push_str(&format!("  \x1b[2m{display}{pad}\x1b[0m\n"));
            } else {
                buf.push('\n');
            }
        }

        let _ = std::io::stderr().write_all(buf.as_bytes());
        let _ = std::io::stderr().flush();
    }

    /// Erase the display block from the terminal.
    fn erase(&self) {
        use std::io::Write as _;
        let mut buf = String::new();
        for _ in 0..SAST_DISPLAY_HEIGHT {
            buf.push_str("\x1b[A\x1b[2K");
        }
        let _ = std::io::stderr().write_all(buf.as_bytes());
        let _ = std::io::stderr().flush();
    }
}

// ─────────────────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
async fn cmd_scan_sast(
    p: &config::Profile,
    dir: String,
    output_fmt: String,
    output_file: Option<String>,
    custom_prompt: Option<String>,
    workspace: Option<String>,
    model: Option<i64>,
    reasoning: Option<String>,
    timeout: u64,
    fail_on: Option<String>,
    exclude: Vec<String>,
    max_mb: u64,
) -> Result<()> {
    require_complete(p)?;

    // 1. Resolve source directory.
    let src = std::path::Path::new(&dir)
        .canonicalize()
        .map_err(|e| anyhow!("cannot access '{}': {}", dir, e))?;
    if !src.is_dir() {
        return Err(anyhow!("'{}' is not a directory", dir));
    }
    let target_name = src
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("scan")
        .to_string();

    // 2. Create a deterministic sandbox ID so re-runs reuse the same slot.
    let sandbox_id = format!(
        "sast-{}",
        target_name
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' })
            .collect::<String>()
    );
    let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
    let sandbox_path = home.join(".strobes-ai").join("sandboxes").join(&sandbox_id);

    // Wipe + recreate so we always scan fresh files.
    if sandbox_path.exists() {
        std::fs::remove_dir_all(&sandbox_path)?;
    }
    std::fs::create_dir_all(&sandbox_path)?;

    // 3. Copy files into sandbox.
    let max_bytes = max_mb * 1_000_000;
    eprintln!("copying {}  →  sandbox…", src.display());
    let (file_count, byte_count) = copy_dir_to_sandbox(&src, &sandbox_path, &exclude, max_bytes)
        .map_err(|e| anyhow!("{e}"))?;

    // 4. Point the sandbox env var at our directory.
    #[allow(deprecated)]
    std::env::set_var("STROBES_AI_SANDBOX", &sandbox_path);

    // 5. Build the prompt.
    let prompt = custom_prompt.unwrap_or_else(|| build_sast_prompt(&src, &sandbox_path));

    // 6. Create standalone thread (or workspace-bound if --workspace supplied).
    let client = api::ApiClient::new(p.clone())?;
    let thread_title = format!("SAST scan: {target_name}");
    let thread_id = client
        .create_thread(&thread_title, workspace.as_deref(), None)
        .await?;
    eprintln!("thread: {thread_id}");

    let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
    let handle = pulse::connect(p, &thread_id, tx, model, reasoning.clone()).await?;
    handle.send_user_message(&prompt);

    // 7. Live display.
    let mut display = ScanDisplay::new(&target_name, file_count, byte_count, timeout);
    let start = std::time::Instant::now();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(timeout);
    let mut render_tick = tokio::time::interval(std::time::Duration::from_millis(120));
    let mut full_text = String::new();

    // Initial render so the block is present before the first tick.
    display.render(start.elapsed());

    let run_result: Result<()> = loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                display.erase();
                eprintln!("error: scan timed out after {timeout}s — use --timeout to extend");
                break Err(anyhow!("timed out after {timeout}s"));
            }
            _ = render_tick.tick() => {
                display.render(start.elapsed());
            }
            ev_opt = rx.recv() => {
                match ev_opt {
                    None => {
                        display.erase();
                        break Ok(());
                    }
                    Some(ev) => match ev {
                        pulse::AppEvent::RunFinished(_) => {
                            display.erase();
                            break Ok(());
                        }
                        pulse::AppEvent::Stream(item) => match item.kind.as_str() {
                            "token" => {
                                if let Some(text) = &item.text {
                                    full_text.push_str(text);
                                }
                            }
                            "tool_start" => {
                                let name = item.tool_name.as_deref().unwrap_or("?");
                                let detail = item.detail.as_deref().unwrap_or("");
                                let msg = if detail.is_empty() {
                                    format!("▶ {name}")
                                } else {
                                    // Trim detail so line stays short.
                                    let d: String = detail.chars().take(48).collect();
                                    let ellipsis = if detail.len() > 48 { "…" } else { "" };
                                    format!("▶ {name}({d}{ellipsis})")
                                };
                                display.push(msg);
                                display.render(start.elapsed());
                            }
                            "tool_output" => {
                                let name = item.tool_name.as_deref().unwrap_or("?");
                                let detail = item.detail.as_deref().unwrap_or("");
                                if !detail.is_empty() {
                                    let d: String = detail.chars().take(52).collect();
                                    let ellipsis = if detail.len() > 52 { "…" } else { "" };
                                    display.push(format!("◀ {name}: {d}{ellipsis}"));
                                    display.render(start.elapsed());
                                }
                            }
                            "tool_failed" => {
                                let name = item.tool_name.as_deref().unwrap_or("?");
                                let err = item.detail.as_deref().unwrap_or("error");
                                display.push(format!("✗ {name}: {err}"));
                                display.render(start.elapsed());
                            }
                            _ => {
                                if let Some(text) = &item.text {
                                    full_text.push_str(text);
                                }
                            }
                        },
                        pulse::AppEvent::Error(e) => {
                            display.erase();
                            eprintln!("error: {e}");
                            break Err(anyhow!("agent error: {e}"));
                        }
                        pulse::AppEvent::Interrupt { .. } => {
                            display.erase();
                            eprintln!("error: agent requested input — run interactively for complex scans");
                            break Err(anyhow!("agent requested human input during non-interactive scan"));
                        }
                        _ => {}
                    },
                }
            }
        }
    };

    run_result?;
    let elapsed = start.elapsed();

    // 7. Parse findings from agent output.
    let mut findings = parse_sast_output(&full_text);
    findings.sort_by(|a, b| {
        sast_severity_level(&b.severity).cmp(&sast_severity_level(&a.severity))
    });

    // 8. Print summary to stderr / stdout.
    print_sast_summary(&findings, &target_name, elapsed);

    // 9. Produce structured output.
    let output_content = match output_fmt.as_str() {
        "json" => {
            serde_json::to_string_pretty(&serde_json::json!({
                "scan_target": target_name,
                "workspace_id": workspace,
                "thread_id": thread_id,
                "elapsed_secs": elapsed.as_secs(),
                "findings": findings,
            }))?
        }
        "sarif" => {
            serde_json::to_string_pretty(&sast_to_sarif(&findings, &target_name))?
        }
        _ => String::new(), // text summary already printed above
    };

    if !output_content.is_empty() {
        if let Some(ref path) = output_file {
            std::fs::write(path, &output_content)?;
            eprintln!("results saved → {path}");
        } else {
            println!("{output_content}");
        }
    } else if let Some(ref path) = output_file {
        // text format + output file: save the raw agent text.
        std::fs::write(path, &full_text)?;
        eprintln!("raw output saved → {path}");
    }

    // 10. Gate on severity threshold.
    if let Some(threshold) = &fail_on {
        let level = sast_severity_level(threshold);
        let blocking: Vec<_> = findings
            .iter()
            .filter(|f| sast_severity_level(&f.severity) >= level)
            .collect();
        if !blocking.is_empty() {
            return Err(anyhow!(
                "{} finding(s) at or above '{}' severity",
                blocking.len(),
                threshold
            ));
        }
    }

    Ok(())
}

// ── strobes ci sca ──────────────────────────────────────────────────────────

/// A resolved dependency with ecosystem, version, and dependency chain.
#[derive(Debug, Clone, serde::Serialize)]
struct Dep {
    name: String,
    version: String,
    ecosystem: String,
    is_direct: bool,
    /// chain of names that pull this in, innermost first
    via: Vec<String>,
    manifest: String,
}

/// A vulnerability returned by OSV.dev for a single package.
#[derive(Debug, Clone, serde::Serialize)]
struct OsvVuln {
    id: String,
    aliases: Vec<String>,
    summary: String,
    severity: String,        // critical / high / medium / low / unknown
    cvss_score: Option<f64>,
    fix_versions: Vec<String>,
    details: String,
    /// the package this vuln was found on
    pkg_name: String,
    pkg_version: String,
    pkg_ecosystem: String,
    is_direct: bool,
    via: Vec<String>,
    manifest: String,
}

/// Final finding after AI reachability analysis.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ScaFinding {
    severity: String,
    title: String,
    cve_id: String,
    package: String,
    version: String,
    is_direct: bool,
    via: Vec<String>,
    fix_version: String,
    reachable: bool,
    reachability_confidence: String,  // confirmed / likely / unlikely / unknown
    description: String,
    ai_reasoning: String,
}

// ── Language parsers ───────────────────────────────────────────────────────

fn parse_all_deps(dir: &std::path::Path) -> Vec<Dep> {
    let mut deps = vec![];
    deps.extend(parse_python_deps(dir));
    deps.extend(parse_nodejs_deps(dir));
    deps.extend(parse_go_deps(dir));
    deps.extend(parse_rust_deps(dir));
    deps.extend(parse_ruby_deps(dir));
    deps.extend(parse_php_deps(dir));
    deps.extend(parse_java_deps(dir));
    deps.extend(parse_dotnet_deps(dir));
    // Deduplicate by (ecosystem, name, version) — keep first occurrence.
    let mut seen = std::collections::HashSet::new();
    deps.retain(|d| seen.insert((d.ecosystem.clone(), d.name.to_lowercase(), d.version.clone())));
    deps
}

/// Parse `name==version` style lines; handles `>=`, `~=`, `!=`, extras.
fn parse_python_deps(dir: &std::path::Path) -> Vec<Dep> {
    let mut deps = vec![];

    // requirements*.txt
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = entry.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with("requirements") && name.ends_with(".txt") {
            let content = std::fs::read_to_string(&p).unwrap_or_default();
            for line in content.lines() {
                let line = line.split('#').next().unwrap_or("").trim();
                if line.is_empty() || line.starts_with('-') { continue; }
                // Strip extras: requests[security]==2.28.0  ->  requests==2.28.0
                let line = line.split('[').next().unwrap_or(line);
                if let Some((pkg, ver)) = split_pep440(line) {
                    deps.push(Dep {
                        name: pkg,
                        version: ver,
                        ecosystem: "PyPI".into(),
                        is_direct: true,
                        via: vec![],
                        manifest: name.to_string(),
                    });
                }
            }
        }
    }

    // poetry.lock
    let poetry = dir.join("poetry.lock");
    if let Ok(content) = std::fs::read_to_string(&poetry) {
        let mut in_pkg = false;
        let mut cur_name = String::new();
        let mut cur_ver = String::new();
        for line in content.lines() {
            if line == "[[package]]" {
                if !cur_name.is_empty() && !cur_ver.is_empty() {
                    deps.push(Dep { name: cur_name.clone(), version: cur_ver.clone(),
                        ecosystem: "PyPI".into(), is_direct: false, via: vec![], manifest: "poetry.lock".into() });
                }
                in_pkg = true; cur_name.clear(); cur_ver.clear();
            } else if in_pkg {
                if let Some(v) = toml_str_field(line, "name") { cur_name = v; }
                if let Some(v) = toml_str_field(line, "version") { cur_ver = v; }
            }
        }
        if !cur_name.is_empty() && !cur_ver.is_empty() {
            deps.push(Dep { name: cur_name, version: cur_ver, ecosystem: "PyPI".into(),
                is_direct: false, via: vec![], manifest: "poetry.lock".into() });
        }
    }

    // Pipfile.lock — JSON {"default": {"requests": {"version": "==2.28.0"}}}
    let pipfile = dir.join("Pipfile.lock");
    if let Ok(content) = std::fs::read_to_string(&pipfile) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&content) {
            for section in &["default", "develop"] {
                if let Some(pkgs) = v.get(section).and_then(|s| s.as_object()) {
                    for (pkg, meta) in pkgs {
                        if let Some(ver) = meta.get("version").and_then(|v| v.as_str()) {
                            let ver = ver.trim_start_matches("==").to_string();
                            deps.push(Dep { name: pkg.clone(), version: ver,
                                ecosystem: "PyPI".into(), is_direct: true, via: vec![],
                                manifest: "Pipfile.lock".into() });
                        }
                    }
                }
            }
        }
    }

    deps
}

fn split_pep440(spec: &str) -> Option<(String, String)> {
    // e.g. "requests==2.28.0", "django>=4.0", "flask~=3.0.0"
    for op in &["===", "~=", "==", ">=", "<=", "!=", ">", "<"] {
        if let Some(idx) = spec.find(op) {
            let name = spec[..idx].trim().to_string();
            let ver_part = spec[idx + op.len()..].trim();
            // Take only the first constraint if comma-separated.
            let ver = ver_part.split(',').next().unwrap_or(ver_part).trim().to_string();
            if !name.is_empty() && !ver.is_empty() {
                return Some((name, ver));
            }
        }
    }
    None
}

fn parse_nodejs_deps(dir: &std::path::Path) -> Vec<Dep> {
    let mut deps = vec![];

    // package-lock.json v2/v3 — "packages" map is the full tree
    let lockfile = dir.join("package-lock.json");
    if let Ok(content) = std::fs::read_to_string(&lockfile) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&content) {
            // Direct deps listed in package.json
            let direct: std::collections::HashSet<String> = v
                .get("packages").and_then(|p| p.get(""))
                .and_then(|root| root.get("dependencies")).and_then(|d| d.as_object())
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default();

            if let Some(pkgs) = v.get("packages").and_then(|p| p.as_object()) {
                for (path, meta) in pkgs {
                    if path.is_empty() { continue; }
                    let name = path.trim_start_matches("node_modules/").to_string();
                    // Handle scoped: node_modules/@scope/pkg -> @scope/pkg
                    if let Some(ver) = meta.get("version").and_then(|v| v.as_str()) {
                        let is_direct = direct.contains(&name);
                        deps.push(Dep { name, version: ver.to_string(),
                            ecosystem: "npm".into(), is_direct, via: vec![],
                            manifest: "package-lock.json".into() });
                    }
                }
            }
        }
    }

    // yarn.lock fallback — "name@version:\n  version \"x.y.z\""
    if deps.is_empty() {
        let yarn = dir.join("yarn.lock");
        if let Ok(content) = std::fs::read_to_string(&yarn) {
            let mut cur_spec = String::new();
            for line in content.lines() {
                if line.is_empty() || line.starts_with('#') { cur_spec.clear(); continue; }
                if !line.starts_with(' ') && line.ends_with(':') {
                    cur_spec = line.trim_end_matches(':').split('@').next().unwrap_or("").trim_matches('"').to_string();
                } else if line.trim().starts_with("version") && !cur_spec.is_empty() {
                    let ver = line.trim().trim_start_matches("version").trim().trim_matches('"').to_string();
                    if !ver.is_empty() {
                        deps.push(Dep { name: cur_spec.clone(), version: ver,
                            ecosystem: "npm".into(), is_direct: false, via: vec![],
                            manifest: "yarn.lock".into() });
                        cur_spec.clear();
                    }
                }
            }
        }
    }

    // package.json fallback for unpinned deps (name only, no version — skip OSV query)
    // Already covered by package-lock.json above; skip to avoid duplicates.
    deps
}

fn parse_go_deps(dir: &std::path::Path) -> Vec<Dep> {
    let mut deps = vec![];
    // go.mod — direct deps
    let gomod = dir.join("go.mod");
    if let Ok(content) = std::fs::read_to_string(&gomod) {
        let mut in_require = false;
        for line in content.lines() {
            let t = line.trim();
            if t == "require (" { in_require = true; continue; }
            if t == ")" { in_require = false; continue; }
            let parts: Vec<&str> = if in_require {
                t.split_whitespace().collect()
            } else if t.starts_with("require ") {
                t.split_whitespace().skip(1).collect()
            } else {
                continue;
            };
            if parts.len() >= 2 && !parts[0].starts_with("//") {
                let ver = parts[1].trim_start_matches('v').to_string();
                deps.push(Dep { name: parts[0].to_string(), version: ver,
                    ecosystem: "Go".into(), is_direct: true, via: vec![],
                    manifest: "go.mod".into() });
            }
        }
    }
    // go.sum — transitive (module path + version, one per line, space-separated)
    let gosum = dir.join("go.sum");
    if let Ok(content) = std::fs::read_to_string(&gosum) {
        for line in content.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 2 {
                let modpath = parts[0];
                let ver_raw = parts[1];
                // skip go.mod hash entries (end with /go.mod)
                if ver_raw.contains("/go.mod") { continue; }
                let ver = ver_raw.split('/').next().unwrap_or(ver_raw)
                    .trim_start_matches('v').to_string();
                let already_direct = deps.iter().any(|d| d.name == modpath);
                deps.push(Dep { name: modpath.to_string(), version: ver,
                    ecosystem: "Go".into(), is_direct: already_direct, via: vec![],
                    manifest: "go.sum".into() });
            }
        }
    }
    deps
}

fn parse_rust_deps(dir: &std::path::Path) -> Vec<Dep> {
    let mut deps = vec![];
    let lock = dir.join("Cargo.lock");
    if let Ok(content) = std::fs::read_to_string(&lock) {
        // Read direct deps from Cargo.toml for is_direct flag.
        let direct: std::collections::HashSet<String> = {
            let toml = dir.join("Cargo.toml");
            std::fs::read_to_string(&toml).unwrap_or_default()
                .lines()
                .filter_map(|l| {
                    let t = l.trim();
                    if t.starts_with('[') { return None; }
                    t.split('=').next().map(|n| n.trim().trim_matches('"').to_string())
                })
                .collect()
        };
        let mut cur_name = String::new();
        let mut cur_ver = String::new();
        for line in content.lines() {
            if line == "[[package]]" {
                if !cur_name.is_empty() && !cur_ver.is_empty() {
                    let is_direct = direct.contains(&cur_name);
                    deps.push(Dep { name: cur_name.clone(), version: cur_ver.clone(),
                        ecosystem: "crates.io".into(), is_direct, via: vec![],
                        manifest: "Cargo.lock".into() });
                }
                cur_name.clear(); cur_ver.clear();
            } else {
                if let Some(v) = toml_str_field(line, "name") { cur_name = v; }
                if let Some(v) = toml_str_field(line, "version") { cur_ver = v; }
            }
        }
        if !cur_name.is_empty() && !cur_ver.is_empty() {
            deps.push(Dep { name: cur_name, version: cur_ver, ecosystem: "crates.io".into(),
                is_direct: false, via: vec![], manifest: "Cargo.lock".into() });
        }
    }
    deps
}

fn parse_ruby_deps(dir: &std::path::Path) -> Vec<Dep> {
    let mut deps = vec![];
    let lock = dir.join("Gemfile.lock");
    if let Ok(content) = std::fs::read_to_string(&lock) {
        let mut in_gems = false;
        for line in content.lines() {
            let t = line.trim();
            if t == "GEM" || t == "GIT" || t == "PATH" { in_gems = false; }
            if t == "specs:" { in_gems = true; continue; }
            if in_gems && !t.is_empty() {
                // "    rails (7.1.2)"
                if let Some(idx) = t.find(" (") {
                    let name = t[..idx].trim().to_string();
                    let ver = t[idx+2..].trim_end_matches(')').to_string();
                    deps.push(Dep { name, version: ver, ecosystem: "RubyGems".into(),
                        is_direct: false, via: vec![], manifest: "Gemfile.lock".into() });
                }
            }
        }
    }
    deps
}

fn parse_php_deps(dir: &std::path::Path) -> Vec<Dep> {
    let mut deps = vec![];
    let lock = dir.join("composer.lock");
    if let Ok(content) = std::fs::read_to_string(&lock) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&content) {
            for section in &["packages", "packages-dev"] {
                if let Some(pkgs) = v.get(section).and_then(|p| p.as_array()) {
                    for pkg in pkgs {
                        let name = pkg.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
                        let ver = pkg.get("version").and_then(|v| v.as_str())
                            .unwrap_or("").trim_start_matches('v').to_string();
                        if !name.is_empty() && !ver.is_empty() {
                            deps.push(Dep { name, version: ver, ecosystem: "Packagist".into(),
                                is_direct: true, via: vec![], manifest: "composer.lock".into() });
                        }
                    }
                }
            }
        }
    }
    deps
}

fn parse_java_deps(dir: &std::path::Path) -> Vec<Dep> {
    let mut deps = vec![];
    let pom = dir.join("pom.xml");
    if let Ok(content) = std::fs::read_to_string(&pom) {
        // Rough XML parse: find <dependency> blocks and extract groupId/artifactId/version.
        for block in content.split("<dependency>").skip(1) {
            let end = block.find("</dependency>").unwrap_or(block.len());
            let block = &block[..end];
            let group = xml_tag(block, "groupId").unwrap_or_default();
            let artifact = xml_tag(block, "artifactId").unwrap_or_default();
            let ver = xml_tag(block, "version").unwrap_or_default();
            if !group.is_empty() && !artifact.is_empty() && !ver.is_empty() {
                // Skip version properties like ${spring.version} — can't resolve.
                if ver.starts_with('$') { continue; }
                let name = format!("{}:{}", group, artifact);
                deps.push(Dep { name, version: ver, ecosystem: "Maven".into(),
                    is_direct: true, via: vec![], manifest: "pom.xml".into() });
            }
        }
    }
    // build.gradle — best-effort regex for implementation/api 'group:artifact:version'
    let gradle = dir.join("build.gradle");
    if let Ok(content) = std::fs::read_to_string(&gradle) {
        for line in content.lines() {
            let t = line.trim();
            for kw in &["implementation", "api", "compile", "testImplementation"] {
                if t.starts_with(kw) {
                    // Extract quoted string like 'com.example:lib:1.2.3'
                    for quote in &['\'', '"'] {
                        if let Some(start) = t.find(*quote) {
                            if let Some(end) = t[start+1..].find(*quote) {
                                let dep_str = &t[start+1..start+1+end];
                                let parts: Vec<&str> = dep_str.split(':').collect();
                                if parts.len() == 3 {
                                    let name = format!("{}:{}", parts[0], parts[1]);
                                    deps.push(Dep { name, version: parts[2].to_string(),
                                        ecosystem: "Maven".into(), is_direct: true, via: vec![],
                                        manifest: "build.gradle".into() });
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    deps
}

fn parse_dotnet_deps(dir: &std::path::Path) -> Vec<Dep> {
    let mut deps = vec![];
    // packages.lock.json (NuGet lock file)
    let lock = dir.join("packages.lock.json");
    if let Ok(content) = std::fs::read_to_string(&lock) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&content) {
            if let Some(frameworks) = v.get("dependencies").and_then(|d| d.as_object()) {
                for (_framework, pkgs) in frameworks {
                    if let Some(pkgs) = pkgs.as_object() {
                        for (name, meta) in pkgs {
                            let ver = meta.get("resolved").and_then(|v| v.as_str())
                                .unwrap_or("").to_string();
                            if !ver.is_empty() {
                                let is_direct = meta.get("type").and_then(|t| t.as_str()) == Some("Direct");
                                deps.push(Dep { name: name.clone(), version: ver,
                                    ecosystem: "NuGet".into(), is_direct, via: vec![],
                                    manifest: "packages.lock.json".into() });
                            }
                        }
                    }
                }
            }
        }
    }
    // .csproj PackageReference fallback
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("csproj") {
            let content = std::fs::read_to_string(&p).unwrap_or_default();
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
            for block in content.split("<PackageReference").skip(1) {
                let name = xml_attr(block, "Include").unwrap_or_default();
                let ver = xml_attr(block, "Version").unwrap_or_default();
                if !name.is_empty() && !ver.is_empty() {
                    deps.push(Dep { name, version: ver, ecosystem: "NuGet".into(),
                        is_direct: true, via: vec![], manifest: fname.clone() });
                }
            }
        }
    }
    deps
}

// ── Mini XML/TOML helpers ──────────────────────────────────────────────────

fn xml_tag(s: &str, tag: &str) -> Option<String> {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let start = s.find(&open)? + open.len();
    let end = s[start..].find(&close)?;
    Some(s[start..start + end].trim().to_string())
}

fn xml_attr(s: &str, attr: &str) -> Option<String> {
    let needle = format!("{}=\"", attr);
    let start = s.find(&needle)? + needle.len();
    let end = s[start..].find('"')?;
    Some(s[start..start + end].to_string())
}

fn toml_str_field(line: &str, key: &str) -> Option<String> {
    let needle = format!("{} = ", key);
    if line.trim().starts_with(&needle) || line.trim() == key {
        let after = line.trim().trim_start_matches(&needle);
        Some(after.trim().trim_matches('"').to_string())
    } else {
        None
    }
}

// ── OSV.dev batch query ────────────────────────────────────────────────────

async fn query_osv(deps: &[Dep]) -> anyhow::Result<Vec<OsvVuln>> {
    if deps.is_empty() { return Ok(vec![]); }
    let client = std::sync::Arc::new(
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()?
    );

    // Pass 1 — querybatch: returns only (id, modified) per vuln.
    // Collect (dep_index, vuln_id) pairs across all chunks.
    let mut dep_vuln_ids: Vec<(usize, String)> = vec![];   // (dep index, osv id)
    for chunk in deps.chunks(1000) {
        let queries: Vec<serde_json::Value> = chunk.iter().map(|d| {
            serde_json::json!({
                "package": { "name": d.name, "ecosystem": d.ecosystem },
                "version": d.version,
            })
        }).collect();
        let chunk_start = deps.iter().position(|d| {
            d.name == chunk[0].name && d.ecosystem == chunk[0].ecosystem
        }).unwrap_or(0);

        let body = serde_json::json!({ "queries": queries });
        let resp = client
            .post("https://api.osv.dev/v1/querybatch")
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let code = resp.status();
            eprintln!("OSV.dev returned {code} — skipping CVE query");
            continue;
        }

        let data: serde_json::Value = resp.json().await?;
        let results = data.get("results").and_then(|r| r.as_array()).cloned().unwrap_or_default();
        for (i, result) in results.iter().enumerate() {
            // OSV querybatch returns abbreviated entries (id + modified only).
            // Collect the IDs; full details fetched in pass 2.
            let vuln_arr = result.get("vulns").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            for vuln in vuln_arr {
                if let Some(id) = vuln.get("id").and_then(|v| v.as_str()) {
                    dep_vuln_ids.push((chunk_start + i, id.to_string()));
                }
            }
        }
    }

    if dep_vuln_ids.is_empty() { return Ok(vec![]); }

    // Pass 2 — fetch full vuln details for each unique ID concurrently.
    let unique_ids: Vec<String> = {
        let mut seen = std::collections::HashSet::new();
        dep_vuln_ids.iter().filter_map(|(_, id)| {
            if seen.insert(id.clone()) { Some(id.clone()) } else { None }
        }).collect()
    };

    // Fetch in batches of 20 concurrent requests to avoid hammering OSV.
    let mut vuln_details: std::collections::HashMap<String, serde_json::Value> = std::collections::HashMap::new();
    for id_batch in unique_ids.chunks(20) {
        let futures: Vec<_> = id_batch.iter().map(|id| {
            let client = client.clone();
            let id = id.clone();
            async move {
                let url = format!("https://api.osv.dev/v1/vulns/{}", id);
                let resp = client.get(&url).send().await.ok()?;
                if resp.status().is_success() {
                    let v: serde_json::Value = resp.json().await.ok()?;
                    Some((id, v))
                } else {
                    None
                }
            }
        }).collect();
        let results = futures_util::future::join_all(futures).await;
        for item in results.into_iter().flatten() {
            vuln_details.insert(item.0, item.1);
        }
    }

    // Pass 3 — assemble OsvVuln entries, mapping dep back by index.
    let mut all_vulns = vec![];
    for (dep_idx, osv_id) in &dep_vuln_ids {
        let dep = &deps[*dep_idx];
        let Some(vuln) = vuln_details.get(osv_id) else { continue; };

        let id = vuln.get("id").and_then(|v| v.as_str()).unwrap_or(osv_id).to_string();
        // "aliases" for most ecosystems; Debian uses "upstream" for CVE IDs.
        let mut aliases: Vec<String> = vuln.get("aliases")
            .and_then(|a| a.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        if let Some(upstream) = vuln.get("upstream").and_then(|u| u.as_array()) {
            for v in upstream {
                if let Some(s) = v.as_str() {
                    if !aliases.contains(&s.to_string()) { aliases.push(s.to_string()); }
                }
            }
        }
        let details = vuln.get("details").and_then(|v| v.as_str()).unwrap_or("").to_string();
        // Debian OSV entries have no "summary" — use first sentence of details.
        let summary = vuln.get("summary").and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                details.split(". ").next().unwrap_or(&details).chars().take(120).collect()
            });
        let (severity, cvss_score) = extract_osv_severity(vuln);
        let fix_versions = extract_fix_versions(vuln);

        all_vulns.push(OsvVuln {
            id, aliases, summary, severity, cvss_score,
            fix_versions, details,
            pkg_name: dep.name.clone(),
            pkg_version: dep.version.clone(),
            pkg_ecosystem: dep.ecosystem.clone(),
            is_direct: dep.is_direct,
            via: dep.via.clone(),
            manifest: dep.manifest.clone(),
        });
    }
    Ok(all_vulns)
}

fn extract_osv_severity(vuln: &serde_json::Value) -> (String, Option<f64>) {
    // 1. Try severity[].type == CVSS_V3 — score may be a number or a vector string.
    if let Some(sevs) = vuln.get("severity").and_then(|s| s.as_array()) {
        for sev in sevs {
            let t = sev.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if t == "CVSS_V3" || t == "CVSS_V4" {
                if let Some(score_str) = sev.get("score").and_then(|s| s.as_str()) {
                    // Numeric score (e.g. "7.5")
                    if let Ok(n) = score_str.parse::<f64>() {
                        return (cvss_label(n), Some(n));
                    }
                    // CVSS vector string (e.g. "CVSS:3.1/AV:N/AC:L/...")
                    if score_str.starts_with("CVSS:") {
                        let sev = cvss_vector_severity(score_str);
                        return (sev, None);
                    }
                }
            }
        }
    }
    // 2. database_specific.severity (GitHub, OSS-Fuzz, etc.)
    if let Some(sev) = vuln.get("database_specific")
        .and_then(|d| d.get("severity"))
        .and_then(|s| s.as_str())
    {
        return (normalise_severity(sev), None);
    }
    // 3. ecosystem_specific.urgency (Debian/Ubuntu)
    if let Some(affected) = vuln.get("affected").and_then(|a| a.as_array()) {
        for aff in affected {
            if let Some(urgency) = aff.get("ecosystem_specific")
                .and_then(|e| e.get("urgency"))
                .and_then(|u| u.as_str())
            {
                match urgency.to_lowercase().as_str() {
                    "unimportant" | "not yet assigned" => continue,
                    "low" | "minor" => return ("low".to_string(), None),
                    "medium" | "moderate" => return ("medium".to_string(), None),
                    "high" | "important" | "critical" | "grave" => return ("high".to_string(), None),
                    _ => continue,
                };
            }
        }
    }
    ("medium".to_string(), None)  // safe default — better to over-report than miss
}

fn normalise_severity(s: &str) -> String {
    match s.to_lowercase().as_str() {
        "critical" => "critical".to_string(),
        "high" | "important" => "high".to_string(),
        "moderate" | "medium" => "medium".to_string(),
        "low" | "minor" => "low".to_string(),
        _ => "medium".to_string(),
    }
}

/// Parse a CVSS v3/v4 vector string to a rough severity label.
/// E.g. "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H" → "critical"
fn cvss_vector_severity(vector: &str) -> String {
    let av_network = vector.contains("/AV:N");
    let scope_changed = vector.contains("/S:C");
    let c_high = vector.contains("/C:H");
    let i_high = vector.contains("/I:H");
    let a_high = vector.contains("/A:H");
    let c_low  = vector.contains("/C:L");
    let i_low  = vector.contains("/I:L");

    if (c_high && i_high) || (scope_changed && (c_high || i_high)) {
        if av_network { return "critical".to_string(); }
        return "high".to_string();
    }
    if c_high || i_high || a_high {
        return "high".to_string();
    }
    if c_low || i_low || vector.contains("/A:L") {
        return "medium".to_string();
    }
    "low".to_string()
}

fn cvss_label(score: f64) -> String {
    match score as u32 {
        0 => "low".to_string(),
        1..=3 => "low".to_string(),
        4..=6 => "medium".to_string(),
        7..=8 => "high".to_string(),
        _ => "critical".to_string(),
    }
}

fn extract_fix_versions(vuln: &serde_json::Value) -> Vec<String> {
    let mut fixes = vec![];
    if let Some(affected) = vuln.get("affected").and_then(|a| a.as_array()) {
        for aff in affected {
            if let Some(ranges) = aff.get("ranges").and_then(|r| r.as_array()) {
                for range in ranges {
                    if let Some(events) = range.get("events").and_then(|e| e.as_array()) {
                        for ev in events {
                            if let Some(fixed) = ev.get("fixed").and_then(|f| f.as_str()) {
                                fixes.push(fixed.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    fixes.dedup();
    fixes
}

// ── AI reachability prompt ─────────────────────────────────────────────────

fn build_sca_prompt(target: &str, vulns: &[OsvVuln]) -> String {
    let vuln_list = vulns.iter().enumerate().map(|(i, v)| {
        let cve = v.aliases.iter().find(|a| a.starts_with("CVE-")).cloned()
            .unwrap_or_else(|| v.id.clone());
        let fix = if v.fix_versions.is_empty() { "no fix yet".to_string() }
                  else { v.fix_versions.join(", ") };
        let via_str = if v.via.is_empty() { "direct dependency".to_string() }
                      else { format!("transitive via: {}", v.via.join(" -> ")) };
        format!(
            "  [{idx}] {cve} | {sev} | {pkg}@{ver} | {via}\n       Summary: {summary}\n       Fix: {fix}",
            idx = i + 1, cve = cve, sev = v.severity.to_uppercase(),
            pkg = v.pkg_name, ver = v.pkg_version, via = via_str,
            summary = v.summary, fix = fix
        )
    }).collect::<Vec<_>>().join("\n\n");

    format!(
        r#"You are a security engineer performing a Software Composition Analysis (SCA) reachability audit.

Target codebase: {target}
The source code is available in your local sandbox — use your tools to read and analyse it.

## CVEs Found in Dependencies

{vuln_list}

## Your Task

For EACH CVE above, determine:

1. **Reachable** — Does the application actually call the vulnerable component?
   - Read the package's import/usage in the codebase
   - Trace the call path from application code → vulnerable function
   - Consider all import styles (direct import, transitive re-export, dynamic require)

2. **Exploitable in context** — Even if reachable, is the vulnerable code path triggered by attacker-controlled input?
   - Does untrusted data (HTTP request params, user input, external files) flow into the vulnerable function?
   - Are there compensating controls (input validation, WAF, auth gates) that block exploitation?

3. **Verdict** — For each CVE:
   - `confirmed_reachable` — called with untrusted input, no effective mitigation
   - `likely_reachable` — called but can't fully trace input source
   - `not_reachable` — imported but the vulnerable function/path is never called
   - `unknown` — can't determine from source alone (e.g. runtime-only, config-driven)

## Output Format

After your analysis, output a JSON block EXACTLY like this:

```json
{{
  "scan_target": "{target}",
  "findings": [
    {{
      "severity": "critical",
      "title": "SQL Injection via requests CVE-2024-XXXX — confirmed reachable",
      "cve_id": "CVE-2024-XXXX",
      "package": "requests",
      "version": "2.28.0",
      "is_direct": true,
      "via": [],
      "fix_version": "2.31.0",
      "reachable": true,
      "reachability_confidence": "confirmed_reachable",
      "description": "The vulnerable session handling in requests is called from api/client.py line 42 with user-supplied URLs. No validation is applied before the call.",
      "ai_reasoning": "Found import of requests in api/client.py. fetch_user_data() on line 42 passes request.args.get('url') directly to requests.get(). This is attacker-controlled input reaching the vulnerable function."
    }}
  ]
}}
```

Only include CVEs that are `confirmed_reachable` or `likely_reachable` in the JSON.
Briefly note `not_reachable` ones in your analysis text but exclude them from the findings JSON.
Begin."#
    )
}

// ── Output formatters ──────────────────────────────────────────────────────

fn print_sca_summary(vulns: &[OsvVuln], findings: &[ScaFinding], target: &str, elapsed: std::time::Duration, skip_ai: bool) {
    let total_vulns = vulns.len();
    let reachable = findings.iter().filter(|f| f.reachable).count();
    println!();
    println!("{BOLD}┌─ Strobes SCA Results ────────────────────────────────────────┐{RESET}");
    println!("{BOLD}│{RESET}  Target  : {target}");
    println!("{BOLD}│{RESET}  Time    : {}s", elapsed.as_secs());
    println!("{BOLD}│{RESET}  CVEs    : {BOLD}{total_vulns}{RESET} found in dependencies");
    if !skip_ai {
        println!("{BOLD}│{RESET}  Impact  : {BOLD}{reachable}{RESET} confirmed/likely reachable");
    }
    println!("{BOLD}├──────────────────────────────────────────────────────────────┤{RESET}");

    let findings_to_show: Vec<_> = if skip_ai {
        // Show all vulns sorted by severity.
        let mut all: Vec<ScaFinding> = vulns.iter().map(|v| {
            let cve = v.aliases.iter().find(|a| a.starts_with("CVE-")).cloned()
                .unwrap_or_else(|| v.id.clone());
            let fix = v.fix_versions.first().cloned().unwrap_or_default();
            ScaFinding {
                severity: v.severity.clone(),
                title: v.summary.clone(),
                cve_id: cve,
                package: v.pkg_name.clone(),
                version: v.pkg_version.clone(),
                is_direct: v.is_direct,
                via: v.via.clone(),
                fix_version: fix,
                reachable: true,
                reachability_confidence: "not_analyzed".into(),
                description: v.details.chars().take(300).collect(),
                ai_reasoning: String::new(),
            }
        }).collect();
        all.sort_by(|a, b| sast_severity_level(&b.severity).cmp(&sast_severity_level(&a.severity)));
        all
    } else {
        let mut f = findings.to_vec();
        f.sort_by(|a, b| sast_severity_level(&b.severity).cmp(&sast_severity_level(&a.severity)));
        f
    };

    for sev in &["critical", "high", "medium", "low"] {
        let n = findings_to_show.iter().filter(|f| f.severity.to_lowercase() == *sev).count();
        if n > 0 {
            let col = sast_severity_color(sev);
            println!("{BOLD}│{RESET}  {col}{:<10}{RESET}  {BOLD}{n}{RESET}", sev.to_uppercase());
        }
    }

    if findings_to_show.is_empty() {
        println!("{BOLD}│{RESET}  {GREEN}No impactful vulnerabilities found.{RESET}");
        println!("{BOLD}└──────────────────────────────────────────────────────────────┘{RESET}");
        return;
    }

    println!("{BOLD}├──────────────────────────────────────────────────────────────┤{RESET}");

    for (i, f) in findings_to_show.iter().enumerate() {
        let col = sast_severity_color(&f.severity);
        let confidence_badge = match f.reachability_confidence.as_str() {
            "confirmed_reachable" => format!("{GREEN}[CONFIRMED REACHABLE]{RESET}"),
            "likely_reachable"    => format!("\x1b[33m[LIKELY REACHABLE]{RESET}"),
            "not_analyzed"        => format!("{DIM}[NOT ANALYZED]{RESET}"),
            _                     => format!("{DIM}[UNKNOWN]{RESET}"),
        };
        let via_str = if f.via.is_empty() { "direct".to_string() }
                      else { format!("via {}", f.via.join(" -> ")) };
        println!("{BOLD}│{RESET}");
        println!("{BOLD}│{RESET}  {BOLD}#{}{RESET}  {col}[{}]{RESET}  {BOLD}{}{RESET}", i + 1, f.severity.to_uppercase(), f.cve_id);
        println!("{BOLD}│{RESET}      {BOLD}{}{RESET}", f.title);
        println!("{BOLD}│{RESET}      {DIM}{}@{}  {}  {}{RESET}", f.package, f.version, via_str, confidence_badge);
        if !f.fix_version.is_empty() {
            println!("{BOLD}│{RESET}      {DIM}Fix: upgrade to {}{RESET}", f.fix_version);
        }
        for line in wrap_text(&f.description, 66) {
            println!("{BOLD}│{RESET}      {line}");
        }
        if !f.ai_reasoning.is_empty() {
            println!("{BOLD}│{RESET}      {DIM}AI: {}{RESET}", &f.ai_reasoning.chars().take(160).collect::<String>());
        }
    }
    println!("{BOLD}└──────────────────────────────────────────────────────────────┘{RESET}");
}

fn sca_to_sarif(findings: &[ScaFinding], target: &str) -> serde_json::Value {
    let rules: Vec<serde_json::Value> = findings.iter().enumerate().map(|(i, f)| {
        serde_json::json!({
            "id": format!("STROBES-SCA-{:03}", i + 1),
            "shortDescription": { "text": format!("{} in {}", f.cve_id, f.package) },
            "properties": { "severity": f.severity, "cve": f.cve_id },
        })
    }).collect();
    let results: Vec<serde_json::Value> = findings.iter().enumerate().map(|(i, f)| {
        let level = match f.severity.to_lowercase().as_str() {
            "critical" | "high" => "error",
            "medium" => "warning",
            _ => "note",
        };
        serde_json::json!({
            "ruleId": format!("STROBES-SCA-{:03}", i + 1),
            "level": level,
            "message": { "text": format!("{}: {}\n\n{}", f.cve_id, f.title, f.description) },
            "locations": [{
                "physicalLocation": {
                    "artifactLocation": { "uri": format!("{}@{}", f.package, f.version) }
                }
            }],
            "properties": {
                "severity": f.severity, "package": f.package, "version": f.version,
                "fix_version": f.fix_version, "reachable": f.reachable,
                "reachability": f.reachability_confidence,
            }
        })
    }).collect();
    serde_json::json!({
        "$schema": "https://raw.githubusercontent.com/oasis-tcs/sarif-spec/master/Schemata/sarif-schema-2.1.0.json",
        "version": "2.1.0",
        "runs": [{ "tool": { "driver": {
            "name": "Strobes SCA", "version": env!("CARGO_PKG_VERSION"),
            "informationUri": "https://strobes.co", "rules": rules,
        }}, "results": results,
        "automationDetails": { "id": format!("strobes/sca/{}", target) } }]
    })
}

// ── cmd_scan_sca ───────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
async fn cmd_scan_sca(
    p: &config::Profile,
    dir: String,
    output_fmt: String,
    output_file: Option<String>,
    workspace: Option<String>,
    model: Option<i64>,
    reasoning: Option<String>,
    timeout: u64,
    fail_on: Option<String>,
    skip_ai: bool,
    min_severity: String,
) -> Result<()> {
    require_complete(p)?;

    // 1. Resolve directory.
    let src = std::path::Path::new(&dir)
        .canonicalize()
        .map_err(|e| anyhow!("cannot access '{}': {}", dir, e))?;
    if !src.is_dir() { return Err(anyhow!("'{}' is not a directory", dir)); }
    let target_name = src.file_name().and_then(|n| n.to_str()).unwrap_or("scan").to_string();

    // 2. Parse all manifests.
    eprintln!("scanning manifests in {}…", src.display());
    let deps = parse_all_deps(&src);
    if deps.is_empty() {
        eprintln!("no supported dependency manifests found");
        eprintln!("supported: requirements.txt, poetry.lock, Pipfile.lock, package-lock.json,");
        eprintln!("           yarn.lock, go.mod+go.sum, Cargo.lock, Gemfile.lock,");
        eprintln!("           composer.lock, pom.xml, build.gradle, packages.lock.json, *.csproj");
        return Ok(());
    }

    // Group by ecosystem for display.
    let mut eco_counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for d in &deps { *eco_counts.entry(d.ecosystem.as_str()).or_default() += 1; }
    for (eco, n) in &eco_counts {
        eprintln!("  {eco}: {n} package(s)");
    }
    eprintln!("  total: {} unique package(s)", deps.len());

    // 3. Query OSV.dev.
    eprintln!("\nquerying OSV.dev for CVEs…");
    let mut all_vulns = query_osv(&deps).await?;

    // Filter by min_severity.
    let min_level = sast_severity_level(&min_severity);
    all_vulns.retain(|v| sast_severity_level(&v.severity) >= min_level);

    eprintln!("  {} CVE(s) found (severity >= {})", all_vulns.len(), min_severity);

    if all_vulns.is_empty() {
        print_sca_summary(&[], &[], &target_name, std::time::Duration::from_secs(0), skip_ai);
        return Ok(());
    }

    // 4. If --skip-ai, report all CVEs directly.
    if skip_ai {
        let elapsed = std::time::Duration::from_secs(0);
        print_sca_summary(&all_vulns, &[], &target_name, elapsed, true);
        let output_content = format_sca_output(&output_fmt, &[], &all_vulns, &target_name, "", elapsed, true)?;
        write_sca_output(output_content, &output_file, &output_fmt)?;
        return check_sca_gate(&fail_on, &all_vulns.iter().map(|v| {
            ScaFinding {
                severity: v.severity.clone(), title: v.summary.clone(),
                cve_id: v.aliases.iter().find(|a| a.starts_with("CVE-")).cloned().unwrap_or_else(|| v.id.clone()),
                package: v.pkg_name.clone(), version: v.pkg_version.clone(),
                is_direct: v.is_direct, via: v.via.clone(),
                fix_version: v.fix_versions.first().cloned().unwrap_or_default(),
                reachable: true, reachability_confidence: "not_analyzed".into(),
                description: String::new(), ai_reasoning: String::new(),
            }
        }).collect::<Vec<_>>());
    }

    // 5. Copy codebase into sandbox for AI reachability.
    let sandbox_id = format!("sca-{}", target_name.chars()
        .map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect::<String>());
    let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
    let sandbox_path = home.join(".strobes-ai").join("sandboxes").join(&sandbox_id);
    if sandbox_path.exists() { std::fs::remove_dir_all(&sandbox_path)?; }
    std::fs::create_dir_all(&sandbox_path)?;
    let (file_count, byte_count) = copy_dir_to_sandbox(&src, &sandbox_path, &[], 100_000_000)?;
    eprintln!("  {} file(s) copied for reachability analysis ({:.1} KB)", file_count, byte_count as f64 / 1024.0);
    #[allow(deprecated)]
    std::env::set_var("STROBES_AI_SANDBOX", &sandbox_path);

    // 6. Build AI prompt and launch scan.
    let prompt = build_sca_prompt(&target_name, &all_vulns);
    let client = api::ApiClient::new(p.clone())?;
    let thread_id = client.create_thread(
        &format!("SCA reachability: {target_name}"), workspace.as_deref(), None).await?;
    eprintln!("thread: {thread_id}\n");

    let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
    let handle = pulse::connect(p, &thread_id, tx, model, reasoning.clone()).await?;
    handle.send_user_message(&prompt);

    let mut display = ScanDisplay::new(&target_name, file_count, byte_count, timeout);
    let start = std::time::Instant::now();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(timeout);
    let mut render_tick = tokio::time::interval(std::time::Duration::from_millis(120));
    let mut full_text = String::new();
    display.push(format!("analysing {} CVE(s) for reachability…", all_vulns.len()));
    display.render(start.elapsed());

    let run_result: Result<()> = loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                display.erase();
                eprintln!("error: timed out after {timeout}s");
                break Err(anyhow!("timed out after {timeout}s"));
            }
            _ = render_tick.tick() => { display.render(start.elapsed()); }
            ev_opt = rx.recv() => {
                match ev_opt {
                    None => { display.erase(); break Ok(()); }
                    Some(ev) => match ev {
                        pulse::AppEvent::RunFinished(_) => { display.erase(); break Ok(()); }
                        pulse::AppEvent::Stream(item) => match item.kind.as_str() {
                            "token" => { if let Some(t) = &item.text { full_text.push_str(t); } }
                            "tool_start" => {
                                let name = item.tool_name.as_deref().unwrap_or("?");
                                let d = item.detail.as_deref().unwrap_or("");
                                let d: String = d.chars().take(48).collect();
                                display.push(format!("▶ {name}({d})"));
                                display.render(start.elapsed());
                            }
                            "tool_output" => {
                                let name = item.tool_name.as_deref().unwrap_or("?");
                                let d = item.detail.as_deref().unwrap_or("");
                                if !d.is_empty() {
                                    let d: String = d.chars().take(52).collect();
                                    display.push(format!("◀ {name}: {d}"));
                                    display.render(start.elapsed());
                                }
                            }
                            _ => { if let Some(t) = &item.text { full_text.push_str(t); } }
                        },
                        pulse::AppEvent::Error(e) => { display.erase(); break Err(anyhow!("{e}")); }
                        pulse::AppEvent::Interrupt { .. } => {
                            display.erase();
                            break Err(anyhow!("agent requested human input during non-interactive scan"));
                        }
                        _ => {}
                    },
                }
            }
        }
    };

    run_result?;
    let elapsed = start.elapsed();

    // 7. Parse and display findings.
    let mut findings = parse_sast_output(&full_text).into_iter().map(|f| {
        ScaFinding {
            severity: f.severity, title: f.title, cve_id: String::new(),
            package: String::new(), version: String::new(),
            is_direct: true, via: vec![], fix_version: String::new(),
            reachable: true, reachability_confidence: "confirmed_reachable".into(),
            description: f.description, ai_reasoning: String::new(),
        }
    }).collect::<Vec<_>>();
    // Prefer the dedicated ScaFinding parse from the JSON block.
    if let Some(start_idx) = full_text.find("```json") {
        let after = &full_text[start_idx + 7..];
        let json_str = if let Some(end) = after.find("```") { &after[..end] } else { after };
        #[derive(serde::Deserialize)]
        struct Wrapper { findings: Vec<ScaFinding> }
        if let Ok(w) = serde_json::from_str::<Wrapper>(json_str.trim()) {
            findings = w.findings;
        }
    }
    findings.sort_by(|a, b| sast_severity_level(&b.severity).cmp(&sast_severity_level(&a.severity)));

    print_sca_summary(&all_vulns, &findings, &target_name, elapsed, false);
    let output_content = format_sca_output(&output_fmt, &findings, &all_vulns, &target_name, &thread_id, elapsed, false)?;
    write_sca_output(output_content, &output_file, &output_fmt)?;
    check_sca_gate(&fail_on, &findings)
}

fn format_sca_output(
    fmt: &str,
    findings: &[ScaFinding],
    vulns: &[OsvVuln],
    target: &str,
    thread_id: &str,
    elapsed: std::time::Duration,
    skip_ai: bool,
) -> Result<String> {
    Ok(match fmt {
        "json" => serde_json::to_string_pretty(&serde_json::json!({
            "scan_target": target,
            "thread_id": thread_id,
            "elapsed_secs": elapsed.as_secs(),
            "total_cves": vulns.len(),
            "skip_ai": skip_ai,
            "findings": findings,
        }))?,
        "sarif" => serde_json::to_string_pretty(&sca_to_sarif(findings, target))?,
        _ => String::new(),
    })
}

fn write_sca_output(content: String, path: &Option<String>, fmt: &str) -> Result<()> {
    if content.is_empty() { return Ok(()); }
    if let Some(p) = path {
        std::fs::write(p, &content)?;
        eprintln!("results saved → {p}");
    } else if fmt != "text" {
        println!("{content}");
    }
    Ok(())
}

fn check_sca_gate(fail_on: &Option<String>, findings: &[ScaFinding]) -> Result<()> {
    if let Some(threshold) = fail_on {
        let level = sast_severity_level(threshold);
        let blocking: Vec<_> = findings.iter()
            .filter(|f| sast_severity_level(&f.severity) >= level)
            .collect();
        if !blocking.is_empty() {
            return Err(anyhow!("{} SCA finding(s) at or above '{}' severity", blocking.len(), threshold));
        }
    }
    Ok(())
}

// ── strobes ci container ────────────────────────────────────────────────────

fn docker_available() -> bool {
    std::process::Command::new("docker")
        .arg("info")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

struct ExtractedContainer {
    deps: Vec<Dep>,
    os_label: String,
    extract_dir: std::path::PathBuf,
}

/// RAII guard — removes the container on drop.
struct ContainerGuard(String);
impl Drop for ContainerGuard {
    fn drop(&mut self) {
        let _ = std::process::Command::new("docker")
            .args(["rm", "-f", &self.0])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
    }
}

fn docker_cp(container: &str, src: &str, dest: &std::path::Path) -> bool {
    std::process::Command::new("docker")
        .args(["cp", &format!("{container}:{src}"), dest.to_str().unwrap_or(".")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn extract_container(image: &str, platform: Option<&str>) -> Result<ExtractedContainer> {
    let uid = uuid::Uuid::new_v4();
    let short = uid.to_string().split('-').next().unwrap_or("tmp").to_string();
    let container_name = format!("strobes-scan-{short}");

    let extract_dir = std::env::temp_dir().join(format!("strobes-container-{short}"));
    std::fs::create_dir_all(&extract_dir)?;

    // Create container without starting it.
    let mut cmd = std::process::Command::new("docker");
    cmd.args(["create", "--name", &container_name]);
    if let Some(p) = platform { cmd.args(["--platform", p]); }
    cmd.arg(image);
    let out = cmd.output()?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        return Err(anyhow!("docker create failed: {}", msg.trim()));
    }
    let _guard = ContainerGuard(container_name.clone());

    // Detect OS. /etc/os-release is often a symlink; try both paths.
    let os_release_path = extract_dir.join("os-release");
    if !docker_cp(&container_name, "/etc/os-release", &os_release_path)
        || std::fs::metadata(&os_release_path).map(|m| m.len() == 0).unwrap_or(true)
    {
        docker_cp(&container_name, "/usr/lib/os-release", &os_release_path);
    }
    let (os_name, os_ver) = parse_os_release(&os_release_path);
    let ecosystem = os_to_ecosystem(&os_name);
    let os_label = if os_ver.is_empty() {
        os_name.clone()
    } else {
        format!("{} {}", os_name, os_ver)
    };

    // Extract OS package databases.
    let dpkg_path = extract_dir.join("dpkg-status");
    let apk_path  = extract_dir.join("apk-installed");
    docker_cp(&container_name, "/var/lib/dpkg/status", &dpkg_path);
    docker_cp(&container_name, "/lib/apk/db/installed", &apk_path);

    // Extract app directories into a sub-dir so parsers can find manifests.
    let app_dir = extract_dir.join("app");
    std::fs::create_dir_all(&app_dir)?;
    for dir in &["/app", "/usr/src/app", "/srv/app", "/home/app", "/opt/app", "/workspace", "/code"] {
        if docker_cp(&container_name, dir, &app_dir) { break; }
    }

    // Parse packages.
    let mut deps: Vec<Dep> = vec![];

    if dpkg_path.exists() {
        deps.extend(parse_dpkg_status(&dpkg_path, ecosystem));
    }
    if apk_path.exists() {
        deps.extend(parse_apk_installed(&apk_path));
    }

    // App-level deps (Python/Node/Go/etc.) from the extracted app dir.
    if app_dir.exists() {
        deps.extend(parse_all_deps(&app_dir));
    }

    // Deduplicate.
    let mut seen = std::collections::HashSet::new();
    deps.retain(|d| seen.insert((d.ecosystem.clone(), d.name.to_lowercase(), d.version.clone())));

    Ok(ExtractedContainer { deps, os_label, extract_dir })
}

fn parse_os_release(path: &std::path::Path) -> (String, String) {
    let content = std::fs::read_to_string(path).unwrap_or_default();
    let mut name = String::new();
    let mut version = String::new();
    for line in content.lines() {
        if let Some(v) = line.strip_prefix("NAME=") {
            name = v.trim().trim_matches('"').to_string();
        } else if let Some(v) = line.strip_prefix("VERSION_ID=") {
            version = v.trim().trim_matches('"').to_string();
        }
    }
    (if name.is_empty() { "Linux".into() } else { name }, version)
}

fn os_to_ecosystem(os_name: &str) -> &'static str {
    let n = os_name.to_lowercase();
    if n.contains("ubuntu")    { return "Ubuntu"; }
    if n.contains("debian")    { return "Debian"; }
    if n.contains("alpine")    { return "Alpine"; }
    if n.contains("rhel") || n.contains("red hat") { return "Red Hat"; }
    if n.contains("centos")    { return "Red Hat"; }
    if n.contains("fedora")    { return "Red Hat"; }
    if n.contains("rocky")     { return "Rocky Linux"; }
    if n.contains("alma")      { return "AlmaLinux"; }
    "Debian"  // safe fallback for most distros
}

fn parse_dpkg_status(path: &std::path::Path, ecosystem: &str) -> Vec<Dep> {
    let content = std::fs::read_to_string(path).unwrap_or_default();
    let mut deps = vec![];
    let mut name = String::new();
    let mut ver  = String::new();
    let mut status = String::new();
    for line in content.lines() {
        if line.is_empty() {
            if !name.is_empty() && !ver.is_empty() && status.contains("installed") {
                deps.push(Dep {
                    name: name.clone(), version: ver.clone(),
                    ecosystem: ecosystem.to_string(),
                    is_direct: true, via: vec![], manifest: "dpkg/status".into(),
                });
            }
            name.clear(); ver.clear(); status.clear();
        } else if let Some(v) = line.strip_prefix("Package: ") { name = v.trim().into(); }
        else if let Some(v) = line.strip_prefix("Version: ")   { ver  = v.trim().into(); }
        else if let Some(v) = line.strip_prefix("Status: ")    { status = v.trim().into(); }
    }
    // Last stanza (file may not end with blank line).
    if !name.is_empty() && !ver.is_empty() && status.contains("installed") {
        deps.push(Dep { name, version: ver, ecosystem: ecosystem.to_string(),
            is_direct: true, via: vec![], manifest: "dpkg/status".into() });
    }
    deps
}

fn parse_apk_installed(path: &std::path::Path) -> Vec<Dep> {
    let content = std::fs::read_to_string(path).unwrap_or_default();
    let mut deps = vec![];
    let mut name = String::new();
    let mut ver  = String::new();
    for line in content.lines() {
        if line.is_empty() {
            if !name.is_empty() && !ver.is_empty() {
                deps.push(Dep { name: name.clone(), version: ver.clone(),
                    ecosystem: "Alpine".into(), is_direct: true, via: vec![],
                    manifest: "apk/db/installed".into() });
            }
            name.clear(); ver.clear();
        } else if let Some(v) = line.strip_prefix("P:") { name = v.trim().into(); }
        else if let Some(v) = line.strip_prefix("V:") { ver  = v.trim().into(); }
    }
    if !name.is_empty() && !ver.is_empty() {
        deps.push(Dep { name, version: ver, ecosystem: "Alpine".into(),
            is_direct: true, via: vec![], manifest: "apk/db/installed".into() });
    }
    deps
}

fn build_container_prompt(image: &str, os_label: &str, vulns: &[OsvVuln]) -> String {
    let vuln_list = vulns.iter().enumerate().map(|(i, v)| {
        let cve = v.aliases.iter().find(|a| a.starts_with("CVE-")).cloned()
            .unwrap_or_else(|| v.id.clone());
        let fix = if v.fix_versions.is_empty() { "no fix yet".to_string() }
                  else { v.fix_versions.join(", ") };
        format!(
            "  [{idx}] {cve} | {sev} | {pkg}@{ver} ({eco})\n       Summary: {summary}\n       Fix: {fix}",
            idx = i + 1, cve = cve, sev = v.severity.to_uppercase(),
            pkg = v.pkg_name, ver = v.pkg_version, eco = v.pkg_ecosystem,
            summary = v.summary, fix = fix
        )
    }).collect::<Vec<_>>().join("\n\n");

    format!(
        r#"You are a security engineer performing a container image security audit.

Image: {image}
Base OS: {os_label}
The extracted container filesystem is available in your sandbox — use your tools to read it.

## CVEs Found in Container Packages

{vuln_list}

## Your Task

For EACH CVE above, determine:

1. **Exposed** — Is the vulnerable package actually present and used?
   - OS packages: check if the binary/library is present and callable
   - App packages: trace import/usage in the application code under /app/

2. **Reachable from outside** — Is the vulnerable code path triggerable by an external actor?
   - Consider the container's exposed services (HTTP, gRPC, etc.)
   - Check if attacker-controlled input reaches the vulnerable function
   - Look for compensating controls (auth, input validation, network isolation)

3. **Verdict** — For each CVE:
   - `confirmed_reachable` — binary/library used AND reachable by external input
   - `likely_reachable` — used but can't fully trace external exposure
   - `not_reachable` — package present but the vulnerable path is never exercised
   - `unknown` — insufficient info to determine

## Output Format

After your analysis, output a JSON block EXACTLY like this:

```json
{{
  "scan_target": "{image}",
  "findings": [
    {{
      "severity": "critical",
      "title": "Log4Shell in log4j-core — confirmed reachable",
      "cve_id": "CVE-2021-44228",
      "package": "log4j-core",
      "version": "2.14.1",
      "is_direct": true,
      "via": [],
      "fix_version": "2.17.0",
      "reachable": true,
      "reachability_confidence": "confirmed_reachable",
      "description": "log4j-core 2.14.1 is present and the application logs user-controlled HTTP headers at /app/src/Server.java:82, directly triggering the JNDI lookup.",
      "ai_reasoning": "Found log4j-core JAR in /app/lib/. Application code at Server.java:82 calls logger.info(request.getHeader(\"X-Api-Version\")), passing the attacker-controlled header to log4j."
    }}
  ]
}}
```

Only include `confirmed_reachable` or `likely_reachable` findings in the JSON.
Note `not_reachable` ones in your analysis text but exclude them from the JSON.
Begin."#
    )
}

#[allow(clippy::too_many_arguments)]
async fn cmd_scan_container(
    p: &config::Profile,
    image: String,
    output_fmt: String,
    output_file: Option<String>,
    workspace: Option<String>,
    model: Option<i64>,
    reasoning: Option<String>,
    timeout: u64,
    fail_on: Option<String>,
    skip_ai: bool,
    min_severity: String,
    platform: Option<String>,
) -> Result<()> {
    require_complete(p)?;

    if !docker_available() {
        return Err(anyhow!(
            "docker is not available — install Docker and ensure the daemon is running"
        ));
    }

    // 1. Pull image.
    eprint!("pulling {} … ", image);
    let mut pull = std::process::Command::new("docker");
    pull.args(["pull", &image]);
    if let Some(ref plt) = platform { pull.args(["--platform", plt]); }
    let pull_out = pull.output()?;
    if pull_out.status.success() {
        eprintln!("done");
    } else {
        eprintln!("(not pulled — using local image if available)");
    }

    // 2. Extract container FS.
    eprintln!("extracting packages from container …");
    let scan = extract_container(&image, platform.as_deref())?;

    let image_label = image.split('/').last().unwrap_or(&image)
        .split(':').next().unwrap_or(&image);
    eprintln!("  OS: {}", scan.os_label);

    if scan.deps.is_empty() {
        eprintln!("no packages found — unsupported base image or empty container");
        return Ok(());
    }

    let mut eco_counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for d in &scan.deps { *eco_counts.entry(d.ecosystem.as_str()).or_default() += 1; }
    let mut eco_list: Vec<(&str, usize)> = eco_counts.into_iter().collect();
    eco_list.sort_by_key(|e| e.0);
    for (eco, n) in &eco_list { eprintln!("  {eco}: {n} package(s)"); }
    eprintln!("  total: {} package(s)", scan.deps.len());

    // 3. Query OSV.dev.
    eprintln!("\nquerying OSV.dev for CVEs …");
    let mut all_vulns = query_osv(&scan.deps).await?;
    let min_level = sast_severity_level(&min_severity);
    all_vulns.retain(|v| sast_severity_level(&v.severity) >= min_level);
    eprintln!("  {} CVE(s) found (severity >= {})", all_vulns.len(), min_severity);

    if all_vulns.is_empty() {
        print_sca_summary(&[], &[], image_label, std::time::Duration::from_secs(0), skip_ai);
        return Ok(());
    }

    // 4. --skip-ai: report all CVEs directly.
    if skip_ai {
        let findings: Vec<ScaFinding> = all_vulns.iter().map(|v| ScaFinding {
            severity: v.severity.clone(), title: v.summary.clone(),
            cve_id: v.aliases.iter().find(|a| a.starts_with("CVE-")).cloned()
                .unwrap_or_else(|| v.id.clone()),
            package: v.pkg_name.clone(), version: v.pkg_version.clone(),
            is_direct: v.is_direct, via: v.via.clone(),
            fix_version: v.fix_versions.first().cloned().unwrap_or_default(),
            reachable: true, reachability_confidence: "not_analyzed".into(),
            description: v.details.chars().take(300).collect(),
            ai_reasoning: String::new(),
        }).collect();
        print_sca_summary(&all_vulns, &[], image_label, std::time::Duration::from_secs(0), true);
        let content = format_sca_output(&output_fmt, &findings, &all_vulns, image_label, "", std::time::Duration::from_secs(0), true)?;
        write_sca_output(content, &output_file, &output_fmt)?;
        return check_sca_gate(&fail_on, &findings);
    }

    // 5. Copy extracted dir to AI sandbox.
    let sandbox_id = format!("container-{}", image_label.chars()
        .map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect::<String>());
    let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
    let sandbox_path = home.join(".strobes-ai").join("sandboxes").join(&sandbox_id);
    if sandbox_path.exists() { std::fs::remove_dir_all(&sandbox_path)?; }
    let (file_count, byte_count) = copy_dir_to_sandbox(&scan.extract_dir, &sandbox_path, &[], 100_000_000)?;
    #[allow(deprecated)]
    std::env::set_var("STROBES_AI_SANDBOX", &sandbox_path);

    // 6. Launch AI reachability.
    let prompt = build_container_prompt(&image, &scan.os_label, &all_vulns);
    let client = api::ApiClient::new(p.clone())?;
    let thread_id = client.create_thread(
        &format!("Container scan: {image}"), workspace.as_deref(), None).await?;
    eprintln!("thread: {thread_id}\n");

    let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
    let handle = pulse::connect(p, &thread_id, tx, model, reasoning.clone()).await?;
    handle.send_user_message(&prompt);

    let mut display = ScanDisplay::new(&image, file_count, byte_count, timeout);
    let start    = std::time::Instant::now();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(timeout);
    let mut render_tick = tokio::time::interval(std::time::Duration::from_millis(120));
    let mut full_text = String::new();
    display.push(format!("analysing {} CVE(s) in {} …", all_vulns.len(), scan.os_label));
    display.render(start.elapsed());

    let run_result: Result<()> = loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                display.erase();
                break Err(anyhow!("timed out after {timeout}s"));
            }
            _ = render_tick.tick() => { display.render(start.elapsed()); }
            ev_opt = rx.recv() => {
                match ev_opt {
                    None => { display.erase(); break Ok(()); }
                    Some(ev) => match ev {
                        pulse::AppEvent::RunFinished(_) => { display.erase(); break Ok(()); }
                        pulse::AppEvent::Stream(item) => match item.kind.as_str() {
                            "token" => { if let Some(t) = &item.text { full_text.push_str(t); } }
                            "tool_start" => {
                                let name = item.tool_name.as_deref().unwrap_or("?");
                                let d: String = item.detail.as_deref().unwrap_or("").chars().take(48).collect();
                                display.push(format!("▶ {name}({d})"));
                                display.render(start.elapsed());
                            }
                            "tool_output" => {
                                let name = item.tool_name.as_deref().unwrap_or("?");
                                let d: String = item.detail.as_deref().unwrap_or("").chars().take(52).collect();
                                if !d.is_empty() { display.push(format!("◀ {name}: {d}")); display.render(start.elapsed()); }
                            }
                            _ => { if let Some(t) = &item.text { full_text.push_str(t); } }
                        },
                        pulse::AppEvent::Error(e) => { display.erase(); break Err(anyhow!("{e}")); }
                        pulse::AppEvent::Interrupt { .. } => {
                            display.erase();
                            break Err(anyhow!("agent requested human input during non-interactive scan"));
                        }
                        _ => {}
                    }
                }
            }
        }
    };

    run_result?;
    let elapsed = start.elapsed();

    // 7. Parse findings JSON from AI output.
    let mut findings: Vec<ScaFinding> = vec![];
    if let Some(start_idx) = full_text.find("```json") {
        let after = &full_text[start_idx + 7..];
        let json_str = if let Some(end) = after.find("```") { &after[..end] } else { after };
        #[derive(serde::Deserialize)]
        struct Wrapper { findings: Vec<ScaFinding> }
        if let Ok(w) = serde_json::from_str::<Wrapper>(json_str.trim()) {
            findings = w.findings;
        }
    }
    findings.sort_by(|a, b| sast_severity_level(&b.severity).cmp(&sast_severity_level(&a.severity)));

    print_sca_summary(&all_vulns, &findings, image_label, elapsed, false);
    let content = format_sca_output(&output_fmt, &findings, &all_vulns, image_label, &thread_id, elapsed, false)?;
    write_sca_output(content, &output_file, &output_fmt)?;
    check_sca_gate(&fail_on, &findings)
}

// ── strobes ci iac ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
enum IacType {
    Terraform,
    CloudFormation,
    Kubernetes,
    Helm,
    Dockerfile,
    DockerCompose,
    GitHubActions,
    Ansible,
    ArmTemplate,
}

impl IacType {
    fn label(&self) -> &'static str {
        match self {
            IacType::Terraform     => "Terraform",
            IacType::CloudFormation => "CloudFormation",
            IacType::Kubernetes    => "Kubernetes",
            IacType::Helm          => "Helm",
            IacType::Dockerfile    => "Dockerfile",
            IacType::DockerCompose => "Docker Compose",
            IacType::GitHubActions => "GitHub Actions",
            IacType::Ansible       => "Ansible",
            IacType::ArmTemplate   => "ARM Template",
        }
    }

    fn slug(&self) -> &'static str {
        match self {
            IacType::Terraform     => "terraform",
            IacType::CloudFormation => "cloudformation",
            IacType::Kubernetes    => "kubernetes",
            IacType::Helm          => "helm",
            IacType::Dockerfile    => "dockerfile",
            IacType::DockerCompose => "compose",
            IacType::GitHubActions => "github-actions",
            IacType::Ansible       => "ansible",
            IacType::ArmTemplate   => "arm",
        }
    }
}

struct IacFile {
    abs_path: std::path::PathBuf,
    rel_path: String,
    iac_type: IacType,
}

#[derive(serde::Deserialize, serde::Serialize, Debug, Clone)]
struct IacFinding {
    severity: String,
    title: String,
    file: String,
    #[serde(default)]
    line: Option<u64>,
    #[serde(default)]
    resource: String,
    #[serde(default)]
    iac_type: String,
    description: String,
    #[serde(default)]
    fix: String,
}

// ── IaC file detection ─────────────────────────────────────────────────────

const IAC_SKIP_DIRS: &[&str] = &[
    ".git", ".svn", "node_modules", "__pycache__", "target", "dist",
    "build", ".next", "vendor", "venv", ".venv", ".tox", ".cache",
    ".terraform", ".terragrunt-cache",
];

fn detect_iac_files(root: &std::path::Path, filter: &[String]) -> Vec<IacFile> {
    let mut files = vec![];
    walk_for_iac(root, root, &mut files);
    if !filter.is_empty() {
        files.retain(|f| filter.iter().any(|slug| slug == f.iac_type.slug()));
    }
    files.sort_by(|a, b| {
        a.iac_type.label().cmp(b.iac_type.label()).then(a.rel_path.cmp(&b.rel_path))
    });
    files
}

fn walk_for_iac(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<IacFile>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return; };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if IAC_SKIP_DIRS.contains(&name) { continue; }
            walk_for_iac(root, &path, out);
            continue;
        }
        if let Some(iac_type) = classify_iac_file(&path) {
            let rel_path = path.strip_prefix(root)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| name.to_string());
            out.push(IacFile { abs_path: path, rel_path, iac_type });
        }
    }
}

fn classify_iac_file(path: &std::path::Path) -> Option<IacType> {
    let name = path.file_name()?.to_str()?;
    let ext  = path.extension().and_then(|e| e.to_str()).unwrap_or("");

    // ── Exact filename matches ──────────────────────────────────────────────
    if name == "Dockerfile" || name.starts_with("Dockerfile.") { return Some(IacType::Dockerfile); }
    if name == "docker-compose.yml" || name == "docker-compose.yaml"
        || name == "compose.yml"    || name == "compose.yaml"     { return Some(IacType::DockerCompose); }
    if name == "Chart.yaml" || name == "Chart.yml"                 { return Some(IacType::Helm); }
    if name == "Pulumi.yaml" || name == "Pulumi.yml"               { return None; } // skip Pulumi for now

    // ── Extension-based matches ─────────────────────────────────────────────
    if ext == "tf" || ext == "tfvars" { return Some(IacType::Terraform); }

    // YAML/JSON require content sniffing.
    if matches!(ext, "yaml" | "yml") {
        let head = read_head(path, 4096);
        return sniff_yaml(&head, name);
    }
    if ext == "json" {
        let head = read_head(path, 2048);
        return sniff_json(&head);
    }

    None
}

fn read_head(path: &std::path::Path, bytes: usize) -> String {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else { return String::new(); };
    let mut buf = vec![0u8; bytes];
    let n = f.read(&mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

fn sniff_yaml(content: &str, name: &str) -> Option<IacType> {
    // GitHub Actions — workflow files
    if name.ends_with(".yml") || name.ends_with(".yaml") {
        // In .github/workflows/ directory or has workflow-like structure
        let has_on = content.starts_with("on:") || content.contains("\non:")
            || content.starts_with("\"on\"") || content.contains("\n\"on\":");
        if has_on && content.contains("jobs:") { return Some(IacType::GitHubActions); }
    }
    // CloudFormation
    if content.contains("AWSTemplateFormatVersion") { return Some(IacType::CloudFormation); }
    if content.contains("Type: AWS::") || content.contains("Type: \"AWS::") {
        return Some(IacType::CloudFormation);
    }
    // Kubernetes — apiVersion + kind, not a Helm template
    if content.contains("apiVersion:") && content.contains("kind:") {
        // Helm templates use {{ }} — skip them (they're captured via Chart.yaml)
        if content.contains("{{") { return None; }
        return Some(IacType::Kubernetes);
    }
    // Docker Compose
    if content.contains("services:") && (content.contains("image:") || content.contains("build:")) {
        return Some(IacType::DockerCompose);
    }
    // Ansible playbook — list of plays with hosts + tasks
    if content.trim_start().starts_with("- ") && content.contains("hosts:") && content.contains("tasks:") {
        return Some(IacType::Ansible);
    }
    None
}

fn sniff_json(content: &str) -> Option<IacType> {
    // Azure ARM template
    if content.contains("\"$schema\"") && content.contains("deploymentTemplate") {
        return Some(IacType::ArmTemplate);
    }
    // CloudFormation JSON
    if content.contains("AWSTemplateFormatVersion") { return Some(IacType::CloudFormation); }
    None
}

// ── Prompt builder ─────────────────────────────────────────────────────────

fn build_iac_prompt(target: &str, files: &[IacFile], sandbox_path: &std::path::Path) -> String {
    let sandbox_str = sandbox_path.to_string_lossy();
    // Group by type for the summary section.
    let mut by_type: std::collections::BTreeMap<String, Vec<&str>> = std::collections::BTreeMap::new();
    for f in files {
        by_type.entry(f.iac_type.label().to_string()).or_default().push(&f.rel_path);
    }
    let type_summary = by_type.iter().map(|(t, paths)| {
        format!("  {t} ({} file(s)):\n{}", paths.len(),
            paths.iter().map(|p| format!("    - {p}")).collect::<Vec<_>>().join("\n"))
    }).collect::<Vec<_>>().join("\n");

    format!(
        r#"You are a cloud security engineer performing an Infrastructure-as-Code (IaC) security audit.

Target: {target}
All IaC files listed below have been copied to your local sandbox at `{sandbox_str}`.
That directory is your working directory — use your file-reading tools to inspect each file from there.

## Detected IaC Files

{type_summary}

## What to Check

For each file type, look for the following classes of misconfiguration:

**Terraform**
- S3/GCS/Azure Blob buckets with public access or missing encryption
- Security groups / NSGs with 0.0.0.0/0 ingress on sensitive ports (22, 3306, 5432, 6379, 27017)
- IAM roles/policies with wildcard actions ("*") or overly broad resources
- Hardcoded secrets, passwords, or access keys in variables or resource attributes
- Unencrypted EBS/RDS/ElastiCache/Secrets
- RDS instances with `publicly_accessible = true`
- Missing deletion protection on critical resources (RDS, ALB)
- S3 buckets without versioning or logging
- VPCs with flow logs disabled
- Kubernetes clusters with overly permissive RBAC or public endpoint

**Kubernetes / Helm**
- Containers running as root (`runAsUser: 0` or missing `runAsNonRoot: true`)
- `securityContext.privileged: true`
- Missing CPU/memory `limits`
- `hostNetwork: true`, `hostPID: true`, `hostIPC: true`
- Secrets exposed as plain-text environment variables
- Overly permissive RBAC (ClusterAdmin, wildcard verbs/resources)
- `automountServiceAccountToken: true` on pods that don't need it
- Images using `latest` tag
- Missing `readOnlyRootFilesystem: true`
- Services of type LoadBalancer exposing unnecessary ports

**Dockerfile**
- No `USER` instruction (running as root)
- Using `latest` tag for base image
- Secrets or tokens in `ENV` or `ARG`
- `RUN curl | sh` or arbitrary internet downloads
- Excessive base image (use slim/distroless)
- Unnecessary `EXPOSE` of sensitive ports

**Docker Compose**
- `privileged: true`
- Ports bound to `0.0.0.0` unnecessarily
- Volumes mounting sensitive host directories (`/`, `/etc`, `/var/run/docker.sock`)
- Hardcoded secrets in `environment`
- Missing `restart: unless-stopped` or resource limits

**GitHub Actions**
- `pull_request_target` with checkout + code execution (script injection)
- Secrets or tokens echoed to logs
- Actions pinned to branch/tag instead of SHA (`uses: actions/checkout@main`)
- Overly permissive top-level `permissions: write-all`
- User-controlled input injected into `run:` shell commands via `${{{{ github.event.* }}}}`
- `GITHUB_TOKEN` with excessive permissions

**CloudFormation / ARM**
- Public S3 buckets (`PublicAccessBlockConfiguration` missing/disabled)
- Unencrypted RDS, S3, or EBS
- Hardcoded passwords in `Parameters` defaults or `Properties`
- Over-permissive IAM policies
- Missing MFA enforcement
- Security groups open to 0.0.0.0/0

**Ansible**
- Tasks using `shell` or `command` with user-supplied variables unquoted
- Hardcoded credentials or `vars` with secrets
- `no_log: false` on tasks handling secrets
- Missing privilege escalation guards

## Output Format

After reading and analysing every file, output a JSON block EXACTLY like this (no other JSON):

```json
{{
  "scan_target": "{target}",
  "findings": [
    {{
      "severity": "high",
      "title": "S3 bucket allows public read access",
      "file": "terraform/s3.tf",
      "line": 14,
      "resource": "aws_s3_bucket.assets",
      "iac_type": "terraform",
      "description": "The bucket ACL is set to 'public-read', exposing all objects. An attacker can enumerate and download any stored file without authentication.",
      "fix": "Remove the acl attribute or set it to 'private'. Add an aws_s3_bucket_public_access_block resource with all block flags set to true."
    }}
  ]
}}
```

Severity levels: critical, high, medium, low.
Include ALL confirmed misconfigurations — do not skip minor ones.
If a file has no issues, do not include it in the findings.
Begin."#
    )
}

// ── Output helpers ─────────────────────────────────────────────────────────

fn print_iac_summary(findings: &[IacFinding], target: &str, elapsed: std::time::Duration, file_count: usize) {
    println!();
    println!("{BOLD}┌─ Strobes IaC Scan Results ───────────────────────────────────┐{RESET}");
    println!("{BOLD}│{RESET}  Target  : {target}");
    println!("{BOLD}│{RESET}  Time    : {}s", elapsed.as_secs());
    println!("{BOLD}│{RESET}  Files   : {BOLD}{file_count}{RESET} IaC file(s) scanned");
    println!("{BOLD}├──────────────────────────────────────────────────────────────┤{RESET}");

    if findings.is_empty() {
        println!("{BOLD}│{RESET}  {GREEN}No misconfigurations found.{RESET}");
        println!("{BOLD}└──────────────────────────────────────────────────────────────┘{RESET}");
        return;
    }

    for sev in &["critical", "high", "medium", "low"] {
        let n = findings.iter().filter(|f| f.severity.to_lowercase() == *sev).count();
        if n > 0 {
            let col = sast_severity_color(sev);
            println!("{BOLD}│{RESET}  {col}{:<10}{RESET}  {BOLD}{n}{RESET}", sev.to_uppercase());
        }
    }
    println!("{BOLD}├──────────────────────────────────────────────────────────────┤{RESET}");

    for (i, f) in findings.iter().enumerate() {
        let col = sast_severity_color(&f.severity);
        let loc = if let Some(ln) = f.line {
            format!("{}:{}", f.file, ln)
        } else {
            f.file.clone()
        };
        println!("{BOLD}│{RESET}");
        println!("{BOLD}│{RESET}  {BOLD}#{}{RESET}  {col}[{}]{RESET}  {BOLD}{}{RESET}", i + 1, f.severity.to_uppercase(), f.title);
        if !f.resource.is_empty() {
            println!("{BOLD}│{RESET}      {DIM}resource: {}  |  {}{RESET}", f.resource, loc);
        } else {
            println!("{BOLD}│{RESET}      {DIM}{}{RESET}", loc);
        }
        for line in wrap_text(&f.description, 66) {
            println!("{BOLD}│{RESET}      {line}");
        }
        if !f.fix.is_empty() {
            println!("{BOLD}│{RESET}      {DIM}Fix: {}{RESET}", &f.fix.chars().take(140).collect::<String>());
        }
    }
    println!("{BOLD}└──────────────────────────────────────────────────────────────┘{RESET}");
}

fn iac_to_sarif(findings: &[IacFinding], target: &str) -> serde_json::Value {
    let rules: Vec<serde_json::Value> = findings.iter().enumerate().map(|(i, f)| {
        serde_json::json!({
            "id": format!("STROBES-IAC-{:03}", i + 1),
            "shortDescription": { "text": f.title.clone() },
            "properties": { "severity": f.severity, "iac_type": f.iac_type },
        })
    }).collect();
    let results: Vec<serde_json::Value> = findings.iter().enumerate().map(|(i, f)| {
        let level = match f.severity.to_lowercase().as_str() {
            "critical" | "high" => "error",
            "medium" => "warning",
            _ => "note",
        };
        serde_json::json!({
            "ruleId": format!("STROBES-IAC-{:03}", i + 1),
            "level": level,
            "message": { "text": format!("{}\n\n{}", f.description, f.fix) },
            "locations": [{
                "physicalLocation": {
                    "artifactLocation": { "uri": f.file },
                    "region": { "startLine": f.line.unwrap_or(1) }
                }
            }],
            "properties": { "resource": f.resource, "iac_type": f.iac_type }
        })
    }).collect();
    serde_json::json!({
        "$schema": "https://raw.githubusercontent.com/oasis-tcs/sarif-spec/master/Schemata/sarif-schema-2.1.0.json",
        "version": "2.1.0",
        "runs": [{ "tool": { "driver": {
            "name": "Strobes IaC", "version": env!("CARGO_PKG_VERSION"),
            "informationUri": "https://strobes.co", "rules": rules,
        }}, "results": results,
        "automationDetails": { "id": format!("strobes/iac/{}", target) } }]
    })
}

// ── cmd_ci_iac ─────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
async fn cmd_ci_iac(
    p: &config::Profile,
    dir: String,
    output_fmt: String,
    output_file: Option<String>,
    workspace: Option<String>,
    model: Option<i64>,
    reasoning: Option<String>,
    timeout: u64,
    fail_on: Option<String>,
    only: Vec<String>,
) -> Result<()> {
    require_complete(p)?;

    let src = std::path::Path::new(&dir)
        .canonicalize()
        .map_err(|e| anyhow!("cannot access '{}': {}", dir, e))?;
    if !src.is_dir() { return Err(anyhow!("'{}' is not a directory", dir)); }
    let target_name = src.file_name().and_then(|n| n.to_str()).unwrap_or("iac-scan").to_string();

    // 1. Detect IaC files.
    eprintln!("detecting IaC files in {} …", src.display());
    let iac_files = detect_iac_files(&src, &only);

    if iac_files.is_empty() {
        eprintln!("no IaC files found");
        eprintln!("supported: Terraform (.tf), CloudFormation, Kubernetes, Helm,");
        eprintln!("           Dockerfile, Docker Compose, GitHub Actions, Ansible, ARM");
        return Ok(());
    }

    // Show breakdown by type.
    let mut by_type: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for f in &iac_files { *by_type.entry(f.iac_type.label().to_string()).or_default() += 1; }
    for (t, n) in &by_type { eprintln!("  {t}: {n} file(s)"); }
    eprintln!("  total: {} IaC file(s)", iac_files.len());

    // 2. Copy IaC files to sandbox preserving directory structure.
    let sandbox_id = format!("iac-{}", target_name.chars()
        .map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect::<String>());
    let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
    let sandbox_path = home.join(".strobes-ai").join("sandboxes").join(&sandbox_id);
    if sandbox_path.exists() { std::fs::remove_dir_all(&sandbox_path)?; }
    std::fs::create_dir_all(&sandbox_path)?;

    let mut total_bytes: u64 = 0;
    for f in &iac_files {
        let dest = sandbox_path.join(&f.rel_path);
        if let Some(parent) = dest.parent() { std::fs::create_dir_all(parent)?; }
        if let Ok(meta) = std::fs::metadata(&f.abs_path) {
            total_bytes += meta.len();
        }
        std::fs::copy(&f.abs_path, &dest)?;
    }
    eprintln!("  copied {:.1} KB to sandbox", total_bytes as f64 / 1024.0);
    #[allow(deprecated)]
    std::env::set_var("STROBES_AI_SANDBOX", &sandbox_path);

    // 3. Build prompt and launch scan.
    let prompt = build_iac_prompt(&target_name, &iac_files, &sandbox_path);
    let client = api::ApiClient::new(p.clone())?;
    let thread_id = client.create_thread(
        &format!("IaC scan: {target_name}"), workspace.as_deref(), None).await?;
    eprintln!("thread: {thread_id}\n");

    let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
    let handle = pulse::connect(p, &thread_id, tx, model, reasoning.clone()).await?;
    handle.send_user_message(&prompt);

    let mut display = ScanDisplay::new(&target_name, iac_files.len() as u64, total_bytes, timeout);
    let start    = std::time::Instant::now();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(timeout);
    let mut render_tick = tokio::time::interval(std::time::Duration::from_millis(120));
    let mut full_text   = String::new();
    let type_list: Vec<_> = by_type.keys().cloned().collect();
    display.push(format!("scanning {} …", type_list.join(", ")));
    display.render(start.elapsed());

    let run_result: Result<()> = loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                display.erase();
                break Err(anyhow!("timed out after {timeout}s"));
            }
            _ = render_tick.tick() => { display.render(start.elapsed()); }
            ev_opt = rx.recv() => {
                match ev_opt {
                    None => { display.erase(); break Ok(()); }
                    Some(ev) => match ev {
                        pulse::AppEvent::RunFinished(_) => { display.erase(); break Ok(()); }
                        pulse::AppEvent::Stream(item) => match item.kind.as_str() {
                            "token" => { if let Some(t) = &item.text { full_text.push_str(t); } }
                            "tool_start" => {
                                let name = item.tool_name.as_deref().unwrap_or("?");
                                let d: String = item.detail.as_deref().unwrap_or("").chars().take(48).collect();
                                display.push(format!("▶ {name}({d})"));
                                display.render(start.elapsed());
                            }
                            "tool_output" => {
                                let name = item.tool_name.as_deref().unwrap_or("?");
                                let d: String = item.detail.as_deref().unwrap_or("").chars().take(52).collect();
                                if !d.is_empty() { display.push(format!("◀ {name}: {d}")); display.render(start.elapsed()); }
                            }
                            _ => { if let Some(t) = &item.text { full_text.push_str(t); } }
                        },
                        pulse::AppEvent::Error(e) => { display.erase(); break Err(anyhow!("{e}")); }
                        pulse::AppEvent::Interrupt { .. } => {
                            display.erase();
                            break Err(anyhow!("agent requested human input during non-interactive scan"));
                        }
                        _ => {}
                    }
                }
            }
        }
    };

    run_result?;
    let elapsed = start.elapsed();

    // 4. Parse findings.
    let mut findings: Vec<IacFinding> = vec![];
    if let Some(start_idx) = full_text.find("```json") {
        let after = &full_text[start_idx + 7..];
        let json_str = if let Some(end) = after.find("```") { &after[..end] } else { after };
        #[derive(serde::Deserialize)]
        struct Wrapper { findings: Vec<IacFinding> }
        if let Ok(w) = serde_json::from_str::<Wrapper>(json_str.trim()) {
            findings = w.findings;
        }
    }
    findings.sort_by(|a, b| sast_severity_level(&b.severity).cmp(&sast_severity_level(&a.severity)));

    print_iac_summary(&findings, &target_name, elapsed, iac_files.len());

    // 5. Output.
    let content = match output_fmt.as_str() {
        "json" => serde_json::to_string_pretty(&serde_json::json!({
            "scan_target": target_name,
            "thread_id": thread_id,
            "elapsed_secs": elapsed.as_secs(),
            "iac_files": iac_files.len(),
            "findings": findings,
        }))?,
        "sarif" => serde_json::to_string_pretty(&iac_to_sarif(&findings, &target_name))?,
        _ => String::new(),
    };
    if !content.is_empty() {
        if let Some(ref p) = output_file {
            std::fs::write(p, &content)?;
            eprintln!("results saved → {p}");
        } else {
            println!("{content}");
        }
    }

    // 6. Fail gate.
    if let Some(threshold) = fail_on {
        let level = sast_severity_level(&threshold);
        let blocking: Vec<_> = findings.iter()
            .filter(|f| sast_severity_level(&f.severity) >= level)
            .collect();
        if !blocking.is_empty() {
            return Err(anyhow!("{} IaC finding(s) at or above '{}' severity", blocking.len(), threshold));
        }
    }
    Ok(())
}

// ── strobes ci dast ─────────────────────────────────────────────────────────

/// Build the default DAST prompt for a live-URL scan.
fn build_dast_prompt(url: &str, cookie: Option<&str>, bearer: Option<&str>, scope: &[String]) -> String {
    let auth_block = match (cookie, bearer) {
        (Some(c), _) => format!(
            "\n## Authentication\nInclude this cookie on all requests:\n  Cookie: {c}\n"
        ),
        (None, Some(t)) => format!(
            "\n## Authentication\nInclude this header on all requests:\n  Authorization: Bearer {t}\n"
        ),
        _ => String::new(),
    };

    let scope_block = if scope.is_empty() {
        String::new()
    } else {
        let paths = scope.iter().map(|p| format!("  - {p}")).collect::<Vec<_>>().join("\n");
        format!("\n## Scope restriction\nOnly test paths under these prefixes:\n{paths}\n")
    };

    format!(
        r#"You are a security engineer performing a comprehensive DAST (Dynamic Application Security Testing) scan.

Target URL: {url}
{auth_block}{scope_block}
## Methodology

Work through these phases in order:

### 1. Reconnaissance
- Fetch the root URL and map all links, forms, and API endpoints
- Identify the technology stack (server headers, cookies, error pages)
- Enumerate paths: try /robots.txt, /sitemap.xml, /.well-known/, /api, /swagger, /openapi.json, /graphql
- Check for exposed admin panels, debug endpoints, and developer tools

### 2. Crawl & Inventory
- Follow all internal links up to 2 levels deep
- Record every form (action, method, fields) and every API endpoint found
- Note all input parameters (query string, body fields, path params, headers)

### 3. Active Testing
Test every endpoint and parameter for:

**Injection**
- SQL injection: try `'`, `' OR '1'='1`, `1; DROP TABLE users--`
- Command injection: try `; id`, `| whoami`, `$(id)`, `` `id` ``
- SSTI: try `{{7*7}}`, `<%= 7*7 %>`, `${{7*7}}`
- Path traversal: try `../../../etc/passwd`, `....//....//etc/passwd`

**Authentication & Session**
- Try accessing authenticated endpoints without credentials
- Check for default credentials on admin panels
- Test for JWT algorithm confusion (alg: none, RS256→HS256)
- Check cookie flags: Secure, HttpOnly, SameSite

**Injection via headers**
- Host header injection
- X-Forwarded-For / X-Real-IP bypass
- SSRF via Referer, redirect params, webhook URLs

**Business logic**
- Negative quantities, zero-price purchases
- Mass assignment: send extra JSON fields not in the form
- IDOR: change numeric IDs in URLs to access other users' data
- Privilege escalation: try low-privilege actions that should require admin

**Information disclosure**
- Verbose error messages with stack traces
- Directory listing
- Exposed .git, .env, .DS_Store, backup files (.bak, ~, .old)
- Sensitive data in response bodies (tokens, keys, PII)

**Security headers**
- Missing: Content-Security-Policy, X-Frame-Options, HSTS, X-Content-Type-Options
- CORS misconfiguration: test with Origin: https://evil.com

### 4. Output

For EVERY confirmed or highly-probable finding, provide:
1. Title
2. Severity: critical / high / medium / low
3. URL and parameter affected
4. HTTP request that triggers it (method, path, body)
5. HTTP response evidence (status code, key response text)
6. Description
7. Recommended fix

After your analysis output a JSON block EXACTLY like this:

```json
{{
  "scan_target": "{url}",
  "findings": [
    {{
      "severity": "critical",
      "title": "SQL Injection in /api/users",
      "url": "{url}/api/users?id=1'",
      "parameter": "id",
      "method": "GET",
      "request": "GET /api/users?id=1' HTTP/1.1\\nHost: ...",
      "evidence": "500 Internal Server Error: syntax error near '1''",
      "description": "The id parameter is interpolated into a SQL query without sanitisation.",
      "fix": "Use parameterised queries."
    }}
  ]
}}
```

If no findings are found, output `{{"scan_target": "{url}", "findings": []}}`.

Begin the scan now."#
    )
}

/// A DAST finding parsed from the agent's output.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone)]
struct DastFinding {
    severity: String,
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    parameter: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    request: String,
    #[serde(default)]
    evidence: String,
    description: String,
    #[serde(default)]
    fix: String,
}

fn parse_dast_output(text: &str) -> Vec<DastFinding> {
    let json_str = if let Some(start) = text.find("```json") {
        let after = &text[start + 7..];
        if let Some(end) = after.find("```") { after[..end].trim() } else { after.trim() }
    } else if let Some(start) = text.find('{') {
        let end = text.rfind('}').map(|e| e + 1).unwrap_or(text.len());
        &text[start..end]
    } else {
        return vec![];
    };

    #[derive(serde::Deserialize)]
    struct Wrapper { findings: Vec<DastFinding> }
    serde_json::from_str::<Wrapper>(json_str)
        .map(|w| w.findings)
        .unwrap_or_default()
}

fn print_dast_summary(findings: &[DastFinding], target: &str, elapsed: std::time::Duration) {
    let total = findings.len();
    let secs = elapsed.as_secs();

    println!();
    println!("{BOLD}┌─ Strobes DAST Scan Results ─────────────────────────────────┐{RESET}");
    println!("{BOLD}│{RESET}  Target  : {target}");
    println!("{BOLD}│{RESET}  Time    : {secs}s");
    println!("{BOLD}│{RESET}  Total   : {BOLD}{total}{RESET} finding(s)");
    println!("{BOLD}├──────────────────────────────────────────────────────────────┤{RESET}");

    for sev in &["critical", "high", "medium", "low"] {
        let n = findings.iter().filter(|f| f.severity.to_lowercase() == *sev).count();
        if n > 0 {
            let col = sast_severity_color(sev);
            println!("{BOLD}│{RESET}  {col}{:<10}{RESET}  {BOLD}{n}{RESET}", sev.to_uppercase());
        }
    }

    if total == 0 {
        println!("{BOLD}│{RESET}  {GREEN}No findings — clean scan.{RESET}");
        println!("{BOLD}└──────────────────────────────────────────────────────────────┘{RESET}");
        return;
    }

    println!("{BOLD}├──────────────────────────────────────────────────────────────┤{RESET}");

    let mut sorted = findings.to_vec();
    sorted.sort_by(|a, b| sast_severity_level(&b.severity).cmp(&sast_severity_level(&a.severity)));

    for (i, f) in sorted.iter().enumerate() {
        let col = sast_severity_color(&f.severity);
        let sev_upper = f.severity.to_uppercase();
        println!("{BOLD}│{RESET}");
        println!("{BOLD}│{RESET}  {BOLD}#{}{RESET}  {col}[{sev_upper}]{RESET}  {BOLD}{}{RESET}", i + 1, f.title);
        if !f.url.is_empty() {
            println!("{BOLD}│{RESET}      {DIM}{} {}{RESET}", f.method, f.url);
        }
        if !f.parameter.is_empty() {
            println!("{BOLD}│{RESET}      {DIM}param: {}{RESET}", f.parameter);
        }
        for line in wrap_text(&f.description, 68) {
            println!("{BOLD}│{RESET}      {line}");
        }
        if !f.evidence.is_empty() {
            let ev: String = f.evidence.chars().take(72).collect();
            println!("{BOLD}│{RESET}      {DIM}evidence: {ev}{RESET}");
        }
        if !f.fix.is_empty() {
            println!("{BOLD}│{RESET}      {DIM}Fix: {}{RESET}", f.fix);
        }
    }
    println!("{BOLD}└──────────────────────────────────────────────────────────────┘{RESET}");
}

fn dast_to_sarif(findings: &[DastFinding], target: &str) -> serde_json::Value {
    let rules: Vec<serde_json::Value> = findings.iter().enumerate().map(|(i, f)| {
        serde_json::json!({
            "id": format!("STROBES-DAST-{:03}", i + 1),
            "shortDescription": { "text": f.title },
            "properties": { "severity": f.severity },
        })
    }).collect();

    let results: Vec<serde_json::Value> = findings.iter().enumerate().map(|(i, f)| {
        let level = match f.severity.to_lowercase().as_str() {
            "critical" | "high" => "error",
            "medium" => "warning",
            _ => "note",
        };
        serde_json::json!({
            "ruleId": format!("STROBES-DAST-{:03}", i + 1),
            "level": level,
            "message": { "text": format!("{}\n\n{}", f.title, f.description) },
            "locations": [{
                "physicalLocation": {
                    "artifactLocation": { "uri": f.url }
                }
            }],
            "properties": {
                "severity": f.severity,
                "parameter": f.parameter,
                "method": f.method,
                "evidence": f.evidence,
            }
        })
    }).collect();

    serde_json::json!({
        "$schema": "https://raw.githubusercontent.com/oasis-tcs/sarif-spec/master/Schemata/sarif-schema-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": "Strobes DAST",
                    "version": env!("CARGO_PKG_VERSION"),
                    "informationUri": "https://strobes.co",
                    "rules": rules,
                }
            },
            "results": results,
            "automationDetails": { "id": format!("strobes/dast/{target}") },
        }]
    })
}

// ── `strobes cicd` — direct containerized-analyzer scans ────────────────────

/// Mint credentials, log docker into the registry, and pull the analyzer
/// image for `scan_type`. Shared by every `cmd_cicd_*` handler below.
async fn cicd_prepare(profile: &config::Profile, scan_type: analyzer_registry::ScanType, common: &CicdCommon) -> Result<String> {
    print_cicd_banner(scan_type);
    if !docker_available() {
        return Err(anyhow!(
            "Docker is required for `strobes cicd` but is not available. Install Docker and ensure the daemon is running."
        ));
    }
    eprintln!("preparing scanner...");
    let creds = analyzer_registry::mint_credentials(profile, common.cred_duration)
        .await
        .context("could not get analyzer-registry credentials — is analyzer_registry_url configured? (run `strobes login --analyzer-registry-url <url>`)")?;
    analyzer_registry::ecr_login(&creds).await?;
    let image_ref = analyzer_registry::pull_image(&creds, scan_type, &common.tag).await?;
    Ok(image_ref)
}

/// If `-o/--output-file` was given without an extension, append the right
/// one for `--output <format>` — someone typing `-o results` almost always
/// means `results.csv`, not a literal extensionless file. An explicit
/// extension (even a "wrong" one) is left alone; the user meant that.
fn ensure_extension(path: &str, format: &str) -> String {
    if std::path::Path::new(path).extension().is_some() {
        return path.to_string();
    }
    format!("{path}.{format}")
}

/// Parse the analyzer's output, render/save it per `--output`, run the
/// opt-in AI-triage step, and apply `--fail-on`. Shared tail of every
/// `cmd_cicd_*` handler.
async fn cicd_finish(
    profile: &config::Profile,
    scan_type: analyzer_registry::ScanType,
    run: analyzer_registry::AnalyzerRun,
    target: &str,
    elapsed: std::time::Duration,
    common: &CicdCommon,
    asset_ref: Option<String>,
) -> Result<()> {
    let Some(json) = run.output_json else {
        return Err(anyhow!(
            "analyzer produced no output file.\nstdout: {}\nstderr: {}",
            run.stdout.chars().take(500).collect::<String>(),
            run.stderr.chars().take(500).collect::<String>(),
        ));
    };
    let result: AnalyzerScanResult = serde_json::from_value(json).context("parsing analyzer output")?;

    // Known bug (confirmed by hand): checkov's own CLI returns a single
    // object instead of a list when the target has only one IaC framework,
    // which crashes the analyzer wrapper's parser — the crash is caught and
    // swallowed, and the scan reports `success: true` with zero findings.
    // Surface this rather than let a 0-finding IaC scan read as "clean".
    if scan_type == analyzer_registry::ScanType::Iac
        && result.bugs.is_empty()
        && run.stderr.contains("string indices must be integers")
    {
        eprintln!(
            "⚠ checkov reported 0 findings, but its logs show the known single-framework \
             parser bug: the scan target likely has only ONE IaC framework type (e.g. \
             Terraform alone), which the analyzer wrapper cannot parse correctly. This is \
             NOT necessarily a clean scan — verify manually, or add a second framework type \
             (e.g. a Dockerfile) to the scan target to work around it."
        );
    }

    if common.output == "text" {
        print_analyzer_summary(&result, scan_type, target, elapsed);
    }
    let content = match common.output.as_str() {
        "text" => String::new(), // already printed above
        "json" => serde_json::to_string_pretty(&serde_json::json!({
            "scan_target": target,
            "analyzer": result.analyzer,
            "elapsed_secs": elapsed.as_secs(),
            "scan_meta": result.scan_meta,
            "bugs": result.bugs,
        }))?,
        "sarif" => serde_json::to_string_pretty(&analyzer_to_sarif(&result, scan_type, target))?,
        "csv" => analyzer_to_csv(&result, target),
        "html" => analyzer_to_html(&result, scan_type, target, elapsed),
        other => {
            return Err(anyhow!(
                "unknown --output format '{other}' — expected one of: text, json, sarif, csv, html"
            ))
        }
    };
    if !content.is_empty() {
        if let Some(path) = &common.output_file {
            let path = ensure_extension(path, &common.output);
            std::fs::write(&path, &content)?;
            eprintln!("results saved → {path}");
        } else {
            println!("{content}");
        }
    }

    if common.ai_triage {
        run_ai_triage(profile, scan_type, &result, target, common).await?;
    }

    submit_and_verify_findings(profile, scan_type, &result, asset_ref.as_deref(), common).await?;

    check_analyzer_gate(&common.fail_on, &result)
}

/// After a local scan completes, submit its findings to the platform and
/// confirm they actually landed — see the module-level comment above
/// `build_webhook_payload` for why a bare 200 isn't enough to trust. A no-op
/// (returns `Ok(())` immediately) when: `--no-submit` was given, no asset
/// identity could be resolved, or the scan found zero findings (nothing to
/// submit or verify — a clean scan is not an ingestion failure).
async fn submit_and_verify_findings(
    profile: &config::Profile,
    scan_type: analyzer_registry::ScanType,
    result: &AnalyzerScanResult,
    asset_ref: Option<&str>,
    common: &CicdCommon,
) -> Result<()> {
    if common.no_submit {
        return Ok(());
    }
    if result.bugs.is_empty() {
        return Ok(());
    }
    let Some(asset_ref) = asset_ref.or(common.asset_ref.as_deref()) else {
        eprintln!(
            "⚠ no asset identity detected (no git 'origin' remote for a repo scan, or no image \
             given) and --asset-ref not given — skipping platform submission. The scan results \
             above are unaffected."
        );
        return Ok(());
    };

    let client = api::ApiClient::new(profile.clone())?;
    let tenant_host = profile.host().unwrap_or_default();
    let payload = build_webhook_payload(result, asset_ref, &tenant_host, scan_type);

    eprintln!("\nsubmitting {} finding(s) to the platform...", result.bugs.len());
    // Watermark BEFORE submitting, so we know which ScanLog is genuinely new
    // — same pattern as verify_masterkey_ingest.py's latest_scanlog_id().
    let watermark = client.latest_scan_log_id().await.unwrap_or(0);
    client
        .submit_webhook_finding(payload)
        .await
        .context("submitting findings to the platform")?;

    let timeout = std::time::Duration::from_secs(common.verify_timeout);
    match client.wait_for_scan_log(watermark, timeout).await {
        Some(log) if log.bugs_count > 0 && log.assets_count > 0 => {
            eprintln!(
                "✔ platform ingest verified: ScanLog {} — {} bug(s), {} asset(s)",
                log.id, log.bugs_count, log.assets_count
            );
            Ok(())
        }
        Some(log) => {
            let msg = format!(
                "platform ingest verification failed: ScanLog {} (status={}) reports {} bug(s), \
                 {} asset(s) — findings may not have landed correctly. Shown for reference only: \
                 a ScanLog can report a \"successful\" status here and still have dropped every \
                 finding, which is exactly why bug/asset counts (not status) decide this check.",
                log.id, log.status, log.bugs_count, log.assets_count
            );
            if common.strict_ingest {
                Err(anyhow!(msg))
            } else {
                eprintln!("⚠ {msg}");
                Ok(())
            }
        }
        None => {
            let msg = format!(
                "platform ingest verification timed out after {}s — no ScanLog appeared for this submission",
                common.verify_timeout
            );
            if common.strict_ingest {
                Err(anyhow!(msg))
            } else {
                eprintln!("⚠ {msg}");
                Ok(())
            }
        }
    }
}

/// Opt-in second pass: hand the deterministic findings to an AI agent for
/// reachability triage, the same idea `strobes ci <type>` builds in as the
/// only path. Self-contained streaming loop (create/attach a thread, send
/// one message, stream the response) — the same shape as `cmd_send`'s core
/// loop, simplified since we only need to show the agent's text output here.
async fn run_ai_triage(
    profile: &config::Profile,
    scan_type: analyzer_registry::ScanType,
    result: &AnalyzerScanResult,
    target: &str,
    common: &CicdCommon,
) -> Result<()> {
    println!("\n{BOLD}── AI triage ──{RESET}");
    let client = api::ApiClient::new(profile.clone())?;
    let workspace_id = match &common.workspace {
        Some(ws) => Some(ws.clone()),
        None => {
            let (id, _) = client.create_workspace(&format!("cicd-{}-triage", scan_type.label())).await?;
            eprintln!("workspace: {id}");
            Some(id)
        }
    };
    let title = format!("AI triage: {} scan of {target}", scan_type.label());
    let thread_id = client.create_thread(&title, workspace_id.as_deref(), None).await?;
    eprintln!("thread: {thread_id}");

    let findings_json = serde_json::to_string_pretty(&result.bugs).unwrap_or_default();
    let prompt = format!(
        "The following are raw {} findings from a direct (non-AI) container scan of `{target}`, \
         produced by Strobes' {} analyzer. For each finding, assess whether it is genuinely \
         reachable/exploitable in context (not just theoretically present), note any that look \
         like false positives, and give a short prioritized summary. Do not call create_finding — \
         just report your triage analysis in this chat.\n\n```json\n{findings_json}\n```",
        scan_type.label(),
        result.analyzer,
    );

    let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
    let handle = pulse::connect(profile, &thread_id, tx, None, None).await?;
    handle.send_user_message(&prompt);

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(common.ai_timeout);
    loop {
        let ev = tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                eprintln!("\nerror: AI triage timed out after {}s", common.ai_timeout);
                break;
            }
            ev = rx.recv() => ev,
        };
        match ev {
            None => break,
            Some(pulse::AppEvent::RunFinished(_)) => {
                println!();
                break;
            }
            Some(pulse::AppEvent::Stream(item)) if item.kind == "token" => {
                if let Some(text) = &item.text {
                    print!("{text}");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                }
            }
            Some(pulse::AppEvent::Error(e)) => {
                eprintln!("\nerror: {e}");
                break;
            }
            _ => {}
        }
    }
    Ok(())
}

async fn cmd_cicd_sast(profile: &config::Profile, dir: String, common: CicdCommon) -> Result<()> {
    let scan_type = analyzer_registry::ScanType::Sast;
    let start = std::time::Instant::now();
    let image_ref = cicd_prepare(profile, scan_type, &common).await?;
    let target_dir = std::fs::canonicalize(&dir).with_context(|| format!("cannot resolve directory: {dir}"))?;
    // Resolve the real repo URL before anything else touches this directory's
    // git remotes (irrelevant for sast today, but kept in the same spot as
    // sca below so the two stay easy to compare).
    let asset_ref = analyzer_registry::resolve_repo_url(&target_dir);
    let out_dir = tempdir_for_cicd()?;
    let docker_args = vec![
        "-v".to_string(), format!("{}:/scan:ro", target_dir.display()),
        "-v".to_string(), format!("{}:/out", out_dir.display()),
        image_ref,
        "-t".into(), "/scan".into(),
        "-o".into(), "/out/result.json".into(),
        "-log".into(), "ERROR".into(),
    ];
    eprintln!("scanning...");
    let run = analyzer_registry::run_container(&docker_args, &out_dir, "result.json").await;
    // The analyzer's JSON is already read into `run.output_json` by this
    // point, so the temp dir backing the container's `/out` mount can go
    // now — clean it up unconditionally (even on error) rather than
    // leaking a strobes-cicd-<uuid> dir into /tmp on every single run.
    let _ = std::fs::remove_dir_all(&out_dir);
    let run = run?;
    cicd_finish(profile, scan_type, run, &dir, start.elapsed(), &common, asset_ref).await
}

async fn cmd_cicd_sca(profile: &config::Profile, dir: String, common: CicdCommon) -> Result<()> {
    let scan_type = analyzer_registry::ScanType::Sca;
    let start = std::time::Instant::now();
    let image_ref = cicd_prepare(profile, scan_type, &common).await?;
    let target_dir = std::fs::canonicalize(&dir).with_context(|| format!("cannot resolve directory: {dir}"))?;
    // MUST resolve before ensure_origin_remote: that call may add a
    // synthetic placeholder remote for the analyzer's own benefit, which
    // resolve_repo_url would otherwise have no way to distinguish from a
    // real one if it ran second.
    let asset_ref = analyzer_registry::resolve_repo_url(&target_dir);
    analyzer_registry::ensure_origin_remote(&target_dir)?;
    let out_dir = tempdir_for_cicd()?;
    let docker_args = vec![
        // Read-write: the analyzer does a real `git checkout` on the target.
        "-v".to_string(), format!("{}:/scan", target_dir.display()),
        "-v".to_string(), format!("{}:/out", out_dir.display()),
        image_ref,
        "-t".into(), "/scan".into(),
        "-o".into(), "/out/result.json".into(),
        "-log".into(), "ERROR".into(),
    ];
    eprintln!("scanning...");
    let run = analyzer_registry::run_container(&docker_args, &out_dir, "result.json").await;
    // The analyzer's JSON is already read into `run.output_json` by this
    // point, so the temp dir backing the container's `/out` mount can go
    // now — clean it up unconditionally (even on error) rather than
    // leaking a strobes-cicd-<uuid> dir into /tmp on every single run.
    let _ = std::fs::remove_dir_all(&out_dir);
    let run = run?;
    cicd_finish(profile, scan_type, run, &dir, start.elapsed(), &common, asset_ref).await
}

async fn cmd_cicd_container(profile: &config::Profile, image: String, common: CicdCommon) -> Result<()> {
    let scan_type = analyzer_registry::ScanType::Container;
    let start = std::time::Instant::now();
    let image_ref = cicd_prepare(profile, scan_type, &common).await?;
    let out_dir = tempdir_for_cicd()?;
    let docker_args = vec![
        "-v".to_string(), format!("{}:/out", out_dir.display()),
        image_ref,
        "-t".into(), image.clone(),
        "-o".into(), "/out/result.json".into(),
        "-log".into(), "ERROR".into(),
    ];
    eprintln!("scanning...");
    let run = analyzer_registry::run_container(&docker_args, &out_dir, "result.json").await;
    // The analyzer's JSON is already read into `run.output_json` by this
    // point, so the temp dir backing the container's `/out` mount can go
    // now — clean it up unconditionally (even on error) rather than
    // leaking a strobes-cicd-<uuid> dir into /tmp on every single run.
    let _ = std::fs::remove_dir_all(&out_dir);
    let run = run?;
    // The image reference itself IS the asset identity here — no separate
    // "resolution" step needed the way sast/sca need a git remote.
    cicd_finish(profile, scan_type, run, &image, start.elapsed(), &common, Some(image.clone())).await
}

async fn cmd_cicd_iac(profile: &config::Profile, dir: String, common: CicdCommon) -> Result<()> {
    let scan_type = analyzer_registry::ScanType::Iac;
    let start = std::time::Instant::now();
    let image_ref = cicd_prepare(profile, scan_type, &common).await?;
    let target_dir = std::fs::canonicalize(&dir).with_context(|| format!("cannot resolve directory: {dir}"))?;
    // Same asset identity as sast: IaC findings submit under the sast
    // connector slug too (see webhook_analyzer_slug), so they need the same
    // CODE_REPO shape and the same real repo URL.
    let asset_ref = analyzer_registry::resolve_repo_url(&target_dir);
    let out_dir = tempdir_for_cicd()?;
    let docker_args = vec![
        "-v".to_string(), format!("{}:/scan:ro", target_dir.display()),
        "-v".to_string(), format!("{}:/out", out_dir.display()),
        image_ref,
        // Different flag spelling from sast/sca/container/dast — confirmed
        // by hand: checkov_analyzer uses `-target`/`-output`, not `-t`/`-o`.
        "-target".into(), "/scan".into(),
        "-output".into(), "/out/result.json".into(),
        "-log".into(), "ERROR".into(),
    ];
    eprintln!("scanning...");
    let run = analyzer_registry::run_container(&docker_args, &out_dir, "result.json").await;
    // The analyzer's JSON is already read into `run.output_json` by this
    // point, so the temp dir backing the container's `/out` mount can go
    // now — clean it up unconditionally (even on error) rather than
    // leaking a strobes-cicd-<uuid> dir into /tmp on every single run.
    let _ = std::fs::remove_dir_all(&out_dir);
    let run = run?;
    cicd_finish(profile, scan_type, run, &dir, start.elapsed(), &common, asset_ref).await
}

#[allow(clippy::too_many_arguments)]
async fn cmd_cicd_dast(
    profile: &config::Profile,
    url: String,
    cookie: Option<String>,
    bearer: Option<String>,
    minutes: String,
    activescan: bool,
    ajaxspider: bool,
    common: CicdCommon,
) -> Result<()> {
    let scan_type = analyzer_registry::ScanType::Dast;
    let start = std::time::Instant::now();
    let image_ref = cicd_prepare(profile, scan_type, &common).await?;
    let out_dir = tempdir_for_cicd()?;
    // `--apikey` has no default in the analyzer's own arg parser (dest
    // "apiKey" defaults to None), but analyzer.py reuses the SAME value to
    // both configure the ZAP daemon it launches (`-config api.key=<value>`)
    // and to authenticate its own client requests. Leaving it unset means
    // the daemon gets literal string "api.key=None" while the client sends
    // null — a permanent mismatch that makes every ZAP API call get rejected
    // in an infinite retry loop (confirmed by hand this session). Passing
    // any explicit, consistent value fixes it since both sides then agree.
    let api_key = uuid::Uuid::new_v4().simple().to_string();
    let mut docker_args = vec![
        "-v".to_string(), format!("{}:/out", out_dir.display()),
        image_ref,
        // "normal_instruction" drives ZAP directly off these flags; the
        // other valid value, "yaml_instruction", needs a separate ZAP
        // Automation Framework config file — out of scope for a one-shot CLI
        // scan. ZAP bundles and launches its own daemon internally since we
        // pass no --host/--port/--remote.
        "-st".into(), "normal_instruction".into(),
        "-t".into(), url.clone(),
        "-o".into(), "/out/result.json".into(),
        "-m".into(), minutes,
        "--apikey".into(), api_key,
        "-log".into(), "ERROR".into(),
    ];
    if activescan {
        docker_args.push("--activescan".into());
    }
    if ajaxspider {
        docker_args.push("--ajaxspider".into());
    }
    // `-z` takes ONE combined options string (per --help: `-z "-config aaa=bbb
    // -config ccc=ddd"`), not a repeatable flag — merge cookie+bearer into a
    // single value rather than passing `-z` twice (the second would just
    // clobber the first in argparse).
    let mut zap_replacers = Vec::new();
    if let Some(c) = cookie {
        zap_replacers.push(format!(
            "-config replacer.full_list(0).matchtype=REQ_HEADER -config replacer.full_list(0).matchstr=Cookie -config replacer.full_list(0).regex=false -config replacer.full_list(0).replacement=\"{c}\""
        ));
    }
    if let Some(b) = bearer {
        let idx = zap_replacers.len();
        zap_replacers.push(format!(
            "-config replacer.full_list({idx}).matchtype=REQ_HEADER -config replacer.full_list({idx}).matchstr=Authorization -config replacer.full_list({idx}).regex=false -config replacer.full_list({idx}).replacement=\"Bearer {b}\""
        ));
    }
    if !zap_replacers.is_empty() {
        docker_args.push("-z".into());
        docker_args.push(zap_replacers.join(" "));
    }
    eprintln!("scanning...");
    let run = analyzer_registry::run_container(&docker_args, &out_dir, "result.json").await;
    // The analyzer's JSON is already read into `run.output_json` by this
    // point, so the temp dir backing the container's `/out` mount can go
    // now — clean it up unconditionally (even on error) rather than
    // leaking a strobes-cicd-<uuid> dir into /tmp on every single run.
    let _ = std::fs::remove_dir_all(&out_dir);
    let run = run?;
    // The target URL itself is the asset identity — no separate resolution
    // step needed, same as container's image reference.
    cicd_finish(profile, scan_type, run, &url, start.elapsed(), &common, Some(url.clone())).await
}

/// A fresh, per-run temp dir for an analyzer container's `/out` mount.
fn tempdir_for_cicd() -> Result<std::path::PathBuf> {
    let dir = std::env::temp_dir().join(format!("strobes-cicd-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[allow(clippy::too_many_arguments)]
async fn cmd_scan_dast(
    p: &config::Profile,
    url: String,
    output_fmt: String,
    output_file: Option<String>,
    custom_prompt: Option<String>,
    cookie: Option<String>,
    bearer: Option<String>,
    scope: Vec<String>,
    workspace: Option<String>,
    model: Option<i64>,
    reasoning: Option<String>,
    timeout: u64,
    fail_on: Option<String>,
) -> Result<()> {
    require_complete(p)?;

    // Normalise URL — strip trailing slash for display, keep as-is for prompt.
    let target_url = url.trim_end_matches('/').to_string();
    let target_label = target_url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .to_string();

    // 1. Build prompt.
    let prompt = custom_prompt.unwrap_or_else(|| {
        build_dast_prompt(
            &target_url,
            cookie.as_deref(),
            bearer.as_deref(),
            &scope,
        )
    });

    // 2. Create standalone thread (or workspace-bound if --workspace supplied).
    let client = api::ApiClient::new(p.clone())?;
    let thread_title = format!("DAST scan: {target_label}");
    let thread_id = client
        .create_thread(&thread_title, workspace.as_deref(), None)
        .await?;
    eprintln!("thread: {thread_id}");

    let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
    let handle = pulse::connect(p, &thread_id, tx, model, reasoning.clone()).await?;
    handle.send_user_message(&prompt);

    // 3. Live display — reuse ScanDisplay with "0 files" (no copy step for DAST).
    let mut display = ScanDisplay::new(&target_label, 0, 0, timeout);
    let start = std::time::Instant::now();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(timeout);
    let mut render_tick = tokio::time::interval(std::time::Duration::from_millis(120));
    let mut full_text = String::new();

    display.render(start.elapsed());

    let run_result: Result<()> = loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                display.erase();
                eprintln!("error: scan timed out after {timeout}s — use --timeout to extend");
                break Err(anyhow!("timed out after {timeout}s"));
            }
            _ = render_tick.tick() => {
                display.render(start.elapsed());
            }
            ev_opt = rx.recv() => {
                match ev_opt {
                    None => { display.erase(); break Ok(()); }
                    Some(ev) => match ev {
                        pulse::AppEvent::RunFinished(_) => { display.erase(); break Ok(()); }
                        pulse::AppEvent::Stream(item) => match item.kind.as_str() {
                            "token" => {
                                if let Some(text) = &item.text {
                                    full_text.push_str(text);
                                }
                            }
                            "tool_start" => {
                                let name = item.tool_name.as_deref().unwrap_or("?");
                                let detail = item.detail.as_deref().unwrap_or("");
                                let msg = if detail.is_empty() {
                                    format!("▶ {name}")
                                } else {
                                    let d: String = detail.chars().take(48).collect();
                                    let ell = if detail.len() > 48 { "…" } else { "" };
                                    format!("▶ {name}({d}{ell})")
                                };
                                display.push(msg);
                                display.render(start.elapsed());
                            }
                            "tool_output" => {
                                let name = item.tool_name.as_deref().unwrap_or("?");
                                let detail = item.detail.as_deref().unwrap_or("");
                                if !detail.is_empty() {
                                    let d: String = detail.chars().take(52).collect();
                                    let ell = if detail.len() > 52 { "…" } else { "" };
                                    display.push(format!("◀ {name}: {d}{ell}"));
                                    display.render(start.elapsed());
                                }
                            }
                            "tool_failed" => {
                                let name = item.tool_name.as_deref().unwrap_or("?");
                                let err = item.detail.as_deref().unwrap_or("error");
                                display.push(format!("✗ {name}: {err}"));
                                display.render(start.elapsed());
                            }
                            _ => {
                                if let Some(text) = &item.text {
                                    full_text.push_str(text);
                                }
                            }
                        },
                        pulse::AppEvent::Error(e) => {
                            display.erase();
                            eprintln!("error: {e}");
                            break Err(anyhow!("agent error: {e}"));
                        }
                        pulse::AppEvent::Interrupt { .. } => {
                            display.erase();
                            eprintln!("error: agent requested input — run interactively for complex scans");
                            break Err(anyhow!("agent requested human input during non-interactive scan"));
                        }
                        _ => {}
                    },
                }
            }
        }
    };

    run_result?;
    let elapsed = start.elapsed();

    // 4. Parse findings.
    let mut findings = parse_dast_output(&full_text);
    findings.sort_by(|a, b| sast_severity_level(&b.severity).cmp(&sast_severity_level(&a.severity)));

    // 5. Print summary.
    print_dast_summary(&findings, &target_url, elapsed);

    // 6. Structured output.
    let output_content = match output_fmt.as_str() {
        "json" => serde_json::to_string_pretty(&serde_json::json!({
            "scan_target": target_url,
            "workspace_id": workspace,
            "thread_id": thread_id,
            "elapsed_secs": elapsed.as_secs(),
            "findings": findings,
        }))?,
        "sarif" => serde_json::to_string_pretty(&dast_to_sarif(&findings, &target_label))?,
        _ => String::new(),
    };

    if !output_content.is_empty() {
        if let Some(ref path) = output_file {
            std::fs::write(path, &output_content)?;
            eprintln!("results saved → {path}");
        } else {
            println!("{output_content}");
        }
    } else if let Some(ref path) = output_file {
        std::fs::write(path, &full_text)?;
        eprintln!("raw output saved → {path}");
    }

    // 7. Severity gate.
    if let Some(threshold) = &fail_on {
        let level = sast_severity_level(threshold);
        let blocking: Vec<_> = findings
            .iter()
            .filter(|f| sast_severity_level(&f.severity) >= level)
            .collect();
        if !blocking.is_empty() {
            return Err(anyhow!(
                "{} finding(s) at or above '{}' severity",
                blocking.len(),
                threshold
            ));
        }
    }

    Ok(())
}

/// Emit findings as a SARIF 2.1.0 JSON string for GitHub Code Scanning.
fn findings_to_sarif(findings: &[api::Finding], workspace_id: &str) -> Result<String> {
    let rules: Vec<serde_json::Value> = findings.iter().map(|f| {
        serde_json::json!({
            "id": format!("STROBES-{}", f.id),
            "shortDescription": { "text": f.title },
            "properties": { "severity": f.severity_label },
        })
    }).collect();

    let results: Vec<serde_json::Value> = findings.iter().map(|f| {
        let level = match f.severity_label.to_lowercase().as_str() {
            "critical" | "high" => "error",
            "medium" => "warning",
            "low" => "note",
            _ => "none",
        };
        let body = if f.description.is_empty() {
            f.title.clone()
        } else {
            format!("{}\n\n{}", f.title, f.description)
        };
        serde_json::json!({
            "ruleId": format!("STROBES-{}", f.id),
            "level": level,
            "message": { "text": body },
            "locations": [{
                "physicalLocation": {
                    "artifactLocation": {
                        "uri": f.asset.as_deref().unwrap_or("unknown"),
                        "uriBaseId": "%SRCROOT%",
                    }
                }
            }],
            "properties": {
                "severity": f.severity_label,
                "state": f.state_label,
                "cvss": f.cvss,
            }
        })
    }).collect();

    let sarif = serde_json::json!({
        "$schema": "https://raw.githubusercontent.com/oasis-tcs/sarif-spec/master/Schemata/sarif-schema-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": "Strobes Security Assessment",
                    "version": env!("CARGO_PKG_VERSION"),
                    "informationUri": "https://strobes.co",
                    "rules": rules,
                }
            },
            "results": results,
            "automationDetails": {
                "id": format!("strobes/workspace/{workspace_id}"),
            }
        }]
    });

    Ok(serde_json::to_string_pretty(&sarif)?)
}

/// List or export workspace findings (text / JSON / SARIF).
async fn cmd_findings(
    p: &config::Profile,
    workspace: Option<String>,
    format: &str,
    fail_on: Option<String>,
) -> Result<()> {
    require_complete(p)?;
    let ws = workspace
        .or_else(|| p.workspace_id.clone())
        .ok_or_else(|| anyhow!("no workspace — pass --workspace <UUID> or run `strobes bind` first"))?;
    let client = api::ApiClient::new(p.clone())?;
    let findings = client.list_workspace_findings(&ws).await?;

    match format {
        "json" => {
            let arr: Vec<serde_json::Value> = findings.iter().map(|f| serde_json::json!({
                "id": f.id,
                "title": f.title,
                "severity": f.severity_label,
                "state": f.state_label,
                "cvss": f.cvss,
                "asset": f.asset,
                "description": f.description,
                "mitigation": f.mitigation,
            })).collect();
            println!("{}", serde_json::to_string_pretty(&serde_json::Value::Array(arr))?);
        }
        "sarif" => {
            println!("{}", findings_to_sarif(&findings, &ws)?);
        }
        _ => {
            if findings.is_empty() {
                println!("(no findings in workspace {}…)", &ws[..8.min(ws.len())]);
            } else {
                println!("{} finding(s) in workspace {}…:", findings.len(), &ws[..8.min(ws.len())]);
                for f in &findings {
                    let cvss = f.cvss.map(|c| format!(" CVSS:{c:.1}")).unwrap_or_default();
                    println!("  [{}] {}{} · {}", f.severity_label, f.title, cvss, f.state_label);
                }
            }
        }
    }

    if let Some(threshold) = &fail_on {
        let level = severity_level(threshold);
        let count = findings.iter().filter(|f| severity_level(&f.severity_label) >= level).count();
        if count > 0 {
            return Err(anyhow!("{count} finding(s) at or above '{threshold}' severity"));
        }
    }

    Ok(())
}

/// Export every thread transcript in a workspace to one local folder, as
/// standalone Markdown files (or raw persisted event JSON) plus an index.md.
async fn cmd_export(
    p: &config::Profile,
    workspace: Option<String>,
    thread: Option<String>,
    dir: Option<String>,
    format: &str,
    messages_only: bool,
) -> Result<()> {
    require_complete(p)?;
    if !matches!(format, "md" | "json") {
        return Err(anyhow!("unknown format '{format}' — use md or json"));
    }
    let ws = workspace
        .or_else(|| p.workspace_id.clone())
        .ok_or_else(|| anyhow!("no workspace — pass --workspace <UUID> or run `strobes bind` first"))?;
    let client = api::ApiClient::new(p.clone())?;

    let (threads_res, ws_res) = tokio::join!(client.list_threads(Some(&ws)), client.list_workspaces());
    let mut threads = threads_res?;
    if let Some(tid) = &thread {
        threads.retain(|t| &t.id == tid);
        if threads.is_empty() {
            return Err(anyhow!("thread {tid} not found in workspace {ws}"));
        }
    }
    if threads.is_empty() {
        println!("(no threads in workspace {}…)", &ws[..8.min(ws.len())]);
        return Ok(());
    }
    let ws_name = ws_res
        .unwrap_or_default()
        .into_iter()
        .find(|w| w.id == ws)
        .map(|w| w.name)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("{}…", &ws[..8.min(ws.len())]));

    let out = std::path::PathBuf::from(
        dir.unwrap_or_else(|| format!("strobes-transcripts-{}", &ws[..8.min(ws.len())])),
    );
    std::fs::create_dir_all(&out)?;
    println!("exporting {} thread(s) from workspace {ws_name} → {}", threads.len(), out.display());

    let mut exported: Vec<(String, api::Thread, usize)> = Vec::new();
    let mut skipped = 0usize;
    for (i, t) in threads.iter().enumerate() {
        let events = fetch_all_thread_events(&client, &t.id).await?;
        // Prefer the full-fidelity event stream; fall back to the plain
        // message history for threads persisted before events existed.
        let (body, n) = if !events.is_empty() {
            let n = events.len();
            let body = match format {
                "json" => serde_json::to_string_pretty(&events)?,
                _ => transcript_md_from_events(t, &ws, &events, messages_only),
            };
            (body, n)
        } else {
            let hist = client.get_thread_history(&t.id, 1000).await.unwrap_or_default();
            if hist.messages.is_empty() {
                skipped += 1;
                println!("  – {} (empty, skipped)", thread_label(t));
                continue;
            }
            let n = hist.messages.len();
            let body = match format {
                "json" => serde_json::to_string_pretty(
                    &hist
                        .messages
                        .iter()
                        .map(|m| serde_json::json!({ "author": m.author, "text": m.text }))
                        .collect::<Vec<_>>(),
                )?,
                _ => transcript_md_from_messages(t, &ws, &hist.messages),
            };
            (body, n)
        };
        let file = format!(
            "{:03}-{}-{}.{format}",
            i + 1,
            slugify(&t.title),
            &t.id[..8.min(t.id.len())]
        );
        std::fs::write(out.join(&file), body)?;
        println!("  ✔ {file} ({n} events)");
        exported.push((file, t.clone(), n));
    }

    if !exported.is_empty() {
        let mut idx = format!("# Transcripts — {ws_name}\n\n- **Workspace:** `{ws}`\n\n");
        idx.push_str("| # | Thread | Status | Events | File |\n|--:|--------|--------|-------:|------|\n");
        for (i, (file, t, n)) in exported.iter().enumerate() {
            idx.push_str(&format!(
                "| {} | {} | {} | {n} | [`{file}`]({file}) |\n",
                i + 1,
                thread_label(t).replace('|', "\\|"),
                t.status,
            ));
        }
        std::fs::write(out.join("index.md"), idx)?;
    }

    let skipped_note = if skipped > 0 { format!(" ({skipped} empty skipped)") } else { String::new() };
    println!("✔ exported {} transcript(s) to {}{skipped_note}", exported.len(), out.display());
    Ok(())
}

/// Fetch a thread's complete persisted event stream, paging by `seq` until a
/// short page (or a page with no usable seq) signals the end.
async fn fetch_all_thread_events(
    client: &api::ApiClient,
    thread_id: &str,
) -> Result<Vec<serde_json::Value>> {
    const PAGE: u32 = 1000;
    let mut all: Vec<serde_json::Value> = Vec::new();
    let mut after = 0i64;
    loop {
        let batch = client.get_thread_events(thread_id, after, PAGE).await?;
        let full_page = batch.len() as u32 == PAGE;
        let last_seq = batch.iter().rev().find_map(|e| e.get("seq").and_then(|s| s.as_i64()));
        all.extend(batch);
        match last_seq {
            Some(seq) if full_page && seq > after => after = seq,
            _ => break,
        }
    }
    Ok(all)
}

/// "Title (id8…)" display label for a thread.
fn thread_label(t: &api::Thread) -> String {
    let title = if t.title.is_empty() { "(untitled)" } else { &t.title };
    format!("{title} ({}…)", &t.id[..8.min(t.id.len())])
}

/// Filesystem-safe slug from a thread title: lowercase alphanumerics joined by
/// single dashes, capped so full filenames stay comfortably short.
fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            out.push(c.to_ascii_lowercase());
            pending_dash = false;
        } else {
            pending_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    if out.is_empty() { "untitled".into() } else { out }
}

/// Shared `# title` + metadata header for exported transcripts.
fn transcript_md_header(t: &api::Thread, ws: &str) -> String {
    let title = if t.title.is_empty() { "(untitled)" } else { &t.title };
    let mut md = format!("# {title}\n\n");
    md.push_str(&format!("- **Thread:** `{}`\n", t.id));
    md.push_str(&format!("- **Workspace:** `{ws}`\n"));
    if !t.status.is_empty() {
        md.push_str(&format!("- **Status:** {}\n", t.status));
    }
    if let Some(c) = t.created_at.as_deref().filter(|c| !c.is_empty()) {
        md.push_str(&format!("- **Created:** {c}\n"));
    }
    md.push_str("\n---\n\n");
    md
}

/// Render the full-fidelity event stream as a standalone Markdown transcript:
/// user/agent messages as sections; thinking as blockquotes; tool calls, tool
/// output and task markers as indented code lines (mirrors the TUI transcript).
fn transcript_md_from_events(
    t: &api::Thread,
    ws: &str,
    events: &[serde_json::Value],
    messages_only: bool,
) -> String {
    let mut md = transcript_md_header(t, ws);
    // Indented tool/task lines form one Markdown code block per run; a blank
    // line is required before the first line of each run.
    let mut in_tools = false;
    fn tool_line(md: &mut String, in_tools: &mut bool, line: String) {
        if !*in_tools {
            md.push('\n');
            *in_tools = true;
        }
        md.push_str(&format!("    {line}\n"));
    }
    for e in events {
        let etype = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let p = e.get("payload").cloned().unwrap_or(serde_json::Value::Null);
        let pstr = |k: &str| p.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let actor = e.get("actor").and_then(|v| v.as_str()).unwrap_or("");
        let agent = e
            .get("agentName")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Strobes AI Supervisor");
        match etype {
            "message.created" if actor == "user" => {
                let text = pstr("text");
                if !text.trim().is_empty() {
                    in_tools = false;
                    md.push_str(&format!("\n## 👤 User\n\n{}\n", text.trim()));
                }
            }
            "message.segment.completed" => {
                let text = pstr("text");
                if !text.trim().is_empty() {
                    in_tools = false;
                    md.push_str(&format!("\n## 🤖 {agent}\n\n{}\n", text.trim()));
                }
            }
            "thinking.completed" if !messages_only => {
                let text = pstr("text");
                if !text.trim().is_empty() {
                    in_tools = false;
                    md.push_str(&format!("\n> 💭 {}\n", text.trim().replace('\n', "\n> ")));
                }
            }
            "tool.start" if !messages_only => {
                let name = pstr("toolName");
                let args = app::compact_json(p.get("arguments"), 160);
                tool_line(&mut md, &mut in_tools, format!("🔧 {name} {args}"));
            }
            "tool.output" if !messages_only => {
                let res = app::compact_json(p.get("result"), 300);
                let body = if res.is_empty() { "(ok)".to_string() } else { res };
                tool_line(&mut md, &mut in_tools, format!("⎿ {body}"));
            }
            "tool.failed" if !messages_only => {
                tool_line(&mut md, &mut in_tools, format!("⎿ ✗ {}", pstr("error")));
            }
            "task.created" if !messages_only => {
                let title = pstr("title");
                if !title.trim().is_empty() {
                    tool_line(&mut md, &mut in_tools, format!("◇ task: {}", title.trim()));
                }
            }
            _ => {}
        }
    }
    md
}

/// Render the plain message history (author + text) as Markdown — the fallback
/// for threads that predate the persisted event stream.
fn transcript_md_from_messages(t: &api::Thread, ws: &str, messages: &[api::HistMsg]) -> String {
    let mut md = transcript_md_header(t, ws);
    for m in messages {
        if m.text.trim().is_empty() {
            continue;
        }
        let who = match m.author.as_str() {
            "user" => "👤 User".to_string(),
            "agent" => "🤖 agent".to_string(),
            "orchestrator" => "🤖 Strobes AI Supervisor".to_string(),
            other => format!("🤖 {other}"),
        };
        md.push_str(&format!("\n## {who}\n\n{}\n", m.text.trim()));
    }
    md
}

fn describe(ev: &pulse::AppEvent) -> String {
    use pulse::AppEvent::*;
    match ev {
        Connected => "connected".into(),
        InsertInput(t) => format!("insert: {t}"),
        Disconnected(w) => format!("disconnected: {w}"),
        RunStarted => "run started".into(),
        RunFinished(l) => format!("run finished: {l}"),
        Notice(n) => format!("notice: {n}"),
        Progress(p) => format!("progress: {p:?}"),
        Credits { credits, tokens, final_run } => format!("credits {credits:.4} tokens {tokens} final={final_run}"),
        Context(p) => format!("context {p:.1}%"),
        LocalLine { call_id, line } => format!("local[{}] {line}", &call_id[..8.min(call_id.len())]),
        JobDone { job, exit, command } => format!("job #{job} done exit={exit:?} {command}"),
        ApprovalRequest { id, module, .. } => format!("approval requested {id} ({module})"),
        Error(e) => format!("error: {e}"),
        LocalToolDone { name, ms, exit, err } => {
            format!("local tool {name} done {ms}ms exit={exit:?} err={err:?}")
        }
        Interrupt { id, title, fields, .. } => {
            format!("interrupt requested id={id} title={title:?} fields={}", fields.len())
        }
        Stream(it) => {
            let mut s = format!("event[{}]", it.kind);
            if let Some(n) = &it.tool_name { s.push_str(&format!(" tool={n}")); }
            if it.local { s.push_str(" LOCAL"); }
            if let Some(t) = &it.text { s.push_str(&format!(" text={:?}", trunc(t, 80))); }
            if let Some(d) = &it.detail { s.push_str(&format!(" detail={:?}", trunc(d, 80))); }
            s
        }
    }
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() > n { format!("{}…", s.chars().take(n).collect::<String>()) } else { s.to_string() }
}

/// A secret from the keyboard, not shown.
fn prompt_hidden(label: &str) -> Result<String> {
    use crossterm::event::{read, Event, KeyCode, KeyEventKind, KeyModifiers};
    use std::io::{IsTerminal, Write};
    let mut said = String::new();
    if !std::io::stdin().is_terminal() {
        std::io::stdin().read_line(&mut said)?;
        return Ok(said.trim().into());
    }
    eprint!("{label}: ");
    std::io::stderr().flush()?;
    crossterm::terminal::enable_raw_mode()?;
    let done = loop {
        match read() {
            Ok(Event::Key(k)) if k.kind != KeyEventKind::Release => match k.code {
                KeyCode::Enter => break Ok(()),
                KeyCode::Char('c' | 'd') if k.modifiers.contains(KeyModifiers::CONTROL) => break Err(anyhow!("cancelled")),
                KeyCode::Char(c) => said.push(c),
                KeyCode::Backspace => { said.pop(); }
                _ => {}
            },
            Ok(Event::Paste(t)) => said.push_str(&t),
            Ok(_) => {}
            Err(e) => break Err(e.into()),
        }
    };
    crossterm::terminal::disable_raw_mode()?;
    eprintln!();
    done.map(|_| said.trim().to_string())
}

async fn cmd_models(action: Option<ModelsCmd>) -> Result<()> {
    match action {
        None => {
            let all = local_models::find().await;
            if all.is_empty() {
                println!("No models here. Start Ollama or LM Studio, or add a server: strobes models add http://localhost:8000/v1");
            }
            for m in all {
                let from = match m.runner {
                    local_models::Runner::Ollama => "Ollama",
                    local_models::Runner::LmStudio => "LM Studio",
                    local_models::Runner::Server => "your server",
                };
                println!("{}  ({from}){}", m.name, m.problem.map(|p| format!("  {p}")).unwrap_or_default());
            }
        }
        Some(ModelsCmd::Add { url, name, context }) => {
            let key = match std::env::var("STROBES_MODEL_API_KEY") {
                Ok(k) => k,
                Err(_) => prompt_hidden("API key (Enter if it needs none)")?,
            };
            let name = match name {
                Some(n) => n,
                None => {
                    let looked = model_servers::look(&url, &key).await?;
                    match looked.models.as_slice() {
                        [one] => one.model.clone(),
                        _ if looked.is.is_some() => String::new(),
                        [] => return Err(anyhow!("the server doesn't list its models: give the model's name after the address")),
                        many => return Err(anyhow!("which one? Give its name after the address:\n  {}", many.iter().map(|m| m.model.as_str()).collect::<Vec<_>>().join("\n  "))),
                    }
                }
            };
            eprintln!("trying it…");
            match model_servers::add(&url, &key, &name, context).await? {
                Some(name) => println!("Added {name}. Pick it with /model in a chat, or: strobes -m \"{name}\""),
                None => println!("The key is saved. Its models are listed by /model and `strobes models`."),
            }
        }
        Some(ModelsCmd::Remove { name }) => {
            model_servers::remove(&name)?;
            println!("Removed {name}.");
        }
    }
    Ok(())
}

/// Read one line from stdin, showing the current value (redacted if secret) as
/// the default. An empty entry keeps the current value.
fn prompt_line(label: &str, current: &str, secret: bool) -> Result<String> {
    use std::io::Write;
    let hint = if current.is_empty() {
        String::new()
    } else if secret {
        format!(" [{}]", config::redact(current))
    } else {
        format!(" [{current}]")
    };
    print!("{label}{hint}: ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let line = line.trim().to_string();
    Ok(if line.is_empty() { current.to_string() } else { line })
}

/// Configure the active profile's credentials. Any field passed as a flag is
/// used verbatim; the rest are prompted for interactively.
/// Set by `/login` and `/logout` inside the chat: leave the TUI, then do it.
static AFTER_CHAT: std::sync::Mutex<Option<AfterChat>> = std::sync::Mutex::new(None);

#[derive(Clone, Copy, PartialEq)]
enum AfterChat {
    Login,
    Logout,
}

/// Run a chat command from the shell (`strobes skills`, `strobes runs`, …).
async fn run_command_cli(profile: &config::Profile, name: &str, args: &[String], thread: Option<String>) -> Result<()> {
    require_complete(profile)?;
    let ctx = commands::Ctx { profile: profile.clone(), thread_id: thread.unwrap_or_default(), model: None };
    match commands::run(name, &args.join(" "), &ctx).await {
        Ok(commands::Outcome::Text(t)) => {
            println!("{t}");
            Ok(())
        }
        Ok(commands::Outcome::SwitchThread(id, note)) => {
            println!("{note}\nthread: {id}  (strobes -r to open it)");
            Ok(())
        }
        Err(e) => Err(anyhow!(e)),
    }
}

fn open_browser(url: &str) -> bool {
    // Headless/SSH sessions (and tests) just print the link.
    if std::env::var("STROBES_NO_BROWSER").is_ok() {
        return false;
    }
    let cmd = if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(windows) {
        ("cmd", vec!["/C", "start", "", url])
    } else {
        ("xdg-open", vec![url])
    };
    std::process::Command::new(cmd.0)
        .args(cmd.1)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// `strobes login`: sign in through the browser — approve, pick the org and
/// workspace in the web app, and the CLI is configured. (Server side:
/// strobes/agents/views/cli_auth_views.py.)
async fn browser_login(cfg: &mut Config, tenant: &str, url: Option<String>, web_url: Option<String>) -> Result<()> {
    use std::io::{IsTerminal, Write};
    let current = cfg.profile_for(tenant);
    let remembered = current.login_url.clone().filter(|u| !u.is_empty());
    let url = match url {
        Some(u) => u,
        None if std::io::stdin().is_terminal() => {
            let def = remembered.clone().unwrap_or_else(|| "https://app.strobes.co".into());
            let typed = prompt_line("Strobes URL", &def, false)?;
            if typed.trim().is_empty() { def } else { typed }
        }
        None => remembered.unwrap_or_else(|| "https://app.strobes.co".into()),
    };
    let web_url = web_url.or_else(|| std::env::var("STROBES_WEB_URL").ok().filter(|w| !w.is_empty()));
    let insecure = !current.verify_tls || std::env::var("STROBES_INSECURE").is_ok();
    let login = auth::DeviceLogin::start(&url, web_url.as_deref(), insecure).await?;
    let (link, user_code) = (&login.link, &login.user_code);

    let opened = open_browser(link);
    println!();
    println!("  {}", if opened { "Opened your browser to sign in." } else { "Open this link to sign in:" });
    println!("  \x1b[4m{link}\x1b[0m");
    println!();
    println!("  Confirm the code matches:  \x1b[1m{user_code}\x1b[0m");
    println!("  Then pick your organization and workspace, and click Authorize.");
    println!();

    const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let deadline = std::time::Instant::now() + login.expires_in;
    let mut tick = 0usize;
    let mut next_poll = std::time::Instant::now();
    let creds = loop {
        if std::time::Instant::now() >= deadline {
            print!("\r\x1b[2K");
            return Err(anyhow!("sign-in timed out — run `strobes login` again"));
        }
        print!("\r\x1b[2K  {} Waiting for you to authorize in the browser… (Ctrl-C to cancel)", SPIN[tick % SPIN.len()]);
        let _ = std::io::stdout().flush();
        tick += 1;
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                print!("\r\x1b[2K");
                return Err(anyhow!("sign-in cancelled"));
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
        }
        if std::time::Instant::now() < next_poll {
            continue;
        }
        next_poll = std::time::Instant::now() + login.interval;
        match login.poll().await {
            Ok(auth::Poll::Authorized(creds)) => break creds,
            Ok(auth::Poll::Pending) => {}
            Err(e) => {
                print!("\r\x1b[2K");
                return Err(e);
            }
        }
    };
    print!("\r\x1b[2K");

    cfg.change(|c| auth::apply(c, tenant, &login, &creds))??;

    let g = |k: &str| creds.get(k).and_then(|v| v.as_str()).map(String::from);
    let who = g("email").map(|e| format!(" as {e}")).unwrap_or_default();
    let ws = g("workspace_name").map(|w| format!(" · workspace {w}")).unwrap_or_default();
    println!("  \x1b[32m✔\x1b[0m Signed in{who}{ws}");
    println!("  Run \x1b[1mstrobes\x1b[0m to start chatting.");
    Ok(())
}

/// File-safe name for a target ("https://a.com/x" → "a.com_x").
fn target_slug(t: &str) -> String {
    let t = t.trim().trim_start_matches("https://").trim_start_matches("http://");
    let s: String = t.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
    let s = s.trim_matches('_').to_string();
    if s.is_empty() { "target".into() } else { s.chars().take(80).collect() }
}

/// `strobes batch`: fan a prompt out over targets with bounded concurrency.
/// Each target is its own `strobes -p` run (own thread), so a failure or a
/// hang never affects the others.
#[allow(clippy::too_many_arguments)]
async fn cmd_batch(
    p: &config::Profile,
    tenant: &str,
    prompt: String,
    file: Option<String>,
    jobs: usize,
    out: String,
    workspace: Option<String>,
    model: Option<i64>,
    timeout_secs: u64,
) -> Result<()> {
    require_complete(p)?;
    let text = match &file {
        Some(f) => std::fs::read_to_string(f).with_context(|| format!("reading {f}"))?,
        None => {
            use std::io::IsTerminal;
            if std::io::stdin().is_terminal() {
                return Err(anyhow!("give targets with -f targets.txt or on stdin"));
            }
            let mut s = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)?;
            s
        }
    };
    let targets: Vec<String> = text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect();
    if targets.is_empty() {
        return Err(anyhow!("no targets"));
    }
    if !prompt.contains("{target}") {
        eprintln!("note: the prompt has no {{target}} — every run gets the same prompt plus the target appended");
    }
    let dir = std::path::PathBuf::from(&out);
    std::fs::create_dir_all(&dir)?;
    let exe = std::env::current_exe()?;
    let jobs = jobs.clamp(1, 32);
    let total = targets.len();
    let ws = workspace.or_else(|| p.workspace_id.clone());
    eprintln!("running {total} target(s), {jobs} at a time → {}/", dir.display());

    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(jobs));
    let done = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let started = std::time::Instant::now();
    let mut handles = Vec::new();
    for t in targets.clone() {
        let sem = sem.clone();
        let done = done.clone();
        let exe = exe.clone();
        let dir = dir.clone();
        let tenant = tenant.to_string();
        let ws = ws.clone();
        let full = if prompt.contains("{target}") { prompt.replace("{target}", &t) } else { format!("{prompt}\n\nTarget: {t}") };
        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire_owned().await.ok();
            let t0 = std::time::Instant::now();
            let mut cmd = tokio::process::Command::new(&exe);
            cmd.arg("--tenant").arg(&tenant).arg("-p").arg(&full);
            if let Some(w) = &ws {
                cmd.arg("-w").arg(w);
            }
            if let Some(m) = model {
                cmd.arg("-m").arg(m.to_string());
            }
            cmd.stdin(std::process::Stdio::null()).kill_on_drop(true);
            let res = tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), cmd.output()).await;
            let (ok, body, why) = match res {
                Ok(Ok(o)) => {
                    let body = String::from_utf8_lossy(&o.stdout).trim().to_string();
                    let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                    let ok = o.status.success() && !body.is_empty();
                    let why = if ok { String::new() } else { err.lines().last().unwrap_or("failed").to_string() };
                    (ok, body, why)
                }
                Ok(Err(e)) => (false, String::new(), e.to_string()),
                Err(_) => (false, String::new(), format!("timed out after {timeout_secs}s")),
            };
            let slug = target_slug(&t);
            let file = dir.join(format!("{slug}.md"));
            let _ = std::fs::write(&file, format!("# {t}\n\n> {}\n\n{}\n", full.replace('\n', " "), if ok { body.clone() } else { format!("**failed:** {why}") }));
            let n = done.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let secs = t0.elapsed().as_secs();
            if ok {
                eprintln!("[{n}/{total}] \x1b[32m✔\x1b[0m {t}  ({secs}s)");
            } else {
                eprintln!("[{n}/{total}] \x1b[31m✘\x1b[0m {t}  ({secs}s) — {why}");
            }
            (t, slug, ok, body, why)
        }));
    }
    let mut rows = Vec::new();
    for h in handles {
        if let Ok(r) = h.await {
            rows.push(r);
        }
    }
    let failed = rows.iter().filter(|r| !r.2).count();
    let mut index = format!("# strobes batch\n\nPrompt: `{}`\n\n| target | result | summary |\n|---|---|---|\n", prompt.replace('|', "\\|"));
    for (t, slug, ok, body, why) in &rows {
        let first = if *ok { body.lines().find(|l| !l.trim().is_empty()).unwrap_or("").to_string() } else { why.clone() };
        index.push_str(&format!(
            "| [{t}]({slug}.md) | {} | {} |\n",
            if *ok { "✔" } else { "✘" },
            trunc(&first.replace('|', "\\|"), 120)
        ));
    }
    std::fs::write(dir.join("index.md"), index)?;
    eprintln!(
        "done in {}s: {} ok, {failed} failed → {}",
        started.elapsed().as_secs(),
        total - failed,
        dir.join("index.md").display()
    );
    if failed > 0 {
        std::process::exit(1);
    }
    Ok(())
}

/// `strobes api`: one authenticated request, pretty JSON out, non-zero exit
/// on HTTP errors.
async fn cmd_api(p: &config::Profile, path: &str, method: &str, data: Option<String>, query: Vec<String>, raw: bool) -> Result<()> {
    require_complete(p)?;
    let client = api::ApiClient::new(p.clone())?;
    let mut url = client.resolve_api_path(path)?;
    if !query.is_empty() {
        let mut u = url::Url::parse(&url)?;
        for q in &query {
            let (k, v) = q.split_once('=').ok_or_else(|| anyhow!("-q expects key=value, got {q}"))?;
            u.query_pairs_mut().append_pair(k, v);
        }
        url = u.to_string();
    }
    let body = match data {
        None => None,
        Some(d) => {
            let text = if d == "@-" {
                let mut s = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)?;
                s
            } else if let Some(f) = d.strip_prefix('@') {
                std::fs::read_to_string(f).with_context(|| format!("reading {f}"))?
            } else {
                d
            };
            Some(serde_json::from_str(&text).map_err(|e| anyhow!("-d is not valid JSON: {e}"))?)
        }
    };
    let method = if body.is_some() && method.eq_ignore_ascii_case("GET") { "POST".to_string() } else { method.to_string() };
    let (status, text) = client.raw(&method, &url, body).await?;
    let pretty = if raw {
        text.clone()
    } else {
        serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| serde_json::to_string_pretty(&v).ok())
            .unwrap_or_else(|| text.clone())
    };
    if (200..300).contains(&status) {
        println!("{pretty}");
        Ok(())
    } else {
        eprintln!("HTTP {status} — {method} {url}");
        // An HTML error page (proxy/debug 404) — its title says it all.
        let lower = pretty.to_lowercase();
        if lower.trim_start().starts_with("<!doctype html") || lower.trim_start().starts_with("<html") {
            let title = lower.find("<title>").and_then(|a| lower[a + 7..].find("</title>").map(|b| pretty[a + 7..a + 7 + b].trim().to_string()));
            eprintln!("{}", title.unwrap_or_else(|| "(HTML error page)".into()));
        } else if !pretty.trim().is_empty() {
            eprintln!("{}", if pretty.len() > 4000 { &pretty[..4000] } else { &pretty });
        }
        std::process::exit(1);
    }
}

/// `strobes logout`: drop this tenant's key (and its chat/workspace binding).
fn cmd_logout(cfg: &mut Config, tenant: &str) -> Result<()> {
    let was_in = cfg.change(|c| {
        let p = c.profile_mut(tenant);
        p.thread_id = None;
        p.email = None;
        !std::mem::take(&mut p.master_key).is_empty()
    })?;
    if !was_in {
        println!("Not signed in.");
        return Ok(());
    }
    println!("Signed out of '{tenant}'. Run `strobes login` to sign in again.");
    Ok(())
}

async fn cmd_login(
    cfg: &mut Config,
    tenant: &str,
    base_url: Option<String>,
    org_id: Option<String>,
    master_key: Option<String>,
    deployment: Option<String>,
    analyzer_registry_url: Option<String>,
    no_verify: bool,
) -> Result<()> {
    let pname = tenant.to_string();
    let had_default = cfg.has_default();
    let cur = cfg.profile_mut(&pname).clone();
    let interactive = base_url.is_none() && org_id.is_none() && master_key.is_none();
    // Only mention keeping values when there are values to keep.
    if interactive && !cur.base_url.is_empty() {
        println!("Configuring tenant '{pname}' — press Enter to keep the current value.");
    }

    let base_url = match base_url {
        Some(v) => v,
        None => prompt_line("Base URL (e.g. https://app.strobes.co)", &cur.base_url, false)?,
    };
    let org_id = match org_id {
        Some(v) => v,
        None => prompt_line("Org ID (UUID)", &cur.org_id, false)?,
    };
    let master_key = match master_key {
        Some(v) => v,
        None => prompt_line("Master key", &cur.master_key, true)?,
    };
    let deployment = match deployment {
        Some(v) => v,
        None if interactive => {
            prompt_line("Deployment (blank = proxy /api/v1, 'direct' = /v1)", &cur.deployment, false)?
        }
        None => cur.deployment.clone(),
    };

    {
        cfg.change(|c| {
            let p = c.profile_mut(&pname);
            p.base_url = base_url.trim().trim_end_matches('/').to_string();
            p.org_id = org_id.trim().to_string();
            p.master_key = master_key.trim().to_string();
            p.deployment = deployment.trim().to_string();
            // Advanced/optional — flag-only, never prompted interactively, and
            // left untouched when not passed (unlike the core three fields).
            if let Some(v) = analyzer_registry_url {
                p.analyzer_registry_url = Some(v.trim().to_string());
            }
        })?;
    }
    let path = config::config_dir().join("config.json");
    println!("\n✔ saved tenant '{pname}' → {}", path.display());

    let saved = cfg.profile_mut(&pname).clone();
    // The first tenant with usable credentials becomes the default.
    if saved.is_complete() && !had_default {
        cfg.change(|c| c.current_profile = pname.clone())?;
        println!("★ '{pname}' is now the default tenant.");
    } else if saved.is_complete() && cfg.current_profile != pname {
        println!(
            "• default tenant remains '{}' — run any command with `--tenant {pname}` to use this one.",
            cfg.current_profile
        );
    }
    if std::env::var("STROBES_AI_BASE_URL").is_ok()
        || std::env::var("STROBES_AI_MASTER_KEY").is_ok()
        || std::env::var("STROBES_AI_ORG_ID").is_ok()
    {
        println!("⚠ STROBES_AI_* env vars are set and will override this file at runtime.");
    }
    if no_verify {
        return Ok(());
    }
    if !saved.is_complete() {
        println!("⚠ profile still incomplete (need base_url, org_id and master_key).");
        return Ok(());
    }
    use std::io::Write;
    print!("Testing connection… ");
    std::io::stdout().flush()?;
    match api::ApiClient::new(saved)?.ping().await {
        Ok(_) => println!("✔ connection OK"),
        Err(e) => println!("✗ connection failed: {e}"),
    }
    Ok(())
}

/// List configured tenants, marking the default with ★.
fn cmd_tenants(cfg: &Config) -> Result<()> {
    let names = cfg.tenants();
    if names.is_empty() {
        println!("no tenants configured — run `strobes --tenant <name> login`");
        return Ok(());
    }
    for name in &names {
        let p = cfg.profile_for(name);
        let mark = if *name == cfg.current_profile { "★" } else { " " };
        println!("{mark} {name}\t{}\t{}", p.org_id, p.base_url);
    }
    println!("\n★ = default tenant. Override per-run with `--tenant <name>`.");
    Ok(())
}

async fn cmd_status(p: &config::Profile) -> Result<()> {
    println!("base_url    {}", if p.base_url.is_empty() { "(unset)" } else { &p.base_url });
    println!("org_id      {}", if p.org_id.is_empty() { "(unset)" } else { &p.org_id });
    println!("master_key  {}", config::redact(&p.master_key));
    println!("deployment  {}", p.deployment);
    if let (Some(ip), Some(host)) = (p.resolve_override(), p.host()) {
        println!("resolve     {host} → {ip} (DNS bypass)");
    }
    println!("workspace   {}", p.workspace_id.clone().unwrap_or_else(|| "(none)".into()));
    println!("thread      {}", p.thread_id.clone().unwrap_or_else(|| "(none)".into()));
    // Whether the agent has the bundled toolset or is running on whatever the
    // host happens to have — the difference decides half its capability.
    println!("{}", crate::pack::status_line());
    if p.is_complete() {
        let client = api::ApiClient::new(p.clone())?;
        let (ping, latest) = tokio::join!(client.ping(), latest_release_version());
        match ping {
            Ok(_) => println!("\n✔ connection OK"),
            Err(e) => println!("\n✗ connection failed: {e}"),
        }
        match latest {
            Some(v) if version_is_newer(&v, env!("CARGO_PKG_VERSION")) => {
                println!("⬆ update available: v{v} (current v{}) — run `strobes update`", env!("CARGO_PKG_VERSION"));
            }
            _ => println!("✔ up to date (v{})", env!("CARGO_PKG_VERSION")),
        }
    }
    Ok(())
}

/// Compact token count (e.g. 1.8k, 2.5M).
fn fmt_tok(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

/// Map of workspace id → lifetime credits consumed (one credits API call).
async fn workspace_credits_map(client: &api::ApiClient) -> std::collections::HashMap<String, f64> {
    client
        .get_credits(None, None)
        .await
        .map(|s| s.by_workspace.into_iter().map(|w| (w.workspace_id, w.credits)).collect())
        .unwrap_or_default()
}

async fn cmd_credits(
    p: &config::Profile,
    workspace: Option<String>,
    thread: Option<String>,
) -> Result<()> {
    require_complete(p)?;
    let client = api::ApiClient::new(p.clone())?;
    let sum = client.get_credits(workspace.as_deref(), thread.as_deref()).await?;

    let scope = match (&workspace, &thread) {
        (_, Some(t)) => format!("thread {}", &t[..8.min(t.len())]),
        (Some(w), _) => format!("workspace {}", &w[..8.min(w.len())]),
        _ => "organization".into(),
    };
    println!(
        "◈ {scope}:  {:.3} credits · {} tokens · {} runs",
        sum.credits,
        fmt_tok(sum.tokens),
        sum.runs
    );

    if !sum.by_workspace.is_empty() {
        let names: std::collections::HashMap<String, String> = client
            .list_workspaces()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|w| (w.id, w.name))
            .collect();
        println!("\nby workspace:");
        for w in &sum.by_workspace {
            let name = match names.get(&w.workspace_id) {
                Some(n) if !n.is_empty() => n.clone(),
                Some(_) => "(unnamed)".into(),
                None => "(deleted)".into(),
            };
            println!(
                "  {:>8.3} cr · {:>7} tok · {:>3} runs   {}",
                w.credits,
                fmt_tok(w.tokens),
                w.runs,
                name
            );
        }
    }
    Ok(())
}

async fn cmd_workspaces(p: &config::Profile) -> Result<()> {
    require_complete(p)?;
    let client = api::ApiClient::new(p.clone())?;
    let rows = client.list_workspaces().await?;
    if rows.is_empty() {
        println!("(no workspaces)");
    }
    let (counts, credits) =
        tokio::join!(workspace_thread_counts(&client, &rows), workspace_credits_map(&client));
    for (i, w) in rows.iter().enumerate() {
        let bound = if Some(&w.id) == p.workspace_id.as_ref() { " ●" } else { "" };
        let tcount = match counts.get(i).copied().flatten() {
            Some(n) => format!("{n} threads"),
            None => "? threads".into(),
        };
        let cr = credits.get(&w.id).copied().unwrap_or(0.0);
        println!("{}  {}{}  [{}]  {}  · ◈ {cr:.2} cr", w.id, w.name, bound, w.status, tcount);
    }
    Ok(())
}

async fn cmd_threads(p: &config::Profile) -> Result<()> {
    require_complete(p)?;
    let rows = api::ApiClient::new(p.clone())?.list_threads(None).await?;
    if rows.is_empty() {
        println!("(no threads)");
    }
    for t in rows {
        let title = if t.title.is_empty() { "(untitled)" } else { &t.title };
        println!("{}  {}  [{}]  {}", t.id, title, t.status, t.last_message);
    }
    Ok(())
}

fn require_complete(p: &config::Profile) -> Result<()> {
    if !p.is_complete() {
        return Err(anyhow!("not logged in — run `strobes` (or `strobes login`) to connect your organization"));
    }
    Ok(())
}

/// Send a finished prompt's answer: an approval decision, or an interrupt reply.
fn answer_pending(handle: &pulse::PulseHandle, id: &str, data: serde_json::Value, app: &mut App) {
    if let Some(approval) = id.strip_prefix("approval:") {
        let d = data.get("decision").and_then(|v| v.as_str()).unwrap_or("rejected");
        if d == "always" {
            pulse::set_asks(pulse::Asks::NeverNow);
            app.notice("approving automatically for the rest of this session (/permissions to change)");
        }
        handle.respond_approval(approval, d != "rejected");
        if d == "rejected" {
            app.notice("declined — the agent was told no");
        }
    } else {
        handle.respond_interrupt(id, data);
    }
}

/// Run a client-side slash command (see `app::BUILTIN_COMMANDS`).
fn run_builtin(cmd: &str, app: &mut App, handle: &mut pulse::PulseHandle, defer: &mut Option<Defer>, quit: &mut bool) {
    let _ = handle;
    match cmd {
        "help" => app.show_help_text(),
        "new" if app.chat_is_empty() => app.notice("this chat is already empty — go ahead"),
        "new" => *defer = Some(Defer::SwitchThread("__new__".into())),
        "resume" => *defer = Some(Defer::Threads),
        "workspace" => *defer = Some(Defer::Workspaces),
        "model" => *defer = Some(Defer::Models),
        "findings" => *defer = Some(Defer::Findings),
        "approvals" => *defer = Some(Defer::Approvals),
        "files" => *defer = Some(Defer::Files),
        "jobs" => *defer = Some(Defer::Jobs),
        "permissions" => {
            let ask = !pulse::asks_now();
            let saved = Config::update(|c| c.approvals = if ask { "ask".into() } else { String::new() });
            pulse::set_asks(match (&saved, ask) {
                (Ok(()), _) => pulse::Asks::Saved,
                (Err(_), true) => pulse::Asks::AlwaysNow,
                (Err(_), false) => pulse::Asks::NeverNow,
            });
            if let Err(e) = saved {
                app.notice(&format!("permissions: {} for this session only — {e:#}", if ask { "ask" } else { "approve automatically" }));
                return;
            }
            app.notice(if ask {
                "permissions: ask — you'll confirm each action that needs approval (saved)"
            } else {
                "permissions: automatic — approval-gated actions are approved for you (saved)"
            });
        }
        "browser" => *defer = Some(Defer::Browser(String::new())),
        "api" => app.notice("usage: /api [GET|POST|PATCH|DELETE] /cli/workspaces/ [json body] — org-relative unless it starts with /v1/"),
        "copy" => match copy_to_clipboard(&app.transcript_plaintext()) {
            Ok(_) => app.notice("copied transcript to clipboard"),
            Err(e) => app.on_app_event(pulse::AppEvent::Error(format!("copy failed: {e}"))),
        },
        "thinking" => {
            app.show_thinking = !app.show_thinking;
            app.notice(if app.show_thinking { "showing the agent's reasoning" } else { "hiding the agent's reasoning" });
        }
        "status" => app.show_status_text(),
        "markdown" => {
            app.markdown = !app.markdown;
            app.notice(if app.markdown { "rendering markdown" } else { "showing raw markdown" });
        }
        "login" => {
            *AFTER_CHAT.lock().unwrap() = Some(AfterChat::Login);
            *quit = true;
        }
        "logout" => {
            *AFTER_CHAT.lock().unwrap() = Some(AfterChat::Logout);
            *quit = true;
        }
        "exit" => *quit = true,
        c if commands::is_command(c) => *defer = Some(Defer::Cmd(c.to_string(), String::new())),
        _ => {}
    }
}

/// `/browser`: the agent's live local browser (strobes_pt) and its tabs.
const BROWSER_STATUS_PY: &str = r#"
import json, os, urllib.request
from strobes_pt import browser as b

def tabs(name):
    ws = b.local_ws_url(name, launch=False)
    if not ws:
        return None
    port = ws.split("//", 1)[1].split("/", 1)[0].split(":")[1]
    lst = json.load(urllib.request.urlopen(f"http://127.0.0.1:{port}/json/list", timeout=3))
    return [t.get("url", "") for t in lst if t.get("type") == "page"]

parts = []
for s in b.sessions():
    t = tabs(s["name"])
    if t is None:
        parts.append(f'{s["name"]} (stopped)')
    else:
        parts.append(f'{s["name"]} (running · ' + (", ".join(t[:3]) or "no tabs") + ")")
print("sessions: " + "; ".join(parts) if parts else "no browser yet — it starts when the agent (or /browser open) needs it")
"#;

/// `/browser open <url>`: open a tab in the agent's browser — the session it
/// used most recently (so a sign-in lands where the agent will look), else
/// "default" — launching it if needed.
const BROWSER_OPEN_PY: &str = r#"
import os, urllib.request, urllib.parse
from strobes_pt import browser as b
names = [s["name"] for s in b.sessions()]
def mtime(n):
    try:
        return os.path.getmtime(os.path.join(b._LOCAL_DIR, n))
    except OSError:
        return 0
live = [n for n in names if b.local_ws_url(n, launch=False)]
name = max(live or names or ["default"], key=mtime)
ws = b.local_ws_url(name)
port = ws.split("//", 1)[1].split("/", 1)[0].split(":")[1]
url = __URL__
req = urllib.request.Request(f"http://127.0.0.1:{port}/json/new?" + urllib.parse.quote(url, safe=":/?&=%#"), method="PUT")
urllib.request.urlopen(req, timeout=10).read()
print(name)
"#;

/// `/browser close`: stop every running browser session of the agent.
const BROWSER_CLOSE_PY: &str = r#"
from strobes_pt import browser as b
n = 0
for s in b.sessions():
    if b.local_ws_url(s["name"], launch=False):
        b._purge_local(s["name"])
        n += 1
print(f"closed {n} browser session(s)" if n else "the agent's browser wasn't running")
"#;

/// What a keypress deferred to after the select block (these need `.await`
/// and/or to reassign `rx`, which can't happen while select borrows it).
enum Defer {
    Workspaces,
    Threads,
    Findings,
    Approvals,
    Files,
    OpenFiles,
    UploadFiles(Vec<std::path::PathBuf>),
    SwitchThread(String),
    BindWorkspace(String),
    Models,
    /// One on this computer, by the name it is offered under.
    LocalModel(String),
    /// `!cmd` — run a shell command locally, outside the agent.
    Bash(String),
    /// /jobs overlay.
    Jobs,
    /// /browser [args].
    Browser(String),
    /// /api [METHOD] <path> [json].
    Api(String),
    /// An argument-taking command from `commands` (name, args).
    Cmd(String, String),
}

/// Result of a `Defer::{Workspaces,Threads,Findings,Approvals}` list fetch,
/// posted back from a spawned task (see the comment at their handling below
/// for why these run in the background instead of inline `.await`s).
enum DeferResult {
    OpenOverlay(app::OverlayKind, String, Vec<app::OverlayItem>),
    /// Chain another deferred action (e.g. bind a workspace → new chat).
    Then(Defer),
    /// A `!cmd` finished: (call id, output, success).
    Bash(String, String, bool),
    Notice(String),
    /// Another model for this chat: its id and name.
    Model(i64, String),
    Error(String),
}

/// If the input is one or more existing local paths — files OR directories
/// (e.g. a file/folder dragged onto the terminal, which inserts its path) —
/// return them, so a plain run can upload instead of sending the path as a chat
/// message. Dropped folders are expanded recursively at upload time (see
/// `collect_upload_entries`). Returns None for normal text. Handles `~`, quotes
/// and backslash-escaped spaces.
fn parse_dragged_paths(input: &str) -> Option<Vec<std::path::PathBuf>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Tokenize respecting quotes and backslash escapes (how terminals quote
    // dropped paths with spaces).
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    let (mut sq, mut dq) = (false, false);
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // On Windows it is what paths are made of, and never quotes.
            '\\' if !sq && !cfg!(windows) => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            '\'' if !dq => sq = !sq,
            '"' if !sq => dq = !dq,
            c if c.is_whitespace() && !sq && !dq => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    if tokens.is_empty() {
        return None;
    }
    let mut paths = Vec::new();
    for t in tokens {
        // Only treat path-like tokens (with a separator or ~) as drops, so a
        // normal word/bare filename isn't mistaken for an upload.
        let pathy = t.contains('/') || t.contains('\\') || t.starts_with('~');
        if !pathy {
            return None;
        }
        let p = if let Some(rest) = t.strip_prefix("~/") {
            dirs::home_dir().map(|h| h.join(rest)).unwrap_or_else(|| std::path::PathBuf::from(&t))
        } else {
            std::path::PathBuf::from(&t)
        };
        // Accept existing files AND directories — a dropped folder is expanded
        // and uploaded recursively (see `collect_upload_entries`).
        if !p.is_file() && !p.is_dir() {
            return None;
        }
        paths.push(p);
    }
    Some(paths)
}

/// Load a thread's history, active-run state and title into the app, running
/// the independent round-trips concurrently. Used when switching threads.
/// A chat opened with /agent is titled after its specialist, which runs it:
/// show that agent as the main one when the chat is reopened.
fn mark_specialist_chat(threads: Option<&Vec<api::Thread>>, thread_id: &str, events: &[serde_json::Value]) {
    let Some(title) = threads.and_then(|ts| ts.iter().find(|t| t.id == thread_id)).map(|t| t.title.as_str()) else { return };
    if !title.is_empty() && events.iter().any(|e| e.get("agentName").and_then(|a| a.as_str()) == Some(title)) {
        app::mark_main_agent(title);
    }
}

async fn load_thread_data(
    client: &api::ApiClient,
    thread_id: &str,
    ws_scope: Option<&str>,
    app: &mut App,
) {
    let (events_res, threads_res, run_res, credits_res) = tokio::join!(
        client.get_all_thread_events(thread_id),
        client.list_threads(ws_scope),
        client.get_thread_history(thread_id, 1),
        client.get_credits(None, Some(thread_id)),
    );
    if let Ok(c) = credits_res {
        app.set_thread_credits(c.credits, c.tokens);
    }
    match events_res {
        Ok(events) if !events.is_empty() => {
            mark_specialist_chat(threads_res.as_ref().ok(), thread_id, &events);
            let question = pulse::open_question(&events);
            app.seed_history_events(events);
            if let Some(q) = question {
                app.on_app_event(q);
            }
        }
        _ => {
            if let Ok(hist) = client.get_thread_history(thread_id, 100).await {
                app.seed_history(hist.messages);
            }
        }
    }
    if let Ok(hist) = run_res {
        if let Some(run) = hist.active_run {
            app.note_active_run(&run.status);
        }
    }
    if let Ok(threads) = threads_res {
        if let Some(t) = threads.into_iter().find(|t| t.id == thread_id) {
            if !t.title.is_empty() {
                app.set_title(t.title);
            }
        }
    }
}

pub async fn run_chat(
    terminal: &mut ratatui::DefaultTerminal,
    tenant: &str,
    profile: config::Profile,
    thread_id: String,
    model: Option<i64>,
    reasoning: Option<String>,
    initial_msg: Option<String>,
    open_resume: bool,
) -> Result<()> {
    require_complete(&profile)?;
    // The user's MCP servers start in the background; their tools join the
    // next message once they're up (see /mcp).
    mcp::start_all();
    // The org's live model list (custom models too) for /model.
    {
        let p = profile.clone();
        tokio::spawn(async move {
            if let Ok(c) = api::ApiClient::new(p) {
                let _ = c.load_models().await;
                local_models::offer(&c).await;
            }
        });
    }

    // The chat may be on a model of this computer already.
    local_models::serve(&profile);

    let mut profile = profile;
    let client = api::ApiClient::new(profile.clone())?;
    let mut app = App::new(thread_id.clone(), profile.base_url.clone(), tenant.to_string(), profile.org_id.clone());
    pulse::set_asks(pulse::Asks::Saved);
    app.has_workspace = profile.workspace_id.is_some();
    if let Some(m) = model {
        app.set_model(Some(m));
    }

    // Fire the independent startup round-trips (history, title, slash-commands,
    // active-run, and the WebSocket connect) concurrently so the UI appears in
    // ~one round-trip instead of four-plus sequential ones.
    let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
    let mut app_tx = tx.clone(); // for background tasks (workspace sync) to post UI events
    // Workspaces/Threads/Findings/Approvals overlay opens used to `.await`
    // their list fetch directly in the render loop — freezing the whole UI
    // (no redraw, no keystroke handling, no spinner) for the round-trip.
    // That's the concrete cause of "Esc takes a bit of time": at the bottom
    // of the transcript Esc opens the Threads overlay, which was one of
    // these blocking fetches. They now run as background tasks that post
    // their result back here instead.
    let (defer_tx, mut defer_rx) = mpsc::unbounded_channel::<DeferResult>();
    let ws_scope = profile.workspace_id.clone();
    // Open the connection and prime the thread (events, threads, commands,
    // history, workspaces, credits) concurrently — under a centered animated
    // loader so entering a chat doesn't sit on a blank screen.
    let (conn, events_res, threads_res, cmds_res, run_res, ws_res, credits_res) =
        picker::with_loader(terminal, "Loading chat", async {
            tokio::join!(
                pulse::connect(&profile, &thread_id, tx, model, reasoning.clone()),
                client.get_all_thread_events(&thread_id),
                client.list_threads(ws_scope.as_deref()),
                client.list_slash_commands(),
                client.get_thread_history(&thread_id, 1),
                client.list_workspaces(),
                client.get_credits(None, Some(&thread_id)),
            )
        })
        .await;
    let mut handle = conn?;
    // Resolve the bound workspace's name for the top-right indicator.
    if let (Some(wid), Ok(wss)) = (ws_scope.as_deref(), &ws_res) {
        if let Some(w) = wss.iter().find(|w| w.id == wid) {
            app.set_workspace_name(w.name.clone());
        }
    }
    // Seed this thread's lifetime credit usage.
    if let Ok(c) = credits_res {
        app.set_thread_credits(c.credits, c.tokens);
    }

    // Apply the fetched data (in-memory, fast).
    match events_res {
        Ok(events) if !events.is_empty() => {
            mark_specialist_chat(threads_res.as_ref().ok(), &thread_id, &events);
            let question = pulse::open_question(&events);
            app.seed_history_events(events);
            if let Some(q) = question {
                app.on_app_event(q);
            }
        }
        _ => {
            if let Ok(hist) = client.get_thread_history(&thread_id, 100).await {
                app.seed_history(hist.messages);
            }
        }
    }
    if let Ok(hist) = run_res {
        if let Some(run) = hist.active_run {
            app.note_active_run(&run.status);
        }
    }
    if let Ok(threads) = threads_res {
        if let Some(t) = threads.into_iter().find(|t| t.id == thread_id) {
            if !t.title.is_empty() {
                app.set_title(t.title);
            }
        }
    }
    if let Ok(cmds) = cmds_res {
        app.set_slash_commands(cmds);
    }

    if let Some(ws) = profile.workspace_id.clone() {
        spawn_workspace_sync(profile.clone(), ws, app_tx.clone());
    }

    // Background: suggest an update if a newer release is published.
    {
        let tx = app_tx.clone();
        tokio::spawn(async move {
            if let Some(latest) = latest_release_version().await {
                if version_is_newer(&latest, env!("CARGO_PKG_VERSION")) {
                    let _ = tx.send(pulse::AppEvent::Notice(format!(
                        "⬆ update available: v{latest} (you have v{}) — run `strobes update`",
                        env!("CARGO_PKG_VERSION")
                    )));
                }
            }
        });
    }

    // Auto-send the setup prompt for a freshly-created workspace.
    if let Some(msg) = initial_msg {
        let msg = msg.trim().to_string();
        if !msg.is_empty() {
            app.echo_user(&msg);
            handle.send_user_message(&msg);
            app.running = true;
            app.status = "sending…".into();
        }
    }

    // `strobes -r`: the chat opens with the resume list on top.
    if open_resume {
        defer_tx.send(DeferResult::Then(Defer::Threads)).ok();
    }

    let mut events = EventStream::new();
    let mut viewport_h: u16 = 20;
    // When the last interrupt was (re)sent — see the RunFinished handling.
    let mut last_cancel: Option<std::time::Instant> = None;
    // Drives the working-spinner animation while a turn is running.
    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(120));

    // A frame re-wraps the whole transcript, so it is far more expensive than
    // handling an input event. Drawing once per event let a trackpad swipe
    // (hundreds of scroll events, plus a mouse-move event for every pointer
    // motion) queue up a full frame each, and keystrokes — which arrive on the
    // same stream, in order — only showed up after that backlog had drained.
    // So: draw only when something visible changed (`needs_draw`), and while
    // more terminal input is already waiting (`stashed`), handle it first and
    // draw once for the batch — but never go longer than MAX_FRAME_GAP without
    // a frame, so a long scroll still animates.
    const MAX_FRAME_GAP: std::time::Duration = std::time::Duration::from_millis(33);
    let mut needs_draw = true;
    let mut last_draw = std::time::Instant::now();
    // A terminal event already read off the stream while deciding whether to
    // draw; the select below consumes it before reading a new one.
    let mut stashed: Option<Option<std::io::Result<Event>>> = None;

    let res = loop {
        if needs_draw {
            if stashed.is_none() {
                // Non-blocking peek. Polled with this task's own waker (not
                // `now_or_never`): EventStream registers only the first waker
                // it sees after going idle, so a throwaway one would leave the
                // next keypress unnoticed until some other arm woke the loop.
                let peek = std::future::poll_fn(|cx| {
                    std::task::Poll::Ready(events.poll_next_unpin(cx))
                })
                .await;
                if let std::task::Poll::Ready(ev) = peek {
                    stashed = Some(ev);
                }
            }
            if stashed.is_none() || last_draw.elapsed() >= MAX_FRAME_GAP {
                terminal.draw(|f| {
                    viewport_h = f.area().height.saturating_sub(7).max(1);
                    app.draw(f);
                })?;
                needs_draw = false;
                last_draw = std::time::Instant::now();
            }
        }

        let mut defer: Option<Defer> = None;
        let mut quit = false;
        // Cleared by the arms that change nothing on screen.
        let mut redraw = true;

        tokio::select! {
            maybe_ev = async {
                match stashed.take() {
                    Some(ev) => ev,
                    None => events.next().await,
                }
            } => {
                match maybe_ev {
                    Some(Ok(Event::Key(k))) if k.kind == KeyEventKind::Press => {
                        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                        if app.overlay_active() {
                            // ----- overlay navigation -----
                            match k.code {
                                KeyCode::Esc => {
                                    // Esc always steps back toward the chat
                                    // (detail → list → chat); it never quits.
                                    app.overlay_esc();
                                }
                                KeyCode::Up => app.overlay_move(true),
                                KeyCode::Down => app.overlay_move(false),
                                KeyCode::PageUp => app.overlay_page(true, viewport_h),
                                KeyCode::PageDown => app.overlay_page(false, viewport_h),
                                KeyCode::Enter => {
                                    match app.overlay_enter() {
                                        Some((app::OverlayKind::Workspaces, id)) => defer = Some(Defer::BindWorkspace(id)),
                                        Some((app::OverlayKind::Threads, id)) => defer = Some(Defer::SwitchThread(id)),
                                        Some((app::OverlayKind::History, text)) => {
                                            app.close_overlay();
                                            app.set_input(&text);
                                        }
                                        Some((app::OverlayKind::Models, id)) if id.starts_with('-') => {
                                            app.close_overlay();
                                            defer = api::find_model(&id).map(|(_, name)| Defer::LocalModel(name));
                                        }
                                        Some((app::OverlayKind::Models, id)) => {
                                            let model_id = match id.parse::<i64>().ok() {
                                                Some(0) => None,
                                                n => n,
                                            };
                                            handle.set_model(model_id);
                                            app.set_model(model_id);
                                            let name = api::model_name(model_id);
                                            app.notice(&format!("⚙ model → {name}"));
                                            app.close_overlay();
                                        }
                                        _ => {}
                                    }
                                }
                                // ^C exits the app from any picker/overlay (cancels
                                // an in-flight run first if one is active).
                                KeyCode::Char('c') if ctrl => { if app.running { handle.cancel(); } else { quit = true; } }
                                // ^P toggles the model picker even while another overlay is shown.
                                KeyCode::Char('p') if ctrl => {
                                    if app.overlay_kind() == Some(app::OverlayKind::Models) {
                                        app.close_overlay();
                                    } else {
                                        defer = Some(Defer::Models);
                                    }
                                }
                                // Type-to-search in the workspace/thread/model pickers.
                                KeyCode::Backspace if app.overlay_searchable() => app.overlay_filter_pop(),
                                KeyCode::Char(c) if !ctrl && app.overlay_searchable() => app.overlay_filter_push(c),
                                // /jobs: x stops the selected command, r refreshes.
                                KeyCode::Char('x') if app.overlay_kind() == Some(app::OverlayKind::Jobs) => {
                                    if let Some(id) = app.overlay_current_action().and_then(|a| a.parse::<u32>().ok()) {
                                        if jobs::kill(id) {
                                            app.notice(&format!("stopping job #{id}"));
                                        }
                                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                                        app.open_jobs();
                                    }
                                }
                                KeyCode::Char('r') if app.overlay_kind() == Some(app::OverlayKind::Jobs) => app.open_jobs(),
                                // vim-style j/k nav only where there's no search.
                                KeyCode::Char('k') if !ctrl => app.overlay_move(true),
                                KeyCode::Char('j') if !ctrl => app.overlay_move(false),
                                _ => {}
                            }
                        } else if app.awaiting_input() && !app.pending_choices().is_empty() {
                            // ----- choice prompt -----
                            match k.code {
                                KeyCode::Up | KeyCode::Char('k') => app.pending_move(true),
                                KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => app.pending_move(false),
                                KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
                                    if let Some((id, data)) = app.submit_choice(Some(c as usize - '1' as usize)) {
                                        answer_pending(&handle, &id, data, &mut app);
                                    }
                                }
                                KeyCode::Enter => {
                                    if let Some((id, data)) = app.submit_choice(None) {
                                        answer_pending(&handle, &id, data, &mut app);
                                    }
                                }
                                // Esc on an approval answers No (the run goes on);
                                // on an agent question it stops the run.
                                KeyCode::Esc | KeyCode::Char('c') if k.code == KeyCode::Esc || ctrl => {
                                    if let Some(ap) = app.pending_approval_id() {
                                        handle.respond_approval(&ap, false);
                                        app.decline_interrupt();
                                        app.running = true;
                                    } else {
                                        app.decline_interrupt();
                                        handle.cancel();
                                    }
                                }
                                _ => {}
                            }
                        } else if app.awaiting_input() {
                            match k.code {
                                // Esc declines (stops the run) — never quits the app.
                                KeyCode::Esc => { app.input_clear(); app.decline_interrupt(); handle.cancel(); }
                                KeyCode::Char(c) if !ctrl => app.input_insert_char(c),
                                // Word delete — see the matching arms in normal chat.
                                KeyCode::Backspace if k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {
                                    app.input_backspace_word();
                                }
                                KeyCode::Char('h') if ctrl => app.input_backspace_word(),
                                KeyCode::Backspace => app.input_backspace(),
                                KeyCode::Left => app.input_left(),
                                KeyCode::Right => app.input_right(),
                                KeyCode::Home => app.input_home(),
                                KeyCode::End => app.input_end(),
                                KeyCode::Enter => {
                                    let raw = app.input.clone();
                                    app.input_clear();
                                    if let Some((id, data)) = app.submit_interrupt_value(raw.trim()) {
                                        answer_pending(&handle, &id, data, &mut app);
                                    }
                                }
                                _ => {}
                            }
                        } else if !app.slash_open()
                            && matches!(k.code, KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::Enter | KeyCode::Esc)
                            && !ctrl
                            && app.mention_open()
                        {
                            // ----- @ file mention menu -----
                            match k.code {
                                KeyCode::Up => app.mention_move(true),
                                KeyCode::Down => app.mention_move(false),
                                KeyCode::Tab | KeyCode::Enter => app.mention_complete(),
                                KeyCode::Esc => app.input_insert_char(' '),
                                _ => {}
                            }
                        } else if app.slash_open()
                            && matches!(k.code, KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::Enter | KeyCode::Esc)
                            && !ctrl
                        {
                            // ----- slash-command autocomplete popup -----
                            match k.code {
                                KeyCode::Up => app.slash_move(true),
                                KeyCode::Down => app.slash_move(false),
                                KeyCode::Esc => app.input_clear(),
                                KeyCode::Tab => app.slash_complete(),
                                KeyCode::Enter => {
                                    // Enter runs a built-in right away (like
                                    // picking from a menu); skills complete
                                    // so their arguments can be typed.
                                    app.slash_complete();
                                    let name = app.input.trim().trim_start_matches('/').to_string();
                                    if let Some(cmd) = app::builtin_command(&name) {
                                        app.input_clear();
                                        run_builtin(cmd, &mut app, &mut handle, &mut defer, &mut quit);
                                    }
                                }
                                _ => {}
                            }
                        } else if app.show_help && matches!(k.code, KeyCode::Esc | KeyCode::Char('?')) {
                            app.show_help = false;
                        } else {
                            // ----- normal chat -----
                            // Any other key dismisses the shortcuts panel and
                            // still does its normal job.
                            app.show_help = false;
                            match k.code {
                                // Esc: if scrolled up, snap back to the live
                                // bottom first; otherwise step back into
                                // navigation (threads → workspaces). ^C quits.
                                // Esc: interrupt a running turn; else snap back
                                // to the bottom if scrolled; else (twice) clear
                                // the prompt.
                                KeyCode::Esc if !app.running && jobs::foreground_running() > 0 => {
                                    let n = jobs::kill_foreground();
                                    app.notice(&format!("stopped {n} running command{}", if n == 1 { "" } else { "s" }));
                                }
                                KeyCode::Esc => {
                                    if app.running {
                                        handle.cancel();
                                        app.cancel_requested = true;
                                        jobs::kill_foreground();
                                        app.status = "interrupting…".into();
                                    } else if app.is_pinned() {
                                        app.jump_to_bottom();
                                    } else if !app.input.is_empty() {
                                        if app.take_armed(app::Armed::ClearInput) {
                                            app.input_clear();
                                        } else {
                                            app.arm(app::Armed::ClearInput);
                                        }
                                    }
                                }
                                // Ctrl-C: interrupt, else clear the prompt,
                                // else press twice to quit. Ctrl-D quits on an
                                // empty prompt.
                                KeyCode::Char('c') if ctrl => {
                                    if app.running {
                                        handle.cancel();
                                        app.cancel_requested = true;
                                        jobs::kill_foreground();
                                        app.status = "interrupting…".into();
                                    } else if !app.input.is_empty() {
                                        app.input_clear();
                                        app.disarm();
                                    } else if app.take_armed(app::Armed::Quit) {
                                        quit = true;
                                    } else {
                                        app.arm(app::Armed::Quit);
                                    }
                                }
                                KeyCode::Char('d') if ctrl && app.input.is_empty() => quit = true,
                                // Ctrl-B: move the running local command to the background.
                                KeyCode::Char('b') if ctrl => match jobs::detach_latest() {
                                    Some(id) => app.notice(&format!("moved to the background as job #{id} — the agent carries on · /jobs to check on it")),
                                    None => app.notice("no local command is running — ctrl+b backgrounds one while it runs"),
                                },
                                KeyCode::Char('?') if app.input.is_empty() => app.show_help = true,
                                KeyCode::Char('t') if ctrl => app.show_thinking = !app.show_thinking,
                                // Ctrl-R searches history (as in Claude Code / shells);
                                // the raw-markdown toggle moved to /markdown.
                                KeyCode::Char('r') if ctrl => app.open_history_search(),
                                KeyCode::Char('s') if ctrl => {
                                    app.select_mode = !app.select_mode;
                                    if app.select_mode { disable_mouse(); } else { enable_mouse(); }
                                }
                                KeyCode::Char('w') if ctrl => defer = Some(Defer::Workspaces),
                                KeyCode::Char('o') if ctrl => app.show_full_code = !app.show_full_code,
                                KeyCode::Char('p') if ctrl => defer = Some(Defer::Models),
                                KeyCode::Char('f') if ctrl => defer = Some(Defer::Findings),
                                KeyCode::Char('a') if ctrl => defer = Some(Defer::Approvals),
                                KeyCode::Char('l') if ctrl => defer = Some(Defer::Files),
                                KeyCode::Char('e') if ctrl => defer = Some(Defer::OpenFiles),
                                KeyCode::Char('y') if ctrl => {
                                    let text = app.transcript_plaintext();
                                    match copy_to_clipboard(&text) {
                                        Ok(_) => app.notice("copied transcript to clipboard"),
                                        Err(e) => app.on_app_event(pulse::AppEvent::Error(format!("copy failed: {e}"))),
                                    }
                                }
                                // Newline: Shift/Alt+Enter (needs kitty protocol)
                                // or Ctrl+J (works on every terminal). Plain
                                // Enter sends.
                                KeyCode::Char('j') if ctrl => app.input_newline(),
                                KeyCode::Enter if k.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) => {
                                    app.input_newline();
                                }
                                // `\` then Enter: newline (works on every terminal).
                                KeyCode::Enter if app.input_backslash_newline() => {}
                                KeyCode::Enter => {
                                    let text = app.input.trim().to_string();
                                    let builtin = text
                                        .strip_prefix('/')
                                        .filter(|t| !t.contains(' '))
                                        .and_then(app::builtin_command);
                                    // `/model <name>` switches without the picker.
                                    let model_arg = text
                                        .strip_prefix("/model ")
                                        .map(str::trim)
                                        .filter(|a| !a.is_empty())
                                        .map(str::to_lowercase);
                                    let browser_arg = text.strip_prefix("/browser ").map(|a| a.trim().to_string());
                                    let api_arg = text.strip_prefix("/api ").map(|a| a.trim().to_string());
                                    // `/name args` for the commands in `commands`.
                                    let cmd_arg = text.strip_prefix('/').and_then(|t| {
                                        let (n, a) = t.split_once(char::is_whitespace)?;
                                        commands::is_command(n).then(|| (n.to_string(), a.trim().to_string()))
                                    });
                                    // `# note` → remember it for this workspace.
                                    let memo = text.strip_prefix('#').filter(|m| !m.starts_with('#') && !m.trim().is_empty()).map(|m| m.trim().to_string());
                                    if let Some(m) = memo {
                                        app.input_clear();
                                        defer = Some(Defer::Cmd("memory".into(), format!("add {m}")));
                                    } else if let Some((n, a)) = cmd_arg {
                                        if !commands::is_secret(&n) {
                                            app.remember_prompt(&text);
                                        }
                                        app.input_clear();
                                        defer = Some(Defer::Cmd(n, a));
                                    } else if let Some(a) = api_arg {
                                        app.remember_prompt(&text);
                                        app.input_clear();
                                        defer = Some(Defer::Api(a));
                                    } else if let Some(a) = browser_arg {
                                        app.input_clear();
                                        defer = Some(Defer::Browser(a));
                                    } else if let Some(q) = model_arg {
                                        app.input_clear();
                                        match api::find_model(&q) {
                                            Some((id, name)) if id < 0 => defer = Some(Defer::LocalModel(name)),
                                            Some((id, name)) => {
                                                let m = if id == 0 { None } else { Some(id) };
                                                handle.set_model(m);
                                                app.set_model(m);
                                                app.notice(&format!("model → {name}"));
                                            }
                                            None => app.notice(&format!("no model matches “{q}” — /model lists them")),
                                        }
                                    } else if let Some(cmd) = builtin {
                                        app.input_clear();
                                        run_builtin(cmd, &mut app, &mut handle, &mut defer, &mut quit);
                                    } else if let Some(cmd) = text.strip_prefix('!').map(str::trim).filter(|c| !c.is_empty()) {
                                        app.remember_prompt(&text);
                                        app.input_clear();
                                        defer = Some(Defer::Bash(cmd.to_string()));
                                    } else if !text.is_empty() {
                                        // History keeps the full text: paste bodies
                                        // don't outlive this prompt.
                                        app.remember_prompt(&app.expand_pastes(&text));
                                        // Dragged local file path(s) + a bound
                                        // workspace → upload instead of sending.
                                        match parse_dragged_paths(&text) {
                                            Some(paths) if app.has_workspace => {
                                                defer = Some(Defer::UploadFiles(paths));
                                                app.input_clear();
                                            }
                                            _ => {
                                                // Show the compact form, send the full text.
                                                let full = app.expand_pastes(&text);
                                                app.echo_user(&text);
                                                handle.send_user_message(&full);
                                                app.input_clear();
                                                app.running = true;
                                                app.status = "sending…".into();
                                            }
                                        }
                                    }
                                }
                                // Word delete. Ctrl+Backspace reaches us in one
                                // of three forms depending on the terminal: a
                                // modified Backspace, ^H (0x08, which crossterm
                                // reports as Ctrl+H), or — on terminals that
                                // send plain DEL for it — not at all, which is
                                // why Alt/Option+Backspace is accepted too.
                                KeyCode::Backspace if k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {
                                    app.input_backspace_word();
                                }
                                KeyCode::Char('h') if ctrl => app.input_backspace_word(),
                                KeyCode::Backspace => app.input_backspace(),
                                KeyCode::Delete => app.input_delete(),
                                KeyCode::Left => app.input_left(),
                                KeyCode::Right => app.input_right(),
                                KeyCode::Home => app.input_home(),
                                KeyCode::End => app.input_end(),
                                KeyCode::PageUp => app.page(true, viewport_h),
                                KeyCode::PageDown => app.page(false, viewport_h),
                                // Up/Down move the cursor within a multiline
                                // message; at the top/bottom edge they scroll the
                                // transcript instead.
                                // ↑/↓: move within a multiline prompt; on an
                                // empty (or recalled) prompt, walk sent prompts;
                                // otherwise scroll the transcript.
                                KeyCode::Up => {
                                    if !app.input_up() && !app.history_prev() { app.scroll_line(true); }
                                }
                                KeyCode::Down => {
                                    if !app.input_down() && !app.history_next() { app.scroll_line(false); }
                                }
                                KeyCode::Char(c) if !ctrl => { app.end_history_browse(); app.input_insert_char(c) }
                                _ => {}
                            }
                            if !matches!(k.code, KeyCode::Esc | KeyCode::Char('c')) {
                                app.disarm();
                            }
                        }
                    }
                    Some(Ok(Event::Mouse(m))) => match m.kind {
                        MouseEventKind::ScrollUp => if app.overlay_active() { app.overlay_move(true) } else { app.scroll_lines(true, 3) },
                        MouseEventKind::ScrollDown => if app.overlay_active() { app.overlay_move(false) } else { app.scroll_lines(false, 3) },
                        // Mouse capture reports every pointer motion, click
                        // and drag; none of them change anything here.
                        _ => redraw = false,
                    },
                    // A file/folder dragged onto the terminal arrives here as a
                    // bracketed paste. If it's existing path(s) and a workspace
                    // is bound, start the upload IMMEDIATELY (no Enter) — the
                    // defer handler reports "uploading N file(s)" + progress.
                    // Anything else is a normal paste: drop it into the input.
                    Some(Ok(Event::Paste(data))) => {
                        match parse_dragged_paths(&data) {
                            Some(paths) if app.has_workspace => {
                                defer = Some(Defer::UploadFiles(paths));
                            }
                            Some(_) => {
                                // Looks like a dropped path but nothing to upload
                                // into — show it and tell the user what to do.
                                app.input_insert_str(data.trim());
                                app.notice("bind a workspace first, then drop files or folders to upload");
                            }
                            None => app.input_paste(&data),
                        }
                    }
                    // A transient parse error (e.g. a stray escape byte) must NOT
                    // kill the session — just ignore it. Only a closed stream quits.
                    Some(Err(_)) => {}
                    None => quit = true,
                    _ => {}
                }
            }
            maybe_app = rx.recv() => {
                match maybe_app {
                    Some(ev) => {
                        let finished = matches!(ev, pulse::AppEvent::RunFinished(_));
                        match &ev {
                            pulse::AppEvent::Interrupt { title, .. } => notify_needs_you(&format!("question: {title}")),
                            pulse::AppEvent::ApprovalRequest { .. } => notify_needs_you("approval needed"),
                            _ => {}
                        }
                        // An interrupt pressed before a worker picked the run up
                        // is dropped server-side ("created" ≠ "started"). Keep
                        // re-sending it — at most once a second — on the run's
                        // events until it actually finishes.
                        if app.cancel_requested && !finished
                            && last_cancel.map(|t| t.elapsed() >= std::time::Duration::from_secs(1)).unwrap_or(true)
                        {
                            handle.cancel();
                            last_cancel = Some(std::time::Instant::now());
                        }
                        if finished {
                            app.cancel_requested = false;
                            last_cancel = None;
                        }
                        app.on_app_event(ev);
                        // Notify the (possibly away) user that the reply is ready.
                        if finished {
                            if let Some(secs) = app.last_run_secs() {
                                notify_response_done(secs);
                            }
                        }
                    }
                    None => quit = true,
                }
            }
            maybe_defer = defer_rx.recv() => {
                app.clear_busy();
                app.clear_loading();
                match maybe_defer {
                    Some(DeferResult::OpenOverlay(kind, title, items)) => app.open_overlay(kind, title, items),
                    Some(DeferResult::Notice(s)) => app.notice(&s),
                    Some(DeferResult::Model(id, name)) => {
                        handle.set_model(Some(id));
                        app.set_model(Some(id));
                        app.notice(&format!("model → {name}"));
                    }
                    Some(DeferResult::Bash(id, out, ok)) => app.bash_done(&id, out, ok),
                    Some(DeferResult::Then(d)) => defer = Some(d),
                    Some(DeferResult::Error(e)) => app.on_app_event(pulse::AppEvent::Error(e)),
                    None => {}
                }
            }
            _ = ticker.tick() => {
                // Advance the spinner while running OR waiting on a
                // non-agent request (busy) — idle otherwise, since
                // ratatui's diff means an idle redraw writes nothing.
                if app.running || app.is_busy() || app.is_loading() {
                    app.tick();
                } else {
                    redraw = false;
                }
            }
        }
        needs_draw |= redraw;

        if quit {
            jobs::end_chat();
            break Ok(());
        }

        // Instant feedback the moment a nav key is pressed — cleared once the
        // corresponding result arrives (background ones: in the defer_rx
        // handler above; synchronous ones: at the end of their match arm
        // below). Without this, a genuinely slow-but-working request looked
        // identical to a frozen app — nothing changed on screen until it
        // either finished or (before the timeout fixes above) never did.
        match &defer {
            // These fetches get the centered preloader overlay (on top of the
            // chat UI), not the bottom status-bar spinner.
            Some(Defer::Workspaces) => app.set_loading("Loading workspaces"),
            Some(Defer::Threads) => app.set_loading("Loading threads"),
            Some(Defer::Findings) => app.set_loading("Loading findings"),
            Some(Defer::Approvals) => app.set_loading("Loading approvals"),
            Some(Defer::SwitchThread(_)) => app.set_loading("Switching thread"),
            Some(Defer::BindWorkspace(_)) => app.set_loading("Binding workspace"),
            // Upload keeps the bottom status-bar progress ("uploading N/M …").
            Some(Defer::UploadFiles(_)) => app.set_busy("uploading…"),
            _ => {}
        }

        // Deferred (awaiting / reconnecting) actions happen here, after the
        // select block has released its borrow on `rx`.
        match defer {
            // Workspaces/Threads/Findings/Approvals: spawned so the list
            // fetch's round-trip can't freeze the render loop (see the
            // comment where `defer_tx` is created).
            Some(Defer::Workspaces) => {
                let profile = profile.clone();
                let dtx = defer_tx.clone();
                tokio::spawn(async move {
                    dtx.send(fetch_workspaces_overlay(&profile).await).ok();
                });
            }
            Some(Defer::Threads) => {
                let profile = profile.clone();
                let thread_id = thread_id.clone();
                let dtx = defer_tx.clone();
                tokio::spawn(async move {
                    let in_ws = profile.workspace_id.is_some();
                    let client = match api::ApiClient::new(profile.clone()) {
                        Ok(c) => c,
                        Err(e) => { dtx.send(DeferResult::Error(e.to_string())).ok(); return; }
                    };
                    let result = match client.list_threads(profile.workspace_id.as_deref()).await {
                        Ok(ts) => {
                            let title = if in_ws { "Resume a chat in this workspace" } else { "Resume a chat" };
                            DeferResult::OpenOverlay(app::OverlayKind::Threads, title.into(), thread_items(ts, &thread_id, in_ws))
                        }
                        Err(e) => DeferResult::Error(e.to_string()),
                    };
                    dtx.send(result).ok();
                });
            }
            Some(Defer::Findings) => {
                let profile = profile.clone();
                let dtx = defer_tx.clone();
                tokio::spawn(async move {
                    match profile.workspace_id.clone() {
                        Some(ws) => {
                            let client = match api::ApiClient::new(profile.clone()) {
                                Ok(c) => c,
                                Err(e) => { dtx.send(DeferResult::Error(e.to_string())).ok(); return; }
                            };
                            let result = match client.list_workspace_findings(&ws).await {
                                Ok(fs) => DeferResult::OpenOverlay(app::OverlayKind::Findings, "Findings".into(), finding_items(fs)),
                                Err(e) => DeferResult::Error(e.to_string()),
                            };
                            dtx.send(result).ok();
                        }
                        None => {
                            dtx.send(DeferResult::Notice("pick a workspace, then press ^F for its findings".into())).ok();
                            dtx.send(fetch_workspaces_overlay(&profile).await).ok();
                        }
                    }
                });
            }
            Some(Defer::Approvals) => {
                let profile = profile.clone();
                let dtx = defer_tx.clone();
                tokio::spawn(async move {
                    match profile.workspace_id.clone() {
                        Some(ws) => {
                            let client = match api::ApiClient::new(profile.clone()) {
                                Ok(c) => c,
                                Err(e) => { dtx.send(DeferResult::Error(e.to_string())).ok(); return; }
                            };
                            let result = match client.list_workspace_approvals(&ws).await {
                                Ok(aps) => DeferResult::OpenOverlay(app::OverlayKind::Approvals, "Approvals".into(), approval_items(aps)),
                                Err(e) => DeferResult::Error(e.to_string()),
                            };
                            dtx.send(result).ok();
                        }
                        None => {
                            dtx.send(DeferResult::Notice("pick a workspace, then press ^A for its approvals".into())).ok();
                            dtx.send(fetch_workspaces_overlay(&profile).await).ok();
                        }
                    }
                });
            }
            Some(Defer::Files) => {
                let dir = local::sandbox_dir();
                let items = file_items(&dir);
                if items.is_empty() {
                    app.notice(&format!(
                        "no local workspace files yet ({}) — bind a workspace to sync",
                        dir.display()
                    ));
                } else {
                    let title = format!("Files — {} ({} items)", dir.display(), items.len());
                    app.open_overlay(app::OverlayKind::Files, title, items);
                }
            }
            Some(Defer::Models) => {
                let models: Vec<(i64, String)> = api::models();
                let current = app.current_model();
                let items: Vec<app::OverlayItem> = models
                    .into_iter()
                    .map(|(id, name)| {
                        let mark = if Some(id) == current || (current.is_none() && id == 0) {
                            " ●"
                        } else {
                            ""
                        };
                        let label = format!("{name}{mark}");
                        let detail = vec![
                            name.clone(),
                            format!("model id: {id}"),
                            String::new(),
                            "Press Enter to use this model for the current chat.".into(),
                            "Takes effect on the next message you send.".into(),
                        ];
                        app::OverlayItem { label, detail, action: Some(id.to_string()) }
                    })
                    .collect();
                app.open_overlay(app::OverlayKind::Models, "Select AI model  (^P toggle)".into(), items);
            }
            Some(Defer::LocalModel(name)) => {
                let (dtx, p) = (defer_tx.clone(), profile.clone());
                app.set_busy("getting the model ready…");
                tokio::spawn(async move {
                    let _ = dtx.send(match local_models::pick_offered(&p, &name).await {
                        Ok(id) => DeferResult::Model(id, name),
                        Err(e) => DeferResult::Error(format!("{e:#}")),
                    });
                });
            }
            Some(Defer::Jobs) => app.open_jobs(),
            Some(Defer::Cmd(name, args)) => {
                let dtx = defer_tx.clone();
                let ctx = commands::Ctx { profile: profile.clone(), thread_id: app.thread_id.clone(), model: app.current_model() };
                app.set_busy(&format!("/{name}…"));
                tokio::spawn(async move {
                    let r = commands::run(&name, &args, &ctx).await;
                    match r {
                        Ok(commands::Outcome::Text(t)) => { dtx.send(DeferResult::Notice(t)).ok(); }
                        Ok(commands::Outcome::SwitchThread(id, note)) => {
                            dtx.send(DeferResult::Then(Defer::SwitchThread(id))).ok();
                            dtx.send(DeferResult::Notice(note)).ok();
                        }
                        Err(e) => { dtx.send(DeferResult::Error(e)).ok(); }
                    }
                });
            }
            Some(Defer::Api(args)) => {
                let dtx = defer_tx.clone();
                let profile = profile.clone();
                app.set_busy("api…");
                tokio::spawn(async move {
                    // [METHOD] <path> [json…]
                    let mut parts = args.splitn(2, char::is_whitespace);
                    let first = parts.next().unwrap_or("").to_string();
                    let (method, rest) = if ["GET", "POST", "PUT", "PATCH", "DELETE"].contains(&first.to_uppercase().as_str()) {
                        (first.to_uppercase(), parts.next().unwrap_or("").trim().to_string())
                    } else {
                        ("GET".to_string(), args.trim().to_string())
                    };
                    let mut it = rest.splitn(2, char::is_whitespace);
                    let path = it.next().unwrap_or("").to_string();
                    let body = it.next().map(str::trim).filter(|b| !b.is_empty());
                    let result: Result<String, String> = async {
                        let client = api::ApiClient::new(profile).map_err(|e| e.to_string())?;
                        let url = client.resolve_api_path(&path).map_err(|e| e.to_string())?;
                        let body = match body {
                            Some(b) => Some(serde_json::from_str::<serde_json::Value>(b).map_err(|e| format!("body is not JSON: {e}"))?),
                            None => None,
                        };
                        let method = if body.is_some() && method == "GET" { "POST".to_string() } else { method };
                        let (status, text) = client.raw(&method, &url, body).await.map_err(|e| e.to_string())?;
                        let pretty = serde_json::from_str::<serde_json::Value>(&text)
                            .ok()
                            .and_then(|v| serde_json::to_string_pretty(&v).ok())
                            .unwrap_or_else(|| if text.trim_start().starts_with('<') { "(HTML page)".into() } else { text.clone() });
                        let lines: Vec<&str> = pretty.lines().collect();
                        let shown = lines.iter().take(40).cloned().collect::<Vec<_>>().join("\n");
                        let more = if lines.len() > 40 { format!("\n… +{} lines (strobes api {path} for all)", lines.len() - 40) } else { String::new() };
                        if (200..300).contains(&status) {
                            Ok(format!("{method} {path} → {status}\n{shown}{more}"))
                        } else {
                            Err(format!("{method} {path} → HTTP {status}: {}", pretty.lines().next().unwrap_or("")))
                        }
                    }
                    .await;
                    dtx.send(match result {
                        Ok(m) => DeferResult::Notice(m),
                        Err(e) => DeferResult::Error(e),
                    }).ok();
                });
            }
            Some(Defer::Browser(args)) => {
                let dtx = defer_tx.clone();
                app.set_busy("browser…");
                // The agent's browser is strobes_pt's local Chrome (it reuses a
                // live one via its profile), so drive it with the same local
                // runner, HOME and workspace mirror the agent's code uses.
                let mut base = serde_json::json!({ "language": "python", "_thread_id": app.thread_id.clone() });
                if let Some(ws) = &profile.workspace_id {
                    base["_workspace_id"] = serde_json::json!(ws);
                }
                tokio::spawn(async move {
                    let mut it = args.split_whitespace();
                    let sub = it.next().unwrap_or("").to_lowercase();
                    let rest: String = it.collect::<Vec<_>>().join(" ");
                    let py = |code: String| {
                        let mut input = base.clone();
                        input["code"] = serde_json::json!(code);
                        input
                    };
                    let run = |input: serde_json::Value| async move {
                        let r = local::run_tool("execute_code", &input).await;
                        match r.error {
                            Some(e) => Err(e),
                            None if r.exit_code.unwrap_or(0) != 0 => Err(r.output.lines().last().unwrap_or("browser command failed").to_string()),
                            None => Ok(r.output),
                        }
                    };
                    let msg: Result<String, String> = match sub.as_str() {
                        "" | "status" => {
                            let out = run(py(BROWSER_STATUS_PY.to_string())).await;
                            let mode = if std::env::var("STROBES_BROWSER_HEADLESS").as_deref() == Ok("1") { "headless" } else { "visible window" };
                            out.map(|o| format!(
                                "browser ({mode}): {}\n/browser open <url> — sign in to a target there; the agent continues in that session\n/browser show · hide · close · attach <port> (drive your own Chrome for browser_* tools)",
                                o.trim()
                            ))
                        }
                        "open" | "login" if !rest.is_empty() => {
                            let url = if rest.contains("://") { rest.clone() } else { format!("https://{rest}") };
                            std::env::remove_var("STROBES_BROWSER_HEADLESS");
                            run(py(BROWSER_OPEN_PY.replace("__URL__", &serde_json::to_string(&url).unwrap()))).await
                                .map(|name| format!(
                                    "opened {url} in the agent's browser (session \"{}\") — sign in there, then tell the agent to continue in that session",
                                    name.trim()
                                ))
                        }
                        "show" | "headed" => {
                            std::env::remove_var("STROBES_BROWSER_HEADLESS");
                            browser::set_headless(false).await;
                            Ok("the agent's browser opens as a visible window (from its next launch; /browser close restarts it)".into())
                        }
                        "hide" | "headless" => {
                            std::env::set_var("STROBES_BROWSER_HEADLESS", "1");
                            browser::set_headless(true).await;
                            Ok("the agent's browser runs headless (from its next launch; /browser close restarts it)".into())
                        }
                        "close" => {
                            let n = browser::close_all().await;
                            run(py(BROWSER_CLOSE_PY.to_string())).await.map(|o| format!("{}{}", o.trim(), if n > 0 { format!(" (+{n} tool browser)") } else { String::new() }))
                        }
                        "attach" => {
                            let ep = if rest.is_empty() { "9222".to_string() } else { rest.clone() };
                            browser::attach(&ep).await
                                .map(|b| format!("attached: browser_* tools now drive your {b} (/browser detach to stop)"))
                                .map_err(|e| e.to_string())
                        }
                        "detach" => {
                            browser::detach().await;
                            Ok("detached — browser_* tools use the agent's own browser again".into())
                        }
                        other => Err(format!("unknown /browser {other} — try /browser for options")),
                    };
                    dtx.send(match msg {
                        Ok(m) => DeferResult::Notice(m),
                        Err(e) => DeferResult::Error(e),
                    }).ok();
                });
            }
            Some(Defer::Bash(cmd)) => {
                let id = app.bash_started(&cmd);
                let dtx = defer_tx.clone();
                let mut input = serde_json::json!({ "command": cmd, "_thread_id": app.thread_id.clone() });
                let ws = profile.workspace_id.clone();
                if let Some(ws) = &ws {
                    input["_workspace_id"] = serde_json::json!(ws);
                }
                let ctx = jobs::RunCtx {
                    thread_id: String::new(),
                    turn: 0,
                    call_id: id.clone(),
                    label: cmd.lines().next().unwrap_or("").to_string(),
                    sink: pulse::job_sink(app_tx.clone()),
                    plain: false,
                    timeout: None,
                };
                tokio::spawn(async move {
                    // Same workspace mirror sync as the agent's own commands.
                    let mut notes: Vec<String> = Vec::new();
                    let sandbox = local::sandbox_dir_for(input.get("_thread_id").and_then(|v| v.as_str()));
                    if let Some(ws) = ws.as_deref() {
                        notes.extend(wsync::before(ws, &sandbox, input["command"].as_str().unwrap_or(""), "!").await);
                    }
                    let r = local::run_tool_ctx("execute_command", &input, Some(ctx)).await;
                    if let Some(ws) = ws.as_deref() {
                        notes.extend(wsync::after(ws, &sandbox, "!").await);
                    }
                    let ok = r.error.is_none() && matches!(r.exit_code, Some(0) | None);
                    let mut out = r.output;
                    if let Some(e) = r.error {
                        out = if out.trim().is_empty() { e } else { format!("{out}\n{e}") };
                    } else if let Some(code) = r.exit_code.filter(|c| *c != 0) {
                        out.push_str(&format!("\n(exit {code})"));
                    }
                    for note in notes {
                        out.push_str(&format!("\n{note}"));
                    }
                    dtx.send(DeferResult::Bash(id, out, ok)).ok();
                });
            }
            Some(Defer::OpenFiles) => {
                let dir = local::sandbox_dir();
                match open_in_file_manager(&dir) {
                    Ok(_) => app.notice(&format!("opened {} in your file manager", dir.display())),
                    Err(e) => app.on_app_event(pulse::AppEvent::Error(format!("open failed: {e}"))),
                }
            }
            Some(Defer::UploadFiles(paths)) => {
                match profile.workspace_id.clone() {
                    None => {
                        app.clear_busy();
                        app.notice("bind a workspace first, then drop files or folders to upload");
                    }
                    // Expand files/folders into concrete upload entries, then run
                    // the (possibly large) upload OFF the render loop so the UI
                    // stays live and shows per-file progress in the status bar.
                    Some(ws) => match collect_upload_entries(&paths) {
                        Err(e) => {
                            app.clear_busy();
                            app.on_app_event(pulse::AppEvent::Error(e.to_string()));
                        }
                        Ok(entries) if entries.is_empty() => {
                            app.clear_busy();
                            app.notice("nothing to upload (empty folder, or every file was ignored)");
                        }
                        Ok(entries) => {
                            let total = entries.len();
                            let total_bytes: u64 = entries
                                .iter()
                                .map(|(p, _)| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
                                .sum();
                            app.notice(&format!(
                                "⬆ uploading {total} file{} · {}…",
                                if total == 1 { "" } else { "s" },
                                fmt_bytes(total_bytes)
                            ));
                            app.set_busy(format!("uploading 0/{total} · 0%…"));
                            let profile = profile.clone();
                            let tx = app_tx.clone();
                            tokio::spawn(async move {
                                upload_entries_task(profile, ws, entries, tx).await;
                            });
                        }
                    },
                }
            }
            Some(Defer::BindWorkspace(sel)) if sel == "__new_ws__" => {
                // Create a workspace: ask for a name + optional setup prompt,
                // then jump into its setup chat (sending the prompt). Clear
                // the generic "binding workspace…" busy message set above —
                // the prompt dialogs below are their own interactive step,
                // not a network wait.
                app.clear_busy();
                app.clear_loading();
                let auth = auth_line(&profile, tenant);
                let name = match picker::prompt_text(terminal, "New workspace — name", "", &auth).await {
                    Ok(Some(n)) => {
                        let n = n.trim().to_string();
                        if n.is_empty() { "CLI Workspace".to_string() } else { n }
                    }
                    _ => {
                        app.close_overlay();
                        String::new()
                    }
                };
                if !name.is_empty() {
                    let prompt = picker::prompt_text(
                        terminal,
                        "Setup prompt — what should this workspace do? (optional)",
                        "",
                        &auth,
                    )
                    .await
                    .ok()
                    .flatten()
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty());

                    match client.create_workspace(&name).await {
                        Ok((new_id, setup)) => {
                            profile.workspace_id = Some(new_id.clone());
                            handle.set_workspace(Some(new_id.clone()));
                            app.has_workspace = true;
                            app.set_workspace_name(name.clone());
                            {
                                let _ = Config::update(|c| c.record_workspace_open(&new_id));
                            }
                            spawn_workspace_sync(profile.clone(), new_id.clone(), app_tx.clone());
                            app.notice(&format!("✔ created workspace {name} — opening setup chat…"));
                            match setup {
                                Some(setup_tid) => {
                                    // Switch the live connection to the setup thread.
                                    let (ntx, nrx) = mpsc::unbounded_channel::<pulse::AppEvent>();
                                    let nclone = ntx.clone();
                                    match pulse::connect(&profile, &setup_tid, ntx, model, reasoning.clone()).await {
                                        Ok(nh) => {
                                            handle = nh;
                                            rx = nrx;
                                            app_tx = nclone;
                                            app.reset_for_thread(setup_tid.clone());
                                            load_thread_data(&client, &setup_tid, profile.workspace_id.as_deref(), &mut app).await;
                                            app.set_workspace_name(name.clone());
                                            if let Some(p) = &prompt {
                                                app.echo_user(p);
                                                handle.send_user_message(p);
                                                app.running = true;
                                                app.status = "sending…".into();
                                            }
                                        }
                                        Err(e) => app.on_app_event(pulse::AppEvent::Error(format!("open setup chat failed: {e}"))),
                                    }
                                }
                                None => app.close_overlay(),
                            }
                        }
                        Err(e) => app.on_app_event(pulse::AppEvent::Error(format!("create workspace failed: {e}"))),
                    }
                }
            }
            Some(Defer::BindWorkspace(id)) => {
                // Paint the centered loader once before the blocking binds/fetches
                // below (they .await inline, so there's no redraw until they return).
                let _ = terminal.draw(|f| app.draw(f));
                profile.workspace_id = Some(id.clone());
                handle.set_workspace(Some(id.clone()));
                app.has_workspace = true;
                // Count this open locally for "recent" ranking next time.
                {
                    let _ = Config::update(|c| c.record_workspace_open(&id));
                }
                if let Ok(wss) = client.list_workspaces().await {
                    if let Some(w) = wss.iter().find(|w| w.id == id) {
                        app.set_workspace_name(w.name.clone());
                    }
                }
                let ws_label = app.workspace_label().unwrap_or_else(|| id[..8.min(id.len())].to_string());
                app.notice(&format!("✔ switched to workspace {ws_label}"));
                // Sync the workspace files locally IN THE BACKGROUND so the
                // agent's local tools see the real files without freezing the UI.
                spawn_workspace_sync(profile.clone(), id.clone(), app_tx.clone());
                // Straight into a fresh chat there (threads are created under
                // a workspace; /resume lists its older chats).
                app.clear_busy();
                app.clear_loading();
                app.close_overlay();
                defer_tx.send(DeferResult::Then(Defer::SwitchThread("__new__".into()))).ok();
            }
            Some(Defer::SwitchThread(sel)) => {
                // Paint the centered loader once before the blocking reconnect +
                // thread-data reload below (all .await inline, no redraw until done).
                let _ = terminal.draw(|f| app.draw(f));
                // "__new__" means create a fresh thread (in the bound workspace).
                let target = if sel == "__new__" {
                    match client.create_thread("CLI session", profile.workspace_id.as_deref(), None).await {
                        Ok(id) => Some(id),
                        Err(e) => {
                            app.on_app_event(pulse::AppEvent::Error(format!("new chat failed: {e}")));
                            None
                        }
                    }
                } else {
                    Some(sel)
                };
                if let Some(new_thread) = target {
                    let (ntx, nrx) = mpsc::unbounded_channel::<pulse::AppEvent>();
                    let nclone = ntx.clone();
                    match pulse::connect(&profile, &new_thread, ntx, model, reasoning.clone()).await {
                        Ok(nh) => {
                            handle = nh;
                            rx = nrx;
                            app_tx = nclone;
                            app.reset_for_thread(new_thread.clone());
                            load_thread_data(&client, &new_thread, profile.workspace_id.as_deref(), &mut app).await;
                            // Remember it so `strobes -c` reopens this chat.
                            {
                                let _ = Config::update(|c| {
                                    let p = c.profile_mut(tenant);
                                    p.thread_id = Some(new_thread.clone());
                                    p.workspace_id = profile.workspace_id.clone();
                                });
                            }
                        }
                        Err(e) => app.on_app_event(pulse::AppEvent::Error(format!("switch failed: {e}"))),
                    }
                }
                app.clear_busy();
                app.clear_loading();
            }
            None => {}
        }
    };

    res
}

/// Build overlay items for the local workspace files under `dir` (recursive).
fn file_items(dir: &std::path::Path) -> Vec<app::OverlayItem> {
    let mut files: Vec<(String, u64)> = Vec::new();
    walk_files(dir, dir, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
        .into_iter()
        .map(|(rel, size)| {
            let label = format!("{rel}  · {}", human_size(size));
            let detail = vec![
                rel.clone(),
                format!("size: {}", human_size(size)),
                format!("path: {}", dir.join(&rel).display()),
                String::new(),
                "^E opens this folder in your file manager.".into(),
            ];
            app::OverlayItem { label, detail, action: None }
        })
        .collect()
}

/// Recursively collect (relative path, size) of files under `root` (capped).
fn walk_files(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, u64)>) {
    if out.len() >= 2000 {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let ft = match entry.file_type() {
            Ok(f) => f,
            Err(_) => continue,
        };
        let path = entry.path();
        if ft.is_dir() {
            walk_files(root, &path, out);
        } else if ft.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().to_string();
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            out.push((rel, size));
        }
        if out.len() >= 2000 {
            return;
        }
    }
}

fn human_size(n: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let f = n as f64;
    if f >= MB {
        format!("{:.1}M", f / MB)
    } else if f >= KB {
        format!("{:.1}K", f / KB)
    } else {
        format!("{n}B")
    }
}

/// Reveal `dir` in the OS file manager (Finder / Explorer / xdg-open).
fn open_in_file_manager(dir: &std::path::Path) -> Result<()> {
    if !dir.exists() {
        let _ = std::fs::create_dir_all(dir);
    }
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program)
        .arg(dir)
        .spawn()
        .map_err(|e| anyhow!("could not launch {program}: {e}"))?;
    Ok(())
}

/// Copy text to the system clipboard (pbcopy / clip / wl-copy|xclip|xsel).
fn copy_to_clipboard(text: &str) -> Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let tools: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else if cfg!(target_os = "windows") {
        &[("clip", &[])]
    } else {
        &[("wl-copy", &[]), ("xclip", &["-selection", "clipboard"]), ("xsel", &["--clipboard", "--input"])]
    };
    let mut last = anyhow!("no clipboard tool available");
    for (prog, args) in tools {
        match Command::new(prog)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(text.as_bytes()).ok();
                }
                let _ = child.wait();
                return Ok(());
            }
            Err(e) => last = anyhow!("{prog}: {e}"),
        }
    }
    Err(last)
}

/// Latest published release version (no leading `v`) from GitHub, or None.
async fn latest_release_version() -> Option<String> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("strobes-cli/", env!("CARGO_PKG_VERSION")))
        .build()
        .ok()?;
    let v: serde_json::Value = client
        .get("https://api.github.com/repos/strobes-co/strobes-agents-cli/releases/latest")
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    v.get("tag_name")
        .and_then(|t| t.as_str())
        .map(|s| s.trim_start_matches('v').to_string())
}

/// Release target triple for this platform (matches the published assets).
fn release_target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

/// Self-update: download the latest release for this platform and replace the
/// running binary in place. Headless — no TUI.
async fn cmd_update(force: bool) -> Result<()> {
    let current = env!("CARGO_PKG_VERSION");
    println!("strobes v{current}");
    let latest = latest_release_version()
        .await
        .ok_or_else(|| anyhow!("could not reach GitHub to check the latest release"))?;
    if !force && !version_is_newer(&latest, current) {
        println!("✔ already up to date (v{current}).");
        return Ok(());
    }
    let target = release_target()
        .ok_or_else(|| anyhow!("no prebuilt release for {}/{} — build from source",
            std::env::consts::OS, std::env::consts::ARCH))?;
    let url = format!(
        "https://github.com/strobes-co/strobes-agents-cli/releases/latest/download/strobes-{target}.tar.gz"
    );
    println!("↓ downloading v{latest} ({target})…");
    let bytes = reqwest::Client::builder()
        .user_agent(concat!("strobes-cli/", env!("CARGO_PKG_VERSION")))
        .build()?
        .get(&url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;

    let tmp = std::env::temp_dir().join(format!("strobes-update-{}", std::process::id()));
    std::fs::create_dir_all(&tmp)?;
    let tgz = tmp.join("strobes.tar.gz");
    std::fs::write(&tgz, &bytes)?;
    // Extract via the system `tar` (present on macOS/Linux and Windows 10+).
    let ok = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(&tgz)
        .arg("-C")
        .arg(&tmp)
        .status()
        .map_err(|e| anyhow!("tar not available ({e}); extract manually from {url}"))?
        .success();
    if !ok {
        return Err(anyhow!("failed to extract the release archive"));
    }
    let binname = if cfg!(windows) { "strobes.exe" } else { "strobes" };
    let newbin = tmp.join(format!("strobes-{target}")).join(binname);
    if !newbin.exists() {
        return Err(anyhow!("binary missing after extraction: {}", newbin.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&newbin, std::fs::Permissions::from_mode(0o755))?;
    }

    let cur_exe = std::env::current_exe()?;
    replace_running_exe(&newbin, &cur_exe)?;
    let _ = std::fs::remove_dir_all(&tmp);

    println!("✔ updated to v{latest} → {}", cur_exe.display());
    println!("  restart `strobes` to use it.");
    Ok(())
}

/// Replace the (possibly running) executable at `cur_exe` with `newbin`.
fn replace_running_exe(newbin: &std::path::Path, cur_exe: &std::path::Path) -> Result<()> {
    let dir = cur_exe.parent().ok_or_else(|| anyhow!("cannot resolve install dir"))?;
    if cfg!(windows) {
        // Windows can't overwrite a running .exe; move it aside first.
        let old = cur_exe.with_extension("old");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(cur_exe, &old)
            .map_err(|e| anyhow!("cannot move current exe aside ({e})"))?;
        std::fs::copy(newbin, cur_exe).map_err(|e| anyhow!("cannot place new exe ({e})"))?;
        Ok(())
    } else {
        // Stage in the same dir, then atomic-rename over the target (works even
        // while the old binary is running).
        let staged = dir.join(".strobes-update.tmp");
        std::fs::copy(newbin, &staged).map_err(|e| {
            anyhow!("cannot write to {} ({e}). Re-run with sudo, or your install dir isn't writable.", dir.display())
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755));
        }
        std::fs::rename(&staged, cur_exe).map_err(|e| {
            let _ = std::fs::remove_file(&staged);
            anyhow!("cannot replace {} ({e}). The install dir likely needs sudo.", cur_exe.display())
        })?;
        Ok(())
    }
}

/// True if dotted-numeric `latest` is newer than `current`.
fn version_is_newer(latest: &str, current: &str) -> bool {
    fn parts(s: &str) -> Vec<u64> {
        s.split('.')
            .map(|p| p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0))
            .collect()
    }
    let (l, c) = (parts(latest), parts(current));
    for i in 0..l.len().max(c.len()) {
        let (lv, cv) = (l.get(i).copied().unwrap_or(0), c.get(i).copied().unwrap_or(0));
        if lv != cv {
            return lv > cv;
        }
    }
    false
}

fn finding_items(fs: Vec<api::Finding>) -> Vec<app::OverlayItem> {
    fs.into_iter()
        .map(|f| {
            let label = format!("[{}] {}  · {}", f.severity_label, trunc(&f.title, 80), f.state_label);
            let mut detail = vec![
                f.title.clone(),
                String::new(),
                format!("Severity: {}    State: {}    CVSS: {}",
                    f.severity_label, f.state_label,
                    f.cvss.map(|c| c.to_string()).unwrap_or_else(|| "-".into())),
            ];
            if let Some(a) = &f.asset {
                detail.push(format!("Asset: {a}"));
            }
            detail.push(format!("Finding ID: {}", f.id));
            if !f.description.trim().is_empty() {
                detail.push(String::new());
                detail.push("── Description ──".into());
                detail.extend(f.description.lines().map(|l| l.to_string()));
            }
            if !f.mitigation.trim().is_empty() {
                detail.push(String::new());
                detail.push("── Mitigation ──".into());
                detail.extend(f.mitigation.lines().map(|l| l.to_string()));
            }
            app::OverlayItem { label, detail, action: Some(f.id.to_string()) }
        })
        .collect()
}

fn approval_items(aps: Vec<api::Approval>) -> Vec<app::OverlayItem> {
    aps.into_iter()
        .map(|a| {
            let label = format!("[{}] {}  · {}", a.state, a.action_type, trunc(&a.summary, 70));
            let mut detail = vec![
                format!("Action: {}", a.action_type),
                format!("Module: {}    State: {}", a.module, a.state),
                String::new(),
                "── Summary ──".into(),
            ];
            detail.extend(a.summary.lines().map(|l| l.to_string()));
            let targets = serde_json::to_string(&a.target_ids).unwrap_or_default();
            if targets != "null" && !targets.is_empty() {
                detail.push(String::new());
                detail.push(format!("Targets: {targets}"));
            }
            app::OverlayItem { label, detail, action: Some(a.id) }
        })
        .collect()
}

/// Seconds since the Unix epoch for an ISO-8601 timestamp (UTC assumed,
/// fractional seconds and offset ignored) — enough for "3h ago".
fn iso_epoch(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hh, mm, ss) = (n(11..13)?, n(14..16)?, n(17..19)?);
    // Days from civil (Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + hh * 3600 + mm * 60 + ss)
}

/// Compact relative age: "just now", "5m ago", "3h ago", "2d ago".
fn ago(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{}m ago", s / 60),
        s if s < 86400 => format!("{}h ago", s / 3600),
        s if s < 86400 * 30 => format!("{}d ago", s / 86400),
        s => format!("{}mo ago", s / (86400 * 30)),
    }
}

fn thread_items(ts: Vec<api::Thread>, current: &str, in_workspace: bool) -> Vec<app::OverlayItem> {
    let new_label = if in_workspace {
        "➕  New chat (in this workspace)".to_string()
    } else {
        "➕  New chat".to_string()
    };
    let mut items = vec![app::OverlayItem {
        label: new_label,
        detail: vec!["Press Enter to start a new chat thread.".into()],
        action: Some("__new__".into()),
    }];
    // Default titles say nothing; the last message is the better name. Chats
    // nobody ever wrote in are hidden (except the one you're in).
    let generic = |t: &str| t.is_empty() || t == "CLI session" || t == "Chat with Strobes AI" || t == "New chat";
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    items.extend(ts.into_iter().filter(|t| t.id == current || !(generic(&t.title) && t.last_message.trim().is_empty())).map(|t| {
        let here = if t.id == current { "  (current)" } else { "" };
        let title = if generic(&t.title) && !t.last_message.trim().is_empty() {
            trunc(t.last_message.trim(), 70)
        } else if t.title.is_empty() {
            "(empty chat)".into()
        } else {
            trunc(&t.title, 70)
        };
        let state = match t.status.as_str() {
            "running" => "  ⟳ running",
            "failed" => "  ✗ failed",
            _ => "",
        };
        let age = t.created_at.as_deref().and_then(iso_epoch).map(|e| format!("  · {}", ago(now - e))).unwrap_or_default();
        let label = format!("{title}{state}{age}{here}");
        let detail = vec![title, format!("status: {}", t.status), format!("id: {}", t.id),
            String::new(), "Press Enter to switch to this thread.".into()];
        app::OverlayItem { label, detail, action: Some(t.id) }
    }));
    items
}

fn workspace_items(
    ws: Vec<api::Workspace>,
    counts: &[Option<usize>],
    credits: &std::collections::HashMap<String, f64>,
    profile: &config::Profile,
    cfg: &Config,
) -> Vec<app::OverlayItem> {
    let mut items = vec![app::OverlayItem {
        label: "➕  New workspace".to_string(),
        detail: vec![
            "Press Enter to create a new workspace.".into(),
            "The AI setup chat opens to configure & name it.".into(),
        ],
        action: Some("__new_ws__".into()),
    }];
    items.extend(ws.into_iter().enumerate().map(|(i, w)| {
        let bound = if Some(&w.id) == profile.workspace_id.as_ref() { " ●" } else { "" };
        let name = if w.name.is_empty() { "(unnamed)".into() } else { w.name.clone() };
        let tcount = match counts.get(i).copied().flatten() {
            Some(n) => format!("{n} threads"),
            None => "? threads".into(),
        };
        let cr = credits.get(&w.id).copied().unwrap_or(0.0);
        let opens = cfg.workspace_open_count(&w.id);
        let bound = if bound.is_empty() { "" } else { "  (current)" };
        let usage = if cr > 0.0 { format!("  · {cr:.2} cr") } else { String::new() };
        let state = if w.status == "active" || w.status.is_empty() { String::new() } else { format!("  · {}", w.status) };
        let label = format!("{name}{state}{usage}{bound}");
        let mut detail = vec![name, format!("status: {}", w.status), format!("threads: {tcount}"),
            format!("credits: {cr:.3}")];
        if opens > 0 {
            detail.push(format!("opened {opens}× from this machine"));
        }
        detail.push(format!("id: {}", w.id));
        detail.push(String::new());
        detail.push("Press Enter to bind this workspace (enables ^F / ^A).".into());
        app::OverlayItem { label, detail, action: Some(w.id) }
    }));
    items
}

/// Count threads per workspace concurrently (one `list_threads` call each).
async fn workspace_thread_counts(client: &api::ApiClient, ws: &[api::Workspace]) -> Vec<Option<usize>> {
    let futs: Vec<_> = ws.iter().map(|w| client.list_threads(Some(&w.id))).collect();
    futures_util::future::join_all(futs)
        .await
        .into_iter()
        .map(|r| r.ok().map(|t| t.len()))
        .collect()
}

/// List workspaces and build overlay items including per-workspace thread counts.
async fn workspace_overlay_items(
    client: &api::ApiClient,
    profile: &config::Profile,
) -> Result<Vec<app::OverlayItem>> {
    let cfg = Config::load();
    let mut ws = client.list_workspaces().await?;
    // Most-opened (then most-recent) first; never-opened keep server order.
    ws.sort_by(|a, b| {
        cfg.workspace_open_count(&b.id)
            .cmp(&cfg.workspace_open_count(&a.id))
            .then(cfg.workspace_last_opened(&b.id).cmp(&cfg.workspace_last_opened(&a.id)))
    });
    // No per-workspace thread counts here: that's one request per workspace
    // and made the picker take ~20s to open on a busy org.
    let credits = workspace_credits_map(client).await;
    Ok(workspace_items(ws, &[], &credits, profile, &cfg))
}

/// `workspace_overlay_items` wrapped as a `DeferResult`, for the background
/// tasks in the chat loop's `Defer::{Workspaces,Findings,Approvals}` handling
/// — builds its own `ApiClient` since spawned tasks own their `profile`
/// rather than borrowing the loop's.
async fn fetch_workspaces_overlay(profile: &config::Profile) -> DeferResult {
    let client = match api::ApiClient::new(profile.clone()) {
        Ok(c) => c,
        Err(e) => return DeferResult::Error(e.to_string()),
    };
    match workspace_overlay_items(&client, profile).await {
        Ok(items) => DeferResult::OpenOverlay(app::OverlayKind::Workspaces, "Switch workspace".into(), items),
        Err(e) => DeferResult::Error(e.to_string()),
    }
}

/// Has the workspace set up, which is what a workflow in a new one waits for.
async fn set_up_workspace(profile: &config::Profile, client: &api::ApiClient, ws: &str, thread: &str, message: Option<String>) -> Result<()> {
    println!("setting up the workspace first…");
    let here = config::Profile { workspace_id: Some(ws.to_string()), ..profile.clone() };
    let _ = sync_workspace_sandbox(&here, ws).await;
    let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
    let handle = pulse::connect(&here, thread, tx, None, None).await?;
    if let Some(m) = &message {
        handle.send_user_message(m);
    }
    let stuck = |why: &str| anyhow!("{why} The workflow waits for it. Go on with it: strobes chat --thread {thread} -w {ws}");
    // Asked before this looked: it isn't said again.
    if message.is_none() {
        let events = client.get_all_thread_events(thread).await.unwrap_or_default();
        if let Some(pulse::AppEvent::Interrupt { title, .. }) = pulse::open_question(&events) {
            return Err(stuck(&format!("The setup asks: {title}.")));
        }
    }
    let mut poll = tokio::time::interval(std::time::Duration::from_secs(3));
    let mut is_over = false;
    loop {
        tokio::select! {
            event = rx.recv() => match event {
                Some(pulse::AppEvent::Stream(item)) if item.kind == "tool_start" && !item.local => {
                    let detail = item.detail.as_deref().unwrap_or("").lines().next().unwrap_or("").to_string();
                    println!("  {} {}", app::tool_label(item.tool_name.as_deref().unwrap_or("?")), trunc(&detail, 100));
                }
                Some(pulse::AppEvent::Interrupt { title, .. }) => return Err(stuck(&format!("The setup asks: {title}."))),
                Some(pulse::AppEvent::RunFinished(_)) => is_over = true,
                Some(_) => {}
                None => return Err(stuck("The connection to the setup was lost.")),
            },
            _ = poll.tick() => {
                let Ok(state) = client.workspace_workflow(ws).await else { continue };
                if state.is_none_or(|w| w.status != "pending") {
                    println!("✔ the workspace is set up");
                    return Ok(());
                }
                // Looked at once more after it ended: the server starts the workflow last.
                if std::mem::replace(&mut is_over, false) {
                    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                    if client.workspace_workflow(ws).await?.is_some_and(|w| w.status == "pending") {
                        return Err(stuck("The setup ended before it was finished."));
                    }
                }
            }
        }
    }
}

async fn cmd_workflow(profile: config::Profile, sub: WorkflowCmd, tenant: &str) -> Result<()> {
    require_complete(&profile)?;
    let client = api::ApiClient::new(profile.clone())?;

    match sub {
        WorkflowCmd::Templates => {
            let templates = client.workflow_templates().await?;
            if templates.is_empty() {
                println!("(no templates available)");
                return Ok(());
            }
            for t in &templates {
                let req = if t.required_variables.is_empty() {
                    String::new()
                } else {
                    format!("  requires: {}", t.required_variables.join(", "))
                };
                println!(
                    "{} {}  [{}]  {} phases{}",
                    if t.icon.is_empty() { "•" } else { &t.icon },
                    t.slug,
                    t.name,
                    t.phase_count,
                    req
                );
                if !t.description.is_empty() {
                    println!("   {}", t.description);
                }
                for p in &t.phases {
                    println!("   {}: {} ({} tasks)", p.order, p.name, p.task_count);
                }
                println!();
            }
        }

        WorkflowCmd::Status { workspace } => {
            let ws = match resolve_workspace_or_pick(workspace, &profile, &client).await? {
                Some(w) => w,
                None => return Ok(()),
            };
            match client.workspace_workflow(&ws).await? {
                None => println!("(no workflow attached to workspace {}…)", &ws[..8.min(ws.len())]),
                Some(wf) => {
                    println!("workflow  {}", wf.workflow_id);
                    println!("status    {}", wf.status);
                    if let Some(slug) = &wf.template_slug {
                        println!("template  {slug}");
                    }
                    if let Some(v) = &wf.template_version {
                        println!("version   {v}");
                    }
                    if let Some(phase) = &wf.current_phase_key {
                        println!("phase     {phase}");
                    }
                    println!("tasks     {}/{}", wf.completed_tasks, wf.total_tasks);
                    if let Some(s) = &wf.started_at { println!("started   {s}"); }
                    if let Some(c) = &wf.completed_at { println!("finished  {c}"); }
                    if !wf.phases.is_empty() {
                        println!("\nphases:");
                        for p in &wf.phases {
                            let cur = if wf.current_phase_key.as_deref() == Some(&p.phase_key) {
                                " ←"
                            } else {
                                ""
                            };
                            println!("  {:>12}  {}  {}{cur}", p.status, p.phase_key, p.phase_name);
                        }
                    }
                }
            }
        }

        WorkflowCmd::Attach { workspace, template, var, no_watch } => {
            // For attach, always show the workspace picker when --workspace is not
            // given explicitly — defaulting silently to the bound workspace would
            // attach to the wrong place without the user realising.
            let ws = match workspace {
                Some(w) => w,
                None => {
                    let workspaces = client.list_workspaces().await?;
                    if workspaces.is_empty() {
                        return Err(anyhow!("no workspaces found — create one with `strobes bind`"));
                    }
                    let labels: Vec<String> = workspaces.iter()
                        .map(|w| format!("{}…  {}", &w.id[..8.min(w.id.len())], w.name))
                        .collect();
                    match picker::select("Select workspace", &labels).await? {
                        picker::Nav::Item(i) => workspaces[i].id.clone(),
                        _ => return Ok(()),
                    }
                }
            };

            // Fetch templates once — needed for both the picker and required-var lookup.
            let templates = client.workflow_templates().await?;

            // Resolve template slug and its required variables.
            let (slug, required_vars) = match template {
                Some(s) => {
                    let req = templates.iter()
                        .find(|t| t.slug == s)
                        .map(|t| t.required_variables.clone())
                        .unwrap_or_default();
                    (s, req)
                }
                None => {
                    if templates.is_empty() {
                        return Err(anyhow!("no workflow templates available"));
                    }
                    let labels: Vec<String> = templates.iter().map(|t| {
                        let req_hint = if t.required_variables.is_empty() {
                            String::new()
                        } else {
                            format!("  [{}]", t.required_variables.join(", "))
                        };
                        format!(
                            "{} {}  — {}{}",
                            if t.icon.is_empty() { "•" } else { &t.icon },
                            t.slug,
                            t.name,
                            req_hint,
                        )
                    }).collect();
                    match picker::select("Select a workflow template", &labels).await? {
                        picker::Nav::Item(i) => {
                            let t = &templates[i];
                            (t.slug.clone(), t.required_variables.clone())
                        }
                        _ => return Ok(()),
                    }
                }
            };

            // Start with variables supplied via -v flags.
            let mut vars: std::collections::HashMap<String, String> = var.iter()
                .filter_map(|kv| {
                    let mut it = kv.splitn(2, '=');
                    Some((it.next()?.to_string(), it.next()?.to_string()))
                })
                .collect();

            // Prompt for any required variables not yet provided.
            let missing: Vec<&String> = required_vars.iter()
                .filter(|k| !vars.contains_key(k.as_str()))
                .collect();
            if !missing.is_empty() {
                println!("  This template requires the following variables:");
                use std::io::Write;
                for key in missing {
                    print!("  {key}: ");
                    std::io::stdout().flush()?;
                    let mut line = String::new();
                    std::io::stdin().read_line(&mut line)?;
                    let val = line.trim().to_string();
                    if val.is_empty() {
                        return Err(anyhow!("variable '{key}' is required and cannot be empty"));
                    }
                    vars.insert(key.clone(), val);
                }
            }

            let variables: serde_json::Value = vars.iter()
                .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
                .collect::<serde_json::Map<_, _>>()
                .into();

            let started = local_work::start(&client, &ws, &slug, &variables).await?;
            println!("✔ attached '{slug}' to workspace {}…", &ws[..8.min(ws.len())]);
            println!("  workflow {} [{}]", started["workflowId"].as_str().unwrap_or("?"), started["status"].as_str().unwrap_or("?"));
            if let Some(thread) = started["setupThreadId"].as_str() {
                let template_name = templates.iter().find(|t| t.slug == slug).map_or(slug.as_str(), |t| t.name.as_str());
                let is_going = matches!(started["setupStatus"].as_str(), Some("queued" | "running" | "interrupted"));
                let message = (!is_going).then(|| local_work::setup_message(template_name, &started, &variables));
                set_up_workspace(&profile, &client, &ws, thread, message).await?;
            }

            // Its agents run their commands here, so something here has to stay open:
            // this view, or the desktop app.
            if no_watch {
                println!("  It runs on this computer. Keep the desktop app open, or run: strobes workflow watch -w {ws}");
            } else {
                let mut terminal = ratatui::init();
                enable_mouse();
                let r = remote_wf_tui::run(&mut terminal, &client, ws, profile.clone(), tenant.to_string()).await;
                settle_after_chat(&mut terminal, &mut Config::load(), tenant, None, r).await?;
            }
        }

        WorkflowCmd::Detach { workspace, yes } => {
            let ws = match resolve_workspace_or_pick(workspace, &profile, &client).await? {
                Some(w) => w,
                None => return Ok(()),
            };
            if !yes {
                print!(
                    "detach workflow from workspace {}…? [y/N] ",
                    &ws[..8.min(ws.len())]
                );
                use std::io::Write;
                std::io::stdout().flush()?;
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                if !line.trim().eq_ignore_ascii_case("y") {
                    println!("cancelled.");
                    return Ok(());
                }
            }
            client.detach_workflow(&ws).await?;
            println!("✔ workflow detached");
        }

        WorkflowCmd::Save { workspace, name, description, icon } => {
            let ws = match resolve_workspace_or_pick(workspace, &profile, &client).await? {
                Some(w) => w,
                None => return Ok(()),
            };
            let slug = client
                .save_workflow_as_template(
                    &ws,
                    &name,
                    &description.unwrap_or_default(),
                    &icon,
                )
                .await?;
            println!("✔ saved as template '{slug}'");
            println!("  use with: strobes workflow attach --template {slug}");
        }

        WorkflowCmd::DeleteTemplate { slug } => {
            if !slug.starts_with("custom:") {
                return Err(anyhow!(
                    "only custom: templates can be deleted (got '{slug}')"
                ));
            }
            print!("delete template '{slug}'? [y/N] ");
            use std::io::Write;
            std::io::stdout().flush()?;
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            if !line.trim().eq_ignore_ascii_case("y") {
                println!("cancelled.");
                return Ok(());
            }
            client.delete_custom_workflow_template(&slug).await?;
            println!("✔ deleted template '{slug}'");
        }

        WorkflowCmd::Pause { workspace } => {
            let ws = match resolve_workspace_or_pick(workspace, &profile, &client).await? {
                Some(w) => w,
                None => return Ok(()),
            };
            client.pause_workflow(&ws).await?;
            println!("✔ workflow paused");
        }
        WorkflowCmd::Resume { workspace } => {
            let ws = match resolve_workspace_or_pick(workspace, &profile, &client).await? {
                Some(w) => w,
                None => return Ok(()),
            };
            client.resume_workflow(&ws).await?;
            println!("✔ workflow resumed");
        }
        WorkflowCmd::Cancel { workspace } => {
            let ws = match resolve_workspace_or_pick(workspace, &profile, &client).await? {
                Some(w) => w,
                None => return Ok(()),
            };
            client.cancel_workflow(&ws).await?;
            println!("✔ workflow cancelled");
        }
        WorkflowCmd::Restart { workspace, from_phase } => {
            let ws = match resolve_workspace_or_pick(workspace, &profile, &client).await? {
                Some(w) => w,
                None => return Ok(()),
            };
            match from_phase {
                Some(phase_key) => {
                    client.restart_workflow_from_phase(&ws, &phase_key).await?;
                    println!("✔ workflow restarted from phase '{phase_key}'");
                }
                None => {
                    client.restart_workflow(&ws).await?;
                    println!("✔ workflow restarted");
                }
            }
        }
        WorkflowCmd::Advance { workspace } => {
            let ws = match resolve_workspace_or_pick(workspace, &profile, &client).await? {
                Some(w) => w,
                None => return Ok(()),
            };
            client.advance_workflow_phase(&ws).await?;
            println!("✔ phase advanced");
        }
        WorkflowCmd::Watch { workspace } => {
            let ws = match resolve_workspace_or_pick(workspace, &profile, &client).await? {
                Some(w) => w,
                None => return Ok(()),
            };
            let mut terminal = ratatui::init();
            enable_mouse();
            let r = remote_wf_tui::run(&mut terminal, &client, ws, profile.clone(), tenant.to_string()).await;
            settle_after_chat(&mut terminal, &mut Config::load(), tenant, None, r).await?;
        }
    }
    Ok(())
}

async fn resolve_workspace_or_pick(
    workspace: Option<String>,
    profile: &config::Profile,
    client: &api::ApiClient,
) -> Result<Option<String>> {
    if let Some(w) = workspace.or_else(|| profile.workspace_id.clone()) {
        return Ok(Some(w));
    }
    let workspaces = client.list_workspaces().await?;
    if workspaces.is_empty() {
        return Err(anyhow!("no workspaces found — create one with `strobes bind`"));
    }
    let labels: Vec<String> = workspaces
        .iter()
        .map(|w| format!("{}…  {}", &w.id[..8.min(w.id.len())], w.name))
        .collect();
    match picker::select("Select workspace", &labels).await? {
        picker::Nav::Item(i) => Ok(Some(workspaces[i].id.clone())),
        _ => Ok(None),
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;
    use tokio_tungstenite::tungstenite::Message;

    #[test]
    fn iso_epoch_and_ago() {
        assert_eq!(iso_epoch("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(iso_epoch("2000-03-01T12:30:15.123+00:00"), Some(951_913_815));
        assert_eq!(iso_epoch("bad"), None);
        assert_eq!(ago(30), "just now");
        assert_eq!(ago(7200), "2h ago");
    }

    #[test]
    fn batch_target_slugs_are_file_safe() {
        assert_eq!(target_slug("https://a.example.com/login?x=1"), "a.example.com_login_x_1");
        assert_eq!(target_slug("10.0.0.1"), "10.0.0.1");
        assert_eq!(target_slug("///"), "target");
    }

    #[test]
    fn subcommand_after_global_flag_is_not_a_prompt() {
        let a = |v: &[&str]| subcommand_first(v.iter().map(|s| s.to_string()).collect());
        assert_eq!(a(&["strobes", "--tenant", "x", "status"]), vec!["strobes", "status", "--tenant", "x"]);
        assert_eq!(a(&["strobes", "scan", "status", "page"]), vec!["strobes", "scan", "status", "page"]);
        assert_eq!(a(&["strobes", "status"]), vec!["strobes", "status"]);
        // After a non-global flag, a subcommand name is just the prompt.
        assert_eq!(a(&["strobes", "-p", "login"]), vec!["strobes", "-p", "login"]);
    }

    #[test]
    fn fmt_bytes_scales_units() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(1024), "1.0 KB");
        assert_eq!(fmt_bytes(1536), "1.5 KB");
        assert_eq!(fmt_bytes(1024 * 1024), "1.0 MB");
        assert_eq!(fmt_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn the_model_is_found_however_it_is_given() {
        let at = |line: &str| {
            let args: Vec<String> = line.split(' ').map(String::from).collect();
            option_at(&args, "-m", &["--model"]).map(|(i, from)| args[i][from..].to_string())
        };
        for line in ["strobes -m gemma4 hi", "strobes send hi -mgemma4", "strobes -m=gemma4", "strobes --model gemma4", "strobes --model=gemma4"] {
            assert_eq!(at(line).as_deref(), Some("gemma4"), "{line}");
        }
        for line in ["strobes hi", "strobes -m", "strobes -- say -m x", "strobes --max-mb 5", "strobes --models"] {
            assert_eq!(at(line), None, "{line}");
        }
    }

    #[test]
    fn parse_dragged_paths_accepts_a_directory() {
        let root = std::env::temp_dir().join(format!("strobes-drag-dir-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let got = parse_dragged_paths(&root.to_string_lossy());
        assert_eq!(got, Some(vec![root.clone()]), "a dropped folder path should parse as an upload target");
        // A non-path word is still treated as a normal message.
        assert!(parse_dragged_paths("hello world").is_none());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn collect_upload_entries_expands_folder_with_prefixes_and_skips_ignored() {
        let root = std::env::temp_dir().join(format!("strobes-drag-walk-{}", uuid::Uuid::new_v4().simple()));
        let proj = root.join("proj");
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::create_dir_all(proj.join("node_modules/pkg")).unwrap(); // must be skipped
        std::fs::create_dir_all(proj.join(".git")).unwrap();              // must be skipped
        std::fs::write(proj.join("README.md"), b"r").unwrap();
        std::fs::write(proj.join("src/main.rs"), b"m").unwrap();
        std::fs::write(proj.join("node_modules/pkg/index.js"), b"x").unwrap();
        std::fs::write(proj.join(".git/config"), b"c").unwrap();

        let entries = collect_upload_entries(&[proj.clone()]).unwrap();
        // Build dest strings the way upload_one would: prefix + file_name.
        let mut dests: Vec<String> = entries
            .iter()
            .map(|(p, prefix)| format!("{prefix}{}", p.file_name().unwrap().to_string_lossy()))
            .collect();
        dests.sort();
        assert_eq!(dests, vec!["proj/README.md".to_string(), "proj/src/main.rs".to_string()]);

        // A plain file drops at the root with no prefix.
        let file_entries = collect_upload_entries(&[proj.join("README.md")]).unwrap();
        assert_eq!(file_entries.len(), 1);
        assert_eq!(file_entries[0].1, "", "a plain file uploads at the workspace root");

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn collect_upload_entries_rejects_oversized_drop() {
        let root = std::env::temp_dir().join(format!("strobes-drag-cap-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..(MAX_DRAG_UPLOAD_FILES + 5) {
            std::fs::write(root.join(format!("f{i}.txt")), b"x").unwrap();
        }
        let err = collect_upload_entries(&[root.clone()]).expect_err("should refuse an oversized drop");
        assert!(err.to_string().contains("too many files"), "got: {err}");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_workspace_zip_unpacks_and_stays_in_its_folder() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("strobes-unzip-{}", uuid::Uuid::new_v4().simple()));
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            for (name, text) in [("docs/scope.md", "scope".repeat(500)), ("a.txt", "a".into()), ("../evil.txt", "evil".into())] {
                zip.start_file(name, opts).unwrap();
                zip.write_all(text.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        let target = root.join("ws");
        assert_eq!(extract_zip_bytes(buf.get_ref().clone(), &target).unwrap(), ["docs/scope.md", "a.txt"]);
        // Unpacked again, it leaves what was changed here.
        std::fs::write(target.join("a.txt"), "mine").unwrap();
        assert!(extract_zip_bytes(buf.into_inner(), &target).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(target.join("a.txt")).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(target.join("docs/scope.md")).unwrap(), "scope".repeat(500));
        assert!(!root.join("evil.txt").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn notify_gating_and_payload() {
        // Disabled → nothing.
        assert!(notify_done_bytes(10, true, 4).is_none());
        // Too short → nothing.
        assert!(notify_done_bytes(2, false, 4).is_none());
        // Long enough → BEL + OSC 9 + OSC 777 present.
        let b = notify_done_bytes(5, false, 4).expect("should notify");
        assert_eq!(b[0], 0x07, "starts with BEL");
        let s = String::from_utf8(b).unwrap();
        assert!(s.contains("\x1b]9;"), "has OSC 9 notification");
        assert!(s.contains("\x1b]777;notify;"), "has OSC 777 notification");
        // min=0 notifies even instant replies.
        assert!(notify_done_bytes(0, false, 0).is_some());
    }

    /// Verifies the full CLI_LOCAL round-trip in Rust against a mock pulse
    /// server: server sends a `tool.local_execute`, the client runs it on the
    /// local machine and replies with `tool.local_result` carrying the output.
    /// The server marks its own cells `internal` and sends the agent's
    /// unwrapped input as `display`: internal cells still run but never reach
    /// the transcript; agent cells show `display`, not the wrapped input.
    #[test]
    fn upload_refs_name_files_or_their_folder() {
        assert_eq!(upload_refs(&["burp.xml".into()]), "[workspace file: burp.xml]");
        assert_eq!(upload_refs(&["a.png".into(), "b.har".into()]), "[workspace file: a.png] [workspace file: b.har]");
        let tree: Vec<String> = (0..9).map(|i| format!("src/f{i}.py")).chain(["README.md".to_string()]).collect();
        assert_eq!(upload_refs(&tree), "[workspace file: src/] [workspace file: README.md]");
        assert_eq!(upload_refs(&[]), "");
    }

    #[tokio::test]
    async fn local_execute_internal_and_display() {
        // Running a request notes it in the config folder: not the person's own.
        // No other test in this binary reads the variable.
        std::env::set_var("STROBES_AI_HOME", std::env::temp_dir().join("strobes-cli-tests"));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let agent_call = format!("ag-{}", uuid::Uuid::new_v4());
        let ag = agent_call.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            for ev in [
                serde_json::json!({"type": "tool", "data": {"status": "local_execute", "toolName": "execute_command",
                    "requestId": format!("int-{}", uuid::Uuid::new_v4()), "internal": true, "input": {"command": "echo SETUP"}}}),
                serde_json::json!({"type": "tool", "data": {"status": "local_execute", "toolName": "execute_command",
                    "requestId": ag, "internal": false, "input": {"command": "echo WRAPPED; echo AGENT"},
                    "display": {"command": "echo AGENT"}}}),
            ] {
                ws.send(Message::Text(ev.to_string())).await.unwrap();
            }
            let mut got = 0;
            while let Some(Ok(msg)) = ws.next().await {
                if let Message::Text(t) = msg {
                    if t.contains("tool.local_result") {
                        got += 1;
                        if got == 2 {
                            return;
                        }
                    }
                }
            }
        });
        let profile = config::Profile {
            base_url: format!("http://127.0.0.1:{port}"),
            org_id: "o".into(),
            master_key: "k".into(),
            deployment: "enterprise".into(),
            ..Default::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
        let _handle = pulse::connect(&profile, "t", tx, None, None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), server).await.expect("both cells ran").unwrap();
        let mut starts = Vec::new();
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            if let pulse::AppEvent::Stream(item) = ev {
                if item.kind == "tool_start" {
                    starts.push((item.call_id.clone().unwrap_or_default(), item.detail.clone().unwrap_or_default()));
                }
            }
        }
        assert_eq!(starts, vec![(agent_call, "echo AGENT".to_string())]);
    }

    #[tokio::test]
    async fn local_execute_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            let ev = serde_json::json!({
                "type": "tool",
                "data": {"status": "local_execute", "toolName": "execute_command",
                         "requestId": format!("r-{}", uuid::Uuid::new_v4()), "input": {"command": "echo RUST_ROUNDTRIP_OK"}}
            });
            ws.send(Message::Text(ev.to_string())).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                if let Message::Text(t) = msg {
                    let v: serde_json::Value = serde_json::from_str(&t).unwrap();
                    if v["type"] == "tool.local_result" {
                        return v;
                    }
                }
            }
            panic!("no tool.local_result received");
        });

        let profile = config::Profile {
            base_url: format!("http://127.0.0.1:{port}"),
            org_id: "o".into(),
            master_key: "k".into(),
            deployment: "enterprise".into(),
            ..Default::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
        let _handle = pulse::connect(&profile, "t", tx, None, None).await.unwrap();

        let v = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("server timeout")
            .expect("server task");
        assert_eq!(v["type"], "tool.local_result");
        let out = v["payload"]["output"].as_str().unwrap_or("");
        assert!(out.contains("RUST_ROUNDTRIP_OK"), "got: {out}");

        // Drain a couple app events to ensure the client surfaced the activity.
        let mut saw_local = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await {
            if let pulse::AppEvent::LocalToolDone { .. } = ev {
                saw_local = true;
            }
        }
        assert!(saw_local, "client did not surface LocalToolDone");
    }

    /// Verifies the request_human_input round-trip: server sends an interrupt
    /// event, the client surfaces AppEvent::Interrupt, and respond_interrupt
    /// sends a correctly-shaped interrupt.response.
    #[tokio::test]
    async fn interrupt_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            let ev = serde_json::json!({
                "type": "interrupt",
                "data": {"status": "requested", "interruptId": "i1",
                         "title": "OTP", "message": "Enter the code",
                         "formSchema": {"fields": [{"key": "otp", "label": "OTP", "type": "text"}]}}
            });
            ws.send(Message::Text(ev.to_string())).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                if let Message::Text(t) = msg {
                    let v: serde_json::Value = serde_json::from_str(&t).unwrap();
                    if v["type"] == "interrupt.response" {
                        return v;
                    }
                }
            }
            panic!("no interrupt.response received");
        });

        let profile = config::Profile {
            base_url: format!("http://127.0.0.1:{port}"),
            org_id: "o".into(),
            master_key: "k".into(),
            deployment: "enterprise".into(),
            ..Default::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel::<pulse::AppEvent>();
        let handle = pulse::connect(&profile, "t", tx, None, None).await.unwrap();

        // Wait for the surfaced interrupt, then answer it.
        let mut answered = false;
        while let Ok(Some(ev)) = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await {
            if let pulse::AppEvent::Interrupt { id, fields, .. } = ev {
                assert_eq!(id, "i1");
                assert_eq!(fields.len(), 1);
                assert_eq!(fields[0].key, "otp");
                handle.respond_interrupt(&id, serde_json::json!({ "otp": "654321" }));
                answered = true;
                break;
            }
        }
        assert!(answered, "client never surfaced the interrupt");

        let v = tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .expect("server timeout")
            .expect("server task");
        assert_eq!(v["type"], "interrupt.response");
        assert_eq!(v["interrupt_id"], "i1");
        assert_eq!(v["response_data"]["otp"], "654321");
    }

    #[test]
    fn ws_url_and_prefix() {
        let p = config::Profile {
            base_url: "https://app.strobes.co".into(),
            org_id: "org".into(),
            master_key: "k".into(),
            deployment: "enterprise".into(),
            ..Default::default()
        };
        assert_eq!(p.api_prefix(), "/api/v1");
        assert_eq!(
            p.pulse_ws_url("T").unwrap(),
            "wss://app.strobes.co/ws/org/pulse/T/?api_key=k"
        );
    }
}
