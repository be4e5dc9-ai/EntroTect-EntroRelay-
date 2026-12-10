import { expect, test } from '@playwright/test';
import { execFile } from 'node:child_process';
import { mkdir, readdir, readFile } from 'node:fs/promises';
import path from 'node:path';
import { promisify } from 'node:util';
import type { Harness } from '../shared/types';
import { modelFixture } from './fixture-server';
import { atomicJson } from './reference/store';
import { launchTauri } from './tauri-launch';
import { chooseModel } from './model-picker';

test('the permission picker applies native modes and remembers them per Harness', async () => {
  const root = path.resolve('.local', 'permissions-' + Date.now());
  const workspace = path.join(root, 'workspace');
  await mkdir(workspace, { recursive: true });
  await atomicJson(path.join(root, 'settings.json'), {
    defaultWorkspace: workspace, startup: { followLast: false }, autoAppUpdate: false,
  });
  const server = await modelFixture({ protocol: 'chat-completions' });
  const desktop = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: root, OPENCODE_DISABLE_MODELS_FETCH: 'true' });
  const codexProcesses = async () => {
    const script = `Get-CimInstance Win32_Process -Filter "ParentProcessId=${desktop.pid} AND Name='codex.exe'" | Select-Object -ExpandProperty ProcessId`;
    const { stdout } = await promisify(execFile)('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], { windowsHide: true });
    return stdout.trim().split(/\s+/).filter(Boolean);
  };
  try {
    const page = await desktop.firstWindow();
    await page.evaluate(async base => {
      const {settings} = await window.entrotect!.bootstrap();
      await window.entrotect!.saveSettings({...settings, apiProviders:[
        {id:'fixture', name:'Permission Fixture', protocol:'chat-completions', baseUrl:base, model:'deepseek-flash', models:['deepseek-flash'], preset:''},
      ]}, {providerKeys:{fixture:'local-permission-test'}});
    }, server.origin + '/v1');
    await page.reload();
    await chooseModel(page, 'api:fixture:deepseek-flash');
    const harness = page.getByRole('combobox', { name: '选择 Harness', exact: true });
    const button = page.getByRole('button', { name: '选择权限模式', exact: true });
    const panel = page.getByRole('dialog', { name: '权限模式', exact: true });
    const input = page.getByRole('textbox', { name: '任务输入' });
    const send = page.getByRole('button', { name: '发送任务', exact: true });
    const reopen = async () => {
      await page.reload();
      await page.getByRole('complementary', { name: '项目与对话' })
        .getByRole('button', { name: /^Fixture request for / }).click();
      await expect(harness).toHaveValue('codex');
    };
    const modes = [
      ['deepseek', 'workspace-write'], ['zcode', 'guarded'], ['kimi', 'auto'],
      ['opencode', 'plan'], ['codex', 'full'],
    ] as const;
    const id = async () => (await page.evaluate(() => window.entrotect!.bootstrap())).conversations[0].id;
    async function pick(engine: Harness, mode: string) {
      await expect(harness).toHaveValue(engine);
      const native = await page.evaluate(({harness, workspace}) =>
        window.entrotect!.listPermissions({harness, workspace, modelId:'api:fixture:deepseek-flash'}),
      {harness:engine, workspace});
      const choice = native.options.find(option => option.id === mode);
      expect(choice, `native permission option for ${engine}`).toBeDefined();
      await button.click();
      await expect(panel).toBeVisible();
      if (engine === 'codex' && mode === 'full') {
        await expect(panel.getByRole('button')).toHaveCount(3);
        const paths = await panel.locator('.permission-option > svg:first-child path').evaluateAll(paths=>paths.map(path=>path.getAttribute('d')));
        expect(new Set(paths).size).toBe(3);
        await panel.screenshot({ path: path.join(root, 'codex-permissions.png') });
      }
      await panel.getByRole('button', { name: new RegExp('^' + choice!.label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'i') }).click();
      await expect(panel).toBeHidden();
    }
    async function reply(label: string) {
      server.reply(label);
      await input.fill('Fixture request for ' + label);
      await send.click();
      await expect(page.locator('.message.assistant').last()).toContainText(label, {timeout:35_000});
      await expect(page.getByRole('status', {name:'运行状态'})).toHaveText('就绪');
    }
    for (const [engine, mode] of modes) {
      if (engine !== 'deepseek') await harness.selectOption(engine);
      await pick(engine, mode);
      await reply('PERMISSION-' + engine);
      expect((await page.evaluate(id => window.entrotect!.loadConversation(id), await id())).conversation.permissionByHarness?.[engine]).toBe(mode);
    }

    // Reload the client while full access is active, then change permissions on the same process.
    const before = await codexProcesses();
    expect(before).toHaveLength(1);
    await reopen();
    await expect(button).toHaveClass(/full-access/);
    await pick('codex', 'ask');
    await reply('PERMISSION-CODEX-ASK');
    expect(await codexProcesses()).toEqual(before);
    const chat = (await page.evaluate(id => window.entrotect!.loadConversation(id), await id())).conversation;
    expect(chat.permissionByHarness).toEqual(Object.fromEntries([...modes, ['codex','ask']]));
    const location = chat.bindings.codex!.location!;
    const files = await readdir(path.join(location, 'sessions'), {recursive:true});
    const rollout = files.find(file => file.endsWith(chat.bindings.codex!.sessionId + '.jsonl'));
    expect(rollout).toBeDefined();
    const events = (await readFile(path.join(location, 'sessions', rollout!), 'utf8')).trim().split('\n').map(line => JSON.parse(line));
    const turns = events.filter(event => event.type === 'turn_context').map(event => event.payload);
    expect(turns.some(turn => turn.approval_policy === 'never')).toBe(true);
    expect(turns.at(-1)?.approval_policy).toBe('on-request');
    await reopen();
    await button.click();
    await expect(panel.getByRole('button', {name:/请求批准/})).toHaveAttribute('aria-pressed','true');
    await page.keyboard.press('Escape');
    await harness.selectOption('zcode');
    await button.click();
    await expect(panel.getByRole('button', {name:/自主模式/})).toHaveAttribute('aria-pressed','true');
  } finally {
    await desktop.close();
    await server.close();
  }
});
