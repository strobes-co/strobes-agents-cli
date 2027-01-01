/** The agents' Chrome, inside the app: live, and the person can take the wheel. */

import { Add, ArrowLeft, ArrowRight, Close, Grid, Launch, Renew, Screen } from '@carbon/icons-react';
import React, { useCallback, useEffect, useRef, useState } from 'react';
import { api, type BrowserChoices, type BrowserInfo, type BrowserInput } from '../api';
import { Button, Dialog, IconButton } from './kit';
import { useToasts } from './toasts';
import { Loading } from './turns';

const BUTTONS = ['left', 'middle', 'right'] as const;
const LIST_MS = 2000;

const modifiers = (e: React.KeyboardEvent | React.MouseEvent) => (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);

/** A page's drop-down list, which Chrome leaves out of the picture. */
const Choices: React.FC<{ choices: BrowserChoices; scale: number; room: number; onChoose: (index: number | null) => void }> = ({ choices, scale, room, onChoose }) => {
    const { options, selected } = choices;
    const [at, setAt] = useState(selected);
    const list = useRef<HTMLDivElement>(null);
    useEffect(() => list.current?.focus({ preventScroll: true }), []);
    useEffect(() => {
        list.current?.children[at]?.scrollIntoView({ block: 'nearest' });
    }, [at]);
    const step = (by: number) => {
        let next = at + by;
        while (options[next]?.disabled) next += by;
        if (options[next]) setAt(next);
    };
    const height = Math.min(options.length * 32 + 2, 258);
    const below = (choices.y + choices.height) * scale;
    const isAbove = below + height > room && choices.y * scale > height;
    return (
        <div
            ref={list}
            className="browser__choices"
            role="listbox"
            aria-label="Options"
            aria-activedescendant={at >= 0 ? `choice-${at}` : undefined}
            tabIndex={0}
            style={{ left: choices.x * scale, top: isAbove ? choices.y * scale - height : below, minWidth: Math.max(120, choices.width * scale) }}
            onBlur={() => onChoose(null)}
            onKeyDown={(e) => {
                if (e.metaKey || e.ctrlKey) return;
                e.preventDefault();
                e.stopPropagation();
                if (e.key === 'ArrowDown') step(1);
                else if (e.key === 'ArrowUp') step(-1);
                else if (e.key === 'Enter' || e.key === ' ') onChoose(options[at] ? at : null);
                else if (e.key === 'Escape' || e.key === 'Tab') onChoose(null);
                else if (e.key.length === 1) {
                    const starts = (o: { label: string; disabled: boolean }) => !o.disabled && o.label.trim().toLowerCase().startsWith(e.key.toLowerCase());
                    const next = options.findIndex((o, i) => i > at && starts(o));
                    const found = next >= 0 ? next : options.findIndex(starts);
                    if (found >= 0) setAt(found);
                }
            }}
        >
            {options.map((o, i) => (
                // Pressing must not take the focus, or the list closes before the click.
                <div key={i} id={`choice-${i}`} role="option" aria-selected={i === at} aria-disabled={o.disabled} onPointerMove={() => !o.disabled && i !== at && setAt(i)} onMouseDown={(e) => e.preventDefault()} onClick={() => !o.disabled && onChoose(i)}>{o.label || '\u00a0'}</div>
            ))}
        </div>
    );
};

const FIELDS: Record<string, string> = { date: 'Date', time: 'Time', 'datetime-local': 'Date and time', month: 'Month', week: 'Week', color: 'Colour' };

