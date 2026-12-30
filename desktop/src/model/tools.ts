/** What each of the agents' tools is called, and which line says what a call does. */

export type ToolKind = 'shell' | 'code' | 'ui' | 'finding' | 'memory' | 'skill' | 'data' | 'file' | 'browser' | 'web' | 'plan' | 'agent' | 'secret' | 'other';

/** [kind, what it is called]. Tools not here are named after themselves. */
const TOOLS: Record<string, [ToolKind, string] | undefined> = {
    // No inherited names: these are looked up by whatever a server calls a tool.
    __proto__: null as never,
    workspace_execute_shell_command: ['shell', 'Shell'],
    execute_command: ['shell', 'Shell'],
    workspace_execute_code: ['code', 'Code'],
    execute_code: ['code', 'Code'],
    workspace_edit_code: ['code', 'Edited code'],
    workspace_bg_task_status: ['shell', 'Checked a background command'],
    render_ui: ['ui', 'Drew'],
    init_ui: ['ui', 'Drew'],
    create_finding: ['finding', 'Finding'],
    update_finding: ['finding', 'Updated finding'],
    update_finding_severity: ['finding', 'Changed severity'],
    update_finding_state: ['finding', 'Changed state'],
    comment_on_findings: ['finding', 'Commented'],
    fetch_strobes_bugs: ['finding', 'Looked up findings'],
    fetch_strobes_assets: ['data', 'Looked up assets'],
    create_learning: ['memory', 'Learned'],
    update_learning: ['memory', 'Updated a learning'],
    read_learning: ['memory', 'Recalled'],
    semantic_search_learnings: ['memory', 'Searched memory'],
    memory_edge: ['memory', 'Linked learnings'],
    scratchpad: ['plan', 'Notes'],
    todo: ['plan', 'Plan'],
    write_todos: ['plan', 'Plan'],
    load_skill: ['skill', 'Loaded skill'],
    search_skills: ['skill', 'Searched skills'],
    search_tools: ['skill', 'Searched tools'],
    read_from_shared_table: ['data', 'Read table'],
    write_to_shared_table: ['data', 'Wrote to table'],
    update_shared_table: ['data', 'Updated table'],
    export_shared_table_csv: ['data', 'Exported table'],
    workspace_get_meta: ['data', 'Read the workspace'],
    workspace_promote_file: ['file', 'Shared file'],
    read_tool_output: ['data', 'Read earlier output'],
    browser_init: ['browser', 'Opened a browser'],
    web_search: ['web', 'Searched the web'],
    spawn_subagent: ['agent', 'Started agents'],
    message_subagent: ['agent', 'Messaged an agent'],
    check_task_status: ['agent', 'Checked on agents'],
    request_human_input: ['plan', 'Asked you'],
    list_credentials: ['secret', 'Listed credentials'],
    create_custom_credential: ['secret', 'Saved a credential'],
    oob_register: ['web', 'Set up a callback host'],
    oob_poll: ['web', 'Checked for callbacks'],
};

export const toolKind = (name: string): ToolKind =>
    TOOLS[name]?.[0] ?? (/credential/.test(name) ? 'secret' : /browser/.test(name) ? 'browser' : /finding|bug/.test(name) ? 'finding' : /learning|memory/.test(name) ? 'memory' : 'other');

export function toolLabel(name: string): string {
    const known = TOOLS[name];
    if (known) return known[1];
    const words = name.replace(/^(workspace_|mcp__)/, '').replace(/_+/g, ' ').trim();
    return words.charAt(0).toUpperCase() + words.slice(1);
}

const str = (v: unknown): string => (typeof v === 'string' ? v : '');

