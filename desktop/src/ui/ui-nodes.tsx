/** What agents draw with render_ui: the same pieces as the web app's chat. */

import { ArrowDownRight, ArrowUpRight, Checkmark, CheckmarkFilled, CircleDash, Close, ErrorFilled, InformationFilled, Subtract, WarningAltFilled } from '@carbon/icons-react';
import { motion } from 'motion/react';
import React, { createContext, useContext } from 'react';
import { api } from '../api';
import { CodeBlock } from './code';
import { Button, Severity } from './kit';
import Md from './markdown';
import { slide } from './motion';
import { DataTable, words } from './value';

type Obj = Record<string, unknown>;

export interface UiActions {
    workspaceId: string;
    /** Puts the text in the message box: the person sends it. */
    onDraft: (text: string) => void;
    onFinding: (id: number) => void;
}
export const UiContext = createContext<UiActions>({ workspaceId: '', onDraft: () => undefined, onFinding: () => undefined });

const obj = (v: unknown): Obj => (v && typeof v === 'object' && !Array.isArray(v) ? (v as Obj) : {});
const str = (v: unknown): string => (typeof v === 'string' ? v : typeof v === 'number' ? String(v) : '');
const list = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);

const CALLOUT = { info: InformationFilled, warning: WarningAltFilled, error: ErrorFilled, success: CheckmarkFilled };
const CHECK: Record<string, React.ReactNode> = { pass: <Checkmark size={16} />, fail: <Close size={16} />, pending: <CircleDash size={16} />, na: <Subtract size={16} /> };
/** Carbon's categorical palette for data. */
const COLOURS = ['#8a3ffc', '#33b1ff', '#007d79', '#ff7eb6', '#fa4d56', '#6fdc8c', '#4589ff', '#d2a106'];

/** Bars for any chart of groups: they compare better than slices. */
const Chart: React.FC<{ node: Obj }> = ({ node }) => {
    const data = (list(node.data).length ? list(node.data) : list(node.chartData)).map(obj);
    const points = data.map((d) => ({ label: str(d.group ?? d.key ?? d.name ?? d.label ?? d.date ?? d.x), value: Number(d.value ?? d.count ?? d.y ?? 0) || 0 }));
    const max = Math.max(...points.map((p) => p.value), 1);
    return (
        <figure className="chart">
            {str(node.title) && <figcaption>{str(node.title)}</figcaption>}
            {points.slice(0, 24).map((p, i) => (
                <div key={i}>
                    <span title={p.label}>{p.label}</span>
                    <i><motion.b initial={{ scaleX: 0 }} animate={{ scaleX: p.value / max }} transition={{ ...slide, delay: i * 0.03 }} style={{ background: COLOURS[i % COLOURS.length] }} /></i>
                    <em>{p.value.toLocaleString()}</em>
                </div>
            ))}
        </figure>
    );
};

const Act: React.FC<{ node: Obj }> = ({ node }) => {
    const { workspaceId, onDraft, onFinding } = useContext(UiContext);
    const { action = 'send_message', target } = node;
    const payload = str(node.payload);
    const go = () => {
        if (action === 'copy') return void navigator.clipboard.writeText(payload).catch(() => undefined);
        if (action === 'send_message') return onDraft(payload);
        if (action === 'navigate') return void api.openLink(payload).catch(() => undefined);
        if (target === 'finding') return onFinding(Number(node.id));
        if (target === 'workspace_file') return void api.revealFile(workspaceId, str(node.path)).catch(() => undefined);
        return undefined;
    };
    // Pages of the web app aren't here to go to.
    const works = action === 'copy' || action === 'send_message' || (action === 'navigate' && /^https?:/.test(payload)) || (action === 'open' && (target === 'finding' || target === 'workspace_file'));
    return works ? <Button look={node.variant === 'primary' ? 'solid' : 'line'} onClick={go}>{str(node.label)}</Button> : null;
};