const Live: React.FC<{ workspaceId: string; browser: BrowserInfo; hasWindow: boolean; onGone: () => void }> = ({ workspaceId, browser, hasWindow, onGone }) => {
    const { fail } = useToasts();
    /** Each view has its own: a late goodbye from the last one must not end this one. */
    const id = useRef('');
    const [attempt, setAttempt] = useState(0);
    const { name } = browser;
    const screen = useRef<HTMLDivElement>(null);
    const canvas = useRef<HTMLCanvasElement>(null);
    /** The page's own size, to turn a place on the picture into one on the page. */
    const size = useRef({ width: 0, height: 0 });
    const [hasFrame, setHasFrame] = useState(false);
    const [page, setPage] = useState({ url: browser.url, title: browser.title });
    const [typed, setTyped] = useState<string | null>(null);
    const goneRef = useRef(onGone);
    goneRef.current = onGone;
    const send = useCallback((input: BrowserInput) => void api.browserInput(id.current, input), []);
    const [dialog, setDialog] = useState<{ type: string; message: string } | null>(null);
    const [choices, setChoices] = useState<BrowserChoices | null>(null);
    const [field, setField] = useState<{ type: string; min: string; max: string } | null>(null);
    const [answer, setAnswer] = useState('');
    const reply = (accept: boolean) => {
        send({ kind: 'answer', accept, text: answer });
        setDialog(null);
        screen.current?.focus({ preventScroll: true });
    };

    useEffect(() => {
        let isOver = false;
        let latest = 0;
        let retry = 0;
        let asking = 0;
        const mineId = crypto.randomUUID();
        id.current = mineId;
        const { started, stop } = api.browserWatch(mineId, workspaceId, name, (view) => {
            if (isOver) return;
            if (view.kind === 'closed') {
                setChoices(null);
                setField(null);
                setHasFrame(false);
                goneRef.current();
                // An agent restarting it keeps the name: the list looks the same, so look again.
                retry = window.setTimeout(() => setAttempt((n) => n + 1), 1500);
                return;
            }
            if (view.kind === 'dialog') {
                // An agent at work answers its own within moments.
                asking = window.setTimeout(() => {
                    setAnswer(view.value);
                    setDialog({ type: view.type, message: view.message });
                }, 300);
                return;
            }
            if (view.kind === 'field') {
                setAnswer(view.value);
                return setField(view);
            }
            if (view.kind === 'choices') return setChoices(view);
            if (view.kind === 'dialogClosed') {
                // Also said on every new tab, where an old list has no place.
                setChoices(null);
                setField(null);
                window.clearTimeout(asking);
                return setDialog(null);
            }
            if (view.kind === 'page') return setPage({ url: view.url, title: view.title });
            latest += 1;
            const mine = latest;
            const image = new Image();
            // Drawn only once decoded, and never an older one over a newer.
            image.onload = () => {
                const c = canvas.current;
                if (isOver || !c || mine < latest - 1) return;
                if (c.width !== image.width || c.height !== image.height) Object.assign(c, { width: image.width, height: image.height });
                c.getContext('2d')?.drawImage(image, 0, 0);
                size.current = { width: view.width, height: view.height };
                setHasFrame(true);
            };
            image.src = `data:image/jpeg;base64,${view.data}`;
        });
        // The page takes the panel's shape, so nothing of the panel stays empty.
        let fitting = 0;
        const fit = () => {
            window.clearTimeout(fitting);
            fitting = window.setTimeout(() => {
                const el = screen.current;
                if (!isOver && el && el.clientWidth > 0) send({ kind: 'fit', width: el.clientWidth, height: el.clientHeight });
            }, 250);
        };
        const sizes = new ResizeObserver(fit);
        void started.then(() => !isOver && screen.current && sizes.observe(screen.current), () => undefined);
        started.catch((e) => !isOver && fail(e));
        return () => {
            isOver = true;
            sizes.disconnect();
            window.clearTimeout(fitting);
            window.clearTimeout(retry);
            window.clearTimeout(asking);
            stop();
        };
    }, [workspaceId, name, fail, attempt, send]);

    const at = (e: { clientX: number; clientY: number }) => {
        const r = canvas.current!.getBoundingClientRect();
        return { x: ((e.clientX - r.left) / r.width) * size.current.width, y: ((e.clientY - r.top) / r.height) * size.current.height };
    };
    // Moves come faster than they matter: one per frame.
    const move = useRef<BrowserInput | null>(null);
    const onMove = (e: React.PointerEvent) => {
        const isFirst = !move.current;
        move.current = { kind: 'mouse', event: 'move', ...at(e), button: e.buttons & 1 ? 'left' : 'none', buttons: e.buttons, modifiers: modifiers(e) };
        if (isFirst) {
            requestAnimationFrame(() => {
                if (move.current) send(move.current);
                move.current = null;
            });
        }
    };
    const onButton = (event: 'down' | 'up') => (e: React.PointerEvent) => {
        if (e.button > 2) return;
        if (event === 'down') {
            screen.current?.focus({ preventScroll: true });
            e.currentTarget.setPointerCapture(e.pointerId);
        }
        // The place first: a waiting move must not land after the click.
        move.current = null;
        send({ kind: 'mouse', event, ...at(e), button: BUTTONS[e.button], buttons: e.buttons, clicks: Math.max(1, clicks.current), modifiers: modifiers(e) });
    };
    const clicks = useRef(1);
    const lastDown = useRef({ at: 0, x: 0, y: 0 });
    const onDown = (e: React.PointerEvent) => {
        const l = lastDown.current;
        const isAgain = e.timeStamp - l.at < 450 && Math.hypot(e.clientX - l.x, e.clientY - l.y) < 5;
        clicks.current = isAgain ? Math.min(3, clicks.current + 1) : 1;
        lastDown.current = { at: e.timeStamp, x: e.clientX, y: e.clientY };
        onButton('down')(e);
    };
    // React listens passively, and the panel must not scroll along.
    useEffect(() => {
        const el = canvas.current;
        if (!el) return undefined;
        const onWheel = (e: WheelEvent) => {
            e.preventDefault();
            send({ kind: 'wheel', ...at(e), dx: e.deltaX, dy: e.deltaY });
        };
        el.addEventListener('wheel', onWheel, { passive: false });
        return () => el.removeEventListener('wheel', onWheel);
    }, [send]);
    /** Keys pressed in here: a release that began elsewhere isn't the page's. */
    const held = useRef(new Set<string>());
    const onKey = (down: boolean) => (e: React.KeyboardEvent) => {
        const isCommand = e.metaKey || e.ctrlKey;
        const letter = e.key.toLowerCase();
        // The clipboard is this computer's, not the page's.
        if (isCommand && ['c', 'x', 'v'].includes(letter)) {
            e.preventDefault();
            e.stopPropagation();
            if (down) send(letter === 'v' ? { kind: 'paste' } : { kind: 'copy', cut: letter === 'x' });
            return;
        }
        // The app keeps its own shortcuts.
        if (isCommand && ['k', 'n', ',', 'q', 'w', 'm', 'h'].includes(e.key.toLowerCase())) return;
        if (e.nativeEvent.isComposing) return;
        if (down) held.current.add(e.code);
        else if (!held.current.delete(e.code)) return;
        e.preventDefault();
        e.stopPropagation();
        send({ kind: 'key', down, key: e.key, code: e.code, keyCode: e.keyCode, modifiers: modifiers(e) });
    };

    return (
        <section className="browser" aria-label={page.title || name}>
            <header>
                <IconButton label="Back" onClick={() => send({ kind: 'back' })}><ArrowLeft size={16} /></IconButton>
                <IconButton label="Forward" onClick={() => send({ kind: 'forward' })}><ArrowRight size={16} /></IconButton>
                <IconButton label="Reload" onClick={() => send({ kind: 'reload' })}><Renew size={16} /></IconButton>
                <form
                    onSubmit={(e) => {
                        e.preventDefault();
                        if (typed?.trim()) send({ kind: 'go', url: typed });
                        setTyped(null);
                        screen.current?.focus({ preventScroll: true });
                    }}
                >
                    <input
                        aria-label="Address"
                        spellCheck={false}
                        value={typed ?? (page.url === 'about:blank' ? '' : page.url)}
                        placeholder="Address"
                        onFocus={(e) => { setTyped(page.url === 'about:blank' ? '' : page.url); const el = e.currentTarget; requestAnimationFrame(() => el.select()); }}
                        onBlur={() => setTyped(null)}
                        onChange={(e) => setTyped(e.target.value)}
                        onKeyDown={(e) => e.key === 'Escape' && e.currentTarget.blur()}
                    />
                </form>
                {hasWindow && <IconButton label="Show its window" onClick={() => void api.browserShow(workspaceId, name).catch(fail)}><Launch size={16} /></IconButton>}
                <IconButton label="Close the browser" onClick={() => void api.browserClose(workspaceId, name).then(onGone, fail)}><Close size={16} /></IconButton>
            </header>
            {field && !dialog && (
                <form
                    className="browser__dialog"
                    aria-label="Fill in the page’s field"
                    onSubmit={(e) => {
                        e.preventDefault();
                        send({ kind: 'fill', value: answer });
                        setField(null);
                        screen.current?.focus({ preventScroll: true });
                    }}
                    onKeyDown={(e) => {
                        if (e.key !== 'Escape') return;
                        e.stopPropagation();
                        setField(null);
                    }}
                >
                    <label>
                        {FIELDS[field.type] ?? 'Value'}
                        <input autoFocus type={field.type} min={field.min} max={field.max} value={answer} onChange={(e) => setAnswer(e.target.value)} />
                    </label>
                    <div>
                        <Button look="line" onClick={() => setField(null)}>Cancel</Button>
                        <Button look="solid" type="submit">Set</Button>
                    </div>
                </form>
            )}
            {dialog && (
                <form className="browser__dialog" role="alertdialog" aria-label="The page asks" onSubmit={(e) => { e.preventDefault(); reply(true); }}>
                    <p>{dialog.message || (dialog.type === 'beforeunload' ? 'Leave this page? Changes may not be saved.' : 'The page is waiting for an answer.')}</p>
                    {dialog.type === 'prompt' && <input aria-label="Answer" value={answer} onChange={(e) => setAnswer(e.target.value)} />}
                    <div>
                        {dialog.type !== 'alert' && <Button look="line" onClick={() => reply(false)}>Cancel</Button>}
                        <Button look="solid" type="submit" autoFocus>OK</Button>
                    </div>
                </form>
            )}
            <div
                ref={screen}
                className="browser__screen"
                tabIndex={0}
                role="application"
                aria-label="The page. Click and type to use it."
                onKeyDown={onKey(true)}
                onKeyUp={onKey(false)}
            >
                {choices && size.current.width > 0 && (
                    <Choices
                        choices={choices}
                        scale={canvas.current!.clientWidth / size.current.width}
                        room={screen.current!.scrollTop + screen.current!.clientHeight}
                        onChoose={(index) => {
                            setChoices(null);
                setField(null);
                            if (index === null) return;
                            send({ kind: 'choose', index });
                            screen.current?.focus({ preventScroll: true });
                        }}
                    />
                )}
                {!hasFrame && <Loading label="Connecting to the browser" />}
                <canvas
                    ref={canvas}
                    hidden={!hasFrame}
                    onPointerMove={onMove}
                    onPointerDown={onDown}
                    onPointerUp={onButton('up')}
                    onContextMenu={(e) => e.preventDefault()}
                />
            </div>
        </section>
    );
};

