<p align="center">
  <img src="assets/banner.png" alt="Strobes Agents AI" width="800"/>
</p>

A local client for **Strobes Agents AI**, in your terminal or as a
[**desktop app**](#desktop-app). It connects to a remote Strobes organization,
streams agent runs live, runs the sandbox (shell) and browser on your local
machine — and ships a self-contained **CI scanning suite** (SAST · SCA · Container · IaC ·
DAST) that works without any extra services.

<p align="center">
  <img src="assets/ws-arch.png" alt="WebSocket architecture" width="700"/>
</p>

> **Security:** no credentials are committed to this repo. You provide your own
> MasterKey at runtime (env vars or interactive `login`); it's stored 0600 under
> your platform config dir and is git-ignored.

## Install

Prebuilt binaries for every platform are published on
[**Releases**](../../releases/latest). Pick the one-liner for your OS:

### macOS / Linux — one-liner

```bash
curl -fsSL https://raw.githubusercontent.com/strobes-co/strobes-agents-cli/main/install.sh | bash
```

This also installs the **sandbox pack**: bundled security tools (`nuclei`, `httpx`,
`subfinder`, `dnsx`, `ffuf`, `gobuster`, `nmap`) and a standalone Python with the
agent packages baked in. Agent commands run with these on PATH, so a fresh machine
behaves like the cloud sandbox — no Docker, no root, no system Python.

```bash
strobes pack                 # where it is, and which interpreter the agent uses
strobes pack --install       # (re)install it
STROBES_SKIP_PACK=1 …| bash  # binary only
```

The pack is shared with the Strobes bridge — if you already run
`strobes-shell-agent` on this machine, the CLI uses the pack that is already
there rather than downloading a second copy. Without a pack everything still
works; the agent just falls back to whatever tools the host has.

<details>
<summary>or, without the install script (pure curl):</summary>

```bash
OS=$(uname -s); ARCH=$(uname -m); case "$OS-$ARCH" in
  Darwin-arm64)  T=aarch64-apple-darwin ;;
  Darwin-x86_64) T=x86_64-apple-darwin ;;
  Linux-x86_64)  T=x86_64-unknown-linux-gnu ;;
  Linux-aarch64) T=aarch64-unknown-linux-gnu ;;
  *) echo "unsupported platform: $OS-$ARCH" >&2; exit 1 ;;
esac
curl -fsSL "https://github.com/strobes-co/strobes-agents-cli/releases/latest/download/strobes-$T.tar.gz" \
  | tar -xz && sudo install -m755 "strobes-$T/strobes" /usr/local/bin/strobes && rm -rf "strobes-$T"
strobes --version
```
</details>

### Windows (PowerShell) — one-liner

```powershell
$ErrorActionPreference='Stop'; $T='x86_64-pc-windows-msvc'; $dst="$env:LOCALAPPDATA\Programs\strobes"; `
New-Item -ItemType Directory -Force $dst | Out-Null; `
Invoke-WebRequest "https://github.com/strobes-co/strobes-agents-cli/releases/latest/download/strobes-$T.tar.gz" -OutFile "$env:TEMP\strobes.tgz"; `
tar -xzf "$env:TEMP\strobes.tgz" -C $env:TEMP; Copy-Item "$env:TEMP\strobes-$T\strobes.exe" "$dst\strobes.exe" -Force; `
[Environment]::SetEnvironmentVariable('Path',$env:Path+";$dst",'User'); `
Write-Host "installed to $dst\strobes.exe — open a new terminal, then run: strobes --help"
```

### Platform binaries

| Platform | Asset |
|----------|-------|
| macOS (Apple Silicon) | `strobes-aarch64-apple-darwin.tar.gz` |
| macOS (Intel) | `strobes-x86_64-apple-darwin.tar.gz` |
| Linux (x86-64) | `strobes-x86_64-unknown-linux-gnu.tar.gz` |
| Windows (x86-64) | `strobes-x86_64-pc-windows-msvc.tar.gz` |

The desktop app's installers are [listed below](#desktop-app).

Each ships with a `.sha256` checksum. Verify with
`shasum -a 256 -c <file>.sha256` (macOS) or `sha256sum -c <file>.sha256` (Linux).

### Build from source

```bash
cargo build --release        # → target/release/strobes
cp target/release/strobes /usr/local/bin/
```

Requirements: **Rust** (`rustup`). Chrome/Chromium is optional — only needed
for the `browser_*` tools in chat and DAST scanning.

## Desktop app

The same agents in a window: workspaces, live tasks, approvals and findings, with
the commands and the browser running on your machine. It shares the terminal's
sign-in, and either can go on with what the other started.

| Platform | Download |
|----------|----------|
| macOS 13 or later (Apple Silicon and Intel) | [`strobes-desktop-macos-universal.dmg`](../../releases/latest/download/strobes-desktop-macos-universal.dmg) |
| Windows (x86-64) | [`strobes-desktop-windows-x86_64-setup.exe`](../../releases/latest/download/strobes-desktop-windows-x86_64-setup.exe) · [`.msi`](../../releases/latest/download/strobes-desktop-windows-x86_64.msi) |
| Linux (x86-64) | [`strobes-desktop-linux-x86_64.AppImage`](../../releases/latest/download/strobes-desktop-linux-x86_64.AppImage) · [`.deb`](../../releases/latest/download/strobes-desktop-linux-x86_64.deb) |

Releases have these from the first one after 0.16.0. They aren't signed with an
Apple or Microsoft certificate yet, so the first start has to be allowed: on a Mac
in **System Settings → Privacy & Security → Open Anyway**, on Windows with **More
info → Run anyway**.

- **Watch it work** — thinking, answers, tool calls and command output as they come.
- **The agents' browser, in the app** — their local Chrome shows in a side panel.
  Click and type in it, or open one yourself to sign in somewhere first.
- **Approve, reject or put aside** what agents ask for. "Ask before actions" is the
  same setting as `/permissions` in the terminal.
- **Open in…** — go on with a task in Claude Code, Codex, Gemini CLI, Cursor CLI,
  OpenCode or this terminal client, whichever you have.
- **Fix with…** — hand a finding to one of them, in the folder with your code.
- **MCP servers** — connect a tool from the list, or add any server of your own by its
  command, address or JSON. It is tried as you add it, and can be changed later.
- **Updates** — new versions are downloaded in the background and installed when
  you quit. Settings turn that off.

Opening a task only watches it. This computer runs a task's commands once you start
it, send it a message, or choose "Run here".

Build it yourself with Rust and Node 22 or later:

```bash
cd desktop && npm install && npm run tauri build
```

More on how it works is in [`desktop/README.md`](desktop/README.md).

## Sign in

```bash
strobes login            # opens your browser: pick the organization and workspace, click Authorize
strobes login --key      # headless/CI: paste a MasterKey instead
strobes logout
```

`strobes login` asks for your Strobes URL (default `https://app.strobes.co`, then
whatever you used last), shows a code, and opens the browser. Confirm the code,
choose the organization and workspace, and the CLI is configured — no keys to
copy. Inside the chat, `/login` switches org/workspace the same way. Set
`STROBES_NO_BROWSER=1` to just print the link (SSH), and `--web-url` /
`STROBES_WEB_URL` when the web app isn't served from the API host (local dev).

