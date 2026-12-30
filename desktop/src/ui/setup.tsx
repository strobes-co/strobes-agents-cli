/** What the app needs from this computer: shown once on a Mac, and from Settings. */

import { CheckmarkFilled, type CarbonIconType, FolderOpen, DataVolume, Network_3, Notification, Screen, Tools } from '@carbon/icons-react';
import { motion } from 'motion/react';
import React, { useCallback, useEffect, useRef, useState } from 'react';
import { api, errorText, type Need } from '../api';
import { Button, Spinner } from './kit';
import { Wordmark } from './logo';
import { page } from './motion';

const SEEN = 'strobes.setup';
const LOOK_MS = 2000;

export const isMac = navigator.userAgent.includes('Mac');
/** Only macOS keeps things from an app until someone allows them. */
export const needsSetup = () => isMac && !localStorage.getItem(SEEN);
export const setupSeen = () => localStorage.setItem(SEEN, '1');

interface About {
    icon: CarbonIconType;
    title: string;
    text: string;
    /** What the button does while nobody was asked. */
    action: string;
    /** Said once it was refused. */
    off?: string;
    /** Changed on a page of its own; there is nothing to ask. */
    opens?: boolean;
    isOptional?: boolean;
}

const ABOUT: Record<Need['id'], About> = {
    folders: {
        icon: FolderOpen, title: 'Desktop, Documents and Downloads', action: 'Allow',
        text: 'For agents to work on code or files you keep there. macOS asks about each folder.',
        off: 'At least one folder is off. Turn on all three under Strobes in System Settings.',
    },
    network: {
        icon: Network_3, title: 'Local network', action: 'Allow',
        text: 'For agents to test hosts on your own network. Without it, scans of local addresses find nothing.',
        off: 'Off. Scans of local addresses find nothing until you turn it on in System Settings.',
    },
    notifications: {
        icon: Notification, title: 'Notifications', action: 'Allow',
        text: 'Tells you when a task finishes or needs you while you are in another app.',
        off: 'Off. You won’t hear when a task needs you. Turn it on in System Settings.',
    },
    disk: {
        icon: DataVolume, title: 'Full disk access', action: 'Open System Settings', opens: true, isOptional: true,
        text: 'Only if agents should reach files outside those folders, such as external drives. macOS reopens Strobes after you turn it on.',
    },
    chrome: {
        icon: Screen, title: 'Google Chrome', action: 'Get Chrome', opens: true,
        text: 'The browser agents use on this computer. It keeps its own profile, apart from yours.',
    },
    tools: {
        icon: Tools, title: 'Security tools', action: 'Install',
        text: 'nuclei, nmap, httpx and Python for agents. Without them, agents use what this computer already has.',
    },
};

const Row: React.FC<{ need: Need; onChange: () => Promise<void> }> = ({ need: { id, state }, onChange }) => {
    const [busy, setBusy] = useState(false);
    const [error, setError] = useState('');
    const { icon: Icon, title, text, action, off, opens, isOptional } = ABOUT[id];
    const settings = state === 'off' || opens;
    const act = async () => {
        setError('');
        setBusy(true);
        try {
            await (settings ? api.setupOpen(id) : api.setupAsk(id));
            await onChange();
        } catch (e) {
            setError(errorText(e));
        } finally {
            setBusy(false);
        }
    };
    return (
        <li className="need">
            <Icon size={20} />
            <div>
                <h3>{title}{isOptional && <small>Optional</small>}</h3>
                <p>{state === 'off' && off ? off : text}</p>
                {error && <p className="noted noted--error" role="alert">{error}</p>}
            </div>
            {state === 'on' ? (
                <span className="need__on"><CheckmarkFilled size={16} />{id === 'chrome' || id === 'tools' ? 'Installed' : 'Allowed'}</span>
            ) : (
                <Button look="line" disabled={busy} aria-label={`${state === 'off' ? 'Open System Settings' : action}: ${title}`} onClick={() => void act()}>
                    {busy && <Spinner />}
                    {busy ? (id === 'tools' ? 'Installing' : 'Waiting') : state === 'off' ? 'Open System Settings' : action}
                </Button>
            )}
        </li>
    );
};

const Setup: React.FC<{ onDone: () => void }> = ({ onDone }) => {
    const [needs, setNeeds] = useState<Need[] | null>(null);
    const [error, setError] = useState('');
    const isLooking = useRef(false);
    const look = useCallback(async () => {
        // One can last as long as macOS's own question does.
        if (isLooking.current) return;
        isLooking.current = true;
        try {
            setNeeds(await api.setupCheck());
            setError('');
        } catch (e) {
            setError(errorText(e));
        } finally {
            isLooking.current = false;
        }
    }, []);
    // Changed in System Settings, it shows here without a click.
    useEffect(() => {
        void look();
        const timer = window.setInterval(() => void look(), LOOK_MS);
        return () => window.clearInterval(timer);
    }, [look]);
    const isReady = needs?.every((n) => n.state === 'on' || ABOUT[n.id].isOptional);
    return (
        <main className="setup" data-tauri-drag-region>
            <motion.div variants={page} initial="hidden" animate="shown">
                <Wordmark height={26} />
                <h1>Set up this {isMac ? 'Mac' : 'computer'}</h1>
                <p>{isMac ? 'Agents run commands here, and macOS holds those to what you allow Strobes. You can change this at any time.' : 'What agents use when they work on this computer.'}</p>
                {error && <p className="noted noted--error" role="alert">{error}</p>}
                <ul>{needs?.map((n) => <Row key={n.id} need={n} onChange={look} />)}</ul>
                {isMac && <p className="faint">Strobes itself never uses your camera, microphone or screen recording.</p>}
                <Button look="solid" className="btn--big" onClick={onDone}>{isReady ? 'Done' : 'Continue without the rest'}</Button>
            </motion.div>
        </main>
    );
};

export default Setup;