const site = (url: string): string => {
    try {
        return new URL(url).host;
    } catch {
        return '';
    }
};
const who = (b: BrowserInfo): string => `${b.name} ${site(b.url)}`;
/** Names are folders on disk, which take no spaces. */
const called = (name: string): string => (name === 'default' ? 'Main' : name.replace(/_/g, ' '));

/** The workspace's running browsers. */
export function useBrowsers(workspaceId: string): { browsers: BrowserInfo[] | null; reload: () => void } {
    const [browsers, setBrowsers] = useState<BrowserInfo[] | null>(null);
    const reload = useCallback(() => {
        api.browsers(workspaceId).then(
            // Titles change all the time and the live view has its own: who is there, and on which site.
            (list) => setBrowsers((now) => (now && now.map(who).join() === list.map(who).join() ? now : list)),
            () => setBrowsers((now) => now ?? []),
        );
    }, [workspaceId]);
    useEffect(() => {
        reload();
        const timer = window.setInterval(() => !document.hidden && reload(), LIST_MS);
        return () => window.clearInterval(timer);
    }, [reload]);
    return { browsers, reload };
}

/** Closed ones, to open again with the sign-ins they kept. */
const Saved: React.FC<{ names: string[]; opening: string; onOpen: (name: string) => void }> = ({ names, opening, onOpen }) =>
    names.length === 0 ? null : (
        <div className="browsers__saved">
            <h3>Used before</h3>
            {names.map((n) => <button key={n} type="button" className="row" disabled={!!opening} onClick={() => onOpen(n)}><Screen size={16} /><span className="row__title">{called(n)}</span><span className="row__meta">{opening === n ? 'Opening' : 'Open'}</span></button>)}
        </div>
    );

