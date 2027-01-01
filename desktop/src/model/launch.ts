/** Starting a workflow: which there are, which fits a target, and what to call its workspace. */

import type { Template } from '../api';

export interface Variant {
    label: string;
    template: Template;
}

/** One workflow, in each depth or for each cloud it comes in. */
export interface Family {
    id: string;
    name: string;
    variants: Variant[];
}

const DEPTHS = ['Fast', 'Standard', 'Deep'];
const CLOUDS: Record<string, string> = { 'cloud-review': 'AWS', 'azure-cloud-review': 'Azure', 'gcp-cloud-review': 'Google Cloud' };

export function familiesOf(templates: Template[]): Family[] {
    const all = new Map<string, Family>();
    for (const t of templates) {
        const depth = t.slug.startsWith('custom:') ? undefined : DEPTHS.find((d) => t.slug.endsWith(`-${d.toLowerCase()}`));
        const cloud = CLOUDS[t.slug];
        const id = depth ? t.slug.slice(0, -depth.length - 1) : cloud ? 'cloud' : t.slug;
        const name = depth ? t.name.replace(new RegExp(`\\s*[—–-]\\s*${depth}$`), '') : cloud ? 'Cloud Security Review' : t.name;
        const family = all.get(id) ?? { id, name, variants: [] };
        family.variants.push({ label: depth ?? cloud ?? t.name, template: t });
        all.set(id, family);
    }
    for (const f of all.values()) f.variants.sort((a, b) => DEPTHS.indexOf(a.label) - DEPTHS.indexOf(b.label));
    return [...all.values()];
}

/** The balanced one, where there is a choice. */
export const usual = (f: Family): Variant => f.variants.find((v) => v.label === 'Standard') ?? f.variants[0];

export const DEPTH_MEANS: Record<string, string> = {
    Fast: 'The likeliest problems, in one pass. Uses the least credits.',
    Standard: 'Broad coverage, with findings checked before they are reported. Right for most.',
    Deep: 'Every check, and how problems combine. Takes longest and uses the most credits.',
};

export interface Hint {
    /** What it is to be given. */
    asks: string;
    example: string;
    /** What it can't do without. */
    needs?: string;
}

const SHELL = 'Agents need a way into this network: a shell connected to the workspace in Strobes. Without one, it stops at the first phase.';

const HINTS: Record<string, Hint> = {
    'web-app-pentest': { asks: 'Web address', example: 'https://app.example.com' },
    'api-security-testing': { asks: 'Address of the API or its documentation', example: 'https://api.example.com/openapi.json' },
    'network-external-pentest': { asks: 'Domain, IP address or range', example: 'example.com' },
    'network-internal-pentest': { asks: 'IP address or range', example: '10.0.0.0/24', needs: SHELL },
    'ad-pentest': { asks: 'Active Directory domain', example: 'corp.example.com', needs: SHELL },
    'mobile-app-pentest': { asks: 'Package name', example: 'com.example.app' },
    'llm-pentest': { asks: 'Address of the chatbot', example: 'https://chat.example.com' },
    'red-team': { asks: 'Domain, wildcard or IP range', example: '*.example.com' },
    'code-review': { asks: 'Repository address', example: 'https://github.com/acme/portal' },
    cloud: { asks: 'Account, subscription or project', example: '123456789012', needs: 'The account’s credential must be attached to the workspace in Strobes. Without it, it stops at the first phase.' },
    'threat-model': { asks: 'System, address or repository', example: 'https://github.com/acme/portal' },
    'supply-chain-security': { asks: 'Repository address', example: 'https://github.com/acme/portal' },
    'attack-surface-monitoring': { asks: 'Domain, wildcard or IP range', example: 'example.com' },
    'threat-hunting': { asks: 'Domain, network or system', example: 'example.com' },
    'code-remediation': { asks: 'Repository address', example: 'https://github.com/acme/portal' },
};
export const hintOf = (family: string): Hint => HINTS[family] ?? { asks: 'Target', example: 'https://app.example.com' };

