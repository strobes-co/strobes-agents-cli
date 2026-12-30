/** One task: what was said, what the agents did, and a box to say more. */

import { ArrowDown, ConnectionSignalOff, Laptop, PauseFilled } from '@carbon/icons-react';
import { AnimatePresence, motion, MotionConfig } from 'motion/react';
import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { api, type RunOptions } from '../api';
import { shortAge, withSuggestion, type TaskRequest, type TaskState } from '../model/tasks';
import { toTurns, type Paused, type Turn } from '../model/transcript';
import Composer from './composer';
import { Button, IconButton, Spinner } from './kit';
import Md from './markdown';
import { move, pop } from './motion';
import QuestionForm from './question-form';
import RequestBar from './request-bar';
import { useSmoothText } from './smooth-text';
import { useStickToEnd } from './stick';
import { useToasts } from './toasts';
import { AgentHead, Loading, TurnView, type Decide } from './turns';
import { UiContext } from './ui-nodes';
import type { Conversation as Data } from './use-transcript';
import Waiting, { type WaitsFor } from './waiting';

/** Turns drawn at first; the rest on asking, so a long task opens at once. */
const PAGE = 24;

/** What was being written in each task, for coming back to it. */
const drafts = new Map<string, string>();
/** A message that failed after its task was left, for the task if it is open again. */
const RETURNED = 'strobes:returned';

const Writing: React.FC<{ text: string; onGrow: () => void }> = ({ text, onGrow }) => {
    const shown = useSmoothText(text);
    useLayoutEffect(onGrow, [shown, onGrow]);
    return shown.trim() ? <div className="said"><Md text={shown} /></div> : null;
};

/** What the agent is thinking, as it thinks: the last lines, until it is saved as a step. */
const Thinking: React.FC<{ text: string; onGrow: () => void }> = ({ text, onGrow }) => {
    const shown = useSmoothText(text);
    const box = useRef<HTMLDivElement>(null);
    const [isLong, setIsLong] = useState(false);
    useLayoutEffect(() => {
        const el = box.current;
        if (el) setIsLong(el.scrollHeight > el.clientHeight + 1);
        if (el) el.scrollTop = el.scrollHeight;
        onGrow();
    }, [shown, onGrow]);
    return (
        <motion.div className="thinking" initial={{ opacity: 0 }} animate={{ opacity: 1 }} transition={move}>
            <span className="shimmer">Thinking</span>
            <div ref={box} className={isLong ? 'thinking__text thinking__text--long' : 'thinking__text'}><Md text={shown} /></div>
        </motion.div>
    );
};

interface ConversationProps {
    workspaceId: string;
    threadId: string;
    title: string;
    state: TaskState;
    data: Data;
    /** This machine runs the task's commands. */
    isAttached: boolean;
    /** By another program here. */
    isBeside: boolean;
    pendingApprovals: Set<string>;
    otherRequests: TaskRequest[];
    onOpen: (threadId: string) => void;
    onChanged: () => void;
    onStop: () => void;
    onFinding: (id: number) => void;
}

