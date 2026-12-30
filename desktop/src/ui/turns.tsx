/** A conversation, drawn: what was said in bubbles, what was done folded into a line. */

import { Book, Bot, type CarbonIconType, ChevronRight, Code, Dashboard, DataBase, Debug, Document, Idea, Layers, ListChecked, Password, Screen, Terminal, Tools } from '@carbon/icons-react';
import { motion } from 'motion/react';
import React, { useContext, useState } from 'react';
import { api } from '../api';
import { duration, type TaskState } from '../model/tasks';
import { isRawCode, toolKind, toolLabel, toolSummary, toolTitle, type ToolKind } from '../model/tools';
import { countSteps, splitWork, stepsSummary, toBlocks, type Block, type Item, type Step, type Turn } from '../model/transcript';
import Avatar from './avatar';
import { CopyButton } from './code';
import { Button, cx, Fold, Spinner, StateMark } from './kit';
import Md from './markdown';
import { rise } from './motion';
import { isPicture, Picture } from './picture';
import { useToasts } from './toasts';
import ToolView from './tool-view';
import { Nodes, UiContext } from './ui-nodes';

export interface Decide {
    pending: Set<string>;
    decide: (approvalId: string, approve: boolean) => Promise<void>;
}

const ICON: Record<ToolKind, CarbonIconType> = {
    shell: Terminal, code: Code, ui: Dashboard, finding: Debug, memory: Idea, skill: Book, data: DataBase, file: Document,
    browser: Screen, web: Screen, plan: ListChecked, agent: Bot, secret: Password, other: Tools,
};

const StepLine: React.FC<{ step: Step }> = ({ step }) => {
    const [isOpen, setIsOpen] = useState(false);
    const isTool = step.kind === 'tool';
    const kind = isTool ? toolKind(step.name) : 'other';
    const Icon = isTool ? ICON[kind] : Idea;
    const isRaw = isTool && isRawCode(step.name, step.args);
    // What was thought is read by opening it: a cut-off line of it says little.
    const summary = isTool ? toolSummary(step.name, step.args) : '';
    const seconds = Math.round((step.ms ?? 0) / 1000);
    const label = isTool ? (isRaw ? 'Python script' : toolLabel(step.name)) : seconds >= 1 ? `Thought for ${seconds} second${seconds === 1 ? '' : 's'}` : 'Thought';
    const time = isTool && seconds >= 1 ? duration(seconds) : '';
    const isMono = kind === 'shell' || isRaw;
    return (
        <div className="step">
            <button type="button" aria-expanded={isOpen} onClick={() => setIsOpen((o) => !o)}>
                {isTool && step.state === 'running' ? <Spinner size={15} /> : <Icon size={16} className={isTool && step.state === 'failed' ? 'state__failed' : undefined} />}
                {/* A cell's own words say more than "Code". */}
                {(isRaw || !(kind === 'code' && summary)) && kind !== 'shell' && <span className="step__label">{label}</span>}
                {summary && <span className={isMono ? 'step__what step__what--mono' : 'step__what'}>{summary}</span>}
                {time && <time>{time}</time>}
                <ChevronRight size={16} className="chevron" />
            </button>
            <Fold open={isOpen}>
                <div className="step__body">{isTool ? <ToolView tool={step} /> : <Md text={step.text} />}</div>
            </Fold>
        </div>
    );
};

const Steps: React.FC<{ steps: Step[]; isWorking: boolean }> = ({ steps, isWorking }) => {
    const [isOpen, setIsOpen] = useState(false);
    if (steps.length === 1) return <StepLine step={steps[0]} />;
    const last = steps[steps.length - 1];
    // Between two steps nothing runs: then it is what was done so far.
    const goes = isWorking && last.kind === 'tool' && last.state === 'running';
    const now = last.kind === 'tool' ? toolTitle(last.name, last.args) : '';
    return (
        <div className="steps">
            <button type="button" className="steps__head" aria-expanded={isOpen} onClick={() => setIsOpen((o) => !o)}>
                {goes ? <Spinner size={15} /> : <Layers size={16} />}
                <span className={goes ? 'shimmer' : undefined}>{goes ? now : stepsSummary(steps)}</span>
                <ChevronRight size={16} className="chevron" />
            </button>
            <Fold open={isOpen}>
                <div className="steps__list">{steps.map((s) => <StepLine key={s.key} step={s} />)}</div>
            </Fold>
        </div>
    );
};

