/** Where to go: the workspace's pages, other workspaces, recent tasks, the organization. */

import { Add, ChevronSort, Edit, Play, Search, Settings as Gear } from '@carbon/icons-react';
import { motion } from 'motion/react';
import React, { useState } from 'react';
import { api, type Run, type Session, type Thread, type Workspace } from '../api';
import { stateOf, taskTitle } from '../model/tasks';
import { Button, Count, Dialog, IconButton, Menu, Spinner, StateIcon, StateMark } from './kit';
import { LIBRARY, ORGANIZATION, type LibraryPage } from './library';
import { Wordmark } from './logo';
import { move } from './motion';
import { useToasts } from './toasts';
import { Loading } from './turns';
import { UpdateButton } from './update';

const ADD = '\u0000add';
const SETTINGS = '\u0000settings';
const SHOWN_WORKSPACES = 8;
/** An organization can have thousands: past this, Search finds them. */
const MOST_WORKSPACES = 60;
const SHOWN_TASKS = 7;

export type SidePage = 'home' | 'findings' | 'assets' | LibraryPage;

interface SidebarProps {
    session: Session;
    workspaces: Workspace[] | null;
    failed: boolean;
    runs: Run[];
    recent: Thread[];
    selected: string | null;
    page: SidePage | 'task';
    activeThreadId: string | null;
    onPage: (page: SidePage) => void;
    onSelect: (id: string) => void;
    onTask: (workspaceId: string, threadId: string) => void;
    onLaunch: () => void;
    onNewTask: () => void;
    onSettings: () => void;
    onSearch: () => void;
    onCreated: (id: string) => void;
    onProfile: (name: string) => void;
    onAddProfile: () => void;
}

const Mark: React.FC = () => <motion.i className="nav__mark" layoutId="nav" transition={move} />;

/** "acme.in.strobes.co" is Acme's; app.strobes.co says nothing, so the profile's name does. */
const orgName = (name: string, host: string): string => {
    const first = host.split('.')[0];
    const said = name !== 'default' ? name : /^(app|www|\d+)?$/.test(first) ? 'Strobes' : first;
    return said.charAt(0).toUpperCase() + said.slice(1);
};