const Conversation: React.FC<ConversationProps> = ({
    workspaceId, threadId, title, state, data, isAttached, isBeside, pendingApprovals, otherRequests, onOpen, onChanged, onStop, onFinding,
}) => {
    const { fail } = useToasts();
    const [text, setText] = useState(() => drafts.get(threadId) ?? '');
    useEffect(() => {
        if (text) drafts.set(threadId, text);
        else drafts.delete(threadId);
    }, [threadId, text]);
    const isOpen = useRef(true);
    useEffect(() => {
        isOpen.current = true;
        const onReturned = (e: Event) => {
            if ((e as CustomEvent<string>).detail === threadId) setText((now) => now || (drafts.get(threadId) ?? ''));
        };
        window.addEventListener(RETURNED, onReturned);
        return () => {
            isOpen.current = false;
            window.removeEventListener(RETURNED, onReturned);
        };
    }, [threadId]);
    /** Sent, and not saved yet. */
    const [sent, setSent] = useState<{ text: string; after: number } | null>(() => (data.firstWords ? { text: data.firstWords, after: 0 } : null));
    const [isAttaching, setIsAttaching] = useState(false);
    const [limit, setLimit] = useState(PAGE);
    const { scroller, follows, isAway, toEnd, onScroll } = useStickToEnd();
    const { items, live, question, paused, loaded, error, reconnecting, refresh } = data;
    const isRunning = state === 'running' || state === 'queued';
    const turns = useMemo(() => toTurns(items), [items]);
    const shown = turns.slice(-limit);
    const saidCount = useMemo(() => items.filter((i) => i.kind === 'user').length, [items]);
    const waitsForSaved = sent !== null && saidCount <= sent.after;
    // Refused after it was sent: back in the box, unless something new is there.
    const { refused } = data;
    useEffect(() => {
        if (!refused || !waitsForSaved || !sent) return;
        setText((now) => now || sent.text);
        setSent(null);
    }, [refused, waitsForSaved, sent]);
    const own = live.filter((l) => !l.taskId && l.text.trim());
    const writing = own.filter((l) => !l.thinking);
    const thinking = own[own.length - 1]?.thinking ? own[own.length - 1] : null;

    useLayoutEffect(toEnd, [items, live.length, question, waitsForSaved, loaded, toEnd]);

    // What was being read stays where it is when earlier turns come in above it.
    const before = useRef<{ top: number; height: number } | null>(null);
    useLayoutEffect(() => {
        const el = scroller.current;
        if (el && before.current) el.scrollTop = before.current.top + el.scrollHeight - before.current.height;
        before.current = null;
    }, [limit, scroller]);

    const send = async (message: string, run: RunOptions) => {
        data.clearRefusal();
        setSent({ text: message, after: saidCount });
        setText('');
        follows.current = true;
        try {
            await api.sendMessage(workspaceId, threadId, title, message, run);
            data.markRunning();
            onChanged();
            return true;
        } catch (e) {
            // Left meanwhile: kept for coming back. Else the box takes it again.
            if (!isOpen.current) {
                if (!drafts.get(threadId)) drafts.set(threadId, message);
                window.dispatchEvent(new CustomEvent(RETURNED, { detail: threadId }));
            }
            setSent(null);
            fail(e);
            return false;
        }
    };
    const runHere = async () => {
        setIsAttaching(true);
        await api.runHere(workspaceId, threadId, title).catch(fail);
        setIsAttaching(false);
    };
    const approvals = useMemo<Decide>(() => ({
        pending: pendingApprovals,
        decide: async (id, approve) => {
            try {
                await api.decideApproval(workspaceId, threadId, id, approve);
                onChanged();
                refresh();
            } catch (e) {
                fail(e);
            }
        },
    }), [pendingApprovals, workspaceId, threadId, onChanged, refresh, fail]);

    const ui = useMemo(() => ({ workspaceId, onDraft: (t: string) => setText((now) => withSuggestion(now, t)), onFinding }), [workspaceId, onFinding]);

    const last = shown[shown.length - 1];
    const lastIsAgent = last?.kind === 'agent' && !waitsForSaved;
    const lastItem = items[items.length - 1];
    const isStepRunning = lastIsAgent && ((lastItem?.kind === 'tool' && lastItem.state === 'running') || items.some((i) => i.kind === 'agent' && i.state === 'running'));
    // Said, thought or done something: what comes next is up to the model again.
    const waitsFor: WaitsFor = waitsForSaved || !data.isGoing ? 'start' : data.isPlanning ? 'plan' : lastItem?.kind === 'tool' ? 'results' : 'message';
    const isWaiting = loaded && isRunning && !question && !isStepRunning && own.length === 0;
    return (
        <div className="chat">
            <div
                className="chat__scroll"
                ref={scroller}
                onScroll={onScroll}
            >
                <div className="chat__items">
                    {!loaded && !sent && <Loading label="Opening" />}
                    {turns.length > limit && (
                        <Button look="line" className="earlier" onClick={() => { follows.current = false; const el = scroller.current; before.current = el && { top: el.scrollTop, height: el.scrollHeight }; setLimit((l) => l + PAGE * 2); }}>Show earlier</Button>
                    )}
                    {/* What was there when it opened is just there; what comes after arrives. */}
                    {loaded && (
                        <UiContext.Provider value={ui}><Arrivals>
                            {shown.map((t) => (
                                <TurnView key={t.key} turn={t} state={t === last && !waitsForSaved ? state : endOf(t)} approvals={approvals} />
                            ))}
                        </Arrivals></UiContext.Provider>
                    )}
                    {waitsForSaved && sent && <motion.div className="bubble bubble--user" initial={{ opacity: 0, y: 14 }} animate={{ opacity: 1, y: 0 }} transition={move}><p>{sent.text}</p></motion.div>}
                    {(loaded || sent) && isRunning && !lastIsAgent && <motion.div className="turn" initial={{ opacity: 0 }} animate={{ opacity: 1 }} transition={{ delay: 0.15 }}><AgentHead state={state} /></motion.div>}
                    {isWaiting && <Waiting key={waitsFor} what={waitsFor} fact={data.waitsText} since={waitsForSaved ? 0 : data.heardAt} />}
                    {writing.map((l, i) => <Writing key={i} text={l.text} onGrow={toEnd} />)}
                    {thinking && isRunning && <Thinking text={thinking.text} onGrow={toEnd} />}
                    {loaded && turns.length === 0 && !isRunning && !sent && !error && !paused && <p className="noted">{state === 'waiting' ? 'This task is paused. The server doesn’t say why.' : 'Nothing has been said here yet.'}</p>}
                    {error && <p className="noted noted--error">{error}</p>}
                </div>
            </div>
            <div className="chat__foot">
                <AnimatePresence>
                    {isAway && (
                        <motion.div key="end" className="to-end" initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }} transition={pop}>
                            <IconButton label="Go to the latest" side="top" onClick={() => scroller.current?.scrollTo({ top: scroller.current.scrollHeight, behavior: 'smooth' })}><ArrowDown size={16} /></IconButton>
                        </motion.div>
                    )}
                </AnimatePresence>
                <AnimatePresence mode="popLayout">
                    {paused && !question && !isRunning && !waitsForSaved && <PausedRun key={paused.runId} threadId={threadId} paused={paused} onResumed={() => { data.markRunning(); onChanged(); }} />}
                    {question && <QuestionForm key={question.id} threadId={threadId} question={question} onAnswered={onChanged} />}
                    {isRunning && !isAttached && loaded && !waitsForSaved && (
                        <motion.div key="here" className="here" initial={{ opacity: 0, y: 8 }} animate={{ opacity: 1, y: 0, transition: { ...move, delay: 0.5 } }} exit={{ opacity: 0 }}>
                            <Laptop size={16} />
                            <p>{isBeside ? 'Runs on this computer, in a terminal. You’re watching.' : 'You’re watching. Commands run on the computer this task was started on.'}</p>
                            <Button look="line" disabled={isAttaching} onClick={() => void runHere()}>Run here</Button>
                        </motion.div>
                    )}
                    {isAttached && reconnecting && (
                        <motion.div key="lost" className="here" initial={{ opacity: 0, y: 8 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0 }}>
                            <ConnectionSignalOff size={16} />
                            <p className="shimmer">Connection lost. Reconnecting…</p>
                        </motion.div>
                    )}
                </AnimatePresence>
                <Composer workspaceId={workspaceId} text={text} onText={setText} placeholder="Message Strobes AI" onSend={send} onStop={isRunning ? onStop : undefined}>
                    <RequestBar workspaceId={workspaceId} requests={otherRequests} onOpen={onOpen} onDecided={onChanged} />
                </Composer>
            </div>
        </div>
    );
};

