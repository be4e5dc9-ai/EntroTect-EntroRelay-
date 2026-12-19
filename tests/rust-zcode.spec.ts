import { chooseModel } from './model-picker';
import { expect, test } from '@playwright/test';
import { execFile } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, readFile, stat, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { promisify } from 'node:util';
import { messagesToBridge } from './reference/portable-history';
import { atomicJson } from './reference/store';
import { modelFixture } from './fixture-server';
import { launchTauri } from './tauri-launch';
import type { Harness } from '../shared/types';

test('a failed internal switch preserves the ZCode route and successful switches reuse the same revision', async () => {
  const fixture = await modelFixture();
  await mkdir('.local', { recursive: true });
  const data = await mkdtemp(path.resolve('.local/rust-zcode-'));
  const workspace = path.join(data, 'project');
  const home = path.join(data, 'zcode-account');
  await mkdir(workspace);
  await atomicJson(path.join(home, '.zcode/v2/provider_config.json'), { schemaVersion: 1, config: {
    providerConfigRules: { providerRules: [{ providerId: 'fixture', providerName: 'Fixture', config: {
      group: 'standard-personal', access: { type: 'api-key', apiKey: 'local-fixture-only' },
      api: { type: 'openai-chat-completions', baseUrl: fixture.origin + '/v1' }, personalModelIds: ['GLM-5.3'],
    } }] },
    modelConfigRules: { providerModelRules: [], manualProviderModelRules: [] },
    defaultModelSelection: { providerId: 'fixture', modelId: 'GLM-5.3', options: { reasoningLevel: 'high' } },
  } });
  await atomicJson(path.join(data, 'settings.json'), {
    defaultWorkspace: workspace, startup: { followLast: false },
    deepseek: { home: path.join(data, 'deepseek-account'), authMode: 'api', provider: 'deepseek-official',
      model: 'deepseek-flash', baseUrl: fixture.origin },
    zcode: { home, provider: '', model: '', authMode: 'native' },
  });
  const start = () => launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data });
  let app = await start();
  try {
    let page = await app.firstWindow();
    const id = await page.evaluate(async workspace => {
      const api = window.entrotect!;
      const chat = await api.createConversation(workspace, 'zcode');
      await api.send(chat.id, 'ZCODE-STANDALONE');
      return chat.id;
    }, workspace);
    const load = () => page.evaluate(id => window.entrotect!.loadConversation(id), id);
    await expect.poll(async () => {
      const { conversation, items } = await load();
      return conversation.error ?? (conversation.state === 'idle' && items.some(i => i.kind === 'assistant' && i.text.includes('ALPHA-731')));
    }, { timeout: 45_000 }).toBe(true);
    const first = (await load()).conversation;
    const select = (harness: Harness) => page.evaluate(({ id, harness }) => window.entrotect!.switchHarness(id, harness), { id, harness });
    await expect(select('deepseek')).rejects.toThrow('DeepSeek API Key');
    expect((await load()).conversation).toEqual(first);

    await page.evaluate(async () => {
      const api = window.entrotect!;
      await api.saveSettings((await api.bootstrap()).settings, { deepseek: 'local-fixture-only' });
    });
    const converted = await select('deepseek');
    expect(converted.bindings.deepseek?.sessionId).toBeTruthy();
    expect(converted.canonicalPath).toBe(first.canonicalPath);
    expect((await select('zcode')).bindings.zcode?.sessionId).toBe(first.bindings.zcode?.sessionId);
    await app.close();
    app = await start();
    page = await app.firstWindow();
    expect((await select('deepseek')).bindings.deepseek?.sessionId).toBe(converted.bindings.deepseek?.sessionId);
    fixture.reply('DEEPSEEK-AFTER-ZCODE');
    await page.evaluate(id => window.entrotect!.send(id, 'REOPENED-IN-DEEPSEEK'), id);
    await expect.poll(async () => (await load()).items.some(i => i.kind === 'assistant' && i.text === 'DEEPSEEK-AFTER-ZCODE')).toBe(true);
    const request = fixture.requests.find(r => JSON.stringify(r.body).includes('REOPENED-IN-DEEPSEEK'));
    expect(JSON.stringify(request?.body)).toContain('ALPHA-731');
  } finally { await app.close(); await fixture.close(); }
});

