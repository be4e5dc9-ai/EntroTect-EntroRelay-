import { createHash } from 'node:crypto';
import { spawn } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdir, readFile, writeFile, copyFile, cp } from 'node:fs/promises';
import path from 'node:path';
import { prepareBundledAgents } from './prepare-bundled-agents.mjs';
const require = createRequire(import.meta.url);
const root = path.resolve(import.meta.dirname, '..');
const runtime = path.join(root, '.runtime');
await mkdir(path.join(runtime, 'downloads'), { recursive: true });
async function download(url, name, sha256) {
  const file = path.join(runtime, 'downloads', name);
  let bytes; try { bytes = await readFile(file); } catch {}
  if (!bytes || createHash('sha256').update(bytes).digest('hex') !== sha256) {
    console.log(`Downloading ${name}`); const response = await fetch(url); if (!response.ok) throw new Error(`${response.status} ${url}`);
    bytes = Buffer.from(await response.arrayBuffer());
    if (createHash('sha256').update(bytes).digest('hex') !== sha256) throw new Error(`Checksum mismatch: ${name}`);
    await writeFile(file, bytes);
  }
  return file;
}
function execute(executable, args) { return new Promise((resolve, reject) => { const child = spawn(executable, args, { cwd: root, windowsHide: true, stdio: 'inherit' }); child.on('error', reject); child.on('exit', code => code === 0 ? resolve() : reject(new Error(`Process exited ${code}`))); }); }
const zcode = await download('https://github.com/zai-org/ZCode/releases/download/v4.0.0/ZCode-4.0.0-win-x64.exe', 'zcode-4.0.0.exe', 'ec616a2b691b571396e4f143f9b35e7e48d95bf58d12d9ded59db9ea6624625b');
const sevenZip = require('7zip-bin').path7za;
const nodeZip = await download('https://nodejs.org/dist/v24.24.0/node-v24.24.0-win-x64.zip', 'node-24.24.0.zip', '97cde0e6f2bfc44422cdb37ea507ca06f257b8bd70852ee532d44684e46561fc');
const nodeStage = path.join(runtime, 'downloads', 'node-stage');
await execute(sevenZip, ['x', nodeZip, 'node-v24.24.0-win-x64/node.exe', 'node-v24.24.0-win-x64/LICENSE', 'node-v24.24.0-win-x64/node_modules/npm/*', `-o${nodeStage}`, '-y']);
await mkdir(path.join(runtime, 'node'), { recursive: true });
await copyFile(path.join(nodeStage, 'node-v24.24.0-win-x64', 'node.exe'), path.join(runtime, 'node', 'node.exe'));
await copyFile(path.join(nodeStage, 'node-v24.24.0-win-x64', 'LICENSE'), path.join(runtime, 'node', 'LICENSE'));
await cp(path.join(nodeStage, 'node-v24.24.0-win-x64', 'node_modules', 'npm'), path.join(runtime, 'node', 'node_modules', 'npm'), { recursive: true });
await execute(sevenZip, ['x', zcode, 'resources/glm/*', 'resources/tools/*', 'resources/config/*', 'resources/THIRD-PARTY-NOTICES.md', `-o${path.join(runtime, 'zcode')}`, '-y']);
await mkdir(path.join(runtime, 'zcode', 'resources', 'glm', 'provider'), { recursive: true });
await copyFile(path.join(runtime, 'zcode', 'resources', 'config', 'provider', 'zcode-builtin.json'), path.join(runtime, 'zcode', 'resources', 'glm', 'provider', 'zcode-builtin.json'));
const zcodeLicense = await download('https://raw.githubusercontent.com/zai-org/ZCode/a4b4445141eb7d3b3e99eada9292775383bfc44e/LICENSE', 'zcode-LICENSE', '606c36baf38b973227273df12a74930e4b4137280eea835c5cd623aa4553c13b');
await copyFile(zcodeLicense, path.join(runtime, 'zcode', 'LICENSE'));
await mkdir(path.join(runtime, 'dsh'), { recursive: true });
const npmPath = path.join(runtime, 'node', 'node_modules', 'npm', 'bin', 'npm-cli.js');
await execute(path.join(runtime, 'node', 'node.exe'), [npmPath, 'install', '--prefix', path.join(runtime, 'dsh'), '--save-exact', '--ignore-scripts', '--no-audit', '--no-fund', '@deepseek-ai/dsh@0.3.0-rc.4']);
const lock = JSON.parse(await readFile(path.join(runtime, 'dsh', 'package-lock.json'), 'utf8'));
if (lock.packages['node_modules/@deepseek-ai/dsh']?.integrity !== 'sha512-oFCpk2UMNSwwVECCq7HIbOD7zwg7z9CXkaDKXhUd00AdsE7fG6WFd4P32AN+qmO+uwvloK5QqHMReu1823p37Q==') {
  throw new Error('Unexpected DeepSeek Harness integrity');
}
await writeFile(path.join(runtime, 'versions.json'), JSON.stringify({ node: '24.24.0', dsh: '0.3.0-rc.4', zcode: '4.0.0', zcodeCli: '0.18.0' }, null, 2));
await prepareBundledAgents();
console.log('Native runtimes are ready. Run pnpm desktop.');