## Configure (MasterKey)

Get a MasterKey from **Strobes UI → Organization → API access**:

```bash
export STROBES_AI_BASE_URL=https://app.strobes.co     # your deployment
export STROBES_AI_ORG_ID=<ORG_UUID>
export STROBES_AI_MASTER_KEY=<40-char-hex-key>
```

These persist to `~/.config/strobes-ai/config.json`
(`~/Library/Application Support/strobes-ai/config.json` on macOS).

> The API path prefix defaults to `/api/v1` (nginx/ALB-fronted deployments).
> Only if you hit Django directly (no proxy) set `STROBES_AI_DEPLOYMENT=direct`.

---

## `strobes ci` — Security Scanning Suite

<p align="center">
  <img src="assets/ci-pipeline.png" alt="CI scanning pipeline" width="800"/>
</p>

`strobes ci` is a self-contained security scanning engine built into the CLI.
It runs five scan types — source code, dependencies, container images,
infrastructure-as-code, and live web targets — and sends raw findings to
Strobes AI for reachability analysis and remediation guidance. All outputs are
**SARIF 2.1.0** compatible for GitHub Code Scanning and other CI platforms.

```bash
strobes ci sast .                          # static code analysis
strobes ci sca .                           # software composition analysis
strobes ci container nginx:1.24            # Docker image CVE scan
strobes ci iac ./infra                     # IaC misconfiguration scan
strobes ci dast https://staging.myapp.com  # live web app testing
```

