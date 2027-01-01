/** Where a task is described or a message written. Enter sends, Shift+Enter breaks the line. */

import { Add, ChevronDown, Close, Document, Send, StopFilledAlt } from '@carbon/icons-react';
import { AnimatePresence, motion } from 'motion/react';
import React, { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { api, type LocalModel, type Model, type RunOptions } from '../api';
import { useAsksApprovals } from './approvals';
import { IconButton, Menu, Spinner, Switch, Tip } from './kit';
import { move, pop } from './motion';
import { ModelIcon } from './provider-icons';
import { useSlash } from './slash';
import { AddModelServer, MODELS_CHANGED } from './model-server';
import { useToasts } from './toasts';

const KEY = 'strobes.run-options';
const EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max'];
const EFFORT_LABEL: Record<string, string> = { low: 'Low', medium: 'Medium', high: 'High', xhigh: 'X-high', max: 'Max' };
/** The Strobes-hosted model. */
const SAI = 46;
/** The organization's own models are numbered from here. */
const CUSTOM_FROM = 1000;
const LOCAL_MS = 15_000;
const ADD_SERVER = 'add a server';
const plainName = (name: string) => name.replace(/:latest$/, '');
const MAX_FILE = 25 * 1024 * 1024;

function saved(): RunOptions {
    try {
        const v = JSON.parse(localStorage.getItem(KEY) ?? '{}');
        return { model: typeof v.model === 'number' ? v.model : null, effort: EFFORTS.includes(v.effort) ? v.effort : null };
    } catch {
        return { model: null, effort: null };
    }
}

function store(run: RunOptions): void {
    localStorage.setItem(KEY, JSON.stringify(run));
}

/** Getting a model ready outlives the page it was picked on. Until it is, nothing
 *  is sent from any page: it would go to another model. */
let gettingReady = '';
const PICKING = 'model-picking';
function pickingIs(name: string): void {
    gettingReady = name;
    window.dispatchEvent(new Event(PICKING));
}

interface Attached {
    key: number;
    name: string;
    /** Its place in the workspace, once it is there. */
    path?: string;
}

const toBase64 = (file: File) =>
    new Promise<string>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(String(reader.result).split(',')[1] ?? '');
        reader.onerror = () => reject(new Error(`${file.name} couldn’t be read.`));
        reader.readAsDataURL(file);
    });

interface ComposerProps {
    workspaceId: string;
    text: string;
    onText: (text: string) => void;
    placeholder: string;
    /** Resolves to whether it went out; what was written stays if not. */
    onSend: (text: string, run: RunOptions) => Promise<boolean>;
    /** Set while the task runs: an empty box offers to stop it. */
    onStop?: () => void;
    children?: React.ReactNode;
}

