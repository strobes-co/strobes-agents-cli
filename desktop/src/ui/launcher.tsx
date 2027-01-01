/** Starts a workflow in as few steps as there are: which, on what, where. */

import { Add, ApplicationWeb, ApiKey, ArrowRight, Binoculars, Box, ChatBot, Cloud, Code, DataVis_1, Earth, Fire, Flow, Mobile, Network_3, Search, Tools, UserMultiple, View, type CarbonIconType } from '@carbon/icons-react';
import React, { useEffect, useMemo, useRef, useState } from 'react';
import { api, errorText, type Template, type Workspace } from '../api';
import { byPurpose, DEPTH_MEANS, familiesOf, firstOf, fits, hintOf, isTarget, usual, workspaceName, type Family } from '../model/launch';
import { spoken } from '../model/library';
import { Button, Dialog, Segments, Select } from './kit';
import { Field, Item } from './library/common';
import { Loading } from './turns';

const ICON: Record<string, CarbonIconType> = { 'web-app-pentest': ApplicationWeb, 'api-security-testing': ApiKey, 'network-external-pentest': Earth, 'network-internal-pentest': Network_3, 'ad-pentest': UserMultiple, 'mobile-app-pentest': Mobile, 'llm-pentest': ChatBot, 'red-team': Fire, 'supply-chain-security': Box, 'threat-hunting': Binoculars, 'code-review': Code, cloud: Cloud, 'threat-model': DataVis_1, 'attack-surface-monitoring': View, 'code-remediation': Tools };
/** A family of workflows has the same sign wherever it is listed. */
export const iconOf = (id: string) => { const Icon = ICON[id] ?? Flow; return <Icon size={16} />; };
/** Targets whose look leaves no doubt, and workflows that share theirs. */
const SURE = ['code-review', 'network-internal-pentest', 'mobile-app-pentest'];
const SAME = [['code-review', 'threat-model', 'supply-chain-security', 'code-remediation'], ['network-internal-pentest', 'ad-pentest', 'threat-hunting', 'threat-model']];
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

/** What it is opened with. */
export interface Launch {
    /** The workspace it is started from; null makes a new one unless another is picked. */
    into: string | null;
    /** A workflow picked already, by any of its slugs. */
    slug?: string;
}

interface LaunchProps {
    launch: Launch;
    workspaces: Workspace[];
    onStarted: (workspaceId: string, template: Template) => void;
    onClose: () => void;
    /** While it starts, the window stays: what goes wrong is said in it. */
    onBusy: (isBusy: boolean) => void;
}

const has = (f: Family, slug?: string) => f.variants.some((v) => v.template.slug === slug);

