/** Work in phases that agents go through by themselves: pick one and run it, or make your own. */

import { Add, ArrowDown, ArrowUp, Copy, Flow, TrashCan } from '@carbon/icons-react';
import React, { useCallback, useEffect, useState } from 'react';
import { api, errorText, type Template } from '../../api';
import { finished, missingIn, move, newPhase, newTask, newWorkflow, spoken, variablesIn, type PhaseSpec, type TaskSpec, type WorkflowSpec } from '../../model/library';
import { Button, Confirm, Dialog, IconButton, Segments, Spinner, type Ask } from '../kit';
import { useToasts } from '../toasts';
import { Field, Item, Split, Title, useLoad, Waiting } from './common';

type Whose = 'org' | 'system';
const isOrg = (slug: string) => slug.startsWith('custom:');

interface Agent {
    id: string;
    name: string;
}

const TaskForm: React.FC<{ task: TaskSpec; agents: Agent[]; onChange: (t: TaskSpec) => void; onMove: (by: number) => void; onRemove: () => void }> = ({ task, agents, onChange, onMove, onRemove }) => {
    const kind = String(task.kind ?? 'agent');
    const isKnown = !task.agent_type || agents.some((a) => a.id === task.agent_type);
    return (
        <div className="phase__step">
            <div className="phase__step-head">
                <input aria-label="Task" placeholder="What to do" value={task.title} onChange={(e) => onChange({ ...task, title: e.target.value })} />
                <IconButton label="Move up" onClick={() => onMove(-1)}><ArrowUp size={16} /></IconButton>
                <IconButton label="Move down" onClick={() => onMove(1)}><ArrowDown size={16} /></IconButton>
                <IconButton label="Remove the task" onClick={onRemove}><TrashCan size={16} /></IconButton>
            </div>
            {kind === 'agent' ? (
                <>
                    <textarea aria-label="Instructions" rows={4} placeholder="How to do it, and what to leave behind. Use {target} for what the run is asked for." value={task.instructions} onChange={(e) => onChange({ ...task, instructions: e.target.value })} />
                    <select aria-label="Agent" value={task.agent_type ?? ''} onChange={(e) => onChange({ ...task, agent_type: e.target.value || undefined })}>
                        <option value="">Any fitting agent</option>
                        {!isKnown && <option value={task.agent_type}>{spoken(task.agent_type!)}</option>}
                        {agents.map((a) => <option key={a.id} value={a.id}>{a.name}</option>)}
                    </select>
                </>
            ) : <p className="faint">{kind === 'command' ? 'Runs a command.' : 'Runs a scan.'} It is kept as it is.</p>}
        </div>
    );
};