/** A new one, or one used before, with the sign-ins it kept. */
const NewBrowser: React.FC<{ workspaceId: string; open: boolean; names: string[]; onClose: () => void; onOpened: (name: string) => void }> = ({ workspaceId, open, names, onClose, onOpened }) => {
    const [name, setName] = useState('');
    const [saved, setSaved] = useState<string[]>([]);
    const [opening, setOpening] = useState('');
    const { fail } = useToasts();
    useEffect(() => {
        if (!open) return;
        setName('');
        void api.browserSaved(workspaceId).then(setSaved, () => setSaved([]));
    }, [open, workspaceId]);
    const start = async (which: string) => {
        setOpening(which);
        try {
            onOpened(await api.browserOpen(workspaceId, which));
            onClose();
        } catch (e) {
            fail(e);
        } finally {
            setOpening('');
        }
    };
    const wanted = name.trim();
    const isTaken = [...names, ...saved].some((n) => n.toLowerCase() === wanted.replace(/[^a-z0-9]/gi, '_').toLowerCase());
    return (
        <Dialog open={open} title="New browser" className="dialog--form" onClose={onClose}>
            <p>Each browser is separate, with its own sign-ins and cookies. Use one per account to test them side by side.</p>
            <form onSubmit={(e) => { e.preventDefault(); if (wanted && !isTaken && !opening) void start(wanted); }}>
                <label className="field"><span>Name</span><input autoFocus maxLength={40} placeholder="Customer B" value={name} onChange={(e) => setName(e.target.value)} /></label>
                {isTaken && <p className="noted noted--error">There is one with this name already.</p>}
                <Saved names={saved} opening={opening} onOpen={(n) => void start(n)} />
                <p className="faint">Tell an agent the name to have it work in that browser.</p>
                <div className="dialog__actions">
                    <Button look="line" onClick={onClose}>Cancel</Button>
                    <Button look="solid" type="submit" disabled={!wanted || isTaken || !!opening}>{opening && opening === wanted ? 'Opening' : 'Open'}</Button>
                </div>
            </form>
        </Dialog>
    );
};

