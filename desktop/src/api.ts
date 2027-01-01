/** The app's commands (src-tauri/src/lib.rs), typed. The page has no other way out. */

import { Channel, invoke as call, type InvokeArgs, type InvokeOptions } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { explain, type Trouble } from './model/errors';
import type { Evidence } from './model/evidence';
import type { WorkflowSpec } from './model/library';
import type { TableRow } from './model/traffic';

/** Said when the server no longer takes the sign-in, whatever was asked. */
export const EXPIRED = 'strobes:expired';

export class Failure extends Error {
    constructor(readonly kind: Trouble, text: string) {
        super(text);
    }
}

async function invoke<T>(command: string, args?: InvokeArgs, options?: InvokeOptions): Promise<T> {
    try {
        return await call<T>(command, args, options);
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
    /** New versions of the app come by themselves. */
    updatesItself: boolean;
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

/** How a finding is reproduced, and what proves it. */
export interface Proof {
    steps: string;
    evidence: string;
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
    /** Not said by an older server. */
    runsOn?: 'computer' | 'other' | 'cloud';
    /** Paused because its computer was away. */
    isAway?: boolean;
    /** The task that sets the workspace up, while this waits for it, and how that is. */
    setupThreadId?: string;
    setupStatus?: string;
}

export interface Model {
    id: number;
    name: string;
}

/** One on this computer; it has an id once it was picked. */
export interface LocalModel {
    name: string;
    id: number | null;
    runner: 'ollama' | 'lmstudio' | 'server' | null;
    /** Why agents can't run on it now. */
    problem: string | null;
    /** A server that was added, and taken out again. */
    isRemoved?: boolean;
}

/** A model server of the person's own; its key stays with the app's core. */
export interface ModelServer {
    name: string;
    hasKey: boolean;
}

export interface LookedAt {
    url: string;
    models: { model: string; context: number | null }[];
    /** Its models are listed without being added. */
    is: 'Ollama' | 'LM Studio' | null;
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

export interface TableInfo {
    id: string;
    name: string;
    description: string | null;
    columns: Record<string, { type?: string }> | null;
    rowCount: number;
    updatedAt: string | null;
}

/** Which workspace it records for. */
export interface ProxyStatus {
    workspaceId: string;
    address: string;
    /** Other devices on the network can use it. */
    isShared: boolean;
}

export interface Learning {
    id: string;
    title: string;
    content: string;
    learning_type: string | null;
    category: string | null;
    tags: string[];
    source: string | null;
    is_pinned: boolean | null;
    created: string | null;
}

export interface PathHop {
    node_id: string;
    role: string;
    label: string;
    note: string;
    edge_label: string;
    is_crown_jewel: boolean;
    description: string;
    finding_id: number | null;
    asset_id: number | null;
}

export interface AttackPath {
    id: string;
    name: string;
    description: string;
    justification: string;
    severity: string;
    status: string;
    risk_score: number | null;
    techniques: string[];
    created_at: string | null;
    chain: PathHop[];
}

export interface Artifact {
    threadId: string;
    task: string;
    path: string;
    name: string;
    size: number | null;
    modified: string | null;
    kind: string;
}

export interface Skill {
    id: string | null;
    slug: string;
    name: string;
    description: string;
    source: 'system' | 'org';
    status: string;
    version: number | null;
    enabled_in_workspace?: boolean | null;
}

export interface SkillDetail extends Skill {
    instructions: string;
    /** Its whole SKILL.md; not from older servers, and never of Strobes' own. */
    content?: string;
    files: { path: string; size: number | null }[];
    updated_at: string | null;
}

export interface Template {
    slug: string;
    name: string;
    description: string;
    version: string;
    phaseCount: number;
    requiredVariables: string[];
    phases: { key: string; name: string; order: number; taskCount: number }[];
}

export interface WorkspaceSettings {
    name: string;
    description: string;
    scope: string;
    custom_instructions: string;
    supervisor_mode: 'user' | 'auto';
    tags: string[];
    default_model_id: number | null;
    default_reasoning_effort: string | null;
    can_edit: boolean;
}

export interface AiSettings {
    budget: { default_workspace_credits: number | null; default_task_credits: number | null; hard_stop_workspace: boolean; hard_stop_task: boolean };
    models: { default_model_id: number | null; sub_agent_model_id: number | null; default_reasoning_effort: string | null; sub_agent_reasoning_effort: string | null };
}

export interface SlashCommand {
    name: string;
    description: string;
    argument_hint: string;
    source: string;
}

export type AndroidStatus = { error: string } & (
    | { state: 'unsupported'; why: string; help: string }
    | { state: 'missing'; size: number }
    | { state: 'getting'; done: number; total: number }
    | { state: 'off' }
    | { state: 'starting'; seconds: number; isFirst: boolean }
    | { state: 'on'; port: number; agents: { state: 'connecting' } | { state: 'ready'; deviceId: string } | { state: 'failed'; why: string } }
);

/** `x` and `y` from 0 to 1. */
export type AndroidInput =
    | { kind: 'touch'; phase: 'down' | 'move' | 'up'; x: number; y: number }
    | { kind: 'key'; down: boolean; code: string }
    | { kind: 'text'; text: string }
    | { kind: 'paste' | 'back' | 'home' | 'recents' };

export type AndroidView = { kind: 'frame'; data: string; width: number; height: number } | { kind: 'closed' };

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

/** Stands for a token or key, which never comes to the page. */
export const KEPT = '•••';

export interface McpForm {
    isRemote: boolean;
    /** The command and its arguments, or only the address. */
    words: string[];
    names: string[];
    /** The address has a part that isn't shown, as it can be a key. */
    isAddressCut: boolean;
}

/** Another agent on this computer that work can be handed to. */
export interface HandoffApp {
    id: string;
    label: string;
}

export interface Job {
    id: number;
    threadId: string;
    workspaceId: string | null;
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
    | { kind: 'error' | 'waiting'; message: string }
    | { kind: 'finished'; status: string }
);

export interface RunOptions {
    model: number | null;
    effort: string | null;
}

/** See src-tauri/src/library.rs. */
const ask = <T>(what: string, more: Record<string, unknown> = {}) => invoke<T>('library', { ask: { what, ...more } });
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
    setUpdatesItself: (on: boolean) => invoke<Session>('set_updates_itself', { on }),
    updateState: () => invoke<UpdateState>('update_state'),
    lookForUpdate: () => invoke<UpdateState>('update_look'),
    /** False when something runs here that this would end, unless `isSure`. */
    restartToUpdate: (isSure: boolean) => invoke<boolean>('update_restart', { isSure }),

    workspaces: () => invoke<Workspace[]>('workspaces'),
    createWorkspace: (name: string) => invoke<string>('create_workspace', { name }),
    openedWorkspace: (workspaceId: string) => invoke<void>('opened_workspace', { workspaceId }),
    threads: (ws: string) => list<Thread[]>('threads', ws),
    findings: (ws: string) => list<Finding[]>('findings', ws),
    approvals: (ws: string) => list<Approval[]>('approvals', ws),
    credits: (ws: string) => list<Credits>('credits', ws),
    workflow: (ws: string) => list<Workflow | null>('workflow', ws),
    localModels: () => invoke<LocalModel[]>('local_models'),
    modelServers: () => invoke<ModelServer[]>('model_servers'),
    lookAtModelServer: (url: string, key: string) => invoke<LookedAt>('look_at_model_server', { url, key }),
    addModelServer: (url: string, key: string, model: string, context: number | null) => invoke<string | null>('add_model_server', { url, key, model, context }),
    removeModelServer: (name: string) => invoke<ModelServer[]>('remove_model_server', { name }),
    useLocalModel: (name: string) => invoke<number>('use_local_model', { name }),
    models: () => list<{ default_id: number | null; models: Model[] }>('models'),
    runs: () => list<{ runs: Run[] }>('runs').then((r) => r.runs),
    recent: () => list<Thread[]>('recent'),

    assets: (workspaceId: string) => invoke<Asset[]>('assets', { workspaceId }),
    /** Its evidence as written, which the list leaves out. */
    findingEvidence: (findingId: number) => invoke<Proof>('finding_evidence', { findingId }),
    /** What the ids name; those that name nothing are left out. */
    evidence: (workspaceId: string, refs: string[]) => invoke<{ evidence: Record<string, Evidence> }>('evidence', { workspaceId, refs }),
    files: (workspaceId: string, folder: string) => invoke<FileEntry[]>('files', { workspaceId, folder }),
    /** As a data URL; null when it isn't a picture that can be shown. */
    readPicture: (workspaceId: string, path: string) => invoke<string | null>('read_picture', { workspaceId, path }),
    readFile: (workspaceId: string, path: string) => invoke<string | null>('read_file', { workspaceId, path }),
    revealFile: (workspaceId: string, path: string) => invoke<void>('reveal_file', { workspaceId, path }),
    /** Without a folder, where agents look for what a message mentions. */
    upload: (workspaceId: string, name: string, data: string, folder?: string) => invoke<string>('upload', { workspaceId, name, data, folder }),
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

    tables: (workspaceId: string) => ask<TableInfo[]>('tables', { workspaceId }),
    rows: (workspaceId: string, tableId: string, offset: number, limit: number) => ask<{ rowCount: number; rows: TableRow[] } | null>('rows', { workspaceId, tableId, offset, limit }),
    /** Saves it in Downloads; gives its path. */
    saveTable: (workspaceId: string, tableId: string, name: string, format: 'csv' | 'json') => ask<string>('saveTable', { workspaceId, tableId, name, format }),
    /** The history kept on this computer: the newest before a place in it, or what came after one. */
    localRows: (workspaceId: string, before: number | null, after: number | null) => invoke<{ rows: TableRow[]; start: number; end: number }>('history_page', { workspaceId, before, after }),
    proxyStatus: () => invoke<ProxyStatus | null>('proxy_status'),
    proxyStart: (workspaceId: string, isShared: boolean) => invoke<ProxyStatus>('proxy_start', { workspaceId, isShared }),
    proxyStop: () => invoke<void>('proxy_stop'),
    proxyCertificate: () => invoke<string>('proxy_certificate'),
    learnings: (workspaceId: string, query: string) => ask<Learning[]>('learnings', { workspaceId, query }),
    addLearning: (workspaceId: string, title: string, content: string) => ask<Learning>('addLearning', { workspaceId, title, content }),
    deleteLearning: (workspaceId: string, id: string) => ask<unknown>('deleteLearning', { workspaceId, id }),
    attackPaths: (workspaceId: string) => ask<{ paths: AttackPath[]; total: number }>('attackPaths', { workspaceId }),
    artifacts: (workspaceId: string) => ask<Artifact[]>('artifacts', { workspaceId }),
    /** null when it isn't text. */
    readArtifact: (threadId: string, path: string) => ask<string | null>('readArtifact', { threadId, path }),
    saveArtifact: (threadId: string, path: string) => ask<string>('saveArtifact', { threadId, path }),
    showDownload: (path: string) => invoke<void>('show_download', { path }),
    skills: (workspaceId: string | null) => ask<Skill[]>('skills', { workspaceId }),
    skill: (slug: string) => ask<SkillDetail>('skill', { slug }),
    checkSkill: (content: string) => ask<{ is_valid: boolean; errors: string[]; warnings: string[] }>('checkSkill', { content }),
    createSkill: (slug: string, content: string) => ask<unknown>('createSkill', { slug, content }),
    updateSkill: (slug: string, content: string) => ask<unknown>('updateSkill', { slug, content }),
    deleteSkill: (slug: string) => ask<unknown>('deleteSkill', { slug }),
    enableSkill: (workspaceId: string, slug: string, on: boolean) => ask<unknown>('enableSkill', { workspaceId, slug, on }),
    slashCommands: () => invoke<SlashCommand[]>('slash_commands'),
    templates: () => ask<Template[]>('templates'),
    template: (slug: string) => ask<WorkflowSpec>('template', { slug }),
    saveTemplate: (spec: WorkflowSpec, overwrite: string | null) => ask<string>('saveTemplate', { spec, overwrite }),
    deleteTemplate: (slug: string) => ask<unknown>('deleteTemplate', { slug }),
    runTemplate: (workspaceId: string, slug: string, name: string, variables: Record<string, string>) => ask<unknown>('runTemplate', { workspaceId, slug, name, variables }),
    skipSetup: (workspaceId: string) => ask<unknown>('skipSetup', { workspaceId }),
    agents: () => ask<{ id: string; name: string; description: string }[]>('agents'),
    workspaceSettings: (workspaceId: string) => ask<WorkspaceSettings>('workspaceSettings', { workspaceId }),
    changeWorkspace: (workspaceId: string, changes: Partial<WorkspaceSettings>) => ask<WorkspaceSettings>('changeWorkspace', { workspaceId, changes }),
    aiSettings: () => ask<AiSettings>('aiSettings'),
    changeAi: (changes: { budget?: Partial<AiSettings['budget']>; models?: Partial<AiSettings['models']> }) => ask<AiSettings>('changeAi', { changes }),

    androidStatus: () => invoke<AndroidStatus>('android_status'),
    /** Downloads it and starts it. */
    androidGet: () => invoke<void>('android_get'),
    androidStart: () => invoke<void>('android_start'),
    androidCancel: () => invoke<void>('android_cancel').catch(() => undefined),
    androidStop: () => invoke<void>('android_stop'),
    androidReset: () => invoke<void>('android_reset'),
    androidRemove: () => invoke<void>('android_remove'),
    /** Tries again to let agents use it. */
    androidConnect: () => invoke<void>('android_connect'),
    androidWatch: (id: string, onView: (view: AndroidView) => void) => {
        const channel = new Channel<AndroidView>();
        channel.onmessage = onView;
        const started = invoke<void>('android_watch', { id, onView: channel });
        return { started, stop: () => void started.catch(() => undefined).then(() => invoke<void>('android_unwatch', { id })).catch(() => undefined) };
    },
    androidInput: (input: AndroidInput) => invoke<void>('android_input', { input }).catch(() => undefined),
    /** Asks for a file; false when none was chosen. */
    androidInstall: () => invoke<boolean>('android_install'),
    androidInstallDropped: (kind: string, bytes: ArrayBuffer) => invoke<void>('android_install_dropped', bytes, { headers: { kind } }),

    threadEvents: (threadId: string, afterSeq: number) =>
        invoke<SavedEvent[]>('thread_events', { threadId, afterSeq }),
    startTask: (workspaceId: string, text: string, run: RunOptions) =>
        invoke<string>('start_task', { workspaceId, text, ...run }),
    sendMessage: (workspaceId: string, threadId: string, title: string, text: string, run: RunOptions) =>
        invoke<void>('send_message', { workspaceId, threadId, title, text, ...run }),
    runHere: (workspaceId: string, threadId: string, title: string) =>
        invoke<void>('run_here', { workspaceId, threadId, title }),
    attached: () => invoke<string[]>('attached'),
    /** Its commands run in another program on this computer, such as a terminal. */
    runsBeside: (threadId: string) => invoke<boolean>('runs_beside', { threadId }),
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
    /** What its form shows. Values of secrets are `KEPT` instead. */
    mcpForm: (name: string) => invoke<McpForm>('mcp_form', { name }),
    /** `KEPT` in it stands for what was there. */
    mcpChange: (name: string, entry: Record<string, unknown>) => invoke<McpServer[]>('mcp_change', { name, entry }),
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
    /** null on pages other than a task's. */
    taskOnScreen: (threadId: string | null) => invoke<void>('task_on_screen', { threadId }),
    /** The task of a notification that was clicked, once. */
    taskToOpen: () => invoke<{ workspaceId: string; threadId: string } | null>('task_to_open'),
    setBadge: (count: number) => invoke<void>('set_badge', { count }),
};

export const onChat = (handler: (event: ChatEvent) => void) => listen<ChatEvent>('chat', (e) => handler(e.payload));

/** What went wrong, for a person: commands reject with a plain string. */
export const errorText = (e: unknown): string =>
    typeof e === 'string' ? e : e instanceof Error ? e.message : 'Something went wrong.';

export type UpdateState =
    | { state: 'idle' | 'checking' | 'latest' }
    | { state: 'fetching'; version: string; percent: number | null }
    | { state: 'ready'; version: string; byItself: boolean }
    | { state: 'failed'; message: string };
export const onUpdate = (handler: (update: UpdateState) => void) => listen<UpdateState>('update', (e) => handler(e.payload));

export const onOpenTask = (handler: () => void) => listen('open-task', handler);
