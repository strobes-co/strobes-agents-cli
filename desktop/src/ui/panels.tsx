/** The side panel: what waits, agents, workflow, browsers, files, commands, usage. */

import {
    Add, ArrowLeft, ChevronRight, Close, Document, Flow, Folder, FolderOpen, Laptop, Maximize, Meter, Minimize, Mobile, Notification, Plug, Screen, Search, Settings, StopFilledAlt, Task, Terminal,
} from '@carbon/icons-react';
import { AnimatePresence, LayoutGroup, motion } from 'motion/react';
import React, { useEffect, useRef, useState } from 'react';
import { api, type AndroidStatus, type BrowserInfo, type FileEntry, type Job, type Script } from '../api';
import { duration, isOpen, shortAge, stateOf, taskTitle, type TaskRow, type TaskState } from '../model/tasks';
import { commandTitle, failureLine, languageName, stripAnsi } from '../model/tools';
import Boundary from './boundary';
import AndroidPanel from './android';
import Artifacts from './library/artifacts';
import BrowserPanel from './browser';
import Connections from './connections';
import { Button, Confirm, Count, cx, Fold, IconButton, Segments, Spinner, StateMark, type Ask } from './kit';
import { isPicture, Picture } from './picture';
import { fade, move, slide } from './motion';
import { CodeBlock, Coloured, CopyButton } from './code';
import Md from './markdown';
import { RequestActions } from './request-bar';
import { useToasts } from './toasts';
import { Loading } from './turns';
import type { WorkspaceData } from './use-workspace';
import { RUNS_ON, isSetupGoing, phasesDone, workflowNow } from '../model/launch';
import { useWorkflowName } from './workflow-progress';

export const VIEWS = [
    { id: 'requests', label: 'Needs you', Icon: Notification },
    { id: 'agents', label: 'Tasks', Icon: Task },
    { id: 'workflow', label: 'Workflow', Icon: Flow },
    { id: 'browser', label: 'Browser', Icon: Screen },
    { id: 'android', label: 'Android', Icon: Mobile },
    { id: 'files', label: 'Files', Icon: Folder },
    { id: 'terminal', label: 'Commands', Icon: Terminal },
    { id: 'connections', label: 'Connections', Icon: Plug },
    { id: 'usage', label: 'Usage', Icon: Meter },
] as const;
export type PanelView = (typeof VIEWS)[number]['id'];

export interface PanelProps {
    workspaceId: string;
    data: WorkspaceData;
    jobs: Job[];
    attached: string[];
    activeThreadId: string | null;
    onOpen: (threadId: string) => void;
    /** One of another workspace. */
    onOpenIn: (workspaceId: string, threadId: string) => void;
    onFindings: () => void;
    onWorkflows: () => void;
    browsers: BrowserInfo[] | null;
    /** The agents' Chrome has a window of its own as well. */
    hasBrowserWindow: boolean;
    onReloadBrowsers: () => void;
    android: AndroidStatus | null;
    onReloadAndroid: () => void;
}

const Empty: React.FC<{ icon: React.ReactNode; children: React.ReactNode }> = ({ icon, children }) => (
    <motion.div className="empty" initial={{ opacity: 0 }} animate={{ opacity: 1 }} transition={fade}>{icon}<p>{children}</p></motion.div>
);

// ---- Agents ----

const Row: React.FC<{ row: TaskRow; props: PanelProps; onStop: (row: TaskRow) => void; isStopping: boolean }> = ({ row, props, onStop, isStopping }) => {
    const running = props.jobs.filter((j) => j.threadId === row.id && j.running).length;
    return (
        <motion.div layout="position" className="line" initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0, transition: { duration: 0.1 } }} transition={move}>
            <button type="button" className="row" title={row.title} aria-current={row.id === props.activeThreadId || undefined} onClick={() => props.onOpen(row.id)}>
                <StateMark state={row.state} />
                <span className="row__title">{row.title}</span>
                {running > 0 && <span className="row__meta" title={`${running} running on this computer`}><Terminal size={16} />{running}</span>}
                {props.attached.includes(row.id) && <span className="row__meta" title="Runs on this computer"><Laptop size={16} /></span>}
                <span className="row__meta row__age">{shortAge(row.since)}</span>
            </button>
            {isOpen(row.state) && (
                <button type="button" className="line__stop" title="Stop" aria-label={`Stop ${row.title}`} disabled={isStopping} onClick={() => onStop(row)}><StopFilledAlt size={16} /></button>
            )}
        </motion.div>
    );
};

