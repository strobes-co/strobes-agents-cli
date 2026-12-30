/** Live data of the open workspace: tasks, what they wait for, findings, credits. */

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api, onChat, type Approval, type Asset, type Credits, type Finding, type Job, type Thread, type Workflow } from '../api';
import { groupTasks, listRequests, type TaskGroups, type TaskRequest } from '../model/tasks';

const ACTIVE_POLL_MS = 10_000;
const IDLE_POLL_MS = 30_000;
const JOBS_POLL_MS = 1500;
/** One and the same, or every render would look like news. */
const NONE: Finding[] = [];
/** A finished run settles a moment before the lists know. */
const SETTLE_MS = 1000;

/** Said to the window when a workflow was started. */
export const STARTED = 'workflow-started';

export interface WorkspaceData {
    threads: Thread[];
    groups: TaskGroups;
    requests: TaskRequest[];
    approvals: Approval[];
    findings: Finding[];
    /** null until they have loaded once. */
    assets: Asset[] | null;
    assetsFailed: boolean;
    credits: Credits | null;
    workflow: Workflow | null;
    /** False until the task list has loaded, or failed, once. */
    loaded: boolean;
    failed: boolean;
    findingsLoaded: boolean;
    /** The last look at them failed; what was read before stays. */
    findingsFailed: boolean;
    workflowState: 'loading' | 'ready' | 'failed';
    refresh: () => void;
}

export function useWorkspace(workspaceId: string): WorkspaceData {
    const [threads, setThreads] = useState<Thread[]>([]);
    const [approvals, setApprovals] = useState<Approval[]>([]);
    const [findings, setFindings] = useState<Finding[] | null>(null);
    const [assets, setAssets] = useState<Asset[] | null>(null);
    const [assetsFailed, setAssetsFailed] = useState(false);
    const [credits, setCredits] = useState<Credits | null>(null);
    const [workflow, setWorkflow] = useState<Workflow | null>(null);
    const [workflowState, setWorkflowState] = useState<'loading' | 'ready' | 'failed'>('loading');
    const [findingsFailed, setFindingsFailed] = useState(false);
    const [status, setStatus] = useState<'loading' | 'ready' | 'failed'>('loading');
    // Only the newest poll may write: a slow old answer must not undo a refresh.
    const pollRef = useRef(0);

    const refresh = useCallback(() => {
        pollRef.current += 1;
        const poll = pollRef.current;
        const apply = <T,>(request: Promise<T>, write: (value: T) => void, onFail?: () => void) =>
            void request.then(
                (value) => poll === pollRef.current && write(value),
                // A failed refresh keeps what is already on screen.
                () => poll === pollRef.current && onFail?.(),
            );
        apply(
            api.threads(workspaceId),
            (t) => {
                setThreads(t);
                setStatus('ready');
            },
            () => setStatus((s) => (s === 'ready' ? s : 'failed')),
        );
        apply(api.approvals(workspaceId), setApprovals);
        apply(api.findings(workspaceId), (f) => { setFindings(f); setFindingsFailed(false); }, () => setFindingsFailed(true));
        apply(api.assets(workspaceId), (a) => { setAssets(a); setAssetsFailed(false); }, () => setAssetsFailed(true));
        apply(api.credits(workspaceId), setCredits);
        apply(api.workflow(workspaceId), (w) => { setWorkflow(w); setWorkflowState('ready'); }, () => setWorkflowState((s) => (s === 'ready' ? s : 'failed')));
    }, [workspaceId]);

    useEffect(() => {
        refresh();
        return () => {
            pollRef.current += 1;
        };
    }, [refresh]);

    // Started from outside this page: seen at once, not at the next poll.
    useEffect(() => {
        window.addEventListener(STARTED, refresh);
        return () => window.removeEventListener(STARTED, refresh);
    }, [refresh]);

    const groups = useMemo(() => groupTasks(threads, approvals), [threads, approvals]);
    const requests = useMemo(() => listRequests(threads, approvals), [threads, approvals]);
    const isActive = groups.active.length + groups.queued.length > 0;

    useEffect(() => {
        const tick = () => {
            if (!document.hidden) refresh();
        };
        const timer = window.setInterval(tick, isActive ? ACTIVE_POLL_MS : IDLE_POLL_MS);
        document.addEventListener('visibilitychange', tick);
        return () => {
            window.clearInterval(timer);
            document.removeEventListener('visibilitychange', tick);
        };
    }, [refresh, isActive]);

    useEffect(() => {
        const off = onChat((e) => {
            if (e.kind === 'finished') window.setTimeout(refresh, SETTLE_MS);
        });
        return () => void off.then((f) => f());
    }, [refresh]);

    useEffect(() => {
        void api.setBadge(requests.length).catch(() => undefined);
    }, [requests.length]);

    return {
        threads, groups, requests, approvals, assets, assetsFailed, credits, workflow, workflowState, findingsFailed, refresh,
        findings: findings ?? NONE,
        findingsLoaded: findings !== null,
        loaded: status !== 'loading',
        failed: status === 'failed',
    };
}

/** Which tasks run their commands on this machine. */
export function useAttached(): string[] {
    const [ids, setIds] = useState<string[]>([]);
    useEffect(() => {
        const load = () => void api.attached().then(setIds).catch(() => undefined);
        load();
        const off = onChat((e) => {
            if (e.kind === 'connected' || e.kind === 'detached') load();
        });
        return () => void off.then((f) => f());
    }, []);
    return ids;
}

/** The commands agents started on this machine. */
export function useJobs(): Job[] {
    const [jobs, setJobs] = useState<Job[]>([]);
    useEffect(() => {
        const load = () => {
            if (document.hidden) return;
            api.jobs()
                .then((next) => setJobs((prev) => (JSON.stringify(prev) === JSON.stringify(next) ? prev : next)))
                .catch(() => undefined);
        };
        load();
        const timer = window.setInterval(load, JOBS_POLL_MS);
        return () => window.clearInterval(timer);
    }, []);
    return jobs;
}