### `strobes ci sast` — Static Application Security Testing

Copies the source tree into a local sandbox, prompts the AI to analyze it for
injection flaws, auth issues, secrets, and unsafe patterns, and streams findings
with severity and fix guidance.

```bash
strobes ci sast .
strobes ci sast ./src --output sarif -o sast.sarif
strobes ci sast ~/myapp --fail-on high --timeout 600
strobes ci sast . --exclude "*.lock" --exclude "vendor/**" --max-mb 200
```

| Flag | Default | Description |
|------|---------|-------------|
| `<dir>` | `.` | Directory to scan |
| `--output` | `text` | Output format: `text`, `json`, `sarif` |
| `-o / --output-file` | — | Save results to a file |
| `--fail-on <SEVERITY>` | — | Exit 1 if any finding ≥ severity (`critical` / `high` / `medium` / `low`) |
| `--exclude <GLOB>` | — | Exclude file patterns (repeatable); `node_modules`, `.git`, binaries always excluded |
| `--max-mb <MB>` | `100` | Maximum sandbox size in MB |
| `--prompt <TEXT>` | — | Override the default SAST prompt |
| `--timeout <SECS>` | `600` | Abort if the AI has not finished |

---

### `strobes ci sca` — Software Composition Analysis

Parses all manifest and lock files in the directory, queries **OSV.dev** for
known CVEs (no API key required), builds the full transitive dependency graph,
then uses AI to determine which vulnerabilities are actually reachable in your
code — so only real risk is surfaced.

```bash
strobes ci sca .
strobes ci sca ~/myapp --output sarif -o sca.sarif
strobes ci sca . --skip-ai --min-severity medium
strobes ci sca . --fail-on high
```

**Supported ecosystems:**

| Language | Files parsed |
|----------|-------------|
| Python | `requirements.txt`, `Pipfile.lock`, `poetry.lock`, `pyproject.toml` |
| Node.js | `package-lock.json`, `yarn.lock`, `pnpm-lock.yaml` |
| Go | `go.sum`, `go.mod` |
| Rust | `Cargo.lock` |
| Ruby | `Gemfile.lock` |
| PHP | `composer.lock` |
| Java | `pom.xml` (Maven), `build.gradle` |
| .NET | `*.csproj`, `packages.lock.json`, `*.deps.json` |

| Flag | Default | Description |
|------|---------|-------------|
| `<dir>` | `.` | Directory to scan |
| `--output` | `text` | Output format: `text`, `json`, `sarif` |
| `-o / --output-file` | — | Save results to a file |
| `--fail-on <SEVERITY>` | — | Exit 1 if any finding ≥ severity |
| `--min-severity` | `low` | Minimum severity to include |
| `--skip-ai` | — | Skip AI reachability; report every CVE from OSV.dev |
| `--timeout <SECS>` | `600` | Abort AI analysis after this many seconds |

---

### `strobes ci container` — Docker Image Scanning

Pulls the image, creates a temporary container to extract the OS package
database (dpkg/apk) and any app-level manifests, queries OSV.dev for CVEs,
then uses AI reachability analysis. **Requires Docker.**

```bash
strobes ci container nginx:1.24
strobes ci container python:3.9-slim --skip-ai
strobes ci container myapp:latest --fail-on critical
strobes ci container ubuntu:20.04 --output sarif -o container.sarif
strobes ci container myapp:latest --platform linux/amd64
```

**Supported base images:** Debian/Ubuntu (dpkg), Alpine (apk), plus any
app-level language manifests found on the image filesystem.

