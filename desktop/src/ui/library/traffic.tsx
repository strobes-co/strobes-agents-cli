/** Every request agents record, as it comes in. */

import { Activity, ChevronDown, Close, Copy, Download, Search } from '@carbon/icons-react';
import React, { useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from 'react';
import { api, errorText, type ProxyStatus } from '../../api';
import { asCurl, askAbout, isWeb, joinRows, matchExchange, mergeRows, once, pretty, toExchange, type Exchange, type StatusFilter } from '../../model/traffic';
import { CodeBlock } from '../code';
import { Button, ContextMenu, Dialog, IconButton, Segments, Spinner, Switch } from '../kit';
import { useToasts } from '../toasts';
import { bytes, Empty, useSave } from './common';
import { Loading } from '../turns';

const NAME = 'http_history';
const PAGE = 200;
/** Until it is on; another port is used only when this one is taken. */
const DEFAULT_ADDRESS = '127.0.0.1:8089';
/** A file here, so it can be looked at all the time. */
const HERE_MS = 500;
const THERE_MS = 4000;
const MOST = 5000;

interface Side {
    rows: Exchange[];
    /** Where to go on: a place in the file here, or a count at the server. */
    older: number | null;
}

/**
 * What this computer recorded, as it is written, and what the server has: tasks
 * in the cloud record there only. Older ones come when wanted.
 */
function useTraffic(workspaceId: string, isLive: boolean) {
    const [here, setHere] = useState<Side | null>(null);
    const [there, setThere] = useState<(Side & { tableId: string | null }) | null>(null);
    const [error, setError] = useState('');
    const [isMore, setIsMore] = useState(false);
    const end = useRef<number | null>(null);
    const table = useRef<string | null>(null);

    const lookHere = useCallback(async () => {
        const page = await api.localRows(workspaceId, null, end.current);
        const isFirst = end.current === null || page.end < end.current;
        end.current = page.end;
        const fresh = page.rows.map(toExchange);
        setHere((h) => (isFirst || !h ? { rows: fresh, older: page.start || null } : fresh.length ? { ...h, rows: mergeRows(h.rows, fresh) } : h));
    }, [workspaceId]);
    const lookThere = useCallback(async () => {
        const id = table.current ?? (await api.tables(workspaceId)).find((t) => t.name.toLowerCase() === NAME)?.id ?? null;
        table.current = id;
        if (!id) return setThere((t) => t ?? { tableId: null, rows: [], older: null });
        const page = await api.rows(workspaceId, id, 0, PAGE);
        const fresh = (page?.rows ?? []).map(toExchange);
        const total = page?.rowCount ?? fresh.length;
        setThere((t) => {
            const known = t?.rows ?? [];
            // More came than one page holds: what is between would be missing, so start over.
            const isGap = known.length > 0 && fresh.length === PAGE && !fresh.some((r) => r.id === known[0].id);
            const rows = isGap ? fresh : mergeRows(known, fresh);
            const older = rows.length < total ? rows.length : null;
            return t && rows === t.rows && older === t.older ? t : { tableId: id, rows, older };
        });
    }, [workspaceId]);

    useEffect(() => {
        let isOver = false;
        const timers: Record<string, number> = {};
        // Each again once it is back: a slow server doesn't hold up what is here.
        const keep = (name: string, look: () => Promise<void>, every: number) => {
            const turn = async () => {
                if (!document.hidden) await look().then(() => name === 'there' && setError(''), (e) => !isOver && name === 'there' && setError(errorText(e)));
                if (!isOver && isLive) timers[name] = window.setTimeout(() => void turn(), every);
            };
            void turn();
        };
        keep('here', lookHere, HERE_MS);
        keep('there', lookThere, THERE_MS);
        return () => {
            isOver = true;
            Object.values(timers).forEach((t) => window.clearTimeout(t));
        };
    }, [lookHere, lookThere, isLive]);

    const more = async () => {
        setIsMore(true);
        try {
            if (here?.older) {
                const page = await api.localRows(workspaceId, here.older, null);
                const rows = page.rows.map(toExchange);
                setHere((h) => h && { rows: [...h.rows, ...rows], older: page.start || null });
            }
            if (there?.older && there.tableId) {
                const page = await api.rows(workspaceId, there.tableId, there.older, PAGE);
                const rows = (page?.rows ?? []).map(toExchange);
                setThere((t) => {
                    if (!t) return t;
                    const known = new Set(t.rows.map((r) => r.id));
                    const next = [...t.rows, ...rows.filter((r) => !known.has(r.id))];
                    return { ...t, rows: next, older: rows.length && next.length < (page?.rowCount ?? 0) ? next.length : null };
                });
            }
        } catch (e) {
            setError(errorText(e));
        } finally {
            setIsMore(false);
        }
    };
    const rows = useMemo(() => once(joinRows(here?.rows ?? [], there?.rows ?? []).filter((e) => isWeb(e.url))), [here, there]);
    return { rows, isReady: !!here && (!!there || !!error), hasOlder: !!here?.older || !!there?.older, tableId: there?.tableId ?? null, error, more, isMore };
}

/** An address and a certificate to use anywhere: a browser, an app, a script, a phone. */
const ProxyDialog: React.FC<{ open: boolean; workspaceId: string; proxy: ProxyStatus | null; onChange: (p: ProxyStatus | null) => void; onClose: () => void }> = ({ open, workspaceId, proxy, onChange, onClose }) => {
    const { say, fail } = useToasts();
    const [busy, setBusy] = useState(false);
    const isHere = proxy?.workspaceId === workspaceId;
    const isShared = isHere && proxy.isShared;
    const turn = async (on: boolean, shared: boolean) => {
        setBusy(true);
        try {
            if (on) onChange(await api.proxyStart(workspaceId, shared));
            else {
                await api.proxyStop();
                onChange(null);
            }
        } catch (e) {
            fail(e);
            // One that didn't start again is off.
            void api.proxyStatus().then(onChange, () => undefined);
        } finally {
            setBusy(false);
        }
    };
    const address = proxy?.address ?? DEFAULT_ADDRESS;
    return (
        <Dialog open={open} title="HTTP proxy" className="dialog--form proxy" onClose={onClose}>
            <IconButton label="Close" className="proxy__close" onClick={onClose}><Close size={20} /></IconButton>
            <p className="proxy__about">Set this proxy in any browser, app or script. Its requests are recorded in this workspace.</p>
            <div className="setting"><div><h3>{isHere ? 'On' : 'Off'}</h3><p>{isHere ? 'Recording what is sent through it.' : proxy ? 'It is recording for another workspace. Turning it on here moves it.' : 'Turn it on before you use it.'}</p></div><Switch label="Proxy" disabled={busy} on={isHere} onChange={(on) => void turn(on, false)} /></div>
            <div className="field"><span>HTTP and HTTPS proxy</span><div className={isHere ? 'copied' : 'copied copied--off'}><code>{address}</code><IconButton label="Copy" onClick={() => void navigator.clipboard.writeText(address).then(() => say('Copied'), fail)}><Copy size={16} /></IconButton></div></div>
            <div className="setting"><div><h3>Certificate</h3><p>Trust it where you use the proxy, so HTTPS can be read. Remove it there when you are done.</p></div><Button look="line" onClick={() => void api.proxyCertificate().then((p) => api.showDownload(p)).catch(fail)}><Download size={16} />Download</Button></div>
            <div className="setting"><div><h3>Other devices</h3><p>{isShared ? 'Anyone on your network can use this proxy now.' : 'Let a phone or another computer on your network use it.'}</p></div><Switch label="Other devices" disabled={busy || !isHere} on={isShared} onChange={(on) => void turn(true, on)} /></div>
            <p className="noted">Browsers inside Strobes don’t need it. They are always recorded, with the proxy on or off.</p>
        </Dialog>
    );
};

const statusTone = (s: number) => (s >= 500 || s === 0 ? 'bad' : s >= 400 ? 'warn' : s >= 300 ? 'info' : 'good');

const Message: React.FC<{ title: string; first: string; headers: [string, string][]; body: string; none: string }> = ({ title, first, headers, body, none }) => {
    const shown = pretty(body);
    return (
        <section className="message">
            <h3>{title}</h3>
            <pre className="message__head"><b>{first}</b>{headers.map(([n, v], i) => <React.Fragment key={i}>{'\n'}<span>{n}:</span> {v}</React.Fragment>)}</pre>
            {body ? <CodeBlock code={shown.text} language={shown.language ?? 'plaintext'} /> : <p className="faint">{none}</p>}
        </section>
    );
};

/** `onAsk` puts a message in the box for the person to read, change and send. */
const Traffic: React.FC<{ workspaceId: string; onAsk: (text: string) => void }> = ({ workspaceId, onAsk }) => {
    const { say, fail } = useToasts();
    const [isLive, setIsLive] = useState(true);
    const { rows, isReady, hasOlder, tableId, error, more, isMore } = useTraffic(workspaceId, isLive);
    const [proxy, setProxy] = useState<ProxyStatus | null>(null);
    const [isProxyShown, setIsProxyShown] = useState(false);
    useEffect(() => void api.proxyStatus().then(setProxy, () => undefined), []);
    const [query, setQuery] = useState('');
    const [status, setStatus] = useState<StatusFilter>('all');
    const [openId, setOpenId] = useState('');
    const [menu, setMenu] = useState<{ x: number; y: number; of: Exchange } | null>(null);
    const { saving, save } = useSave();
    const needle = useDeferredValue(query);
    const words = useMemo(() => needle.toLowerCase().split(/\s+/).filter(Boolean), [needle]);
    const hits = useMemo(() => rows.filter((e) => matchExchange(e, words, status)), [rows, words, status]);
    const isOn = proxy?.workspaceId === workspaceId;
    const dialog = <ProxyDialog open={isProxyShown} workspaceId={workspaceId} proxy={proxy} onChange={setProxy} onClose={() => setIsProxyShown(false)} />;
    if (!isReady) return <Loading label="Loading the traffic" />;
    if (rows.length === 0 && !hasOlder) {
        return (
            <>
                <Empty icon={<Activity size={32} />} title="No traffic yet">
                    <p>Requests show here as they are sent: by agents, by you in the Browser panel, and by anything you point at the proxy.</p>
                    {error && <p className="noted noted--error" role="alert">{error}</p>}
                    {isOn && <p>The proxy is on, at {proxy.address}.</p>}
                    <Button look="line" onClick={() => setIsProxyShown(true)}>{isOn ? 'Proxy settings' : 'Set up the proxy'}</Button>
                </Empty>
                {dialog}
            </>
        );
    }
    const open = rows.find((e) => e.id === openId);
    const copy = (text: string, done: string) => void navigator.clipboard.writeText(text).then(() => say(done), fail);
    const actions = (e: Exchange) => [
        [
            { label: 'Pentest this endpoint', run: () => onAsk(askAbout(e, 'pentest')) },
            { label: 'Explain this request', run: () => onAsk(askAbout(e, 'explain')) },
            { label: 'Give a task about it', run: () => onAsk(askAbout(e, 'task')) },
        ],
        [
            { label: 'Copy as curl', run: () => copy(asCurl(e), 'Copied as curl') },
            { label: 'Copy address', run: () => copy(e.url, 'Copied') },
            { label: 'Show only this host', run: () => setQuery(e.host) },
        ],
    ];
    const shown = hits.slice(0, MOST);
    return (
        <div className="traffic">
            <div className="traffic__bar">
                <label className="search"><Search size={16} /><input placeholder="Filter by address or method" value={query} onChange={(e) => setQuery(e.target.value)} /></label>
                <Segments label="Status" value={status} options={[{ value: 'all', label: 'All' }, { value: '2', label: '2xx' }, { value: '3', label: '3xx' }, { value: '4', label: '4xx' }, { value: '5', label: '5xx' }]} onChange={setStatus} />
                <span className="traffic__live"><Switch label="Live" on={isLive} onChange={setIsLive} />Live</span>
                <Button className="traffic__proxy" aria-pressed={isOn} onClick={() => setIsProxyShown(true)}><i className={isOn ? 'dot dot--on' : 'dot'} />Proxy</Button>
                {tableId && <IconButton label="Download as CSV" side="bottom" disabled={!!saving} onClick={() => save('csv', () => api.saveTable(workspaceId, tableId, NAME, 'csv'))}>{saving ? <Spinner /> : <Download size={16} />}</IconButton>}
            </div>
            {error && <p className="noted noted--error" role="alert">{error}</p>}
            <div className="traffic__list" role="table" aria-label="Requests">
                <div className="traffic__head" role="row"><span role="columnheader">Method</span><span role="columnheader">Host</span><span role="columnheader">Path</span><span role="columnheader">Status</span><span role="columnheader">Time</span><span role="columnheader">At</span></div>
                <div className="traffic__rows">
                    {shown.map((e) => (
                        <button key={e.id} type="button" role="row" className="traffic__row" aria-selected={e.id === openId} onClick={() => setOpenId(e.id === openId ? '' : e.id)} onContextMenu={(m) => { m.preventDefault(); setMenu({ x: m.clientX, y: m.clientY, of: e }); }}>
                            <span role="cell">{e.method}</span>
                            <span role="cell" title={e.host}>{e.host}</span>
                            <span role="cell" title={e.path}>{e.path}</span>
                            <span role="cell" className={`code--${statusTone(e.status)}`}>{e.status || 'None'}</span>
                            <span role="cell">{e.ms === null ? '' : `${Math.round(e.ms)} ms`}</span>
                            <span role="cell">{new Date(e.at).toLocaleTimeString()}</span>
                        </button>
                    ))}
                    {hits.length === 0 && <p className="note">Nothing matches.</p>}
                    {hasOlder && <div className="actions"><Button look="line" disabled={isMore} onClick={() => void more()}>{isMore ? 'Loading' : 'Load older'}</Button></div>}
                </div>
            </div>
            {open && (
                <div className="traffic__one">
                    <div className="tags">
                        <span className={`code--${statusTone(open.status)}`}>{open.status || 'No answer'}</span>
                        {open.ms !== null && <span>{Math.round(open.ms)} ms</span>}
                        {open.responseBody && <span>{bytes(open.responseBody.length)}</span>}
                        {open.from && <span>{open.from === 'proxy' ? 'Proxy' : `Browser ${open.from}`}</span>}
                        {open.evidence && <span>{open.evidence}</span>}
                        <b className="gap" />
                        <Button look="line" aria-haspopup="menu" onClick={(m) => { const r = m.currentTarget.getBoundingClientRect(); setMenu({ x: r.left, y: r.bottom, of: open }); }}>Ask the agent<ChevronDown size={16} /></Button>
                        <IconButton label="Close" onClick={() => setOpenId('')}><Close size={16} /></IconButton>
                    </div>
                    <div className="traffic__pair">
                        <Message title="Request" first={`${open.method} ${open.path}`} headers={open.requestHeaders} body={open.requestBody} none="No body." />
                        <Message title="Response" first={open.status ? `HTTP ${open.status}` : 'No answer'} headers={open.responseHeaders} body={open.responseBody} none="No body was kept." />
                    </div>
                </div>
            )}
            <ContextMenu at={menu} label="This request" groups={menu ? actions(menu.of) : []} onClose={() => setMenu(null)} />
            {dialog}
        </div>
    );
};

export default Traffic;
