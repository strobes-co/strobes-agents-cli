/** Documents, decks and pages agents made in their tasks. */

import { ArrowLeft, Document } from '@carbon/icons-react';
import React, { useCallback, useState } from 'react';
import { api, type Artifact } from '../../api';
import { Button, IconButton } from '../kit';
import { Coloured } from '../code';
import Md from '../markdown';
import { useToasts } from '../toasts';
import { Loading } from '../turns';
import { bytes, day, Empty, useLoad, useSave, Waiting } from './common';

const LANGUAGE: Record<string, string> = { json: 'json', html: 'xml', xml: 'xml', py: 'python', js: 'javascript', ts: 'typescript', sh: 'bash', sql: 'sql', yml: 'yaml', yaml: 'yaml' };

const Artifacts: React.FC<{ workspaceId: string; onOpenTask: (threadId: string) => void }> = ({ workspaceId, onOpenTask }) => {
    const { fail } = useToasts();
    const list = useLoad(useCallback(() => api.artifacts(workspaceId), [workspaceId]));
    const [open, setOpen] = useState<{ file: Artifact; text: string | null | undefined } | null>(null);
    const { saving, save } = useSave();
    if (!list.data) return <Waiting of={list} label="Looking through the tasks" />;
    if (list.data.length === 0) return <Empty icon={<Document size={32} />}>Reports, decks and pages that agents make show here.</Empty>;
    const show = (file: Artifact) => {
        setOpen({ file, text: undefined });
        api.readArtifact(file.threadId, file.path).then((text) => setOpen((o) => (o?.file === file ? { file, text } : o)), (e) => { setOpen((o) => (o?.file === file ? null : o)); fail(e); });
    };
    if (open) {
        const { file, text } = open;
        return (
            <>
                <div className="crumb"><IconButton label="Back" onClick={() => setOpen(null)}><ArrowLeft size={16} /></IconButton><span>{file.name}</span><span className="gap" /><Button look="line" disabled={!!saving} onClick={() => save('one', () => api.saveArtifact(file.threadId, file.path))}>{saving ? 'Saving' : 'Download'}</Button></div>
                <div className="scroll">
                    {text === undefined ? <Loading label="Opening" /> : text === null ? <p className="note">This file can’t be shown here. Download it to open it.</p> : file.kind === 'md' ? <div className="file"><Md text={text} /></div> : <div className="file"><pre><Coloured code={text} language={LANGUAGE[file.kind]} /></pre></div>}
                    <p className="note">Made in <button type="button" className="link" onClick={() => onOpenTask(file.threadId)}>{file.task}</button></p>
                </div>
            </>
        );
    }
    return (
        <div className="scroll">
            {list.data.map((f) => (
                <button key={`${f.threadId}/${f.path}`} type="button" className="row" title={`${f.path}, made in ${f.task}`} onClick={() => show(f)}>
                    <Document size={16} /><span className="row__title">{f.name}</span><span className="row__meta">{f.size !== null && bytes(f.size)}{f.modified && ` · ${day(f.modified)}`}</span>
                </button>
            ))}
        </div>
    );
};

export default Artifacts;