const BrowserPanel: React.FC<{ workspaceId: string; browsers: BrowserInfo[] | null; hasWindow: boolean; onReload: () => void }> = ({ workspaceId, browsers, hasWindow, onReload }) => {
    const [picked, setPicked] = useState('');
    const [isNew, setIsNew] = useState(false);
    const [isAllShown, setIsAllShown] = useState(false);
    const [opening, setOpening] = useState('');
    const [saved, setSaved] = useState<string[]>([]);
    const { fail } = useToasts();
    const isNone = browsers?.length === 0;
    useEffect(() => {
        // The main one has the button.
        if (isNone) void api.browserSaved(workspaceId).then((names) => setSaved(names.filter((n) => n !== 'default')), () => setSaved([]));
    }, [isNone, workspaceId]);
    const start = (name: string) => {
        setOpening(name);
        void api.browserOpen(workspaceId, name).then(onReload, fail).finally(() => setOpening(''));
    };
    if (!browsers) return <Loading label="Looking for browsers" />;
    const open = browsers.find((b) => b.name === picked) ?? browsers[browsers.length - 1];
    const shown = isAllShown && browsers.length > 1 ? browsers : open ? [open] : [];
    const gone = () => window.setTimeout(onReload, 300);
    return (
        <div className="browsers">
            {open ? (
                <>
                    <div className="browsers__bar">
                        <div className="browsers__list" role="group" aria-label="Browsers">
                            {browsers.map((b) => (
                                <button key={b.name} type="button" aria-pressed={shown.includes(b)} title={`${called(b.name)}: its own sign-ins and cookies`} onClick={() => { setPicked(b.name); setIsAllShown(false); }}>
                                    <strong>{called(b.name)}</strong><small>{site(b.url) || 'New page'}</small>
                                </button>
                            ))}
                        </div>
                        {browsers.length > 1 && <IconButton label={isAllShown ? 'Show one' : 'Show all together'} aria-pressed={isAllShown} onClick={() => setIsAllShown((s) => !s)}>{isAllShown ? <Screen size={16} /> : <Grid size={16} />}</IconButton>}
                        <IconButton label="New browser" onClick={() => setIsNew(true)}><Add size={16} /></IconButton>
                    </div>
                    <div className={shown.length > 1 ? 'browsers__all' : 'browsers__one'}>
                        {shown.map((b) => (
                            <div key={b.name} className="browsers__view">
                                {shown.length > 1 && <h3>{called(b.name)}</h3>}
                                <Live workspaceId={workspaceId} browser={b} hasWindow={hasWindow} onGone={gone} />
                            </div>
                        ))}
                    </div>
                </>
            ) : (
                <div className="empty">
                    <Screen size={32} />
                    <p>When an agent opens a browser on this computer, it shows here. You can watch it work, or click and type in it yourself.</p>
                    <Button look="line" disabled={!!opening} onClick={() => start('default')}>{opening === 'default' ? 'Opening' : 'Open a browser'}</Button>
                    <Saved names={saved} opening={opening} onOpen={start} />
                </div>
            )}
            <NewBrowser workspaceId={workspaceId} open={isNew} names={browsers.map((b) => b.name)} onClose={() => setIsNew(false)} onOpened={(n) => { setPicked(n); setIsAllShown(false); onReload(); }} />
        </div>
    );
};

export default BrowserPanel;
