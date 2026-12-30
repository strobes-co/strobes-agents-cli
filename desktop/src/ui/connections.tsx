/** MCP servers on this computer, whose tools agents can use in tasks that run here. */

import { Add, ChevronRight, DocumentImport, Plug, Renew, TrashCan } from '@carbon/icons-react';
import { AnimatePresence, motion } from 'motion/react';
import React, { useCallback, useEffect, useState } from 'react';
import { api, errorText, type McpServer } from '../api';
import { parsePairs, splitCommand } from '../model/command';
import { Button, Confirm, Dialog, Fold, IconButton, Segments, Spinner, StateIcon, Switch, type Ask } from './kit';
import Market from './market';
import { move } from './motion';
import { useToasts } from './toasts';
import { Loading } from './turns';

type Way = 'command' | 'url' | 'json';

const SAMPLE = '{\n  "mcpServers": {\n    "burp": { "command": "burp-mcp" }\n  }\n}';

const AddServer: React.FC<{ open: boolean; onClose: () => void; onChanged: (list: McpServer[]) => void }> = ({ open, onClose, onChanged }) => {
    const [way, setWay] = useState<Way>('command');
    const [name, setName] = useState('');
    const [line, setLine] = useState('');
    const [secrets, setSecrets] = useState('');
    const [json, setJson] = useState('');
    const [error, setError] = useState('');
    const [busy, setBusy] = useState(false);
    useEffect(() => {
        if (open) return;
        // Tokens don't linger in a closed form.
        setName('');
        setLine('');
        setSecrets('');
        setJson('');
        setError('');
    }, [open]);
    const canAdd = way === 'json' ? !!json.trim() : !!name.trim() && !!line.trim();

    const add = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!canAdd || busy) return;
        setError('');
        const { pairs, bad } = parsePairs(secrets, way === 'url');
        if (way !== 'json' && bad) return setError(`Write each one as ${way === 'url' ? 'Name: value' : 'NAME=value'}. This isn’t: ${bad}`);
        setBusy(true);
        try {
            const [command, ...args] = splitCommand(line);
            const entry = way === 'url'
                ? { type: 'http', url: line.trim(), ...(Object.keys(pairs).length && { headers: pairs }) }
                : { command, args, ...(Object.keys(pairs).length && { env: pairs }) };
            onChanged(way === 'json' ? await api.mcpAddJson(json) : await api.mcpAdd(name.trim(), entry));
            onClose();
        } catch (err) {
            setError(errorText(err));
        } finally {
            setBusy(false);
        }
    };
    return (
        <Dialog open={open} title="Add an MCP server" className="dialog--form" onClose={onClose}>
            <form onSubmit={(e) => void add(e)}>
                <Segments label="Kind" value={way} options={[{ value: 'command', label: 'Command' }, { value: 'url', label: 'Address' }, { value: 'json', label: 'Paste JSON' }]} onChange={(w) => { setWay(w); setError(''); }} />
                {way === 'json' ? (
                    <label className="field"><span>Configuration, as its documentation gives it</span><textarea className="mono" rows={9} spellCheck={false} placeholder={SAMPLE} value={json} onChange={(e) => setJson(e.target.value)} /></label>
                ) : (
                    <>
                        <label className="field"><span>Name</span><input value={name} spellCheck={false} placeholder="burp" onChange={(e) => setName(e.target.value)} /></label>
                        <label className="field"><span>{way === 'url' ? 'Address' : 'Command'}</span><input className="mono" value={line} spellCheck={false} placeholder={way === 'url' ? 'https://example.com/mcp' : 'npx -y @scope/server --flag'} onChange={(e) => setLine(e.target.value)} /></label>
                        <label className="field"><span>{way === 'url' ? 'Headers, one per line' : 'Environment variables, one per line'}</span><textarea className="mono" rows={3} spellCheck={false} autoComplete="off" placeholder={way === 'url' ? 'Authorization: Bearer …' : 'API_TOKEN=…'} value={secrets} onChange={(e) => setSecrets(e.target.value)} /></label>
                    </>
                )}
                {error && <p className="noted noted--error">{error}</p>}
                <p className="faint">{way === 'command' ? 'It runs on this computer with your access. Add only servers you trust.' : 'Agents can use its tools without asking. Add only servers you trust.'}</p>
                <div className="dialog__actions">
                    <Button look="line" onClick={onClose}>Cancel</Button>
                    <Button type="submit" look="solid" disabled={!canAdd || busy}>{busy ? 'Adding…' : 'Add'}</Button>
                </div>
            </form>
        </Dialog>
    );
};