| Flag | Default | Description |
|------|---------|-------------|
| `<image>` | — | Docker image to scan (e.g. `nginx:1.24`, `myapp:latest`) |
| `--output` | `text` | Output format: `text`, `json`, `sarif` |
| `-o / --output-file` | — | Save results to a file |
| `--fail-on <SEVERITY>` | — | Exit 1 if any finding ≥ severity |
| `--min-severity` | `low` | Minimum severity to include |
| `--skip-ai` | — | Skip AI analysis; report all CVEs directly |
| `--platform <PLATFORM>` | — | Target platform for multi-arch images (e.g. `linux/amd64`) |
| `--timeout <SECS>` | `600` | Abort AI analysis after this many seconds |

---

### `strobes ci iac` — Infrastructure-as-Code Scanning

Auto-detects all IaC files in the directory tree (by filename, extension, and
content sniffing), copies only those files into a sandbox, and uses AI to find
real misconfigurations — privilege escalation, open ports, missing encryption,
insecure defaults, and more.

```bash
strobes ci iac .
strobes ci iac ./infra --output sarif -o iac.sarif
strobes ci iac . --fail-on high
strobes ci iac . --only terraform --only kubernetes
```

**Supported IaC types:**

| Type | Files detected |
|------|---------------|
| Terraform | `*.tf`, `*.tfvars` |
| CloudFormation | `template.yaml`, `cloudformation*.yml`, SAM templates |
| Kubernetes | Pod, Deployment, Service, Ingress, Role, RBAC manifests |
| Helm | `Chart.yaml`, `values.yaml` + `templates/*.yaml` |
| Dockerfile | `Dockerfile`, `Dockerfile.*` |
| Docker Compose | `docker-compose.yml`, `docker-compose.yaml`, `compose.yaml` |
| GitHub Actions | `.github/workflows/*.yml` |
| Ansible | `playbook.yml`, `site.yml`, role `tasks/main.yml` |
| ARM Templates | `azuredeploy.json`, ARM JSON with `$schema` |

| Flag | Default | Description |
|------|---------|-------------|
| `<dir>` | `.` | Directory to scan |
| `--output` | `text` | Output format: `text`, `json`, `sarif` |
| `-o / --output-file` | — | Save results to a file |
| `--fail-on <SEVERITY>` | — | Exit 1 if any finding ≥ severity |
| `--only <TYPE>` | — | Restrict to one IaC type (repeatable). Values: `terraform`, `cloudformation`, `kubernetes`, `helm`, `dockerfile`, `compose`, `github-actions`, `ansible`, `arm` |
| `--timeout <SECS>` | `600` | Abort after this many seconds |

---

### `strobes ci dast` — Dynamic Application Security Testing

Actively probes a live URL via HTTP requests, browser navigation, and fuzzing.
No files are copied — the target must be reachable from this machine.

```bash
strobes ci dast http://localhost:5000
strobes ci dast https://staging.myapp.com --output sarif -o dast.sarif
strobes ci dast http://app.local --cookie "session=abc123" --fail-on high
strobes ci dast http://app.local --scope /api --scope /admin
strobes ci dast https://app.com --bearer "$TOKEN"
```

| Flag | Default | Description |
|------|---------|-------------|
| `<url>` | — | Target base URL to scan (required) |
| `--output` | `text` | Output format: `text`, `json`, `sarif` |
| `-o / --output-file` | — | Save results to a file |
| `--fail-on <SEVERITY>` | — | Exit 1 if any finding ≥ severity |
| `--cookie <COOKIE>` | — | Cookie header value for all requests (e.g. `session=abc; csrf=xyz`) |
| `--bearer <TOKEN>` | — | Bearer token for `Authorization` header |
| `--scope <PATH>` | — | Restrict crawl + testing to this path prefix (repeatable) |
| `--prompt <TEXT>` | — | Override the default DAST prompt |
| `--timeout <SECS>` | `900` | Abort if the scan has not finished |

---

### CI Integration

All scan types share a common set of CI-friendly features:

