/** Model servers of the person's own: vLLM, llama.cpp and others with OpenAI's API. */

import { TrashCan } from '@carbon/icons-react';
import React, { useEffect, useState } from 'react';
import { api, errorText, type LookedAt, type ModelServer } from '../api';
import { Button, Dialog, IconButton, Select, Spinner } from './kit';
import { useToasts } from './toasts';

/** Said to the window, for the model menu to look again. */
export const MODELS_CHANGED = 'models-changed';
const LEAST_CONTEXT = 65_536;

/** A key sent like this can be read on the way. */
const isOpen = (url: string) => {
    // Without one, http is what it gets.
    const whole = url.includes('://') ? url.trim() : `http://${url.trim()}`;
    return /^http:\/\/./i.test(whole) && !/^http:\/\/(localhost|127\.\d+\.\d+\.\d+|\[::1\])([:/]|$)/i.test(whole);
};

export const AddModelServer: React.FC<{ open: boolean; onClose: () => void; onAdded: (name: string | null) => void }> = ({ open, onClose, onAdded }) => {
    const [url, setUrl] = useState('');
    const [key, setKey] = useState('');
    const [found, setFound] = useState<LookedAt | null>(null);
    const [model, setModel] = useState('');
    const [context, setContext] = useState('');
    const [busy, setBusy] = useState(false);
    const [error, setError] = useState('');
    useEffect(() => {
        if (!open) return;
        setUrl('');
        setKey('');
        setFound(null);
        setModel('');
        setContext('');
        setError('');
    }, [open]);
    // Another address or key: what was found is no longer true.
    const change = (set: (v: string) => void) => (e: React.ChangeEvent<HTMLInputElement>) => {
        set(e.target.value);
        setFound(null);
        setError('');
    };
    const known = found?.models.find((m) => m.model === model)?.context ?? null;
    const add = async (at: string, name: string, reads: number | null) => {
        const added = await api.addModelServer(at, key, name, reads);
        window.dispatchEvent(new Event(MODELS_CHANGED));
        onClose();
        onAdded(added);
    };
    const submit = async (e: React.FormEvent) => {
        e.preventDefault();
        if (busy) return;
        setBusy(true);
        setError('');
        try {
            if (found) {
                await add(found.url, model, known ?? Number(context));
                return;
            }
            const at = await api.lookAtModelServer(url, key);
            if (at.is) {
                await add(at.url, '', null);
                return;
            }
            setFound(at);
            setModel(at.models[0]?.model ?? '');
        } catch (err) {
            setError(errorText(err));
        } finally {
            setBusy(false);
        }
    };
    const canGoOn = found ? !!model.trim() && (known !== null || Number(context) > 0) : !!url.trim();
    return (
        <Dialog open={open} title="Add a model server" onClose={() => !busy && onClose()}>
            <form className="editor" onSubmit={(e) => void submit(e)}>
                <p className="faint">Any server with an OpenAI-compatible API, such as vLLM or llama.cpp. Models of Ollama and LM Studio are listed without this.</p>
                <label className="field"><span>Address</span><input autoComplete="off" spellCheck={false} placeholder="http://localhost:8000/v1" value={url} disabled={busy} onChange={change(setUrl)} /></label>
                <label className="field">
                    <span>API key (optional)</span>
                    <input type="password" autoComplete="off" spellCheck={false} value={key} disabled={busy} onChange={change(setKey)} />
                    <small className="faint">{key && isOpen(url) ? 'This address isn’t encrypted: others on the network could read the key.' : 'It stays on this computer.'}</small>
                </label>
                {found && (
                    <label className="field">
                        <span>Model</span>
                        {found.models.length > 0 ? (
                            <Select label="Model" value={model} disabled={busy} onChange={(m) => { setModel(m); setError(''); }} groups={[{ options: found.models.map((m) => ({ value: m.model, label: m.model })) }]} />
                        ) : (
                            <input autoComplete="off" spellCheck={false} placeholder="As the server calls it" value={model} disabled={busy} onChange={(e) => setModel(e.target.value)} />
                        )}
                        {known !== null && <small className="faint">Reads {known.toLocaleString('en-US')} tokens at once.</small>}
                    </label>
                )}
                {found && known === null && (
                    <label className="field">
                        <span>Tokens it reads at once</span>
                        <input type="number" min={LEAST_CONTEXT} placeholder="131072" value={context} disabled={busy} onChange={(e) => setContext(e.target.value)} />
                        <small className="faint">The context length the server was started with. Agents need at least {LEAST_CONTEXT.toLocaleString('en-US')}.</small>
                    </label>
                )}
                {busy && <p className="loading"><Spinner />{found ? 'Trying it. The first time can take a while' : 'Looking at the server'}</p>}
                {error && <p className="noted noted--error" role="alert">{error}</p>}
                <div className="dialog__actions">
                    <Button look="line" onClick={onClose} disabled={busy}>Cancel</Button>
                    <Button type="submit" look="solid" disabled={busy || !canGoOn}>{found ? 'Add' : 'Continue'}</Button>
                </div>
            </form>
        </Dialog>
    );
};

/** Those there are, in Settings. */
export const ModelServers: React.FC<{ onAdd: () => void }> = ({ onAdd }) => {
    const { fail } = useToasts();
    const [all, setAll] = useState<ModelServer[]>([]);
    useEffect(() => void api.modelServers().then(setAll, () => undefined), []);
    const remove = (name: string) => void api.removeModelServer(name).then((left) => { setAll(left); window.dispatchEvent(new Event(MODELS_CHANGED)); }, fail);
    return (
        <div className="setting">
            <div>
                <h3>Model servers</h3>
                <p>Your own servers for agents to run on. Their API keys stay on this computer.</p>
                {all.length > 0 && <ul className="servers">{all.map((s) => <li key={s.name}><span title={s.name}>{s.name}</span>{s.hasKey && <small className="faint">API key saved</small>}<IconButton label={`Remove ${s.name}`} onClick={() => remove(s.name)}><TrashCan size={16} /></IconButton></li>)}</ul>}
            </div>
            <Button look="line" onClick={onAdd}>Add</Button>
        </div>
    );
};
