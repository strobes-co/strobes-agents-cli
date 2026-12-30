/** How far a workflow is, in one line that opens the rest. */

import { ChevronRight } from '@carbon/icons-react';
import { motion } from 'motion/react';
import React from 'react';
import type { Workflow } from '../api';
import { phasesDone } from '../model/launch';
import { spoken } from '../model/library';
import { useTemplates } from './launcher';
import { slide } from './motion';

/** By its name, not the server's word for it. */
export function useWorkflowName(slug: string | null | undefined): string {
    const { templates } = useTemplates();
    return templates?.find((t) => t.slug === slug)?.name ?? (slug ? spoken(slug.replace(/^custom:/, '')) : 'Workflow');
}

export const WorkflowProgress: React.FC<{ workflow: Workflow; onOpen: () => void }> = ({ workflow, onOpen }) => {
    const name = useWorkflowName(workflow.templateSlug);
    const phases = [...workflow.phases].sort((a, b) => a.order - b.order);
    const at = phases.findIndex((p) => p.status === 'running' || p.status === 'in_progress');
    const { status } = workflow;
    const now = status === 'paused' ? 'Paused' : status === 'pending' ? 'Waiting to start' : at < 0 ? 'Getting ready' : `Phase ${at + 1} of ${phases.length}: ${phases[at].phaseName}`;
    return (
        <button type="button" className="running" onClick={onOpen}>
            <span><strong>{name}</strong><small>{now}</small></span>
            <ChevronRight size={16} />
            <span className="running__bar"><motion.i initial={false} animate={{ scaleX: phases.length ? phasesDone(phases) / phases.length : 0 }} transition={slide} /></span>
        </button>
    );
};