const Composer: React.FC<ComposerProps> = ({ workspaceId, text, onText, placeholder, onSend, onStop, children }) => {
    const { fail } = useToasts();
    const [run, setRun] = useState<RunOptions>(saved);
    const [models, setModels] = useState<Model[]>([]);
    /** Those on this computer; null until known. */
    const [local, setLocal] = useState<LocalModel[] | null>(null);
    /** Being loaded to see how much it can read here. */
    const [preparing, setPreparing] = useState(gettingReady);
    const looks = useRef(0);
    const [isAdding, setIsAdding] = useState(false);
    const [defaultId, setDefaultId] = useState<number | null>(null);
    const [files, setFiles] = useState<Attached[]>([]);
    const [isSending, setIsSending] = useState(false);
    const [isOver, setIsOver] = useState(false);
    const input = useRef<HTMLTextAreaElement>(null);
    const picker = useRef<HTMLInputElement>(null);
    const nextKey = useRef(0);
    const sentAt = useRef(0);

    useEffect(() => {
        api.models()
            .then((m) => {
                setModels(m.models);
                setDefaultId(m.default_id);
            })
            .catch(() => undefined);
    }, []);
    // They come and go with Ollama being started and stopped.
    useEffect(() => {
        const look = () => {
            if (document.hidden) return;
            looks.current += 1;
            const mine = looks.current;
            void api.localModels().then((all) => mine === looks.current && setLocal(all), () => undefined);
        };
        const onPicking = () => {
            setPreparing(gettingReady);
            setRun(saved());
            looks.current += 1;
            look();
        };
        look();
        const timer = window.setInterval(look, LOCAL_MS);
        window.addEventListener('focus', look);
        window.addEventListener(MODELS_CHANGED, look);
        window.addEventListener(PICKING, onPicking);
        return () => {
            window.clearInterval(timer);
            window.removeEventListener('focus', look);
            window.removeEventListener(MODELS_CHANGED, look);
            window.removeEventListener(PICKING, onPicking);
        };
    }, []);

    // Grows with its text; the stylesheet caps it.
    useLayoutEffect(() => {
        const el = input.current;
        if (!el) return;
        el.style.height = '0';
        el.style.height = `${el.scrollHeight}px`;
    }, [text]);
    useEffect(() => input.current?.focus({ preventScroll: true }), []);

    const [asks, setAsks] = useAsksApprovals();
    const slash = useSlash(text, (t) => { onText(t); input.current?.focus({ preventScroll: true }); });

    const choose = (next: RunOptions) => {
        setRun(next);
        store(next);
    };
    const add = (list: FileList | File[]) => {
        [...list].forEach(async (file) => {
            nextKey.current += 1;
            const key = nextKey.current;
            const drop = () => setFiles((all) => all.filter((f) => f.key !== key));
            if (file.size > MAX_FILE) return fail(`${file.name} is over 25 MB.`);
            setFiles((all) => [...all, { key, name: file.name }]);
            try {
                const path = await api.upload(workspaceId, file.name, await toBase64(file));
                setFiles((all) => all.map((f) => (f.key === key ? { ...f, path } : f)));
            } catch (e) {
                drop();
                fail(e);
            }
        });
    };

    // A model of another organization would be refused. One that may be on this
    // computer is kept until that is known: the task must not go elsewhere.
    const isMaybeLocal = local === null && (run.model ?? 0) >= CUSTOM_FROM;
    const model = models.length === 0 || isMaybeLocal || models.some((m) => m.id === run.model) || local?.some((m) => m.id === run.model) ? run.model : null;
    const isUploading = files.some((f) => !f.path);
    const canSend = !!text.trim() && !isSending && !isUploading && !preparing;
    const send = async () => {
        if (!canSend) return;
        sentAt.current = performance.now();
        setIsSending(true);
        const refs = files.map((f) => `[workspace file: ${f.path}]`).join(' ');
        const isSent = await onSend(refs ? `${text.trim()}\n\n${refs}` : text.trim(), { ...run, model });
        // Only those that went: more may have been added meanwhile.
        if (isSent) setFiles((all) => all.filter((f) => !files.includes(f)));
        // As it was written; the files are still attached. Unless something new is there.
        else if (!input.current?.value.trim()) onText(text);
        setIsSending(false);
    };
    const showsStop = !!onStop && !text.trim() && !isSending;
    const defaultModel = models.find((m) => m.id === defaultId);
    const here = local?.find((m) => m.id !== null && m.id === model);
    const current = here ? { id: here.id!, name: plainName(here.name) } : models.find((m) => m.id === model) ?? (model === null ? defaultModel : undefined);
    // Ours first, then the rest as the server orders them.
    const option = (m: Model) => ({ value: m.id, label: m.name, hint: m.id === defaultId ? 'Your organization’s default' : undefined, icon: <ModelIcon id={m.id} name={m.name} /> });
    const builtIn = models.filter((m) => m.id < CUSTOM_FROM).sort((a, b) => Number(b.id === SAI) - Number(a.id === SAI)).map(option);
    const custom = models.filter((m) => m.id >= CUSTOM_FROM).map(option);
    const own = (local ?? []).filter((m) => !m.isRemoved || (m.id !== null && m.id === model)).map((m) => ({
        value: m.id ?? m.name, label: plainName(m.name), icon: <ModelIcon id={0} name={m.name} />, isOff: !!m.problem && (m.id === null || m.id !== model),
        hint: m.problem ?? (m.runner === 'server' ? 'Your server' : m.runner === 'ollama' ? 'Ollama' : 'LM Studio'),
    }));
    const pickLocal = (picked: number | string) => {
        if (picked === ADD_SERVER) return setIsAdding(true);
        const m = local?.find((x) => (x.id ?? x.name) === picked);
        return m && void useLocal(m.name);
    };
    const useLocal = async (name: string) => {
        if (gettingReady) return;
        pickingIs(name);
        try {
            const id = await api.useLocalModel(name);
            // Not known to be local yet: kept, as the list may be older than it.
            setLocal((all) => all?.map((m) => (m.name === name ? { ...m, id } : m)) ?? null);
            store({ ...saved(), model: id });
        } catch (e) {
            fail(e);
        } finally {
            pickingIs('');
        }
    };
    // The default is kept as such, so it follows when the organization changes it.
    const pickModel = (m: number) => choose({ ...run, model: m === defaultId ? null : m });

    return (
        <div className="composer">
            {children}
            <AddModelServer open={isAdding} onClose={() => setIsAdding(false)} onAdded={(name) => name && void useLocal(name)} />
            {slash.menu}
            <div
                className={isOver ? 'composer__box composer__box--over' : 'composer__box'}
                onDragOver={(e) => {
                    if (!e.dataTransfer.types.includes('Files')) return;
                    e.preventDefault();
                    setIsOver(true);
                }}
                onDragLeave={() => setIsOver(false)}
                onDrop={(e) => {
                    e.preventDefault();
                    setIsOver(false);
                    add(e.dataTransfer.files);
                }}
            >
                <AnimatePresence initial={false}>
                    {files.length > 0 && (
                        <motion.div className="composer__files" initial={{ height: 0, opacity: 0 }} animate={{ height: 'auto', opacity: 1 }} exit={{ height: 0, opacity: 0 }} transition={move}>
                            <AnimatePresence mode="popLayout">
                                {files.map((f) => (
                                    <motion.span key={f.key} layout className="chip" initial={{ opacity: 0, scale: 0.8 }} animate={{ opacity: 1, scale: 1 }} exit={{ opacity: 0, scale: 0.8 }} transition={pop}>
                                        {f.path ? <Document size={16} /> : <Spinner size={12} />}
                                        {f.name}
                                        <button type="button" aria-label={`Remove ${f.name}`} onClick={() => setFiles((all) => all.filter((x) => x.key !== f.key))}><Close size={16} /></button>
                                    </motion.span>
                                ))}
                            </AnimatePresence>
                        </motion.div>
                    )}
                </AnimatePresence>
                <textarea
                    ref={input}
                    rows={1}
                    aria-label={placeholder}
                    placeholder={placeholder}
                    value={text}
                    onChange={(e) => onText(e.target.value)}
                    onPaste={(e) => {
                        if (e.clipboardData.files.length === 0) return;
                        e.preventDefault();
                        add(e.clipboardData.files);
                    }}
                    onKeyDown={(e) => {
                        if (slash.onKey(e)) return;
                        if (e.key !== 'Enter' || e.shiftKey || e.nativeEvent.isComposing) return;
                        e.preventDefault();
                        void send();
                    }}
                />
                <div className="composer__bar">
                    <input ref={picker} type="file" multiple hidden onChange={(e) => { if (e.target.files) add(e.target.files); e.target.value = ''; }} />
                    <IconButton label="Add files" side="top" onClick={() => picker.current?.click()}><Add size={20} /></IconButton>
                    {asks !== null && (
                        <Tip label={asks ? 'Actions that need approval wait for you' : 'Actions are approved as they come, in every task on this computer'} side="top">
                            <span className="composer__auto"><Switch label="Auto-approve" on={!asks} onChange={(on) => void setAsks(!on).catch(fail)} />Auto-approve</span>
                        </Tip>
                    )}
                    <span className="gap" />
                    <Menu
                        label="Model and effort"
                        align="end"
                        trigger={preparing ? <><Spinner size={14} />Getting {plainName(preparing)} ready</> : <>{current && <ModelIcon id={current.id} name={current.name} size={14} />}<span className="cut">{current?.name ?? (model === null ? 'Default model' : 'Your model')}</span>{run.effort && <em>{EFFORT_LABEL[run.effort]}</em>}<ChevronDown size={16} /></>}
                        groups={[
                            { label: 'On this computer', value: here?.id, options: [...own, { value: ADD_SERVER, label: 'Add a model server', icon: <Add size={16} /> }], onPick: pickLocal },
                            { label: 'Models', value: current?.id, options: builtIn, onPick: pickModel },
                            { label: 'Your models', value: current?.id, options: custom, onPick: pickModel },
                        ]}
                        footer={{ label: 'Effort', value: run.effort ?? '', options: [{ value: '', label: 'Auto' }, ...EFFORTS.map((e) => ({ value: e, label: EFFORT_LABEL[e] }))], onPick: (e) => choose({ ...run, effort: e || null }) }}
                    />
                    <Tip label={showsStop ? 'Stop' : 'Send'} side="top" keys={showsStop ? undefined : '↵'}>
                        <motion.button
                            type="button"
                            className="send"
                            aria-label={showsStop ? 'Stop' : 'Send'}
                            disabled={!showsStop && !canSend}
                            whileTap={{ scale: 0.9 }}
                            onClick={() => {
                                if (!showsStop) return void send();
                                // The second click of a double click on Send.
                                if (performance.now() - sentAt.current > 700) onStop();
                            }}
                        >
                            <AnimatePresence mode="popLayout" initial={false}>
                                <motion.span key={isSending ? 'busy' : showsStop ? 'stop' : 'send'} initial={{ opacity: 0, scale: 0.5 }} animate={{ opacity: 1, scale: 1 }} exit={{ opacity: 0, scale: 0.5 }} transition={pop}>
                                    {isSending ? <Spinner size={16} /> : showsStop ? <StopFilledAlt size={16} /> : <Send size={20} />}
                                </motion.span>
                            </AnimatePresence>
                        </motion.button>
                    </Tip>
                </div>
            </div>
        </div>
    );
};

export default Composer;
