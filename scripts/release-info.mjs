import {readFile} from 'node:fs/promises';
import path from 'node:path';
export const version=JSON.parse(await readFile(new URL('../package.json',import.meta.url),'utf8')).version;
const local = process.env.ENTROTECT_PACKAGE_LOCAL === '1';
export const stageRoot = path.resolve(local ? 'release/entrotect-rust-native' : 'release/tauri-' + version + '-win-x64-rust');
export const archiveName = 'EntroTect-' + version + '-tauri-win-x64' + (local ? '-rust' : '') + '.zip';
export const checksumName = 'SHA256SUMS-' + version + (local ? '-rust' : '') + '.txt';