/** Lines that set a cell up and say nothing of what it is for. */
const SETUP = [
    /^(import|from)\s/, /^[\w, ]+=\s*(os\.path\.(expanduser|join)|sys\.path|["']\/?[\w~./-]*\/["']?$)/, /^sys\.(path|stdout)/, /^os\.(environ|chdir)/,
    /^(try|else|finally):$/, /^[\])}'"]+,?$/, /^\w+\s*=\s*["'][~/][^"']*["']$/, /^#!/, /^[A-Z_]{1,8}\s*=\s*["'][^"']{0,80}["']$/, /^cd\s+\S+\s*$/, /^set -\w+$/,
];
const isBanner = (text: string) => !/[a-z]{3}/i.test(text);
const tidy = (text: string) => text.replace(/[=#\-*]{2,}/g, ' ').replace(/\\n/g, ' ').replace(/\s+/g, ' ').trim();

/** What a piece of code is for: in its own words, else what it can be seen to do, else its first line that does something. */
export function codeHeadline(code: string): string {
    const words = codeWords(code) || codeActions(code);
    if (words) return words;
    const lines = code.split('\n').map((l) => l.trim()).filter(Boolean);
    const doing = lines.find((l) => !l.startsWith('#') && !SETUP.some((r) => r.test(l)));
    return tidy(doing ?? lines[0] ?? '');
}

const file = (path: string): string => path.split('/').filter(Boolean).pop() ?? path;
const host = (url: string): string => url.replace(/^\w+:\/\//, '').replace(/[/?#].*$/, '');

/** Things a script can be seen to do, and how to say so. The first group, if any, names on what. */
const ACTIONS: [RegExp, (on: string) => string][] = [
    [/\.goto\(\s*f?["'](https?:\/\/[^"']+)/, (u) => `open ${host(u)}`],
    [/\.goto\(/, () => 'open a page'],
    [/\.(?:fill|type|press_sequentially)\(/, () => 'fill in a form'],
    [/\.(?:click|tap|check|select_option)\(/, () => 'click on the page'],
    [/\.captured\(/, () => 'read the captured traffic'],
    [/\.(?:screenshot|snapshot)\(/, () => 'take a picture of the page'],
    [/\.(?:cookies|storage_state)\(/, () => 'read the cookies'],
    [/\b(?:requests|httpx|session|client|http)\.(?:get|post|put|patch|delete|request|head|options)\(\s*(?:["'][A-Z]+["'],\s*)?f?["'](https?:\/\/[^"']+)/, (u) => `send requests to ${host(u)}`],
    [/\b(?:requests|httpx|session|client)\.(?:get|post|put|patch|delete|request|head|options)\(/, () => 'send requests'],
    [/\bsubprocess\.(?:run|check_output|Popen|call)\(\s*\[\s*["']([\w./-]+)/, (c) => `run ${file(c)}`],
    [/\bsubprocess\./, () => 'run a program'],
    [/\binspect\.getsource\(|\bhelp\(|\bdir\(\w/, () => 'look up how a tool works'],
    [/\bos\.(?:walk|listdir|scandir)\(|\bglob\.glob\(|\.(?:rglob|iterdir)\(/, () => 'list files'],
    [/["']([\w./-]+\.\w{1,6})["']\s*\)*\s*,\s*["'][wa]b?["']/, (p) => `write ${file(p)}`],
    [/\.write_text\(|\bjson\.dump\(/, () => 'write a file'],
    [/\bopen\([^\n]*?["']([\w./-]+\.\w{1,6})["']\s*\)/, (p) => `read ${file(p)}`],
];

/** What a script does, from the calls in it: "Read accounts.json, open example.com". Empty when none is known. */
export function codeActions(code: string): string {
    const plain = code.replace(/^\s*#.*$/gm, '');
    const found: { at: number; text: string }[] = [];
    ACTIONS.forEach(([pattern, say]) => {
        const m = pattern.exec(plain);
        const text = m && say(m[1] ?? '');
        // The particular one first: "open a page" adds nothing to "open example.com".
        const verb = (t: string) => t.toLowerCase().split(' ').slice(0, t.startsWith('send') ? 2 : 1).join(' ');
        if (m && text && !found.some((f) => verb(f.text) === verb(text))) found.push({ at: m.index, text });
    });
    const said = found.sort((a, b) => a.at - b.at).slice(0, 3).map((f) => f.text).join(', ');
    return said.charAt(0).toUpperCase() + said.slice(1);
}

/** What a script says it is for: its first comment, its description, or the title it prints. */
function codeWords(code: string): string {
    const lines = code.split('\n').map((l) => l.trim()).filter(Boolean);
    const comment = lines.slice(0, 40).find((l) => /^#\s*[A-Za-z0-9]/.test(l) && !/^#\s*(noqa|type:|pylint|-\*-)/.test(l) && !isBanner(l));
    if (comment) return tidy(comment.replace(/^#\s*(\d+[).]\s*)?/, ''));
    const doc = /^\s*(?:"""|''')\s*([^\n"']{6,})/.exec(code);
    if (doc) return tidy(doc[1]);
    const title = /(?:print|echo)\s*\(?\s*f?["'](?:\\n)?\s*[=#\-*]{2,}\s*([^"'={}]{4,80}?)\s*[=#\-*]{0,}\s*["']/.exec(code);
    return title && !isBanner(title[1]) ? tidy(title[1]) : '';
}

/** A shell line without the `cd` that every one opens with. */
const shellHeadline = (command: string): string => {
    const lines = command.split('\n').map((l) => l.trim()).filter((l) => l && !l.startsWith('#'));
    return (lines[0] ?? command).replace(/^cd\s+\S+\s*(&&|;)\s*/, '').trim() || command.trim();
};

const LANGUAGE: Record<string, string> = { python: 'Python', bash: 'Shell', sh: 'Shell', javascript: 'JavaScript', typescript: 'TypeScript' };
export const languageName = (language: string): string => LANGUAGE[language.toLowerCase()] ?? (language || 'Shell');

/** What a command is called in a list: in words where its author left some, else its first line that does something. */
export function commandTitle(code: string, language: string): { text: string; isCode: boolean } {
    if (languageName(language) === 'Shell') {
        const note = /^#\s*([A-Za-z][^\n]{5,})/.exec(code.trim());
        return note && !/^#!/.test(code.trim()) ? { text: tidy(note[1]), isCode: false } : { text: shellHeadline(code), isCode: true };
    }
    return { text: codeHeadline(code), isCode: !codeWords(code) && !codeActions(code) };
}

/** Why a command failed, as far as its output says: the error itself, not the way there. */
export function failureLine(lines: string[]): string {
    const said = lines.map((l) => stripAnsi(l).trim()).filter(Boolean);
    return [...said].reverse().find((l) => /^[\w.]*(Error|Exception|Timeout|Interrupt)\b/.test(l) || /\b(error|fatal|denied|not found|failed)\b/i.test(l)) ?? said[said.length - 1] ?? '';
}

/** Per tool, the argument that names what a call is about. */
const SUBJECT = ['title', 'credential_name', 'table_name', 'slug', 'query', 'url', 'name', 'file_path', 'path', 'title_contains', 'objective', 'message', 'comment', 'command', 'description', 'text', 'learning_id', 'relation'];

/** The line that says what a call does. */
export function toolSummary(name: string, args: unknown): string {
    if (typeof args === 'string') return toolKind(name) === 'secret' ? '' : args.split('\n')[0];
    if (!args || typeof args !== 'object') return '';
    const o = args as Record<string, unknown>;
    const kind = toolKind(name);
    if (kind === 'code') return codeHeadline(str(o.code) || str(o.new_string));
    if (kind === 'shell' && str(o.command)) return shellHeadline(str(o.command));
    if (name === 'memory_edge' && str(o.relation)) return str(o.relation).replace(/_/g, ' ');
    if (name === 'spawn_subagent' && Array.isArray(o.tasks)) return `${o.tasks.length} task${o.tasks.length === 1 ? '' : 's'}`;
    const key = SUBJECT.find((k) => str(o[k]).trim());
    if (key) return tidy(str(o[key]).split('\n').find((l) => l.trim()) ?? '');
    const target = o.target_ids ?? o.finding_id;
    return Array.isArray(target) ? target.join(', ') : typeof target === 'number' || typeof target === 'string' ? `#${target}` : '';
}

/** Nothing better than a line of the code itself is known of this call. */
export const isRawCode = (name: string, args: unknown): boolean => {
    const o = (args && typeof args === 'object' ? args : {}) as Record<string, unknown>;
    const code = str(o.code) || str(o.new_string);
    return toolKind(name) === 'code' && !!code && !codeWords(code) && !codeActions(code);
};

/** Label and subject together, for one line on its own. */
export function toolTitle(name: string, args: unknown): string {
    const summary = toolSummary(name, args);
    // A cell's own words say more than "Code"; a bare line of it says less.
    if (toolKind(name) === 'code' && summary) return isRawCode(name, args) ? 'Python script' : summary;
    return `${toolLabel(name)}${summary ? ` ${summary}` : ''}`;
}

export const stripAnsi = (text: string): string =>
    // eslint-disable-next-line no-control-regex
    text.replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/g, '').replace(/\u001b\][^\u0007]*\u0007/g, '').replace(/\r\n/g, '\n');

/** Does this read as a document, not as output? */
export function isMarkdown(text: string): boolean {
    const t = text.trimStart();
    if (!/^#{1,4} \S/.test(t)) return false;
    return /^\|[^\n]*\|\s*\n\|[\s:|-]+\|/m.test(t) || /^#{2,4} \S/m.test(t.slice(2)) || /\*\*[^*\n]+\*\*/.test(t);
}

export function parseJson(text: string): unknown {
    const t = text.trim();
    if (!/^[[{]/.test(t)) return undefined;
    try {
        return JSON.parse(t);
    } catch {
        return undefined;
    }
}
