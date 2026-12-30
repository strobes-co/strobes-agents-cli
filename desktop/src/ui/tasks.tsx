/** Every task of the workspace, as a page: the panel beside it is for keeping an eye on them. */

import { Add, Laptop, Search, StopFilledAlt } from '@carbon/icons-react';
import React, { useEffect, useMemo, useState } from 'react';
import { api, type Thread } from '../api';
import { groupTasks, isOpen, shortAge, STATE_LABEL, type TaskRow, type TaskState } from '../model/tasks';
import { Button, IconButton, Segments, StateMark, usePages } from './kit';
import { useToasts } from './toasts';
import { Loading } from './turns';
import type { WorkspaceData } from './use-workspace';

/** As many as the server gives when it isn't asked for more. */
export const LISTED = 50;

type Which = 'all' | 'waiting' | 'running' | 'done' | 'failed';
const IN: Record<Exclude<Which, 'all'>, TaskState[]> = { waiting: ['waiting'], running: ['running', 'queued'], done: ['done', 'idle'], failed: ['failed', 'stopped'] };
const LABEL: Record<Which, string> = { all: 'All', waiting: 'Needs you', running: 'Running', done: 'Finished', failed: 'Failed' };

const Tasks: React.FC<{ workspaceId: string; data: WorkspaceData; attached: string[]; onOpen: (id: string) => void; onNew: () => void }> = ({ workspaceId, data, attached, onOpen, onNew }) => {
    const { fail } = useToasts();
    const [query, setQuery] = useState('');
    const [which, setWhich] = useState<Which>('all');
    const [older, setOlder] = useState<Thread[]>([]);
    const [stopping, setStopping] = useState<string[]>([]);
    const mayHaveMore = data.threads.length >= LISTED;
    useEffect(() => {
        if (mayHaveMore) void api.allThreads(workspaceId).then(setOlder, () => undefined);
    }, [mayHaveMore, workspaceId]);
    const rows = useMemo(() => {
        // What is read all the time says how those stand now.
        const latest = new Set(data.threads.map((t) => t.id));
        const { active, queued, finished } = groupTasks([...data.threads, ...older.filter((t) => !latest.has(t.id))], data.approvals);
        const waits = (t: TaskRow) => Number(t.state === 'waiting');
        return [...[...active].sort((a, b) => waits(b) - waits(a)), ...queued, ...finished];
    }, [data.threads, data.approvals, older]);
    const needle = query.trim().toLowerCase();
    const found = rows.filter((r) => r.title.toLowerCase().includes(needle));
    const counted = (w: Which) => (w === 'all' ? found : found.filter((r) => IN[w].includes(r.state)));
    const hits = counted(which);
    const { rows: shown, pager } = usePages(hits, (r) => r.id, null, `${which} ${needle}`);
    const stop = async (id: string) => {
        setStopping((s) => [...s, id]);
        await api.stopTask(workspaceId, id).then(data.refresh, fail);
        setStopping((s) => s.filter((x) => x !== id));
    };
    if (!data.loaded) return <Loading label="Loading tasks" />;
    return (
        <div className="tasks">
            <div className="tasks__bar">
                <label className="search"><Search size={16} /><input placeholder="Search tasks" value={query} onChange={(e) => setQuery(e.target.value)} /></label>
                <Segments label="Which tasks" value={which} options={(Object.keys(LABEL) as Which[]).map((w) => ({ value: w, label: `${LABEL[w]} ${counted(w).length}` }))} onChange={setWhich} />
                <Button look="line" onClick={onNew}><Add size={16} />New task</Button>
            </div>
            <div className="scroll">
                {shown.map((r) => (
                    <div key={r.id} className="line">
                        <button type="button" className="row" title={r.title} onClick={() => onOpen(r.id)}>
                            <StateMark state={r.state} />
                            <span className="row__title">{r.title}</span>
                            {attached.includes(r.id) && <span className="row__meta" title="Runs on this computer"><Laptop size={16} /></span>}
                            <span className="row__meta tasks__state">{STATE_LABEL[r.state]}</span>
                            <span className="row__meta tasks__age">{shortAge(r.since)}</span>
                        </button>
                        <span className="tasks__act">{isOpen(r.state) && <IconButton label="Stop" side="left" aria-label={`Stop ${r.title}`} disabled={stopping.includes(r.id)} onClick={() => void stop(r.id)}><StopFilledAlt size={16} /></IconButton>}</span>
                    </div>
                ))}
                {shown.length === 0 && <p className="note">{rows.length > 0 ? 'Nothing matches.' : data.failed ? 'Couldn’t load the tasks.' : 'No tasks yet.'}</p>}
            </div>
            {pager}
        </div>
    );
};

export default Tasks;