const STATE = { off: 'Off', starting: 'Starting', ready: '', failed: 'Not working', untrusted: 'Not trusted', signin: 'Sign in to use it' };

const Server: React.FC<{ server: McpServer; busy: boolean; onEnable: (on: boolean) => void; onRemove: () => void; onSignIn: () => void; onSignOut: () => void }> = ({ server, busy, onEnable, onRemove, onSignIn, onSignOut }) => {
    const [isOpen, setIsOpen] = useState(false);
    const { name, state, tools, error } = server;
    const status = state === 'ready' ? `${tools.length} tool${tools.length === 1 ? '' : 's'}` : STATE[state];
    return (
        <motion.div layout="position" className="server" initial={{ opacity: 0, y: 8 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, transition: { duration: 0.1 } }} transition={move}>
            <div className="server__head">
                <button type="button" aria-expanded={isOpen} onClick={() => setIsOpen((o) => !o)}>
                    {state === 'starting' ? <Spinner size={13} /> : <StateIcon state={state === 'ready' ? 'done' : state === 'failed' ? 'failed' : state === 'untrusted' || state === 'signin' ? 'waiting' : 'idle'} />}
                    <span><b>{name}</b><small>{status}</small></span>
                    <ChevronRight size={16} className="chevron" />
                </button>
                {state === 'signin' && <Button look="line" onClick={onSignIn} disabled={busy}>Sign in</Button>}
                <Switch label={`Use ${name}`} on={state !== 'off'} disabled={busy} onChange={onEnable} />
            </div>
            <Fold open={isOpen}>
                <div className="server__body">
                    <code>{server.runs}</code>
                    {server.secrets.length > 0 && <p className="faint">{server.isRemote ? 'Headers' : 'Variables'}: {server.secrets.join(', ')}</p>}
                    {error && <p className="noted noted--error">{error}</p>}
                    {tools.length > 0 && <ul>{tools.map((t) => <li key={t.name}><b>{t.name}</b>{t.description && <small>{t.description}</small>}</li>)}</ul>}
                    <div className="actions">
                        {server.signedIn && <Button look="line" disabled={busy} onClick={onSignOut}>Sign out</Button>}
                        <Button look="line" disabled={busy} onClick={onRemove}><TrashCan size={16} />Remove</Button>
                    </div>
                </div>
            </Fold>
        </motion.div>
    );
};

