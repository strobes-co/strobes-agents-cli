/** How single issues add up: from where an attacker starts to what they reach. */

import { Flag, FlowConnection } from '@carbon/icons-react';
import React, { useCallback, useState } from 'react';
import { api } from '../../api';
import { spoken } from '../../model/library';
import { Severity } from '../kit';
import Md from '../markdown';
import { Empty, Item, Split, Title, useLoad, Waiting } from './common';

const AttackPaths: React.FC<{ workspaceId: string; onFinding: (id: number) => void }> = ({ workspaceId, onFinding }) => {
    const paths = useLoad(useCallback(() => api.attackPaths(workspaceId), [workspaceId]));
    const [query, setQuery] = useState('');
    const [picked, setPicked] = useState('');
    if (!paths.data) return <Waiting of={paths} label="Loading attack paths" />;
    const all = paths.data.paths;
    if (all.length === 0) return <Empty icon={<FlowConnection size={32} />} title="No attack paths yet">When agents can chain issues into a way in, they record it here, step by step.</Empty>;
    const hits = all.filter((p) => p.name.toLowerCase().includes(query.trim().toLowerCase()));
    const open = all.find((p) => p.id === picked) ?? hits[0];
    return (
        <Split
            search="Search attack paths" query={query} onQuery={setQuery} isEmpty={hits.length === 0} shownKey={open?.id ?? ''}
            list={hits.map((p) => <Item key={p.id} group="path" isOpen={p.id === open?.id} icon={<Severity label={spoken(p.severity)} />} title={p.name} meta={p.risk_score !== null && Math.round(p.risk_score)} onClick={() => setPicked(p.id)} />)}
        >
            {open && (
                <>
                    <Title name={open.name} facts={[<><Severity label={spoken(open.severity)} />{spoken(open.severity)}</>, spoken(open.status), open.risk_score !== null && `Risk ${Math.round(open.risk_score)}`, ...open.techniques.slice(0, 6)]} />
                    {open.description && <Md text={open.description} />}
                    <h3>Step by step</h3>
                    <ol className="chain">
                        {open.chain.map((hop, i) => (
                            <li key={hop.node_id}>
                                {i > 0 && <small>{hop.edge_label}</small>}
                                <div>
                                    <strong>{hop.is_crown_jewel && <Flag size={16} aria-label="Crown jewel" />}{hop.label}</strong>
                                    <span className="faint">{hop.role === 'ENTRY POINT' ? 'Where it starts' : hop.role === 'DESTINATION' ? 'What is reached' : hop.note}</span>
                                    {hop.description && <p>{hop.description}</p>}
                                    {hop.finding_id !== null && <button type="button" onClick={() => onFinding(hop.finding_id!)}>Show the finding</button>}
                                </div>
                            </li>
                        ))}
                    </ol>
                    {open.justification && <><h3>Why it holds</h3><Md text={open.justification} /></>}
                </>
            )}
        </Split>
    );
};

export default AttackPaths;
