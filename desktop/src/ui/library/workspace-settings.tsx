/** What agents are told about a workspace, and how they work in it. */

import React, { useCallback, useEffect, useState } from 'react';
import { api, errorText, type Model, type WorkspaceSettings as Values } from '../../api';
import { Button, Dialog, Select, Switch } from '../kit';
import { useToasts } from '../toasts';
import { Field, useLoad, Waiting } from './common';

export const EFFORTS = [['low', 'Low'], ['medium', 'Medium'], ['high', 'High'], ['xhigh', 'X-high'], ['max', 'Max']] as const;

export function useModels(): Model[] {
    const [models, setModels] = useState<Model[]>([]);
    useEffect(() => void api.models().then((m) => setModels(m.models), () => undefined), []);
    return models;
}

export const ModelSelect: React.FC<{ value: number | null; none: string; models: Model[]; disabled?: boolean; onChange: (id: number | null) => void }> = ({ value, none, models, disabled, onChange }) => (
    <Select
        label="Model" value={value ?? 0} disabled={disabled} onChange={(id) => onChange(id || null)}
        groups={[
            { options: [{ value: 0, label: none }, ...(value !== null && !models.some((m) => m.id === value) ? [{ value, label: `Model ${value}` }] : [])] },
            { options: models.map((m) => ({ value: m.id, label: m.name })) },
        ]}
    />
);

export const EffortSelect: React.FC<{ value: string | null; disabled?: boolean; onChange: (e: string | null) => void }> = ({ value, disabled, onChange }) => (
    <Select<string> label="Effort" value={value ?? ''} disabled={disabled} onChange={(e) => onChange(e || null)} groups={[{ options: [{ value: '', label: 'Automatic' }, ...EFFORTS.map(([id, label]) => ({ value: id, label }))] }]} />
);

/** Only what differs: another person's change to something else stays. */
const changed = <T extends object>(was: T, now: T): Partial<T> =>
    Object.fromEntries(Object.entries(now).filter(([k, v]) => JSON.stringify(v) !== JSON.stringify(was[k as keyof T]))) as Partial<T>;

const Form: React.FC<{ workspaceId: string; start: Values; onClose: () => void; onSaved: () => void }> = ({ workspaceId, start, onClose, onSaved }) => {
    const { say } = useToasts();
    const models = useModels();
    const [now, setNow] = useState(start);
    const [error, setError] = useState('');
    const [busy, setBusy] = useState(false);
    const change = (part: Partial<Values>) => setNow((n) => ({ ...n, ...part }));
    const changes = changed(start, now);
    const isLocked = !start.can_edit;
    const save = async (e: React.FormEvent) => {
        e.preventDefault();
        if (busy || !now.name.trim()) return;
        setBusy(true);
        setError('');
        try {
            await api.changeWorkspace(workspaceId, changes);
            say('The settings are saved');
            onSaved();
        } catch (err) {
            setError(errorText(err));
        } finally {
            setBusy(false);
        }
    };
    return (
        <form onSubmit={(e) => void save(e)}>
            {isLocked && <p className="noted">Only owners of this workspace can change these.</p>}
            <Field label="Name"><input disabled={isLocked} value={now.name} onChange={(e) => change({ name: e.target.value })} /></Field>
            <Field label="Description"><textarea rows={2} disabled={isLocked} value={now.description} onChange={(e) => change({ description: e.target.value })} /></Field>
            <Field label="Scope" note="What agents may test, and what they must leave alone."><textarea rows={4} disabled={isLocked} value={now.scope} placeholder={'In scope: app.example.com\nOut of scope: payments.example.com'} onChange={(e) => change({ scope: e.target.value })} /></Field>
            <Field label="Instructions" note="Agents read these in every task here."><textarea rows={4} disabled={isLocked} value={now.custom_instructions} onChange={(e) => change({ custom_instructions: e.target.value })} /></Field>
            <Field label="Tags" note="Separated by commas."><input disabled={isLocked} value={now.tags.join(', ')} onChange={(e) => change({ tags: e.target.value.split(',').map((t) => t.trimStart()) })} onBlur={() => change({ tags: now.tags.map((t) => t.trim()).filter(Boolean) })} /></Field>
            <div className="pair">
                <Field label="Model"><ModelSelect value={now.default_model_id} none="Organization’s default" models={models} disabled={isLocked} onChange={(id) => change({ default_model_id: id })} /></Field>
                <Field label="Effort"><EffortSelect value={now.default_reasoning_effort} disabled={isLocked} onChange={(e) => change({ default_reasoning_effort: e })} /></Field>
            </div>
            <div className="setting"><div><h3>Stop between phases of a workflow</h3><p>A person approves each phase before the next starts.</p></div><Switch label="Stop between phases of a workflow" disabled={isLocked} on={now.supervisor_mode === 'user'} onChange={(on) => change({ supervisor_mode: on ? 'user' : 'auto' })} /></div>
            {error && <p className="noted noted--error" role="alert">{error}</p>}
            <div className="dialog__actions"><Button look="line" onClick={onClose}>{isLocked ? 'Close' : 'Cancel'}</Button>{!isLocked && <Button look="solid" type="submit" disabled={busy || !now.name.trim() || Object.keys(changes).length === 0}>{busy ? 'Saving' : 'Save'}</Button>}</div>
        </form>
    );
};

const Body: React.FC<{ workspaceId: string; onClose: () => void; onSaved: () => void }> = (props) => {
    const { workspaceId } = props;
    const values = useLoad(useCallback(() => api.workspaceSettings(workspaceId), [workspaceId]));
    return values.data ? <Form {...props} start={values.data} /> : <Waiting of={values} label="Loading the settings" />;
};

const WorkspaceSettings: React.FC<{ workspaceId: string; open: boolean; onClose: () => void; onSaved: () => void }> = ({ open, ...props }) => (
    <Dialog open={open} title="Workspace settings" className="dialog--form dialog--tall" onClose={props.onClose}>{open && <Body {...props} />}</Dialog>
);

export default WorkspaceSettings;