const PURPOSES: [string, string[]][] = [
    ['Test', ['web-app-pentest', 'api-security-testing', 'network-external-pentest', 'network-internal-pentest', 'ad-pentest', 'mobile-app-pentest', 'llm-pentest', 'red-team']],
    ['Review', ['code-review', 'cloud', 'threat-model', 'supply-chain-security']],
    ['Watch and hunt', ['attack-surface-monitoring', 'threat-hunting', 'attack_path_discovery']],
    ['Fix', ['code-remediation']],
];
/** Offered where nothing has run yet: one or two of each purpose. */
const FIRST = ['web-app-pentest', 'api-security-testing', 'network-external-pentest', 'code-review', 'cloud', 'threat-model', 'attack-surface-monitoring', 'code-remediation'];
export const firstOf = (families: Family[]): Family[] => FIRST.flatMap((id) => families.find((f) => f.id === id) ?? []);

/** By what they are for; the organization's own after Strobes', and what is not known here last. */
export function byPurpose(families: Family[]): { label: string; families: Family[] }[] {
    const known = new Set(PURPOSES.flatMap(([, ids]) => ids));
    const isOwn = (f: Family) => f.id.startsWith('custom:');
    return [
        ...PURPOSES.map(([label, ids]) => ({ label, families: ids.flatMap((id) => families.find((f) => f.id === id) ?? []) })),
        { label: 'Yours', families: families.filter(isOwn) },
        { label: 'Other', families: families.filter((f) => !isOwn(f) && !known.has(f.id)) },
    ].filter((g) => g.families.length > 0);
}

const isPrivate = (ip: string) => /^(10|127)\.|^192\.168\.|^169\.254\.|^172\.(1[6-9]|2\d|3[01])\./.test(ip);

/** The workflow that fits a target by its look, or null while that isn't clear. */
export function fits(target: string): string | null {
    const t = target.trim().toLowerCase();
    if (/^git@|\.git$|^(https?:\/\/)?(www\.)?(github\.com|gitlab\.com|bitbucket\.org)\/./.test(t)) return 'code-review';
    if (/\.apk$|play\.google\.com\/store/.test(t) || /^(com|org|net|io|co|in)\.[a-z][\w]*(\.\w+)+$/.test(t)) return 'mobile-app-pentest';
    const ip = /^(\d{1,3}(?:\.\d{1,3}){3})(\/\d{1,2}|\s*-\s*[\d.]+)?$/.exec(t);
    if (ip) return isPrivate(ip[1]) ? 'network-internal-pentest' : 'network-external-pentest';
    if (/^\*\./.test(t)) return 'network-external-pentest';
    const host = /^(?:https?:\/\/)?([^\s/:?#]+\.[^\s/:?#]+|localhost)(?::\d+)?([/?#]\S*)?$/.exec(t);
    if (!host) return null;
    if (/^api[.-]/.test(host[1]) || /\/(api|graphql)(\/|$)|openapi|swagger/.test(host[2] ?? '')) return 'api-security-testing';
    return 'web-app-pentest';
}

/** "app.example.com · Web App Pentest": found again among many. */
export function workspaceName(target: string, what: string): string {
    const short = target.trim().replace(/^[a-z]+:\/\//i, '').replace(/^git@/, '').replace(/[?#].*$/, '').replace(/\/+$/, '').replace(/\.git$/, '').replace(/^(github\.com|gitlab\.com|bitbucket\.org)[/:]/, '');
    const name = [short.length > 60 ? `${short.slice(0, 60)}…` : short, what].filter(Boolean).join(' · ');
    return name || 'New workspace';
}

/** What is worked on goes in whichever variable the workflow has for it. */
export const isTarget = (variable: string): boolean => variable === 'target' || variable === 'cloud_account';

/** By phases: the server counts the tasks only of those it has come to. */
export const phasesDone = (phases: { status: string }[]): number => phases.filter((p) => p.status === 'completed' || p.status === 'skipped').length;

export const RUNS_ON = { computer: 'Runs on this computer', other: 'Runs on another computer', cloud: 'Runs in Strobes’ cloud' };

/** Said for a workflow that hasn't begun its first phase, or isn't at one now. */
export function workflowNow(w: { status: string; isAway?: boolean; setupThreadId?: string; setupStatus?: string }): string | null {
    if (w.status === 'pending') return w.setupThreadId ? (isSetupGoing(w.setupStatus) ? 'Setting up the workspace first' : 'Waiting for the workspace to be set up') : 'Waiting to start';
    if (w.status === 'paused') return w.isAway ? 'Paused while its computer was away' : 'Paused';
    return null;
}
export const isSetupGoing = (status?: string): boolean => ['queued', 'running', 'interrupted'].includes(status ?? '');

const OVER = ['completed', 'failed', 'cancelled'];
export const isOver = (status: string): boolean => OVER.includes(status);