const Plan: React.FC<{ item: Extract<Item, { kind: 'plan' }>; isAlone: boolean }> = ({ item, isAlone }) => {
    // All there is of a task that got no further is worth reading.
    const [isOpen, setIsOpen] = useState(isAlone);
    return (
        <div className="step">
            <button type="button" aria-expanded={isOpen} onClick={() => setIsOpen((o) => !o)}>
                <ListChecked size={16} />
                <span className="step__label">Planned</span>
                <span className="step__what">{item.steps > 0 ? `${item.steps} step${item.steps === 1 ? '' : 's'}` : ''}</span>
                <ChevronRight size={16} className="chevron" />
            </button>
            <Fold open={isOpen}><div className="step__body"><Md text={item.text} /></div></Fold>
        </div>
    );
};

const SubAgent: React.FC<{ item: Extract<Item, { kind: 'agent' }> }> = ({ item }) => {
    const [isOpen, setIsOpen] = useState(false);
    const count = item.items.filter((i) => i.kind === 'tool').length;
    return (
        <div className="sub">
            <button type="button" className="sub__head" aria-expanded={isOpen} onClick={() => setIsOpen((o) => !o)}>
                <StateMark state={item.state} />
                <span className="sub__title">{item.title || item.name}<small>{item.title && item.name}</small></span>
                <time>{count > 0 && `${count} step${count === 1 ? '' : 's'}`}</time>
                <ChevronRight size={16} className="chevron" />
            </button>
            <Fold open={isOpen}>
                <div className="sub__body">
                    {item.items.length ? <Blocks blocks={toBlocks(item.items)} isWorking={item.state === 'running'} /> : <p className="noted">Nothing yet.</p>}
                </div>
            </Fold>
        </div>
    );
};

const Approval: React.FC<{ item: Extract<Item, { kind: 'approval' }>; on?: Decide }> = ({ item, on }) => {
    const [busy, setBusy] = useState(false);
    const isPending = on?.pending.has(item.id) ?? false;
    const decide = async (approve: boolean) => {
        setBusy(true);
        await on?.decide(item.id, approve);
        setBusy(false);
    };
    const state: TaskState = isPending ? 'waiting' : item.state === 'rejected' || item.state === 'failed' ? 'failed' : 'done';
    return (
        <div className={cx('approval', isPending && 'approval--open')}>
            <StateMark state={state} />
            <p>{item.text}</p>
            {isPending && (
                <>
                    <Button look="line" disabled={busy} onClick={() => void decide(false)}>Reject</Button>
                    <Button look="solid" disabled={busy} onClick={() => void decide(true)}>Approve</Button>
                </>
            )}
        </div>
    );
};

/** Said on each block, not left to the parent: a fold in between would keep it hidden. */
const arrive = { variants: rise, initial: 'hidden', animate: 'shown' };

/** A file the agent made: a picture as one, others by name. Never opened. */
const MadeFile: React.FC<{ name: string }> = ({ name }) => {
    const { workspaceId } = useContext(UiContext);
    const { fail } = useToasts();
    const [busy, setBusy] = useState(false);
    const reveal = async () => {
        setBusy(true);
        await api.revealFile(workspaceId, name).catch(fail);
        setBusy(false);
    };
    const button = <button type="button" className="made" disabled={busy} title="Show in folder" onClick={() => void reveal()}><Document size={16} /><span>{name}</span>{busy && <Spinner size={13} />}</button>;
    return isPicture(name) ? <Picture workspaceId={workspaceId} path={name} fallback={button} /> : button;
};

