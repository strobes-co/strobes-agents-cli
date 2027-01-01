import React from 'react';
import { createRoot } from 'react-dom/client';
import { getCurrentWindow } from '@tauri-apps/api/window';
import '@fontsource/ibm-plex-sans/400.css';
import '@fontsource/ibm-plex-sans/500.css';
import '@fontsource/ibm-plex-sans/600.css';
import '@fontsource/ibm-plex-mono/400.css';
import './tokens.css';
import './styles.css';
import App from './ui/app';
import { applyTheme } from './ui/theme';

applyTheme();
// Room for the window's own buttons, which lie over the page on a Mac.
if (navigator.userAgent.includes('Mac')) {
    const root = document.documentElement;
    root.dataset.mac = '';
    // Full screen hides those buttons, so the room for them goes too.
    const look = () => getCurrentWindow().isFullscreen().then((full) => { root.toggleAttribute('data-full', full); });
    const check = () => { Promise.resolve().then(look).catch(() => {}); };
    check();
    window.addEventListener('resize', check);
}
createRoot(document.getElementById('root')!).render(
    <React.StrictMode>
        <App />
    </React.StrictMode>,
);
