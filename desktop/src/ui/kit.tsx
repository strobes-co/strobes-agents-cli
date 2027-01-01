/** The app's own small controls: buttons, tooltips, menus, dialogs, icons of state. */

import { Checkmark, CheckmarkOutline, ChevronDown, ChevronLeft, ChevronRight, CircleDash, ErrorFilled, StopOutline, WarningAltFilled } from '@carbon/icons-react';
import { AnimatePresence, motion } from 'motion/react';
import React, { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import Boundary from './boundary';
import { STATE_LABEL, type TaskState } from '../model/tasks';
import { fade, fold, move, pop } from './motion';

type Side = 'top' | 'bottom' | 'left' | 'right';

export const cx = (...names: (string | false | null | undefined)[]) => names.filter(Boolean).join(' ');

// ---- Tooltip ----

/** Once one has shown, the next ones show at once: the person is looking around. */
let lastTip = 0;
const TIP_DELAY = 550;

export const Tip: React.FC<{ label: string; side?: Side; keys?: string; children: React.ReactElement<object> }> = ({
    label, side = 'bottom', keys, children,
}) => {
    const [at, setAt] = useState<DOMRect | null>(null);
    const timer = useRef(0);
    const host = useRef<HTMLSpanElement>(null);
    const hide = useCallback(() => {
        window.clearTimeout(timer.current);
        setAt((a) => {
            if (a) lastTip = Date.now();
            return null;
        });
    }, []);
    const show = () => {
        window.clearTimeout(timer.current);
        const wait = Date.now() - lastTip < 400 ? 0 : TIP_DELAY;
        timer.current = window.setTimeout(() => {
            const el = host.current?.firstElementChild;
            if (el) setAt(el.getBoundingClientRect());
        }, wait);
    };
    useEffect(() => () => window.clearTimeout(timer.current), []);
    const style = at && {
        top: { left: at.left + at.width / 2, top: at.top - 8 },
        bottom: { left: at.left + at.width / 2, top: at.bottom + 8 },
        left: { left: at.left - 8, top: at.top + at.height / 2 },
        right: { left: at.right + 8, top: at.top + at.height / 2 },
    }[side];
    return (
        <span className="tip-host" ref={host} onPointerEnter={show} onPointerLeave={hide} onPointerDown={hide}>
            {children}
            {createPortal(
                <AnimatePresence>
                    {style && (
                        <div className={`tip tip--${side}`} style={style} key="tip">
                            <motion.span initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }} transition={{ duration: 0.12 }}>
                                {label}
                                {keys && <kbd>{keys}</kbd>}
                            </motion.span>
                        </div>
                    )}
                </AnimatePresence>,
                document.body,
            )}
        </span>
    );
};

// ---- Buttons ----

type ButtonProps = React.ButtonHTMLAttributes<HTMLButtonElement> & { look?: 'plain' | 'solid' | 'line' | 'danger' };

export const Button: React.FC<ButtonProps> = ({ look = 'plain', className, ...rest }) => (
    <button type="button" className={cx('btn', `btn--${look}`, className)} {...rest} />
);

export const IconButton: React.FC<
    React.ButtonHTMLAttributes<HTMLButtonElement> & { label: string; side?: Side; keys?: string }
> = ({ label, side, keys, className, ...rest }) => (
    <Tip label={label} side={side} keys={keys}>
        <button type="button" aria-label={label} className={cx('icon-btn', className)} {...rest} />
    </Tip>
);

// ---- State ----

export const Spinner: React.FC<{ size?: number }> = ({ size = 14 }) => (
    <svg className="spinner" width={size} height={size} viewBox="0 0 16 16" role="img" aria-label="Running">
        <circle cx="8" cy="8" r="6.25" />
        <circle cx="8" cy="8" r="6.25" pathLength="100" />
    </svg>
);

/** Carbon's status icons: shape and colour together, never colour alone. */
const STATE_ICON = { waiting: WarningAltFilled, queued: CircleDash, idle: CircleDash, done: CheckmarkOutline, failed: ErrorFilled, stopped: StopOutline };
export const StateIcon: React.FC<{ state: Exclude<TaskState, 'running'> }> = ({ state }) => {
    const Icon = STATE_ICON[state];
    return <Icon size={16} className={`state__${state}`} />;
};

