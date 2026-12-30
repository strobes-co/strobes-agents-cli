/** The app's commands (src-tauri/src/lib.rs), typed. The page has no other way out. */

import { Channel, invoke as call } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { explain, type Trouble } from './model/errors';
import type { Evidence } from './model/evidence';

/** Said when the server no longer takes the sign-in, whatever was asked. */
export const EXPIRED = 'strobes:expired';

export class Failure extends Error {
    constructor(readonly kind: Trouble, text: string) {
        super(text);
    }
}

async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
    try {
        return await call<T>(command, args);
    } catch (e) {
        if (typeof e !== 'string') throw e;
        const { kind, text } = explain(e);
        // Signing in: the key just typed is wrong, not the one in use.
        if (kind === 'expired' && command.startsWith('login')) throw new Failure('other', 'The server doesn’t accept this key for this organization.');
        if (kind === 'expired') window.dispatchEvent(new Event(EXPIRED));
        throw new Failure(kind, text);
    }
}

export interface ProfileInfo {
    name: string;
    host: string;
    /** Where it was signed in, with scheme and port. */
    url: string;
    email: string | null;
}

export interface Session {
    signedIn: boolean;
    current: string;
    orgId: string;
    profiles: ProfileInfo[];
    askApprovals: boolean;
    hasTools: boolean;
    hideBrowser: boolean;
    version: string;
}

/** Something the app needs from this computer. `ask`: nobody was asked yet, or it isn't installed. */
export interface Need {
    id: 'network' | 'notifications' | 'chrome' | 'tools';
    state: 'on' | 'off' | 'ask';
}

export interface Workspace {
    id: string;
    name: string;
    status: string;
    created_at: string | null;
    /** Unix seconds; 0 when it was never opened on this machine. */
    last_opened: number;
}

export interface Thread {
    id: string;
    title: string;
    status: string;
    created_at: string | null;
    updated_at: string | null;
    workspace_id?: string | null;
}

export interface Finding {
    id: number;
    title: string;
    severity: number;
    severity_label: string;
    state_label: string;
    cvss: number | null;
    asset: string | null;
    description: string;
    mitigation: string;
    created: string | null;
}

/** A host, app or repository the workspace is about. */
export interface Asset {
    id: number;
    name: string | null;
    type: number;
    typeLabel: string | null;
    target: string | null;
    sensitivity: number;
    sensitivityLabel: string | null;
    created: string | null;
}

export interface Approval {
    id: string;
    thread_id: string;
    module: string;
    summary: string;
    created_at: string | null;
}

export interface Credits {
    credits: number;
    tokens: number;
    runs: number;
}

export interface Workflow {
    workflowId: string;
    templateSlug: string | null;
    status: string;
    totalTasks: number;
    completedTasks: number;
    phases: { phaseKey: string; phaseName: string; order: number; status: string }[];
}

export interface Model {
    id: number;
    name: string;
}

/** A run that is going, anywhere in the organization. */
export interface Run {
    thread_id: string;
    workspace_id: string | null;
    status: string;
}

export interface FileEntry {
    name: string;
    path: string;
    isFolder: boolean;
    size: number;
}

export interface BrowserInfo {
    name: string;
    title: string;
    url: string;
}

export interface BrowserChoices {
    x: number;
    y: number;
    width: number;
    height: number;
    selected: number;
    options: { label: string; disabled: boolean }[];
}

export type BrowserView =
    | { kind: 'frame'; data: string; width: number; height: number }
    | { kind: 'page'; url: string; title: string }
    | { kind: 'dialog'; type: string; message: string; value: string }
    | { kind: 'dialogClosed' }
    | ({ kind: 'choices' } & BrowserChoices)
    | { kind: 'field'; type: string; value: string; min: string; max: string }
    | { kind: 'closed' };

export type BrowserInput =
    | { kind: 'mouse'; event: 'down' | 'up' | 'move'; x: number; y: number; button?: 'none' | 'left' | 'middle' | 'right'; buttons?: number; clicks?: number; modifiers?: number }
    | { kind: 'wheel'; x: number; y: number; dx: number; dy: number }
    | { kind: 'key'; down: boolean; key: string; code: string; keyCode: number; modifiers?: number }
    | { kind: 'text'; text: string }
    | { kind: 'paste' }
    | { kind: 'fit'; width: number; height: number }
    | { kind: 'choose'; index: number }
    | { kind: 'fill'; value: string }
    | { kind: 'copy'; cut: boolean }
    | { kind: 'answer'; accept: boolean; text: string }
    | { kind: 'go'; url: string }
    | { kind: 'back' | 'forward' | 'reload' };

