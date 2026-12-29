/** Sign in through the browser, or with a MasterKey. */

import { AnimatePresence, motion } from 'motion/react';
import React, { useEffect, useState } from 'react';
import { api, errorText, type Session } from '../api';
import { Button, Fold } from './kit';
import { Wordmark } from './logo';
import { page } from './motion';
import { Loading } from './turns';

const SignIn: React.FC<{ url?: string; onDone: (session: Session) => void; onCancel?: () => void }> = ({ url: known, onDone, onCancel }) => {
    const [url, setUrl] = useState(known || 'https://app.strobes.co');
    const [withKey, setWithKey] = useState(false);
    const [orgId, setOrgId] = useState('');
    const [key, setKey] = useState('');
    const [login, setLogin] = useState<{ link: string; code: string; interval: number } | null>(null);
    const [busy, setBusy] = useState(false);
    const [error, setError] = useState('');

    useEffect(() => {
        if (!login) return undefined;
        let timer = 0;
        let isOver = false;
        const poll = async () => {
            try {
                const session = await api.loginPoll();
                if (isOver) return;
                if (session) onDone(session);
                else timer = window.setTimeout(poll, login.interval * 1000);
            } catch (e) {
                if (isOver) return;
                setError(errorText(e));
                setLogin(null);
            }
        };
        timer = window.setTimeout(poll, login.interval * 1000);
        return () => {
            isOver = true;
            window.clearTimeout(timer);
        };
    }, [login, onDone]);

    const submit = async (e: React.FormEvent) => {
        e.preventDefault();
        setBusy(true);
        setError('');
        try {
            if (withKey) onDone(await api.loginKey(url, orgId, key));
            else setLogin(await api.loginStart(url));
        } catch (err) {
            setError(errorText(err));
        } finally {
            setBusy(false);
        }
    };
    return (
        <main className="sign-in" data-tauri-drag-region>
            <Wordmark height={26} />
            <AnimatePresence mode="wait" initial={false}>
                {login ? (
                    <motion.div key="wait" variants={page} initial="hidden" animate="shown" exit="gone">
                        <h1>Finish in your browser</h1>
                        <p>Check that the code matches, pick your organization and click Authorize.</p>
                        <p className="sign-in__code">{[...login.code].map((c, i) => <motion.span key={i} initial={{ opacity: 0, y: 10 }} animate={{ opacity: 1, y: 0 }} transition={{ delay: 0.1 + i * 0.035 }}>{c}</motion.span>)}</p>
                        <Loading label="Waiting for you to authorize" />
                        <div className="dialog__actions">
                            <Button look="line" onClick={() => { void api.loginCancel().catch(() => undefined); setLogin(null); }}>Back</Button>
                            <Button look="line" onClick={() => void api.openLink(login.link).catch((e) => setError(errorText(e)))}>Open the page again</Button>
                        </div>
                    </motion.div>
                ) : (
                    <motion.form key="form" variants={page} initial="hidden" animate="shown" exit="gone" onSubmit={(e) => void submit(e)}>
                        <h1>Sign in to Strobes</h1>
                        <label className="field"><span>Strobes URL</span><input value={url} spellCheck={false} onChange={(e) => setUrl(e.target.value)} /></label>
                        <Fold open={withKey}>
                            <div className="sign-in__key">
                                <label className="field"><span>Organization ID</span><input value={orgId} spellCheck={false} onChange={(e) => setOrgId(e.target.value)} /></label>
                                <label className="field"><span>MasterKey</span><input type="password" autoComplete="off" value={key} onChange={(e) => setKey(e.target.value)} /></label>
                            </div>
                        </Fold>
                        {error && <p className="noted noted--error">{error}</p>}
                        <Button type="submit" look="solid" className="btn--big" disabled={busy || !url.trim() || (withKey && (!orgId.trim() || !key.trim()))}>
                            {busy ? 'One moment…' : withKey ? 'Sign in' : 'Continue in the browser'}
                        </Button>
                        <div className="dialog__actions">
                            <Button look="line" onClick={() => setWithKey((k) => !k)}>{withKey ? 'Use the browser' : 'Use a MasterKey'}</Button>
                            {onCancel && <Button look="line" onClick={onCancel}>Cancel</Button>}
                        </div>
                    </motion.form>
                )}
            </AnimatePresence>
        </main>
    );
};

export default SignIn;
