/** An open task, and how it is going. */

import { Laptop } from '@carbon/icons-react';
import { AnimatePresence, motion } from 'motion/react';
import React, { useMemo } from 'react';
import { api } from '../api';
import { stateOf, taskTitle, type TaskState } from '../model/tasks';
import Conversation from './conversation';
import { OpenTaskIn } from './handoff';
import { StateMark } from './kit';
import { useToasts } from './toasts';
import { useTranscript } from './use-transcript';
import type { WorkspaceData } from './use-workspace';

interface TaskPageProps {
    workspaceId: string;
    threadId: string;
    data: WorkspaceData;
    isAttached: boolean;
    onOpen: (id: string) => void;
    onFinding: (id: number) => void;
}

const TaskPage: React.FC<TaskPageProps> = ({ workspaceId, threadId, data, isAttached, onOpen, onFinding }) => {
    const { fail } = useToasts();
    const thread = data.threads.find((t) => t.id === threadId);
    const listed = thread ? stateOf(thread.status) : 'idle';
    const conversation = useTranscript(threadId, listed === 'running' || listed === 'queued');
    const pending = useMemo(() => new Set(data.approvals.filter((a) => a.thread_id === threadId).map((a) => a.id)), [data.approvals, threadId]);
    const others = useMemo(() => data.requests.filter((r) => r.threadId !== threadId), [data.requests, threadId]);
    // The open conversation knows first when its agent starts, stops or asks.
    const state: TaskState = conversation.question
        ? 'waiting'
        : conversation.running
          ? 'running'
          : conversation.running === false && (listed === 'running' || listed === 'queued')
            ? 'done'
            : listed === 'queued' && conversation.isGoing
              ? 'running'
              : listed;
    const title = taskTitle(thread?.title);
    const stop = () => void api.stopTask(workspaceId, threadId).then(() => { conversation.refresh(); data.refresh(); }, fail);
    return (
        <>
            <header className="head" data-tauri-drag-region>
                {thread && <motion.span className="head__title" initial={{ opacity: 0 }} animate={{ opacity: 1 }}><StateMark state={state} /><h1 title={title}>{title}</h1></motion.span>}
                <span className="gap" />
                <AnimatePresence>
                    {isAttached && <motion.span key="here" className="head__here" initial={{ opacity: 0, x: 6 }} animate={{ opacity: 1, x: 0 }} exit={{ opacity: 0 }}><Laptop size={16} />On this computer</motion.span>}
                </AnimatePresence>
                <OpenTaskIn workspaceId={workspaceId} threadId={threadId} title={title} />
            </header>
            <Conversation
                workspaceId={workspaceId}
                threadId={threadId}
                title={title}
                state={state}
                data={conversation}
                isAttached={isAttached}
                pendingApprovals={pending}
                otherRequests={others}
                onOpen={onOpen}
                onChanged={data.refresh}
                onStop={stop}
                onFinding={onFinding}
            />
        </>
    );
};

export default TaskPage;