const LaunchForm: React.FC<LaunchProps> = ({ launch, workspaces, onStarted, onClose, onBusy }) => {
    const { templates, error: unread, reload } = useTemplates();
    const [query, setQuery] = useState('');
    const [picked, setPicked] = useState('');
    const [variant, setVariant] = useState('');
    const [target, setTarget] = useState('');
    const [values, setValues] = useState<Record<string, string>>({});
    const [where, setWhere] = useState(launch.into ?? NEW);
    const [named, setNamed] = useState<string | null>(null);
    const [error, setError] = useState('');
    const [busy, setBusy] = useState(false);
    // Made already when something after it failed: trying again uses it.
    const made = useRef<{ name: string; id: string } | null>(null);
    const families = useMemo(() => familiesOf(templates ?? []), [templates]);
    if (!templates) {
        return unread ? <><p className="noted noted--error" role="alert">{unread}</p><Button look="line" onClick={reload}>Try again</Button></> : <Loading label="Loading the workflows" />;
    }
    const needle = query.trim().toLowerCase();
    const matches = families.filter((f) => `${f.name} ${f.variants.map((v) => `${v.label} ${v.template.description}`).join(' ')}`.toLowerCase().includes(needle));
    // Not a name but something to work on: the list stays, and the fitting one is picked.
    const isTargetTyped = matches.length === 0 && fits(query) !== null;
    const groups = byPurpose(isTargetTyped ? families : matches);
    const listed = groups.flatMap((g) => g.families);
    const family = listed.find((f) => f.id === picked) ?? (needle ? undefined : families.find((f) => has(f, launch.slug)) ?? firstOf(families)[0]) ?? listed[0];
    const shown = family && (family.variants.find((v) => v.label === variant) ?? family.variants.find((v) => v.template.slug === launch.slug) ?? usual(family));
    const template = shown?.template;
    const asked = template?.requiredVariables ?? [];
    const others = asked.filter((v) => !isTarget(v));
    const wantsTarget = asked.some(isTarget);
    const hint = hintOf(family?.id ?? '');
    const better = family && wantsTarget && !family.id.startsWith('custom:') ? families.find((f) => f.id === fits(target) && SURE.includes(f.id) && f.id !== family.id && !SAME.some((s) => s.includes(f.id) && s.includes(family.id))) : undefined;
    // Follows the target until it is given by hand.
    const suggested = workspaceName(wantsTarget ? target : '', family?.name ?? '');
    const newName = named?.trim() || suggested;
    const pick = (f: Family) => {
        setPicked(f.id);
        setVariant('');
        setError('');
    };
    const search = (text: string) => {
        setQuery(text);
        const fit = families.find((f) => f.id === fits(text));
        if (fit && !families.some((f) => f.name.toLowerCase().includes(text.trim().toLowerCase()))) {
            pick(fit);
            setTarget(text.trim());
        }
    };
    const start = async (e: React.FormEvent) => {
        e.preventDefault();
        if (busy || !template) return;
        const missing = wantsTarget && !target.trim() ? hint.asks : others.find((v) => !values[v]?.trim());
        if (missing) {
            const box = (e.currentTarget as HTMLElement).querySelector<HTMLElement>(`[name="${CSS.escape(missing)}"]`);
            box?.focus();
            setError(`Fill in “${missing === hint.asks ? missing : spoken(missing)}” first.`);
            return;
        }
        setBusy(true);
        onBusy(true);
        setError('');
        try {
            let id = where;
            if (id === NEW) {
                if (made.current?.name !== newName) made.current = { name: newName, id: await api.createWorkspace(newName) };
                id = made.current.id;
                // Agents keep to it in every task here. An older server can't be told.
                if (wantsTarget) await api.changeWorkspace(id, { scope: `In scope: ${target.trim()}` }).catch(() => undefined);
            }
            await api.runTemplate(id, template.slug, template.name, Object.fromEntries(asked.map((v) => [v, (isTarget(v) ? target : values[v]).trim()])));
            onStarted(id, template);
        } catch (err) {
            setError(errorText(err));
            setBusy(false);
        } finally {
            onBusy(false);
        }
    };
    return (
        <form className="launch" onSubmit={(e) => void start(e)}>
            <div className="launch__list">
                <label className="search"><Search size={16} /><input autoFocus aria-label="Search workflows" placeholder="Search, or paste a target" spellCheck={false} autoComplete="off" value={query} disabled={busy} onChange={(e) => search(e.target.value)} /></label>
                <div className="scroll" role="group" aria-label="Workflows">
                    {groups.map((g) => (
                        <section key={g.label} aria-label={g.label}>
                            <h3>{g.label}</h3>
                            {g.families.map((f) => <Item key={f.id} group="launch" isOpen={f === family} icon={iconOf(f.id)} title={f.name} onClick={() => !busy && pick(f)} />)}
                        </section>
                    ))}
                    {listed.length === 0 && <p className="note">No workflow matches.</p>}
                </div>
            </div>
            <div className="launch__one">
                {family && template && shown && (
                    <div className="launch__fields">
                        <header>
                            <h3>{family.name}</h3>
                            {template.description && <p>{template.description}</p>}
                        </header>
                        {wantsTarget && (
                            <Field label={hint.asks}>
                                <input name={hint.asks} spellCheck={false} autoComplete="off" disabled={busy} placeholder={hint.example} value={target} onChange={(e) => { setTarget(e.target.value); setError(''); }} />
                            </Field>
                        )}
                        {better && <p className="launch__better">This looks like one for {better.name}. <button type="button" onClick={() => { setQuery(''); pick(better); }}>Use that</button></p>}
                        {others.map((v) => <Field key={v} label={spoken(v)}><textarea name={v} rows={3} disabled={busy} value={values[v] ?? ''} onChange={(e) => { setValues((all) => ({ ...all, [v]: e.target.value })); setError(''); }} /></Field>)}
                        {family.variants.length > 1 && (
                            <div className="field">
                                <span>{DEPTH_MEANS[shown.label] ? 'How thorough' : 'Which cloud'}</span>
                                <Segments label={DEPTH_MEANS[shown.label] ? 'How thorough' : 'Which cloud'} value={shown.label} options={family.variants.map((v) => ({ value: v.label, label: v.label }))} onChange={(v) => !busy && setVariant(v)} />
                                {DEPTH_MEANS[shown.label] && <small className="faint">{DEPTH_MEANS[shown.label]}</small>}
                            </div>
                        )}
                        <div className="field">
                            <span>Workspace</span>
                            <Select
                                label="Workspace" value={where} disabled={busy} onChange={setWhere}
                                groups={[
                                    { options: [{ value: NEW, label: 'New workspace', icon: <Add size={16} /> }] },
                                    { label: 'Your workspaces', options: workspaces.map((w) => ({ value: w.id, label: w.name || 'Untitled workspace' })) },
                                ]}
                            />
                            {where !== NEW && <small className="faint">It runs beside what is there already.</small>}
                        </div>
                        {where === NEW && <Field label="Name of the new workspace" note="The tasks, findings and files of this run are kept together there."><input spellCheck={false} autoComplete="off" disabled={busy} placeholder={suggested} value={named ?? suggested} onChange={(e) => setNamed(e.target.value)} /></Field>}
                        {hint.needs && <p className="noted">{hint.needs}</p>}
                        {error && <p className="noted noted--error" role="alert">{error}</p>}
                    </div>
                )}
                <div className="launch__foot">
                    <small>{template ? `${template.phaseCount} ${template.phaseCount === 1 ? 'phase' : 'phases'}. ` : ''}Runs on this computer, while Strobes is open. Uses credits.</small>
                    <Button look="line" onClick={onClose} disabled={busy}>Cancel</Button>
                    <Button look="solid" type="submit" disabled={busy || !family}>{busy ? 'Starting' : 'Start'}</Button>
                </div>
            </div>
        </form>
    );
};

export const Launcher: React.FC<Omit<LaunchProps, 'launch' | 'onBusy'> & { launch: Launch | null }> = ({ launch, ...rest }) => {
    const isBusy = useRef(false);
    return (
        <Dialog open={!!launch} title="Start a workflow" className="dialog--launch" onClose={() => !isBusy.current && rest.onClose()}>
            {launch && <LaunchForm launch={launch} {...rest} onBusy={(b) => { isBusy.current = b; }} />}
        </Dialog>
    );
};

/** Where nothing has run yet: some to begin with, and the way to all. */
export const FirstWorkflows: React.FC<{ onPick: (slug?: string) => void }> = ({ onPick }) => {
    const { templates } = useTemplates();
    const first = firstOf(familiesOf(templates ?? []));
    return (
        <div className="tiles-room"><div className="tiles">
            {first.map((f) => {
                const Icon = ICON[f.id] ?? Flow;
                return <button key={f.id} type="button" onClick={() => onPick(usual(f).template.slug)}><Icon size={20} /><span>{f.name}</span></button>;
            })}
            <button type="button" className="tiles__all" onClick={() => onPick()}>All workflows<ArrowRight size={16} /></button>
        </div></div>
    );
};
