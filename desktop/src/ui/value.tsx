/** Draws any piece of data a tool took or gave: text, tables, lists, fields. */

import React from 'react';
import { isMarkdown, parseJson, stripAnsi } from '../model/tools';
import { Clamp, CodeBlock } from './code';
import { Severity } from './kit';
import Md from './markdown';

type Row = Record<string, unknown>;

const SEVERITY = /^(critical|high|medium|low|info)$/i;
const MAX_ROWS = 60;
const MAX_COLUMNS = 8;

const isRow = (v: unknown): v is Row => !!v && typeof v === 'object' && !Array.isArray(v);
const isPlain = (v: unknown) => v === null || typeof v !== 'object';
const isEmpty = (v: unknown) => v === null || v === undefined || v === '' || (Array.isArray(v) && v.length === 0) || (isRow(v) && Object.keys(v).length === 0);

export const words = (key: string): string => {
    const s = key.replace(/__/g, ' ').replace(/([a-z])([A-Z])/g, '$1 $2').replace(/_/g, ' ').trim().toLowerCase();
    return s.replace(/\b(id|url|cvss|cwe|api|http|cve|ip|dns)\b/g, (w) => w.toUpperCase()).replace(/^./, (c) => c.toUpperCase());
};

const Cell: React.FC<{ value: unknown }> = ({ value }) => {
    if (isEmpty(value)) return <span className="faint">–</span>;
    if (typeof value === 'boolean') return <>{value ? 'Yes' : 'No'}</>;
    if (typeof value === 'number') return <span className="num">{value}</span>;
    if (typeof value === 'string') return SEVERITY.test(value) ? <span className="sev"><Severity label={value} />{words(value)}</span> : <>{value}</>;
    if (Array.isArray(value) && value.every(isPlain)) return <>{value.join(', ')}</>;
    return <code>{JSON.stringify(value)}</code>;
};

export const DataTable: React.FC<{ columns: string[]; rows: unknown[][]; total?: number }> = ({ columns, rows, total = rows.length }) => (
    <div className="data">
        <Clamp>
            <div className="data__scroll">
                <table>
                    {columns.length > 0 && <thead><tr>{columns.map((c, i) => <th key={i}>{c}</th>)}</tr></thead>}
                    <tbody>{rows.slice(0, MAX_ROWS).map((r, i) => <tr key={i}>{r.map((c, j) => <td key={j}><Cell value={c} /></td>)}</tr>)}</tbody>
                </table>
            </div>
        </Clamp>
        {total > Math.min(rows.length, MAX_ROWS) && <p className="faint">{Math.min(rows.length, MAX_ROWS)} of {total}</p>}
    </div>
);

/** Rows of the same kind, with the columns that say something first. */
const FIRST = ['title', 'name', 'method', 'path', 'severity', 'severity_label', 'status', 'state'];
export const RowsTable: React.FC<{ rows: Row[]; total?: number }> = ({ rows, total }) => {
    const keys = [...new Set(rows.slice(0, 30).flatMap((r) => Object.keys(r)))].filter((k) => rows.some((r) => !isEmpty(r[k]) && (isPlain(r[k]) || Array.isArray(r[k]))));
    const rank = (k: string) => (FIRST.includes(k) ? FIRST.indexOf(k) : FIRST.length);
    const columns = keys.sort((a, b) => rank(a) - rank(b)).slice(0, MAX_COLUMNS);
    return <DataTable columns={columns.map(words)} rows={rows.map((r) => columns.map((c) => r[c]))} total={total} />;
};

/** What a command or a tool printed. */
export const Text: React.FC<{ text: string; isDocument?: boolean; isError?: boolean }> = ({ text, isDocument, isError }) => {
    const clean = stripAnsi(text).trim();
    if (!clean) return null;
    const data = parseJson(clean);
    if (data !== undefined) return <CodeBlock code={JSON.stringify(data, null, 2)} language="json" isQuiet />;
    if (isDocument || isMarkdown(clean)) return <div className="doc"><Clamp><Md text={clean} /></Clamp></div>;
    return <CodeBlock code={clean} isQuiet isError={isError} />;
};

/** Notes to the agent about using a tool: nothing for a person. */
const NOISE = new Set(['how_to_use', 'instructions', 'edit_hint', 'scope_note', '_safety_note', '_display_type', 'success', 'environment', 'script_id', 'next', 'response_format', 'ui_id', 'download_url', 'shell']);

export const Value: React.FC<{ value: unknown; depth?: number }> = ({ value, depth = 0 }) => {
    if (isEmpty(value)) return null;
    if (typeof value === 'string') return <Text text={value} isDocument={depth === 0 && value.length > 120} />;
    if (isPlain(value)) return <p><Cell value={value} /></p>;
    if (Array.isArray(value)) {
        if (value.every(isRow)) return <RowsTable rows={value} />;
        if (value.every(isPlain)) return <ul className="plain">{value.map((v, i) => <li key={i}><Cell value={v} /></li>)}</ul>;
        return <CodeBlock code={JSON.stringify(value, null, 2)} language="json" isQuiet />;
    }
    const entries = Object.entries(value as Row).filter(([k, v]) => !NOISE.has(k) && !isEmpty(v));
    if (depth > 1) return <CodeBlock code={JSON.stringify(value, null, 2)} language="json" isQuiet />;
    const isShort = (v: unknown) => (isPlain(v) && String(v).length <= 120 && !String(v).includes('\n')) || (Array.isArray(v) && v.every(isPlain) && v.join(', ').length <= 120);
    const short = entries.filter(([, v]) => isShort(v));
    const long = entries.filter(([, v]) => !isShort(v));
    return (
        <>
            {short.length > 0 && <dl className="fields">{short.map(([k, v]) => <div key={k}><dt>{words(k)}</dt><dd><Cell value={v} /></dd></div>)}</dl>}
            {long.map(([k, v]) => (
                <section key={k} className="part">
                    <h4>{words(k)}</h4>
                    {typeof v === 'string' ? <Text text={v} isDocument={!/snippet|request|response|code|raw|stdout|stderr|output/i.test(k)} /> : <Value value={v} depth={depth + 1} />}
                </section>
            ))}
        </>
    );
};
