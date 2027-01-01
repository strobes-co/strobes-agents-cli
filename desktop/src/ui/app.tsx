import { Settings as Gear } from '@carbon/icons-react';
import { AnimatePresence, motion, MotionConfig } from 'motion/react';
import React, { useCallback, useEffect, useRef, useState } from 'react';
import { api, EXPIRED, Failure, onChat, onOpenTask, type Asset, type Finding, type Run, type Session, type Template, type Thread, type Workspace } from '../api';
import Assets from './assets';
import Boundary from './boundary';
import { useAndroid } from './android';
import { useBrowsers } from './browser';
import { EvidenceProvider } from './evidence';
import Findings, { forgetProofs } from './findings';
import Home from './home';
import { FirstWorkflows, forgetTemplates, Launcher, type Launch } from './launcher';
import { isOrganizations, LIBRARY, type LibraryPage } from './library';
import AttackPaths from './library/attack-paths';
import Learnings from './library/learnings';
import Skills from './library/skills';
import Tables from './library/tables';
import Traffic from './library/traffic';
import Workflows from './library/workflows';
import WorkspaceSettings from './library/workspace-settings';
import { Button, Confirm, IconButton } from './kit';
import { page as pageMotion, slide } from './motion';
import Palette from './palette';
import { Panel, Rail, VIEWS, type PanelView } from './panels';
import Settings from './settings';
import Setup, { needsSetup, setupSeen } from './setup';
import Sidebar from './sidebar';
import SignIn from './sign-in';
import { Tabs } from './tabs';
import TaskPage from './task-page';
import { ToastProvider, useToasts } from './toasts';
import { Loading } from './turns';
import { withSuggestion } from '../model/tasks';
import { forgetTranscripts } from './use-transcript';
import { useAttached, useJobs, STARTED, useWorkspace } from './use-workspace';

type Page = { kind: 'home' | LibraryPage } | { kind: 'findings'; id: number | null } | { kind: 'assets'; id: number | null } | { kind: 'task'; id: string };

type Draft = string | ((now: string) => string);

const PANEL_KEY = 'strobes.panel';
const ACTIVITY_MS = 12_000;
const RETRY_MS = 8000;
/** Signed in, maybe to the same account again. */
const RENEWED = 'strobes:renewed';

/** Too narrow for both: the panel starts closed and lies over the page. */
const narrow = window.matchMedia('(max-width: 1080px)');

function useNarrow(): boolean {
    const [is, setIs] = useState(narrow.matches);
    useEffect(() => {
        const on = () => setIs(narrow.matches);
        narrow.addEventListener('change', on);
        return () => narrow.removeEventListener('change', on);
    }, []);
    return is;
}

function savedPanel(): PanelView | null {
    if (narrow.matches) return null;
    const saved = localStorage.getItem(PANEL_KEY);
    return saved === null ? 'agents' : VIEWS.find((v) => v.id === saved)?.id ?? null;
}

/** What goes on across the organization, for the sidebar. */
function useActivity() {
    const [runs, setRuns] = useState<Run[]>([]);
    const [recent, setRecent] = useState<Thread[]>([]);
    const load = useCallback(() => {
        if (document.hidden) return;
        api.runs().then(setRuns).catch(() => undefined);
        api.recent().then(setRecent).catch(() => undefined);
    }, []);
    useEffect(() => {
        load();
        const timer = window.setInterval(load, ACTIVITY_MS);
        document.addEventListener('visibilitychange', load);
        const off = onChat((e) => {
            if (e.kind === 'connected' || e.kind === 'finished') window.setTimeout(load, 900);
        });
        return () => {
            window.clearInterval(timer);
            document.removeEventListener('visibilitychange', load);
            void off.then((f) => f());
        };
    }, [load]);
    return { runs, recent };
}

interface WorkspaceViewProps {
    workspace: Workspace;
    /** Its name may have changed. */
    onRenamed: () => void;
    page: Page;
    draft: string;
    view: PanelView | null;
    onDraft: (text: Draft) => void;
    onPage: (page: Page) => void;
    onView: (view: PanelView | null) => void;
    onFindings: (findings: Finding[]) => void;
    onAssets: (assets: Asset[]) => void;
    onSettings: () => void;
    onLaunch: (launch: Launch) => void;
    onTask: (workspaceId: string, threadId: string) => void;
    hasBrowserWindow: boolean;
}

