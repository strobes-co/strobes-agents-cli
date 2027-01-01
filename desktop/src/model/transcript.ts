/** Builds a task's conversation from its saved events. */

import type { SavedEvent } from '../api';
import { toolKind, toolTitle } from './tools';

export interface Field {
    key: string;
    label: string;
    type: string;
    placeholder?: string;
    required: boolean;
    options: { label: string; value: unknown }[];
    initial?: unknown;
}

export interface Question {
    id: string;
    title: string;
    message: string;
    fields: Field[];
}

export type Item =
    | { kind: 'user'; key: string; text: string; at: string | null }
    | { kind: 'text'; key: string; text: string; at: string | null }
    | { kind: 'thinking'; key: string; text: string; ms?: number; at: string | null }
    | {
          kind: 'tool';
          key: string;
          name: string;
          args: unknown;
          result: unknown;
          state: 'running' | 'done' | 'failed';
          ms?: number;
          at: string | null;
      }
    /** Something an agent drew: see ui-nodes.tsx. */
    | { kind: 'ui'; key: string; nodes: unknown[] }
    | { kind: 'file'; key: string; name: string }
    | { kind: 'agent'; key: string; name: string; title: string; state: 'running' | 'done' | 'failed'; items: Item[] }
    | { kind: 'approval'; key: string; id: string; text: string; state: string }
    | { kind: 'question'; key: string; question: Question; state: string }
    /** What it set out to do. */
    | { kind: 'plan'; key: string; text: string; steps: number }
    | { kind: 'note'; key: string; tone: 'error' | 'info'; text: string };

/** Stopped by the server, to be resumed by a person. */
export interface Paused {
    runId: string;
    at: string | null;
    /** How long nothing was heard of it, when that is why. */
    silentMinutes?: number;
    /** Why, in the server's words, when it is something else. */
    message?: string;
}

export interface Transcript {
    items: Item[];
    /** The question the agent waits on, if any. */
    question?: Question;
    paused?: Paused;
    /** It works out how to go about it, before its first step. */
    isPlanning: boolean;
    /** Its last run has begun and not ended, whatever the list of tasks still says. */
    isGoing: boolean;
}

/** Saved events by id. Late ones can carry an earlier seq, so reads overlap. */
export type EventMap = Map<string, SavedEvent>;
export const SEQ_OVERLAP = 250;

/** `prev` itself when nothing is new, so the page doesn't redraw. */
export function mergeEvents(prev: EventMap, events: SavedEvent[]): EventMap {
    const fresh = events.filter((e) => !prev.has(e.id));
    if (fresh.length === 0) return prev;
    const next = new Map(prev);
    fresh.forEach((e) => next.set(e.id, e));
    return next;
}

export const nextAfterSeq = (events: EventMap): number => {
    let max = 0;
    events.forEach((e) => {
        if (e.seq > max) max = e.seq;
    });
    return Math.max(0, max - SEQ_OVERLAP);
};

const str = (v: unknown): string => (typeof v === 'string' ? v : '');
const num = (v: unknown): number | undefined => (typeof v === 'number' ? v : undefined);

function toQuestion(p: Record<string, unknown>): Question {
    const schema = (p.formSchema ?? {}) as { fields?: unknown };
    const listed = (Array.isArray(schema.fields) ? schema.fields : []).filter((f): f is Record<string, unknown> => !!f && typeof f === 'object');
    const fields = listed.map((f, i): Field => {
        const key = str(f.key) || `field_${i}`;
        return {
            key,
            label: str(f.label) || key,
            type: str(f.type) || 'text',
            placeholder: str(f.placeholder) || undefined,
            required: f.required === true,
            initial: f.default,
            options: (Array.isArray(f.options) ? f.options : []).map((o) =>
                o && typeof o === 'object'
                    ? { label: str(o.label) || String(o.value), value: o.value }
                    : { label: String(o), value: o },
            ),
        };
    });
    return {
        id: str(p.interruptId),
        title: str(p.title) || 'Input needed',
        message: str(p.message),
        fields: fields.length
            ? fields
            : [{ key: 'response', label: 'Your answer', type: 'text', required: true, options: [] }],
    };
}

