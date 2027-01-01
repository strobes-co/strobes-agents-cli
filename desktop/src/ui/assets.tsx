/** What the workspace is about: its hosts, apps and repositories, and what was found on each. */

import { Api_1, Application, Cloud, Code, Mobile, Network_3, Search, type CarbonIconType } from '@carbon/icons-react';
import { AnimatePresence, motion } from 'motion/react';
import React, { useDeferredValue, useMemo, useState } from 'react';
import { api, type Asset, type Finding } from '../api';
import { assetName, assetType, sortAssets } from '../model/assets';
import { Button, Severity, usePages } from './kit';
import { Title } from './library/common';
import { move, page } from './motion';
import { useToasts } from './toasts';
import { Loading } from './turns';

const ICON: Record<number, CarbonIconType> = { 1: Application, 2: Mobile, 3: Network_3, 4: Cloud, 5: Application, 6: Api_1, 7: Code };
const isWeb = (target: string) => /^https?:\/\//i.test(target);

interface AssetsProps {
    assets: Asset[] | null;
    failed: boolean;
    findings: Finding[];
    selected: number | null;
    onSelect: (id: number) => void;
    onFinding: (id: number) => void;
    /** Starts a message about it, to be finished by the person. */
    onTest: (text: string) => void;
}

const Assets: React.FC<AssetsProps> = ({ assets, failed, findings, selected, onSelect, onFinding, onTest }) => {
    const { fail } = useToasts();
    const [query, setQuery] = useState('');
    const needle = useDeferredValue(query.trim().toLowerCase());
    const sorted = useMemo(() => sortAssets(assets ?? [], findings), [assets, findings]);
    const hits = sorted.filter(({ asset }) => !needle || `${asset.name} ${asset.target ?? ''} ${assetType(asset)}`.toLowerCase().includes(needle));
    // Before the ways out below: it keeps its place between them.
    const { rows, pager } = usePages(hits, ({ asset }) => asset.id, selected, needle);
    if (!assets) return failed ? <div className="empty"><Network_3 size={32} /><p>The assets couldn’t be loaded. They are asked for again in a moment.</p></div> : <Loading label="Loading assets" />;
    if (assets.length === 0) return <div className="empty"><Network_3 size={32} /><p>No assets so far. Agents add what they find, or tell one what to add.</p></div>;
    const open = sorted.find(({ asset }) => asset.id === selected) ?? hits[0];
    const target = open?.asset.target ?? '';
    return (
        <div className="findings">
            <div className="findings__list">
                <label className="search"><Search size={16} /><input placeholder="Search assets" value={query} onChange={(e) => setQuery(e.target.value)} /></label>
                <div className="scroll">
                    {rows.map(({ asset, found }) => {
                        const Icon = ICON[asset.type] ?? Network_3;
                        const isOpen = asset.id === open?.asset.id;
                        return (
                            <button key={asset.id} type="button" className="row" aria-current={isOpen || undefined} onClick={() => onSelect(asset.id)}>
                                {isOpen && <motion.i className="row__mark" layoutId="asset" transition={move} />}
                                <Icon size={16} />
                                <span className="row__title" title={assetName(asset)}>{assetName(asset)}</span>
                                {found.length > 0 && <span className="row__meta" title={`${found.length} finding${found.length === 1 ? '' : 's'}`}><Severity label={found[0].severity_label} />{found.length}</span>}
                            </button>
                        );
                    })}
                    {hits.length === 0 && <p className="note">Nothing matches.</p>}
                </div>
                {pager}
            </div>
            <AnimatePresence mode="wait" initial={false}>
                {open && (
                    <motion.article className="findings__one" key={open.asset.id} variants={page} initial="hidden" animate="shown" exit="gone">
                        <Title
                            name={assetName(open.asset)}
                            about={target && target !== assetName(open.asset) && target}
                            facts={[
                                assetType(open.asset),
                                open.asset.sensitivity > 0 && `${open.asset.sensitivityLabel} sensitivity`,
                                open.asset.created && `Added ${new Date(open.asset.created).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' })}`,
                            ]}
                        >
                            {isWeb(target) && <Button look="line" onClick={() => void api.openLink(target).catch(fail)}>Open</Button>}
                            <Button look="solid" onClick={() => onTest(`Test ${target || assetName(open.asset)} for vulnerabilities. Record each verified issue as a finding with evidence.`)}>Test it</Button>
                        </Title>
                        <h3>{open.found.length === 0 ? 'Findings' : `Findings (${open.found.length})`}</h3>
                        {open.found.length === 0 && <p className="faint">Nothing was found on it in this workspace.</p>}
                        <ul className="evidence">
                            {open.found.map((f) => (
                                <li key={f.id}>
                                    <button type="button" className="row row--said" onClick={() => onFinding(f.id)}>
                                        <Severity label={f.severity_label} /><span className="row__title" title={f.title}>{f.title}</span><span className="row__meta">{f.severity_label}</span><span className="row__meta">{f.state_label}</span>
                                    </button>
                                </li>
                            ))}
                        </ul>
                    </motion.article>
                )}
            </AnimatePresence>
        </div>
    );
};

export default Assets;
