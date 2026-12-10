import { expect, test } from '@playwright/test';
import { execFile } from 'node:child_process';
import { mkdir, mkdtemp } from 'node:fs/promises';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { promisify } from 'node:util';
import { defaultAgentConnection } from './reference/settings';
import { atomicJson } from './reference/store';
import { catalogModelId } from '../shared/harnesses';
import { modelFixture } from './fixture-server';
import { launchTauri } from './tauri-launch';

async function residents(parent: number, harness: 'kimi' | 'opencode') {
  const where = harness === 'kimi'
    ? "Where-Object { $_.Name -eq 'node.exe' -and $_.CommandLine -match 'kimi.+acp' }"
    : "Where-Object { $_.Name -eq 'opencode.exe' }";
  const query = `Get-CimInstance Win32_Process -Filter "ParentProcessId=${parent}" | ${where} | Select-Object -ExpandProperty ProcessId`;
  const command = promisify(execFile);
  for (let attempt = 0; ; attempt++) {
    try {
      const { stdout } = await command('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', query], { windowsHide: true });
      return stdout.trim().split(/\s+/).filter(Boolean).map(Number);
    } catch (error) {
      // WMI can cancel an individual query while other Harnesses are exiting.
      if (attempt >= 2 || !String(error).includes('0x80041032')) throw error;
      await delay(150);
    }
  }
}

for (const harness of ['kimi', 'opencode'] as const) {
  test(`Rust owns the native ${harness} ACP process across pause and resume`, async () => {
    const fixture = await modelFixture();
    await mkdir('.local', { recursive: true });
    const data = await mkdtemp(path.resolve('.local', `rust-acp-${harness}-`));
    const workspace = path.join(data, 'project');
    await mkdir(workspace);
    const model = harness === 'kimi' ? 'fixture' : 'fixture/fixture';
    await atomicJson(path.join(data, 'settings.json'), {
      startup: { followLast: false }, defaultWorkspace: workspace, agents: { [harness]: {
        ...defaultAgentConnection(harness), home: path.join(data, 'account'), authMode: 'api',
        baseUrl: fixture.origin + '/v1', provider: 'fixture', model,
      } },
    });
    const app = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data, OPENCODE_DISABLE_MODELS_FETCH: 'true',
      XDG_CONFIG_HOME: path.join(data, 'config'), XDG_CACHE_HOME: path.join(data, 'cache'), XDG_STATE_HOME: path.join(data, 'state') });
    let pid: number | undefined;
    try {
      const page = await app.firstWindow();
      const id = await page.evaluate(async ({ harness, workspace, choice }) => {
        const api = window.entrotect!;
        await api.saveSettings((await api.bootstrap()).settings, { [harness]: 'local-fixture-only' });
        const chat = await api.createConversation(workspace, harness);
        await api.selectModel(chat.id, choice);
        return chat.id;
      }, { harness, workspace, choice: harness === 'kimi' ? model : catalogModelId(harness, model) });
      const send = (text: string) => page.evaluate(({ id, text }) => window.entrotect!.send(id, text), { id, text });
      const load = () => page.evaluate(id => window.entrotect!.loadConversation(id), id);
      const idle = () => expect.poll(async () => {
        const { conversation } = await load();
        return conversation.error || conversation.state;
      }, { timeout: 30_000 }).toBe('idle');
      await send('ACP-FIRST');
      await idle();
      const first = await load();
      expect(first.items.some(i => i.kind === 'assistant' && i.text.includes('ALPHA-731'))).toBe(true);
      const nativeId = first.conversation.bindings[harness]?.sessionId;
      expect(nativeId).toBeTruthy();
      await expect.poll(async () => (await residents(app.pid, harness)).length).toBe(1);
      [pid] = await residents(app.pid, harness);
      fixture.hold(true);
      await send('ACP-INTERRUPT');
      await expect.poll(() => fixture.requests.some(r => JSON.stringify(r.body).includes('ACP-INTERRUPT'))).toBe(true);
      await page.evaluate(id => window.entrotect!.stop(id), id);
      await idle();
      fixture.hold(false);
      fixture.reply('ACP-RESUMED');
      await send('ACP-THIRD');
      await idle();
      const last = await load();
      expect(last.conversation.bindings[harness]?.sessionId).toBe(nativeId);
      expect(last.items.some(i => i.kind === 'assistant' && i.text.includes('ACP-RESUMED'))).toBe(true);
      expect(await residents(app.pid, harness)).toEqual([pid]);
    } finally { await app.close(); await fixture.close(); }
    await expect.poll(() => { try { process.kill(pid!, 0); return true; } catch { return false; } }).toBe(false);
  });
}
