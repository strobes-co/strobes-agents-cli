/** The workspace's news as a conversation, then where things stand, and a box to start a task. */

import { Checkmark, Debug, ErrorOutline } from '@carbon/icons-react';
import { AnimatePresence, motion } from 'motion/react';
import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { api, type Finding, type RunOptions } from '../api';
import { buildFeed, type FeedEntry } from '../model/feed';
import { isOver } from '../model/launch';
import { shortAge, tasksSentence, withSuggestion } from '../model/tasks';
import Avatar from './avatar';
import Composer from './composer';
import { Button, Count, Severity, StateMark } from './kit';
import { FirstWorkflows } from './launcher';
import { move } from './motion';
import RequestBar from './request-bar';
import { useStickToEnd } from './stick';
import { useToasts } from './toasts';
import { Loading } from './turns';
import { taskStarted } from './use-transcript';
import type { WorkspaceData } from './use-workspace';
import { WorkflowProgress } from './workflow-progress';

const SHOWN = 4;
const SEVERITIES = ['Critical', 'High', 'Medium', 'Low', 'Info'];

const STARTERS = [
    { label: 'Validate findings', text: "Re-test this workspace's open findings and confirm whether each one is still exploitable. Update each finding with the result and evidence." },
    { label: 'Check false positives', text: "Review this workspace's findings and flag any false positives, with the reason for each." },
    { label: 'Write the report', text: 'Generate a penetration test report for this workspace: an executive summary, then technical details for each finding with evidence and remediation.' },
];

const entryTitle = ({ kind, items }: FeedEntry): string => {
    const n = items.length;
    if (kind === 'findings') return n === 1 ? 'Found an issue' : `Found ${n} issues`;
    if (kind === 'failed') return n === 1 ? 'A task failed' : `${n} tasks failed`;
    return n === 1 ? 'Finished a task' : `Finished ${n} tasks`;
};

const ICON = { findings: Debug, finished: Checkmark, failed: ErrorOutline };

const News: React.FC<{ at?: string; title: string; kind?: FeedEntry['kind']; isWorking?: boolean; children: React.ReactNode }> = ({ at, title, kind, isWorking, children }) => {
    const Icon = kind && ICON[kind];
    return (
    <motion.section className="turn" initial={{ opacity: 0, y: 12 }} animate={{ opacity: 1, y: 0 }} transition={move}>
        <header className="turn__head">
            {Icon ? <span className="avatar avatar--event"><Icon size={16} /></span> : <Avatar isWorking={isWorking} />}
            <strong>{title}</strong>
            <span>{!at || shortAge(at) === 'now' ? 'Now' : `${shortAge(at)} ago`}</span>
        </header>
        <div className="bubble bubble--agent">{children}</div>
    </motion.section>
    );
};

interface HomeProps {
    workspaceId: string;
    data: WorkspaceData;
    text: string;
    onText: (text: string | ((now: string) => string)) => void;
    onOpen: (threadId: string) => void;
    onFindings: (finding?: Finding) => void;
    onLaunch: (slug?: string) => void;
    onWorkflow: () => void;
}