const Agents: React.FC<PanelProps> = (props) => {
    const { workspaceId, data } = props;
    const { fail } = useToasts();
    const [query, setQuery] = useState('');
    const [closed, setClosed] = useState<string[]>([]);
    const [busy, setBusy] = useState<string[]>([]);
    const needle = query.trim().toLowerCase();
    const { active, queued, finished } = data.groups;
    const groups = [
        { label: 'Needs you', rows: active.filter((t) => t.state === 'waiting') },
        { label: 'Running', rows: active.filter((t) => t.state === 'running') },
        { label: 'Up next', rows: queued },
        { label: 'Finished', rows: finished },
    ]
        .map((g) => ({ ...g, rows: g.rows.filter((r) => !needle || r.title.toLowerCase().includes(needle)) }))
        .filter((g) => g.rows.length > 0);
    const stop = async (row: TaskRow) => {
        setBusy((b) => [...b, row.id]);
        await api.stopTask(workspaceId, row.id).then(data.refresh, fail);
        setBusy((b) => b.filter((id) => id !== row.id));
    };
    if (!data.loaded) return <Loading label="Loading tasks" />;
    if (data.threads.length === 0) return <Empty icon={<Task size={32} />}>{data.failed ? 'Couldn’t load the tasks.' : 'No tasks yet. Describe one to start.'}</Empty>;
    return (
        <>
            <label className="search"><Search size={16} /><input placeholder="Search tasks" value={query} onChange={(e) => setQuery(e.target.value)} /></label>
            <motion.div className="scroll" layoutScroll>
                <LayoutGroup>
                    {groups.map(({ label, rows }) => {
                        const isShown = !!needle || !closed.includes(label);
                        return (
                            <motion.section key={label} aria-label={label} layout="position" transition={move}>
                                <button type="button" className="group" aria-expanded={isShown} onClick={() => setClosed((c) => (c.includes(label) ? c.filter((k) => k !== label) : [...c, label]))}>
                                    <ChevronRight size={16} className="chevron" />{label}<Count value={rows.length} />
                                </button>
                                <Fold open={isShown}>
                                    <AnimatePresence mode="popLayout" initial={false}>
                                        {rows.map((row) => <Row key={row.id} row={row} props={props} isStopping={busy.includes(row.id)} onStop={(r) => void stop(r)} />)}
                                    </AnimatePresence>
                                </Fold>
                            </motion.section>
                        );
                    })}
                </LayoutGroup>
                {groups.length === 0 && <p className="note">Nothing matches.</p>}
            </motion.div>
        </>
    );
};

// ---- Needs you ----

const Requests: React.FC<PanelProps> = ({ workspaceId, data, onOpen }) => {
    const [settled, setSettled] = useState<string[]>([]);
    const open = data.requests.filter((r) => !settled.includes(r.key));
    return (
        <div className="scroll">
            {open.length === 0 && <Empty icon={<Notification size={32} />}>Nothing needs you right now.</Empty>}
            <AnimatePresence mode="popLayout" initial={false}>
                {open.map((r) => (
                    <motion.div key={r.key} layout className="card" initial={{ opacity: 0, y: 8 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, x: 40 }} transition={move}>
                        <p>{r.title}</p>
                        <small><span>{r.taskName}</span>{shortAge(r.since)}</small>
                        <div>
                            {r.approvalId && <Button look="line" onClick={() => onOpen(r.threadId)}>Open task</Button>}
                            <span className="gap" />
                            <RequestActions workspaceId={workspaceId} request={r} onOpen={onOpen} onDecided={(key) => { setSettled((s) => [...s, key]); data.refresh(); }} />
                        </div>
                    </motion.div>
                ))}
            </AnimatePresence>
        </div>
    );
};

// ---- Workflow ----

