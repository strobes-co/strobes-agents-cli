/** New versions of the app: how far they are, and the way to restart for one. */

import { Renew } from '@carbon/icons-react';
import React, { useCallback, useEffect, useState } from 'react';
import { api, onUpdate, type UpdateState } from '../api';
import { Button, Confirm, type Ask } from './kit';
import { useToasts } from './toasts';

export function useUpdate(): UpdateState {
    const [update, setUpdate] = useState<UpdateState>({ state: 'idle' });
    useEffect(() => {
        // Told since is newer than what was asked for.
        let isOld = false;
        const off = onUpdate((u) => { isOld = true; setUpdate(u); });
        api.updateState().then((u) => { if (!isOld) setUpdate(u); }, () => undefined);
        return () => void off.then((f) => f());
    }, []);
    return update;
}

export function updateText(u: UpdateState): string {
    switch (u.state) {
        case 'checking': return 'Looking for a new version.';
        case 'fetching': return `Downloading version ${u.version}${u.percent === null ? '' : `, ${u.percent}%`}.`;
        case 'ready': return u.byItself ? `Version ${u.version} is installed when you quit, or restart now.` : `Version ${u.version} is ready. Your computer may ask for your password to install it.`;
        case 'latest': return 'This is the latest version.';
        case 'failed': return u.message;
        default: return 'Look for a new version at any time.';
    }
}

/** Restarts for the update, and asks first when that ends something. */
export function useRestart(): { restart: () => void; isBusy: boolean; dialog: React.ReactNode } {
    const { fail } = useToasts();
    const [ask, setAsk] = useState<Ask | null>(null);
    const [isBusy, setIsBusy] = useState(false);
    const go = useCallback(async (isSure: boolean) => {
        setIsBusy(true);
        try {
            if (await api.restartToUpdate(isSure)) return;
            setAsk({
                title: 'Restart now?',
                body: 'Commands that run on this computer are stopped. Workflows pause, and go on once the app is back.',
                action: 'Restart',
                isSafe: true,
                run: () => void go(true),
            });
        } catch (e) { fail(e); }
        setIsBusy(false);
    }, [fail]);
    return { restart: () => void go(false), isBusy, dialog: <Confirm ask={ask} onClose={() => setAsk(null)} /> };
}

/** In the side nav, and only while there is something to restart for. */
export const UpdateButton: React.FC = () => {
    const update = useUpdate();
    const { restart, isBusy, dialog } = useRestart();
    if (update.state !== 'ready') return null;
    return (
        <>
            <button type="button" className="nav nav--update" disabled={isBusy} title={updateText(update)} onClick={restart}>
                <Renew size={16} /><span>{isBusy ? 'Restarting…' : 'Restart to update'}</span><em>{update.version}</em>
            </button>
            {dialog}
        </>
    );
};

/** What Settings say about the version, with the one thing to do about it. */
export const VersionSetting: React.FC<{ version: string }> = ({ version }) => {
    const update = useUpdate();
    const { restart, isBusy, dialog } = useRestart();
    const isGoing = update.state === 'checking' || update.state === 'fetching';
    return (
        <div className="setting">
            <div><h3>Version {version}</h3><p role="status">{updateText(update)}</p></div>
            {update.state === 'ready'
                ? <Button look="solid" disabled={isBusy} onClick={restart}>{isBusy ? 'Restarting…' : 'Restart to update'}</Button>
                : <Button look="line" disabled={isGoing} onClick={() => void api.lookForUpdate().catch(() => undefined)}>Check now</Button>}
            {dialog}
        </div>
    );
};