/** One mark that turns into the next as a task moves on. */
export const StateMark: React.FC<{ state: TaskState }> = ({ state }) => (
    <span className="state" title={STATE_LABEL[state]}>
        <AnimatePresence mode="popLayout" initial={false}>
            <motion.span
                key={state}
                initial={{ opacity: 0 }}
                animate={{ opacity: 1 }}
                exit={{ opacity: 0 }}
                transition={pop}
            >
                {state === 'running' ? <Spinner size={16} /> : <StateIcon state={state} />}
            </motion.span>
        </AnimatePresence>
    </span>
);

export const Severity: React.FC<{ label: string }> = ({ label }) => <i className={`severity severity--${label.toLowerCase()}`} />;

/** A number that rolls to its next value. */
export const Count: React.FC<{ value: number | string }> = ({ value }) => (
    <span className="count">
        <AnimatePresence mode="popLayout" initial={false}>
            <motion.span key={value} initial={{ y: 8, opacity: 0 }} animate={{ y: 0, opacity: 1 }} exit={{ y: -8, opacity: 0 }} transition={pop}>
                {value}
            </motion.span>
        </AnimatePresence>
    </span>
);

/** Opens to its content's own height. */
export const Fold: React.FC<{ open: boolean; children: React.ReactNode }> = ({ open, children }) => (
    <AnimatePresence initial={false}>
        {open && (
            <motion.div
                className="fold"
                initial={{ height: 0, opacity: 0 }}
                animate={{ height: 'auto', opacity: 1 }}
                exit={{ height: 0, opacity: 0 }}
                transition={fold}
            >
                {children}
            </motion.div>
        )}
    </AnimatePresence>
);

// ---- Menu ----

export interface Option<T> {
    value: T;
    label: string;
    hint?: string;
    icon?: React.ReactNode;
    /** Shown with its hint, but can't be picked. */
    isOff?: boolean;
}

export interface OptionGroup<T> {
    label?: string;
    value?: T;
    options: Option<T>[];
    onPick: (value: T) => void;
}

interface MenuProps {
    label: string;
    trigger: React.ReactNode;
    // Each group picks its own kind of thing.
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    groups: OptionGroup<any>[];
    align?: 'start' | 'end';
    className?: string;
    disabled?: boolean;
    /** Shows a search field over long lists. */
    search?: string;
    /** A second, short choice under the list; picking in it keeps the menu open. */
    /** Something to know before picking. */
    note?: string;
    footer?: { label: string; value: string; options: { value: string; label: string }[]; onPick: (value: string) => void };
}