/** Shell and code say so themselves; the call as such went through. */
const hasFailed = (result: unknown): boolean =>
    !!result && typeof result === 'object' && ((result as Record<string, unknown>).success === false || typeof (result as Record<string, unknown>).error === 'string');

export function buildTranscript(events: EventMap): Transcript {
    const sorted = [...events.values()].sort((a, b) => a.seq - b.seq);
    const items: Item[] = [];
    const agents = new Map<string, Extract<Item, { kind: 'agent' }>>();
    const tools = new Map<string, Extract<Item, { kind: 'tool' }>>();
    const approvals = new Map<string, Extract<Item, { kind: 'approval' }>>();
    const uis = new Map<string, Extract<Item, { kind: 'ui' }>>();
    const files = new Set<string>();
    const questions = new Map<string, Extract<Item, { kind: 'question' }>>();
    let isGoing = false;
    let paused: Paused | undefined;
    /** The run that began last: a stopped one can say it ended long after. */
    let run = '';
    let isPlanning = false;

    /** Where an event shows: a sub-agent's own list, or the conversation. */
    const listFor = (e: SavedEvent, p: Record<string, unknown>): Item[] => {
        const task = e.taskId || str(p.taskId);
        if (!task || task === 'supervisor') return items;
        let agent = agents.get(task);
        if (!agent) {
            agent = { kind: 'agent', key: `a${task}`, name: e.agentName || 'Agent', title: '', state: 'running', items: [] };
            agents.set(task, agent);
            items.push(agent);
        }
        return agent.items;
    };

    const take = (e: SavedEvent) => {
        const p = e.payload ?? {};
        const text = str(p.text).trim();
        const [group, step = str(p.status)] = e.type.split('.');
        if (e.runId && (e.type === 'run.created' || e.type === 'run.started')) run = e.runId;
        const isOld = !!run && !!e.runId && e.runId !== run;
        if (!isOld && group === 'preflight') isPlanning = step === 'started';
        // Something came after the pause: it was resumed.
        if (paused && group !== 'run' && !isOld) {
            paused = undefined;
            isGoing = true;
        }

        if (e.type === 'message.created') {
            if (e.actor === 'user' && text) items.push({ kind: 'user', key: e.id, text, at: e.ts });
        } else if (e.type === 'message.segment.completed') {
            if (text) listFor(e, p).push({ kind: 'text', key: e.id, text, at: e.ts });
        } else if (e.type === 'thinking.completed') {
            if (text) listFor(e, p).push({ kind: 'thinking', key: e.id, text, ms: num(p.duration_ms), at: e.ts });
        } else if (group === 'tool' && (step === 'start' || step === 'output' || step === 'failed')) {
            const callId = str(p.callId) || e.id;
            let tool = tools.get(callId);
            if (!tool) {
                tool = {
                    kind: 'tool',
                    key: `t${callId}`,
                    name: str(p.toolName) || 'tool',
                    args: p.arguments,
                    result: undefined,
                    state: 'running',
                    at: e.ts,
                };
                tools.set(callId, tool);
                // What it draws shows instead of the call.
                if (tool.name !== 'render_ui' && tool.name !== 'init_ui') listFor(e, p).push(tool);
            }
            if (step === 'output') Object.assign(tool, { state: hasFailed(p.result) ? 'failed' : 'done', result: p.result, ms: num(p.durationMs) });
            if (step === 'failed') Object.assign(tool, { state: 'failed', result: str(p.error) });
            const drawn = step === 'output' && (p.result as { nodes?: unknown; ui_id?: unknown } | null);
            if (drawn && Array.isArray(drawn.nodes) && toolKind(tool.name) === 'ui') {
                // The same id again adds to what is there.
                const id = str(drawn.ui_id) || e.id;
                const known = uis.get(id);
                if (known) known.nodes = [...known.nodes, ...drawn.nodes];
                else {
                    const item: Item = { kind: 'ui', key: `u${id}`, nodes: drawn.nodes };
                    uis.set(id, item);
                    listFor(e, p).push(item);
                }
            }
        } else if (group === 'preflight') {
            const plan = str(p.plan).trim();
            if (step === 'completed' && plan) items.push({ kind: 'plan', key: e.id, text: plan, steps: num(p.steps) ?? 0 });
        } else if (e.type === 'artifact.ready') {
            const name = str(p.name);
            if (name && !files.has(name)) {
                files.add(name);
                items.push({ kind: 'file', key: e.id, name });
            }
        } else if (group === 'task' && e.taskId && e.taskId !== 'supervisor') {
            listFor(e, p);
            const agent = agents.get(e.taskId);
            if (!agent) return;
            agent.title = str(p.title) || agent.title;
            if (e.agentName) agent.name = e.agentName;
            if (step === 'completed') agent.state = 'done';
            if (step === 'failed' || step === 'canceled') agent.state = 'failed';
        } else if (group === 'approval') {
            const id = str(p.approvalId);
            const known = approvals.get(id);
            if (known) known.state = step;
            else if (id && step === 'requested') {
                const item: Item = {
                    kind: 'approval',
                    key: `p${id}`,
                    id,
                    text: str(p.preview) || str(p.summary) || 'An action needs approval',
                    state: step,
                };
                approvals.set(id, item);
                items.push(item);
            }
        } else if (group === 'interrupt') {
            const id = str(p.interruptId);
            const known = questions.get(id);
            if (known) known.state = step;
            else if (id && step === 'requested') {
                const item: Item = { kind: 'question', key: `q${id}`, question: toQuestion(p), state: step };
                questions.set(id, item);
                items.push(item);
            }
        } else if (e.type === 'run.failed') {
            items.push({ kind: 'note', key: e.id, tone: 'error', text: str(p.error) || 'The run failed.' });
        } else if (e.type === 'run.canceled') {
            items.push({ kind: 'note', key: e.id, tone: 'info', text: 'Stopped.' });
        }
        if (e.type === 'run.started') {
            isGoing = true;
            paused = undefined;
        }
        if (!isOld && (e.type === 'run.failed' || e.type === 'run.canceled' || e.type === 'run.completed')) {
            isGoing = false;
            isPlanning = false;
            const metrics = (p.metrics ?? {}) as Record<string, unknown>;
            // Paused for an answer, it goes on with the answer.
            const isPaused = p.status === 'interrupted' && metrics.paused_reason === 'stale' && !!e.runId;
            paused = isPaused ? { runId: e.runId!, at: str(metrics.paused_at) || e.ts, silentMinutes: num(metrics.silent_minutes), ...(str(metrics.paused_message) && { message: str(metrics.paused_message) }) } : undefined;
            // Nothing goes on after its run: a call without an answer was cut off.
            tools.forEach((t) => {
                if (t.state === 'running') t.state = 'failed';
            });
            agents.forEach((a) => {
                if (a.state === 'running') a.state = e.type === 'run.completed' ? 'done' : 'failed';
            });
            if (e.type !== 'run.completed') {
                questions.forEach((q) => {
                    if (q.state === 'requested') q.state = 'expired';
                });
            }
        }
    };
    sorted.forEach((e) => {
        try {
            take(e);
        } catch {
            // One event of an unknown shape must not close the whole task.
        }
    });

    const open = [...questions.values()].filter((q) => q.state === 'requested').pop();
    return { items, question: open?.question, paused, isPlanning, isGoing };
}

