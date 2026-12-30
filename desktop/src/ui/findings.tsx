/** The workspace's findings, and one of them in full. */

import { Search, Security } from '@carbon/icons-react';
import { AnimatePresence, motion } from 'motion/react';
import React, { useDeferredValue, useEffect, useMemo, useState } from 'react';
import { api, type Finding } from '../api';
import { refsIn } from '../model/evidence';
import { EvidenceList } from './evidence';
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
    /** Set when its asset is one of the workspace's. */
    onAsset: (target: string) => (() => void) | undefined;
}

/** Pictures in it are attachments of the finding, which are only on the web. */
const withoutPictures = (text: string): string => text.replace(/\{\{(?:img|file)\d+\}\}/gi, '*(attachment, see it on the web)*');

/** What was read, by finding: shown at once on return, and read again then. */
const texts = new Map<number, string>();

/** What the finding rests on: its evidence as written, then each record it cites. */
const Proof: React.FC<{ finding: Finding }> = ({ finding }) => {
    const [text, setText] = useState(() => texts.get(finding.id));
    const [hasFailed, setHasFailed] = useState(false);
    useEffect(() => {
        let isHere = true;
        api.findingEvidence(finding.id).then(
            (t) => {
                texts.set(finding.id, t);
                if (isHere) setText(t);
            },
            () => isHere && setHasFailed(true),
        );
        return () => {
            isHere = false;
        };
    }, [finding.id]);
    const refs = useMemo(() => refsIn(text, finding.description, finding.mitigation), [text, finding.description, finding.mitigation]);
    const isLoading = text === undefined && !hasFailed;
    return (
        <section aria-label="Evidence">
            <h3>Evidence</h3>
            {isLoading && <Loading label="Loading the evidence" />}
            {hasFailed && text === undefined && <p className="noted noted--error">The evidence couldn’t be loaded. Open the finding again to retry.</p>}
            {text?.trim() && <Md text={withoutPictures(text)} />}
            {text !== undefined && !text.trim() && refs.length === 0 && <p className="faint">None was recorded with this finding.</p>}
            {refs.length > 0 && !isLoading && <><h4>{refs.length === 1 ? '1 record cited' : `${refs.length} records cited`}</h4><EvidenceList refs={refs} /></>}
        </section>
    );
};

const Findings: React.FC<FindingsProps> = ({ workspaceId, findings, loaded, selected, onSelect, onAsset }) => {
    const [query, setQuery] = useState('');
    const needle = useDeferredValue(query.trim().toLowerCase());
    const hits = findings.filter((f) => !needle || `${f.title} ${f.asset ?? ''} ${f.severity_label}`.toLowerCase().includes(needle));
    const open = findings.find((f) => f.id === selected) ?? hits[0];
    const toAsset = open?.asset ? onAsset(open.asset) : undefined;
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
                        {open.asset && <p className="findings__asset">{toAsset ? <button type="button" onClick={toAsset}>{open.asset}</button> : open.asset}</p>}
                        {open.description && <Md text={open.description} />}
                        <Proof finding={open} />
                        {open.mitigation && <><h3>How to fix it</h3><Md text={open.mitigation} /></>}
                    </motion.article>
                )}
            </AnimatePresence>
        </div>
    );
};

export default Findings;