export const Menu: React.FC<MenuProps> = ({ label, trigger, groups, align = 'start', className, disabled, search, note, footer }) => {
    const [at, setAt] = useState<{ x: number; y: number; up: boolean; width: number } | null>(null);
    const [query, setQuery] = useState('');
    const button = useRef<HTMLButtonElement>(null);
    const list = useRef<HTMLDivElement>(null);
    const id = useId();
    const open = () => {
        const r = button.current!.getBoundingClientRect();
        const up = r.top > window.innerHeight / 2;
        setQuery('');
        setAt({ x: align === 'end' ? window.innerWidth - r.right : r.left, y: up ? window.innerHeight - r.top : r.bottom, up, width: r.width });
    };
    const close = (refocus = true) => {
        setAt(null);
        if (refocus) button.current?.focus({ preventScroll: true });
    };
    const isOpen = at !== null;
    useLayoutEffect(() => {
        if (!isOpen) return;
        const first = list.current?.querySelector<HTMLElement>('input, [aria-checked="true"], [role="menuitemradio"]');
        first?.focus({ preventScroll: true });
        list.current?.querySelector('[aria-checked="true"]')?.scrollIntoView({ block: 'nearest' });
    }, [isOpen]);

    const onKeyDown = (e: React.KeyboardEvent) => {
        const below = list.current?.querySelector<HTMLElement>('.menu__footer');
        const isBelow = !!below?.contains(document.activeElement);
        if (e.key === 'Tab' && below) {
            e.preventDefault();
            e.stopPropagation();
            const to = isBelow ? list.current?.querySelector<HTMLElement>('[role="menuitemradio"][aria-checked="true"], [role="menuitemradio"]') : below.querySelector<HTMLElement>('[aria-checked="true"], button');
            return to?.focus();
        }
        if (isBelow && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
            e.preventDefault();
            const all = [...below!.querySelectorAll<HTMLElement>('button')];
            return all[(all.indexOf(document.activeElement as HTMLElement) + (e.key === 'ArrowRight' ? 1 : -1) + all.length) % all.length]?.focus();
        }
        if (e.key === 'Escape' || e.key === 'Tab') {
            e.preventDefault();
            e.stopPropagation();
            close();
        }
        if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
        e.preventDefault();
        const items = [...(list.current?.querySelectorAll<HTMLElement>('[role="menuitemradio"]:not(:disabled)') ?? [])];
        const now = items.indexOf(document.activeElement as HTMLElement);
        items[(now + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length]?.focus();
    };
    const needle = query.trim().toLowerCase();
    return (
        <>
            <button ref={button} type="button" className={cx('menu-btn', className)} aria-label={label} aria-haspopup="menu" aria-expanded={isOpen} aria-controls={id} disabled={disabled} onClick={() => (isOpen ? close() : open())} onKeyDown={(e) => { if (!isOpen && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) { e.preventDefault(); open(); } }}>
                {trigger}
            </button>
            {createPortal(
                <AnimatePresence>
                    {at && (
                        <div className="menu-layer" key="menu" onPointerDown={(e) => e.target === e.currentTarget && close(false)}>
                            <motion.div
                                ref={list}
                                className="menu"
                                style={{
                                    [align === 'end' ? 'right' : 'left']: at.x,
                                    [at.up ? 'bottom' : 'top']: at.y,
                                    minWidth: Math.max(200, at.width),
                                    maxWidth: Math.max(400, at.width),
                                    transformOrigin: `${align === 'end' ? 'right' : 'left'} ${at.up ? 'bottom' : 'top'}`,
                                }}
                                initial={{ opacity: 0, y: at.up ? 4 : -4 }}
                                animate={{ opacity: 1, y: 0 }}
                                exit={{ opacity: 0, transition: { duration: 0.07 } }}
                                transition={pop}
                                onKeyDown={onKeyDown}
                            >
                                {search && (
                                    <input className="menu__search" placeholder={search} aria-label={search} value={query} onChange={(e) => setQuery(e.target.value)} />
                                )}
                                <div className="menu__scroll" id={id} role="menu" aria-label={label}>
                                    {groups.map((g, i) => {
                                        const options = g.options.filter((o) => !needle || o.label.toLowerCase().includes(needle));
                                        return options.length > 0 && (
                                            <div key={g.label ?? i} role="group" aria-label={g.label}>
                                                {g.label && <p>{g.label}</p>}
                                                {options.map((o) => (
                                                    <button
                                                        key={String(o.value)}
                                                        type="button"
                                                        role="menuitemradio"
                                                        aria-checked={o.value === g.value}
                                                        disabled={o.isOff}
                                                        onPointerMove={(e) => !search && e.currentTarget.focus({ preventScroll: true })}
                                                        onClick={() => {
                                                            close();
                                                            g.onPick(o.value);
                                                        }}
                                                    >
                                                        {o.icon}
                                                        <span>{o.label}{o.hint && <small>{o.hint}</small>}</span>
                                                        {o.value === g.value && <Checkmark size={16} />}
                                                    </button>
                                                ))}
                                            </div>
                                        );
                                    })}
                                </div>
                                {note && <p className="menu__note">{note}</p>}
                                {footer && (
                                    <div className="menu__footer">
                                        <p>{footer.label}</p>
                                        <Segments label={footer.label} value={footer.value} options={footer.options} onChange={footer.onPick} />
                                    </div>
                                )}
                            </motion.div>
                        </div>
                    )}
                </AnimatePresence>,
                document.body,
            )}
        </>
    );
};

// ---- Select ----

/** Longer than this, it can be searched. */
const SEARCHED_FROM = 10;

/** One of a list, in a form. Groups have a line between them, and may have a name. */
export const Select = <T extends string | number>({ label, value, groups, disabled, onChange }: {
    label: string;
    value: T;
    groups: { label?: string; options: Option<T>[] }[];
    disabled?: boolean;
    onChange: (value: T) => void;
}) => {
    const all = groups.flatMap((g) => g.options);
    const now = all.find((o) => o.value === value);
    return (
        <Menu
            label={label}
            className="menu-btn--field"
            disabled={disabled}
            search={all.length > SEARCHED_FROM ? 'Search' : undefined}
            trigger={<><span>{now?.label ?? 'Choose one'}</span><ChevronDown size={16} /></>}
            groups={groups.map((g) => ({ ...g, value, onPick: onChange }))}
        />
    );
};

// ---- Right-click menu ----

export interface Action {
    label: string;
    run: () => void;
}

/** What can be done with a thing, where it was right-clicked. A line between the groups. */
export const ContextMenu: React.FC<{ at: { x: number; y: number } | null; label: string; groups: Action[][]; onClose: () => void }> = ({ at, label, groups, onClose }) => {
    const list = useRef<HTMLDivElement>(null);
    const back = useRef<Element | null>(null);
    const [place, setPlace] = useState({ left: 0, top: 0 });
    useLayoutEffect(() => {
        const el = list.current;
        if (!at || !el) return;
        back.current = document.activeElement;
        // Never past an edge of the window.
        setPlace({ left: Math.max(8, Math.min(at.x, window.innerWidth - el.offsetWidth - 8)), top: Math.max(8, Math.min(at.y, window.innerHeight - el.offsetHeight - 8)) });
        el.focus({ preventScroll: true });
    }, [at]);
    const close = () => {
        onClose();
        if (back.current instanceof HTMLElement) back.current.focus({ preventScroll: true });
    };
    const onKeyDown = (e: React.KeyboardEvent) => {
        if (e.key === 'Escape' || e.key === 'Tab') {
            e.preventDefault();
            e.stopPropagation();
            close();
        }
        if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
        e.preventDefault();
        const items = [...(list.current?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? [])];
        const now = items.indexOf(document.activeElement as HTMLElement);
        items[e.key === 'ArrowDown' ? (now + 1) % items.length : (Math.max(now, 0) - 1 + items.length) % items.length]?.focus();
    };
    return at && createPortal(
        <div className="menu-layer" onPointerDown={(e) => e.target === e.currentTarget && onClose()} onContextMenu={(e) => { e.preventDefault(); if (e.target === e.currentTarget) onClose(); }}>
            <div ref={list} className="menu menu--context" role="menu" aria-label={label} tabIndex={-1} style={place} onKeyDown={onKeyDown}>
                {groups.map((g, i) => (
                    <div key={i} role="group">
                        {g.map((a) => <button key={a.label} type="button" role="menuitem" onClick={() => { close(); a.run(); }}>{a.label}</button>)}
                    </div>
                ))}
            </div>
        </div>,
        document.body,
    );
};

// ---- Dialog ----

export const Dialog: React.FC<{
    open: boolean;
    title: string;
    hideTitle?: boolean;
    className?: string;
    onClose: () => void;
    children: React.ReactNode;
}> = ({ open, title, hideTitle, className, onClose, children }) => {
    const box = useRef<HTMLDivElement>(null);
    const back = useRef<Element | null>(null);
    const closeRef = useRef(onClose);
    closeRef.current = onClose;
    useEffect(() => {
        if (!open) return undefined;
        back.current = document.activeElement;
        const el = box.current;
        (el?.querySelector<HTMLElement>('[autofocus], input, textarea') ?? el)?.focus();
        const onKey = (e: KeyboardEvent) => {
            // One over it has the keys.
            if ([...document.querySelectorAll('[role="dialog"]')].at(-1) !== el) return;
            if (e.key === 'Escape') {
                e.stopPropagation();
                closeRef.current();
            }
            if (e.key !== 'Tab' || !el) return;
            // Focus stays inside while it is open.
            const all = [...el.querySelectorAll<HTMLElement>('button, input, textarea, select, a[href], [tabindex]')]
                .filter((x) => x.tabIndex >= 0 && !(x as HTMLButtonElement).disabled && x.getClientRects().length > 0);
            const now = document.activeElement;
            const [first, last] = [all[0], all[all.length - 1]];
            // On its text, or nowhere, counts as before the first.
            const isLoose = !now || !all.includes(now as HTMLElement);
            if (e.shiftKey ? now === first || isLoose : now === last || isLoose) {
                e.preventDefault();
                (e.shiftKey ? last : first)?.focus();
            }
        };
        document.addEventListener('keydown', onKey);
        return () => {
            document.removeEventListener('keydown', onKey);
            if (back.current instanceof HTMLElement) back.current.focus({ preventScroll: true });
        };
    }, [open]);
    return createPortal(
        <AnimatePresence>
            {open && (
                <motion.div
                    className="scrim"
                    initial={{ opacity: 0 }}
                    animate={{ opacity: 1 }}
                    exit={{ opacity: 0 }}
                    transition={fade}
                    onPointerDown={(e) => e.target === e.currentTarget && onClose()}
                >
                    <motion.div
                        ref={box}
                        role="dialog"
                        aria-modal
                        aria-label={title}
                        tabIndex={-1}
                        className={cx('dialog', className)}
                        initial={{ opacity: 0, y: -24 }}
                        animate={{ opacity: 1, y: 0 }}
                        exit={{ opacity: 0, y: -12, transition: { duration: 0.11 } }}
                        transition={move}
                    >
                        {!hideTitle && <h2>{title}</h2>}
                        {/* What goes wrong in it leaves the window behind it alone. */}
                        <Boundary of={title}>{children}</Boundary>
                    </motion.div>
                </motion.div>
            )}
        </AnimatePresence>,
        document.body,
    );
};

export interface Ask {
    title: string;
    body: string;
    action: string;
    /** Adds something; nothing is lost. */
    isSafe?: boolean;
    run: () => void;
}

/** "Are you sure", for what can't be taken back. */
export const Confirm: React.FC<{ ask: Ask | null; onClose: () => void }> = ({ ask, onClose }) => {
    // Its words stay while it fades.
    const last = useRef(ask);
    if (ask) last.current = ask;
    const shown = last.current;
    return (
        <Dialog open={!!ask} title={shown?.title ?? ''} onClose={onClose}>
            <p>{shown?.body}</p>
            <div className="dialog__actions">
                <Button look="line" onClick={onClose}>Cancel</Button>
                <Button look={shown?.isSafe ? 'solid' : 'danger'} onClick={() => { shown?.run(); onClose(); }}>{shown?.action}</Button>
            </div>
        </Dialog>
    );
};

export const Switch: React.FC<{ on: boolean; label: string; disabled?: boolean; onChange: (on: boolean) => void }> = ({ on, label, disabled, onChange }) => (
    <button type="button" role="switch" aria-checked={on} aria-label={label} className="switch" disabled={disabled} onClick={() => onChange(!on)}>
        <motion.i layout transition={pop} />
    </button>
);

/** A choice of few, with the mark gliding between them. */
export const Segments = <T extends string>({ label, value, options, onChange }: {
    label: string;
    value: T;
    options: { value: T; label: string }[];
    onChange: (value: T) => void;
}) => {
    const id = useId();
    return (
        <div className="segments" role="radiogroup" aria-label={label}>
            {options.map((o) => (
                <button key={o.value} type="button" role="radio" aria-checked={o.value === value} onClick={() => onChange(o.value)}>
                    {o.value === value && <motion.i layoutId={id} transition={move} />}
                    <span>{o.label}</span>
                </button>
            ))}
        </div>
    );
};

// ---- Pages of a list ----

const PAGE = 50;

export interface Paged<T> {
    rows: T[];
    pager: React.ReactNode;
}

/** One page of `all` at a time. Goes to the page of what is picked, wherever that
 *  was done; `picked` is its id, as rows are new objects each time they are read. */
export function usePages<T>(all: T[], idOf: (row: T) => unknown, picked: unknown, resetOn: unknown): Paged<T> {
    const [at, setAt] = useState(0);
    const last = Math.max(0, Math.ceil(all.length / PAGE) - 1);
    const page = Math.min(at, last);
    const known = useRef<{ picked: unknown; on: unknown }>({ picked: null, on: resetOn });
    const place = picked === null || picked === undefined ? -1 : all.findIndex((r) => idOf(r) === picked);
    useEffect(() => {
        const was = known.current;
        // Not there yet: looked for again once the list has it.
        known.current = { picked: place >= 0 ? picked : was.picked, on: resetOn };
        if (was.on !== resetOn) setAt(0);
        else if (was.picked !== picked && place >= 0) setAt(Math.floor(place / PAGE));
    }, [picked, place, resetOn]);
    const from = page * PAGE;
    const list = useRef<HTMLElement>(null);
    const go = (to: number) => {
        setAt(to);
        list.current?.parentElement?.querySelector('.scroll')?.scrollTo({ top: 0 });
    };
    return {
        rows: all.slice(from, from + PAGE),
        pager: all.length > PAGE && (
            <nav ref={list} className="pager" aria-label="Pages">
                <span>{(from + 1).toLocaleString()}–{Math.min(all.length, from + PAGE).toLocaleString()} of {all.length.toLocaleString()}</span>
                <IconButton label="Previous page" side="top" disabled={page === 0} onClick={() => go(page - 1)}><ChevronLeft size={16} /></IconButton>
                <IconButton label="Next page" side="top" disabled={page === last} onClick={() => go(page + 1)}><ChevronRight size={16} /></IconButton>
            </nav>
        ),
    };
}