const phaseState = (status: string): TaskState =>
    status === 'completed' ? 'done' : status === 'running' || status === 'in_progress' ? 'running' : status === 'failed' ? 'failed' : 'idle';

const Workflow: React.FC<PanelProps> = ({ workspaceId, data, onWorkflows, onOpen }) => {
    const { fail } = useToasts();
    const [busy, setBusy] = useState(false);
    const [ask, setAsk] = useState<Ask | null>(null);
    const { workflow } = data;
    const name = useWorkflowName(workflow?.templateSlug);
    if (!workflow && data.workflowState !== 'ready') {
        return data.workflowState === 'loading' ? <Loading label="Loading the workflow" /> : <div className="empty"><p>Couldn’t load the workflow.</p><Button look="line" onClick={data.refresh}>Try again</Button></div>;
    }
    if (!workflow) {
        return (
            <div className="empty">
                <Flow size={32} />
                <p>A workflow takes agents through a whole job, phase by phase. None has run in this workspace.</p>
                <Button look="line" onClick={onWorkflows}>Start a workflow</Button>
            </div>
        );
    }
    const act = async (action: 'pause' | 'resume' | 'cancel') => {
        setBusy(true);
        await api.workflowAction(workspaceId, action).then(data.refresh, fail);
        setBusy(false);
    };
    const skip = async () => {
        setBusy(true);
        await api.skipSetup(workspaceId).then(data.refresh, fail);
        setBusy(false);
    };
    const { status } = workflow;
    const [done, total] = [phasesDone(workflow.phases), workflow.phases.length];
    return (
        <div className="scroll">
            <div className="progress">
                <p>{name}<span>{done} of {total} phases</span></p>
                <div><motion.i initial={false} animate={{ scaleX: total ? done / total : 0 }} transition={slide} /></div>
            </div>
            <p className="panel__fact">{[workflow.runsOn && RUNS_ON[workflow.runsOn], workflowNow(workflow)].filter(Boolean).join('. ')}</p>
            {workflow.setupThreadId && (
                <button type="button" className="row" onClick={() => onOpen(workflow.setupThreadId!)}>
                    <StateMark state={workflow.setupStatus === 'interrupted' ? 'waiting' : isSetupGoing(workflow.setupStatus) ? 'running' : stateOf(workflow.setupStatus ?? '')} /><span className="row__title">Set up the workspace</span>
                </button>
            )}
            {[...workflow.phases].sort((a, b) => a.order - b.order).map((p) => (
                <div key={p.phaseKey} className="row"><StateMark state={phaseState(p.status)} /><span className="row__title">{p.phaseName}</span></div>
            ))}
            {['completed', 'failed', 'cancelled'].includes(status) && <div className="actions"><Button look="line" onClick={onWorkflows}>Start another</Button></div>}
            {!['completed', 'failed', 'cancelled'].includes(status) && (
                <div className="actions">
                    {workflow.setupThreadId && !isSetupGoing(workflow.setupStatus) && <Button look="line" disabled={busy} onClick={() => void skip()}>Start without setup</Button>}
                    {status === 'running' && <Button look="line" disabled={busy} onClick={() => void act('pause')}>Pause</Button>}
                    {status === 'paused' && <Button look="line" disabled={busy} onClick={() => void act('resume')}>Resume</Button>}
                    <Button look="line" disabled={busy} onClick={() => setAsk({ title: 'End this workflow?', body: 'Its running tasks stop. What they found so far stays.', action: 'End workflow', run: () => void act('cancel') })}>End workflow</Button>
                </div>
            )}
            <Confirm ask={ask} onClose={() => setAsk(null)} />
        </div>
    );
};

// ---- Browser and Android ----

const Android: React.FC<PanelProps> = ({ android, onReloadAndroid }) => <AndroidPanel android={android} onReload={onReloadAndroid} />;

const Browsers: React.FC<PanelProps> = ({ workspaceId, browsers, hasBrowserWindow, onReloadBrowsers }) => (
    <BrowserPanel workspaceId={workspaceId} browsers={browsers} hasWindow={hasBrowserWindow} onReload={onReloadBrowsers} />
);

// ---- Files ----

