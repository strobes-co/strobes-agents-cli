/** An Android phone in the app, for testing mobile apps: agents use it, and so can the person. */

import { ArrowLeft, CircleOutline, DocumentAdd, Mobile, OverflowMenuVertical, Power, Renew, StopOutline } from '@carbon/icons-react';
import React, { useCallback, useEffect, useRef, useState } from 'react';
import { api, type AndroidInput, type AndroidStatus } from '../api';
import { Button, Confirm, cx, IconButton, Menu, Spinner, type Ask } from './kit';
import { useToasts } from './toasts';
import { Loading } from './turns';

const APPS = ['apk', 'apks', 'xapk', 'apkm'];
const gigabytes = (bytes: number) => `${(bytes / 1e9).toFixed(1)} GB`;

/** Looks more often while something is going on. */
export function useAndroid(): { android: AndroidStatus | null; reload: () => void } {
    const [android, setAndroid] = useState<AndroidStatus | null>(null);
    const reload = useCallback(() => {
        api.androidStatus().then((s) => setAndroid((now) => (JSON.stringify(now) === JSON.stringify(s) ? now : s)), () => undefined);
    }, []);
    const isMoving = android?.state === 'getting' || android?.state === 'starting' || (android?.state === 'on' && android.agents.state === 'connecting');
    useEffect(() => {
        reload();
        const timer = window.setInterval(() => !document.hidden && reload(), isMoving ? 500 : 2000);
        return () => window.clearInterval(timer);
    }, [reload, isMoving]);
    return { android, reload };
}

const Screen: React.FC<{ onDropped: (file: File) => void }> = ({ onDropped }) => {
    const { fail } = useToasts();
    const screen = useRef<HTMLDivElement>(null);
    const canvas = useRef<HTMLCanvasElement>(null);
    const [hasFrame, setHasFrame] = useState(false);
    const [isOver, setIsOver] = useState(false);
    const [attempt, setAttempt] = useState(0);
    const send = useCallback((input: AndroidInput) => void api.androidInput(input), []);

    useEffect(() => {
        let isEnded = false;
        let latest = 0;
        let retry = 0;
        const { started, stop } = api.androidWatch(crypto.randomUUID(), (view) => {
            if (isEnded) return;
            if (view.kind === 'closed') {
                // Starting again, perhaps: the panel goes when it doesn't.
                retry = window.setTimeout(() => setAttempt((n) => n + 1), 1000);
                return;
            }
            latest += 1;
            const mine = latest;
            const image = new Image();
            image.onload = () => {
                const c = canvas.current;
                if (isEnded || !c || mine < latest - 1) return;
                if (c.width !== image.width || c.height !== image.height) Object.assign(c, { width: image.width, height: image.height });
                c.getContext('2d')?.drawImage(image, 0, 0);
                setHasFrame(true);
            };
            image.src = `data:image/jpeg;base64,${view.data}`;
        });
        started.catch((e) => !isEnded && fail(e));
        return () => {
            isEnded = true;
            window.clearTimeout(retry);
            stop();
        };
    }, [attempt, fail]);

    const at = (e: { clientX: number; clientY: number }) => {
        const r = canvas.current!.getBoundingClientRect();
        return { x: (e.clientX - r.left) / r.width, y: (e.clientY - r.top) / r.height };
    };
    const isDown = useRef(false);
    const move = useRef<AndroidInput | null>(null);
    const lift = (e: { clientX: number; clientY: number }) => {
        if (!isDown.current) return;
        isDown.current = false;
        move.current = null;
        send({ kind: 'touch', phase: 'up', ...at(e) });
    };
    const onMove = (e: React.PointerEvent) => {
        if (!isDown.current) return;
        // One per frame is as much as the phone shows.
        const isFirst = !move.current;
        move.current = { kind: 'touch', phase: 'move', ...at(e) };
        if (isFirst) {
            requestAnimationFrame(() => {
                if (move.current && isDown.current) send(move.current);
                move.current = null;
            });
        }
    };
    // A phone has no wheel: a finger moves instead, and lifts once the wheel rests.
    const wheel = useRef<{ x: number; y: number; timer: number } | null>(null);
    useEffect(() => {
        const el = canvas.current;
        if (!el) return undefined;
        const end = () => {
            const w = wheel.current;
            wheel.current = null;
            if (w) send({ kind: 'touch', phase: 'up', x: w.x, y: w.y });
        };
        const onWheel = (e: WheelEvent) => {
            e.preventDefault();
            if (isDown.current) return;
            const r = el.getBoundingClientRect();
            const place = at(e);
            if (!wheel.current) {
                wheel.current = { ...place, timer: 0 };
                send({ kind: 'touch', phase: 'down', ...place });
            }
            const w = wheel.current;
            window.clearTimeout(w.timer);
            w.x -= e.deltaX / r.width;
            w.y -= e.deltaY / r.height;
            if (w.x < 0.02 || w.x > 0.98 || w.y < 0.06 || w.y > 0.94) {
                // Out of screen: the next turn of the wheel puts the finger back.
                w.x = Math.min(0.98, Math.max(0.02, w.x));
                w.y = Math.min(0.94, Math.max(0.06, w.y));
                send({ kind: 'touch', phase: 'move', x: w.x, y: w.y });
                end();
                return;
            }
            send({ kind: 'touch', phase: 'move', x: w.x, y: w.y });
            w.timer = window.setTimeout(end, 90);
        };
        el.addEventListener('wheel', onWheel, { passive: false });
        return () => {
            el.removeEventListener('wheel', onWheel);
            window.clearTimeout(wheel.current?.timer);
            end();
        };
    }, [send]);

    const held = useRef(new Set<string>());
    const release = () => {
        held.current.forEach((code) => send({ kind: 'key', down: false, code }));
        held.current.clear();
    };
    const onKey = (down: boolean) => (e: React.KeyboardEvent) => {
        const isCommand = e.metaKey || e.ctrlKey;
        if (isCommand && e.key.toLowerCase() === 'v') {
            e.preventDefault();
            e.stopPropagation();
            if (down) {
                release();
                send({ kind: 'paste' });
            }
            return;
        }
        // Everything else with ⌘ is the app's or the system's.
        if (e.metaKey || (isCommand && ['k', 'n', ',', 'q', 'w', 'm', 'h'].includes(e.key.toLowerCase())) || e.nativeEvent.isComposing) return;
        if (down) held.current.add(e.code);
        else if (!held.current.delete(e.code)) return;
        e.preventDefault();
        e.stopPropagation();
        send({ kind: 'key', down, code: e.code });
    };

    return (
        <div
            ref={screen}
            className={cx('phone', isOver && 'phone--over')}
            tabIndex={0}
            role="application"
            aria-label="The phone. Click, drag and type to use it."
            onKeyDown={onKey(true)}
            onKeyUp={onKey(false)}
            onBlur={release}
            onDragOver={(e) => { e.preventDefault(); setIsOver(true); }}
            onDragLeave={() => setIsOver(false)}
            onDrop={(e) => {
                e.preventDefault();
                setIsOver(false);
                if (e.dataTransfer.files[0]) onDropped(e.dataTransfer.files[0]);
            }}
        >
            {!hasFrame && <Loading label="Connecting to the phone" />}
            <canvas
                ref={canvas}
                hidden={!hasFrame}
                onPointerDown={(e) => {
                    if (e.button !== 0) return;
                    screen.current?.focus({ preventScroll: true });
                    e.currentTarget.setPointerCapture(e.pointerId);
                    isDown.current = true;
                    send({ kind: 'touch', phase: 'down', ...at(e) });
                }}
                onPointerMove={onMove}
                onPointerUp={lift}
                onPointerCancel={lift}
                onContextMenu={(e) => { e.preventDefault(); send({ kind: 'back' }); }}
            />
            {isOver && <p className="phone__drop">Drop to install</p>}
        </div>
    );
};

