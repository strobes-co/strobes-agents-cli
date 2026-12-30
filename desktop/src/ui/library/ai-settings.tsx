/** The organization's defaults for its agents: models and what they may spend. */

import React, { useCallback, useState } from 'react';
import { api, errorText, type AiSettings as Values } from '../../api';
import { Button, Switch } from '../kit';
import { useToasts } from '../toasts';
import { Field, useLoad, Waiting } from './common';
import { EffortSelect, ModelSelect, useModels } from './workspace-settings';

const Credits: React.FC<{ value: number | null; onChange: (v: number | null) => void }> = ({ value, onChange }) => (
    <input type="number" min="0" step="any" placeholder="No limit" value={value ?? ''} onChange={(e) => onChange(e.target.value === '' ? null : Number(e.target.value))} />
);

const part = <T extends object>(was: T, now: T): Partial<T> => Object.fromEntries(Object.entries(now).filter(([k, v]) => v !== was[k as keyof T])) as Partial<T>;

const Form: React.FC<{ start: Values; onSaved: (v: Values) => void }> = ({ start, onSaved }) => {
    const { say } = useToasts();
    const models = useModels();
    const [budget, setBudget] = useState(start.budget);
    const [picks, setPicks] = useState(start.models);
    const [error, setError] = useState('');
    const [busy, setBusy] = useState(false);
    const changes = { budget: part(start.budget, budget), models: part(start.models, picks) };
    const isChanged = Object.keys(changes.budget).length + Object.keys(changes.models).length > 0;
    const save = async (e: React.FormEvent) => {
        e.preventDefault();
        if (busy || !isChanged) return;
        setBusy(true);
        setError('');
        try {
            onSaved(await api.changeAi(changes));
            say('The AI settings are saved');
        } catch (err) {
            setError(errorText(err));
        } finally {
            setBusy(false);
        }
    };
    return (
        <form className="editor" onSubmit={(e) => void save(e)}>
            <p className="faint">These apply to everyone in your organization. A workspace can have its own model.</p>
            <div className="pair">
                <Field label="Model for agents"><ModelSelect value={picks.default_model_id} none="Strobes’ default" models={models} onChange={(id) => setPicks({ ...picks, default_model_id: id })} /></Field>
                <Field label="Effort"><EffortSelect value={picks.default_reasoning_effort} onChange={(v) => setPicks({ ...picks, default_reasoning_effort: v })} /></Field>
            </div>
            <div className="pair">
                <Field label="Model for their helpers"><ModelSelect value={picks.sub_agent_model_id} none="Same as the agent" models={models} onChange={(id) => setPicks({ ...picks, sub_agent_model_id: id })} /></Field>
                <Field label="Effort"><EffortSelect value={picks.sub_agent_reasoning_effort} onChange={(v) => setPicks({ ...picks, sub_agent_reasoning_effort: v })} /></Field>
            </div>
            <div className="pair">
                <Field label="Credits for a workspace"><Credits value={budget.default_workspace_credits} onChange={(v) => setBudget({ ...budget, default_workspace_credits: v })} /></Field>
                <Field label="Credits for a task"><Credits value={budget.default_task_credits} onChange={(v) => setBudget({ ...budget, default_task_credits: v })} /></Field>
            </div>
            <div className="setting"><div><h3>Stop a workspace at its limit</h3><p>Off, people are only told.</p></div><Switch label="Stop a workspace at its limit" on={budget.hard_stop_workspace} onChange={(on) => setBudget({ ...budget, hard_stop_workspace: on })} /></div>
            <div className="setting"><div><h3>Stop a task at its limit</h3><p>Off, people are only told.</p></div><Switch label="Stop a task at its limit" on={budget.hard_stop_task} onChange={(on) => setBudget({ ...budget, hard_stop_task: on })} /></div>
            {error && <p className="noted noted--error" role="alert">{error}</p>}
            <div className="editor__foot"><Button look="solid" type="submit" disabled={busy || !isChanged}>{busy ? 'Saving' : 'Save'}</Button></div>
        </form>
    );
};

const AiSettings: React.FC = () => {
    const values = useLoad(useCallback(() => api.aiSettings(), []));
    // Again from what the server kept, once it is saved.
    return values.data ? <Form key={JSON.stringify([values.data.budget, values.data.models])} start={values.data} onSaved={values.set} /> : <Waiting of={values} label="Loading the AI settings" />;
};

export default AiSettings;
