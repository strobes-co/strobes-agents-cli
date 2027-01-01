/** The pages beside a workspace's home: some are the workspace's, some the organization's library. */

import { Activity, DataTable, Education, Flow, FlowConnection, Notebook, type CarbonIconType } from '@carbon/icons-react';

export type LibraryPage = 'traffic' | 'tables' | 'paths' | 'learnings' | 'skills' | 'workflows';

export const LIBRARY: Record<LibraryPage, { label: string; Icon: CarbonIconType }> = {
    paths: { label: 'Attack paths', Icon: FlowConnection },
    traffic: { label: 'HTTP history', Icon: Activity },
    tables: { label: 'Tables', Icon: DataTable },
    learnings: { label: 'Learnings', Icon: Education },
    workflows: { label: 'Workflows', Icon: Flow },
    skills: { label: 'Skills', Icon: Notebook },
};

export const ORGANIZATION = ['workflows', 'skills'] as const;
export const isOrganizations = (kind: string): boolean => (ORGANIZATION as readonly string[]).includes(kind);