const LANGUAGE: Record<string, string> = { py: 'python', js: 'javascript', ts: 'typescript', sh: 'bash', yml: 'yaml', yaml: 'yaml', html: 'xml', xml: 'xml', json: 'json', sql: 'sql', go: 'go', java: 'java', php: 'php' };

/** Documents as documents, the rest as code. */
const FileText: React.FC<{ name: string; text: string }> = ({ name, text }) => {
    const ext = name.split('.').pop()?.toLowerCase() ?? '';
    if (ext === 'md') return <div className="file"><Md text={text} /></div>;
    return <div className="file"><pre><Coloured code={text} language={LANGUAGE[ext]} /></pre></div>;
};

const size = (n: number) => (n < 1024 ? `${n} B` : n < 1024 ** 2 ? `${Math.round(n / 1024)} KB` : `${(n / 1024 ** 2).toFixed(1)} MB`);

const MAX_UPLOAD = 25 * 1024 * 1024;

const toBase64 = (file: File) => new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result).split(',')[1] ?? '');
    reader.onerror = () => reject(new Error(`${file.name} couldn’t be read. Folders can’t be added this way.`));
    reader.readAsDataURL(file);
});

const Files: React.FC<PanelProps> = (props) => {
    const [which, setWhich] = useState<'files' | 'made'>('files');
    return (
        <>
            <div className="switcher"><Segments label="Show" value={which} options={[{ value: 'files', label: 'Files' }, { value: 'made', label: 'Artifacts' }]} onChange={setWhich} /></div>
            {which === 'files' ? <WorkspaceFiles {...props} /> : <Artifacts workspaceId={props.workspaceId} onOpenTask={props.onOpen} />}
        </>
    );
};

