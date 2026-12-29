/** The workspace's findings, and one of them in full. */

import { Search, Security } from '@carbon/icons-react';
import { AnimatePresence, motion } from 'motion/react';
import React, { useDeferredValue, useState } from 'react';
import type { Finding } from '../api';
import { FixFindingIn } from './handoff';
import { Severity } from './kit';
import Md from './markdown';
import { move, page } from './motion';
import { Loading } from './turns';

/** Rows drawn; a search narrows the rest. */
const MAX_ROWS = 300;

interface FindingsProps {
    workspaceId: string;
    findings: Finding[];
    loaded: boolean;
    selected: number | null;
    onSelect: (id: number) => void;
}

const Findings: React.FC<FindingsProps> = ({ workspaceId, findings, loaded, selected, onSelect }) => {
    const [query, setQuery] = useState('');
    const needle = useDeferredValue(query.trim().toLowerCase());
    const hits = findings.filter((f) => !needle || `${f.title} ${f.asset ?? ''} ${f.severity_label}`.toLowerCase().includes(needle));
    const open = findings.find((f) => f.id === selected) ?? hits[0];
    if (loaded && findings.length === 0) {
        return <div className="empty"><Security size={32} /><p>No findings so far.</p></div>;
    }
    return (
        <div className="findings">
            <div className="findings__list">
                <label className="search"><Search size={16} /><input placeholder="Search findings" value={query} onChange={(e) => setQuery(e.target.value)} /></label>
                <div className="scroll">
                    {!loaded && <Loading label="Loading findings" />}
                    {hits.slice(0, MAX_ROWS).map((f) => (
                        <button key={f.id} type="button" className="row" aria-current={f.id === open?.id || undefined} onClick={() => onSelect(f.id)}>
                            {f.id === open?.id && <motion.i className="row__mark" layoutId="finding" transition={move} />}
                            <Severity label={f.severity_label} />
                            <span className="row__title" title={f.title}>{f.title}</span>
                            <span className="row__meta">{f.severity_label}</span>
                        </button>
                    ))}
                    {hits.length > MAX_ROWS && <p className="note">{hits.length - MAX_ROWS} more. Search to find them.</p>}
                    {loaded && hits.length === 0 && <p className="note">Nothing matches.</p>}
                </div>
            </div>
            <AnimatePresence mode="wait" initial={false}>
                {open && (
                    <motion.article className="findings__one" key={open.id} variants={page} initial="hidden" animate="shown" exit="gone">
                        <div className="tags">
                            <span><Severity label={open.severity_label} />{open.severity_label}</span>
                            <span>{open.state_label}</span>
                            {open.cvss !== null && <span>CVSS {open.cvss}</span>}
                            <b className="gap" />
                            <FixFindingIn workspaceId={workspaceId} findingId={open.id} />
                        </div>
                        <h2>{open.title}</h2>
                        {open.asset && <p className="findings__asset">{open.asset}</p>}
                        {open.description && <Md text={open.description} />}
                        {open.mitigation && <><h3>How to fix it</h3><Md text={open.mitigation} /></>}
                    </motion.article>
                )}
            </AnimatePresence>
        </div>
    );
};

export default Findings;