/** `answer` puts what is said in a bubble; on the way there it is plain text. */
const Blocks: React.FC<{ blocks: Block[]; isWorking: boolean; approvals?: Decide; answer?: boolean }> = ({ blocks, isWorking, approvals, answer = false }) => (
    <>
        {blocks.map((b, i) => {
            switch (b.kind) {
                case 'text':
                    if (!answer) return <motion.div key={b.key} className="said" {...arrive}><Md text={b.text} /></motion.div>;
                    return (
                        <motion.div key={b.key} className="bubble bubble--agent" {...arrive}>
                            <Md text={b.text} />
                            <CopyButton text={b.text} />
                        </motion.div>
                    );
                case 'steps':
                    return <motion.div key={b.key} {...arrive}><Steps steps={b.steps} isWorking={isWorking && i === blocks.length - 1} /></motion.div>;
                case 'agent':
                    return <motion.div key={b.key} {...arrive}><SubAgent item={b} /></motion.div>;
                case 'plan':
                    return <motion.div key={b.key} {...arrive}><Plan item={b} isAlone={blocks.length === 1 && !isWorking} /></motion.div>;
                case 'approval':
                    return <motion.div key={b.key} {...arrive}><Approval item={b} on={approvals} /></motion.div>;
                case 'ui':
                    return <motion.div key={b.key} className="ui" {...arrive}><Nodes nodes={b.nodes} /></motion.div>;
                case 'file':
                    return <motion.div key={b.key} {...arrive}><MadeFile name={b.name} /></motion.div>;
                case 'question':
                    // The open one is a form above the composer.
                    return <motion.p key={b.key} className="noted" {...arrive}>Asked: {b.question.title}{b.state !== 'requested' && `, ${b.state}`}</motion.p>;
                default:
                    return <motion.p key={b.key} className={`noted noted--${b.tone}`} {...arrive}>{b.text}</motion.p>;
            }
        })}
    </>
);

const LABEL: Partial<Record<TaskState, string>> = { running: 'Working', queued: 'Starting', waiting: 'Waiting for you', failed: 'Failed', stopped: 'Stopped' };

export const AgentHead: React.FC<{ state: TaskState }> = ({ state }) => {
    const isWorking = state === 'running' || state === 'queued';
    return (
        <header className="turn__head">
            <Avatar isWorking={isWorking} />
            <strong>Strobes AI</strong>
            <span className={isWorking ? 'shimmer' : undefined}>{LABEL[state] ?? 'Finished'}</span>
        </header>
    );
};

/** Blocks of a long run in progress that stay in sight. */
const IN_SIGHT = 10;

const Work: React.FC<{ blocks: Block[]; label: string; approvals?: Decide }> = ({ blocks, label, approvals }) => {
    const [isOpen, setIsOpen] = useState(false);
    return (
        <div className="work">
            <button type="button" className="steps__head" aria-expanded={isOpen} onClick={() => setIsOpen((o) => !o)}>
                <span>{label}</span><ChevronRight size={16} className="chevron" />
            </button>
            <Fold open={isOpen}><div className="work__body"><Blocks blocks={blocks} isWorking={false} approvals={approvals} /></div></Fold>
        </div>
    );
};

const NONE = new Set<string>();

/** `state` is the last turn's; the ones before it are over. */
export const TurnView: React.FC<{ turn: Turn; state: TaskState; approvals?: Decide }> = React.memo(({ turn, state, approvals }) => {
    if (turn.kind === 'user') {
        return (
            <motion.div className="bubble bubble--user" variants={rise} initial="hidden" animate="shown">
                <p>{turn.text}</p>
            </motion.div>
        );
    }
    const isWorking = state === 'running' || state === 'queued';
    const steps = (blocks: Block[]) => {
        const n = countSteps(blocks);
        return n > 0 ? `${n} step${n === 1 ? '' : 's'}` : '';
    };
    let body: React.ReactNode;
    if (isWorking) {
        const early = turn.blocks.slice(0, -IN_SIGHT);
        body = (
            <>
                {early.length > 0 && <Work blocks={early} label={`Earlier${steps(early) && `, ${steps(early)}`}`} approvals={approvals} />}
                <Blocks blocks={turn.blocks.slice(-IN_SIGHT)} isWorking approvals={approvals} />
            </>
        );
    } else {
        const { work, shown } = splitWork(turn.blocks, approvals?.pending ?? NONE);
        const label = [turn.seconds >= 1 && `Worked for ${duration(turn.seconds)}`, steps(work)].filter(Boolean).join(', ');
        body = (
            <>
                {work.length > 0 && <Work blocks={work} label={label || 'How it got there'} approvals={approvals} />}
                <Blocks blocks={shown} isWorking={false} approvals={approvals} answer />
            </>
        );
    }
    return (
        <motion.section className="turn" initial="hidden" animate="shown">
            <motion.div variants={rise}><AgentHead state={state} /></motion.div>
            {body}
        </motion.section>
    );
});
TurnView.displayName = 'TurnView';

export const Loading: React.FC<{ label: string }> = ({ label }) => <p className="loading"><Spinner />{label}</p>;