export interface McpServer {
    name: string;
    runs: string;
    isRemote: boolean;
    secrets: string[];
    state: 'off' | 'starting' | 'ready' | 'failed' | 'untrusted' | 'signin';
    error: string;
    signedIn: boolean;
    tools: { name: string; description: string }[];
    canEdit: boolean;
}

/** Another agent on this computer that work can be handed to. */
export interface HandoffApp {
    id: string;
    label: string;
}

export interface Job {
    id: number;
    threadId: string;
    command: string;
    running: boolean;
    stopped: boolean;
    exit: number | null;
    seconds: number;
}

/** What a command is, whole. */
export interface Script {
    code: string;
    language: string;
    /** When it was asked for, in ms. */
    at: number;
}

/** A saved event, as the server keeps it. */
export interface SavedEvent {
    id: string;
    seq: number;
    ts: string | null;
    type: string;
    actor: string;
    agentName: string | null;
    taskId: string | null;
    runId?: string | null;
    payload: Record<string, unknown> | null;
}

export type ChatEvent = { threadId: string } & (
    | { kind: 'text'; thinking: boolean; taskId: string | null; text: string }
    | { kind: 'changed' | 'connected' | 'reconnecting' | 'detached' }
    | { kind: 'error'; message: string }
    | { kind: 'finished'; status: string }
);

export interface RunOptions {
    model: number | null;
    effort: string | null;
}

const list = <T>(what: string, workspaceId?: string) => invoke<T>('list', { what, workspaceId });

