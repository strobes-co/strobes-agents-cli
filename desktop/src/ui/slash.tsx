/** What a message can start with: "/" and the name of a skill or command. */

import React, { useEffect, useMemo, useRef, useState } from 'react';
import { api, type SlashCommand } from '../api';

const SHOWN = 50;
/** One list for all message boxes; asked for again after a while, as skills come and go. */
let known: { at: number; list: SlashCommand[] } | null = null;
const FRESH_MS = 60_000;

/** The word being typed after "/", or null when that isn't what is going on. */
export const slashWord = (text: string): string | null => /^\/([a-z0-9_-]*)$/i.exec(text)?.[1].toLowerCase() ?? null;

/** Names that start with it, then names and descriptions that have it. */
export function findCommands(all: SlashCommand[], word: string): SlashCommand[] {
    const rank = (c: SlashCommand) => (c.name.toLowerCase().startsWith(word) ? 0 : c.name.toLowerCase().includes(word) ? 1 : c.description.toLowerCase().includes(word) ? 2 : 3);
    return all.map((c) => ({ c, r: rank(c) })).filter(({ r }) => r < 3).sort((a, b) => a.r - b.r || a.c.name.localeCompare(b.c.name)).slice(0, SHOWN).map(({ c }) => c);
}

export interface Slash {
    isOpen: boolean;
    /** Takes keys while it is open; says whether it took this one. */
    onKey: (e: React.KeyboardEvent) => boolean;
    menu: React.ReactNode;
}

export function useSlash(text: string, onPick: (text: string) => void): Slash {
    const [list, setList] = useState<SlashCommand[]>(known?.list ?? []);
    const [at, setAt] = useState(0);
    const [closedFor, setClosedFor] = useState<string | null>(null);
    const box = useRef<HTMLDivElement>(null);
    const word = slashWord(text);
    const isAsked = word !== null;
    useEffect(() => {
        if (!isAsked || (known && Date.now() - known.at < FRESH_MS)) return;
        void api.slashCommands().then((all) => {
            known = { at: Date.now(), list: all };
            setList(all);
        }, () => undefined);
    }, [isAsked]);
    const hits = useMemo(() => (word === null ? [] : findCommands(list, word)), [list, word]);
    useEffect(() => setAt(0), [word]);
    useEffect(() => void box.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' }), [at, hits]);
    const isOpen = hits.length > 0 && closedFor !== text;
    const pick = (c: SlashCommand | undefined) => c && onPick(`/${c.name} `);
    return {
        isOpen,
        onKey: (e) => {
            if (!isOpen || e.nativeEvent.isComposing) return false;
            if (e.key === 'ArrowDown' || e.key === 'ArrowUp') setAt((n) => (n + (e.key === 'ArrowDown' ? 1 : -1) + hits.length) % hits.length);
            else if (e.key === 'Enter' || e.key === 'Tab') pick(hits[at]);
            else if (e.key === 'Escape') setClosedFor(text);
            else return false;
            e.preventDefault();
            e.stopPropagation();
            return true;
        },
        menu: isOpen && (
            <div ref={box} className="slash" role="listbox" aria-label="Skills and commands">
                {hits.map((c, i) => (
                    <button key={c.name} type="button" role="option" aria-selected={i === at} tabIndex={-1} onPointerMove={() => i !== at && setAt(i)} onMouseDown={(e) => e.preventDefault()} onClick={() => pick(c)}>
                        <strong>/{c.name}</strong><span>{c.description}</span>
                    </button>
                ))}
            </div>
        ),
    };
}