const Editor: React.FC<{ start: WorkflowSpec; overwrite: string | null; onClose: () => void; onSaved: (slug: string) => void }> = ({ start, overwrite, onClose, onSaved }) => {
    const [spec, setSpec] = useState(start);
    const [agents, setAgents] = useState<Agent[]>([]);
    const [error, setError] = useState('');
    const [busy, setBusy] = useState(false);
    useEffect(() => void api.agents().then((a) => setAgents([...a].sort((x, y) => x.name.localeCompare(y.name))), () => undefined), []);
    const phase = (i: number, part: Partial<PhaseSpec>) => setSpec((s) => ({ ...s, phases: s.phases.map((p, k) => (k === i ? { ...p, ...part } : p)) }));
    const save = async (e: React.FormEvent) => {
        e.preventDefault();
        const missing = missingIn(spec);
        if (missing) return setError(missing);
        setBusy(true);
        setError('');
        try {
            // Asked for when it runs: what is named here, and whatever the text mentions.
            const named = spec.required_variables.map((v) => v.trim()).filter(Boolean);
            const used = overwrite || start.phases[0]?.key ? [] : variablesIn(spec);
            onSaved(await api.saveTemplate(finished({ ...spec, required_variables: [...new Set([...named, ...used])] }), overwrite));
        } catch (err) {
            setError(errorText(err));
        } finally {
            setBusy(false);
        }
    };
    return (
        <form className="editor" onSubmit={(e) => void save(e)}>
            <Field label="Name"><input value={spec.name} placeholder="Quarterly API review" onChange={(e) => setSpec({ ...spec, name: e.target.value })} /></Field>
            <Field label="Description"><textarea rows={2} value={spec.description} onChange={(e) => setSpec({ ...spec, description: e.target.value })} /></Field>
            <Field label="Asked for at each run" note="Names separated by commas. In a task, {target} stands for what was entered."><input value={spec.required_variables.join(', ')} onChange={(e) => setSpec({ ...spec, required_variables: e.target.value.split(',').map((v) => v.trimStart()) })} /></Field>
            {spec.phases.map((p, i) => (
                <fieldset key={i} className="phase">
                    <legend>Phase {i + 1}</legend>
                    <div className="phase__step-head">
                        <input aria-label={`Phase ${i + 1}`} placeholder="Reconnaissance" value={p.name} onChange={(e) => phase(i, { name: e.target.value })} />
                        <IconButton label="Move up" onClick={() => setSpec((s) => ({ ...s, phases: move(s.phases, i, -1) }))}><ArrowUp size={16} /></IconButton>
                        <IconButton label="Move down" onClick={() => setSpec((s) => ({ ...s, phases: move(s.phases, i, 1) }))}><ArrowDown size={16} /></IconButton>
                        <IconButton label="Remove the phase" onClick={() => setSpec((s) => ({ ...s, phases: s.phases.filter((_, k) => k !== i) }))}><TrashCan size={16} /></IconButton>
                    </div>
                    {p.tasks.map((t, k) => (
                        <TaskForm
                            key={k} task={t} agents={agents}
                            onChange={(next) => phase(i, { tasks: p.tasks.map((x, n) => (n === k ? next : x)) })}
                            onMove={(by) => phase(i, { tasks: move(p.tasks, k, by) })}
                            onRemove={() => phase(i, { tasks: p.tasks.filter((_, n) => n !== k) })}
                        />
                    ))}
                    <Button onClick={() => phase(i, { tasks: [...p.tasks, newTask()] })}><Add size={16} />Add a task</Button>
                </fieldset>
            ))}
            <Button look="line" onClick={() => setSpec((s) => ({ ...s, phases: [...s.phases, newPhase()] }))}><Add size={16} />Add a phase</Button>
            {error && <p className="noted noted--error" role="alert">{error}</p>}
            <div className="editor__foot"><Button look="line" onClick={onClose}>Cancel</Button><Button look="solid" type="submit" disabled={busy}>{busy ? 'Saving' : 'Save workflow'}</Button></div>
        </form>
    );
};

const Run: React.FC<{ template: Template | null; workspaceId: string; onClose: () => void; onRan: () => void }> = ({ template, workspaceId, onClose, onRan }) => {
    const [values, setValues] = useState<Record<string, string>>({});
    const [error, setError] = useState('');
    const [busy, setBusy] = useState(false);
    useEffect(() => {
        setValues({});
        setError('');
    }, [template]);
    const asked = template?.requiredVariables ?? [];
    const canRun = asked.every((v) => values[v]?.trim()) && !busy;
    const run = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!template || !canRun) return;
        setBusy(true);
        setError('');
        try {
            await api.runTemplate(workspaceId, template.slug, Object.fromEntries(asked.map((v) => [v, values[v].trim()])));
            onRan();
        } catch (err) {
            setError(errorText(err));
        } finally {
            setBusy(false);
        }
    };
    return (
        <Dialog open={!!template} title={`Run ${template?.name ?? ''}`} className="dialog--form" onClose={onClose}>
            <form onSubmit={(e) => void run(e)}>
                <p>It runs in this workspace, in Strobes’ cloud, and uses credits. It goes on when you close the app.</p>
                {asked.map((v, i) => <Field key={v} label={spoken(v)}><input autoFocus={i === 0} value={values[v] ?? ''} placeholder={v.includes('target') || v.includes('url') ? 'https://app.example.com' : ''} onChange={(e) => setValues((all) => ({ ...all, [v]: e.target.value }))} /></Field>)}
                {error && <p className="noted noted--error" role="alert">{error}</p>}
                <div className="dialog__actions"><Button look="line" onClick={onClose}>Cancel</Button><Button look="solid" type="submit" disabled={!canRun}>{busy ? 'Starting' : 'Run'}</Button></div>
            </form>
        </Dialog>
    );
};

