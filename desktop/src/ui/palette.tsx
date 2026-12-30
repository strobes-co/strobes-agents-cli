/** ⌘K: go anywhere by typing. */

import { Chat, Debug, Folder, Network_3, Return, Search } from '@carbon/icons-react';
import { motion } from 'motion/react';
import React, { useEffect, useMemo, useRef, useState } from 'react';
import type { Asset, Finding, Thread, Workspace } from '../api';
import { assetName, assetType } from '../model/assets';
import { taskTitle } from '../model/tasks';
import { Dialog } from './kit';
import { pop } from './motion';

const PER_GROUP = 6;

interface PaletteProps {
    open: boolean;
    workspaces: Workspace[];
    tasks: Thread[];
    findings: Finding[];
    assets: Asset[];
    onAsset: (id: number) => void;
    onClose: () => void;
    onWorkspace: (id: string) => void;
    onTask: (workspaceId: string, threadId: string) => void;
    onFinding: (id: number) => void;
}

const Results: React.FC<PaletteProps> = ({ workspaces, tasks, findings, assets, onAsset, onClose, onWorkspace, onTask, onFinding }) => {
    const [query, setQuery] = useState('');
    const [at, setAt] = useState(0);
    const list = useRef<HTMLDivElement>(null);
    const groups = useMemo(() => {
        const words = query.toLowerCase().split(/\s+/).filter(Boolean);
        const has = (text: string) => words.every((w) => text.toLowerCase().includes(w));
        // By its title first; one found by its address says which.
        const found = words.length === 0 ? [] : [
            ...findings.filter((f) => has(f.title)).map((f) => ({ f, hint: f.severity_label })),
            ...findings.filter((f) => !has(f.title) && has(`${f.title} ${f.asset ?? ''}`)).map((f) => ({ f, hint: f.asset ?? f.severity_label })),
        ];
        const names = new Map(workspaces.map((w) => [w.id, w.name]));
        return [
            { label: 'Tasks', items: tasks.filter((t) => t.workspace_id && has(taskTitle(t.title))).slice(0, PER_GROUP).map((t) => ({ key: t.id, icon: <Chat size={16} />, text: taskTitle(t.title), hint: names.get(t.workspace_id!) ?? '', go: () => onTask(t.workspace_id!, t.id) })) },
            { label: 'Workspaces', items: workspaces.filter((w) => has(w.name)).slice(0, PER_GROUP).map((w) => ({ key: w.id, icon: <Folder size={16} />, text: w.name, hint: '', go: () => onWorkspace(w.id) })) },
            { label: 'Findings', items: found.slice(0, PER_GROUP).map(({ f, hint }) => ({ key: `f${f.id}`, icon: <Debug size={16} />, text: f.title, hint, go: () => onFinding(f.id) })) },
            { label: 'Assets', items: words.length === 0 ? [] : assets.filter((a) => has(`${assetName(a)} ${a.target ?? ''}`)).slice(0, PER_GROUP).map((a) => ({ key: `a${a.id}`, icon: <Network_3 size={16} />, text: assetName(a), hint: assetType(a), go: () => onAsset(a.id) })) },
        ].filter((g) => g.items.length > 0);
    }, [query, workspaces, tasks, findings, assets, onTask, onWorkspace, onFinding, onAsset]);
    const items = groups.flatMap((g) => g.items);
    const now = Math.min(at, items.length - 1);
    useEffect(() => {
        void list.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
    }, [now, query]);
    const pick = (i: number) => {
        onClose();
        items[i]?.go();
    };
    return (
        <>
            <label className="palette__input">
                <Search size={16} />
                <input
                    role="combobox"
                    aria-expanded
                    aria-controls="palette"
                    placeholder="Search workspaces, tasks, findings and assets"
                    value={query}
                    onChange={(e) => { setQuery(e.target.value); setAt(0); }}
                    onKeyDown={(e) => {
                        if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                            e.preventDefault();
                            if (items.length) setAt((now + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length);
                        } else if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                            // Else the same key press breaks a line in the box that takes the focus.
                            e.preventDefault();
                            pick(now);
                        }
                    }}
                />
            </label>
            <div className="palette__list" id="palette" role="listbox" ref={list}>
                {groups.map((g) => (
                    <div key={g.label} role="group" aria-label={g.label}>
                        <p>{g.label}</p>
                        {g.items.map((item) => {
                            const i = items.indexOf(item);
                            return (
                                <button key={item.key} type="button" role="option" tabIndex={-1} aria-selected={i === now} onPointerMove={() => i !== now && setAt(i)} onClick={() => pick(i)}>
                                    {i === now && <motion.i layoutId="palette" transition={pop} />}
                                    {item.icon}<span>{item.text}</span><small>{item.hint}</small>{i === now && <Return size={16} />}
                                </button>
                            );
                        })}
                    </div>
                ))}
                {items.length === 0 && <p className="note">Nothing matches “{query}”.</p>}
            </div>
        </>
    );
};

const Palette: React.FC<PaletteProps> = (props) => (
    <Dialog open={props.open} title="Search" hideTitle className="palette" onClose={props.onClose}><Results {...props} /></Dialog>
);

export default Palette;