const WorkspaceFiles: React.FC<PanelProps> = ({ workspaceId }) => {
    const { fail } = useToasts();
    const [folder, setFolder] = useState('');
    const [files, setFiles] = useState<FileEntry[] | null>(null);
    const [open, setOpen] = useState<{ file: FileEntry; text: string | null | undefined } | null>(null);
    const direction = useRef(1);
    const [version, setVersion] = useState(0);
    const [adding, setAdding] = useState(0);
    const [isOver, setIsOver] = useState(false);
    const picker = useRef<HTMLInputElement>(null);
    const add = async (list: File[]) => {
        setAdding((n) => n + list.length);
        // One after another: the server names them, and each has to see the last.
        for (const file of list) {
            try {
                if (file.size > MAX_UPLOAD) throw new Error(`${file.name} is over 25 MB.`);
                await api.upload(workspaceId, file.name, await toBase64(file), folder);
            } catch (e) {
                fail(e);
            }
            setAdding((n) => n - 1);
        }
        setVersion((v) => v + 1);
    };
    const shownFolder = useRef('\u0000');
    useEffect(() => {
        let isOver = false;
        // Read again after an upload, what is there stays meanwhile.
        if (shownFolder.current !== folder) setFiles(null);
        shownFolder.current = folder;
        api.files(workspaceId, folder).then(
            (list) => !isOver && setFiles([...list].sort((a, b) => Number(b.isFolder) - Number(a.isFolder) || a.name.localeCompare(b.name))),
            (e) => {
                if (isOver) return;
                setFiles([]);
                fail(e);
            },
        );
        return () => {
            isOver = true;
        };
    }, [workspaceId, folder, version, fail]);
    const enter = (f: FileEntry) => {
        direction.current = 1;
        if (f.isFolder) return setFolder(f.path.replace(/\/$/, ''));
        setOpen({ file: f, text: undefined });
        if (isPicture(f.name)) return;
        api.readFile(workspaceId, f.path).then(
            (text) => setOpen((o) => (o?.file === f ? { file: f, text } : o)),
            (e) => {
                setOpen((o) => (o?.file === f ? null : o));
                fail(e);
            },
        );
    };
    const back = () => {
        direction.current = -1;
        if (open) setOpen(null);
        else setFolder(folder.split('/').slice(0, -1).join('/'));
    };
    const reveal = (path: string) => void api.revealFile(workspaceId, path).catch(fail);
    const here = open ? open.file.name : folder.split('/').pop();
    return (
        <div
            className={isOver ? 'drop drop--over' : 'drop'}
            onDragOver={(e) => {
                if (open || !e.dataTransfer.types.includes('Files')) return;
                e.preventDefault();
                setIsOver(true);
            }}
            onDragLeave={(e) => !e.currentTarget.contains(e.relatedTarget as Node | null) && setIsOver(false)}
            onDrop={(e) => {
                if (open) return;
                e.preventDefault();
                setIsOver(false);
                void add([...e.dataTransfer.files]);
            }}
        >
            <input ref={picker} type="file" multiple hidden onChange={(e) => { if (e.target.files) void add([...e.target.files]); e.target.value = ''; }} />
            <div className="crumb">
                {here ? <><IconButton label="Back" onClick={back}><ArrowLeft size={16} /></IconButton><span>{here}</span></> : <span>Workspace files</span>}
                <span className="gap" />
                {open
                    ? <Button look="line" onClick={() => reveal(open.file.path)}>Show in folder</Button>
                    : <>{adding > 0 ? <span className="adding"><Spinner />Adding {adding}</span> : <IconButton label="Add files" side="left" onClick={() => picker.current?.click()}><Add size={16} /></IconButton>}<IconButton label="Open the folder on this computer" side="left" onClick={() => void api.openFolder(workspaceId).catch(fail)}><FolderOpen size={16} /></IconButton></>}
            </div>
            <AnimatePresence mode="popLayout" initial={false} custom={direction.current}>
                <motion.div
                    key={open ? `f${open.file.path}` : `d${folder}`}
                    className="scroll"
                    custom={direction.current}
                    variants={{ in: (d: number) => ({ opacity: 0, x: 28 * d }), at: { opacity: 1, x: 0 }, out: (d: number) => ({ opacity: 0, x: -28 * d }) }}
                    initial="in"
                    animate="at"
                    exit="out"
                    transition={move}
                >
                    {open ? (
                        isPicture(open.file.name) ? <Picture workspaceId={workspaceId} path={open.file.path} isWhole fallback={<p className="note">This picture can’t be shown here. Use “Show in folder” to get it.</p>} /> : open.text === undefined ? <Loading label="Opening" /> : open.text === null ? <p className="note">This file can’t be shown here. Use “Show in folder” to get it.</p> : <FileText name={open.file.name} text={open.text} />
                    ) : (
                        <>
                            {!files && <Loading label="Loading files" />}
                            {files?.length === 0 && <p className="note">This folder is empty. Drop files here to add them.</p>}
                            {files?.map((f) => (
                                <button key={f.path} type="button" className="row" onClick={() => enter(f)}>
                                    {f.isFolder ? <Folder size={16} /> : <Document size={16} />}
                                    <span className="row__title">{f.name}</span>
                                    <span className="row__meta">{f.isFolder ? <ChevronRight size={16} /> : size(f.size)}</span>
                                </button>
                            ))}
                        </>
                    )}
                </motion.div>
            </AnimatePresence>
            {isOver && <p className="drop__here">Drop to add {folder ? `to ${folder.split('/').pop()}` : 'to the workspace'}</p>}
        </div>
    );
};

// ---- Commands ----

/** What each command is; that doesn't change, so it is asked for once. */
const scripts = new Map<number, Script | null>();

function useScript(id: number): Script | null | undefined {
    const [script, setScript] = useState(() => scripts.get(id));
    useEffect(() => {
        if (scripts.has(id)) return undefined;
        let isHere = true;
        void api.jobScript(id).then((s) => {
            scripts.set(id, s);
            if (isHere) setScript(s);
        }, () => undefined);
        return () => {
            isHere = false;
        };
    }, [id]);
    return script;
}