test('ZCode pauses at prompt admission and during streaming without replacing its resident', async () => {
  const fixture = await modelFixture();
  await mkdir('.local', { recursive: true });
  const data = await mkdtemp(path.resolve('.local/rust-zcode-pause-'));
  const workspace = path.join(data, 'project');
  await mkdir(workspace);
  await atomicJson(path.join(data, 'settings.json'), {
    defaultWorkspace: workspace,
    startup: { followLast: false },
    zcode: { provider: 'pause-fixture', model: 'glm-5.3', authMode: 'api',
      baseUrl: fixture.origin + '/v1' },
  });
  const app = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data });
  try {
    const page = await app.firstWindow();
    const id = await page.evaluate(async workspace => {
      const api = window.entrotect!;
      await api.saveSettings((await api.bootstrap()).settings, { zcode: 'local-fixture-only' });
      return (await api.createConversation(workspace, 'zcode')).id;
    }, workspace);
    const load = () => page.evaluate(id => window.entrotect!.loadConversation(id), id);
    const send = (text: string) => page.evaluate(({ id, text }) => window.entrotect!.send(id, text), { id, text });
    const idle = () => expect.poll(async () => {
      const { conversation } = await load();
      return conversation.error || conversation.state;
    }).toBe('idle');
    const residents = async () => {
      const script = `Get-CimInstance Win32_Process -Filter "ParentProcessId=${app.pid} AND Name='node.exe'" | Where-Object { $_.CommandLine -match 'zcode.+agent-server' } | Select-Object -ExpandProperty ProcessId`;
      const run = promisify(execFile);
      const args = ['-NoProfile', '-NonInteractive', '-Command'];
      try {
        const { stdout } = await run('powershell.exe', [...args, script], { windowsHide: true });
        return stdout.trim().split(/\s+/).filter(Boolean);
      } catch (error) {
        // WMI can cancel snapshots during process churn. This isolated profile
        // launches only ZCode as a direct child using the packaged node.exe.
        if (!/0x80041032|0x80004005/i.test(String(error)) || !process.env.ENTROTECT_RUNTIME_DIR) throw error;
        const snapshot = `$node = Join-Path $env:ENTROTECT_RUNTIME_DIR 'node/node.exe'
          Get-Process -Name node | Where-Object { $_.Parent.Id -eq ${app.pid} -and $_.Path -eq $node } | Select-Object -ExpandProperty Id`;
        const { stdout } = await run('pwsh.exe', [...args, snapshot], { windowsHide: true });
        return stdout.trim().split(/\s+/).filter(Boolean);
      }
    };
    await send('ZCODE-START');
    await idle();
    const initial = await load();
    const nativeId = initial.conversation.bindings.zcode?.sessionId;
    const processes = await residents();
    expect(nativeId).toBeTruthy();
    expect(processes).toHaveLength(1);

    fixture.hold(true);
    await page.evaluate(async id => {
      const api = window.entrotect!;
      await api.send(id, 'ZCODE-PAUSE-AT-ADMISSION');
      await api.stop(id);
    }, id);
    await idle();
    expect(await residents()).toEqual(processes);

    await send('ZCODE-PAUSE-IN-STREAM');
    await expect.poll(() => fixture.requests.some(request =>
      JSON.stringify(request.body).includes('ZCODE-PAUSE-IN-STREAM'))).toBe(true);
    await page.evaluate(id => window.entrotect!.stop(id), id);
    await idle();
    expect(await residents()).toEqual(processes);

    fixture.hold(false);
    fixture.reply('ZCODE-KEPT-ITS-RESIDENT');
    await send('ZCODE-RESUME-AFTER-PAUSE');
    await idle();
    const saved = await load();
    expect(saved.conversation.bindings.zcode?.sessionId).toBe(nativeId);
    expect(saved.items.some(item => item.kind === 'assistant' && item.text === 'ZCODE-KEPT-ITS-RESIDENT')).toBe(true);
    expect(await residents()).toEqual(processes);
  } finally {
    await app.close();
    await fixture.close();
  }
});

