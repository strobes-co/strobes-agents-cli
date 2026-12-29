/** Short messages, at the bottom of the window. */

import { CheckmarkFilled, Close, ErrorFilled } from '@carbon/icons-react';
import { AnimatePresence, motion } from 'motion/react';
import React, { createContext, useCallback, useContext, useMemo, useRef, useState } from 'react';
import { errorText } from '../api';
import { move } from './motion';

interface Toast {
    id: number;
    isError: boolean;
    text: string;
}

interface Toasts {
    say: (text: string) => void;
    fail: (error: unknown) => void;
}

const Context = createContext<Toasts>({ say: () => undefined, fail: () => undefined });
export const useToasts = () => useContext(Context);

export const ToastProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
    const [toasts, setToasts] = useState<Toast[]>([]);
    const nextId = useRef(0);
    const close = useCallback((id: number) => setToasts((all) => all.filter((t) => t.id !== id)), []);
    const value = useMemo<Toasts>(() => {
        const add = (text: string, isError: boolean) => {
            nextId.current += 1;
            const id = nextId.current;
            // The same news twice is one message.
            setToasts((all) => [...all.filter((t) => t.text !== text).slice(-2), { id, isError, text }]);
            window.setTimeout(() => close(id), isError ? 8000 : 3500);
        };
        return { say: (text) => add(text, false), fail: (e) => add(errorText(e), true) };
    }, [close]);
    return (
        <Context.Provider value={value}>
            {children}
            <div className="toasts" role="status">
                <AnimatePresence mode="popLayout">
                    {toasts.map((t) => (
                        <motion.div
                            key={t.id}
                            layout
                            className={t.isError ? 'toast toast--error' : 'toast'}
                            initial={{ opacity: 0, x: 24 }}
                            animate={{ opacity: 1, x: 0 }}
                            exit={{ opacity: 0, transition: { duration: 0.11 } }}
                            transition={move}
                        >
                            {t.isError ? <ErrorFilled size={16} className="state__failed" /> : <CheckmarkFilled size={16} className="state__done" />}
                            <p>{t.text}</p>
                            <button type="button" aria-label="Dismiss" onClick={() => close(t.id)}><Close size={16} /></button>
                        </motion.div>
                    ))}
                </AnimatePresence>
            </div>
        </Context.Provider>
    );
};
