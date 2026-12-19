import { expect, test } from '@playwright/test';
import { execFile } from 'node:child_process';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { promisify } from 'node:util';
import { modelFixture } from './fixture-server';
import { chooseModel } from './model-picker';
import { atomicJson } from './reference/store';
import { launchTauri } from './tauri-launch';

test('DeepSeek prepares a draft without sending it and reuses that process on send', async () => {
  await mkdir('.local', { recursive: true });
  const data = await mkdtemp(path.resolve('.local/dsh-startup-'));
  const workspace = path.join(data, 'workspace');
  const home = path.join(data, 'dsh');
  await Promise.all([mkdir(workspace), mkdir(home)]);
  const model = 'deepseek-flash';
  const fixture = await modelFixture({ protocol: 'messages', deepseekKey: 'fixture-only' });
  let app: Awaited<ReturnType<typeof launchTauri>> | undefined;
  try {
    await writeFile(path.join(home, '.credentials.yaml'), 'version: 1\nrefs:\n  DEEPSEEK_API_KEY: fixture-only\n');
    await writeFile(path.join(home, 'settings.yaml'), `llm-deepseek:\n  baseURL: ${fixture.origin}\n  models:\n    - id: ${model}\n`);
    await atomicJson(path.join(data, 'settings.json'), {
      defaultWorkspace: workspace, autoAppUpdate: false, startup: { followLast: false },
      deepseek: { home, authMode: 'login' },
    });
    app = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data });
    const page = await app.firstWindow();
    const children = async () => {
      const script = `Get-CimInstance Win32_Process -Filter "ParentProcessId=${app!.pid} AND Name='node.exe'" | Select-Object -ExpandProperty ProcessId`;
      const { stdout } = await promisify(execFile)('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], { windowsHide: true });
      return stdout.trim().split(/\s+/).filter(Boolean);
    };
    await page.getByRole('textbox', { name: '任务输入' }).waitFor();
    await page.getByRole('button', { name: '设置与连接', exact: true }).click();
    await page.getByRole('navigation', { name: '设置导航' }).getByRole('button', { name: 'API 供应商', exact: true }).click();
    await page.getByRole('button', { name: '从独立 Harness 导入', exact: true }).click();
    const source = page.getByRole('region', { name: '从独立 Harness 导入' });
    await source.getByRole('button', { name: '导入 API Key', exact: true }).click();
    await expect(source).toBeHidden();
    const provider = (await page.evaluate(() => window.entrotect!.bootstrap())).settings.apiProviders![0];
    await page.getByRole('button', { name: '返回工作区' }).click();
    await chooseModel(page, `api:${provider.id}:${model}`);
    expect(await children()).toEqual([]);
    const input = page.getByRole('textbox', { name: '任务输入' });
    await input.fill('private draft');
    await expect.poll(children).toHaveLength(1);
    const prepared = await children();
    expect(fixture.requests.filter(r => r.path.endsWith('/messages'))).toHaveLength(0);
    expect((await page.evaluate(() => window.entrotect!.bootstrap())).conversations).toHaveLength(0);
    await input.fill('send this instead');
    await page.getByRole('button', { name: '发送任务', exact: true }).click();
    await expect(page.locator('.message.assistant')).toContainText('ALPHA-731');
    expect(await children()).toEqual(prepared);
    const calls = fixture.requests.filter(r => r.path.endsWith('/messages'));
    expect(calls).toHaveLength(1);
    expect(JSON.stringify(calls[0].body)).not.toContain('private draft');
  } finally {
    await app?.close();
    await fixture.close();
  }
});
