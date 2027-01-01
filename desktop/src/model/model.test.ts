import { finished, missingIn, move as moveItem, newWorkflow, otherHead, skillText, slugOf, spoken, variablesIn } from './library';
import { asCurl, askAbout, headersOf, isWeb, joinRows, matchExchange, mergeRows, once, toExchange } from './traffic';
import { describe, expect, it } from 'vitest';
import type { Approval, Asset, Finding, SavedEvent, Thread } from '../api';
import { assetName, assetType, findingsOn, sortAssets } from './assets';
import { joinCommand, parsePairs, splitCommand, suggestName } from './command';
import { explain } from './errors';
import { workflowNow, byPurpose, familiesOf, fits, usual, workspaceName } from './launch';
import { citeEvidence, labelOf, refsIn, toneOf, type Evidence } from './evidence';
import { buildFeed } from './feed';
import { groupTasks, listRequests, openState, shortAge, tasksSentence } from './tasks';
import { isFilled, MARKET, RETURN_ADDRESS, startValues, withScheme } from './market';
import { appendLive, buildTranscript, mergeEvents, nextAfterSeq, pruneLive, splitWork, stepsSummary, toTurns } from './transcript';
import { codeActions, codeHeadline, commandTitle, isRawCode, failureLine, isMarkdown, stripAnsi, toolSummary, toolTitle } from './tools';

let seq = 0;
const ev = (type: string, payload: Record<string, unknown> = {}, more: Partial<SavedEvent> = {}): SavedEvent => {
    seq += 1;
    return { id: `e${seq}`, seq, ts: null, type, actor: 'agent', agentName: 'Main', taskId: null, payload, ...more };
};
const build = (...events: SavedEvent[]) => buildTranscript(mergeEvents(new Map(), events));
const thread = (id: string, status: string): Thread => ({
    id, status, title: `Task: ${id}`, created_at: '2026-01-01T00:00:00Z', updated_at: '2026-01-02T00:00:00Z',
});
const approval = (id: string, thread_id: string): Approval => ({ id, thread_id, module: 'assets', summary: `Create ${id}`, created_at: null });

describe('starting a workflow', () => {
    const t = (slug: string, name: string) => ({ slug, name, description: '', version: '1', phaseCount: 1, requiredVariables: ['target'], phases: [] });
    it('takes a workflow in three depths, or for three clouds, as one', () => {
        const all = familiesOf([t('web-app-pentest-deep', 'Web App Pentest — Deep'), t('web-app-pentest-fast', 'Web App Pentest — Fast'), t('web-app-pentest-standard', 'Web App Pentest — Standard'), t('cloud-review', 'AWS'), t('gcp-cloud-review', 'GCP'), t('red-team', 'Red Team'), t('custom:my-fast', 'Mine - Fast')]);
        expect(all.map((f) => [f.id, f.name, f.variants.map((v) => v.label).join()])).toEqual([
            ['web-app-pentest', 'Web App Pentest', 'Fast,Standard,Deep'], ['cloud', 'Cloud Security Review', 'AWS,Google Cloud'], ['red-team', 'Red Team', 'Red Team'], ['custom:my-fast', 'Mine - Fast', 'Mine - Fast'],
        ]);
        expect(all.map((f) => usual(f).label)).toEqual(['Standard', 'AWS', 'Red Team', 'Mine - Fast']);
    });
    it('knows a target by its look', () => {
        const looks: Record<string, string | null> = {
            'https://app.example.com/login': 'web-app-pentest', 'example.com': 'web-app-pentest', 'localhost:3000': 'web-app-pentest', 'https://api.example.com/v1': 'api-security-testing', 'https://example.com/openapi.json': 'api-security-testing',
            'https://github.com/acme/portal': 'code-review', 'git@git.acme.com:x/y.git': 'code-review', '10.0.0.0/24': 'network-internal-pentest', '172.20.1.5': 'network-internal-pentest', '172.32.0.0/24': 'network-external-pentest', '8.8.8.8': 'network-external-pentest', '*.example.com': 'network-external-pentest',
            'com.example.app': 'mobile-app-pentest', 'https://play.google.com/store/apps/details?id=x': 'mobile-app-pentest', '': null, 'our portal': null,
        };
        for (const [target, kind] of Object.entries(looks)) expect([target, fits(target)]).toEqual([target, kind]);
    });
    it('lists them by purpose, and leaves none out', () => {
        const all = familiesOf(['red-team', 'code-remediation', 'custom:x', 'something-new', 'code-review-fast', 'code-review-deep'].map((slug) => t(slug, slug)));
        expect(byPurpose(all).map((g) => [g.label, g.families.map((f) => f.id).join()])).toEqual([['Test', 'red-team'], ['Review', 'code-review'], ['Fix', 'code-remediation'], ['Yours', 'custom:x'], ['Other', 'something-new']]);
    });
    it('says what a workflow waits for', () => {
        const at = (w: object) => workflowNow({ status: 'pending', ...w });
        expect([at({}), at({ setupThreadId: 's', setupStatus: 'running' }), at({ setupThreadId: 's', setupStatus: 'failed' }), at({ status: 'paused', isAway: true }), at({ status: 'paused' }), at({ status: 'running' })]).toEqual([
            'Waiting to start', 'Setting up the workspace first', 'Waiting for the workspace to be set up', 'Paused while its computer was away', 'Paused', null,
        ]);
    });
    it('names the workspace after it', () => {
        expect(workspaceName('https://app.example.com/?a=1', 'Web app')).toBe('app.example.com · Web app');
        expect(workspaceName('git@github.com:acme/portal.git', 'Source code')).toBe('acme/portal · Source code');
        expect(workspaceName('', '')).toBe('New workspace');
    });
});

