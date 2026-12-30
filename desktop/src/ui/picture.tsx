/** A picture from the workspace's files, where it is spoken of. */

import { FolderOpen } from '@carbon/icons-react';
import React, { useEffect, useState } from 'react';
import { api } from '../api';
import { cx, Dialog, IconButton, Spinner } from './kit';
import { useToasts } from './toasts';

export const isPicture = (path: string): boolean => /\.(png|jpe?g|gif|webp)$/i.test(path);

/** The last few, so one is there at once when a fold opens again. */
const shown = new Map<string, string>();
const KEPT = 30;

function usePicture(workspaceId: string, path: string): string | null | undefined {
    const key = `${workspaceId}/${path}`;
    const [got, setGot] = useState<{ key: string; src: string | null } | null>(null);
    useEffect(() => {
        if (shown.has(key)) return undefined;
        let isOver = false;
        const done = (src: string | null) => {
            if (src) {
                shown.set(key, src);
                if (shown.size > KEPT) shown.delete(shown.keys().next().value!);
            }
            if (!isOver) setGot({ key, src });
        };
        // One just made may take a moment to arrive.
        const read = (isAgain: boolean) => api.readPicture(workspaceId, path).then(done, () => (isAgain || isOver ? done(null) : void window.setTimeout(() => void read(true), 2500)));
        void read(false);
        return () => {
            isOver = true;
        };
    }, [key, workspaceId, path]);
    return got?.key === key ? got.src : shown.get(key);
}

/** `fallback` where it can't be shown. */
export const Picture: React.FC<{ workspaceId: string; path: string; isWhole?: boolean; fallback?: React.ReactNode }> = ({ workspaceId, path, isWhole, fallback = null }) => {
    const { fail } = useToasts();
    const src = usePicture(workspaceId, path);
    const [isLarge, setIsLarge] = useState(false);
    const name = path.split('/').pop() ?? path;
    if (src === null) return <>{fallback}</>;
    return (
        <figure className={cx('picture', isWhole && 'picture--whole')}>
            {src === undefined
                ? <div className="picture__wait"><Spinner /></div>
                : <button type="button" title="Enlarge" onClick={() => setIsLarge(true)}><img src={src} alt={name} /></button>}
            <figcaption><span title={path}>{name}</span><IconButton label="Show in folder" onClick={() => void api.revealFile(workspaceId, path).catch(fail)}><FolderOpen size={16} /></IconButton></figcaption>
            <Dialog open={isLarge} title={name} hideTitle className="dialog--picture" onClose={() => setIsLarge(false)}>
                <button type="button" title="Close" onClick={() => setIsLarge(false)}>{src && <img src={src} alt={name} />}</button>
            </Dialog>
        </figure>
    );
};