/** Text still being written, by who writes it ('' is the main agent). */
export interface LiveText {
    taskId: string;
    thinking: boolean;
    text: string;
}

export function appendLive(live: LiveText[], chunk: LiveText): LiveText[] {
    const last = live[live.length - 1];
    if (last && last.taskId === chunk.taskId && last.thinking === chunk.thinking) {
        return [...live.slice(0, -1), { ...last, text: last.text + chunk.text }];
    }
    return [...live, chunk];
}

/** Drops what has been saved since: the conversation shows that instead. */
export function pruneLive(live: LiveText[], events: SavedEvent[]): LiveText[] {
    const saved = events.map((e) => str(e.payload?.text).trim()).filter(Boolean);
    if (live.length === 0 || saved.length === 0) return live;
    const next = live.filter((l) => {
        const text = l.text.trim();
        return !text || !saved.some((s) => s.startsWith(text) || text.startsWith(s));
    });
    return next.length === live.length ? live : next;
}

/** What an agent did between two things it said, shown as one line. */
export type Step = Extract<Item, { kind: 'tool' | 'thinking' }>;

export type Block =
    | { kind: 'steps'; key: string; steps: Step[] }
    | Exclude<Item, { kind: 'user' | 'tool' | 'thinking' }>;

export type Turn =
    | { kind: 'user'; key: string; text: string; at: string | null }
    | { kind: 'agent'; key: string; blocks: Block[]; seconds: number };

