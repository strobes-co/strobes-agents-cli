# Strobes desktop

The agents CLI with a window: workspaces, live tasks, approvals, findings, and
the commands agents run on this computer.

It is a [Tauri](https://tauri.app) app. The Rust side (`src-tauri/`) uses
`strobes_core`, the same code as the terminal client; the page (`src/`) is React
in the Carbon Design System: Gray 100 and White themes, IBM Plex, square corners,
Carbon's icons and motion curves. Colours are Carbon's tokens (`src/tokens.css`,
written by `node scripts/tokens.mjs`); controls are in `src/ui/kit.tsx`.

```bash
npm install
npm run tauri dev             # run it
npm run tauri build           # app and installer, in src-tauri/target/release/bundle
npm test                      # the page's logic
(cd src-tauri && cargo test)  # the backend, against a stand-in server
```

Needs Rust and Node 22 or later; on Linux also
[Tauri's packages](https://tauri.app/start/prerequisites/#linux).

## Giving it to others

`.github/workflows/desktop.yml` builds the installers for macOS, Windows and Linux:
for each pull request that touches the app (Artifacts of the run) and for each
release. By hand, on a Mac:

```bash
rustup target add x86_64-apple-darwin
npm run tauri build -- --target universal-apple-darwin   # Apple silicon and Intel
```

A build is signed only for the Mac it is made on (`signingIdentity: "-"`). Macs that
download it will refuse to open it until it is signed with a Developer ID and
notarized by Apple: set `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`,
`APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD` and `APPLE_TEAM_ID` (as
secrets of the repository, for the workflow), and
[Tauri does both](https://tauri.app/distribute/sign/macos/).

### Updates

Installed apps look for a new version themselves (`src-tauri/src/updates.rs`): they read
`latest.json` of the latest release, fetch the installer in the background and install it
when the person quits, or restarts for it. Settings turn that off. Where an administrator
has to allow it (`.deb`, `.msi`, an Applications folder one may not write to) it waits for
"Restart to update".

An app takes only what was signed with the key whose public half is in `tauri.conf.json`.
Releases are signed with two secrets of the repository: `TAURI_SIGNING_PRIVATE_KEY` and
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Without them a release is built as ever, but
installed apps don't find it. **Keep the key and its password safe: without them the apps
that are out there can never be updated again.**

To release, raise the version in `src-tauri/tauri.conf.json` and both `Cargo.toml`, and
push the tag `v<version>`. A tag that says something else is refused.

On a Mac an app without a Developer ID is a new one to the system with each version, so
it asks for its permissions again.

## How it behaves

- **Sign-in is shared with the terminal** (same `config.json`). Which
  organization the window shows is its own choice, kept in `desktop.json`.
- **Opening a task only watches it.** Its saved events are read; no connection
  is made. This computer runs a task's commands, and approves its actions when
  "Ask before actions" is off, only after you start the task, send it a message,
  or click "Run here". The task is let go shortly after its run ends.
- **A command runs once per computer**, also when the same task is open in a
  terminal (`claims/` in the config folder). Terminals older than this change
  don't know about claims.
- **Commands run in the workspace's folder**, `workspaces/<id>` in the config
  folder, kept in step with the server (`src/wsync.rs`): a small workspace whole, of
  a large one what commands name.
- **Shell, code and browser are this computer's.** Tasks started or continued
  here run their commands locally, and agents drive a Chrome on this machine.
  It has no window of its own unless Settings say so: the Browser panel shows it
  live and passes clicks and typing on. It is found by the debugging port Chrome
  writes into its profile (`homes/<workspace>/.strobes/browsers`).
- **A Mac is set up once**: the first window asks for the local network and
  notifications, and shows whether Chrome and the security tools are there
  (`src-tauri/src/setup.rs`; again from Settings). macOS asks about Desktop, Documents
  and Downloads by itself, when a task names one. macOS ties what is allowed
  to the signature, so a build without a Developer ID asks again after each update.
- **Each browser is a Chrome of its own**, by name, with its own sign-ins: one per
  account, side by side. An agent told the name works in that one.
- **Browse** (Connections) offers vendors' own MCP servers with what each needs
  (`src/model/market.ts`): read-only where there is a choice, local ones in a fixed
  version. Hosted servers can sign people in through the browser (`src/mcp_auth.rs`
  of the CLI; `strobes mcp login <name>`); tokens are kept in `mcp-auth.json`,
  readable by the user only, and sent only to the address they were given for.
- **Models on this computer** (Ollama, LM Studio) are in the model menu, and agents run
  on them for no credits. The server can't reach this computer, so the app keeps a
  connection open to it and asks the model itself (`src/local_models.rs` of the CLI);
  there is no address, key or port to set up. The first time one is picked it is loaded
  to find the most it can read at once here; agents need 64k tokens. A task on such a
  model calls no other: while this computer is away it waits ten minutes, then pauses
  to be resumed. Only the person who picked it can use it. What agents read and write
  still passes through the server.
- **HTTP history** is one list: what this computer recorded, from
  `homes/<workspace>/.strobes/evidence/http_history.jsonl`, and the workspace's shared
  table. Every browser in the app is recorded, whoever drives it
  (`src-tauri/src/recorder.rs`). The proxy (`src-tauri/src/proxy.rs`) records any other
  program that is pointed at it, for one workspace at a time. It is off until turned on,
  listens on this computer only unless other devices are let in, and reads HTTPS for
  programs that trust its certificate; the certificate's key stays in `proxy/` in the
  config folder. It accepts any certificate of a server, as testing tools do. The file
  holds sessions and passwords as they were sent: treat it as sensitive.
- **Android** is a rooted phone in a virtual machine, from
  [strobes-android-sandbox](https://github.com/strobes-co/strobes-android-sandbox): about
  1.2 GB, downloaded once and checked against the hash in `src-tauri/src/android.rs`.
  To move to another release, change `VERSION` and `MANIFEST` there. It needs a computer
  that can run virtual machines. Agents reach it through Strobes Bridge, as a test device of the
  organization, and can start it with `android_start`.
- **MCP servers** (Connections) are the CLI's own `mcp.json`, in Claude Code's
  format. The page sees the names of variables and headers, never their values.
- **Open in** hands a task to Claude Code, Codex, Gemini CLI, Cursor CLI, OpenCode
  or the terminal client, whichever are installed. **Fix with** does the same for a
  finding, in the folder with the code, which is asked for once per workspace. Both
  write a Markdown file to `handoffs/` in the config folder and open a terminal; the
  agent is told to treat its contents as information, since it quotes targets.
  Secrets that can be told by name or shape are left out (`src-tauri/src/handoff.rs`);
  no filter finds them all, so treat these files as sensitive.
- **Files added to a message** go to `uploads/` in the workspace, under a free
  name. Files agents made are shown as text or in the Finder, never opened.
- **The page never gets the API key.** It can only call the commands listed in
  `src-tauri/src/lib.rs`. What agents write is shown without HTML or pictures,
  and links open in the browser.
- **On a Mac, closing the window** keeps running tasks going and says so once; with
  none running it quits the app. Quitting stops the commands running here.
