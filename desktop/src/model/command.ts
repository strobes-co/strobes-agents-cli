/** Splits a command line into words, as a shell would: quotes and backslashes keep spaces. */
export function splitCommand(line: string): string[] {
    const words: string[] = [];
    let word = '';
    let isOpen = false;
    let quote = '';
    for (let i = 0; i < line.length; i += 1) {
        const c = line[i];
        if (quote) {
            if (c === quote) quote = '';
            else if (c === '\\' && quote === '"' && /["\\]/.test(line[i + 1] ?? '')) word += line[(i += 1)];
            else word += c;
        } else if (c === '"' || c === "'") {
            quote = c;
            isOpen = true;
        } else if (c === '\\' && i + 1 < line.length) {
            word += line[(i += 1)];
            isOpen = true;
        } else if (/\s/.test(c)) {
            if (isOpen) words.push(word);
            word = '';
            isOpen = false;
        } else {
            word += c;
            isOpen = true;
        }
    }
    if (isOpen) words.push(word);
    return words;
}

/** "KEY=value" lines, as people copy them; also "Key: value" for headers. */
export function parsePairs(text: string, isHeaders: boolean): { pairs: Record<string, string>; bad: string } {
    const pairs: Record<string, string> = {};
    let bad = '';
    text.split('\n').map((l) => l.trim()).filter(Boolean).forEach((line) => {
        const at = isHeaders ? line.search(/[:=]/) : line.indexOf('=');
        if (at < 1) bad ||= line;
        else pairs[line.slice(0, at).replace(/^export\s+/, '').trim()] = line.slice(at + 1).trim().replace(/^(["'])(.*)\1$/, '$2');
    });
    return { pairs, bad };
}

/** The line `splitCommand` makes these words from. */
export const joinCommand = (words: string[]): string =>
    words.map((w) => (w && !/[\s"'\\]/.test(w) ? w : `"${w.replace(/["\\]/g, '\\$&')}"`)).join(' ');

/** A name for a server from what it runs: "npx -y @acme/jira-mcp" is jira. */
export function suggestName(line: string): string {
    const clean = (s: string) => s.replace(/@[\d^~][\w.-]*$/, '').replace(/\.(py|m?js|ts|sh|exe)$/i, '')
        .replace(/[^A-Za-z0-9_-]+/g, '-').replace(/(^|[-_])(mcp|server)(?=[-_]|$)/gi, '').replace(/^[-_]+|[-_]+$/g, '').toLowerCase().slice(0, 40);
    if (/^https?:\/\//i.test(line.trim())) {
        const host = /^https?:\/\/(?:[^/@]*@)?([^/:?#]+)/i.exec(line.trim())?.[1] ?? '';
        if (/^[\d.]+$|^localhost$/.test(host)) return 'local';
        const parts = host.split('.').filter((x) => !/^(www|api|mcp|app)$/i.test(x));
        return clean(parts.length > 1 ? parts[parts.length - 2] : parts[0] ?? '');
    }
    const [command = '', ...args] = splitCommand(line);
    const base = (w: string) => w.split(/[\\/]/).pop() ?? '';
    // A program that only starts another one says nothing of which.
    const isStarter = /^(npx|uvx|uv|bunx|pnpm|node|deno|python[\d.]*|py|docker|podman|sh|bash|cmd|env)$/i.test(base(command).replace(/\.exe$/i, ''));
    const starts = ['run', 'dlx', 'exec', 'tool'];
    const word = isStarter ? args.find((a) => !a.startsWith('-') && !a.includes('=') && !starts.includes(a)) ?? '' : command;
    return clean(base(word));
}
