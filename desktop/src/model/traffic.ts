/** The HTTP history agents write down, as requests and responses. */

export interface TableRow {
    id: string;
    data: Record<string, unknown>;
    createdAt: string;
}

export interface Exchange {
    id: string;
    method: string;
    url: string;
    host: string;
    path: string;
    /** 0 when there was no answer. */
    status: number;
    ms: number | null;
    at: string;
    requestHeaders: [string, string][];
    requestBody: string;
    responseHeaders: [string, string][];
    responseBody: string;
    evidence: string;
    /** The browser it went through, or "proxy". */
    from: string;
}

const text = (v: unknown): string => (typeof v === 'string' ? v : v === null || v === undefined ? '' : String(v));

/** Written as an object, a list of pairs or of {name, value}, or lines: by who captured it. */
export function headersOf(value: unknown): [string, string][] {
    let v = value;
    if (typeof v === 'string') {
        const said = v.trim();
        if (!said) return [];
        try {
            v = JSON.parse(said);
        } catch {
            return said.split(/\r?\n/).filter((l) => l.includes(':')).map((l) => [l.slice(0, l.indexOf(':')).trim(), l.slice(l.indexOf(':') + 1).trim()]);
        }
    }
    if (Array.isArray(v)) {
        return v.flatMap((h): [string, string][] => {
            if (Array.isArray(h)) return [[text(h[0]), text(h[1])]];
            return h && typeof h === 'object' ? [[text((h as { name?: unknown }).name), text((h as { value?: unknown }).value)]] : [];
        }).filter(([name]) => name);
    }
    if (v && typeof v === 'object') return Object.entries(v).map(([name, x]) => [name, Array.isArray(x) ? x.map(text).join(', ') : text(x)]);
    return [];
}

export function toExchange({ id, data, createdAt }: TableRow): Exchange {
    const url = text(data.url);
    let [host, path] = ['', url];
    try {
        const u = new URL(url);
        host = u.host;
        path = `${u.pathname}${u.search}` || '/';
    } catch { /* As it was written, then. */ }
    const ms = Number(data.response_time_ms);
    return {
        id, url, host, path,
        method: text(data.method).toUpperCase() || 'GET',
        status: Number(data.status_code) || 0,
        ms: data.response_time_ms === null || data.response_time_ms === undefined || Number.isNaN(ms) ? null : ms,
        at: text(data.timestamp) || createdAt,
        requestHeaders: headersOf(data.request_headers),
        requestBody: text(data.request_body),
        responseHeaders: headersOf(data.response_headers),
        responseBody: text(data.body_preview ?? data.response_body),
        evidence: text(data.evidence_ref),
        from: text(data.profile),
    };
}

/** New ones first, each once. Rows keep their object, so nothing redraws for nothing. */
export function mergeRows<T extends { id: string }>(now: T[], fresh: T[]): T[] {
    const known = new Set(now.map((r) => r.id));
    const added = fresh.filter((r) => !known.has(r.id));
    return added.length ? [...added, ...now] : now;
}

/** Not a browser's own pages, like chrome://new-tab-page, which agents' tools record too. */
export const isWeb = (url: string): boolean => /^(https?|wss?):/i.test(url);

/** Rows of this computer and of the server as one: agents' own reach both, and
 *  have an id of their own in each. As many are left out as there are twice. */
export function joinRows(here: Exchange[], there: Exchange[]): Exchange[] {
    if (here.length === 0) return there;
    if (there.length === 0) return here;
    // Without parts of a second: the two may write them differently.
    const key = (e: Exchange) => `${e.at.slice(0, 19)} ${e.method} ${e.url} ${e.status}`;
    const twice = new Map<string, number>();
    here.forEach((e) => twice.set(key(e), (twice.get(key(e)) ?? 0) + 1));
    const others = there.filter((e) => {
        const n = twice.get(key(e)) ?? 0;
        if (n > 0) twice.set(key(e), n - 1);
        return n === 0;
    });
    // Both are newest first already.
    const all: Exchange[] = [];
    let [i, k] = [0, 0];
    while (i < here.length || k < others.length) {
        if (k >= others.length || (i < here.length && here[i].at.slice(0, 19) >= others[k].at.slice(0, 19))) all.push(here[i++]);
        else all.push(others[k++]);
    }
    return all;
}