describe('transcript', () => {
    it('pairs a call with its result, also when saved out of order', () => {
        const start = ev('tool.start', { callId: 'c', toolName: 'execute_command', arguments: { command: 'id' } });
        const out = ev('tool.output', { callId: 'c', toolName: 'execute_command', result: 'root', durationMs: 5 });
        const { items } = build(out, start);
        expect(items).toHaveLength(1);
        expect(items[0]).toMatchObject({ kind: 'tool', state: 'done', args: { command: 'id' }, result: 'root', ms: 5 });
    });

    it('opens whatever shape an event has', () => {
        const odd: unknown[] = [null, 0, 'x', [], [null], { a: null }, { fields: {} }, { fields: [null, 1, { options: [null] }] }, { nodes: [null], ui_id: 4 }];
        const keys = ['formSchema', 'result', 'arguments', 'text', 'callId', 'interruptId', 'approvalId', 'title', 'toolName', 'name', 'error', 'taskId'];
        const types = ['interrupt.requested', 'tool.start', 'tool.output', 'tool.failed', 'approval.requested', 'task.started', 'artifact.ready', 'message.created', 'run.failed', ''];
        const events = types.flatMap((t) => keys.flatMap((k) => odd.map((v) => ev(t, { interruptId: 'i', approvalId: 'a', callId: `${k}${JSON.stringify(v)}`, toolName: 'render_ui', [k]: v }))));
        events.push(ev(null as unknown as string), { ...ev('tool.start'), payload: null as unknown as Record<string, unknown> });
        const last = ev('message.created', { text: 'still here' }, { actor: 'user' });
        const all = build(...events, last);
        expect(all.items.at(-1)).toMatchObject({ kind: 'user', text: 'still here' });
        expect(() => toTurns(all.items)).not.toThrow();
        // The question itself is still asked.
        expect(build(ev('interrupt.requested', { interruptId: 'q', formSchema: { fields: { a: 1 } } })).question?.fields).toHaveLength(1);
    });

    it('keeps a sub-agent apart from the conversation', () => {
        const sub = { taskId: 'task_1', agentName: 'Web Pentest Agent' };
        const { items } = build(
            ev('message.created', { text: 'go' }, { actor: 'user' }),
            ev('task.started', { title: 'Supervising' }, { taskId: 'supervisor' }),
            ev('task.started', { title: 'Test login' }, sub),
            ev('tool.start', { callId: 'x', toolName: 'browser_open', arguments: { url: 'https://a' } }, sub),
            ev('message.segment.completed', { text: 'Done' }, sub),
            ev('task.completed', { title: 'Test login' }, sub),
        );
        expect(items.map((i) => i.kind)).toEqual(['user', 'agent']);
        expect(items[1]).toMatchObject({ name: 'Web Pentest Agent', title: 'Test login', state: 'done' });
        expect(items[1].kind === 'agent' && items[1].items).toHaveLength(2);
    });

    it('asks a question until it is answered', () => {
        const ask = ev('interrupt', {
            status: 'requested', interruptId: 'i', title: 'Method?',
            formSchema: { fields: [{ key: 'm', type: 'select', options: ['a', { value: 'b', label: 'B' }] }] },
        });
        const open = build(ask);
        expect(open.question?.fields[0].options).toEqual([{ label: 'a', value: 'a' }, { label: 'B', value: 'b' }]);
        expect(build(ask, ev('interrupt', { status: 'responded', interruptId: 'i' })).question).toBeUndefined();
        expect(build(ask, ev('run.canceled')).question).toBeUndefined();
        // A run that parks on its question also ends; the question stays.
        expect(build(ask, ev('run.completed')).question).toBeDefined();
    });

    it('ends what was cut off with its run', () => {
        const { items } = build(ev('tool.start', { callId: 'c', toolName: 'x' }), ev('run.failed', { error: 'boom' }));
        expect(items).toMatchObject([{ state: 'failed' }, { kind: 'note', text: 'boom' }]);
    });

    it('merges overlapping reads and keeps identity when nothing is new', () => {
        const a = ev('run.started');
        const first = mergeEvents(new Map(), [a]);
        expect(mergeEvents(first, [a])).toBe(first);
        expect(nextAfterSeq(first)).toBe(Math.max(0, a.seq - 250));
    });

    it('collects what an agent draws, and marks commands that failed', () => {
        const ui = (nodes: unknown[]) => ev('tool.output', { callId: `u${seq}`, toolName: 'render_ui', result: { ui_id: 'a', nodes } });
        const { items } = build(ui([1]), ui([2]), ev('tool.output', { callId: 'f', toolName: 'execute_command', result: { success: false } }));
        expect(items).toMatchObject([{ kind: 'ui', nodes: [1, 2] }, { kind: 'tool', state: 'failed' }]);
    });
});