const Home: React.FC<HomeProps> = ({ workspaceId, data, text, onText, onOpen, onFindings, onLaunch, onWorkflow }) => {
    const { fail } = useToasts();
    const { findings, groups, requests, loaded, failed, findingsLoaded, findingsFailed, workflow, refresh } = data;
    const entries = useMemo(() => buildFeed(findings, groups.finished), [findings, groups.finished]);
    const isNew = data.threads.length === 0 && findings.length === 0 && !workflow;
    const counts = SEVERITIES.map((s) => ({ label: s, count: findings.filter((f) => f.severity_label === s).length }));
    const isReady = loaded && (findingsLoaded || findingsFailed || failed);
    const [isStarting, setIsStarting] = useState(false);

    // Opens where things stand; what happened before is above, as in a chat.
    const { scroller, toEnd, onScroll } = useStickToEnd();
    useLayoutEffect(toEnd, [isReady, toEnd]);

    const isHere = useRef(true);
    useEffect(() => {
        isHere.current = true;
        return () => {
            isHere.current = false;
        };
    }, []);

    const start = async (message: string, run: RunOptions) => {
        setIsStarting(true);
        try {
            const id = await api.startTask(workspaceId, message, run);
            // Something new may have been written since.
            onText((now) => (now === text ? '' : now));
            refresh();
            // Gone elsewhere meanwhile: it starts without pulling the person back.
            taskStarted(id, message);
            if (isHere.current) onOpen(id);
            return true;
        } catch (e) {
            fail(e);
            return false;
        } finally {
            setIsStarting(false);
        }
    };

    return (
        <div className="chat">
            <div className="chat__scroll" ref={scroller} onScroll={onScroll}>
                <div className="chat__items">
                    {!isReady && <Loading label="Catching up" />}
                    {isReady && failed && (
                        <News title="Couldn’t load the tasks">
                            <p>You can still start a new one below.</p>
                            <Button look="line" onClick={refresh}>Try again</Button>
                        </News>
                    )}
                    {isReady && !failed && (
                        <>
                            {entries.map((entry) => (
                                <News key={entry.key} kind={entry.kind} at={entry.at} title={entryTitle(entry)}>
                                    <ul className="links">
                                        {entry.kind === 'findings'
                                            ? entry.items.slice(0, SHOWN).map((f) => (
                                                  <li key={f.id}><button type="button" title={f.title} onClick={() => onFindings(f)}><Severity label={f.severity_label} /><span>{f.title}</span><small>{f.severity_label}</small></button></li>
                                              ))
                                            : entry.items.slice(0, SHOWN).map((t) => (
                                                  <li key={t.id}><button type="button" title={t.title} onClick={() => onOpen(t.id)}><StateMark state={t.state} /><span>{t.title}</span></button></li>
                                              ))}
                                        {entry.items.length > SHOWN && (
                                            <li>{entry.kind === 'findings'
                                                ? <button type="button" onClick={() => onFindings()}><small>{entry.items.length - SHOWN} more</small></button>
                                                : <small>and {entry.items.length - SHOWN} more</small>}</li>
                                        )}
                                    </ul>
                                </News>
                            ))}
                            <News title={isNew ? 'Ready when you are' : 'Where things stand'} isWorking={groups.active.some((t) => t.state === 'running')}>
                                <p>{isNew ? 'Nothing has run here yet. Start a workflow, or describe any task below.' : tasksSentence(groups)}{!isNew && findingsLoaded && findings.length === 0 && ' No findings so far.'}</p>
                                {isNew && <FirstWorkflows onPick={onLaunch} />}
                                {findingsFailed && !findingsLoaded && <p className="noted noted--error">The findings couldn’t be loaded. <button type="button" onClick={refresh}>Try again</button></p>}
                                {workflow && !isOver(workflow.status) && <WorkflowProgress workflow={workflow} onOpen={onWorkflow} />}
                                {findings.length > 0 && (
                                    <button type="button" className="tally" onClick={() => onFindings()}>
                                        {counts.map((c) => (
                                            <span key={c.label}><b><Count value={c.count} /></b><small><Severity label={c.label} />{c.label}</small></span>
                                        ))}
                                    </button>
                                )}
                            </News>
                            {!isNew && <div className="starters">
                                <Button look="line" onClick={() => onLaunch()}>Start a workflow</Button>
                                {STARTERS.map((s) => <Button key={s.label} look="line" title={s.text} onClick={() => onText((now) => withSuggestion(now, s.text))}>{s.label}</Button>)}
                            </div>}
                        </>
                    )}
                </div>
            </div>
            <div className="chat__foot">
                <AnimatePresence>
                    {isStarting && <motion.p key="s" className="shimmer starting" initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }}>Starting the task…</motion.p>}
                </AnimatePresence>
                <Composer workspaceId={workspaceId} text={text} onText={onText} placeholder="Describe a task" onSend={start}>
                    <RequestBar workspaceId={workspaceId} requests={requests} onOpen={onOpen} onDecided={refresh} />
                </Composer>
            </div>
        </div>
    );
};

export default Home;