/** How an earlier turn ended. */
const endOf = (t: Turn): TaskState => {
    const note = t.kind === 'agent' ? t.blocks[t.blocks.length - 1] : undefined;
    return note?.kind !== 'note' ? 'done' : note.tone === 'error' ? 'failed' : 'stopped';
};

/** The server stopped it for being silent. It goes on only when someone says so. */
const PausedRun: React.FC<{ threadId: string; paused: Paused; onResumed: () => void }> = ({ threadId, paused, onResumed }) => {
    const { fail } = useToasts();
    const [isResuming, setIsResuming] = useState(false);
    const resume = async () => {
        setIsResuming(true);
        try {
            await api.resumeRun(paused.runId);
            onResumed();
        } catch (e) {
            fail(e);
            setIsResuming(false);
        }
    };
    const silent = paused.silentMinutes;
    return (
        <motion.div className="here here--paused" role="status" initial={{ opacity: 0, y: 8 }} animate={{ opacity: 1, y: 0, transition: move }} exit={{ opacity: 0 }}>
            <PauseFilled size={16} />
            <p>
                <strong>Paused{shortAge(paused.at) && shortAge(paused.at) !== 'now' ? ` ${shortAge(paused.at)} ago` : ''}.</strong>{' '}
                {paused.message ? paused.message.replace(/^Paused: /, '').replace(/^./, (c) => c.toUpperCase()) : <>
                    {silent ? `Nothing came from the agent for ${silent} minute${silent === 1 ? '' : 's'}, so the server stopped it. ` : 'The server stopped it. '}
                    It hasn’t asked you anything. Resume to go on from where it was.
                </>}
            </p>
            <Button look="line" onClick={() => void api.openTaskOnWeb(threadId).catch(fail)}>Open on the web</Button>
            <Button look="solid" disabled={isResuming} onClick={() => void resume()}>{isResuming && <Spinner />}{isResuming ? 'Resuming' : 'Resume'}</Button>
        </motion.div>
    );
};

/** Its first children don't animate in; later ones do. */
const Arrivals: React.FC<{ children: React.ReactNode }> = ({ children }) => {
    const [isFirst, setIsFirst] = useState(true);
    useEffect(() => {
        const timer = window.setTimeout(() => setIsFirst(false), 80);
        return () => window.clearTimeout(timer);
    }, []);
    return <MotionConfig skipAnimations={isFirst}>{children}</MotionConfig>;
};

export default Conversation;