describe('turns', () => {
    it('folds what was done between messages', () => {
        const tool = (id: string, toolName: string) => ev('tool.output', { callId: id, toolName, result: 'x' });
        const { items } = build(
            ev('message.created', { text: 'go' }, { actor: 'user' }),
            ev('thinking.completed', { text: 'hm' }), tool('1', 'execute_command'), tool('2', 'load_skill'),
            ev('message.segment.completed', { text: 'Done' }), tool('3', 'execute_code'),
            ev('message.created', { text: 'more' }, { actor: 'user' }),
        );
        const turns = toTurns(items);
        expect(turns.map((t) => t.kind)).toEqual(['user', 'agent', 'user']);
        const blocks = turns[1].kind === 'agent' ? turns[1].blocks : [];
        expect(blocks.map((b) => b.kind)).toEqual(['steps', 'text', 'steps']);
        expect(blocks[0].kind === 'steps' && stepsSummary(blocks[0].steps)).toBe('Ran 1 command and 1 other step');
    });
});

describe('what a call is for', () => {
    it('looks past the setup of a cell', () => {
        expect(codeHeadline('import os, json\nWS=os.path.expanduser("~/.strobes/workspace")\nd=json.load(open(x))')).toBe('d=json.load(open(x))');
        expect(codeHeadline('WS="/opt/x/.strobes/workspace"\n# ---- \n# Which routes deny the guest?\nx=1')).toBe('Which routes deny the guest?');
        expect(codeHeadline('import os\nprint("=== java-services subdirs ===")\nf()')).toBe('java-services subdirs');
        expect(codeHeadline('')).toBe('');
    });
    it('names calls', () => {
        expect(toolSummary('execute_command', { command: 'cd ~/.strobes/workspace && ls recon/' })).toBe('ls recon/');
        expect(toolTitle('load_skill', { slug: 'api-pentest' })).toBe('Loaded skill api-pentest');
        expect(toolTitle('some_new_tool', { limit: 3 })).toBe('Some new tool');
    });
    it('tells documents from output', () => {
        expect(isMarkdown('# Scope\n\n## In\n- a')).toBe(true);
        expect(isMarkdown('# comment\nx = 1')).toBe(false);
        expect(stripAnsi('\u001b[32mok\u001b[0m')).toBe('ok');
    });
});

describe('a finished turn', () => {
    it('keeps the answer and folds the way there', () => {
        const turns = toTurns(build(
            ev('message.segment.completed', { text: 'Let me look' }), ev('tool.output', { callId: '1', toolName: 'execute_code', result: 'x' }),
            ev('approval.requested', { approvalId: 'p', summary: 'Create' }), ev('message.segment.completed', { text: 'The answer' }),
            ev('tool.output', { callId: '2', toolName: 'scratchpad', result: 'x' }),
        ).items);
        const blocks = turns[0].kind === 'agent' ? turns[0].blocks : [];
        const kinds = (pending: string[]) => splitWork(blocks, new Set(pending)).shown.map((b) => b.kind);
        expect(kinds([])).toEqual(['text']);
        expect(kinds(['p'])).toEqual(['approval', 'text']);
    });
});

describe('live text', () => {
    it('grows per writer and gives way to the saved message', () => {
        let live = appendLive([], { taskId: '', thinking: false, text: 'Hel' });
        live = appendLive(live, { taskId: '', thinking: false, text: 'lo' });
        live = appendLive(live, { taskId: 't', thinking: false, text: 'Other' });
        expect(live).toHaveLength(2);
        expect(pruneLive(live, [ev('message.segment.completed', { text: 'Hello' })])).toMatchObject([{ text: 'Other' }]);
        expect(pruneLive(live, [ev('run.started')])).toBe(live);
    });
});

