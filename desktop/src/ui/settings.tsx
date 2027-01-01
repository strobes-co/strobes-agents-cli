/** The few choices the app has; approvals are shared with the terminal. */

import React, { useEffect, useState } from 'react';
import { api, type Session } from '../api';
import { tellApprovals } from './approvals';
import { Button, Dialog, Segments, Switch } from './kit';
import AiSettings from './library/ai-settings';
import { isMac } from './setup';
import { chooseTheme, themeChoice, type ThemeChoice } from './theme';
import { AddModelServer, ModelServers } from './model-server';
import { useToasts } from './toasts';
import { VersionSetting } from './update';

const Setting: React.FC<{ title: string; text: string; children?: React.ReactNode }> = ({ title, text, children }) => (
    <div className="setting"><div><h3>{title}</h3><p>{text}</p></div>{children}</div>
);

const Settings: React.FC<{ open: boolean; session: Session; onSession: (s: Session) => void; onSetup: () => void; onClose: () => void }> = ({ open, session, onSession, onSetup, onClose }) => {
    const { fail, say } = useToasts();
    const [which, setWhich] = useState<'app' | 'ai'>('app');
    const [theme, setTheme] = useState<ThemeChoice>(themeChoice);
    // The terminal may have changed them since.
    useEffect(() => {
        if (open) void api.session().then(onSession, () => undefined);
    }, [open, onSession]);
    const profile = session.profiles.find((p) => p.name === session.current);
    const [isAdding, setIsAdding] = useState(false);
    return (
        <>
        <AddModelServer open={isAdding} onClose={() => setIsAdding(false)} onAdded={(name) => say(name ? `${name} is in the model menu` : 'Its models are in the model menu')} />
        <Dialog open={open} title="Settings" className="dialog--wide" onClose={onClose}>
            <div className="settings__which"><Segments label="Which" value={which} options={[{ value: 'app', label: 'This app' }, { value: 'ai', label: 'AI' }]} onChange={setWhich} /></div>
            {which === 'ai' ? <AiSettings /> : <>
            <Setting title="Appearance" text="How the window looks.">
                <Segments
                    label="Appearance"
                    value={theme}
                    options={[{ value: 'dark', label: 'Dark' }, { value: 'light', label: 'Light' }, { value: 'system', label: 'System' }]}
                    onChange={(t) => { setTheme(t); chooseTheme(t); }}
                />
            </Setting>
            <Setting title="Ask before actions that need approval" text="When off, tasks running on this computer have their actions approved as they come. The terminal uses the same setting.">
                <Switch label="Ask before actions that need approval" on={session.askApprovals} onChange={(on) => void api.setAskApprovals(on).then((s) => { onSession(s); tellApprovals(s); }, fail)} />
            </Setting>
            <Setting title="Give the agents’ browser its own window" text="Off, Chrome is only in the Browser panel. Some sites treat a browser without a window differently; turn this on if one refuses to load. Applies to browsers opened from now on.">
                <Switch label="Give the agents’ browser its own window" on={!session.hideBrowser} onChange={(on) => void api.setHideBrowser(!on).then(onSession, fail)} />
            </Setting>
            <ModelServers onAdd={() => { onClose(); setIsAdding(true); }} />
            <Setting title={isMac ? 'Permissions and tools' : 'Browser and tools'} text={isMac ? 'What macOS lets agents reach, Chrome and the security tools.' : 'Chrome and the security tools agents use.'}>
                <Button look="line" onClick={() => { onClose(); onSetup(); }}>Check</Button>
            </Setting>
            <Setting title={profile?.email ?? 'Account'} text={`${profile?.host ?? ''}. Signing out also signs the terminal out of this organization.`}>
                <Button look="line" onClick={() => void api.signOut().then((s) => { onClose(); onSession(s); }, fail)}>Sign out</Button>
            </Setting>
            <Setting title="Update automatically" text="New versions are downloaded in the background and installed when you quit. What is running is never interrupted.">
                <Switch label="Update automatically" on={session.updatesItself} onChange={(on) => void api.setUpdatesItself(on).then(onSession, fail)} />
            </Setting>
            <VersionSetting version={session.version} />
            </>}
        </Dialog>
        </>
    );
};

export default Settings;