const Connections: React.FC = () => {
    const { say, fail } = useToasts();
    const [servers, setServers] = useState<McpServer[] | null>(null);
    const [importable, setImportable] = useState<{ name: string; runs: string }[]>([]);
    const [isAdding, setIsAdding] = useState(false);
    const [busy, setBusy] = useState(false);
    const [ask, setAsk] = useState<Ask | null>(null);
    const [view, setView] = useState<'mine' | 'market' | null>(null);
    const [signingIn, setSigningIn] = useState('');

    const load = useCallback(() => {
        api.mcpList().then(setServers, () => setServers([]));
        api.mcpImportable().then(setImportable).catch(() => undefined);
    }, []);
    useEffect(load, [load]);
    // With nothing connected yet, what could be is the thing to show. Decided
    // once: connecting the first must not take the page from under its form.
    const hasLoaded = servers !== null;
    const isNone = servers?.length === 0;
    useEffect(() => {
        if (hasLoaded) setView((v) => v ?? (isNone ? 'market' : 'mine'));
    }, [hasLoaded, isNone]);
    const isStarting = servers?.some((s) => s.state === 'starting') ?? false;
    useEffect(() => {
        if (!isStarting) return undefined;
        const timer = window.setInterval(() => void api.mcpList().then(setServers).catch(() => undefined), 700);
        return () => window.clearInterval(timer);
    }, [isStarting]);
    const act = async (call: Promise<McpServer[]>, done?: string) => {
        setBusy(true);
        try {
            setServers(await call);
            load();
            if (done) say(done);
        } catch (e) {
            fail(e);
        } finally {
            setBusy(false);
        }
    };
    const names = importable.map((i) => i.name);
    const bringOver = names.length > 0 && (
        <Button
            look="line"
            disabled={busy}
            onClick={() => setAsk({
                title: names.length === 1 ? `Add ${names[0]} from Claude Code?` : `Add ${names.length} servers from Claude Code?`,
                body: `${names.join(', ')}. Agents in tasks that run here will be able to use them.`,
                action: 'Add',
                isSafe: true,
                run: () => void act(api.mcpImport(names), 'Added'),
            })}
        >
            <DocumentImport size={16} />Add from Claude Code ({names.length})
        </Button>
    );
    const dialogs = (
        <>
            <AddServer open={isAdding} onClose={() => setIsAdding(false)} onChanged={(l) => { setServers(l); load(); }} />
            <Confirm ask={ask} onClose={() => setAsk(null)} />
        </>
    );
    if (!servers) return <Loading label="Loading connections" />;
    const signIn = (name: string) => {
        setSigningIn(name);
        void act(api.mcpSignIn(name), `Signed in to ${name}`).finally(() => setSigningIn(''));
    };
    const shown = view ?? 'mine';
    return (
        <>
        <div className="commands__filter">
            <Segments label="Connections" value={shown} options={[{ value: 'mine', label: `Connected ${servers.length}` }, { value: 'market', label: 'Browse' }]} onChange={setView} />
        </div>
        <div className="scroll">
            {shown === 'market' && (
                <>
                    <Market servers={servers} onChanged={(l) => { setServers(l); load(); }} />
                    <div className="bar">
                        <Button look="line" onClick={() => setIsAdding(true)}><Add size={16} />Add another MCP server</Button>
                        {bringOver}
                    </div>
                    <p className="note">Agents can use these in tasks that run on this computer.</p>
                </>
            )}
            {shown === 'mine' && servers.length === 0 && <div className="empty"><Plug size={32} /><p>Nothing is connected yet. Pick a tool under Browse, or add an MCP server of your own.</p></div>}
            {signingIn && <div className="bar bar--said"><Spinner /><span>Finish signing in to {signingIn} in your browser</span><span className="gap" /><Button look="line" onClick={() => void api.mcpSignInCancel().catch(() => undefined)}>Cancel</Button></div>}
            {shown === 'mine' && servers.length > 0 && <><div className="bar">
                <Button look="line" onClick={() => setIsAdding(true)}><Add size={16} />Add a server</Button>
                {bringOver}
                <span className="gap" />
                <IconButton label="Restart all" side="left" disabled={busy || isStarting} onClick={() => void act(api.mcpRestart())}><Renew size={16} /></IconButton>
            </div>
            <AnimatePresence mode="popLayout" initial={false}>
                {servers.map((s) => (
                    <Server
                        key={s.name}
                        server={s}
                        busy={busy}
                        onSignIn={() => signIn(s.name)}
                        onSignOut={() => void act(api.mcpSignOut(s.name), 'Signed out')}
                        onEnable={(on) => void act(api.mcpEnable(s.name, on))}
                        onRemove={() => setAsk({ title: `Remove ${s.name}?`, body: 'Agents can no longer use its tools. Its settings, with any tokens in them, are deleted from this computer.', action: 'Remove', run: () => void act(api.mcpRemove(s.name), 'Removed') })}
                    />
                ))}
            </AnimatePresence>
            <p className="note">The terminal uses the same servers. A change applies from the next message.</p></>}
            {dialogs}
        </div>
        </>
    );
};

export default Connections;