const Command: React.FC<{ job: Job }> = ({ job }) => {
    const state: TaskState = job.running ? 'running' : job.stopped ? 'stopped' : job.exit === 0 ? 'done' : 'failed';
    const [isShown, setIsShown] = useState(job.running);
    const [lines, setLines] = useState<string[] | null>(null);
    const script = useScript(job.id);
    const output = useRef<HTMLPreElement>(null);
    // A failed one says why without being opened.
    const isRead = isShown || state === 'failed';
    useEffect(() => {
        if (!isRead) return undefined;
        const load = () => void api.jobOutput(job.id).then(setLines).catch(() => undefined);
        load();
        if (!job.running) return undefined;
        const timer = window.setInterval(load, 600);
        return () => window.clearInterval(timer);
    }, [isRead, job.id, job.running]);
    useEffect(() => {
        const el = output.current;
        if (el && el.scrollHeight - el.scrollTop - el.clientHeight < 80) el.scrollTop = el.scrollHeight;
    }, [lines]);
    const code = script?.code || job.command;
    const title = code ? commandTitle(code, script?.language ?? 'bash') : { text: 'Command', isCode: false };
    const why = state === 'failed' && lines ? failureLine(lines) : '';
    const text = stripAnsi((lines ?? []).join('\n')).trim();
    const about = [
        script && languageName(script.language),
        (job.running || job.seconds >= 1) && duration(job.seconds),
        !job.running && script && (shortAge(new Date(script.at).toISOString()) === 'now' ? 'just now' : `${shortAge(new Date(script.at).toISOString())} ago`),
        state === 'stopped' && 'stopped',
    ].filter(Boolean).join(' · ');
    return (
        <motion.div layout="position" className="command" initial={{ opacity: 0, y: -8 }} animate={{ opacity: 1, y: 0 }} transition={move}>
            <div className="line">
                <button type="button" className="row command__head" aria-expanded={isShown} onClick={() => setIsShown((s) => !s)}>
                    <StateMark state={state} />
                    <span className="command__what">
                        <span className={title.isCode ? 'command__title command__title--code' : 'command__title'} title={title.text}>{title.text}</span>
                        {why && <span className="command__why" title={why}>{why}</span>}
                        <small>{about}</small>
                    </span>
                    <ChevronRight size={16} className="chevron" />
                </button>
                {job.running && <Button look="line" className="command__stop" aria-label={`Stop ${title.text}`} onClick={() => void api.jobStop(job.id).catch(() => undefined)}>Stop</Button>}
            </div>
            <Fold open={isShown}>
                <div className="command__body">
                    <h4>Output{state === 'failed' && <span>Exit code {job.exit ?? 'unknown'}</span>}</h4>
                    {text ? <div className="command__out"><pre ref={output}>{text}</pre><CopyButton text={text} className="code__copy" /></div> : <p className="faint">{job.running || !lines ? 'Nothing printed yet.' : 'It printed nothing.'}</p>}
                    {code && <><h4>What ran</h4><CodeBlock code={code} language={script?.language ?? 'bash'} /></>}
                </div>
            </Fold>
        </motion.div>
    );
};

const Commands: React.FC<PanelProps> = ({ workspaceId, jobs, data, activeThreadId, onOpen, onOpenIn }) => {
    /** Opened or closed by hand; else the open task's and the latest are open. */
    const [byHand, setByHand] = useState<Record<string, boolean>>({});
    const [isFailedOnly, setIsFailedOnly] = useState(false);
    const hasFailed = (j: Job) => !j.running && !j.stopped && j.exit !== 0;
    const failed = jobs.filter(hasFailed).length;
    if (jobs.length === 0) return <Empty icon={<Terminal size={32} />}>Commands agents run on this computer show here, live.</Empty>;
    const shown = isFailedOnly && failed > 0 ? jobs.filter(hasFailed) : jobs;
    const threads = [...new Set(shown.map((j) => j.threadId))].sort((a, b) => Number(b === activeThreadId) - Number(a === activeThreadId));
    return (
        <>
            <div className="commands__filter">
                <Segments
                    label="Which commands"
                    value={isFailedOnly && failed > 0 ? 'failed' : 'all'}
                    options={[{ value: 'all', label: `All ${jobs.length}` }, { value: 'failed', label: `Failed ${failed}` }]}
                    onChange={(v) => setIsFailedOnly(v === 'failed')}
                />
            </div>
            <div className="scroll">
                {threads.map((id, i) => {
                    const own = shown.filter((j) => j.threadId === id);
                    const ws = own[0].workspaceId;
                    const isHere = !ws || ws === workspaceId;
                    const title = taskTitle(data.threads.find((t) => t.id === id)?.title ?? (isHere ? 'Another task' : 'A task in another workspace'));
                    const isShown = byHand[id] ?? (i === 0 || own.some((j) => j.running));
                    return (
                        <section key={id} aria-label={title}>
                            <div className="commands__task">
                                <button type="button" className="group" aria-expanded={isShown} title={title} onClick={() => setByHand((h) => ({ ...h, [id]: !isShown }))}>
                                    <ChevronRight size={16} className="chevron" /><span>{title}</span><Count value={own.length} />
                                </button>
                                {id !== activeThreadId && (ws || data.threads.some((t) => t.id === id)) && <Button onClick={() => (isHere ? onOpen(id) : onOpenIn(ws, id))}>Open task</Button>}
                            </div>
                            <Fold open={isShown}>{own.map((job) => <Command key={job.id} job={job} />)}</Fold>
                        </section>
                    );
                })}
            </div>
        </>
    );
};

