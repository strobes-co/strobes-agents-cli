/** Tables agents of a workspace share: test cases, inventories, notes. */

import { ChevronDown, DataTable, Download } from '@carbon/icons-react';
import React, { useCallback, useEffect, useState } from 'react';
import { api, type TableInfo } from '../../api';
import type { TableRow } from '../../model/traffic';
import { spoken } from '../../model/library';
import { Button, Menu, Spinner } from '../kit';
import { useToasts } from '../toasts';
import { Loading } from '../turns';
import { day, Empty, Item, Split, Title, useLoad, useSave, Waiting } from './common';

const PAGE = 100;

const Cell: React.FC<{ value: unknown }> = ({ value }) => {
    const text = value === null || value === undefined ? '' : typeof value === 'string' ? value : JSON.stringify(value);
    return <td title={text.length > 60 ? text.slice(0, 2000) : undefined}>{text.slice(0, 400)}</td>;
};

const Table: React.FC<{ workspaceId: string; table: TableInfo }> = ({ workspaceId, table }) => {
    const { fail } = useToasts();
    const [rows, setRows] = useState<TableRow[] | null>(null);
    const [isMore, setIsMore] = useState(false);
    const { saving, save } = useSave();
    useEffect(() => {
        let isOver = false;
        api.rows(workspaceId, table.id, 0, PAGE).then((p) => !isOver && setRows(p?.rows ?? []), (e) => { if (!isOver) { setRows([]); fail(e); } });
        return () => {
            isOver = true;
        };
    }, [workspaceId, table.id, table.rowCount, fail]);
    const more = async () => {
        setIsMore(true);
        await api.rows(workspaceId, table.id, rows?.length ?? 0, PAGE).then((p) => setRows((r) => [...(r ?? []), ...(p?.rows ?? [])]), fail);
        setIsMore(false);
    };
    // Those it was made with first, then what rows have besides.
    const columns = [...new Set([...Object.keys(table.columns ?? {}), ...(rows ?? []).flatMap((r) => Object.keys(r.data))])].filter((c) => rows?.some((r) => r.data[c] !== undefined && r.data[c] !== null && r.data[c] !== ''));
    return (
        <>
            <Title
                name={spoken(table.name)} about={table.description !== table.name && table.description}
                facts={[`${table.rowCount.toLocaleString()} ${table.rowCount === 1 ? 'row' : 'rows'}`, table.updatedAt && `Changed ${day(table.updatedAt)}`]}
            >
                {table.rowCount > 0 && <Menu label="Download" align="end" className="menu-btn--line" trigger={<>{saving ? <Spinner /> : <Download size={16} />}Download<ChevronDown size={16} /></>} groups={[{ options: [{ value: 'csv', label: 'CSV, for spreadsheets' }, { value: 'json', label: 'JSON' }], onPick: (f: 'csv' | 'json') => !saving && save(f, () => api.saveTable(workspaceId, table.id, table.name, f)) }]} />}
            </Title>
            {!rows && <Loading label="Loading rows" />}
            {rows?.length === 0 && <p className="faint">Nothing is in it yet.</p>}
            {rows && rows.length > 0 && (
                <div className="grid">
                    <table>
                        <thead><tr>{columns.map((c) => <th key={c}>{spoken(c)}</th>)}</tr></thead>
                        <tbody>{rows.map((r) => <tr key={r.id}>{columns.map((c) => <Cell key={c} value={r.data[c]} />)}</tr>)}</tbody>
                    </table>
                </div>
            )}
            {rows && rows.length < table.rowCount && <Button look="line" disabled={isMore} onClick={() => void more()}>{isMore ? 'Loading' : `Show more (${(table.rowCount - rows.length).toLocaleString()} left)`}</Button>}
        </>
    );
};

const Tables: React.FC<{ workspaceId: string }> = ({ workspaceId }) => {
    const tables = useLoad(useCallback(() => api.tables(workspaceId), [workspaceId]));
    const { reload } = tables;
    const [query, setQuery] = useState('');
    const [picked, setPicked] = useState('');
    useEffect(() => {
        const timer = window.setInterval(() => !document.hidden && reload(), 10_000);
        return () => window.clearInterval(timer);
    }, [reload]);
    if (!tables.data) return <Waiting of={tables} label="Loading tables" />;
    if (tables.data.length === 0) return <Empty icon={<DataTable size={32} />} title="No shared tables yet">Agents make them to work together: test cases, endpoints, notes. Workflows bring their own.</Empty>;
    const hits = tables.data.filter((t) => `${t.name} ${t.description ?? ''}`.toLowerCase().includes(query.trim().toLowerCase()));
    const open = tables.data.find((t) => t.id === picked) ?? hits.find((t) => t.rowCount > 0) ?? hits[0];
    return (
        <Split
            search="Search tables" query={query} onQuery={setQuery} isEmpty={hits.length === 0} shownKey={open?.id ?? ''}
            list={hits.map((t) => <Item key={t.id} group="table" isOpen={t.id === open?.id} icon={<DataTable size={16} />} title={spoken(t.name)} meta={t.rowCount.toLocaleString()} onClick={() => setPicked(t.id)} />)}
        >
            {open && <Table workspaceId={workspaceId} table={open} />}
        </Split>
    );
};

export default Tables;