const Workflows: React.FC<{ workspaceId: string; onRan: () => void }> = ({ workspaceId, onRan }) => {
    const { fail, say } = useToasts();
    const templates = useLoad(useCallback(() => api.templates(), []));
    const [query, setQuery] = useState('');
    const [whose, setWhose] = useState<Whose>('system');
    const [picked, setPicked] = useState('');
    const [running, setRunning] = useState<Template | null>(null);
    const [editing, setEditing] = useState<{ spec: WorkflowSpec; overwrite: string | null } | null>(null);
    const [opening, setOpening] = useState('');
    const [ask, setAsk] = useState<Ask | null>(null);
    if (!templates.data) return <Waiting of={templates} label="Loading workflows" />;
    const needle = query.trim().toLowerCase();
    const hits = templates.data.filter((t) => isOrg(t.slug) === (whose === 'org') && `${t.name} ${t.description}`.toLowerCase().includes(needle));
    const open = hits.find((t) => t.slug === picked) ?? hits[0];
    const edit = async (t: Template, isCopy: boolean) => {
        setOpening(t.slug);
        try {
            const spec = await api.template(t.slug);
            setEditing({ spec: { ...spec, name: isCopy ? `${spec.name} (copy)` : spec.name }, overwrite: isCopy ? null : t.slug });
        } catch (e) {
            fail(e);
        } finally {
            setOpening('');
        }
    };
    return (
        <>
            <Split
                search="Search workflows" query={query} onQuery={setQuery} isEmpty={hits.length === 0 && !!needle} shownKey={editing ? `edit ${editing.overwrite}` : open?.slug ?? ''}
                add={{ label: 'New workflow', onClick: () => setEditing({ spec: newWorkflow(), overwrite: null }) }}
                head={<Segments label="Whose" value={whose} options={[{ value: 'system', label: 'By Strobes' }, { value: 'org', label: 'Yours' }]} onChange={(w) => { setWhose(w); setEditing(null); }} />}
                list={<>{hits.map((t) => <Item key={t.slug} group="workflow" isOpen={!editing && t.slug === open?.slug} icon={<Flow size={16} />} title={t.name} meta={`${t.phaseCount} ${t.phaseCount === 1 ? 'phase' : 'phases'}`} onClick={() => { setPicked(t.slug); setEditing(null); }} />)}{hits.length === 0 && !needle && <p className="note">Your organization has no workflows yet.</p>}</>}
            >
                {editing ? (
                    <>
                        <Title name={editing.overwrite ? `Edit ${editing.spec.name}` : editing.spec.name ? 'A copy to change' : 'New workflow'} />
                        <Editor
                            key={editing.overwrite ?? editing.spec.name} start={editing.spec} overwrite={editing.overwrite} onClose={() => setEditing(null)}
                            onSaved={(slug) => { setEditing(null); setWhose('org'); setPicked(slug); templates.reload(); say('The workflow is saved'); }}
                        />
                    </>
                ) : open && (
                    <>
                        <Title name={open.name} about={open.description} facts={[`${open.phaseCount} ${open.phaseCount === 1 ? 'phase' : 'phases'}`, `Version ${open.version}`]}>
                            {isOrg(open.slug) && <IconButton label="Delete" side="bottom" onClick={() => setAsk({ title: `Delete ${open.name}?`, body: 'Runs that started from it go on. The workflow itself can’t be brought back.', action: 'Delete', run: () => void api.deleteTemplate(open.slug).then(templates.reload, fail) })}><TrashCan size={16} /></IconButton>}
                            <IconButton label="Copy and change" side="bottom" disabled={!!opening} onClick={() => void edit(open, true)}>{opening === open.slug ? <Spinner /> : <Copy size={16} />}</IconButton>
                            {isOrg(open.slug) && <Button look="line" disabled={!!opening} onClick={() => void edit(open, false)}>Edit</Button>}
                            <Button look="solid" onClick={() => setRunning(open)}>Run</Button>
                        </Title>
                        <h3>Phases</h3>
                        <ol className="plain">{[...open.phases].sort((a, b) => a.order - b.order).map((p) => <li key={p.key}>{p.name}<small>{p.taskCount} {p.taskCount === 1 ? 'task' : 'tasks'}</small></li>)}</ol>
                        {open.requiredVariables.length > 0 && <><h3>Asked for at each run</h3><p>{open.requiredVariables.map(spoken).join(', ')}</p></>}
                    </>
                )}
            </Split>
            <Run template={running} workspaceId={workspaceId} onClose={() => setRunning(null)} onRan={() => { setRunning(null); say('The workflow is running'); onRan(); }} />
            <Confirm ask={ask} onClose={() => setAsk(null)} />
        </>
    );
};

export default Workflows;
