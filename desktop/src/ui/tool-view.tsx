/** What a tool call did, drawn for what it is. */

import { Checkmark, CircleDash, Launch } from '@carbon/icons-react';
import React, { useContext } from 'react';
import { api } from '../api';
import { toolKind } from '../model/tools';
import type { Step } from '../model/transcript';
import { CodeBlock } from './code';
import { Severity } from './kit';
import Md from './markdown';
import { isPicture, Picture } from './picture';
import { UiContext } from './ui-nodes';
import { RowsTable, Text, Value, words } from './value';

type Obj = Record<string, unknown>;
type Tool = Extract<Step, { kind: 'tool' }>;

const obj = (v: unknown): Obj => (v && typeof v === 'object' && !Array.isArray(v) ? (v as Obj) : {});
const str = (v: unknown): string => (typeof v === 'string' ? v : '');
const list = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);
const without = (o: Obj, ...keys: string[]): Obj => Object.fromEntries(Object.entries(o).filter(([k]) => !keys.includes(k)));

const SEVERITY = ['', 'Info', 'Low', 'Medium', 'High', 'Critical'];

/** Shell and code: what ran, then what came out. */
const Ran: React.FC<{ tool: Tool; code: string; language: string }> = ({ tool, code, language }) => {
    const r = obj(tool.result);
    const isRich = 'outputs' in r || 'errors' in r;
    const out = isRich ? list(r.outputs).map(String).join('\n') : typeof tool.result === 'string' ? tool.result : str(r.output) || str(r.stdout_tail);
    const errors = list(r.errors).map(String).join('\n') || str(r.error);
    return (
        <>
            {code && <CodeBlock code={code.replace(/^\n+|\s+$/g, '')} language={language} />}
            {tool.state !== 'running' && (
                <>
                    <Text text={out} />
                    {errors.trim() && <Text text={errors} isError />}
                    {!out.trim() && !errors.trim() && <p className="faint">No output.</p>}
                </>
            )}
        </>
    );
};

const Finding: React.FC<{ args: Obj; result: unknown }> = ({ args, result }) => {
    const level = typeof args.severity === 'number' ? SEVERITY[args.severity] : words(str(args.severity));
    const cwe = list(args.cwe_ids).join(', ');
    return (
        <article className="finding">
            {(level || args.cvss !== undefined || cwe) && (
                <div className="tags">
                    {level && <span><Severity label={level} />{level}</span>}
                    {typeof args.cvss === 'number' && <span>CVSS {args.cvss}</span>}
                    {cwe && <span>CWE {cwe}</span>}
                </div>
            )}
            {str(args.title) && <h3>{str(args.title)}</h3>}
            <Value value={without(args, 'title', 'severity', 'cvss', 'cwe_ids', 'asset_id', 'scratchpad_path', 'owasp_labels_note')} />
            {str(obj(result).message) && <p className="faint">{str(obj(result).message)}</p>}
        </article>
    );
};

const Todos: React.FC<{ result: unknown }> = ({ result }) => (
    <ul className="todos">
        {list(obj(result).items).map((i, n) => {
            const item = obj(i);
            const isDone = item.done === true || item.status === 'completed';
            return <li key={n} className={isDone ? 'todos--done' : undefined}>{isDone ? <Checkmark size={16} /> : <CircleDash size={16} />}{str(item.text) || str(item.content)}</li>;
        })}
    </ul>
);

const Web: React.FC<{ result: Obj }> = ({ result }) => (
    <>
        {str(result.answer) && <Md text={str(result.answer)} />}
        <ul className="sources">
            {list(result.results).map(obj).map((r, i) => (
                <li key={i}><button type="button" title={str(r.url)} onClick={() => void api.openLink(str(r.url)).catch(() => undefined)}><Launch size={16} /><span>{str(r.title) || str(r.url)}</span></button></li>
            ))}
        </ul>
    </>
);

/** The first list of records in a result, for tools that look things up. */
function records(result: Obj): { rows: Obj[]; total?: number } | null {
    const found = Object.values(result).find((v) => Array.isArray(v) && v.length > 0 && v.every((x) => x && typeof x === 'object' && !Array.isArray(x)));
    return found ? { rows: found as Obj[], total: typeof result.total === 'number' ? result.total : undefined } : null;
}

const ToolView: React.FC<{ tool: Tool }> = ({ tool }) => {
    const { workspaceId } = useContext(UiContext);
    const { name, state } = tool;
    const args = obj(tool.args);
    const result = obj(tool.result);
    const kind = toolKind(name);
    // Names and ids of credentials, never what is in them: before anything else.
    if (kind === 'secret') return <Value value={without(args, 'credential_data')} />;
    if (typeof tool.result === 'string' && state === 'failed') return <><Value value={args} /><Text text={tool.result} isError /></>;
    if (name === 'workspace_edit_code') {
        const change = `${str(args.old_string).split('\n').map((l) => `- ${l}`).join('\n')}\n${str(args.new_string).split('\n').map((l) => `+ ${l}`).join('\n')}`;
        return <><CodeBlock code={change} language="diff" /><Ran tool={tool} code="" language="" /></>;
    }
    if (kind === 'code') return <Ran tool={tool} code={str(args.code)} language={str(args.language) || 'python'} />;
    if (kind === 'shell') return <Ran tool={tool} code={str(args.command)} language="bash" />;
    if (name === 'create_finding' || name === 'update_finding') return <Finding args={args} result={tool.result} />;
    if (name === 'comment_on_findings') return <Md text={str(args.comment)} />;
    if (name === 'create_learning') {
        return (
            <>
                <h3>{str(args.title)}</h3>
                {(str(args.narrative) || str(args.description)) && <Md text={str(args.narrative) || str(args.description)} />}
                <div className="tags">{list(args.tags).map((t) => <span key={String(t)}>{String(t)}</span>)}</div>
            </>
        );
    }
    if (name === 'todo' || name === 'write_todos') return <Todos result={tool.result} />;
    if (name === 'web_search') return <Web result={result} />;
    if (name === 'scratchpad' && str(result.content)) return <Text text={str(result.content)} isDocument />;
    if (state === 'running') return <Value value={args} />;
    // What a screenshot tool saved, or what an agent looked at.
    const picture = name === 'view_image' ? str(args.path) : str(result.workspace_path);
    if (state === 'done' && isPicture(picture)) return <Picture workspaceId={workspaceId} path={picture} fallback={<Value value={Object.keys(result).length ? result : args} />} />;
    const found = records(result);
    if (found) return <RowsTable {...found} />;
    if (typeof tool.result === 'string') return <Text text={tool.result} isDocument />;
    const isNothing = result.total === 0 || result.count === 0;
    return (
        <>
            {isNothing && <p className="faint">Nothing found.</p>}
            {!isNothing && <Value value={result} />}
            {Object.keys(result).length === 0 && <Value value={args} />}
        </>
    );
};

export default ToolView;
