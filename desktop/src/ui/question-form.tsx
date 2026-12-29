/** The form an agent asked a person to fill in. */

import { Checkmark, ChevronDown } from '@carbon/icons-react';
import { motion } from 'motion/react';
import React, { useState } from 'react';
import { api } from '../api';
import type { Field, Question } from '../model/transcript';
import { Button, Menu, StateIcon } from './kit';
import Md from './markdown';
import { move } from './motion';
import { useToasts } from './toasts';

type Values = Record<string, unknown>;

const isEmpty = (v: unknown) => v === undefined || v === '' || v === null || (Array.isArray(v) && v.length === 0);

const Tick: React.FC<{ label: string; on: boolean; onChange: (on: boolean) => void }> = ({ label, on, onChange }) => (
    <button type="button" role="checkbox" aria-checked={on} className="tick" onClick={() => onChange(!on)}>
        <i>{on && <Checkmark size={16} />}</i>
        {label}
    </button>
);

const FieldInput: React.FC<{ field: Field; id: string; value: unknown; onChange: (v: unknown) => void }> = ({ field, id, value, onChange }) => {
    const { label, placeholder, options, type } = field;
    const text = typeof value === 'string' ? value : '';
    if (type === 'checkbox') return <Tick label={label} on={value === true} onChange={onChange} />;
    if (type === 'multiselect') {
        const picked = Array.isArray(value) ? value : [];
        return (
            <fieldset>
                <legend>{label}</legend>
                {options.map((o) => (
                    <Tick key={o.label} label={o.label} on={picked.includes(o.value)} onChange={(on) => onChange(on ? [...picked, o.value] : picked.filter((v) => v !== o.value))} />
                ))}
            </fieldset>
        );
    }
    if (type === 'select' || type === 'radio') {
        // By position: an option's value can be anything.
        const at = options.findIndex((o) => o.value === value);
        return (
            <div className="field">
                <span>{label}</span>
                <Menu
                    label={label}
                    className="menu-btn--field"
                    trigger={<>{options[at]?.label ?? 'Choose one'}<ChevronDown size={16} /></>}
                    groups={[{ value: at, options: options.map((o, i) => ({ value: i, label: o.label })), onPick: (i: number) => onChange(options[i].value) }]}
                />
            </div>
        );
    }
    return (
        <label className="field" htmlFor={id}>
            <span>{label}</span>
            {type === 'textarea' ? (
                <textarea id={id} rows={3} placeholder={placeholder} value={text} onChange={(e) => onChange(e.target.value)} />
            ) : (
                <input
                    id={id}
                    type={type === 'password' || type === 'number' ? type : 'text'}
                    step="any"
                    autoComplete="off"
                    placeholder={placeholder}
                    value={type === 'number' ? (value as number | undefined) ?? '' : text}
                    onChange={(e) => onChange(type === 'number' ? (e.target.value === '' ? undefined : Number(e.target.value)) : e.target.value)}
                />
            )}
        </label>
    );
};

const QuestionForm: React.FC<{ threadId: string; question: Question; onAnswered: () => void }> = ({ threadId, question, onAnswered }) => {
    const { fail } = useToasts();
    const [values, setValues] = useState<Values>(() =>
        Object.fromEntries(question.fields.map((f) => [f.key, f.initial ?? (f.type === 'checkbox' ? false : undefined)])),
    );
    const [state, setState] = useState<'open' | 'sending' | 'sent'>('open');
    const missing = question.fields.some((f) => f.required && isEmpty(values[f.key]));
    const busy = state !== 'open';

    const send = async (response: Values) => {
        setState('sending');
        try {
            await api.answer(threadId, question.id, response);
            setState('sent');
            onAnswered();
        } catch (e) {
            setState('open');
            fail(e);
        }
    };

    // One choice and nothing else: the choices are the buttons.
    const [only] = question.fields;
    const isChoice = question.fields.length === 1 && only.type === 'select' && only.options.length > 0 && only.options.length <= 5;
    return (
        <motion.form
            className="question"
            initial={{ opacity: 0, y: 16 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 8, transition: { duration: 0.12 } }}
            transition={move}
            onSubmit={(e) => {
                e.preventDefault();
                if (!missing && !busy) void send(Object.fromEntries(Object.entries(values).filter(([, v]) => v !== undefined)));
            }}
        >
            <h2><StateIcon state="waiting" />{question.title}</h2>
            {question.message && <Md text={question.message} />}
            {state === 'sent' ? (
                <p>Answer sent. The agent carries on.</p>
            ) : isChoice ? (
                <div className="question__choices">
                    {only.options.map((o) => (
                        <Button key={o.label} look="line" disabled={busy} onClick={() => void send({ [only.key]: o.value })}>{o.label}</Button>
                    ))}
                </div>
            ) : (
                <>
                    {question.fields.map((f) => (
                        <FieldInput key={f.key} field={f} id={`q-${question.id}-${f.key}`} value={values[f.key]} onChange={(v) => setValues((prev) => ({ ...prev, [f.key]: v }))} />
                    ))}
                    <Button type="submit" look="solid" disabled={missing || busy}>{busy ? 'Sending…' : 'Send answer'}</Button>
                </>
            )}
        </motion.form>
    );
};

export default QuestionForm;
