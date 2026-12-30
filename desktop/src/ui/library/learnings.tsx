/** What agents learned here and use the next time. */

import { Education, TrashCan } from '@carbon/icons-react';
import React, { useCallback, useDeferredValue, useState } from 'react';
import { api, type Learning } from '../../api';
import { spoken } from '../../model/library';
import { Button, Confirm, Dialog, IconButton, type Ask } from '../kit';
import Md from '../markdown';
import { useToasts } from '../toasts';
import { day, Empty, Field, Item, Split, Title, useLoad, Waiting } from './common';

const Learnings: React.FC<{ workspaceId: string }> = ({ workspaceId }) => {
    const { fail } = useToasts();
    const [query, setQuery] = useState('');
    // The server finds by meaning, not only by words.
    const asked = useDeferredValue(query.trim().length > 2 ? query.trim() : '');
    const learnings = useLoad(useCallback(() => api.learnings(workspaceId, asked), [workspaceId, asked]));
    const [picked, setPicked] = useState('');
    const [ask, setAsk] = useState<Ask | null>(null);
    const [draft, setDraft] = useState<{ title: string; content: string } | null>(null);
    const [busy, setBusy] = useState(false);
    const list = learnings.data;
    const add = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!draft?.content.trim() || busy) return;
        setBusy(true);
        try {
            const made = await api.addLearning(workspaceId, draft.title.trim(), draft.content.trim());
            setDraft(null);
            setPicked(made.id);
            learnings.reload();
        } catch (err) {
            fail(err);
        } finally {
            setBusy(false);
        }
    };
    const form = (
        <Dialog open={!!draft} title="Add a learning" className="dialog--form" onClose={() => setDraft(null)}>
            <form onSubmit={(e) => void add(e)}>
                <Field label="What agents should know"><textarea rows={5} value={draft?.content ?? ''} placeholder="Sign-in needs the X-Tenant header, or it answers 404." onChange={(e) => setDraft((d) => d && { ...d, content: e.target.value })} /></Field>
                <Field label="Title (optional)"><input value={draft?.title ?? ''} onChange={(e) => setDraft((d) => d && { ...d, title: e.target.value })} /></Field>
                <div className="dialog__actions"><Button look="line" onClick={() => setDraft(null)}>Cancel</Button><Button look="solid" type="submit" disabled={!draft?.content.trim() || busy}>{busy ? 'Adding' : 'Add'}</Button></div>
            </form>
        </Dialog>
    );
    if (!list && !query) return <Waiting of={learnings} label="Loading learnings" />;
    if (list?.length === 0 && !query) {
        return (
            <>
                <Empty icon={<Education size={32} />} title="Nothing learned yet"><p>Agents write down what they find out about your systems, and use it in later tasks. You can add what they should know.</p><Button look="solid" onClick={() => setDraft({ title: '', content: '' })}>Add a learning</Button></Empty>
                {form}
            </>
        );
    }
    const open: Learning | undefined = list?.find((l) => l.id === picked) ?? list?.[0];
    return (
        <>
            <Split
                search="Search learnings" query={query} onQuery={setQuery} isEmpty={!!list && list.length === 0} shownKey={open?.id ?? ''}
                add={{ label: 'Add a learning', onClick: () => setDraft({ title: '', content: '' }) }}
                list={list ? list.map((l) => <Item key={l.id} group="learning" isOpen={l.id === open?.id} title={l.title} meta={l.is_pinned && 'Pinned'} onClick={() => setPicked(l.id)} />) : <Waiting of={learnings} label="Searching" />}
            >
                {open && (
                    <>
                        <Title name={open.title} facts={[open.learning_type && spoken(open.learning_type), open.category !== open.learning_type && open.category && spoken(open.category), day(open.created), ...open.tags]}>
                            <IconButton label="Delete" side="bottom" onClick={() => setAsk({ title: 'Delete this learning?', body: 'Agents won’t use it any more.', action: 'Delete', run: () => void api.deleteLearning(workspaceId, open.id).then(learnings.reload, fail) })}><TrashCan size={16} /></IconButton>
                        </Title>
                        <Md text={open.content} />
                    </>
                )}
            </Split>
            {form}
            <Confirm ask={ask} onClose={() => setAsk(null)} />
        </>
    );
};

export default Learnings;
