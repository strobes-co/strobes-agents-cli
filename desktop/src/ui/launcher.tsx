/** Starts a pentest, or any workflow, in as few steps as there are: what, how thorough, where. */

import { ApplicationWeb, ApiKey, Bot, Cloud, Code, EarthFilled, Mobile, Network_3, type CarbonIconType } from '@carbon/icons-react';
import React, { useEffect, useRef, useState } from 'react';
import { api, errorText, type Template, type Workspace } from '../api';
import { DEPTH_MEANS, familiesOf, isTarget, KINDS, kindOf, usual, workspaceName, type KindId } from '../model/launch';
import { spoken } from '../model/library';
import { Button, Dialog, Segments } from './kit';
import { Field } from './library/common';
import { Loading } from './turns';

const ICON: Record<KindId, CarbonIconType> = { web: ApplicationWeb, api: ApiKey, external: EarthFilled, internal: Network_3, code: Code, cloud: Cloud, android: Mobile, chatbot: Bot };
const NEW = '';

/** Kept while the app is open: they are the same everywhere in an organization. */
let known: Template[] | null = null;
export const forgetTemplates = () => {
    known = null;
};

export function useTemplates(): { templates: Template[] | null; error: string; reload: () => void } {
    const [templates, setTemplates] = useState(known);
    const [error, setError] = useState('');
    const isHere = useRef(true);
    const reload = () => void api.templates().then((t) => {
        known = t;
        if (isHere.current) {
            setTemplates(t);
            setError('');
        }
    }, (e) => isHere.current && setError(errorText(e)));
    useEffect(() => {
        isHere.current = true;
        reload();
        return () => {
            isHere.current = false;
        };
    // eslint-disable-next-line react-hooks/exhaustive-deps
    }, []);
    return { templates, error, reload };
}

export interface LaunchProps {
    workspaces: Workspace[];
    /** The workspace it is started from; null makes a new one unless another is picked. */
    into: string | null;
    /** On that workspace's own page, where there is nothing to choose. */
    isHere?: boolean;
    /** A certain workflow instead of a kind of test. */
    template?: Template;
    onStarted: (workspaceId: string, template: Template) => void;
    onBrowse?: () => void;
    onCancel?: () => void;
}

