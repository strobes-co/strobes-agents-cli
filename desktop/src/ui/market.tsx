/** Tools to connect, each with what it needs, and a check that it works. */

import { Add, Checkmark, Launch, Plug } from '@carbon/icons-react';
import React, { useEffect, useRef, useState } from 'react';
import { api, errorText, type McpServer } from '../api';
import { isFilled, MARKET, RETURN_ADDRESS, startValues, type MarketItem, type Way } from '../model/market';
import { CopyButton } from './code';
import { Button, Dialog, Segments, Select, Spinner, Switch } from './kit';
import { MarketLogo } from './market-logos';
import { settled } from './custom-server';
import { useToasts } from './toasts';

const Connect: React.FC<{ item: MarketItem | null; isAdded: boolean; onClose: () => void; onChanged: (list: McpServer[]) => void }> = ({ item: now, isAdded, onClose, onChanged }) => {
    const { say, fail } = useToasts();
    // Its words stay while it fades.
    const last = useRef(now);
    if (now) last.current = now;
    const item = now ?? last.current;
    const [wayId, setWayId] = useState('');
    const [values, setValues] = useState<Record<string, string>>({});
    const [canWrite, setCanWrite] = useState(false);
    const [step, setStep] = useState<'' | 'adding' | 'signing' | 'starting'>('');
    const [error, setError] = useState('');
    const [isMissing, setIsMissing] = useState(false);
    const isOpen = useRef(false);
    const way: Way | undefined = item?.ways.find((w) => w.id === wayId) ?? item?.ways[0];
    useEffect(() => {
        isOpen.current = !!now;
        setError('');
        setStep('');
        setCanWrite(false);
        // Tokens don't linger in a closed form.
        setWayId(now?.ways[0].id ?? '');
        setValues(now ? startValues(now.ways[0]) : {});
    }, [now]);
    const needs = way?.needs;
    useEffect(() => {
        setIsMissing(false);
        if (needs) void api.hasProgram(needs).then((has) => setIsMissing(!has), () => undefined);
    }, [needs]);
    if (!item || !way) return null;
    const busy = step !== '';

    const pick = (id: string) => {
        setWayId(id);
        setError('');
        setValues((v) => ({ ...startValues(item.ways.find((w) => w.id === id)!), ...Object.fromEntries(Object.entries(v).filter(([k, x]) => x && k !== 'url' && k !== 'token')) }));
    };
    const connect = async (e: React.FormEvent) => {
        e.preventDefault();
        if (busy || !isFilled(way, values)) return;
        setError('');
        setStep('adding');
        try {
            if (isAdded || (await api.mcpList()).some((s) => s.name === item.id)) await api.mcpRemove(item.id);
            onChanged(await api.mcpAdd(item.id, way.entry(values, canWrite)));
            if (way.signIn === 'app') {
                setStep('signing');
                onChanged(await api.mcpSignIn(item.id));
            }
            setStep(way.signIn === 'own' ? 'signing' : 'starting');
            const { list, server } = await settled(item.id, () => isOpen.current);
            onChanged(list);
            if (!isOpen.current) return;
            if (server?.state !== 'ready') throw new Error(server?.error || 'It didn’t start.');
            say(`${item.name} is connected, with ${server.tools.length} tool${server.tools.length === 1 ? '' : 's'}`);
            onClose();
        } catch (err) {
            if (isOpen.current) setError(errorText(err));
        } finally {
            setStep('');
        }
    };
    const close = () => {
        if (step === 'signing' && way.signIn === 'app') void api.mcpSignInCancel().catch(() => undefined);
        onClose();
    };
    const set = (key: string, value: string) => setValues((v) => ({ ...v, [key]: value }));
    return (
        <Dialog open={!!now} title={`Connect ${item.name}`} className="dialog--form" onClose={close}>
            <form onSubmit={(e) => void connect(e)}>
                <dl className="market__does">
                    <div><dt>Agents can read</dt><dd>{item.reads}</dd></div>
                    <div><dt>Agents can change</dt><dd>{canWrite ? 'What your token allows' : item.changes}</dd></div>
                </dl>
                {item.ways.length > 1 && <Segments label="How to connect" value={way.id} options={item.ways.map((w) => ({ value: w.id, label: w.label }))} onChange={(id) => !busy && pick(id)} />}
                <ol className="market__steps">{way.steps.map((s) => <li key={s}>{s}</li>)}</ol>
                {way.link && <Button look="line" onClick={() => void api.openLink(way.link!.url).catch(fail)}>{way.link.label}<Launch size={16} /></Button>}
                {way.showsReturnAddress && (
                    <div className="field"><span>Return address, for the administrator</span><p className="market__copy"><code>{RETURN_ADDRESS}</code><CopyButton text={RETURN_ADDRESS} className="market__copy-button" /></p></div>
                )}
                {way.fields.map((f) => (
                    <label key={f.key} className="field">
                        <span>{f.label}{f.isOptional && ' (optional)'}</span>
                        {f.options ? (
                            <Select label={f.label} value={values[f.key] ?? ''} disabled={busy} onChange={(v) => set(f.key, v)} groups={[{ options: f.options }]} />
                        ) : (
                            <input type={f.isSecret ? 'password' : 'text'} autoComplete="off" spellCheck={false} disabled={busy} placeholder={f.placeholder} value={values[f.key] ?? ''} onChange={(e) => set(f.key, e.target.value)} />
                        )}
                    </label>
                ))}
                {way.canWrite && <div className="market__write"><span>{way.canWrite}</span><Switch label={way.canWrite} on={canWrite} disabled={busy} onChange={setCanWrite} /></div>}
                {isMissing && <p className="noted noted--error">This needs uv, which isn’t on this computer. <button type="button" onClick={() => void api.openLink('https://docs.astral.sh/uv/getting-started/installation/').catch(fail)}>Get uv</button>, then restart Strobes.</p>}
                {step === 'signing' && <p className="loading"><Spinner />Finish signing in in your browser</p>}
                {step === 'starting' && <p className="loading"><Spinner />{way.needs ? 'Starting it. The first time downloads it' : 'Checking that it works'}</p>}
                {error && <p className="noted noted--error" role="alert">{error}</p>}
                <p className="faint">What agents read here goes to the AI model. Keys and sign-ins stay on this computer. <button type="button" onClick={() => void api.openLink(item.docs).catch(fail)}>{item.vendor}’s documentation</button></p>
                <div className="dialog__actions">
                    <Button look="line" onClick={close}>Cancel</Button>
                    <Button type="submit" look="solid" disabled={busy || isMissing || !isFilled(way, values)}>{busy ? 'Connecting' : way.signIn ? 'Continue in the browser' : 'Connect'}</Button>
                </div>
            </form>
        </Dialog>
    );
};