// ---- Usage ----

const Usage: React.FC<PanelProps> = ({ data }) => {
    const n = (v: number, digits = 0) => v.toLocaleString(undefined, { maximumFractionDigits: digits });
    const c = data.credits;
    if (!c) return <Loading label="Adding it up" />;
    return (
        <dl className="usage">
            <div><dt>Credits</dt><dd>{n(c.credits, 2)}</dd></div>
            <div><dt>Runs</dt><dd>{n(c.runs)}</dd></div>
            <div><dt>Tokens</dt><dd>{c.tokens > 1e6 ? `${n(c.tokens / 1e6, 1)}M` : n(c.tokens)}</dd></div>
        </dl>
    );
};

const CONTENT: Record<PanelView, React.FC<PanelProps>> = {
    requests: Requests, agents: Agents, workflow: Workflow, browser: Browsers, android: Android, files: Files, terminal: Commands, connections: Connections, usage: Usage,
};

// ---- The panel and its rail ----

/** A browser needs more room than a list, so it remembers its own width. */
const WIDTH = {
    list: { key: 'strobes.panel-width', start: () => 440 },
    browser: { key: 'strobes.browser-width', start: () => window.innerWidth * 0.46 },
};
const savedWidth = (kind: keyof typeof WIDTH) => Number(localStorage.getItem(WIDTH[kind].key)) || WIDTH[kind].start();
const clampWidth = (w: number) => Math.min(Math.max(w, 300), Math.max(300, window.innerWidth * 0.55));