export const api = {
    session: () => invoke<Session>('session'),
    useProfile: (name: string) => invoke<Session>('use_profile', { name }),
    loginStart: (url: string) => invoke<{ link: string; code: string; interval: number }>('login_start', { url }),
    loginPoll: () => invoke<Session | null>('login_poll'),
    loginCancel: () => invoke<void>('login_cancel'),
    loginKey: (url: string, orgId: string, key: string) => invoke<Session>('login_key', { url, orgId, key }),
    signOut: () => invoke<Session>('sign_out'),
    setAskApprovals: (ask: boolean) => invoke<Session>('set_ask_approvals', { ask }),
    setHideBrowser: (hide: boolean) => invoke<Session>('set_hide_browser', { hide }),

    workspaces: () => invoke<Workspace[]>('workspaces'),
    createWorkspace: (name: string) => invoke<string>('create_workspace', { name }),
    openedWorkspace: (workspaceId: string) => invoke<void>('opened_workspace', { workspaceId }),
    threads: (ws: string) => list<Thread[]>('threads', ws),
    findings: (ws: string) => list<Finding[]>('findings', ws),
    approvals: (ws: string) => list<Approval[]>('approvals', ws),
    credits: (ws: string) => list<Credits>('credits', ws),
    workflow: (ws: string) => list<Workflow | null>('workflow', ws),
    models: () => list<{ default_id: number | null; models: Model[] }>('models'),
    runs: () => list<{ runs: Run[] }>('runs').then((r) => r.runs),
    recent: () => list<Thread[]>('recent'),

    assets: (workspaceId: string) => invoke<Asset[]>('assets', { workspaceId }),
    /** Its evidence as written, which the list leaves out. */
    findingEvidence: (findingId: number) => invoke<string>('finding_evidence', { findingId }),
    /** What the ids name; those that name nothing are left out. */
    evidence: (workspaceId: string, refs: string[]) => invoke<{ evidence: Record<string, Evidence> }>('evidence', { workspaceId, refs }),
    files: (workspaceId: string, folder: string) => invoke<FileEntry[]>('files', { workspaceId, folder }),
    readFile: (workspaceId: string, path: string) => invoke<string | null>('read_file', { workspaceId, path }),
    revealFile: (workspaceId: string, path: string) => invoke<void>('reveal_file', { workspaceId, path }),
    upload: (workspaceId: string, name: string, data: string) => invoke<string>('upload', { workspaceId, name, data }),
    browsers: (workspaceId: string) => invoke<BrowserInfo[]>('list_browsers', { workspaceId }),
    /** Shows a browser until the returned function is called. */
    browserWatch: (id: string, workspaceId: string, name: string, onView: (view: BrowserView) => void) => {
        const channel = new Channel<BrowserView>();
        channel.onmessage = onView;
        const started = invoke<void>('browser_watch', { id, workspaceId, name, onView: channel });
        return { started, stop: () => void started.catch(() => undefined).then(() => invoke<void>('browser_unwatch', { id })).catch(() => undefined) };
    },
    browserInput: (id: string, input: BrowserInput) => invoke<void>('browser_input', { id, input }).catch(() => undefined),
    browserShow: (workspaceId: string, name: string) => invoke<void>('browser_show', { workspaceId, name }),
    /** Each name is a browser of its own, with its own sign-ins. Gives the name it goes by. */
    browserOpen: (workspaceId: string, name: string) => invoke<string>('browser_open', { workspaceId, name }),
    browserSaved: (workspaceId: string) => invoke<string[]>('browser_saved', { workspaceId }),
    browserClose: (workspaceId: string, name: string) => invoke<void>('browser_close', { workspaceId, name }),

    threadEvents: (threadId: string, afterSeq: number) =>
        invoke<SavedEvent[]>('thread_events', { threadId, afterSeq }),
    startTask: (workspaceId: string, text: string, run: RunOptions) =>
        invoke<string>('start_task', { workspaceId, text, ...run }),
    sendMessage: (workspaceId: string, threadId: string, title: string, text: string, run: RunOptions) =>
        invoke<void>('send_message', { workspaceId, threadId, title, text, ...run }),
    runHere: (workspaceId: string, threadId: string, title: string) =>
        invoke<void>('run_here', { workspaceId, threadId, title }),
    attached: () => invoke<string[]>('attached'),
    stopTask: (workspaceId: string, threadId: string) => invoke<void>('stop_task', { workspaceId, threadId }),
    resumeRun: (runId: string) => invoke<void>('resume_run', { runId }),
    openTaskOnWeb: (threadId: string) => invoke<void>('open_task_on_web', { threadId }),
    stopAll: (workspaceId: string) => invoke<void>('stop_all', { workspaceId }),
    decideApproval: (workspaceId: string, threadId: string, approvalId: string, approve: boolean) =>
        invoke<void>('decide_approval', { workspaceId, threadId, approvalId, approve }),
    answer: (threadId: string, interruptId: string, response: Record<string, unknown>) =>
        invoke<void>('answer', { threadId, interruptId, response }),
    workflowAction: (workspaceId: string, action: 'pause' | 'resume' | 'cancel') =>
        invoke<void>('workflow_action', { workspaceId, action }),

    mcpList: () => invoke<McpServer[]>('mcp_list'),
    mcpAdd: (name: string, entry: Record<string, unknown>) => invoke<McpServer[]>('mcp_add', { name, entry }),
    mcpAddJson: (json: string) => invoke<McpServer[]>('mcp_add_json', { json }),
    mcpRemove: (name: string) => invoke<McpServer[]>('mcp_remove', { name }),
    mcpEnable: (name: string, enabled: boolean) => invoke<McpServer[]>('mcp_enable', { name, enabled }),
    /** Opens the server's page in the browser; ends once the person is done there. */
    mcpSignIn: (name: string) => invoke<McpServer[]>('mcp_sign_in', { name }),
    mcpSignInCancel: () => invoke<void>('mcp_sign_in_cancel'),
    mcpSignOut: (name: string) => invoke<McpServer[]>('mcp_sign_out', { name }),
    hasProgram: (name: string) => invoke<boolean>('has_program', { name }),
    mcpRestart: () => invoke<McpServer[]>('mcp_restart'),
    mcpImportable: () => invoke<{ name: string; runs: string }[]>('mcp_importable'),
    mcpImport: (names: string[]) => invoke<McpServer[]>('mcp_import', { names }),

    handoffApps: () => invoke<HandoffApp[]>('handoff_apps'),
    openTaskIn: (target: string, workspaceId: string, threadId: string, title: string) =>
        invoke<void>('open_task_in', { target, workspaceId, threadId, title }),
    fixFindingIn: (target: string, workspaceId: string, findingId: number) =>
        invoke<void>('fix_finding_in', { target, workspaceId, findingId }),
    codeFolder: (workspaceId: string) => invoke<string | null>('code_folder', { workspaceId }),
    chooseCodeFolder: (workspaceId: string) => invoke<string | null>('choose_code_folder', { workspaceId }),

    jobs: () => invoke<Job[]>('jobs'),
    jobOutput: (id: number) => invoke<string[]>('job_output', { id }),
    jobScript: (id: number) => invoke<Script | null>('job_script', { id }),
    jobStop: (id: number) => invoke<boolean>('job_stop', { id }),
    openLink: (url: string) => invoke<void>('open_link', { url }),
    openFolder: (workspaceId: string) => invoke<void>('open_folder', { workspaceId }),
    setupCheck: () => invoke<Need[]>('setup_check'),
    setupAsk: (id: Need['id']) => invoke<void>('setup_ask', { id }),
    setupOpen: (id: Need['id']) => invoke<void>('setup_open', { id }),
    setBadge: (count: number) => invoke<void>('set_badge', { count }),
};

export const onChat = (handler: (event: ChatEvent) => void) => listen<ChatEvent>('chat', (e) => handler(e.payload));

/** What went wrong, for a person: commands reject with a plain string. */
export const errorText = (e: unknown): string =>
    typeof e === 'string' ? e : e instanceof Error ? e.message : 'Something went wrong.';