describe('the marketplace', () => {
    const way = (id: string, w: string) => MARKET.find((m) => m.id === id)!.ways.find((x) => x.id === w)!;
    const filled = { token: ' t0k ', url: 'http://127.0.0.1:9876/mcp', clientId: 'id', clientSecret: 's3', cloud: 'us-2', org: 'acme.okta.com/', scopes: 'okta.users.read' };

    it('makes entries that run, over encrypted or local addresses, in fixed versions', () => {
        for (const item of MARKET) {
            expect(item.id).toMatch(/^[a-z]+$/);
            for (const w of item.ways) {
                const e = w.entry(filled, false) as { url?: string; command?: string; args?: string[] };
                if (e.url) expect(e.url).toMatch(/^(https:\/\/|http:\/\/127\.0\.0\.1:)/);
                else expect(e.args!.some((a) => /^[\w-]+==\d/.test(a))).toBe(true);
                expect(w.link?.url ?? 'https://x').toMatch(/^https:/);
            }
            expect(item.docs).toMatch(/^https:/);
        }
    });

    it('starts read-only where there is a choice', () => {
        expect(way('github', 'token').entry(filled, false)).toMatchObject({ url: 'https://api.githubcopilot.com/mcp/readonly', headers: { Authorization: 'Bearer t0k' } });
        expect(way('github', 'token').entry(filled, true)).toMatchObject({ url: 'https://api.githubcopilot.com/mcp/' });
        expect(way('crowdstrike', 'client').entry(filled, false)).toMatchObject({ env: { FALCON_MCP_READ_ONLY: 'true', FALCON_BASE_URL: 'https://api.us-2.crowdstrike.com' } });
        expect(way('wiz', 'browser').entry({}, false)).toMatchObject({ oauth: { scopes: 'read:all offline_access' } });
        expect(way('okta', 'browser').fields.find((f) => f.key === 'scopes')!.initial).not.toContain('manage');
    });

    it('asks for what is needed and no more', () => {
        const hosted = way('crowdstrike', 'browser');
        expect(isFilled(hosted, startValues(hosted))).toBe(false);
        expect(isFilled(hosted, { ...startValues(hosted), clientId: 'x' })).toBe(true);
        expect(hosted.entry({ cloud: 'eu-1', clientId: 'x', clientSecret: '' }, false)).toEqual({ type: 'http', url: 'https://mcp.eu-1.crowdstrike.com/v1', oauth: { clientId: 'x' } });
        expect(withScheme(' acme.okta.com/ ')).toBe('https://acme.okta.com');
        expect(RETURN_ADDRESS).toBe('http://127.0.0.1:41957/callback');
    });
});

describe('assets', () => {
    const asset = (id: number, name: string, target: string | null, type = 1): Asset => ({ id, name, target, type, typeLabel: type > 7 ? `Type ${type}` : 'Web', sensitivity: 2, sensitivityLabel: 'Medium', created: null });
    const finding = (id: number, on: string | null, severity: number) => ({ id, title: `f${id}`, severity, severity_label: '', state_label: '', cvss: null, asset: on, description: '', mitigation: '', created: null }) as Finding;

    it('come with what was found on them, the worst first', () => {
        const all = [asset(1, 'Quiet', 'https://quiet'), asset(2, 'Shop', 'https://shop'), asset(3, 'repo', null)];
        const found = [finding(1, 'https://shop', 2), finding(2, 'https://shop', 5), finding(3, 'repo', 3), finding(4, null, 5), finding(5, 'Shop', 4)];
        expect(findingsOn(all[1], found).map((f) => f.id)).toEqual([2, 1]);
        expect(sortAssets(all, found).map((a) => a.asset.id)).toEqual([2, 3, 1]);
    });

    it('are named, whatever is missing', () => {
        expect([asset(1, 'a', 'b'), asset(1, '', 'b'), asset(7, ' ', null)].map(assetName)).toEqual(['a', 'b', 'Asset 7']);
        expect([1, 24, 77].map((t) => assetType(asset(1, 'x', null, t)))).toEqual(['Web', 'Virtual machine', 'Other']);
    });
});

describe('evidence', () => {
    const [a, b] = ['ev-4177d6f32c5a', 'ev-60591b17bc7f'];
    const el = (tagName: string, ...children: unknown[]) => ({ type: 'element', tagName, children });
    const say = (value: string) => ({ type: 'text', value });

    it('finds each id once, in order, and nothing that only looks alike', () => {
        expect(refsIn(`x (${b}), ${a} and ${b}`, undefined, 'sai-ev-b9 ev-123 ev-4177d6f32c5a99')).toEqual([b, a]);
    });

    it('is linked where it is cited, but not inside a block of code', () => {
        const tree = el('root', el('p', say(`Sent (${a}).`), el('code', say(b)), el('code', say(`GET /x ${b}`))), el('pre', el('code', say(a))));
        citeEvidence()(tree);
        expect(JSON.stringify(tree)).toBe(JSON.stringify(el('root',
            el('p', say('Sent ('), { type: 'element', tagName: 'evidence-ref', properties: { id: a }, children: [] }, say(').'),
                { type: 'element', tagName: 'evidence-ref', properties: { id: b }, children: [] },
                el('code', say('GET /x ')), { type: 'element', tagName: 'evidence-ref', properties: { id: b }, children: [] }),
            el('pre', el('code', say(a))))));
    });

    it('is called by what was sent, or by its title', () => {
        const e = { kind: 'http_history', method: 'post', url: 'https://a.example.com/v1/x?y=1', title: 't' } as Evidence;
        expect(labelOf(e)).toBe('POST /v1/x?y=1');
        expect(labelOf({ ...e, kind: 'code_review', method: null, url: null, title: 'auth.py:12' })).toBe('auth.py:12');
        expect([200, 302, 403, 500, null].map(toneOf)).toEqual(['good', 'moved', 'refused', 'broken', '']);
    });
});