- **SARIF 2.1.0** output (`--output sarif`) — upload to GitHub Code Scanning,
  GitLab SAST, or any SARIF-aware platform
- **Exit-code gating** (`--fail-on <SEVERITY>`) — exit 1 when findings meet or
  exceed the threshold; exit 0 when clean
- **File output** (`-o <FILE>`) — write results to disk for artifact upload

```yaml
# .github/workflows/security.yml
name: Security scan
on: [push, pull_request]
jobs:
  sca:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: Install strobes
        run: curl -fsSL https://raw.githubusercontent.com/strobes-co/strobes-agents-cli/main/install.sh | bash
      - name: SCA — dependency scan
        env:
          STROBES_AI_BASE_URL:   ${{ secrets.STROBES_BASE_URL }}
          STROBES_AI_ORG_ID:     ${{ secrets.STROBES_ORG_ID }}
          STROBES_AI_MASTER_KEY: ${{ secrets.STROBES_MASTER_KEY }}
        run: strobes ci sca . --output sarif -o sca.sarif --fail-on critical
      - uses: github/codeql-action/upload-sarif@v3
        if: always()
        with:
          sarif_file: sca.sarif
  iac:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: Install strobes
        run: curl -fsSL https://raw.githubusercontent.com/strobes-co/strobes-agents-cli/main/install.sh | bash
      - name: IaC scan
        env:
          STROBES_AI_BASE_URL:   ${{ secrets.STROBES_BASE_URL }}
          STROBES_AI_ORG_ID:     ${{ secrets.STROBES_ORG_ID }}
          STROBES_AI_MASTER_KEY: ${{ secrets.STROBES_MASTER_KEY }}
        run: strobes ci iac . --output sarif -o iac.sarif --fail-on high
      - uses: github/codeql-action/upload-sarif@v3
        if: always()
        with:
          sarif_file: iac.sarif
```

---

## Chat

```bash
strobes                                  # start chatting (logs you in on first run)
strobes "find exposed admin panels on example.com"   # start with a prompt
strobes -c                               # continue the last chat
strobes -r                               # resume: opens the chat list (or -r <thread-id>)
strobes -p "summarize open findings"     # print the answer and exit — scriptable
cat scan.log | strobes -p "triage this"  # stdin is appended to the prompt
strobes -w <workspace-id> -m 18          # pick workspace / model for this run
```

The agent streams in your terminal and runs its tools (shell, code, browser)
on your machine. Type `/` for commands and `?` for shortcuts.

### Commands

| Command | Does |
|---------|------|
| `/help` | Commands and shortcuts |
| `/new` (`/clear`) | Start a new chat |
| `/resume` | Switch to another chat |
| `/workspace` | Switch or bind a workspace |
| `/model` | Choose the AI model |
| `/findings` · `/approvals` · `/files` | Browse the workspace |
| `/copy` · `/status` · `/thinking` · `/exit` | Copy transcript · where you are · show reasoning · quit |
| `/login` · `/logout` | Sign in through the browser (switch org/workspace) · sign out |
| `/jobs` | Local commands: running/background status, log tail, `x` to stop |
| `/browser` | The agent's local browser — `open <url>` to sign in, `show`/`hide`, `attach 9222`, `close` |
| `/permissions` | Toggle: confirm approval-gated actions yourself, or approve automatically. Saved, and followed by open chats and the desktop app |
| `/api [METHOD] <path> [json]` | Call the Strobes API from the chat |
| `/agent [id]` | Start a chat with a specialist (vuln triage, threat intel, AWS pentest, …) |
| `/attach <file>…` | Attach images, HAR files, Burp exports or logs to your next message |
| `/artifacts` · `get`/`open <path> [--pdf]` | Files this chat produced: list, save here, open |
| `/evidence <ev-id>…` | The request and response behind an `ev-…` id the agent cites |
| `/memory` · `search` · `add` · `rm` | Workspace memory (start a message with `#` to save a note) |
| `/creds <NAME> KEY=VALUE…` | Hand the agent a credential as `NAME_KEY` env vars, kept out of history (`/creds aws <id>` for stored ones) |
| `/runs` | List or cancel runs |
| `/schedule` · `add daily 09:00 <prompt>` | Recurring runs: list, add, `pause`/`resume`/`run`/`rm` |
| `/report` · `new [csv\|threat\|cve]` · `get <name>` | Workspace reports |
| `/fork [title]` · `/share` | Branch this chat · copy a link for a teammate |
| `/skills` · `show` · `push <dir>` · `enable`/`disable` | Local and organization skills |
| `/init` | Write a starter `STROBES.md` for this project |
| `/mcp` · `trust` · `reload` | MCP servers the agent can use from here |
| `/hooks` | Your scripts around the agent's local tool calls |
| `!<command>` | Run a shell command locally in the agent's sandbox |
| `@<file>` | Mention a file from the current folder (inserts its path) |

