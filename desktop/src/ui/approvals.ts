/** Whether actions wait for a person: one setting, shown by every message box and in Settings. */

import { useEffect, useState } from 'react';
import { api, type Session } from '../api';

const CHANGED = 'strobes:approvals';

export function tellApprovals(session: Session): void {
    window.dispatchEvent(new CustomEvent(CHANGED, { detail: session.askApprovals }));
}

/** null until it is known. */
export function useAsksApprovals(): [boolean | null, (asks: boolean) => Promise<void>] {
    const [asks, setAsks] = useState<boolean | null>(null);
    useEffect(() => {
        const read = () => void api.session().then((s) => setAsks(s.askApprovals), () => undefined);
        const on = (e: Event) => setAsks((e as CustomEvent<boolean>).detail);
        read();
        window.addEventListener(CHANGED, on);
        // The terminal has the same setting.
        window.addEventListener('focus', read);
        return () => {
            window.removeEventListener(CHANGED, on);
            window.removeEventListener('focus', read);
        };
    }, []);
    return [asks, async (next) => tellApprovals(await api.setAskApprovals(next))];
}