describe('commands in the list', () => {
    it('are called by what they are for', () => {
        expect(commandTitle('import os, json\n# 2. Count the routes\nprint(1)', 'python')).toEqual({ text: 'Count the routes', isCode: false });
        expect(commandTitle('import strobes_pt as s\npage = s.browser("app").goto(url)', 'python')).toEqual({ text: 'Open a page', isCode: false });
        expect(commandTitle('import os\nallcaps=[]', 'python')).toEqual({ text: 'allcaps=[]', isCode: true });
        expect(commandTitle('cd ~/ws && nmap -sV 10.0.0.4', 'bash')).toEqual({ text: 'nmap -sV 10.0.0.4', isCode: true });
        expect(commandTitle('# Look for open ports\nnmap 10.0.0.4', 'bash')).toEqual({ text: 'Look for open ports', isCode: false });
        expect(commandTitle('import os', 'python').text).toBe('import os');
    });

    it('are read for what they do when their author says nothing', () => {
        expect(codeActions('accts=json.load(open(os.path.join(WS,"auth","accounts.json")))\np.goto("https://shop.example.com/login?x=1")\np.fill("#u", accts[0])\np.click("#go")')).toBe('Read accounts.json, open shop.example.com, fill in a form');
        expect(codeActions('for root,d,fs in os.walk(WS):\n    print(root)')).toBe('List files');
        expect(codeActions('print(inspect.getsource(s.browser.Page.captured)[:1500])')).toBe('Look up how a tool works');
        expect(codeActions('r = requests.post("https://api.example.com/v1/x", json={})\nopen("out/r.json", "w").write(r.text)')).toBe('Send requests to api.example.com, write r.json');
        expect(codeActions('# requests.get("https://a.b")\nx = 1')).toBe('');
        expect(isRawCode('workspace_execute_code', { code: 'x = 1' })).toBe(true);
        expect(toolTitle('workspace_execute_code', { code: 'x = 1' })).toBe('Python script');
    });

    it('say why they failed', () => {
        expect(failureLine(['Traceback (most recent call last):', '  File "x", line 1', 'ModuleNotFoundError: No module named requests', ''])).toBe('ModuleNotFoundError: No module named requests');
        expect(failureLine(['bash: foo: command not found', 'done'])).toBe('bash: foo: command not found');
        expect(failureLine([])).toBe('');
    });
});

describe('a run that replaces a stopped one', () => {
    const E = (seq: number, runId: string, type: string, payload: Record<string, unknown> = {}) => ({ id: `y${seq}`, seq, ts: '2026-01-01T00:00:00Z', type, actor: 'system', agentName: null, taskId: null, runId, payload });

    it('is not ended by the late end of the stopped one', () => {
        const list = [E(1, 'a', 'run.started'), E(2, 'a', 'run.canceled'), E(3, 'b', 'run.created'), E(4, 'b', 'run.started'), E(5, 'b', 'preflight', { status: 'started' }), E(6, 'b', 'tool.start', { callId: 'c', toolName: 'x' }), E(7, 'a', 'run.completed', { status: 'canceled' })];
        const t = buildTranscript(mergeEvents(new Map(), list));
        expect([t.isGoing, t.isPlanning]).toEqual([true, true]);
        expect(t.items.find((i) => i.kind === 'tool')).toMatchObject({ state: 'running' });
        const over = buildTranscript(mergeEvents(new Map(), [...list, E(8, 'b', 'run.completed', { status: 'completed' })]));
        expect([over.isGoing, over.isPlanning]).toEqual([false, false]);
    });

    it('what the open task does, when its sources disagree', () => {
        const now = (running: boolean | null, isGoing: boolean, asks = false) => ({ running, isGoing, asks });
        expect(openState('running', now(false, true))).toBe('running');
        expect(openState('running', now(false, false))).toBe('done');
        // Just started: the list doesn't have it yet.
        expect(openState('idle', now(null, true))).toBe('running');
        expect(openState('idle', now(true, false))).toBe('running');
        expect(openState('idle', now(null, false))).toBe('idle');
        // Its last event was never saved: the list knows it ended.
        expect(openState('failed', now(null, true))).toBe('failed');
        expect(openState('done', now(false, true))).toBe('done');
        expect(openState('running', now(true, true, true))).toBe('waiting');
    });
});

