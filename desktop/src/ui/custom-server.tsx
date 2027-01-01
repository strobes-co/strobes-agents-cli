/** An MCP server of one's own: added or changed, and then tried. */

import React, { useEffect, useRef, useState } from 'react';
import { api, errorText, KEPT, type McpForm, type McpServer } from '../api';
import { joinCommand, parsePairs, splitCommand, suggestName } from '../model/command';
import { Button, Dialog, Segments, Spinner } from './kit';
import { useToasts } from './toasts';

type Way = 'command' | 'url' | 'json';

const SAMPLE = '{\n  "mcpServers": {\n    "burp": { "command": "burp-mcp" }\n  }\n}';

/** Until it runs or says why not. */
export async function settled(name: string, isWanted: () => boolean): Promise<{ list: McpServer[]; server?: McpServer }> {
    for (;;) {
        const list = await api.mcpList();
        const server = list.find((s) => s.name === name);
        if (!server || server.state !== 'starting' || !isWanted()) return { list, server };
        await new Promise((r) => window.setTimeout(r, 700));
    }
}

/** `server`: the one to change, or '' for a new one. Null while closed. */
const CustomServer: React.FC<{ server: string | null; onClose: () => void; onChanged: (list: McpServer[]) => void }> = ({ server, onClose, onChanged }) => {
    const { say } = useToasts();
    const [way, setWay] = useState<Way>('command');
    const [name, setName] = useState('');
    const [line, setLine] = useState('');
    const [secrets, setSecrets] = useState('');
    const [json, setJson] = useState('');
    const [error, setError] = useState('');
    const [step, setStep] = useState<'' | 'saving' | 'signing' | 'starting'>('');
    /** It is in the list, so saving changes it. */
    const [saved, setSaved] = useState('');
    const [form, setForm] = useState<McpForm | null>(null);
    const isOpen = useRef(false);
    useEffect(() => {
        isOpen.current = server !== null;
        // Tokens don't linger in a closed form.
        setName('');
        setLine('');
        setSecrets('');
        setJson('');
        setError('');
        setStep('');
        setForm(null);
        setSaved(server ?? '');
        if (!server) {
            setWay('command');
            return;
        }
        api.mcpForm(server).then((f) => {
            if (!isOpen.current) return;
            setForm(f);
            setWay(f.isRemote ? 'url' : 'command');
            setLine(f.isRemote ? f.words[0] : joinCommand(f.words));
            setSecrets(f.names.map((n) => (f.isRemote ? `${n}: ${KEPT}` : `${n}=${KEPT}`)).join('\n'));
        }, (e) => setError(errorText(e)));
    }, [server]);

    const suggested = suggestName(line);
    const called = saved || name.trim() || suggested;
    const isBusy = step !== '';
    const canSave = way === 'json' ? !!json.trim() : !!called && !!line.trim();

    const save = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!canSave || isBusy) return;
        setError('');
        const { pairs, bad } = parsePairs(secrets, way === 'url');
        if (way !== 'json' && bad) return setError(`Write each one as ${way === 'url' ? 'Name: value' : 'NAME=value'}. This isn’t: ${bad}`);
        setStep('saving');
        try {
            if (way === 'json') {
                onChanged(await api.mcpAddJson(json));
                onClose();
                return;
            }
            const [command, ...args] = splitCommand(line);
            const entry = way === 'url' ? { type: 'http', url: line.trim(), headers: pairs } : { command, args, env: pairs };
            onChanged(saved ? await api.mcpChange(saved, entry) : await api.mcpAdd(called, entry));
            setSaved(called);
            setStep('starting');
            let { list, server: now } = await settled(called, () => isOpen.current);
            onChanged(list);
            if (now?.state === 'signin' && isOpen.current) {
                setStep('signing');
                onChanged(await api.mcpSignIn(called));
                ({ list, server: now } = await settled(called, () => isOpen.current));
                onChanged(list);
            }
            if (!isOpen.current) return;
            if (now?.state !== 'ready' && now?.state !== 'off') throw new Error(now?.error || 'It didn’t start.');
            say(now.state === 'off' ? `${called} is saved. It is turned off` : `${called} works, with ${now.tools.length} tool${now.tools.length === 1 ? '' : 's'}`);
            onClose();
        } catch (err) {
            if (isOpen.current) setError(errorText(err));
        } finally {
            setStep('');
        }
    };
    const close = () => {
        if (step === 'signing') void api.mcpSignInCancel().catch(() => undefined);
        onClose();
    };
    const isUrl = way === 'url';
    // Added by this form, but not working: what it says is about a server that is there.
    const isKept = !!saved && !server && !!error;
    return (
        <Dialog open={server !== null} title={server ? `Change ${server}` : 'Add a custom server'} className="dialog--form" onClose={close}>
            <form onSubmit={(e) => void save(e)}>
                {!saved && <Segments label="Kind" value={way} options={[{ value: 'command', label: 'Command' }, { value: 'url', label: 'Address' }, { value: 'json', label: 'Paste JSON' }]} onChange={(w) => { if (!isBusy) { setWay(w); setError(''); } }} />}
                {way === 'json' ? (
                    <label className="field"><span>Configuration, as its documentation gives it</span><textarea className="mono" rows={9} spellCheck={false} disabled={isBusy} placeholder={SAMPLE} value={json} onChange={(e) => setJson(e.target.value)} /></label>
                ) : (
                    <>
                        <label className="field"><span>{isUrl ? 'Address' : 'Command'}</span><input className="mono" value={line} spellCheck={false} disabled={isBusy || (!!server && !form)} placeholder={isUrl ? 'https://example.com/mcp' : 'npx -y @scope/server --flag'} onChange={(e) => setLine(e.target.value)} /></label>
                        {form?.isAddressCut && <p className="faint">A part of the address is hidden, as it can hold a key. It stays unless you change the address.</p>}
                        {!saved && <label className="field"><span>Name</span><input value={name} spellCheck={false} disabled={isBusy} placeholder={suggested || 'burp'} onChange={(e) => setName(e.target.value)} /></label>}
                        <label className="field"><span>{isUrl ? 'Headers, one per line' : 'Environment variables, one per line'} (optional)</span><textarea className="mono" rows={3} spellCheck={false} autoComplete="off" disabled={isBusy} placeholder={isUrl ? 'Authorization: Bearer …' : 'API_TOKEN=…'} value={secrets} onChange={(e) => setSecrets(e.target.value)} /></label>
                        {(secrets.includes(KEPT) || line.includes(KEPT)) && <p className="faint">{KEPT} stands for a value that is kept as it is. Type over it to change it.</p>}
                    </>
                )}
                {step === 'starting' && <p className="loading"><Spinner />Trying it. A first start can take a while</p>}
                {step === 'signing' && <p className="loading"><Spinner />Finish signing in in your browser</p>}
                {error && <p className="noted noted--error" role="alert">{isKept ? `${saved} is added, but doesn’t work yet. ${error}` : error}</p>}
                <p className="faint">{way === 'command' ? 'It runs on this computer with your access. Add only servers you trust.' : 'Agents can use its tools without asking. Add only servers you trust.'}</p>
                <div className="dialog__actions">
                    <Button look="line" onClick={close}>{isKept ? 'Close' : 'Cancel'}</Button>
                    <Button type="submit" look="solid" disabled={!canSave || isBusy}>{isBusy ? 'Trying it…' : isKept ? 'Try again' : server ? 'Save' : 'Add'}</Button>
                </div>
            </form>
        </Dialog>
    );
};

export default CustomServer;