export function toBlocks(items: Item[]): Block[] {
    const blocks: Block[] = [];
    items.forEach((item) => {
        if (item.kind === 'user') return;
        if (item.kind === 'tool' || item.kind === 'thinking') {
            const last = blocks[blocks.length - 1];
            if (last?.kind === 'steps') last.steps.push(item);
            else blocks.push({ kind: 'steps', key: `s${item.key}`, steps: [item] });
        } else blocks.push(item);
    });
    return blocks;
}

/** From the first thing done to the last, in seconds. */
function span(items: Item[]): number {
    const times = items.flatMap((i) => ('at' in i && i.at ? [new Date(i.at).getTime()] : []));
    return times.length > 1 ? Math.max(0, (Math.max(...times) - Math.min(...times)) / 1000) : 0;
}

/** Of a finished turn: how it got there, and what there is to read. */
export function splitWork(blocks: Block[], pending: Set<string>): { work: Block[]; shown: Block[] } {
    const answer = blocks.reduce((last, b, i) => (b.kind === 'text' ? i : last), -1);
    const isWork = (b: Block, i: number) =>
        b.kind === 'steps' || b.kind === 'agent' || (b.kind === 'plan' && blocks.some((o) => o.kind === 'steps' || o.kind === 'agent' || o.kind === 'text')) || (b.kind === 'text' && i !== answer) || (b.kind === 'question' && b.state !== 'requested') || (b.kind === 'approval' && !pending.has(b.id));
    return { work: blocks.filter(isWork), shown: blocks.filter((b, i) => !isWork(b, i)) };
}

export const countSteps = (blocks: Block[]): number =>
    blocks.reduce((n, b) => n + (b.kind === 'steps' ? b.steps.filter((s) => s.kind === 'tool').length : b.kind === 'agent' ? countSteps(toBlocks(b.items)) : 0), 0);

/** The conversation as an exchange: a message, then everything done about it. */
export function toTurns(items: Item[]): Turn[] {
    const turns: Turn[] = [];
    let run: Item[] = [];
    const flush = () => {
        if (run.length) turns.push({ kind: 'agent', key: `r${run[0].key}`, blocks: toBlocks(run), seconds: span(run) });
        run = [];
    };
    items.forEach((item) => {
        if (item.kind !== 'user') return void run.push(item);
        flush();
        turns.push(item);
    });
    flush();
    return turns;
}

/** "Ran 4 commands and 2 other steps": what a finished group of steps was. */
export function stepsSummary(steps: Step[]): string {
    const tools = steps.filter((s) => s.kind === 'tool');
    if (tools.length === 0) return 'Thought it through';
    const commands = tools.filter((t) => ['shell', 'code'].includes(toolKind(t.name))).length;
    const others = tools.length - commands;
    const n = (count: number, one: string) => `${count} ${one}${count === 1 ? '' : 's'}`;
    if (!commands) return tools.length === 1 ? toolTitle(tools[0].name, tools[0].args) : n(others, 'step');
    return `Ran ${n(commands, 'command')}${others ? ` and ${n(others, 'other step')}` : ''}`;
}
