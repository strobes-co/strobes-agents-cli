/** The few choices the app has; approvals are shared with the terminal. */

import React, { useEffect, useState } from 'react';
import { api, type Session } from '../api';
import { Button, Dialog, Segments, Switch } from './kit';
import { chooseTheme, themeChoice, type ThemeChoice } from './theme';
import { useToasts } from './toasts';

const Setting: React.FC<{ title: string; text: string; children?: React.ReactNode }> = ({ title, text, children }) => (
    <div className="setting"><div><h3>{title}</h3><p>{text}</p></div>{children}</div>
);

const Settings: React.FC<{ open: boolean; session: Session; onSession: (s: Session) => void; onClose: () => void }> = ({ open, session, onSession, onClose }) => {
    const { fail } = useToasts();
    const [theme, setTheme] = useState<ThemeChoice>(themeChoice);
    // The terminal may have changed them since.
    useEffect(() => {
        if (open) void api.session().then(onSession, () => undefined);
    }, [open, onSession]);
    const profile = session.profiles.find((p) => p.name === session.current);
    return (
        <Dialog open={open} title="Settings" className="dialog--wide" onClose={onClose}>
            <Setting title="Appearance" text="How the window looks.">
                <Segments
                    label="Appearance"
                    value={theme}
                    options={[{ value: 'dark', label: 'Dark' }, { value: 'light', label: 'Light' }, { value: 'system', label: 'System' }]}
                    onChange={(t) => { setTheme(t); chooseTheme(t); }}
                />
            </Setting>
            <Setting title="Ask before actions that need approval" text="When off, tasks running on this computer have their actions approved as they come. The terminal uses the same setting.">
                <Switch label="Ask before actions that need approval" on={session.askApprovals} onChange={(on) => void api.setAskApprovals(on).then(onSession, fail)} />
            </Setting>
            <Setting title="Give the agents’ browser its own window" text="Off, Chrome is only in the Browser panel. Some sites treat a browser without a window differently; turn this on if one refuses to load. Applies to browsers opened from now on.">
                <Switch label="Give the agents’ browser its own window" on={!session.hideBrowser} onChange={(on) => void api.setHideBrowser(!on).then(onSession, fail)} />
            </Setting>
            <Setting
                title="Security tools"
                text={session.hasTools ? 'Installed. Agents use the bundled nuclei, nmap, httpx and Python.' : 'Not installed. Agents use whatever this computer has. Run “strobes pack --install” in a terminal to add them.'}
            />
            <Setting title={profile?.email ?? 'Account'} text={`${profile?.host ?? ''}. Signing out also signs the terminal out of this organization.`}>
                <Button look="line" onClick={() => void api.signOut().then((s) => { onClose(); onSession(s); }, fail)}>Sign out</Button>
            </Setting>
            <p className="version">Version {session.version}</p>
        </Dialog>
    );
};

export default Settings;
