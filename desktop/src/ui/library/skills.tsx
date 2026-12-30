/** Know-how agents load when a task calls for it: Strobes' own and the organization's. */

import { Notebook, TrashCan } from '@carbon/icons-react';
import React, { useCallback, useEffect, useState } from 'react';
import { api, errorText, type Skill, type SkillDetail } from '../../api';
import { otherHead, skillText, slugOf, type SkillDraft } from '../../model/library';
import { Button, Confirm, IconButton, Segments, Switch, type Ask } from '../kit';
import Md from '../markdown';
import { useToasts } from '../toasts';
import { Loading } from '../turns';
import { bytes, day, Field, Item, Split, Title, useLoad, Waiting } from './common';

type Whose = 'org' | 'system';
interface Editing extends SkillDraft {
    /** null for a new one. */
    slug: string | null;
}

const NEW: Editing = { slug: null, name: '', description: '', instructions: '', rest: '' };

const Editor: React.FC<{ start: Editing; taken: string[]; onClose: () => void; onSaved: (slug: string) => void }> = ({ start, taken, onClose, onSaved }) => {
    const [draft, setDraft] = useState(start);
    const [error, setError] = useState('');
    const [busy, setBusy] = useState(false);
    const slug = draft.slug ?? slugOf(draft.name);
    const isTaken = !draft.slug && taken.includes(slug);
    const canSave = !!slug && !!draft.name.trim() && !!draft.description.trim() && !!draft.instructions.trim() && !isTaken && !busy;
    const change = (part: Partial<Editing>) => setDraft((d) => ({ ...d, ...part }));
    const save = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!canSave) return;
        setBusy(true);
        setError('');
        try {
            const content = skillText(draft);
            const checked = await api.checkSkill(content);
            if (!checked.is_valid) return setError(checked.errors.join('\n') || 'The server doesn’t accept this skill.');
            await (draft.slug ? api.updateSkill(slug, content) : api.createSkill(slug, content));
            onSaved(slug);
        } catch (err) {
            setError(errorText(err));
        } finally {
            setBusy(false);
        }
    };
    return (
        <form className="editor" onSubmit={(e) => void save(e)}>
            <Field label="Name"><input autoFocus={!draft.slug} value={draft.name} placeholder="Payment API checks" onChange={(e) => change({ name: e.target.value })} /></Field>
            {isTaken && <p className="noted noted--error">There is a skill with this name already.</p>}
            <Field label="When to use it" note="Agents read this line to decide whether to load the skill."><textarea rows={2} value={draft.description} placeholder="Testing payment and refund endpoints for logic flaws." onChange={(e) => change({ description: e.target.value })} /></Field>
            <Field label="Instructions"><textarea className="editor__long" value={draft.instructions} placeholder={'# Payment API checks\n\n1. Read the scope\n2. …'} spellCheck={false} onChange={(e) => change({ instructions: e.target.value })} /></Field>
            {error && <p className="noted noted--error" role="alert">{error}</p>}
            <div className="editor__foot"><Button look="line" onClick={onClose}>Cancel</Button><Button look="solid" type="submit" disabled={!canSave}>{busy ? 'Saving' : draft.slug ? 'Save' : 'Create skill'}</Button></div>
        </form>
    );
};

