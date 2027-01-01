// Writes latest.json: what installed apps read to find a new version (src-tauri/src/updates.rs).
// node scripts/manifest.mjs <folder with the installers and their .sig> <owner/repo> <tag>
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const [folder, repo, tag] = process.argv.slice(2);
const { version } = JSON.parse(readFileSync(new URL('../src-tauri/tauri.conf.json', import.meta.url), 'utf8'));
// Else the apps would be told of a version the files aren't.
if (tag !== `v${version}`) throw new Error(`The tag is ${tag}, but tauri.conf.json says ${version}.`);

const FILES = {
    'strobes-desktop-macos-universal.app.tar.gz': ['darwin-aarch64', 'darwin-x86_64'],
    'strobes-desktop-windows-x86_64-setup.exe': ['windows-x86_64', 'windows-x86_64-nsis'],
    'strobes-desktop-windows-x86_64.msi': ['windows-x86_64-msi'],
    'strobes-desktop-linux-x86_64.AppImage': ['linux-x86_64', 'linux-x86_64-appimage'],
    'strobes-desktop-linux-x86_64.deb': ['linux-x86_64-deb'],
};
const platforms = {};
for (const [file, targets] of Object.entries(FILES)) {
    for (const f of [file, `${file}.sig`]) if (!existsSync(join(folder, f))) throw new Error(`${f} is missing.`);
    const signature = readFileSync(join(folder, `${file}.sig`), 'utf8').trim();
    // Of this release, not "latest": a newer one has other signatures.
    for (const target of targets) platforms[target] = { signature, url: `https://github.com/${repo}/releases/download/${tag}/${file}` };
}
writeFileSync(join(folder, 'latest.json'), `${JSON.stringify({ version, pub_date: new Date().toISOString(), platforms }, null, 2)}\n`);
