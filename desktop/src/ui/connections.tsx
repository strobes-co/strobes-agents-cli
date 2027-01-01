/** MCP servers on this computer, whose tools agents can use in tasks that run here. */

import { Add, ChevronRight, DocumentImport, Edit, Plug, Renew, TrashCan } from '@carbon/icons-react';
import { AnimatePresence, motion } from 'motion/react';
import React, { useCallback, useEffect, useState } from 'react';
import { api, type McpServer } from '../api';
import CustomServer from './custom-server';
import { Button, Confirm, Fold, IconButton, Segments, Spinner, StateIcon, Switch, type Ask } from './kit';
import Market from './market';
import { move } from './motion';
import { useToasts } from './toasts';
import { Loading } from './turns';

const STATE = { off: 'Off', starting: 'Starting', ready: '', failed: 'Not working', untrusted: 'Not trusted', signin: 'Sign in to use it' };

const Server: React.FC<{ server: McpServer; busy: boolean; onEnable: (on: boolean) => void; onChange: () => void; onRemove: () => void; onSignIn: () => void; onSignOut: () => void }> = ({ server, busy, onEnable, onChange, onRemove, onSignIn, onSignOut }) => {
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
                        {server.canEdit && <Button look="line" disabled={busy} onClick={onChange}><Edit size={16} />Change</Button>}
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
    /** A server's name, '' for a new one, null while the form is closed. */
    const [form, setForm] = useState<string | null>(null);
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
            <CustomServer server={form} onClose={() => setForm(null)} onChanged={(l) => { setServers(l); load(); }} />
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
                    <Market servers={servers} onChanged={(l) => { setServers(l); load(); }} onCustom={() => setForm('')} />
                    {bringOver && <div className="bar">{bringOver}</div>}
                    <p className="note">Agents can use these in tasks that run on this computer.</p>
                </>
            )}
            {shown === 'mine' && servers.length === 0 && <div className="empty"><Plug size={32} /><p>Nothing is connected yet. Pick a tool under Browse, or add an MCP server of your own.</p><Button look="line" onClick={() => setForm('')}><Add size={16} />Add a custom server</Button></div>}
            {signingIn && <div className="bar bar--said"><Spinner /><span>Finish signing in to {signingIn} in your browser</span><span className="gap" /><Button look="line" onClick={() => void api.mcpSignInCancel().catch(() => undefined)}>Cancel</Button></div>}
            {shown === 'mine' && servers.length > 0 && <><div className="bar">
                <Button look="line" onClick={() => setForm('')}><Add size={16} />Add a custom server</Button>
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
                        onChange={() => setForm(s.name)}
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
