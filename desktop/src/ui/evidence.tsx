/** Evidence an agent cites: named where it is cited, shown whole on a click. */

import { ChevronLeft, ChevronRight, DocumentUnknown, Security } from '@carbon/icons-react';
import React, { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../api';
import { hostOf, kindOf, labelOf, toneOf, type Evidence } from '../model/evidence';
import { CodeBlock } from './code';
import { cx, Dialog, IconButton, Spinner } from './kit';
import Md from './markdown';

/** null: there is no such record. */
type Known = Map<string, Evidence | null>;

interface Store {
    known: Known;
    /** Ids that couldn't be asked for just now. */
    failed: Set<string>;
    want: (ref: string) => void;
    /** `among`: the others to step through. */
    open: (ref: string, among?: string[]) => void;
}

const Context = createContext<Store>({ known: new Map(), failed: new Set(), want: () => undefined, open: () => undefined });

/** Ids cited near each other are asked for together. */
const TOGETHER_MS = 60;
const MAX_AT_ONCE = 100;

export const EvidenceProvider: React.FC<{ workspaceId: string; children: React.ReactNode }> = ({ workspaceId, children }) => {
    const [known, setKnown] = useState<Known>(() => new Map());
    const [failed, setFailed] = useState<Set<string>>(() => new Set());
    const [shown, setShown] = useState<{ ref: string; among: string[] } | null>(null);
    const asked = useRef(new Set<string>());
    const queue = useRef<string[]>([]);
    const timer = useRef(0);
    useEffect(() => () => window.clearTimeout(timer.current), []);

    const want = useCallback((ref: string) => {
        if (asked.current.has(ref)) return;
        asked.current.add(ref);
        queue.current.push(ref);
        window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => {
            const refs = queue.current;
            queue.current = [];
            for (let i = 0; i < refs.length; i += MAX_AT_ONCE) {
                const some = refs.slice(i, i + MAX_AT_ONCE);
                api.evidence(workspaceId, some).then(
                    ({ evidence }) => {
                        setKnown((k) => new Map([...k, ...some.map((r) => [r, evidence[r] ?? null] as const)]));
                        setFailed((f) => (some.some((r) => f.has(r)) ? new Set([...f].filter((r) => !some.includes(r))) : f));
                    },
                    () => {
                        // Asked for again on a click, or by the next text that cites it.
                        some.forEach((r) => asked.current.delete(r));
                        setFailed((f) => new Set([...f, ...some]));
                    },
                );
            }
        }, TOGETHER_MS);
    }, [workspaceId]);
    const open = useCallback((ref: string, among?: string[]) => {
        want(ref);
        setShown({ ref, among: among ?? [ref] });
    }, [want]);
    const store = useMemo(() => ({ known, failed, want, open }), [known, failed, want, open]);
    return (
        <Context.Provider value={store}>
            {children}
            <Viewer shown={shown} onShow={(ref) => setShown((s) => s && { ...s, ref })} onClose={() => setShown(null)} />
        </Context.Provider>
    );
};

function useEvidence(ref: string): Evidence | null | undefined {
    const { known, want } = useContext(Context);
    useEffect(() => want(ref), [want, ref]);
    return known.get(ref);
}

const Status: React.FC<{ code: number | null }> = ({ code }) => (code ? <span className={`status status--${toneOf(code)}`}>{code}</span> : null);

/** In a text, where the id was. */
export const EvidenceRef: React.FC<{ id: string }> = ({ id }) => {
    const { open } = useContext(Context);
    const record = useEvidence(id);
    if (record === null) return <span className="cite cite--gone" title={`${id}: there is no record with this id`}>{id}</span>;
    return (
        <button type="button" className="cite" title={record ? `${kindOf(record)} ${id}. Click to see it.` : id} onClick={() => open(id)}>
            <span>{record ? labelOf(record) : id}</span>{record && <Status code={record.status_code} />}
        </button>
    );
};

const when = (stamp: string | null): string => {
    const at = stamp ? new Date(stamp) : null;
    return at && !Number.isNaN(at.getTime()) ? at.toLocaleString(undefined, { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', second: '2-digit' }) : '';
};

const Row: React.FC<{ id: string; among: string[] }> = ({ id, among }) => {
    const { open, failed } = useContext(Context);
    const record = useEvidence(id);
    if (record === null || (!record && failed.has(id))) {
        return <li className="evidence__gone"><DocumentUnknown size={16} /><span>{id}</span><small>{record === null ? 'No record with this id' : 'Couldn’t be loaded'}</small></li>;
    }
    return (
        <li>
            <button type="button" className="row" disabled={!record} onClick={() => open(id, among)}>
                <span className="row__title" title={record?.url ?? record?.title ?? id}>{record ? labelOf(record) : id}</span>
                {record ? <><Status code={record.status_code} /><span className="row__meta">{record.kind === 'http_history' ? when(record.timestamp) : kindOf(record)}</span></> : <Spinner />}
                <ChevronRight size={16} />
            </button>
        </li>
    );
};

/** Everything a text rests on, in the order it is cited. */
export const EvidenceList: React.FC<{ refs: string[] }> = ({ refs }) => (
    <ul className="evidence">{refs.map((r) => <Row key={r} id={r} among={refs} />)}</ul>
);

const Viewer: React.FC<{ shown: { ref: string; among: string[] } | null; onShow: (ref: string) => void; onClose: () => void }> = ({ shown, onShow, onClose }) => {
    const { known, failed } = useContext(Context);
    // Its words stay while it fades.
    const last = useRef(shown);
    if (shown) last.current = shown;
    const { ref, among } = shown ?? last.current ?? { ref: '', among: [] };
    const record = known.get(ref);
    const at = among.indexOf(ref);
    const about = record ? [kindOf(record), hostOf(record.url), record.response_time_ms !== null && `${record.response_time_ms} ms`, when(record.timestamp), ref].filter(Boolean).join(' · ') : ref;
    return (
        <Dialog open={!!shown} title="Evidence" hideTitle className="dialog--evidence" onClose={onClose}>
            <header>
                <Security size={20} />
                <div>
                    <h2 className={cx(!!record?.method && 'mono')}>{record ? labelOf(record) : 'Evidence'}{record && <Status code={record.status_code} />}</h2>
                    <p>{about}</p>
                </div>
                {among.length > 1 && (
                    <nav>
                        <IconButton label="Previous" disabled={at <= 0} onClick={() => onShow(among[at - 1])}><ChevronLeft size={16} /></IconButton>
                        <span>{at + 1} of {among.length}</span>
                        <IconButton label="Next" disabled={at >= among.length - 1} onClick={() => onShow(among[at + 1])}><ChevronRight size={16} /></IconButton>
                    </nav>
                )}
            </header>
            <div className="evidence__body" key={ref}>
                {record === undefined && (failed.has(ref) ? <p className="noted noted--error">It couldn’t be loaded. Close this and click it again.</p> : <p className="loading"><Spinner />Loading</p>)}
                {record === null && <p className="noted">There is no record with this id. The agent may have mistyped it.</p>}
                {record && (record.rendered_request ? (
                    <>
                        <h3>Request</h3>
                        <CodeBlock code={record.rendered_request} language="http" />
                        <h3>Response</h3>
                        {record.rendered_response ? <CodeBlock code={record.rendered_response} language="http" /> : <p className="faint">None was recorded.</p>}
                    </>
                ) : record.detail ? <Md text={record.detail} /> : <p className="faint">Nothing more was recorded.</p>)}
            </div>
        </Dialog>
    );
};
