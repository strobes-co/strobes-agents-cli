/** What the library's pages share: loading, a list beside what is picked, saving a file. */

import { Add, Search } from '@carbon/icons-react';
import { AnimatePresence, motion } from 'motion/react';
import React, { useCallback, useEffect, useRef, useState } from 'react';
import { api, errorText } from '../../api';
import { Button, IconButton } from '../kit';
import { move, page } from '../motion';
import { useToasts } from '../toasts';
import { Loading } from '../turns';

export interface Loaded<T> {
    data: T | null;
    error: string;
    reload: () => void;
    set: (data: T) => void;
}

/** `ask` must keep its identity: it is asked again when that changes. */
export function useLoad<T>(ask: () => Promise<T>): Loaded<T> {
    const [data, setData] = useState<T | null>(null);
    const [error, setError] = useState('');
    const latest = useRef(0);
    const load = useCallback(() => {
        latest.current += 1;
        const mine = latest.current;
        ask().then(
            (d) => {
                if (mine !== latest.current) return;
                setError('');
                setData(d);
            },
            (e) => mine === latest.current && setError(errorText(e)),
        );
    }, [ask]);
    useEffect(() => {
        setData(null);
        setError('');
        load();
        return () => {
            latest.current += 1;
        };
    }, [load]);
    return { data, error, reload: load, set: setData };
}

export const Empty: React.FC<{ icon: React.ReactNode; title?: string; children: React.ReactNode }> = ({ icon, title, children }) => (
    <div className="empty">{icon}{title && <h3>{title}</h3>}{typeof children === 'string' ? <p>{children}</p> : children}</div>
);

/** Loading, or why not, until there is something to show. */
export const Waiting: React.FC<{ of: Pick<Loaded<unknown>, 'error' | 'reload'>; label: string }> = ({ of, label }) =>
    of.error ? (
        <div className="empty"><p className="noted noted--error" role="alert">{of.error}</p><Button look="line" onClick={of.reload}>Try again</Button></div>
    ) : <Loading label={label} />;

/** A list, and the picked one beside it. */
export const Split: React.FC<{
    search?: string;
    query?: string;
    onQuery?: (q: string) => void;
    /** Beside the search: makes a new one. */
    add?: { label: string; onClick: () => void };
    head?: React.ReactNode;
    list: React.ReactNode;
    isEmpty: boolean;
    shownKey: string;
    children: React.ReactNode;
}> = ({ search, query, onQuery, add, head, list, isEmpty, shownKey, children }) => (
    <div className="findings">
        <div className="findings__list">
            {search && (
                <div className="finder">
                    <label className="search"><Search size={16} /><input placeholder={search} value={query} onChange={(e) => onQuery?.(e.target.value)} /></label>
                    {add && <IconButton label={add.label} side="bottom" onClick={add.onClick}><Add size={20} /></IconButton>}
                </div>
            )}
            {head && <div className="finder__which">{head}</div>}
            <div className="scroll">{list}{isEmpty && <p className="note">Nothing matches.</p>}</div>
        </div>
        <AnimatePresence mode="wait" initial={false}>
            {children && <motion.article className="findings__one" key={shownKey} variants={page} initial="hidden" animate="shown" exit="gone">{children}</motion.article>}
        </AnimatePresence>
    </div>
);

/** Name first, actions beside it, facts below. */
export const Title: React.FC<{ name: string; about?: React.ReactNode; facts?: React.ReactNode[]; children?: React.ReactNode }> = ({ name, about, facts, children }) => (
    <header className="title">
        <div className="title__row"><h2>{name}</h2>{children && <div className="title__act">{children}</div>}</div>
        {about && <p>{about}</p>}
        {facts && facts.some(Boolean) && <div className="title__facts">{facts.filter(Boolean).map((f, i) => <span key={i}>{f}</span>)}</div>}
    </header>
);

export const Item: React.FC<{ group: string; isOpen: boolean; icon?: React.ReactNode; title: string; meta?: React.ReactNode; onClick: () => void }> = ({ group, isOpen, icon, title, meta, onClick }) => (
    <button type="button" className="row" aria-current={isOpen || undefined} onClick={onClick}>
        {isOpen && <motion.i className="row__mark" layoutId={group} transition={move} />}
        {icon}
        <span className="row__title" title={title}>{title}</span>
        {meta !== undefined && meta !== null && meta !== false && <span className="row__meta">{meta}</span>}
    </button>
);

/** Saves to Downloads and shows it there. */
export function useSave(): { saving: string; save: (key: string, what: () => Promise<string>) => void } {
    const { fail } = useToasts();
    const [saving, setSaving] = useState('');
    const save = (key: string, what: () => Promise<string>) => {
        setSaving(key);
        void what().then((path) => api.showDownload(path)).catch(fail).finally(() => setSaving(''));
    };
    return { saving, save };
}

export const day = (iso: string | null | undefined): string =>
    iso ? new Date(iso).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' }) : '';

export const bytes = (n: number) => (n < 1024 ? `${n} B` : n < 1024 ** 2 ? `${Math.round(n / 1024)} KB` : `${(n / 1024 ** 2).toFixed(1)} MB`);

export const Field: React.FC<{ label: string; note?: string; children: React.ReactNode }> = ({ label, note, children }) => (
    <label className="field"><span>{label}</span>{children}{note && <small className="faint">{note}</small>}</label>
);

/** Several, separated by commas: as they are typed, until something else changes them. */
export const Several: React.FC<{ value: string[]; disabled?: boolean; onChange: (value: string[]) => void }> = ({ value, disabled, onChange }) => {
    const split = (t: string) => t.split(',').map((v) => v.trim()).filter(Boolean);
    const [text, setText] = useState(value.join(', '));
    const shown = split(text).join() === value.join() ? text : value.join(', ');
    return <input disabled={disabled} value={shown} onChange={(e) => { setText(e.target.value); onChange(split(e.target.value)); }} />;
};