/** Agents' code notes what its browser did once more when it ends, later and
 *  without headers. Where the app has that request already, its own row stays. */
export function once(rows: Exchange[]): Exchange[] {
    const isNote = (e: Exchange) => !!e.from && e.requestHeaders.length === 0;
    const key = (e: Exchange) => `${e.from} ${e.method} ${e.url} ${e.status}`;
    const seen = new Map<string, number>();
    rows.forEach((e) => !isNote(e) && e.from && seen.set(key(e), (seen.get(key(e)) ?? 0) + 1));
    if (seen.size === 0) return rows;
    // Oldest first, so that of two notes the later one is the new request.
    const gone = new Set<string>();
    for (let i = rows.length - 1; i >= 0; i--) {
        const n = isNote(rows[i]) ? seen.get(key(rows[i])) ?? 0 : 0;
        if (n > 0) {
            seen.set(key(rows[i]), n - 1);
            gone.add(rows[i].id);
        }
    }
    return gone.size ? rows.filter((e) => !gone.has(e.id)) : rows;
}

export type StatusFilter = 'all' | '2' | '3' | '4' | '5';

export function matchExchange(e: Exchange, words: string[], status: StatusFilter): boolean {
    if (status !== 'all' && Math.floor(e.status / 100) !== Number(status)) return false;
    if (words.length === 0) return true;
    const all = `${e.method} ${e.url} ${e.status}`.toLowerCase();
    return words.every((w) => all.includes(w));
}

const quote = (s: string) => `'${s.replace(/'/g, `'\\''`)}'`;
/** Set by curl itself, or true of the captured request only. */
const LEFT_OUT = new Set(['content-length', 'host', 'connection', 'accept-encoding']);

export function asCurl(e: Exchange): string {
    const parts = [`curl ${quote(e.url)}`];
    if (e.method !== 'GET' || e.requestBody) parts.push(`-X ${e.method}`);
    e.requestHeaders.filter(([n]) => !LEFT_OUT.has(n.toLowerCase()) && !n.startsWith(':')).forEach(([n, v]) => parts.push(`-H ${quote(`${n}: ${v}`)}`));
    if (e.requestBody) parts.push(`--data-raw ${quote(e.requestBody)}`);
    return parts.join(' \\\n  ');
}

/** Room for a session's headers, not for an upload. */
const MOST_ASKED = 6000;

/** A message to an agent about one request. Everything it needs is in it: an agent
 *  in the cloud doesn't have this computer's history. */
export function askAbout(e: Exchange, what: 'pentest' | 'explain' | 'task'): string {
    const curl = asCurl(e);
    const request = curl.length > MOST_ASKED ? `${curl.slice(0, MOST_ASKED)}\n# (cut)` : curl;
    // A fence longer than any in it, so the request can't end it.
    const fence = '`'.repeat(Math.max(3, ...(request.match(/`+/g) ?? []).map((t) => t.length + 1)));
    const facts = `${e.method} ${e.host}${e.path.split('?')[0]}, ${e.status ? `which answered ${e.status}` : 'which got no answer'}`;
    const block = `${fence}bash\n${request}\n${fence}`;
    switch (what) {
        case 'pentest': return `Pentest this endpoint: ${facts}. Stay on it and its parameters. Check access control, authentication, injection and input handling, and record each verified issue as a finding with evidence.\n\n${block}`;
        case 'explain': return `Explain this request: ${facts}. Say what it does, what its parameters and tokens are for, and what looks worth testing. Don't send anything yet.\n\n${block}`;
        default: return `About this request: ${facts}.\n\n${block}\n\n`;
    }
}

/** JSON on more than one line, when it is JSON. */
export function pretty(body: string): { text: string; language?: string } {
    const said = body.trim();
    if (/^[[{]/.test(said)) {
        try {
            return { text: JSON.stringify(JSON.parse(said), null, 2), language: 'json' };
        } catch { /* Cut short, perhaps. */ }
    }
    return { text: body, language: said.startsWith('<') ? 'xml' : undefined };
}