/** Keyed by workspace, so nothing of one shows in the next. */
const WorkspaceView: React.FC<WorkspaceViewProps> = ({ workspace, onRenamed, page, draft, view, onDraft, onPage, onView, onFindings, onAssets, onSettings, onLaunch, onTask, hasBrowserWindow }) => {
    const data = useWorkspace(workspace.id);
    const attached = useAttached();
    const jobs = useJobs();
    const { browsers, reload } = useBrowsers(workspace.id);
    const { android, reload: reloadAndroid } = useAndroid();
    const isOver = useNarrow();
    const [isFull, setIsFull] = useState(false);
    const [hasSettings, setHasSettings] = useState(false);
    const open = (id: string) => {
        onPage({ kind: 'task', id });
        setIsFull(false);
        if (isOver) onView(null);
    };
    // Made narrow with a panel open: the page goes before the panel.
    const wasOver = useRef(isOver);
    useEffect(() => {
        if (isOver && !wasOver.current) onView(null);
        wasOver.current = isOver;
    }, [isOver, onView]);
    // An agent just opened a browser: show it, unless there is no room beside the page.
    const known = useRef<string[] | null>(null);
    useEffect(() => {
        if (!browsers) return;
        const names = browsers.map((b) => b.name);
        const isNew = known.current && names.some((n) => !known.current!.includes(n));
        known.current = names;
        if (isNew && !isOver) onView('browser');
    }, [browsers, isOver, onView]);
    // An agent started the phone.
    const phone = useRef<string | null>(null);
    const phoneState = android?.state;
    useEffect(() => {
        if (!phoneState) return;
        if (phone.current === 'off' && phoneState === 'starting' && !isOver) onView('android');
        phone.current = phoneState;
    }, [phoneState, isOver, onView]);
    const toFinding = useCallback((id: number) => onPage({ kind: 'findings', id }), [onPage]);
    useEffect(() => onFindings(data.findings), [data.findings, onFindings]);
    useEffect(() => onAssets(data.assets ?? []), [data.assets, onAssets]);
    const toAsset = useCallback((target: string) => {
        const asset = data.assets?.find((a) => a.target === target) ?? data.assets?.find((a) => a.name === target);
        return asset && (() => onPage({ kind: 'assets', id: asset.id }));
    }, [data.assets, onPage]);
    // The library is the organization's: nothing of a workspace beside it.
    const isLibrary = isOrganizations(page.kind);
    const showsFull = isFull && !!view && !isOver && !isLibrary;
    const launchHere = () => onLaunch({ into: workspace.id });
    return (
        <EvidenceProvider workspaceId={workspace.id}>
            <motion.section className="main" aria-label={workspace.name} inert={showsFull} initial={false} animate={{ opacity: showsFull ? 0 : 1, flexGrow: showsFull ? 0 : 1 }} transition={slide}>
                <AnimatePresence mode="wait" initial={false}>
                    <motion.div key={page.kind === 'task' ? page.id : isOrganizations(page.kind) ? page.kind : 'workspace'} className="page" variants={pageMotion} initial="hidden" animate="shown" exit="gone">
                        <Boundary of={page.kind === 'task' ? page.id : page.kind}>
                        {page.kind === 'task' ? (
                            <TaskPage workspaceId={workspace.id} threadId={page.id} data={data} isAttached={attached.includes(page.id)} onOpen={open} onFinding={toFinding} />
                        ) : (
                            <>
                                <header className="head" data-tauri-drag-region>
                                    <h1 title={workspace.name}>{isOrganizations(page.kind) ? LIBRARY[page.kind as LibraryPage].label : workspace.name}</h1>{isLibrary && <span className="head__where">For every workspace</span>}
                                    <span className="gap" />
                                    {!isOrganizations(page.kind) && <IconButton label="Workspace settings" side="bottom" onClick={() => setHasSettings(true)}><Gear size={16} /></IconButton>}
                                </header>
                                {!isOrganizations(page.kind) && (
                                    <Tabs
                                        label="Workspace"
                                        shown={page.kind}
                                        tabs={[
                                            { id: 'home', label: 'Overview' },
                                            { id: 'findings', label: 'Findings', count: data.findings.length },
                                            { id: 'assets', label: 'Assets', count: data.assets?.length },
                                            { id: 'paths', label: LIBRARY.paths.label },
                                            { id: 'traffic', label: LIBRARY.traffic.label },
                                            { id: 'tables', label: LIBRARY.tables.label },
                                            { id: 'learnings', label: LIBRARY.learnings.label },
                                        ]}
                                        onPick={(id) => onPage(id === 'findings' || id === 'assets' ? { kind: id, id: null } : { kind: id } as Page)}
                                    />
                                )}
                                {page.kind === 'findings' ? (
                                    <Findings workspaceId={workspace.id} findings={data.findings} loaded={data.findingsLoaded} onRetry={data.findingsFailed ? data.refresh : undefined} selected={page.id} onSelect={(id) => onPage({ kind: 'findings', id })} onAsset={toAsset} />
                                ) : page.kind === 'assets' ? (
                                    <Assets
                                        assets={data.assets}
                                        failed={data.assetsFailed}
                                        findings={data.findings}
                                        selected={page.id}
                                        onSelect={(id) => onPage({ kind: 'assets', id })}
                                        onFinding={toFinding}
                                        onTest={(text) => { onDraft((now) => withSuggestion(now, text)); onPage({ kind: 'home' }); }}
                                    />
                                ) : page.kind === 'traffic' ? <Traffic workspaceId={workspace.id} onAsk={(text) => { onDraft((now) => withSuggestion(now, text)); onPage({ kind: 'home' }); }} />
                                    : page.kind === 'tables' ? <Tables workspaceId={workspace.id} />
                                    : page.kind === 'paths' ? <AttackPaths workspaceId={workspace.id} onFinding={toFinding} />
                                    : page.kind === 'learnings' ? <Learnings workspaceId={workspace.id} />
                                    : page.kind === 'skills' ? <Skills workspaceId={workspace.id} />
                                    : page.kind === 'workflows' ? <Workflows onStart={(template) => onLaunch({ into: null, slug: template.slug })} />
                                    : (
                                    <Home workspaceId={workspace.id} data={data} text={draft} onText={onDraft} onOpen={open} onFindings={(f) => onPage({ kind: 'findings', id: f?.id ?? null })} onLaunch={(slug) => onLaunch({ into: workspace.id, slug })} onWorkflow={() => onView('workflow')} />
                                )}
                            </>
                        )}
                        </Boundary>
                    </motion.div>
                </AnimatePresence>
            </motion.section>
            {!isLibrary && <Panel
                workspaceId={workspace.id}
                data={data}
                jobs={jobs}
                attached={attached}
                activeThreadId={page.kind === 'task' ? page.id : null}
                onOpen={open}
                onOpenIn={onTask}
                onWorkflows={launchHere}
                onFindings={() => onPage({ kind: 'findings', id: null })}
                browsers={browsers}
                hasBrowserWindow={hasBrowserWindow}
                onReloadBrowsers={reload}
                android={android}
                onReloadAndroid={reloadAndroid}
                view={view}
                isFull={showsFull}
                isOver={isOver}
                onFull={setIsFull}
                onClose={() => { setIsFull(false); onView(null); }}
            />}
            {!isLibrary && <Rail view={view} data={data} jobs={jobs} hasBrowser={!!browsers?.length} hasAndroid={android?.state === 'on'} onView={onView} onSettings={onSettings} />}
            <WorkspaceSettings workspaceId={workspace.id} open={hasSettings} onClose={() => setHasSettings(false)} onSaved={() => { setHasSettings(false); onRenamed(); }} />
        </EvidenceProvider>
    );
};

