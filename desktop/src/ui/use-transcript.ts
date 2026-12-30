/** One task's conversation: its saved events, and the text being written now. */

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api, errorText, onChat } from '../api';
import {
    appendLive, buildTranscript, mergeEvents, nextAfterSeq, pruneLive,
    type EventMap, type LiveText, type Transcript,
} from '../model/transcript';

const RUNNING_POLL_MS = 2500;
const IDLE_POLL_MS = 15_000;
/** Several events come at once; read them together. */
const COALESCE_MS = 250;

/** Tasks started here a moment ago, with their first message: neither the list
 *  nor the saved events have them yet, and the page has something to show. */
const started = new Map<string, string>();
export const taskStarted = (threadId: string, text: string): void => void started.set(threadId, text);

export interface Conversation extends Transcript {
    /** What it was started with, until that is saved. */
    firstWords: string;
    /** When something was last heard of it, in ms. */
    heardAt: number;
    /** What the run says it waits for, like this computer's model. */
    waitsText: string;
    live: LiveText[];
    loaded: boolean;
    error: string;
    /** The last message didn't go through. */
    refused: boolean;
    /** null until this app's own connection says so; the lists know otherwise. */
    running: boolean | null;
    reconnecting: boolean;
    refresh: () => void;
    markRunning: () => void;
    /** A new message is on its way: what was refused before is settled. */
    clearRefusal: () => void;
}

/** The tasks opened last, to show at once on return; only what is new is read then. */
const recent = new Map<string, EventMap>();
const MAX_RECENT = 8;
/** Counts account changes: an answer still on its way at one isn't kept. */
const accounts = { current: 0 };

function remember(threadId: string, events: EventMap): void {
    recent.delete(threadId);
    recent.set(threadId, events);
    const oldest = recent.keys().next().value;
    if (recent.size > MAX_RECENT && oldest) recent.delete(oldest);
}

/** Another account: nothing of the last one is kept. */
export function forgetTranscripts(): void {
    accounts.current += 1;
    recent.clear();
}

/** Mounted once per task (keyed), so nothing leaks from one into the next. */
export function useTranscript(threadId: string, isRunning: boolean): Conversation {
    const [events, setEvents] = useState<EventMap>(() => recent.get(threadId) ?? new Map());
    const [live, setLive] = useState<LiveText[]>([]);
    const [loaded, setLoaded] = useState(events.size > 0);
    /** Reading failed: goes away once it works again. */
    const [readError, setReadError] = useState('');
    /** The server refused or a run broke: stays until the next message. */
    const [runError, setRunError] = useState('');
    const [running, setRunning] = useState<boolean | null>(() => (started.has(threadId) ? true : null));
    const [firstWords] = useState(() => started.get(threadId) ?? '');
    const [spokeAt, setSpokeAt] = useState(0);
    const [waitsText, setWaitsText] = useState('');
    const [reconnecting, setReconnecting] = useState(false);
    const eventsRef = useRef<EventMap>(events);
    const reading = useRef(false);
    const again = useRef(false);
    const mounted = useRef(true);
    const [account] = useState(() => accounts.current);

    const refresh = useCallback(() => {
        if (reading.current) {
            again.current = true;
            return;
        }
        reading.current = true;
        api.threadEvents(threadId, nextAfterSeq(eventsRef.current))
            .then((list) => {
                if (!mounted.current) return;
                const fresh = list.filter((e) => !eventsRef.current.has(e.id));
                eventsRef.current = mergeEvents(eventsRef.current, list);
                if (accounts.current === account) remember(threadId, eventsRef.current);
                setEvents(eventsRef.current);
                setLive((l) => pruneLive(l, fresh));
                setReadError('');
            })
            .catch((e) => mounted.current && setReadError(errorText(e)))
            .finally(() => {
                reading.current = false;
                if (!mounted.current) return;
                setLoaded(true);
                if (again.current) {
                    again.current = false;
                    refresh();
                }
            });
    }, [threadId, account]);

    useEffect(() => {
        mounted.current = true;
        refresh();
        return () => {
            mounted.current = false;
        };
    }, [refresh]);

    const goes = running ?? isRunning;
    useEffect(() => {
        const timer = window.setInterval(() => !document.hidden && refresh(), goes ? RUNNING_POLL_MS : IDLE_POLL_MS);
        return () => window.clearInterval(timer);
    }, [refresh, goes]);

    useEffect(() => {
        let pending = 0;
        let clearing = 0;
        const soon = () => {
            if (!pending)
                pending = window.setTimeout(() => {
                    pending = 0;
                    refresh();
                }, COALESCE_MS);
        };
        const off = onChat((e) => {
            if (e.threadId !== threadId) return;
            if (e.kind === 'text') {
                // The next run is on: its text stays.
                window.clearTimeout(clearing);
                setRunning(true);
                setSpokeAt(Date.now());
                setWaitsText('');
                setLive((l) => appendLive(l, { taskId: e.taskId ?? '', thinking: e.thinking, text: e.text }));
            } else if (e.kind === 'changed') soon();
            else if (e.kind === 'waiting') setWaitsText(e.message);
            else if (e.kind === 'connected') setReconnecting(false);
            else if (e.kind === 'reconnecting') setReconnecting(true);
            else if (e.kind === 'error') setRunError(e.message);
            else if (e.kind === 'finished') {
                setRunning(false);
                setWaitsText('');
                soon();
                // Whatever is left was saved in another form, or never will be.
                window.clearTimeout(clearing);
                clearing = window.setTimeout(() => mounted.current && setLive([]), 3000);
            } else if (e.kind === 'detached') {
                setRunning(null);
                setReconnecting(false);
                setLive([]);
            }
        });
        return () => {
            window.clearTimeout(pending);
            void off.then((f) => f());
        };
    }, [threadId, refresh]);

    const transcript = useMemo(() => buildTranscript(events), [events]);
    const heardAt = useMemo(() => Math.max(spokeAt, ...[...events.values()].slice(-20).map((e) => (e.ts ? new Date(e.ts).getTime() : 0))), [events, spokeAt]);
    // Saved: the list has it from here on.
    useEffect(() => {
        if (events.size > 0) started.delete(threadId);
    }, [events, threadId]);
    const markRunning = useCallback(() => {
        setRunning(true);
        setRunError('');
        refresh();
    }, [refresh]);
    const clearRefusal = useCallback(() => setRunError(''), []);
    return { ...transcript, firstWords, heardAt, waitsText, live, loaded, error: runError || readError, refused: runError !== '', running, reconnecting, refresh, markRunning, clearRefusal };
}
