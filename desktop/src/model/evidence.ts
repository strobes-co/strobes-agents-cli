/** Evidence: what agents recorded while testing, cited in their texts by id. */

export interface Evidence {
    evidence_ref: string;
    /** http_history, code_review, network_recon, cloud_review. */
    kind: string;
    title: string | null;
    /** The whole record as markdown, for kinds without fields of their own here. */
    detail: string | null;
    fields: unknown;
    method: string | null;
    url: string | null;
    status_code: number | null;
    response_time_ms: number | null;
    timestamp: string | null;
    rendered_request: string | null;
    rendered_response: string | null;
}

/** Ids are cut from a content hash, so anything else that starts alike isn't one. */
export const REF = /\bev-[0-9a-f]{12}\b/g;

export const refsIn = (...texts: (string | null | undefined)[]): string[] => [...new Set(texts.flatMap((t) => t?.match(REF) ?? []))];

const pathOf = (url: string): string => {
    try {
        const u = new URL(url);
        return `${u.pathname}${u.search}`;
    } catch {
        return url;
    }
};
export const hostOf = (url: string | null): string => {
    try {
        return url ? new URL(url).host : '';
    } catch {
        return '';
    }
};

const KIND: Record<string, string> = { http_history: 'Request', code_review: 'Code', network_recon: 'Network probe', cloud_review: 'Cloud check' };
export const kindOf = (e: Evidence): string => KIND[e.kind] ?? 'Record';

/** What it is, on one line. The host is the same all over a finding: it is in the details. */
export const labelOf = (e: Evidence): string => (e.method && e.url ? `${e.method.toUpperCase()} ${pathOf(e.url)}` : e.title?.trim() || kindOf(e));

/** How a server's answer reads: fine, refused, broken. */
export const toneOf = (status: number | null): 'good' | 'moved' | 'refused' | 'broken' | '' =>
    !status ? '' : status >= 500 ? 'broken' : status >= 400 ? 'refused' : status >= 300 ? 'moved' : 'good';

type Node = { type: string; tagName?: string; value?: string; properties?: Record<string, unknown>; children?: Node[] };

/** For markdown: ids in what is read become <evidence-ref>. In a block of code they stay as they are. */
export function citeEvidence() {
    const walk = (node: Node): void => {
        if (!node.children || node.tagName === 'pre' || node.tagName === 'a') return;
        node.children = node.children.flatMap((child): Node[] => {
            const isCode = child.tagName === 'code' && child.children?.length === 1;
            const text = child.type === 'text' ? child.value : isCode ? child.children![0].value : undefined;
            if (text === undefined || !refsIn(text).length) {
                walk(child);
                return [child];
            }
            // Code around it stays code: `GET /x (ev-…)`.
            const plain = (value: string): Node => (isCode ? { ...child, children: [{ type: 'text', value }] } : { type: 'text', value });
            const parts: Node[] = [];
            let at = 0;
            for (const m of text.matchAll(REF)) {
                if (m.index > at) parts.push(plain(text.slice(at, m.index)));
                parts.push({ type: 'element', tagName: 'evidence-ref', properties: { id: m[0] }, children: [] });
                at = m.index + m[0].length;
            }
            if (at < text.length) parts.push(plain(text.slice(at)));
            return parts;
        });
    };
    return (tree: unknown) => walk(tree as Node);
}
