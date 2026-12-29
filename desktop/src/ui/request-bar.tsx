/** What the workspace's tasks need from a person, one at a time, on top of the composer. */

import { ChevronRight, Close } from '@carbon/icons-react';
import { AnimatePresence, motion } from 'motion/react';
import React, { useEffect, useRef, useState } from 'react';
import { api } from '../api';
import { shortAge, type TaskRequest } from '../model/tasks';
import { Button, Count, IconButton, StateIcon } from './kit';
import { move } from './motion';
import { useToasts } from './toasts';

interface DecideProps {
    workspaceId: string;
    request: TaskRequest;
    onOpen: (threadId: string) => void;
    onDecided: (key: string) => void;
}

/** Approve and Reject, or the way to where it is answered. */
export const RequestActions: React.FC<DecideProps> = ({ workspaceId, request, onOpen, onDecided }) => {
    const { say, fail } = useToasts();
    const [busy, setBusy] = useState(false);
    const { approvalId } = request;
    // One request makes way for the next under the pointer: a click meant for
    // the last must not settle this one.
    const since = useRef(0);
    useEffect(() => {
        since.current = performance.now();
    }, [request.key]);
    if (!approvalId) return <Button look="solid" onClick={() => onOpen(request.threadId)}>Review</Button>;
    const decide = async (approve: boolean) => {
        if (performance.now() - since.current < 500) return;
        setBusy(true);
        try {
            await api.decideApproval(workspaceId, request.threadId, approvalId, approve);
            say(approve ? 'Approved' : 'Rejected');
            onDecided(request.key);
        } catch (e) {
            fail(e);
        } finally {
            setBusy(false);
        }
    };
    return (
        <>
            <Button look="line" disabled={busy} onClick={() => void decide(false)}>Reject</Button>
            <Button look="solid" disabled={busy} onClick={() => void decide(true)}>Approve</Button>
        </>
    );
};

const DISMISSED = 'strobes.dismissed';

/** Requests put aside: nothing is decided, and they still wait under the bell. */
const dismissed = (): string[] => {
    try {
        const list: unknown = JSON.parse(localStorage.getItem(DISMISSED) ?? '[]');
        return Array.isArray(list) ? list.filter((k) => typeof k === 'string') : [];
    } catch {
        return [];
    }
};

const RequestBar: React.FC<{
    workspaceId: string;
    requests: TaskRequest[];
    onOpen: (threadId: string) => void;
    onDecided: () => void;
}> = ({ workspaceId, requests, onOpen, onDecided }) => {
    // By key: the list changes under it on every refresh, and Approve must never
    // land on another request than the one read.
    const [shownKey, setShownKey] = useState('');
    const [settled, setSettled] = useState<string[]>(dismissed);
    const { say } = useToasts();
    const dismiss = (key: string) => {
        localStorage.setItem(DISMISSED, JSON.stringify([...dismissed().filter((k) => k !== key), key].slice(-200)));
        setSettled((s) => [...s, key]);
        say('Dismissed. It’s still under Needs you.');
    };
    const open = requests.filter((r) => !settled.includes(r.key));
    const index = Math.max(0, open.findIndex((r) => r.key === shownKey));
    const request = open[index];
    return (
        <AnimatePresence initial={false}>
            {request && (
                <motion.section
                    key="bar"
                    className="request"
                    aria-label="Needs you"
                    initial={{ height: 0, opacity: 0 }}
                    animate={{ height: 'auto', opacity: 1 }}
                    exit={{ height: 0, opacity: 0 }}
                    transition={move}
                >
                    <AnimatePresence mode="popLayout" initial={false}>
                        <motion.div
                            key={request.key}
                            className="request__row"
                            initial={{ opacity: 0, x: 24 }}
                            animate={{ opacity: 1, x: 0 }}
                            exit={{ opacity: 0, x: -24 }}
                            transition={move}
                        >
                            <StateIcon state="waiting" />
                            <button type="button" className="request__text" onClick={() => onOpen(request.threadId)}>
                                <b title={request.title}>{request.title}</b>
                                <small>{request.taskName}<span>{shortAge(request.since)}</span></small>
                            </button>
                            <RequestActions
                                workspaceId={workspaceId}
                                request={request}
                                onOpen={onOpen}
                                onDecided={(key) => {
                                    setSettled((s) => [...s, key]);
                                    onDecided();
                                }}
                            />
                        </motion.div>
                    </AnimatePresence>
                    <IconButton label="Dismiss" side="top" className="request__close" onClick={() => dismiss(request.key)}><Close size={16} /></IconButton>
                    {open.length > 1 && (
                        <button type="button" className="request__next" onClick={() => setShownKey(open[(index + 1) % open.length].key)}>
                            <Count value={index + 1} /> of {open.length}
                            <ChevronRight size={16} />
                        </button>
                    )}
                </motion.section>
            )}
        </AnimatePresence>
    );
};

export default RequestBar;
