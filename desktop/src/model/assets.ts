/** The workspace's assets, and which findings are on each. */

import type { Asset, Finding } from '../api';

/** The server names the first few kinds only; the rest come as "Type 17". */
const TYPE: Record<number, string> = {
    0: 'Unknown', 8: 'Web server', 9: 'Database server', 10: 'Container', 11: 'Container image', 12: 'Firewall', 13: 'Router', 14: 'Switch',
    17: 'Server', 19: 'Mail server', 20: 'DNS server', 22: 'Endpoint', 23: 'Network storage', 24: 'Virtual machine', 88: 'Package',
};
export const assetType = (a: Asset): string => TYPE[a.type] ?? (/^Type \d+$/.test(a.typeLabel ?? '') ? 'Other' : a.typeLabel || 'Other');

export const assetName = (a: Asset): string => a.name?.trim() || a.target?.trim() || `Asset ${a.id}`;

/** A finding says its asset by target or, when it has none, by name. */
export const findingsOn = (a: Asset, findings: Finding[]): Finding[] =>
    findings.filter((f) => !!f.asset && (f.asset === a.target || (!a.target && f.asset === a.name))).sort((x, y) => y.severity - x.severity);

/** The ones with the worst findings first, then by name. */
export function sortAssets(assets: Asset[], findings: Finding[]): { asset: Asset; found: Finding[] }[] {
    return assets
        .map((asset) => ({ asset, found: findingsOn(asset, findings) }))
        .sort((a, b) => (b.found[0]?.severity ?? -1) - (a.found[0]?.severity ?? -1) || b.found.length - a.found.length || assetName(a.asset).localeCompare(assetName(b.asset)));
}
