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