const Working: React.FC<{ title: string; note: string; part?: number; onCancel: () => void }> = ({ title, note, part, onCancel }) => (
    <div className="empty" role="status">
        <Mobile size={32} />
        <h3>{title}</h3>
        {part === undefined ? <Spinner size={20} /> : (
            <div className="phone__progress" role="progressbar" aria-label={title} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(part * 100)}>
                <i style={{ transform: `scaleX(${part})` }} />
            </div>
        )}
        <p>{note}</p>
        <Button look="line" onClick={onCancel}>Cancel</Button>
    </div>
);

const AndroidPanel: React.FC<{ android: AndroidStatus | null; onReload: () => void }> = ({ android, onReload }) => {
    const { fail, say } = useToasts();
    const [ask, setAsk] = useState<Ask | null>(null);
    const [installing, setInstalling] = useState('');
    const [isStopping, setIsStopping] = useState(false);
    if (!android) return <Loading label="Looking for Android" />;

    /** What went wrong stays in the panel; only what has no place there is a message. */
    const run = (what: Promise<void>) => {
        window.setTimeout(onReload, 50);
        void what.catch(() => undefined).finally(onReload);
    };
    const install = async (name: string, what: () => Promise<boolean | void>) => {
        setInstalling(name);
        try {
            if ((await what()) !== false) say('The app is installed');
        } catch (e) {
            fail(e);
        } finally {
            setInstalling('');
        }
    };
    const dropped = (file: File) => {
        const kind = file.name.split('.').pop()?.toLowerCase() ?? '';
        if (!APPS.includes(kind)) return fail('Drop an .apk, .apks or .xapk file.');
        void install(file.name, async () => api.androidInstallDropped(kind, await file.arrayBuffer()));
    };
    const stop = () => {
        setIsStopping(true);
        void api.androidStop().catch(fail).finally(() => { setIsStopping(false); onReload(); });
    };
    const askReset = () => setAsk({
        title: 'Reset the phone?',
        body: 'Apps, accounts and files in it are deleted, and it starts as new the next time. Findings and files in your workspace stay.',
        action: 'Reset',
        run: () => void api.androidReset().then(onReload, fail),
    });
    const askRemove = () => setAsk({
        title: 'Remove Android from this computer?',
        body: 'The phone and everything in it are deleted. To use it again, it has to be downloaded again.',
        action: 'Remove',
        run: () => void api.androidRemove().then(onReload, fail),
    });
    const confirm = <Confirm ask={ask} onClose={() => setAsk(null)} />;
    const error = android.error && <p className="noted noted--error" role="alert">{android.error}</p>;

    if (android.state === 'unsupported') {
        return <div className="empty"><Mobile size={32} /><h3>{android.why}</h3><p>{android.help}</p></div>;
    }
    if (android.state === 'missing') {
        return (
            <div className="empty">
                <Mobile size={32} />
                <h3>Test Android apps here</h3>
                <p>A rooted Android phone on this computer. Agents can install apps on it, use them and read their traffic, while you watch or take over.</p>
                <p className="faint">Everyone’s agents in your organization can use it while it is on, so keep personal accounts off it. It has no Google Play.</p>
                {error}
                <Button look="solid" onClick={() => run(api.androidGet())}>{android.error ? 'Try again' : 'Set up Android'}</Button>
                <p className="faint">Downloads {gigabytes(android.size)} and needs about 6 GB of space.</p>
            </div>
        );
    }
    if (android.state === 'getting') {
        const part = android.total ? android.done / android.total : 0;
        const note = android.total ? `${gigabytes(android.done)} of ${gigabytes(android.total)}` : 'Starting the download';
        return <Working title="Downloading Android" note={note} part={part} onCancel={() => void api.androidCancel()} />;
    }
    if (android.state === 'starting') {
        const note = android.seconds > 75 ? 'This takes longer than usual.' : android.isFirst ? 'The first start takes about a minute.' : 'This takes about half a minute.';
        return <Working title="Starting Android" note={note} onCancel={() => void api.androidCancel()} />;
    }
    if (android.state === 'off') {
        return (
            <>
                <div className="empty">
                    <Mobile size={32} />
                    <h3>Android is off</h3>
                    <p>Agents start it when they need it, or start it yourself. Apps and sign-ins in it are kept.</p>
                    {error}
                    <Button look="solid" onClick={() => run(api.androidStart())}>{android.error ? 'Try again' : 'Start Android'}</Button>
                    <div className="phone__also"><Button onClick={askReset}>Reset</Button><Button onClick={askRemove}>Remove</Button></div>
                </div>
                {confirm}
            </>
        );
    }
    const { agents } = android;
    return (
        <div className="android">
            <header>
                <IconButton label="Back" onClick={() => void api.androidInput({ kind: 'back' })}><ArrowLeft size={16} /></IconButton>
                <IconButton label="Home" onClick={() => void api.androidInput({ kind: 'home' })}><CircleOutline size={16} /></IconButton>
                <IconButton label="Recent apps" onClick={() => void api.androidInput({ kind: 'recents' })}><StopOutline size={16} /></IconButton>
                <span className="gap" />
                <Button disabled={!!installing} onClick={() => void install('app', api.androidInstall)}>{installing ? <Spinner /> : <DocumentAdd size={16} />}{installing ? 'Installing' : 'Install an app'}</Button>
                <Menu
                    label="More"
                    align="end"
                    trigger={<OverflowMenuVertical size={16} />}
                    note={`For your own tools: adb port ${android.port}`}
                    groups={[{ options: [{ value: 'reset', label: 'Reset the phone' }], onPick: askReset }]}
                />
                <IconButton label="Turn off" disabled={isStopping} onClick={stop}>{isStopping ? <Spinner /> : <Power size={16} />}</IconButton>
            </header>
            {agents.state === 'connecting' && <p className="android__note" role="status"><Spinner />Connecting it to your agents</p>}
            {agents.state === 'failed' && (
                <p className="android__note android__note--failed" role="alert">
                    <span>Agents can’t use it: {agents.why}</span>
                    <Button onClick={() => run(api.androidConnect())}><Renew size={16} />Try again</Button>
                </p>
            )}
            <Screen onDropped={dropped} />
            {confirm}
        </div>
    );
};

export default AndroidPanel;
