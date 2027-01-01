// Writes src/tokens.css: Carbon's own values for the tokens the app uses.
// Run after updating @carbon/themes: node scripts/tokens.mjs
import { writeFileSync } from 'node:fs';
import { buttonTokens as b, contentSwitcherTokens, g100, notificationTokens, tagTokens, white } from '@carbon/themes';

const NAMES = [
    'background', 'backgroundHover', 'backgroundSelected', 'layer01', 'layer02', 'layerHover01', 'layerHover02', 'layerActive01', 'layerSelected01', 'layerSelectedHover01', 'layerAccent01',
    'field01', 'field02', 'fieldHover01', 'borderSubtle00', 'borderSubtle01', 'borderStrong01', 'borderInteractive',
    'textPrimary', 'textSecondary', 'textHelper', 'textPlaceholder', 'textOnColor', 'textError', 'textDisabled', 'linkPrimary', 'iconPrimary', 'iconSecondary',
    'supportError', 'supportSuccess', 'supportWarning', 'supportInfo', 'focus', 'focusInset', 'interactive', 'overlay', 'toggleOff',
    'borderTile01', 'backgroundInverse', 'textInverse', 'chatBubbleUser', 'aiAuraStart', 'aiAuraEnd', 'aiBorderStart', 'aiBorderEnd', 'aiBorderStrong', 'aiInnerShadow', 'aiDropShadow', 'syntaxKeyword', 'syntaxString', 'syntaxNumber', 'syntaxComment', 'syntaxFunction', 'syntaxVariable',
];
const css = (theme) => NAMES.map((n) => {
    if (!theme[n]) throw new Error(`Carbon has no token ${n}`);
    return `    --cds-${n.replace(/([A-Z])/g, '-$1').replace(/(\d+)$/, '-$1').toLowerCase()}: ${theme[n]};`;
}).join('\n');
const all = { ...b, ...contentSwitcherTokens, ...notificationTokens, ...tagTokens };
const parts = (key) => ['buttonPrimary', 'buttonPrimaryHover', 'buttonPrimaryActive', 'buttonSecondary', 'buttonSecondaryHover', 'buttonDangerPrimary', 'buttonDangerSecondary', 'buttonDangerHover', 'buttonDisabled', 'buttonTertiary', 'buttonTertiaryHover',
    'contentSwitcherBackground', 'contentSwitcherBackgroundHover', 'contentSwitcherSelected',
    'notificationBackgroundError', 'notificationBackgroundSuccess', 'notificationBackgroundInfo', 'notificationBackgroundWarning',
    'tagBackgroundGray', 'tagColorGray'].map((n) => {
    const v = all[n]?.[key];
    if (!v) throw new Error(`Carbon has no component token ${n}`);
    return `    --cds-${n.replace(/([A-Z])/g, '-$1').toLowerCase()}: ${v};`;
}).join('\n');
writeFileSync(new URL('../src/tokens.css', import.meta.url), `/* Carbon Design System tokens. Written by scripts/tokens.mjs; don't edit. */
:root {
    color-scheme: dark;
${css(g100)}
${parts('g100')}
}

:root[data-theme='light'] {
    color-scheme: light;
${css(white)}
${parts('whiteTheme')}
}
`);
