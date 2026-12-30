/** Hands work to another agent on this computer. */

import { ChevronDown, Earth, FolderDetails, Launch } from '@carbon/icons-react';
import React, { useEffect, useState } from 'react';
import { api, type HandoffApp } from '../api';
import { Menu, Spinner } from './kit';
import { Logo } from './logo';
import { AnthropicIcon, ByomIcon, GoogleIcon, OpenAIIcon } from './provider-icons';
import { useToasts } from './toasts';

const ICON: Record<string, React.ReactNode> = {
    claude: <AnthropicIcon size={16} className="brand--anthropic" />, codex: <OpenAIIcon size={16} />, gemini: <GoogleIcon size={16} />, strobes: <Logo size={16} />,
};
const FOLDER = '\u0000folder';

let known: Promise<HandoffApp[]> | null = null;
function useApps(): HandoffApp[] {
    const [apps, setApps] = useState<HandoffApp[]>([]);
    useEffect(() => {
        // Looked up once: installing one is rare, and a restart finds it.
        known ??= api.handoffApps();
        known.then(setApps).catch(() => {
            known = null;
        });
    }, []);
    return apps;
}
const option = (a: HandoffApp) => ({ value: a.id, label: a.label, icon: ICON[a.id] ?? <ByomIcon size={16} /> });

export const OpenTaskIn: React.FC<{ workspaceId: string; threadId: string; title: string }> = ({ workspaceId, threadId, title }) => {
    const { say, fail } = useToasts();
    const apps = useApps();
    const [busy, setBusy] = useState(false);
    const open = async (id: string) => {
        if (busy) return;
        setBusy(true);
        await api.openTaskIn(id, workspaceId, threadId, title).then(() => say(`Opened in ${apps.find((a) => a.id === id)?.label}`), fail);
        setBusy(false);
    };
    return (
        <Menu
            label="Open in another app"
            align="end"
            className="menu-btn--line"
            trigger={<>{busy ? <Spinner size={14} /> : <Launch size={16} />}Open in<ChevronDown size={16} /></>}
            note={apps.length > 0 ? 'Another app gets a record of this task. Secrets are left out where they can be recognised, but some may remain.' : undefined}
            groups={[
                { options: [{ value: 'web', label: 'Strobes on the web', icon: <Earth size={16} /> }], onPick: () => void api.openTaskOnWeb(threadId).catch(fail) },
                { label: 'Continue this task in', options: apps.map(option), onPick: (id: string) => void open(id) },
            ]}
        />
    );
};

export const FixFindingIn: React.FC<{ workspaceId: string; findingId: number }> = ({ workspaceId, findingId }) => {
    const { say, fail } = useToasts();
    // The terminal client has no code to change.
    const apps = useApps().filter((a) => a.id !== 'strobes');
    const [folder, setFolder] = useState<string | null>(null);
    const [busy, setBusy] = useState(false);
    useEffect(() => void api.codeFolder(workspaceId).then(setFolder).catch(() => undefined), [workspaceId]);
    if (apps.length === 0) return null;
    const choose = async () => {
        const picked = await api.chooseCodeFolder(workspaceId);
        if (picked) setFolder(picked);
        return picked;
    };
    const pick = async (id: string) => {
        if (busy) return;
        setBusy(true);
        try {
            if (id === FOLDER) await choose();
            else if (folder || (await choose())) {
                await api.fixFindingIn(id, workspaceId, findingId);
                say(`Opened in ${apps.find((a) => a.id === id)?.label}`);
            }
        } catch (e) {
            fail(e);
        } finally {
            setBusy(false);
        }
    };
    const name = folder?.split(/[\\/]/).filter(Boolean).pop();
    return (
        <Menu
            label="Fix this finding"
            align="end"
            className="menu-btn--solid"
            trigger={<>{busy && <Spinner size={14} />}Fix with<ChevronDown size={16} /></>}
            groups={[
                { label: name ? `Fix in ${name} with` : 'Fix with', options: apps.map(option), onPick: (id: string) => void pick(id) },
                { options: [{ value: FOLDER, label: folder ? 'Use another folder' : 'Choose the code folder', hint: folder ?? undefined, icon: <FolderDetails size={16} /> }], onPick: (id: string) => void pick(id) },
            ]}
        />
    );
};
