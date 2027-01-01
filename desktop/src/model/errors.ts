/** What went wrong, in words for the person rather than for a log. */

export type Trouble = 'expired' | 'offline' | 'server' | 'other';

const OFFLINE = /error sending request|failed to connect|error trying to connect|timed out|dns error|connection (refused|reset|closed|aborted)|network is (down|unreachable)|failed to lookup/i;

export function explain(raw: string): { kind: Trouble; text: string } {
    if (/\b401\b/.test(raw) && /http|unauthor|credential|->/i.test(raw)) return { kind: 'expired', text: 'Your sign-in is no longer valid. Sign in again.' };
    // The server answered: whatever its message says, it was reached.
    const code = /(?:HTTP(?: error:)?|->) ?([1-5]\d\d)\b/i.exec(raw)?.[1];
    if (code?.startsWith('5')) return { kind: 'server', text: `Strobes has a problem right now (${code}). Try again in a moment.` };
    if (code) return { kind: 'other', text: raw };
    const typed = /couldn.t reach (\S+):/i.exec(raw)?.[1];
    if (/certificate|UnknownIssuer|self.signed/i.test(raw)) return { kind: 'other', text: `The certificate of ${typed ?? 'the server'} isn’t trusted, so nothing was sent.` };
    if (OFFLINE.test(raw)) return { kind: 'offline', text: typed ? `${typed} can’t be reached. Check the address and your connection.` : 'Strobes can’t be reached. Check your connection.' };
    return { kind: 'other', text: raw };
}