const Skills: React.FC<{ workspaceId: string }> = ({ workspaceId }) => {
    const { fail, say } = useToasts();
    const skills = useLoad(useCallback(() => api.skills(workspaceId), [workspaceId]));
    const [query, setQuery] = useState('');
    const [whose, setWhose] = useState<Whose | null>(null);
    const [picked, setPicked] = useState('');
    const [detail, setDetail] = useState<SkillDetail | null>(null);
    const [editing, setEditing] = useState<Editing | null>(null);
    const [ask, setAsk] = useState<Ask | null>(null);
    const [version, setVersion] = useState(0);
    const all = skills.data;
    const shownWhose: Whose = whose ?? (all?.some((s) => s.source === 'org') ? 'org' : 'system');
    const needle = query.trim().toLowerCase();
    const hits = (all ?? []).filter((s) => s.source === shownWhose && `${s.name} ${s.slug} ${s.description}`.toLowerCase().includes(needle)).sort((a, b) => a.name.localeCompare(b.name));
    const open: Skill | undefined = hits.find((s) => s.slug === picked) ?? hits[0];
    const slug = open?.slug;
    useEffect(() => {
        setDetail(null);
        if (!slug) return undefined;
        let isOver = false;
        api.skill(slug).then((d) => !isOver && setDetail(d), (e) => !isOver && fail(e));
        return () => {
            isOver = true;
        };
    }, [slug, version, fail]);
    if (!all) return <Waiting of={skills} label="Loading skills" />;
    const isOrg = open?.source === 'org';
    const edit = () => detail && setEditing({ slug: detail.slug, name: detail.name, description: detail.description, instructions: detail.instructions, rest: otherHead(detail.content ?? '') });
    const enable = (on: boolean) => {
        if (!open) return;
        const mark = (to: boolean) => skills.set(all.map((s) => (s.slug === open.slug ? { ...s, enabled_in_workspace: to } : s)));
        mark(on);
        api.enableSkill(workspaceId, open.slug, on).catch((e) => { mark(!on); fail(e); });
    };
    return (
        <>
            <Split
                search="Search skills" query={query} onQuery={setQuery} isEmpty={hits.length === 0 && !!needle} shownKey={editing ? `edit ${editing.slug}` : open?.slug ?? ''}
                add={{ label: 'New skill', onClick: () => setEditing(NEW) }}
                head={<Segments label="Whose" value={shownWhose} options={[{ value: 'org', label: 'Yours' }, { value: 'system', label: 'By Strobes' }]} onChange={(w) => { setWhose(w); setEditing(null); }} />}
                list={<>{hits.map((s) => <Item key={s.slug} group="skill" isOpen={!editing && s.slug === open?.slug} icon={<Notebook size={16} />} title={s.name} meta={s.enabled_in_workspace ? 'On' : s.status !== 'active' && s.status} onClick={() => { setPicked(s.slug); setEditing(null); }} />)}{hits.length === 0 && !needle && <p className="note">Your organization has no skills yet.</p>}</>}
            >
                {editing ? (
                    <>
                        <Title name={editing.slug ? `Edit ${editing.name}` : 'New skill'} />
                        <Editor
                            key={editing.slug ?? 'new'} start={editing} taken={all.map((s) => s.slug)} onClose={() => setEditing(null)}
                            onSaved={(saved) => { setEditing(null); setWhose('org'); setPicked(saved); setVersion((v) => v + 1); skills.reload(); say('The skill is saved. Agents use it from the next message.'); }}
                        />
                    </>
                ) : open && (
                    <>
                        <Title name={open.name} about={open.description} facts={[`/${open.slug}`, detail?.updated_at && `Changed ${day(detail.updated_at)}`, !!open.version && open.version > 1 && `Version ${open.version}`]}>
                            {isOrg && <Button look="line" disabled={!detail} onClick={edit}>Edit</Button>}
                            {isOrg && <IconButton label="Delete" side="bottom" onClick={() => setAsk({ title: `Delete ${open.name}?`, body: 'Agents of the whole organization can’t use it any more. This can’t be undone.', action: 'Delete', run: () => void api.deleteSkill(open.slug).then(skills.reload, fail) })}><TrashCan size={16} /></IconButton>}
                        </Title>
                        {typeof open.enabled_in_workspace === 'boolean' && (
                            <div className="setting"><div><h3>Load it in this workspace</h3><p>Off, agents still find it when a task calls for it.</p></div><Switch label="Load it in this workspace" on={open.enabled_in_workspace} onChange={enable} /></div>
                        )}
                        {!detail && <Loading label="Opening" />}
                        {detail && detail.files.length > 0 && <><h3>Files</h3><ul className="plain">{detail.files.map((f) => <li key={f.path}>{f.path}{f.size !== null && <small>{bytes(f.size)}</small>}</li>)}</ul></>}
                        {detail?.instructions && <><h3>Instructions</h3><Md text={detail.instructions} /></>}
                        {detail && !detail.instructions && open.source === 'system' && <p className="faint">Strobes keeps this one up to date. Its instructions aren’t shown.</p>}
                    </>
                )}
            </Split>
            <Confirm ask={ask} onClose={() => setAsk(null)} />
        </>
    );
};

export default Skills;
