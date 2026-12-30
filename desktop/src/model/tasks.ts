/** Turns a workspace's tasks and pending approvals into what the lists show. */

import type { Approval, Thread } from '../api';

export type TaskState = 'waiting' | 'running' | 'queued' | 'done' | 'failed' | 'stopped' | 'idle';

const STATE_BY_STATUS: Record<string, TaskState | undefined> = {
    __proto__: null as never,
    running: 'running',
    streaming: 'running',
    // Parked on a question: nothing moves until a person answers.
    interrupted: 'waiting',
    queued: 'queued',
    pending: 'queued',
    completed: 'done',
    failed: 'failed',
    cancelled: 'stopped',
    canceled: 'stopped',
};

export const STATE_LABEL: Record<TaskState, string> = {
    waiting: 'Needs you',
    running: 'Running',
    queued: 'Up next',
    done: 'Finished',
    failed: 'Failed',
    stopped: 'Stopped',
    idle: 'Not started',
};

export const stateOf = (status: string): TaskState => STATE_BY_STATUS[status.toLowerCase()] ?? 'idle';

/**
 * What the open task is doing, from what is known of it: its own connection
 * (`running`, null when there is none), its saved events, and the list of
 * tasks, which is read less often and leaves out one that has just begun.
 */
export function openState(listed: TaskState, now: { asks: boolean; running: boolean | null; isGoing: boolean }): TaskState {
    if (now.asks) return 'waiting';
    if (now.running) return 'running';
    const isListed = listed === 'running' || listed === 'queued';
    if (now.running === false) return isListed ? (now.isGoing ? 'running' : 'done') : listed;
    return now.isGoing && (listed === 'queued' || listed === 'idle') ? 'running' : listed;
}

export const isOpen = (state: TaskState) => state === 'waiting' || state === 'running' || state === 'queued';

/** Chats started on the web are stored as "Task: <first words>". */
export const taskTitle = (title?: string | null) => (title || '').replace(/^Task:\s*/i, '').trim() || 'Untitled task';

export interface TaskRow {
    id: string;
    title: string;
    state: TaskState;
    since: string | null;
}

export interface TaskGroups {
    active: TaskRow[];
    queued: TaskRow[];
    finished: TaskRow[];
}

export function groupTasks(threads: Thread[], approvals: Approval[]): TaskGroups {
    const asked = new Set(approvals.map((a) => a.thread_id));
    const groups: TaskGroups = { active: [], queued: [], finished: [] };
    threads.forEach((t) => {
        const own = stateOf(t.status);
        // A finished run can leave an approval behind; it still waits for someone.
        const state = asked.has(t.id) ? 'waiting' : own;
        const row = { id: t.id, title: taskTitle(t.title), state, since: isOpen(state) ? t.created_at : t.updated_at };
        if (state === 'queued') groups.queued.push(row);
        else if (isOpen(state)) groups.active.push(row);
        else groups.finished.push(row);
    });
    return groups;
}

/** Something a person has to approve or answer before a task can go on. */
export interface TaskRequest {
    key: string;
    threadId: string;
    title: string;
    taskName: string;
    since: string | null;
    /** Set for a single approval, which can be decided without opening the task. */
    approvalId?: string;
}

/** One per task, so a bulk change doesn't fill the bar. */
export function listRequests(threads: Thread[], approvals: Approval[]): TaskRequest[] {
    const byThread = new Map<string, Approval[]>();
    approvals.forEach((a) => byThread.set(a.thread_id, [...(byThread.get(a.thread_id) ?? []), a]));
    const name = (id: string) => taskTitle(threads.find((t) => t.id === id)?.title);
    const requests: TaskRequest[] = [...byThread].map(([threadId, list]) => ({
        // By approval: a later one is a new request, not the one already hidden.
        key: list.map((a) => a.id).sort().join(','),
        threadId,
        taskName: name(threadId),
        since: list[0].created_at,
        title: list.length > 1 ? `Approve ${list.length} actions` : list[0].summary || 'Approve an action',
        approvalId: list.length === 1 ? list[0].id : undefined,
    }));
    threads
        .filter((t) => stateOf(t.status) === 'waiting' && !byThread.has(t.id))
        .forEach((t) =>
            requests.push({
                key: `question:${t.id}:${t.updated_at}`,
                threadId: t.id,
                taskName: taskTitle(t.title),
                since: t.updated_at,
                // The list doesn't say which: a question, or a run the server paused.
                title: 'Paused until you look at it',
            }),
        );
    return requests;
}

/** Compact age: "now", "6m", "3h", "2d". */
/** A suggested text goes after what is being written, never over it. */
export const withSuggestion = (now: string, text: string): string =>
    !now.trim() ? text : now.includes(text) ? now : `${now.trimEnd()}\n\n${text}`;

export function shortAge(iso: string | null | undefined, now = Date.now()): string {
    const then = iso ? new Date(iso).getTime() : NaN;
    if (Number.isNaN(then)) return '';
    const mins = Math.floor((now - then) / 60_000);
    if (mins < 1) return 'now';
    if (mins < 60) return `${mins}m`;
    const hours = Math.floor(mins / 60);
    return hours < 24 ? `${hours}h` : `${Math.floor(hours / 24)}d`;
}

export function duration(seconds: number): string {
    if (seconds < 60) return `${Math.floor(seconds)}s`;
    const mins = Math.floor(seconds / 60);
    return mins < 60 ? `${mins}m ${Math.floor(seconds % 60)}s` : `${Math.floor(mins / 60)}h ${mins % 60}m`;
}

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? '' : 's'}`;

/** "1 task running, 2 waiting for you and 3 up next." */
export function tasksSentence({ active, queued }: TaskGroups): string {
    const running = active.filter((t) => t.state === 'running').length;
    const waiting = active.length - running;
    const parts: string[] = [];
    if (running) parts.push(`${plural(running, 'task')} running`);
    if (waiting) parts.push(`${waiting} waiting for you`);
    if (queued.length) parts.push(`${queued.length} up next`);
    if (parts.length === 0) return 'Nothing is running right now.';
    const last = parts.pop();
    return `${parts.length ? `${parts.join(', ')} and ` : ''}${last}.`;
}