export const Panel: React.FC<PanelProps & { view: PanelView | null; isFull: boolean; isOver: boolean; onFull: (full: boolean) => void; onClose: () => void }> = ({
    view, isFull, isOver, onFull, onClose, ...props
}) => {
    const { fail } = useToasts();
    const [ask, setAsk] = useState<Ask | null>(null);
    const [widths, setWidths] = useState(() => ({ list: savedWidth('list'), browser: savedWidth('browser') }));
    const [isDragging, setIsDragging] = useState(false);
    // Its last view stays while it slides away.
    const last = useRef<PanelView>('agents');
    if (view) last.current = view;
    const shown = view ?? last.current;
    const kind = shown === 'browser' ? 'browser' : 'list';
    const width = widths[kind];
    const Content = CONTENT[shown];
    const label = VIEWS.find((v) => v.id === shown)?.label;
    const isBusy = props.data.groups.active.length + props.data.groups.queued.length > 0;
    const drag = (e: React.PointerEvent) => {
        e.preventDefault();
        const from = { x: e.clientX, width: clampWidth(width) };
        let now = from.width;
        const onMove = (m: PointerEvent) => {
            now = clampWidth(from.width + from.x - m.clientX);
            setWidths((w) => ({ ...w, [kind]: now }));
        };
        const onUp = () => {
            setIsDragging(false);
            localStorage.setItem(WIDTH[kind].key, String(Math.round(now)));
            window.removeEventListener('pointermove', onMove);
            window.removeEventListener('pointerup', onUp);
        };
        setIsDragging(true);
        window.addEventListener('pointermove', onMove);
        window.addEventListener('pointerup', onUp);
    };
    const wide = clampWidth(width);
    return (
        <>
            <AnimatePresence>
                {view && isOver && <motion.div key="scrim" className="panel-scrim" initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }} transition={fade} onClick={onClose} />}
            </AnimatePresence>
            <motion.aside
                className={cx('panel', isOver && 'panel--over', isFull && 'panel--full')}
                aria-label={label}
                aria-hidden={!view}
                inert={!view}
                initial={false}
                animate={isFull ? { flexGrow: 1, width: wide } : { flexGrow: 0, width: view ? wide : 0 }}
                transition={isDragging ? { duration: 0 } : slide}
            >
                {!isFull && <div className="panel__edge" onPointerDown={drag} />}
                <div className="panel__inner" style={{ minWidth: wide - 8 }}>
                    <header className="head" data-tauri-drag-region>
                        <AnimatePresence mode="wait" initial={false}>
                            <motion.h2 key={shown} initial={{ opacity: 0, y: 4 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, y: -4 }} transition={{ duration: 0.1 }}>{label}</motion.h2>
                        </AnimatePresence>
                        {shown === 'agents' && isBusy && (
                            <Button onClick={() => setAsk({
                                title: 'Stop every task?',
                                body: 'All tasks running in this workspace stop, wherever they run. What they found so far stays.',
                                action: 'Stop all',
                                run: () => void api.stopAll(props.workspaceId).then(props.data.refresh, fail),
                            })}
                            >
                                <StopFilledAlt size={16} />Stop all
                            </Button>
                        )}
                        <span className="gap" />
                        {!isOver && <Button onClick={() => onFull(!isFull)}>{isFull ? <Minimize size={16} /> : <Maximize size={16} />}{isFull ? 'Exit full view' : 'Full view'}</Button>}
                        <IconButton label="Close panel" onClick={onClose}><Close size={16} /></IconButton>
                    </header>
                    <AnimatePresence mode="wait" initial={false}>
                        <motion.div key={shown} className="panel__view" initial={{ opacity: 0, y: 6 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, transition: { duration: 0.07 } }} transition={{ duration: 0.2, ease: [0.2, 0, 0, 1] }}>
                            {/* Closed, it asks for nothing. */}
                            {view && <Boundary of={shown}><Content {...props} /></Boundary>}
                        </motion.div>
                    </AnimatePresence>
                </div>
            </motion.aside>
            <Confirm ask={ask} onClose={() => setAsk(null)} />
        </>
    );
};

export const Rail: React.FC<{ view: PanelView | null; data: WorkspaceData; jobs: Job[]; hasBrowser: boolean; hasAndroid: boolean; onView: (view: PanelView | null) => void; onSettings: () => void }> = ({
    view, data, jobs, hasBrowser, hasAndroid, onView, onSettings,
}) => {
    const badge: Partial<Record<PanelView, 'waiting' | 'on' | false>> = {
        requests: data.requests.length > 0 && 'waiting',
        agents: data.groups.active.some((t) => t.state === 'running') && 'on',
        workflow: data.workflow?.status === 'running' && 'on',
        browser: hasBrowser && 'on',
        android: hasAndroid && 'on',
        terminal: jobs.some((j) => j.running) && 'on',
    };
    return (
        <nav className="rail" aria-label="Panels" data-tauri-drag-region>
            {VIEWS.map(({ id, label, Icon }) => (
                <React.Fragment key={id}>
                    {id === 'browser' && <hr />}
                    {id === 'usage' && <span className="gap" />}
                    <IconButton label={label} side="left" aria-pressed={view === id} onClick={() => onView(view === id ? null : id)}>
                        {view === id && <motion.i className="rail__mark" layoutId="rail" transition={move} />}
                        <Icon size={20} />
                        <AnimatePresence>
                            {badge[id] && <motion.b key="b" className={`rail__dot rail__dot--${badge[id]}`} initial={{ scale: 0 }} animate={{ scale: 1 }} exit={{ scale: 0 }} transition={move} />}
                        </AnimatePresence>
                    </IconButton>
                </React.Fragment>
            ))}
            <IconButton label="Settings" side="left" keys="⌘," onClick={onSettings}><Settings size={20} /></IconButton>
        </nav>
    );
};
