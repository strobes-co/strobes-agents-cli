/** Skills and workflows as the server keeps them, and as a person edits them. */

// ---- Skills ----

export interface SkillDraft {
    name: string;
    description: string;
    instructions: string;
    /** Lines of the head this form doesn't show, kept as they are. */
    rest: string;
}

/** A value for YAML that can't be read as anything but this text. */
const yaml = (s: string) => JSON.stringify(s.replace(/\s*\n\s*/g, ' ').trim());

export function skillText({ name, description, instructions, rest }: SkillDraft): string {
    const head = [`name: ${yaml(name)}`, `description: ${yaml(description)}`, rest.trim()].filter(Boolean).join('\n');
    return `---\n${head}\n---\n\n${instructions.trim()}\n`;
}

/** The head's other lines: whatever isn't the name or description, with what belongs to it. */
export function otherHead(content: string): string {
    const head = /^\s*---\r?\n([\s\S]*?)\r?\n---/.exec(content)?.[1] ?? '';
    let isOurs = false;
    return head.split(/\r?\n/).filter((line) => {
        if (/^\S/.test(line)) isOurs = /^(name|description)\s*:/.test(line);
        return !isOurs;
    }).join('\n').trim();
}

export const slugOf = (name: string): string => name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 64);

// ---- Workflows ----

export interface TaskSpec {
    key: string;
    title: string;
    instructions: string;
    agent_type?: string;
    [other: string]: unknown;
}

export interface PhaseSpec {
    key: string;
    name: string;
    order: number;
    tasks: TaskSpec[];
    [other: string]: unknown;
}

export interface WorkflowSpec {
    name: string;
    description: string;
    required_variables: string[];
    phases: PhaseSpec[];
    [other: string]: unknown;
}

const key = (name: string, taken: string[], fallback: string): string => {
    const base = name.toLowerCase().replace(/[^a-z0-9]+/g, '_').replace(/^_+|_+$/g, '').slice(0, 48) || fallback;
    let found = base;
    for (let n = 2; taken.includes(found); n += 1) found = `${base}_${n}`;
    return found;
};

export const newTask = (): TaskSpec => ({ key: '', title: '', instructions: '' });
export const newPhase = (): PhaseSpec => ({ key: '', name: '', order: 0, tasks: [newTask()] });
export const newWorkflow = (): WorkflowSpec => ({ name: '', description: '', required_variables: ['target'], phases: [newPhase()] });

/** Ready to be saved: keys for what is new, never another for what has one, as others refer to it. */
export function finished(spec: WorkflowSpec): WorkflowSpec {
    const phaseKeys = spec.phases.map((p) => p.key).filter(Boolean);
    const taskKeys = spec.phases.flatMap((p) => p.tasks.map((t) => t.key)).filter(Boolean);
    return {
        ...spec,
        name: spec.name.trim(),
        phases: spec.phases.map((p, order) => {
            const phaseKey = p.key || key(p.name, phaseKeys, 'phase');
            if (!p.key) phaseKeys.push(phaseKey);
            return {
                ...p, order, key: phaseKey,
                tasks: p.tasks.map((t) => {
                    const taskKey = t.key || key(t.title, taskKeys, 'task');
                    if (!t.key) taskKeys.push(taskKey);
                    return { ...t, key: taskKey };
                }),
            };
        }),
    };
}

/** What keeps it from being saved, in the order the form shows it. */
export function missingIn(spec: WorkflowSpec): string | null {
    if (!spec.name.trim()) return 'Give the workflow a name.';
    if (spec.phases.length === 0) return 'Add at least one phase.';
    for (const [i, p] of spec.phases.entries()) {
        const called = p.name.trim() || `Phase ${i + 1}`;
        if (!p.name.trim()) return `Give phase ${i + 1} a name.`;
        if (p.tasks.length === 0) return `${called} has no tasks.`;
        // Scans and commands say what they do elsewhere.
        const bad = p.tasks.find((t) => !t.title.trim() || (!t.instructions.trim() && (t.kind ?? 'agent') === 'agent'));
        if (bad) return `${called} has a task without ${bad.title.trim() ? 'instructions' : 'a title'}.`;
    }
    return null;
}

/** The names in {braces}: what a run is asked for. */
export function variablesIn(spec: WorkflowSpec): string[] {
    const found = new Set<string>();
    spec.phases.forEach((p) => p.tasks.forEach((t) => {
        for (const m of `${t.title} ${t.instructions}`.matchAll(/(?<!\{)\{([a-z][a-z0-9_]{1,40})\}(?!\})/g)) found.add(m[1]);
    }));
    return [...found];
}

export const move = <T,>(list: T[], from: number, by: number): T[] => {
    const to = from + by;
    if (to < 0 || to >= list.length) return list;
    const next = [...list];
    [next[from], next[to]] = [next[to], next[from]];
    return next;
};

/** target_url → Target url */
export const spoken = (name: string): string => {
    const words = name.replace(/[_-]+/g, ' ').trim();
    return words.charAt(0).toUpperCase() + words.slice(1);
};