Agent skills (e.g. `/api-pentest`) appear in the same `/` menu after the built-ins.

### Keys

| Key | Action |
|-----|--------|
| `Enter` · `\`+`Enter` | Send · newline (also `Ctrl-J`, or Shift/Alt+Enter on kitty-protocol terminals) |
| `Esc` | Interrupt the agent · press twice to clear the prompt |
| `Ctrl-C` | Interrupt · clear the prompt · press twice to quit (`Ctrl-D` quits too) |
| `↑` / `↓` | Previous prompts (history is kept across sessions) |
| `PgUp` / `PgDn`, mouse wheel | Scroll the chat |
| Paste | Long pastes collapse to `[Pasted text #1 +40 lines]` and are sent in full |
| `Ctrl-O` | Expand tool output |
| `Ctrl-P` · `Ctrl-W` · `Ctrl-F` · `Ctrl-A` | Model · workspaces · findings · approvals |
| `Ctrl-R` | Search prompt history |
| `Ctrl-B` | Move the running local command to the background (the agent carries on) |
| `Ctrl-T` · `Ctrl-Y` · `Ctrl-S` | Thinking · copy transcript · select mode (`/markdown` toggles raw markdown) |

### Project instructions, local skills, MCP and hooks

Like Claude Code's `CLAUDE.md`, skills, `.mcp.json` and hooks:

- **`STROBES.md`** — scope, rules of engagement, test accounts. Read from your
  config dir and from the project root down to the current folder, and sent
  with every message (edits apply on the next turn). `/init` writes a starter.
- **Local skills** — `.strobes/skills/<slug>/SKILL.md` (front matter `name`,
  `description`) in the project, or `skills/` in the config dir. The agent sees
  them as `local:<slug>` and loads one on demand; the SKILL.md and its scripts
  stay on your machine. `/skills push <slug>` uploads one to the organization.
- **MCP servers** — `.mcp.json` (Claude Code's format, so existing files work),
  `.strobes/mcp.json`, or `mcp.json` in the config dir; stdio and streamable
  HTTP. Their tools reach the agent as `server · tool (MCP)` and run here.
  A project's servers start only after `/mcp trust` (they run commands from
  the repo); your own `mcp.json` is trusted.
- **Hooks** — `hooks.json` in the config dir or `.strobes/hooks.json`
  (trusted projects), in Claude Code's format. A `PreToolUse` hook that exits 2
  blocks the call and its stderr tells the agent why. So does one that can't be
  run or takes too long: a guard that isn't there lets nothing through. E.g.:

  ```json
  {"hooks": {"PreToolUse": [{"matcher": "Shell|Run code",
    "hooks": [{"type": "command", "command": "./scope-guard.sh"}]}]}}
  ```

**Strobes in other tools:** `strobes mcp serve` is an MCP server (workspaces,
findings, threads, `ask` the agent, read-only API), using this CLI's login:

```bash
claude mcp add strobes -- strobes mcp serve
```

### Local commands, background jobs and the browser

- Commands the agent runs on your machine stream their output live under the
  call. **Ctrl-B** moves a long one (a scan, a crawl) to the background: the
  agent gets the output so far plus the job's log file and carries on; **/jobs**
  lists them (x stops one). **Esc** stops the running command along with the turn.
- **/browser** shows the agent's local browser sessions and tabs.
  `/browser open https://target.example` opens it (visible) so you can sign in —
  the agent continues in that session. `show`/`hide` switch visible/headless,
  `attach 9222` drives your own Chrome, `close` stops it.

### Workspace files

Agents find the workspace at `~/.strobes/workspace` on your machine too. It is kept
in `workspaces/<id>` in the config dir:

- A workspace of up to 1,500 files and 200 MB is copied whole. Of a larger one, the
  files and folders a command names are fetched before it runs, and the agent is told
  that the rest isn't there. `~/.strobes/workspace-files.txt` lists every path.
- What a command changes is sent back when it ends. If the workspace got another
  version meanwhile, nothing is overwritten: yours stays here and the agent is told.
- Dotfiles and links are never sent, and deleting a file here doesn't delete it there.

### Many targets at once

```bash
strobes batch -f targets.txt -j 4 "Assess {target} for exposed admin panels" --out results/
```

Runs one agent per target, N at a time, with live progress; writes
`results/<target>.md` and a `results/index.md` summary (exit 1 if any failed).

### Strobes API

```bash
strobes api /cli/workspaces/ -q limit=5            # org-relative, auth filled in
strobes api -X POST /cli/threads/create/ -d '{"title":"x"}'
strobes api /v1/organizations/{org}/master_key/    # explicit path
```

The chat commands work from scripts too: `strobes agents`, `strobes skills
push ./my-skill`, `strobes memory search cors`, `strobes runs all`,
`strobes schedule add daily 09:00 "…"`, `strobes report new csv`,
`strobes artifacts <thread> get report.md`, `strobes evidence <thread> ev-…`,
`strobes mcp list`.

Other commands: `strobes status`, `strobes workspaces`, `strobes threads`,
`strobes bind --download`, `strobes pull`, `strobes export -w <id>`,
`strobes update`. `strobes chat` still opens the workspace → thread pickers.

**Browser setup:** `browser_*` tools need Google Chrome / Chromium — detected
automatically. Point at a non-standard install with `STROBES_AI_CHROME=/path/to/chrome`,
or set `STROBES_AI_BROWSER_AUTOINSTALL=1` to download Chrome for Testing on first use.

**Browser isolation:** parallel agents each get their own CDP tab within a
shared Chrome process per workspace.

**Models:** `/model` lists your org's models (custom ones included);
`/model sonnet`, `-m sonnet` or `-m 46` picks one by name or id. Models of Ollama and
LM Studio on this computer are in the list too (`-m gemma4`): agents then run on them,
for no credits, while the client or the desktop app is open here. They can only be
added from those two, and only you can use yours.

Another server with OpenAI's API, such as vLLM or llama.cpp, is added by address:
`strobes models add http://localhost:8000/v1`, or "Add a model server" in the app's
model menu. It asks for an API key, which stays in a private file on this computer.
`strobes models` lists what there is, and `strobes models remove <name>` takes one out.

### Credits & tokens

The line above the prompt shows elapsed time and tokens while the agent works;
the footer shows this chat's total credits. `/status` has the full breakdown.

---

## Workflows (`strobes workflow`)

Workflows take agents through a whole job, phase by phase. The server starts one
task after another; **their commands, browsers and files are on this computer**,
as with a chat. In a new workspace, the task that sets it up is finished first.

Something here has to stay open: this view or the desktop app, whichever you like.
Without either, the server pauses the workflow, and goes on with it when one is back.

```bash
# See the templates your org has (built-in + custom:)
strobes workflow templates

# Attach a template to a workspace, start it here, and open the
# live streaming TUI. Prompts for the workspace and any required variables.
strobes workflow attach --template web-pentest -v TARGET=https://example.com

# Start it without the view; it goes on while the desktop app is open
strobes workflow attach --template web-pentest -v TARGET=https://example.com --no-watch

# Re-open the live TUI for a workspace whose workflow is already running
strobes workflow watch --workspace <workspace-id>

# One-shot text status (scriptable)
strobes workflow status --workspace <workspace-id>
```

### The live TUI

`attach` (without `--no-watch`) and `watch` open the same view:

- **left** — the phase / task tree, updated from a 2s status poll
- **right** — details for the selected item, and for a *running* task the agent's
  live token / tool-call output, streamed over a pulse WebSocket to that task's
  thread (marked `● live`)
- **keys** — `↑↓` navigate · `Enter` open the task thread as a full chat ·
  `p` pause · `r` resume · `s` restart · `d` detach · `q` quit

### Workflow commands

| Command | What it does |
|---------|--------------|
| `strobes workflow templates` | List available templates (built-in and `custom:`) |
| `strobes workflow attach [--workspace W] [--template SLUG] [-v K=V…] [--no-watch]` | Attach a template, start it on this computer, open the live TUI |
| `strobes workflow watch [--workspace W]` | Open the live streaming TUI for a running workflow |
| `strobes workflow status [--workspace W]` | Print the current workflow status |
| `strobes workflow pause \| resume \| cancel [--workspace W]` | Control a running workflow |
| `strobes workflow restart [--workspace W] [--from-phase KEY]` | Restart from the start or a phase |
| `strobes workflow advance [--workspace W]` | Advance past a manual-gate phase |
| `strobes workflow detach [--workspace W] [-y]` | Cancel + remove the workflow from a workspace |
| `strobes workflow save --workspace W --name NAME` | Save the running workflow as a reusable `custom:` template |
| `strobes workflow delete-template <custom:slug>` | Delete a custom template |

Templates (their phases, tasks and required variables) are authored and stored
on the server, so a workflow behaves identically no matter which machine drives
it — there are no local YAML files to keep in sync.


## How it maps to the backend

| CLI piece | Backend counterpart |
|-----------|---------------------|
| MasterKey auth (`Authorization: token …`, WS `?api_key=`) | `MasterKeyAuthentication`, `channels_middleware` |
| `chat` stream | `PulseConsumer` (`ws/<org>/pulse/<thread>/`) |
| local tools (shell / code / browser) | `LocalProxyTool` + `tool.local_execute` events |
| workspaces · threads · history · files · findings · approvals · slash-commands | `cli_views` REST (MasterKey) |
| workflow templates + control | `cli_views` workflow REST → `WorkflowEngine` (server-side execution) |
| live task output | one pulse connection per *running* task thread (`ws/<org>/pulse/<thread>/`) |

## Project layout

```
src/
  lib.rs            the parts the desktop app shares (crate `strobes_core`)
  main.rs           clap commands + async entry point (ci scanning suite lives here)
  config.rs         profiles, secret storage, URL/path helpers
  auth.rs           browser sign-in
  wsync.rs          keeps the workspace's files in step with this machine
  api.rs            reqwest MasterKey REST client
  pulse.rs          pulse WebSocket client (flat StreamEvents, CLI_LOCAL tool dispatch)
  local.rs          local shell/code execution sandbox
  browser.rs        local Chrome automation (chromiumoxide); per-agent tab isolation
  markdown.rs       Markdown → ratatui Line renderer (headings, tables, code blocks)
  picker.rs         full-screen list selector widget
  app.rs            Ratatui chat app: transcript, overlays, slash popup, input, status
  remote_wf_tui.rs  Live workflow TUI: phase/task tree + per-task pulse
                    streaming (● live) + pause/resume/restart/detach controls

desktop/            the desktop app: Tauri (src-tauri/) and React (src/)
tests/              the file sync, against a stand-in server

assets/
  banner.png        README header banner (hex logo + feature badges)
  ws-arch.png       WebSocket architecture diagram
  ci-pipeline.png   CI scanning pipeline diagram
```

## Development

```bash
cargo test                      # unit tests, and the file sync
(cd desktop && npm test && cd src-tauri && cargo test)   # the desktop app
cargo run -- chat
cargo run -- ci sca .           # SCA scan of this repo
cargo run -- workflow templates       # list workflow templates
```

Pushing a `v*` tag releases the terminal client and the desktop app for every
platform. A pull request that touches the app builds its installers too: they are
under **Artifacts** of its "Desktop app" run.

## License

Proprietary — © Strobes Security.
