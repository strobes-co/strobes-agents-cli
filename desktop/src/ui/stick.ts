/** Keeps a conversation at its end while the person reads along, whatever grows. */

import { useCallback, useEffect, useRef, useState } from 'react';

/** How close to the end still counts as reading along, in px. */
const NEAR_END = 60;

export function useStickToEnd() {
    const scroller = useRef<HTMLDivElement>(null);
    const follows = useRef(true);
    const [isAway, setIsAway] = useState(false);
    const toEnd = useCallback(() => {
        const el = scroller.current;
        if (el && follows.current) el.scrollTop = el.scrollHeight;
    }, []);
    useEffect(() => {
        const el = scroller.current;
        if (!el) return undefined;
        // Its own size too: the composer below it grows.
        const seen = new ResizeObserver(toEnd);
        seen.observe(el);
        if (el.firstElementChild) seen.observe(el.firstElementChild);
        return () => seen.disconnect();
    }, [toEnd]);
    // Only the person's own scrolling lets go; growing content doesn't.
    const lastTop = useRef(0);
    const onScroll = useCallback(() => {
        const el = scroller.current;
        if (!el) return;
        const isNear = el.scrollHeight - el.scrollTop - el.clientHeight < NEAR_END;
        if (isNear) follows.current = true;
        else if (el.scrollTop < lastTop.current) follows.current = false;
        lastTop.current = el.scrollTop;
        setIsAway(!isNear && !follows.current);
    }, []);
    return { scroller, follows, isAway, toEnd, onScroll };
}
