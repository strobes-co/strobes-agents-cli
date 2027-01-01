/** Lets text out evenly. It arrives in lumps; read as it comes, it stutters. */

import { useEffect, useRef, useState } from 'react';

const still = window.matchMedia('(prefers-reduced-motion: reduce)');
/** Catches up with what has arrived in about this long, in ms. */
const CATCH_UP = 320;

export function useSmoothText(target: string): string {
    const [length, setLength] = useState(() => (still.matches ? target.length : 0));
    const shown = useRef(length);
    const goal = useRef(target.length);
    goal.current = target.length;
    const frame = useRef(0);
    useEffect(() => () => {
        cancelAnimationFrame(frame.current);
        frame.current = 0;
    }, []);
    // On every growth: the last run may have ended just as this came.
    useEffect(() => {
        if (frame.current || shown.current >= goal.current) return;
        if (still.matches) {
            shown.current = goal.current;
            setLength(goal.current);
            return;
        }
        let last = performance.now();
        const step = (now: number) => {
            const passed = Math.min(64, now - last);
            last = now;
            const left = goal.current - shown.current;
            shown.current = Math.min(goal.current, shown.current + Math.max(0.6, (left * passed) / CATCH_UP));
            setLength(Math.floor(shown.current));
            frame.current = shown.current < goal.current ? requestAnimationFrame(step) : 0;
        };
        frame.current = requestAnimationFrame(step);
    }, [target.length]);
    return target.slice(0, length);
}
