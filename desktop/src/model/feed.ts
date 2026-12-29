/** Turns what happened in a workspace into the messages the Overview opens on. */

import type { Finding } from '../api';
import type { TaskRow } from './tasks';

export type FeedEntry =
    | { kind: 'findings'; key: string; at: string; items: Finding[] }
    | { kind: 'finished' | 'failed'; key: string; at: string; items: TaskRow[] };

/** Same-kind events closer than this read as one message. */
const GROUP_MS = 3 * 60 * 60 * 1000;
const MAX_ENTRIES = 6;

const time = (iso: string) => new Date(iso).getTime() || 0;

/** Newest last, as in a chat. Items inside a message are newest first. */
export function buildFeed(findings: Finding[], finished: TaskRow[]): FeedEntry[] {
    const events = [
        ...findings.map((f) => ({ kind: 'findings' as const, id: `f${f.id}`, at: f.created ?? '', item: f })),
        ...finished
            .filter((t) => t.state === 'done' || t.state === 'failed')
            .map((t) => ({
                kind: t.state === 'failed' ? ('failed' as const) : ('finished' as const),
                id: `t${t.id}`,
                at: t.since ?? '',
                item: t,
            })),
    ].sort((a, b) => time(b.at) - time(a.at));

    const entries: FeedEntry[] = [];
    let oldest = 0;
    events.forEach(({ kind, id, at, item }) => {
        const last = entries[entries.length - 1];
        if (last?.kind === kind && oldest - time(at) < GROUP_MS) (last.items as unknown[]).push(item);
        else entries.push({ kind, key: id, at, items: [item] } as FeedEntry);
        oldest = time(at);
    });
    return entries.slice(0, MAX_ENTRIES).reverse();
}