describe('a run the server paused', () => {
    const E = (seq: number, type: string, payload: Record<string, unknown> = {}) => ({ id: `z${seq}`, seq, ts: '2026-01-01T00:00:00Z', type, actor: 'system', agentName: null, taskId: null, runId: 'r1', payload });
    const start = [E(1, 'run.started'), E(2, 'preflight', { status: 'started' }), E(3, 'preflight', { status: 'completed', plan: '1. Sign in', steps: 5 })];
    const pause = E(4, 'run.completed', { status: 'interrupted', metrics: { paused_reason: 'stale', silent_minutes: 48, paused_at: '2026-01-01T01:00:00Z' } });
    const read = (list: ReturnType<typeof E>[]) => buildTranscript(mergeEvents(new Map(), list));

    it('says so, and shows the plan', () => {
        const t = read([...start, pause]);
        expect(t.paused).toEqual({ runId: 'r1', at: '2026-01-01T01:00:00Z', silentMinutes: 48 });
        expect(t.isGoing).toBe(false);
        expect(t.items).toEqual([{ kind: 'plan', key: 'z3', text: '1. Sign in', steps: 5 }]);
    });

    it('is over once something comes after it', () => {
        const t = read([...start, pause, E(5, 'thinking.completed', { text: 'On with it' })]);
        expect(t.paused).toBeUndefined();
        expect(t.isGoing).toBe(true);
    });

    it('is not one that waits for an answer, or that ended', () => {
        expect(read([...start, E(4, 'run.completed', { status: 'interrupted', metrics: { paused_reason: 'awaiting_input' } })]).paused).toBeUndefined();
        expect(read([...start, E(4, 'run.completed', { status: 'completed' })]).paused).toBeUndefined();
    });
});

describe('tasks', () => {
    const threads = [thread('a', 'running'), thread('b', 'completed'), thread('c', 'queued'), thread('d', 'interrupted')];

    it('groups by what is going on; an open approval waits whatever the run says', () => {
        const g = groupTasks(threads, [approval('p', 'b')]);
        expect(g.active.map((t) => [t.id, t.state])).toEqual([['a', 'running'], ['b', 'waiting'], ['d', 'waiting']]);
        expect(tasksSentence(g)).toBe('1 task running, 2 waiting for you and 1 up next.');
        expect(tasksSentence(groupTasks([], []))).toBe('Nothing is running right now.');
    });

    it('lists one request per task', () => {
        const r = listRequests(threads, [approval('p', 'b'), approval('q', 'a'), approval('r', 'a')]);
        expect(r.map((x) => [x.threadId, x.title, x.approvalId])).toEqual([
            ['b', 'Create p', 'p'],
            ['a', 'Approve 2 actions', undefined],
            ['d', 'Paused until you look at it', undefined],
        ]);
    });

    it('ages', () => {
        const now = Date.parse('2026-01-03T00:00:00Z');
        expect(shortAge('2026-01-02T23:54:00Z', now)).toBe('6m');
        expect(shortAge('2026-01-01T00:00:00Z', now)).toBe('2d');
        expect(shortAge(null, now)).toBe('');
    });
});

describe('feed', () => {
    it('groups neighbours, newest last', () => {
        const f = (id: number, created: string) => ({ id, created }) as Finding;
        const done = { id: 't', title: 'T', state: 'done' as const, since: '2026-01-01T05:00:00Z' };
        const feed = buildFeed([f(1, '2026-01-01T10:00:00Z'), f(2, '2026-01-01T09:00:00Z')], [done]);
        expect(feed.map((e) => [e.kind, e.items.length])).toEqual([['finished', 1], ['findings', 2]]);
    });
});

describe('adding a server', () => {
    it('splits a command as a shell does', () => {
        expect(splitCommand(`npx -y "@a/b c" --x='1 2' a\\ b ""`)).toEqual(['npx', '-y', '@a/b c', '--x=1 2', 'a b', '']);
        expect(splitCommand('  ')).toEqual([]);
    });
    it('shows a command as it can be typed again', () => {
        for (const words of [['npx', '-y', '@a/b'], ['a b', "it's", '', 'say "hi"', 'C:\\\\x y'], ['•••']]) expect(splitCommand(joinCommand(words))).toEqual(words);
    });
    it('suggests a name', () => {
        const names = { 'npx -y @acme/jira-mcp@1.2.0 --port 9': 'jira', 'uvx mcp-server-fetch': 'fetch', 'python3 /opt/tools/scope_server.py': 'scope', '/usr/local/bin/burp-mcp': 'burp', 'docker run -i --rm ghcr.io/github/github-mcp-server': 'github',
            'https://mcp.linear.app/mcp': 'linear', 'https://api.example.co/v1/mcp?key=x': 'example', 'http://localhost:8080/mcp': 'local', 'http://127.0.0.1:1/mcp': 'local', '': '', 'npx': '' };
        for (const [line, name] of Object.entries(names)) expect([line, suggestName(line)]).toEqual([line, name]);
    });
    it('reads variables and headers as they are copied', () => {
        expect(parsePairs('export A=b=c\n\nD="e f"', false)).toEqual({ pairs: { A: 'b=c', D: 'e f' }, bad: '' });
        expect(parsePairs('Authorization: Bearer a:b', true).pairs).toEqual({ Authorization: 'Bearer a:b' });
        expect(parsePairs('oops', false).bad).toBe('oops');
    });
});