test('a DeepSeek login chat switches to ZCode using a saved standalone DeepSeek API key', async () => {
  const key = 'standalone-deepseek-fixture';
  const model = 'deepseek-flash';
  const fixture = await modelFixture({ protocol: 'messages', deepseekKey: key,
    authorizeTurn: (body, receivedKey) => receivedKey === key && (body as { model?: string })?.model === model });
  await mkdir('.local', { recursive: true });
  const data = await mkdtemp(path.resolve('.local/rust-zcode-deepseek-'));
  const workspace = path.join(data, 'project');
  const deepseek = path.join(data, 'independent-deepseek');
  const zcode = path.join(data, 'independent-zcode');
  await Promise.all([mkdir(workspace), mkdir(deepseek)]);
  const credentials = path.join(deepseek, '.credentials.yaml');
  const apiGrant = `version: 1\nrefs:\n  DEEPSEEK_API_KEY: ${key}\n`;
  await writeFile(credentials, apiGrant);
  await writeFile(path.join(deepseek, 'settings.yaml'), `llm-deepseek:\n  baseURL: ${fixture.origin}\n  models:\n    - id: ${model}\n`);
  await atomicJson(path.join(data, 'settings.json'), { defaultWorkspace: workspace,
    startup: { followLast: false }, deepseek: { home: deepseek, provider: 'deepseek-account', model, authMode: 'login' },
    zcode: { home: zcode, provider: '', model: '', authMode: 'native' } });
  const id = randomUUID();
  const time = Date.now();
  const title = 'DeepSeek login chat';
  const conversation = path.join(data, 'conversations', id);
  const savedContext = path.join(conversation, 'context', 'existing.hbridge.json');
  await atomicJson(savedContext, messagesToBridge([{ role: 'user', text: 'KEEP-CONTEXT-183', time }], {
    id, title, cwd: workspace, createdAt: time, updatedAt: time, source: 'deepseek',
  }));
  await atomicJson(path.join(data, 'conversations.json'), [{
    id, title, workspace, harness: 'deepseek', modelId: model, revision: 1, createdAt: time, updatedAt: time,
    state: 'idle', canonicalPath: savedContext, bindings: {},
  }]);
  const app = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data });
  try {
    const page = await app.firstWindow();
    await page.getByRole('button', { name: title }).click();
    const route = page.getByRole('combobox', { name: '选择 Harness' });
    const models = page.getByRole('button', { name: '选择模型' });
    const alert = page.getByRole('alert');
    await expect(models).toHaveAttribute('data-model', model);
    await route.selectOption('zcode');
    await expect(alert).toContainText('请为 ZCode 配置支持所选模型的连接。');
    await expect(route).toHaveValue('deepseek');
    await expect(models).toHaveAttribute('data-model', model);
    expect(fixture.requests).toHaveLength(0);
    await expect(stat(path.join(conversation, 'native', 'zcode', 'db.sqlite'))).rejects.toMatchObject({ code: 'ENOENT' });

    await alert.getByRole('button', { name: '管理 API 供应商' }).click();
    const settings = page.getByRole('dialog', { name: '设置与连接' });
    await settings.getByRole('button', { name: '从独立 Harness 导入', exact: true }).click();
    const source = settings.getByRole('region', { name: '从独立 Harness 导入', exact: true });
    await expect(source.getByRole('combobox', { name: '独立 Harness' })).toHaveValue('deepseek');
    await source.getByRole('button', { name: '导入 API Key', exact: true }).click();
    await expect(source).toBeHidden();
    const supplier = (await page.evaluate(() => window.entrotect!.bootstrap())).settings.apiProviders![0];
    const selection = `api:${supplier.id}:${model}`;
    await settings.getByRole('button',{name:'返回工作区'}).click();
    await chooseModel(page, selection);
    await expect(route).toHaveValue('deepseek');
    await route.selectOption('zcode');
    await expect(route).toHaveValue('zcode', { timeout: 20_000 });
    await expect(page.getByRole('status', { name: '运行状态' })).toHaveText('就绪');
    await expect(models).toHaveAttribute('data-model', selection);
    await expect(alert).toHaveCount(0);
    expect(fixture.requests).toHaveLength(0);

    fixture.reply('ZCODE-KEPT-DEEPSEEK');
    await page.getByRole('textbox', { name: '任务输入' }).fill('SEND-FROM-ZCODE');
    await page.getByRole('button', { name: '发送任务', exact: true }).click();
    await expect(page.locator('.message.assistant')).toContainText('ZCODE-KEPT-DEEPSEEK', { timeout: 30_000 });
    const request = fixture.requests.find(row => JSON.stringify(row.body).includes('SEND-FROM-ZCODE'));
    expect(request?.path.endsWith('/messages')).toBe(true);
    expect(request?.body.model).toBe(model);
    expect(JSON.stringify(request?.body)).toContain('KEEP-CONTEXT-183');
    const saved = JSON.parse(await readFile(path.join(data, 'settings.json'), 'utf8'));
    expect(saved.deepseek.authMode).toBe('login');
    expect(saved.zcode).toMatchObject({ authMode: 'native', provider: '' });
    expect(saved.apiProviders).toHaveLength(1);
    expect(saved.apiProviders[0]).toMatchObject({id:supplier.id,model,protocol:'messages'});
    expect(JSON.stringify(saved)).not.toContain(key);
    expect(await readFile(credentials, 'utf8')).toBe(apiGrant);
  } finally {
    await app.close();
    await fixture.close();
  }
});