const Market: React.FC<{ servers: McpServer[]; onChanged: (list: McpServer[]) => void; onCustom: () => void }> = ({ servers, onChanged, onCustom }) => {
    const [picked, setPicked] = useState<MarketItem | null>(null);
    return (
        <>
            <ul className="market">
                <li>
                    <Plug size={32} className="market__logo" />
                    <div>
                        <h3>Custom server</h3>
                        <p>Any other MCP server: a program on this computer, or an address.</p>
                    </div>
                    <Button look="line" onClick={onCustom}><Add size={16} />Add</Button>
                </li>
                {MARKET.map((item) => {
                    const isAdded = servers.some((s) => s.name === item.id);
                    const isReady = servers.some((s) => s.name === item.id && s.state === 'ready');
                    return (
                        <li key={item.id}>
                            <MarketLogo id={item.id} />
                            <div>
                                <h3>{item.name}<small>{item.category}</small></h3>
                                <p>{item.about}</p>
                                <small>Made by {item.vendor}</small>
                            </div>
                            {isReady ? <span className="need__on"><Checkmark size={16} />Connected</span> : <Button look="line" aria-label={`${isAdded ? 'Set up' : 'Connect'} ${item.name}`} onClick={() => setPicked(item)}>{isAdded ? 'Set up' : 'Connect'}</Button>}
                        </li>
                    );
                })}
            </ul>
            <Connect item={picked} isAdded={servers.some((s) => s.name === picked?.id)} onClose={() => setPicked(null)} onChanged={onChanged} />
        </>
    );
};

export default Market;