export const LaunchForm: React.FC<LaunchProps> = ({ workspaces, into, isHere, template: fixed, onStarted, onBrowse, onCancel }) => {
    const { templates, error: unread, reload } = useTemplates();
    const [values, setValues] = useState<Record<string, string>>({});
    const [target, setTarget] = useState('');
    /** Picked by hand; until then it follows the target. */
    const [byHand, setByHand] = useState<KindId | null>(null);
    const [variant, setVariant] = useState('');
    const [where, setWhere] = useState(into ?? NEW);
    const [error, setError] = useState('');
    const [busy, setBusy] = useState(false);
    // Made already when something after it failed: trying again uses it.
    const made = useRef<{ name: string; id: string } | null>(null);
    if (!templates) {
        return unread ? <div className="launch"><p className="noted noted--error" role="alert">{unread}</p><Button look="line" onClick={reload}>Try again</Button></div> : <Loading label="Loading the tests" />;
    }
    const families = familiesOf(templates);
    const kinds = KINDS.filter((k) => families.some((f) => f.id === k.family));
    const kind = fixed ? undefined : kinds.find((k) => k.id === (byHand ?? kindOf(target))) ?? kinds[0];
    const family = families.find((f) => (fixed ? f.variants.some((v) => v.template.slug === fixed.slug) : f.id === kind?.family));
    const shown = family && (family.variants.find((v) => v.label === variant) ?? family.variants.find((v) => v.template.slug === fixed?.slug) ?? usual(family));
    const template = shown?.template ?? fixed;
    const asked = template?.requiredVariables ?? [];
    const others = asked.filter((v) => !isTarget(v));
    const wantsTarget = asked.some(isTarget);
    const canStart = !!template && !busy && (!wantsTarget || !!target.trim()) && others.every((v) => values[v]?.trim());
    const newName = workspaceName(wantsTarget ? target : '', kind?.label ?? family?.name ?? '');
    const start = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!canStart || !template) return;
        setBusy(true);
        setError('');
        try {
            let id = where;
            if (id === NEW) {
                if (made.current?.name !== newName) made.current = { name: newName, id: await api.createWorkspace(newName) };
                id = made.current.id;
                // Agents keep to it in every task here. An older server can't be told.
                if (wantsTarget) await api.changeWorkspace(id, { scope: `In scope: ${target.trim()}` }).catch(() => undefined);
            }
            await api.runTemplate(id, template.slug, Object.fromEntries(asked.map((v) => [v, (isTarget(v) ? target : values[v]).trim()])));
            onStarted(id, template);
        } catch (err) {
            setError(errorText(err));
            setBusy(false);
        }
    };
    return (
        <form className="launch" onSubmit={(e) => void start(e)}>
            {kind && wantsTarget && (
                <Field label="What should be tested?">
                    <input autoFocus spellCheck={false} autoComplete="off" disabled={busy} placeholder={byHand ? kind.example : 'https://app.example.com'} value={target} onChange={(e) => { setTarget(e.target.value); setError(''); }} />
                </Field>
            )}
            {!kind && wantsTarget && <Field label={asked.includes('cloud_account') ? 'Account' : 'Target'}><input autoFocus spellCheck={false} autoComplete="off" disabled={busy} placeholder="https://app.example.com" value={target} onChange={(e) => setTarget(e.target.value)} /></Field>}
            {kind && (
                <div className="kinds" role="radiogroup" aria-label="Kind of test">
                    {kinds.map((k) => {
                        const Icon = ICON[k.id];
                        return <button key={k.id} type="button" role="radio" aria-checked={k.id === kind.id} disabled={busy} onClick={() => { setByHand(k.id); setVariant(''); }}><Icon size={20} />{k.label}</button>;
                    })}
                </div>
            )}
            {kind && byHand && <p className="faint">{kind.asks}, such as {kind.example}</p>}
            {others.map((v) => <Field key={v} label={spoken(v)}><textarea rows={2} disabled={busy} value={values[v] ?? ''} onChange={(e) => setValues((all) => ({ ...all, [v]: e.target.value }))} /></Field>)}
            {family && shown && family.variants.length > 1 && (
                <div className="launch__depth">
                    <Segments label={DEPTH_MEANS[shown.label] ? 'How thorough' : 'Which cloud'} value={shown.label} options={family.variants.map((v) => ({ value: v.label, label: v.label }))} onChange={(v) => !busy && setVariant(v)} />
                    {DEPTH_MEANS[shown.label] && <p className="faint">{DEPTH_MEANS[shown.label]}</p>}
                </div>
            )}
            {!isHere && (
                <Field label="Workspace" note={where === NEW ? 'Its tasks, findings and files are kept together there.' : undefined}>
                    <select value={where} disabled={busy} onChange={(e) => setWhere(e.target.value)}>
                        <option value={NEW}>New: {newName}</option>
                        {workspaces.map((w) => <option key={w.id} value={w.id}>{w.name || 'Untitled workspace'}</option>)}
                    </select>
                </Field>
            )}
            {kind?.needs && <p className="noted">{kind.needs}</p>}
            {error && <p className="noted noted--error" role="alert">{error}</p>}
            <div className="launch__foot">
                <Button look="solid" type="submit" disabled={!canStart}>{busy ? 'Starting' : fixed ? 'Start' : 'Start pentest'}</Button>
                {onCancel && <Button look="line" onClick={onCancel} disabled={busy}>Cancel</Button>}
                <span className="gap" />
                {onBrowse && !fixed && <Button onClick={onBrowse} disabled={busy}>All workflows</Button>}
            </div>
            <p className="faint">Runs in Strobes’ cloud and uses credits. It goes on when you close the app. Only test what you’re allowed to.</p>
        </form>
    );
};

/** What the dialog was opened with. */
export interface Launch {
    into: string | null;
    template?: Template;
}

export const Launcher: React.FC<{ launch: Launch | null; workspaces: Workspace[]; onClose: () => void } & Pick<LaunchProps, 'onStarted' | 'onBrowse'>> = ({ launch, workspaces, onClose, onStarted, onBrowse }) => (
    <Dialog open={!!launch} title={launch?.template ? 'Start a workflow' : 'Start a pentest'} className="dialog--launch" onClose={onClose}>
        {launch && <>{launch.template && <p className="launch__what">{familiesOf([launch.template])[0].name}</p>}<LaunchForm {...launch} workspaces={workspaces} onStarted={onStarted} onBrowse={onBrowse} onCancel={onClose} /></>}
    </Dialog>
);
