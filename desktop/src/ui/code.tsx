/** Code and output: coloured, folded when long, and easy to copy. */

import bash from 'highlight.js/lib/languages/bash';
import diff from 'highlight.js/lib/languages/diff';
import go from 'highlight.js/lib/languages/go';
import http from 'highlight.js/lib/languages/http';
import java from 'highlight.js/lib/languages/java';
import javascript from 'highlight.js/lib/languages/javascript';
import json from 'highlight.js/lib/languages/json';
import php from 'highlight.js/lib/languages/php';
import python from 'highlight.js/lib/languages/python';
import sql from 'highlight.js/lib/languages/sql';
import typescript from 'highlight.js/lib/languages/typescript';
import xml from 'highlight.js/lib/languages/xml';
import yaml from 'highlight.js/lib/languages/yaml';
import { toJsxRuntime } from 'hast-util-to-jsx-runtime';
import { createLowlight } from 'lowlight';
import { Checkmark, Copy } from '@carbon/icons-react';
import { motion } from 'motion/react';
import React, { useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Fragment, jsx, jsxs } from 'react/jsx-runtime';
import { IconButton } from './kit';
import { move } from './motion';

const low = createLowlight({ bash, diff, go, http, java, javascript, json, php, python, sql, typescript, xml, yaml });
low.registerAlias({ bash: ['sh', 'shell', 'zsh', 'console'], javascript: ['js', 'jsx'], typescript: ['ts', 'tsx'], python: ['py', 'python3'], xml: ['html', 'svg'], yaml: ['yml'] });

/** Longer than this it is drawn plain, to keep opening it instant. */
const MAX_COLOURED = 24_000;

export const CopyButton: React.FC<{ text: string; className?: string }> = ({ text, className = 'copy' }) => {
    const [done, setDone] = useState(false);
    return (
        <IconButton
            label={done ? 'Copied' : 'Copy'}
            side="top"
            className={className}
            onClick={() =>
                void navigator.clipboard.writeText(text).then(() => {
                    setDone(true);
                    window.setTimeout(() => setDone(false), 1400);
                }, () => undefined)
            }
        >
            {done ? <Checkmark size={16} /> : <Copy size={16} />}
        </IconButton>
    );
};

const CLOSED = 260;
/** Cutting off less than this isn't worth a button. */
const SLACK = 90;

/** Shows the start of something long, and the rest on asking. */
export const Clamp: React.FC<{ children: React.ReactNode }> = ({ children }) => {
    const inner = useRef<HTMLDivElement>(null);
    const [height, setHeight] = useState(0);
    const [isOpen, setIsOpen] = useState(false);
    useLayoutEffect(() => {
        const el = inner.current;
        if (!el) return undefined;
        const read = () => setHeight(el.offsetHeight);
        read();
        const seen = new ResizeObserver(read);
        seen.observe(el);
        return () => seen.disconnect();
    }, []);
    const isLong = height > CLOSED + SLACK;
    return (
        <div className={isLong && !isOpen ? 'clamp clamp--closed' : 'clamp'}>
            <motion.div initial={false} animate={{ height: isLong && !isOpen ? CLOSED : height || 'auto' }} transition={move} style={{ overflow: 'hidden' }}>
                <div ref={inner}>{children}</div>
            </motion.div>
            {isLong && <button type="button" className="clamp__more" onClick={() => setIsOpen((o) => !o)}>{isOpen ? 'Show less' : 'Show all'}</button>}
        </div>
    );
};

export const Coloured: React.FC<{ code: string; language?: string }> = React.memo(({ code, language }) => {
    const tree = useMemo(() => {
        if (!language || !low.registered(language) || code.length > MAX_COLOURED) return null;
        return toJsxRuntime(low.highlight(language, code), { Fragment, jsx, jsxs });
    }, [code, language]);
    return <code>{tree ?? code}</code>;
});
Coloured.displayName = 'Coloured';

export const CodeBlock: React.FC<{ code: string; language?: string; title?: string; isQuiet?: boolean; isError?: boolean }> = ({ code, language, title, isQuiet, isError }) => (
    <div className={`code${isQuiet ? ' code--quiet' : ''}${isError ? ' code--error' : ''}`}>
        {title && <p className="code__title">{title}</p>}
        <Clamp><pre><Coloured code={code} language={language} /></pre></Clamp>
        <CopyButton text={code} className="code__copy" />
    </div>
);
