/** The end of a run at work, while nothing is written and no step runs: that it
 *  goes on, for how long, and what is being waited for. */

import React, { useEffect, useState } from 'react';
import { duration } from '../model/tasks';

/** A pause this short needs no more than a word. */
const LONG_MS = 4000;
const STALLED_MS = 90_000;
const WORD_MS = 4000;

const WORDS = [
    'Pondering', 'Sleuthing', 'Connecting the dots', 'Untangling', 'Percolating', 'Following the breadcrumbs',
    'Noodling', 'Scheming', 'Picking locks', 'Ruminating', 'Sharpening pencils', 'Brewing',
    'Poking around', 'Reading the tea leaves', 'Mulling it over', 'Dusting for prints', 'Conjuring', 'Tinkering',
];

export type WaitsFor = 'start' | 'plan' | 'message' | 'results';

const FACT: Record<WaitsFor, string> = {
    start: 'Your message is on its way to an agent.',
    plan: 'The agent is working out how to go about it.',
    message: 'The model has your message. Nothing back from it yet.',
    results: 'That step is done and the model has its results. Nothing back from it yet.',
};

/** `fact` is what the run itself says it waits for. */
const Waiting: React.FC<{ what: WaitsFor; since: number; fact?: string }> = ({ what, since, fact }) => {
    const [first] = useState(() => ({ at: Date.now(), word: Math.floor(Math.random() * WORDS.length) }));
    const [now, setNow] = useState(first.at);
    useEffect(() => {
        const timer = window.setInterval(() => setNow(Date.now()), 1000);
        return () => window.clearInterval(timer);
    }, []);
    // Before anything was heard, from when it was first shown. The server's clock may be ahead.
    const waited = Math.max(0, now - (since || first.at));
    const word = WORDS[(first.word + Math.floor((now - first.at) / WORD_MS)) % WORDS.length];
    const isStalled = what !== 'plan' && waited >= STALLED_MS;
    return (
        <div className="waiting">
            <p>
                {/* Read out once, not at every change of word. */}
                <span className="sr-only" role="status">Working</span>
                <span key={word} className="waiting__word" aria-hidden><span className="shimmer">{word}…</span></span>
                {waited >= LONG_MS && <time aria-hidden>{duration(waited / 1000)}</time>}
            </p>
            {(fact || what === 'plan' || what === 'start' || waited >= LONG_MS) && (
                <p className="waiting__fact" role="status">
                    {fact ? fact : isStalled ? 'Nothing heard for a while. The model may be slow or not answering. You can keep waiting, or stop and try another model.' : FACT[what]}
                </p>
            )}
        </div>
    );
};

export default Waiting;