/** Mounted once per profile, so nothing of one organization shows in another. */
const Main: React.FC<{ session: Session; onSession: (s: Session) => void; onAddProfile: () => void; onSetup: () => void }> = ({ session, onSession, onAddProfile, onSetup }) => {
    const { fail } = useToasts();
    const [workspaces, setWorkspaces] = useState<Workspace[] | null>(null);
    const [failed, setFailed] = useState<Failure | null>(null);
    const [hasExpired, setHasExpired] = useState(false);
    const [isTold, setIsTold] = useState(false);
    const [selected, setSelected] = useState<string | null>(null);
    const [page, setPage] = useState<Page>({ kind: 'home' });
    const [drafts, setDrafts] = useState<Record<string, string>>({});
    const selectedRef = useRef(selected);
    selectedRef.current = selected;
    const [view, setView] = useState<PanelView | null>(savedPanel);
    const [findings, setFindings] = useState<Finding[]>([]);
    const [assets, setAssets] = useState<Asset[]>([]);
    const [overlay, setOverlay] = useState<'search' | 'settings' | null>(null);
    const overlayRef = useRef(overlay);
    overlayRef.current = overlay;
    const { runs, recent } = useActivity();
    const { say } = useToasts();
    const [launch, setLaunch] = useState<Launch | null>(null);

    const load = useCallback(async () => {
        try {
            const list = (await api.workspaces()).filter((w) => w.status !== 'archived');
            setFailed(null);
            setWorkspaces(list);
            // Opens where the person left off; the first list decides once.
            setSelected((s) => s ?? list.find((w) => w.last_opened > 0)?.id ?? list[0]?.id ?? null);
        } catch (e) {
            setFailed(e instanceof Failure ? e : new Failure('other', e instanceof Error ? e.message : String(e)));
        }
    }, []);
    useEffect(() => void load(), [load]);
    // It comes back by itself once the server can be reached again.
    const retries = !workspaces && !!failed && failed.kind !== 'expired';
    useEffect(() => {
        if (!retries) return undefined;
        const again = () => void load();
        const timer = window.setInterval(again, RETRY_MS);
        window.addEventListener('online', again);
        return () => {
            window.clearInterval(timer);
            window.removeEventListener('online', again);
        };
    }, [retries, load]);
    // Told once; everything on screen stays to be read meanwhile.
    useEffect(() => {
        const on = () => setHasExpired(true);
        const off = () => {
            setHasExpired(false);
            setIsTold(false);
            void load();
        };
        window.addEventListener(EXPIRED, on);
        window.addEventListener(RENEWED, off);
        return () => {
            window.removeEventListener(EXPIRED, on);
            window.removeEventListener(RENEWED, off);
        };
    }, [load]);

    const go = useCallback((id: string, next: Page = { kind: 'home' }) => {
        setPage(next);
        if (id === selected) return;
        setFindings([]);
        setAssets([]);
        setSelected(id);
        // Only remembers the order; nothing to say when that fails.
        void api.openedWorkspace(id).catch(() => undefined);
    }, [selected]);
    const show = useCallback((next: PanelView | null) => {
        setView(next);
        if (!narrow.matches) localStorage.setItem(PANEL_KEY, next ?? '');
    }, []);
    const newTask = useCallback(() => {
        setPage({ kind: 'home' });
        window.setTimeout(() => document.querySelector<HTMLElement>('.composer textarea')?.focus(), 250);
    }, []);

    useEffect(() => {
        const onKey = (e: KeyboardEvent) => {
            if (!(e.metaKey || e.ctrlKey) || e.altKey) return;
            if (e.shiftKey && e.key.toLowerCase() !== 'n') return;
            // Signing in lies over all of this, as a dialog does.
            if (document.querySelector('.over')) return;
            const top = [...document.querySelectorAll('[role="dialog"]')].at(-1);
            // Nothing changes behind an open dialog; Search closes with its own keys.
            if (top && !(e.key.toLowerCase() === 'k' && overlayRef.current === 'search')) return void (/^[kn,]$/i.test(e.key) && e.preventDefault());
            const act = { k: () => setOverlay((o) => (o === 'search' ? null : 'search')), n: e.shiftKey ? () => { setOverlay(null); setLaunch({ into: null }); } : newTask, ',': () => setOverlay('settings') }[e.key.toLowerCase()];
            if (!act) return;
            e.preventDefault();
            act();
        };
        document.addEventListener('keydown', onKey);
        return () => document.removeEventListener('keydown', onKey);
    }, [newTask]);

    const workspace = workspaces?.find((w) => w.id === selected);
    const profile = session.profiles.find((p) => p.name === session.current);
    // Made elsewhere since the list was read: read it again, once.
    const isUnknown = !!workspaces && !!selected && !workspace;
    const looked = useRef('');
    const [isLooking, setIsLooking] = useState(false);
    useEffect(() => {
        if (!isUnknown || !selected || looked.current === selected) return;
        looked.current = selected;
        setIsLooking(true);
        void load().finally(() => setIsLooking(false));
    }, [isUnknown, selected, load]);
    // Bound to their workspace: something that ends late must not open its task,
    // or leave its text, in another.
    const setPageHere = useCallback((next: Page) => {
        if (selectedRef.current === selected) setPage(next);
    }, [selected]);
    const setDraftHere = useCallback((text: Draft) => setDrafts((all) => {
        const now = all[selected ?? ''] ?? '';
        return { ...all, [selected ?? '']: typeof text === 'function' ? text(now) : text };
    }), [selected]);
    const openTask = useCallback((ws: string, id: string) => go(ws, { kind: 'task', id }), [go]);
    const started = useCallback((ws: string, template: Template) => {
        setLaunch(null);
        go(ws);
        window.dispatchEvent(new Event(STARTED));
        show('workflow');
        say(`${template.name} is starting`);
        void load();
    }, [go, show, say, load]);
    const onScreen = page.kind === 'task' ? page.id : null;
    useEffect(() => void api.taskOnScreen(onScreen).catch(() => undefined), [onScreen]);
    // A notification was clicked; one may have started the app.
    const openRef = useRef(openTask);
    openRef.current = openTask;
    useEffect(() => {
        const look = () => void api.taskToOpen().then((t) => {
            if (!t) return;
            setOverlay(null);
            openRef.current(t.workspaceId, t.threadId);
        }, () => undefined);
        look();
        const off = onOpenTask(look);
        return () => void off.then((f) => f());
    }, []);
    return (
        <div className="app" data-tauri-drag-region>
            <Sidebar
                session={session}
                workspaces={workspaces}
                failed={!!failed && !workspaces}
                runs={runs}
                recent={recent}
                selected={selected}
                page={page.kind}
                activeThreadId={page.kind === 'task' ? page.id : null}
                onPage={(p) => setPage(p === 'findings' || p === 'assets' ? { kind: p, id: null } : { kind: p })}
                onSelect={go}
                onTask={openTask}
                onNewTask={newTask}
                onLaunch={() => setLaunch({ into: null })}
                onSettings={() => setOverlay('settings')}
                onSearch={() => setOverlay('search')}
                onCreated={(id) => { go(id); void load(); }}
                onProfile={(name) => void api.useProfile(name).then(onSession, fail)}
                onAddProfile={onAddProfile}
            />
            {workspace ? (
                <WorkspaceView
                    key={workspace.id}
                    workspace={workspace}
                    onRenamed={() => void load()}
                    page={page}
                    draft={drafts[workspace.id] ?? ''}
                    view={view}
                    onDraft={setDraftHere}
                    onPage={setPageHere}
                    onView={show}
                    onFindings={setFindings}
                    onAssets={setAssets}
                    onSettings={() => setOverlay('settings')}
                    onLaunch={setLaunch}
                    onTask={openTask}
                    hasBrowserWindow={!session.hideBrowser}
                />
            ) : (
                <section className="main" data-tauri-drag-region>
                    {!workspaces && !failed && <div className="trouble"><Loading label="Opening your workspaces" /></div>}
                    {!workspaces && failed && (
                        <div className="trouble">
                            <h1>{failed.kind === 'expired' ? 'Sign in again' : failed.kind === 'offline' ? 'You’re offline' : 'Something is wrong'}</h1>
                            <p>{failed.kind === 'expired' ? `Your sign-in to ${profile?.host ?? 'Strobes'} has expired or was revoked. Your tasks and findings are safe.` : failed.message}</p>
                            {retries && <p className="faint">Trying again every few seconds.</p>}
                            <div className="actions">
                                {failed.kind === 'expired' ? <Button look="solid" onClick={onAddProfile}>Sign in</Button> : <Button look="line" onClick={() => void load()}>Try now</Button>}
                                <Button look="line" onClick={() => setOverlay('settings')}>Settings</Button>
                            </div>
                        </div>
                    )}{isUnknown && (isLooking || looked.current !== selected ? <Loading label="Opening" /> : <div className="empty"><p>This workspace can’t be opened. It may have been archived, or you may not have access.</p></div>)}{workspaces?.length === 0 && <div className="first"><h1>What should agents do first?</h1><FirstWorkflows onPick={(slug) => setLaunch({ into: null, slug })} /></div>}</section>
            )}
            <Palette
                open={overlay === 'search'}
                workspaces={workspaces ?? []}
                tasks={recent}
                findings={findings}
                assets={assets}
                onAsset={(id) => setPage({ kind: 'assets', id })}
                onClose={() => setOverlay(null)}
                onWorkspace={go}
                onTask={openTask}
                onFinding={(id) => setPage({ kind: 'findings', id })}
            />
            <Confirm
                ask={hasExpired && !isTold && !!workspaces ? { title: 'Sign in again', body: 'Your sign-in has expired or was revoked. What is on screen stays, but nothing new is loaded and messages can’t be sent.', action: 'Sign in', isSafe: true, run: onAddProfile } : null}
                onClose={() => setIsTold(true)}
            />
            <Launcher launch={launch} workspaces={workspaces ?? []} onClose={() => setLaunch(null)} onStarted={started} />
            <Settings open={overlay === 'settings'} session={session} onSession={onSession} onSetup={onSetup} onClose={() => setOverlay(null)} />
        </div>
    );
};