describe('errors', () => {
    it('says what a person can do about it', () => {
        const kind = (raw: string) => explain(raw).kind;
        expect(kind('HTTP 401: Incorrect authentication credentials.')).toBe('expired');
        expect(kind('Couldn\'t connect to the task: HTTP error: 401 Unauthorized')).toBe('expired');
        expect(kind('GET /v1/x timed out or failed to connect: error sending request for url (https://a.test/x)')).toBe('offline');
        expect(kind('HTTP 503: upstream')).toBe('server');
        expect(explain('GET https://a.test/x -> 502 Bad Gateway').text).toContain('502');
        // Reached, whatever it says; and what was typed is named.
        for (const said of ['HTTP 409: The sandbox timed out', 'HTTP 400: Certificate file is required']) expect(explain(said)).toEqual({ kind: 'other', text: said });
        expect(explain('couldn\'t reach https://strobes.acme.test: error sending request for url (x): client error (Connect): invalid peer certificate: UnknownIssuer').text).toContain('certificate of https://strobes.acme.test');
        expect(explain('couldn\'t reach https://ap.strobes.co: error sending request for url (x): dns error').text).toContain('https://ap.strobes.co can’t be reached');
        // Its own words stay, and a number isn't always a status.
        for (const own of ['Budget exceeded', 'HTTP 403: You can\'t approve here', 'Task 401 is gone.', 'a.png is over 25 MB.']) expect(explain(own)).toEqual({ kind: 'other', text: own });
        expect(explain('error sending request for url (https://a.test/organizations/123/x)').text).not.toContain('a.test');
    });
});

describe('traffic', () => {
    const row = (data: Record<string, unknown>) => toExchange({ id: '1', createdAt: '2026-01-01T00:00:00Z', data });

    it('reads headers however they were written', () => {
        expect(headersOf('{"A":"1","B":["2","3"]}')).toEqual([['A', '1'], ['B', '2, 3']]);
        expect(headersOf('[["A","1"],{"name":"B","value":"2"}]')).toEqual([['A', '1'], ['B', '2']]);
        expect(headersOf('Host: a.example:8080\nX: y')).toEqual([['Host', 'a.example:8080'], ['X', 'y']]);
        expect(headersOf('')).toEqual([]);
        expect(headersOf(null)).toEqual([]);
    });

    it('splits an address, and leaves a strange one alone', () => {
        const e = row({ method: 'post', url: 'https://a.example/x?y=1', status_code: '201', response_time_ms: 0 });
        expect([e.method, e.host, e.path, e.status, e.ms]).toEqual(['POST', 'a.example', '/x?y=1', 201, 0]);
        expect(row({ url: 'not an address' }).path).toBe('not an address');
        expect(row({}).ms).toBeNull();
    });

    it('adds what is new, once', () => {
        const [a, b, c] = [{ id: 'a' }, { id: 'b' }, { id: 'c' }];
        const now = [b, c];
        expect(mergeRows(now, [a, b])).toEqual([a, b, c]);
        expect(mergeRows(now, [b, c])).toBe(now);
    });

    it('leaves out the browser’s own pages', () => {
        expect(['https://a.example', 'HTTP://b', 'chrome://new-tab-page/x', 'data:text/html,x', ''].map(isWeb)).toEqual([true, true, false, false, false]);
    });

    it('joins two lists without showing one request twice', () => {
        const e = (id: string, at: string, url: string) => toExchange({ id, createdAt: at, data: { url, status_code: 200, timestamp: at } });
        const here = [e('h3', '2026-01-01T00:00:03Z', 'a'), e('h2', '2026-01-01T00:00:01Z', 'x'), e('h1', '2026-01-01T00:00:01Z', 'x')];
        const there = [e('t4', '2026-01-01T00:00:04Z', 'cloud'), e('t2', '2026-01-01T00:00:01.120Z', 'x'), e('t0', '2025-12-31T00:00:00Z', 'old')];
        expect(joinRows(here, there).map((r) => r.id)).toEqual(['t4', 'h3', 'h2', 'h1', 't0']);
        expect(joinRows([], there)).toBe(there);
        expect(joinRows(here, [])).toBe(here);
    });

    it('shows once what an agent’s code notes again', () => {
        const e = (id: string, from: string, headers: string) => toExchange({ id, createdAt: '', data: { url: 'https://a.example/', status_code: 200, profile: from, request_headers: headers } });
        const own = '{"Accept":"*/*"}';
        const ids = (rows: ReturnType<typeof e>[]) => once(rows).map((r) => r.id);
        expect(ids([e('note', 'default', '{}'), e('own', 'default', own)])).toEqual(['own']);
        // Two requests, of which the app saw one; another browser; no app.
        expect(ids([e('n2', 'default', '{}'), e('n1', 'default', '{}'), e('own', 'default', own)])).toEqual(['n2', 'own']);
        expect(ids([e('other', 'admin', '{}'), e('own', 'default', own)])).toEqual(['other', 'own']);
        expect(ids([e('n1', 'default', '{}')])).toEqual(['n1']);
    });

    it('asks an agent about a request, whole', () => {
        const e = toExchange({ id: '1', createdAt: '', data: { method: 'POST', url: 'https://a.example/users?id=1', status_code: 200, request_headers: '{"Authorization":"Bearer t"}', request_body: 'x```y' } });
        const text = askAbout(e, 'pentest');
        expect(text).toContain('POST a.example/users, which answered 200');
        expect(text).toContain('Bearer t');
        expect(text).toContain('````bash');
        expect(askAbout({ ...e, requestBody: 'z'.repeat(20000) }, 'task').length).toBeLessThan(6500);
        expect(askAbout({ ...e, status: 0 }, 'explain')).toContain('got no answer');
    });

    it('filters by words and status', () => {
        const e = row({ method: 'GET', url: 'https://a.example/admin', status_code: 403 });
        expect(matchExchange(e, ['admin', 'get'], '4')).toBe(true);
        expect(matchExchange(e, [], '2')).toBe(false);
        expect(matchExchange(e, ['other'], 'all')).toBe(false);
    });

    it('writes a command that can’t break out of its quotes', () => {
        const e = row({ method: 'POST', url: "https://a.example/'$(id)", request_headers: '{"X-A":"b","Content-Length":"3"}', request_body: "it's" });
        expect(asCurl(e)).toBe("curl 'https://a.example/'\\''$(id)' \\\n  -X POST \\\n  -H 'X-A: b' \\\n  --data-raw 'it'\\''s'");
    });
});

