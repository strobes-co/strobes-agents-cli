/** The open workspace's pages, under its name. */

import { motion } from 'motion/react';
import React, { useEffect, useRef } from 'react';
import { Count } from './kit';
import { move } from './motion';

export interface Tab<T extends string> {
    id: T;
    label: string;
    count?: number | string;
}

export const Tabs = <T extends string>({ label, tabs, shown, onPick }: { label: string; tabs: Tab<T>[]; shown: T; onPick: (id: T) => void }) => {
    const list = useRef<HTMLDivElement>(null);
    // Narrow, they scroll: the open one stays in sight.
    useEffect(() => void list.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest', inline: 'nearest' }), [shown]);
    const onKeyDown = (e: React.KeyboardEvent) => {
        const by = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
        if (!by) return;
        e.preventDefault();
        const next = (tabs.findIndex((t) => t.id === shown) + by + tabs.length) % tabs.length;
        onPick(tabs[next].id);
        list.current?.querySelectorAll<HTMLElement>('[role="tab"]')[next]?.focus();
    };
    return (
        <div ref={list} className="tabs" role="tablist" aria-label={label} onKeyDown={onKeyDown}>
            {tabs.map((t) => (
                <button key={t.id} type="button" role="tab" aria-selected={t.id === shown} tabIndex={t.id === shown ? 0 : -1} onClick={() => onPick(t.id)}>
                    {t.label}{!!t.count && <small><Count value={t.count} /></small>}
                    {t.id === shown && <motion.i layoutId="tab" transition={move} />}
                </button>
            ))}
        </div>
    );
};