const Root: React.FC = () => {
    const { fail } = useToasts();
    const [session, setSession] = useState<Session | null>(null);
    const [isAdding, setIsAdding] = useState(false);
    const [isSetup, setIsSetup] = useState(needsSetup);
    useEffect(() => void api.session().then(setSession).catch(fail), [fail]);
    const isIn = session?.signedIn ?? false;
    useEffect(() => {
        if (!isIn) return undefined;
        // Changed in a terminal meanwhile; the same again draws nothing.
        const look = () => void api.session().then((s) => setSession((now) => (JSON.stringify(now) === JSON.stringify(s) ? now : s)), () => undefined);
        window.addEventListener('focus', look);
        return () => window.removeEventListener('focus', look);
    }, [isIn]);
    const done = useCallback((s: Session) => {
        setSession(s);
        setIsAdding(false);
        window.dispatchEvent(new Event(RENEWED));
    }, []);
    const account = session?.signedIn ? `${session.current} ${session.orgId}` : '';
    // Nothing that was read of one organization shows in the next.
    useEffect(() => () => {
        forgetTranscripts();
        forgetTemplates();
        forgetProofs();
    }, [account]);
    if (!session) return null;
    const isOut = !session.signedIn;
    return (
        <AnimatePresence mode="wait">
            <motion.div key={isOut ? 'out' : `${session.current} ${session.orgId}`} className="root" initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }} transition={{ duration: 0.18 }}>
                {isOut ? (
                    <SignIn onDone={done} />
                ) : (
                    <>
                        <div className="root" inert={isAdding || isSetup}><Main session={session} onSession={setSession} onAddProfile={() => setIsAdding(true)} onSetup={() => setIsSetup(true)} /></div>
                        {/* Over it, so what is being read or written is there again after. */}
                        <AnimatePresence>
                            {isSetup && !isAdding && (
                                <motion.div key="setup" className="over" initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }} transition={{ duration: 0.18 }}>
                                    <Setup onDone={() => { setupSeen(); setIsSetup(false); }} />
                                </motion.div>
                            )}
                            {isAdding && (
                                <motion.div key="again" className="over" initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }} transition={{ duration: 0.18 }}>
                                    <SignIn url={session.profiles.find((p) => p.name === session.current)?.url} onDone={done} onCancel={() => setIsAdding(false)} />
                                </motion.div>
                            )}
                        </AnimatePresence>
                    </>
                )}
            </motion.div>
        </AnimatePresence>
    );
};

const App: React.FC = () => (
    <MotionConfig reducedMotion="user">
        <ToastProvider><Boundary of="app"><Root /></Boundary></ToastProvider>
    </MotionConfig>
);

export default App;