describe('skills and workflows', () => {
    it('keeps what the form doesn’t show', () => {
        const was = '---\nname: a\ndescription: |\n  two\n  lines\nallowed-tools: x y\nmetadata:\n  a: 1\n---\n\n# Hi';
        const rest = otherHead(was);
        expect(rest).toBe('allowed-tools: x y\nmetadata:\n  a: 1');
        expect(skillText({ name: 'A: b', description: 'say "hi"\nagain', instructions: '# Hi', rest })).toBe('---\nname: "A: b"\ndescription: "say \\"hi\\" again"\nallowed-tools: x y\nmetadata:\n  a: 1\n---\n\n# Hi\n');
        expect(slugOf('  My Skill, v2! ')).toBe('my-skill-v2');
    });

    it('gives new parts a key and leaves the others theirs', () => {
        const spec = finished({ name: ' W ', description: '', required_variables: [], extra: 1, phases: [
            { key: 'recon', name: 'Recon', order: 5, tasks: [{ key: 'a', title: 'Old', instructions: 'x', kind: 'agent' }] },
            { key: '', name: 'Recon', order: 0, tasks: [{ key: '', title: 'A', instructions: 'x' }, { key: '', title: '!!', instructions: 'x' }] },
        ] });
        expect(spec.name).toBe('W');
        expect(spec.extra).toBe(1);
        expect(spec.phases.map((p) => [p.key, p.order])).toEqual([['recon', 0], ['recon_2', 1]]);
        expect(spec.phases.flatMap((p) => p.tasks.map((t) => t.key))).toEqual(['a', 'a_2', 'task']);
        expect(spec.phases[0].tasks[0].kind).toBe('agent');
    });

    it('says what is missing', () => {
        const spec = newWorkflow();
        expect(missingIn(spec)).toBe('Give the workflow a name.');
        spec.name = 'W';
        expect(missingIn(spec)).toBe('Give phase 1 a name.');
        spec.phases[0].name = 'Recon';
        spec.phases[0].tasks[0].title = 'Look';
        expect(missingIn(spec)).toBe('Recon has a task without instructions.');
        spec.phases[0].tasks[0].instructions = 'Scan {target} with {{literal}} and {depth}';
        expect(missingIn(spec)).toBeNull();
        expect(variablesIn(spec)).toEqual(['target', 'depth']);
    });

    it('moves within the list only', () => {
        expect(moveItem([1, 2, 3], 0, 1)).toEqual([2, 1, 3]);
        expect(moveItem([1, 2], 0, -1)).toEqual([1, 2]);
        expect(spoken('target_url')).toBe('Target url');
    });
});
