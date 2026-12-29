/** Dark unless the person picked something else. */

export type ThemeChoice = 'dark' | 'light' | 'system';

const KEY = 'strobes.theme';
const dark = window.matchMedia('(prefers-color-scheme: dark)');

export const themeChoice = (): ThemeChoice => {
    const saved = localStorage.getItem(KEY);
    return saved === 'light' || saved === 'system' ? saved : 'dark';
};

export function applyTheme(choice: ThemeChoice = themeChoice()) {
    const isDark = choice === 'dark' || (choice === 'system' && dark.matches);
    document.documentElement.dataset.theme = isDark ? 'dark' : 'light';
}

export function chooseTheme(choice: ThemeChoice) {
    localStorage.setItem(KEY, choice);
    // The colours cross over together instead of each at its own pace.
    if (document.startViewTransition) document.startViewTransition(() => applyTheme(choice));
    else applyTheme(choice);
}

dark.addEventListener('change', () => applyTheme());