const Sidebar: React.FC<SidebarProps> = (props) => {
    const { session, workspaces, failed, runs, recent, selected, page, activeThreadId } = props;
    const { fail } = useToasts();
    const [isAll, setIsAll] = useState(false);
    const [isNaming, setIsNaming] = useState(false);
    const [name, setName] = useState('');
    const [busy, setBusy] = useState(false);
    const profile = session.profiles.find((p) => p.name === session.current);

    const org = orgName(session.current, profile?.host ?? '');

    // One place is marked: a page of the organization isn't in a workspace.
    const isOrganizations = ORGANIZATION.some((k) => k === page);
    const all = workspaces ?? [];
    // The open one is always in sight, wherever it is in the list.
    const top = all.slice(0, SHOWN_WORKSPACES);
    const current = all.find((w) => w.id === selected);
    const list = isAll ? all.slice(0, MOST_WORKSPACES) : top;
    const shown = current && !list.includes(current) ? [current, ...list.slice(0, -1)] : list;
    const waits = new Set(recent.filter((t) => stateOf(t.status) === 'waiting').map((t) => t.workspace_id));

    const create = async () => {
        if (!name.trim() || busy) return;
        setBusy(true);
        try {
            const id = await api.createWorkspace(name);
            setIsNaming(false);
            setName('');
            props.onCreated(id);
        } catch (e) {
            fail(e);
        } finally {
            setBusy(false);
        }
    };

    return (
        <aside className="side" aria-label="Navigation">
            <div className="side__top" data-tauri-drag-region><Wordmark height={14} /></div>
            <nav>
                <button type="button" className="nav" disabled={!selected} onClick={props.onNewTask}><Edit size={16} /><span>New task</span><kbd>⌘N</kbd></button>
                <button type="button" className="nav" onClick={props.onLaunch}><Play size={16} /><span>Start a workflow</span><kbd>⇧⌘N</kbd></button>
                <button type="button" className="nav" onClick={props.onSearch}><Search size={16} /><span>Search</span><kbd>⌘K</kbd></button>
            </nav>
            <div className="side__scroll">
                <header><h2>Workspaces</h2><IconButton label="New workspace" side="right" onClick={() => setIsNaming(true)}><Add size={16} /></IconButton></header>
                {!workspaces && !failed && <Loading label="Loading" />}
                {workspaces?.length === 0 && <p className="note">Starting a workflow makes one.</p>}
                {shown.map((w) => {
                    const count = runs.filter((r) => r.workspace_id === w.id).length;
                    return (
                        <motion.button key={w.id} layout="position" transition={move} type="button" className="nav nav--text" title={w.name} aria-current={(w.id === selected && !isOrganizations) || undefined} onClick={() => props.onSelect(w.id)}>
                            {w.id === selected && !isOrganizations && <motion.i className="nav__mark" layoutId="workspace" transition={move} />}
                            <span>{w.name || 'Untitled workspace'}</span>
                            {waits.has(w.id) ? <em className="needs">Needs you</em> : count > 0 && <><Spinner size={13} />{count > 1 && <em><Count value={count} /></em>}</>}
                        </motion.button>
                    );
                })}
                {all.length > SHOWN_WORKSPACES && <button type="button" className="nav nav--more" onClick={() => setIsAll((a) => !a)}>{isAll ? 'Show fewer' : 'Show more'}</button>}
                {isAll && all.length > MOST_WORKSPACES && <button type="button" className="nav nav--more" onClick={props.onSearch}>Search all {all.length.toLocaleString()}</button>}
                <header><h2>Recent tasks</h2></header>
                {recent.filter((t) => t.workspace_id).slice(0, SHOWN_TASKS).map((t) => {
                    const state = stateOf(t.status);
                    return (
                        <motion.button key={t.id} layout="position" transition={move} type="button" className="nav nav--text" title={taskTitle(t.title)} aria-current={t.id === activeThreadId || undefined} onClick={() => props.onTask(t.workspace_id!, t.id)}>
                            {t.id === activeThreadId && <Mark />}
                            <span>{taskTitle(t.title)}</span>
                            {(state === 'running' || state === 'waiting' || state === 'queued') && <StateMark state={state} />}
                            {state === 'failed' && <StateIcon state="failed" />}
                        </motion.button>
                    );
                })}
                {workspaces && recent.length === 0 && <p className="note">Your tasks show here.</p>}
            </div>
            <nav className="side__library" aria-label="Library">
                <header><h2>Library</h2></header>
                {ORGANIZATION.map((k) => {
                    const { label, Icon } = LIBRARY[k];
                    return (
                        <button key={k} type="button" className="nav" aria-current={page === k || undefined} disabled={!selected} onClick={() => props.onPage(k)}>
                            {page === k && <Mark />}<Icon size={16} /><span>{label}</span>
                        </button>
                    );
                })}
            </nav>
            <UpdateButton />
            <Menu
                label="Organization"
                className="org"
                trigger={<><i>{org.charAt(0)}</i><span>{org}<small>{profile?.host}</small></span><ChevronSort size={16} /></>}
                groups={[
                    { label: 'Organizations', value: session.current, options: session.profiles.map((p) => ({ value: p.name, label: orgName(p.name, p.host), hint: p.host })), onPick: (n: string) => n !== session.current && props.onProfile(n) },
                    { options: [{ value: ADD, label: 'Add an organization', icon: <Add size={16} /> }, { value: SETTINGS, label: 'Settings', icon: <Gear size={16} /> }], onPick: (v: string) => (v === SETTINGS ? props.onSettings() : props.onAddProfile()) },
                ]}
            />
            <Dialog open={isNaming} title="New workspace" onClose={() => setIsNaming(false)}>
                <form onSubmit={(e) => { e.preventDefault(); void create(); }}>
                    <label className="field"><span>Name</span><input value={name} placeholder="Customer portal pentest" onChange={(e) => setName(e.target.value)} /></label>
                    <div className="dialog__actions">
                        <Button look="line" onClick={() => setIsNaming(false)}>Cancel</Button>
                        <Button type="submit" look="solid" disabled={!name.trim() || busy}>{busy ? 'Creating…' : 'Create'}</Button>
                    </div>
                </form>
            </Dialog>
        </aside>
    );
};

export default Sidebar;
