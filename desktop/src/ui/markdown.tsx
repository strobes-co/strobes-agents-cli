/** What an agent wrote. It can quote anything a target sent back, so: no HTML,
 *  no pictures, and links only open in the browser. */

import React from 'react';
import Markdown, { type Components } from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { api } from '../api';
import { CodeBlock } from './code';

const components: Components = {
    a: ({ href, children }) => (
        <a
            href={href}
            title={href}
            onClick={(e) => {
                e.preventDefault();
                if (href) void api.openLink(href).catch(() => undefined);
            }}
        >
            {children}
        </a>
    ),
    img: ({ alt }) => <span>[picture{alt ? `: ${alt}` : ''}]</span>,
    code: ({ className, children }) => {
        const isShort = typeof children === 'string' && children.length <= 32;
        return <code className={isShort ? 'code--short' : className}>{children}</code>;
    },
    pre: ({ children }) => {
        const child = React.Children.toArray(children)[0];
        if (!React.isValidElement<{ className?: string; children?: React.ReactNode }>(child)) return <pre>{children}</pre>;
        const language = /language-([\w-]+)/.exec(child.props.className ?? '')?.[1];
        return <CodeBlock code={String(child.props.children ?? '').replace(/\n$/, '')} language={language} />;
    },
    table: ({ children }) => (
        <div className="md__table">
            <table>{children}</table>
        </div>
    ),
};

const Md: React.FC<{ text: string }> = ({ text }) => (
    <div className="md">
        <Markdown remarkPlugins={[remarkGfm]} components={components}>
            {text}
        </Markdown>
    </div>
);

export default React.memo(Md);