const Node: React.FC<{ node: Obj }> = ({ node }) => {
    const children = list(node.children).map(obj);
    const content = str(node.content);
    switch (node.type) {
        case 'heading': return <h3>{content || str(node.title)}</h3>;
        case 'text': return <Md text={content} />;
        case 'divider': return <hr />;
        case 'grid': return <div className="ui__grid"><Nodes nodes={children} /></div>;
        case 'stat': {
            const Trend = node.trend === 'up' ? ArrowUpRight : node.trend === 'down' ? ArrowDownRight : null;
            return (
                <div className="ui__stat">
                    <small>{str(node.severity) && <Severity label={str(node.severity)} />}{str(node.label)}</small>
                    <b>{str(node.value)}</b>
                    {str(node.trendValue) && <small>{Trend && <Trend size={16} />}{str(node.trendValue)}</small>}
                </div>
            );
        }
        case 'kv': return <dl className="fields">{list(node.pairs).map(obj).map((p, i) => <div key={i}><dt>{str(p.key)}</dt><dd>{str(p.value)}</dd></div>)}</dl>;
        case 'table': return <>{str(node.title) && <h4>{str(node.title)}</h4>}<DataTable columns={list(node.tableColumns).map(str)} rows={list(node.rows).map((r) => (Array.isArray(r) ? r : Object.values(obj(r))))} /></>;
        case 'list': {
            const items = list(node.items).map((x, i) => <li key={i}><Md text={str(x)} /></li>);
            return <div className="md">{node.ordered ? <ol>{items}</ol> : <ul>{items}</ul>}</div>;
        }
        case 'checklist':
            return (
                <ul className="ui__checks">
                    {list(node.checkItems).map(obj).map((c, i) => <li key={i} data-status={str(c.status)}>{Object.hasOwn(CHECK, str(c.status)) ? CHECK[str(c.status)] : CHECK.na}<span>{str(c.label)}{str(c.detail) && <small>{str(c.detail)}</small>}</span></li>)}
                </ul>
            );
        case 'progress': {
            const percent = Math.min(100, Math.max(0, Number(node.percent ?? node.value) || 0));
            return <div className="progress"><p>{str(node.label)}<span>{Math.round(percent)}%</span></p><div><motion.i initial={{ scaleX: 0 }} animate={{ scaleX: percent / 100 }} transition={slide} /></div></div>;
        }
        case 'tags': return <div className="tags">{list(node.tags).map(obj).map((t, i) => <span key={i}>{str(t.label)}</span>)}</div>;
        case 'chart':
        case 'platform_chart': return <Chart node={node} />;
        case 'code_evidence': return <div>{str(node.description) && <Md text={str(node.description)} />}<CodeBlock code={str(node.code)} language={str(node.language).toLowerCase()} title={str(node.fileName) || str(node.title)} /></div>;
        case 'diff': return <CodeBlock language="diff" code={[...list(node.before).map((l) => `- ${str(l)}`), ...list(node.after).map((l) => `+ ${str(l)}`)].join('\n')} />;
        case 'cve_card':
            return (
                <div className="ui__card">
                    <div className="tags"><span>{str(node.severity) && <Severity label={str(node.severity)} />}{str(node.cveId)}</span>{str(node.cvss) && <span>CVSS {str(node.cvss)}</span>}{str(node.epss) && <span>EPSS {str(node.epss)}</span>}{node.exploitAvailable === true && <span>Exploit available</span>}</div>
                    {str(node.title) && <h4>{str(node.title)}</h4>}
                    {str(node.description) && <Md text={str(node.description)} />}
                </div>
            );
        case 'attack_path':
            return (
                <div>
                    {str(node.title) && <h4>{str(node.title)}</h4>}
                    {str(node.scenario) && <Md text={str(node.scenario)} />}
                    <ol className="ui__path">{list(node.steps).map(obj).map((s, i) => <li key={i}><span>{str(s.label)}{str(s.description) && <small>{str(s.description)}</small>}</span></li>)}</ol>
                </div>
            );
        case 'actions': return <div className="ui__actions">{children.map((c, i) => <Act key={i} node={c} />)}</div>;
        case 'button': return <Act node={node} />;
        default: {
            // Agents sometimes leave the type out; a kind makes it a callout.
            if (node.type !== 'callout' && !node.kind) return content ? <Md text={content} /> : null;
            const kind = (Object.hasOwn(CALLOUT, str(node.kind)) ? str(node.kind) : 'info') as keyof typeof CALLOUT;
            const Icon = CALLOUT[kind];
            return <div className={`ui__callout ui__callout--${kind}`}><Icon size={16} /><div>{str(node.title) && <strong>{str(node.title)}</strong>}<Md text={content} /></div></div>;
        }
    }
};

/** One bad piece must not take the conversation with it. */
class Safe extends React.Component<{ type: string; children: React.ReactNode }, { failed: boolean }> {
    state = { failed: false };
    static getDerivedStateFromError() {
        return { failed: true };
    }
    render() {
        return this.state.failed ? <p className="faint">{words(this.props.type || 'part')} couldn’t be shown.</p> : this.props.children;
    }
}

export const Nodes: React.FC<{ nodes: unknown[] }> = ({ nodes }) => (
    <>{nodes.map(obj).map((n, i) => <Safe key={i} type={str(n.type)}><Node node={n} /></Safe>)}</>
);
