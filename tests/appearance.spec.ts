import { expect, test, type Locator } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import path from 'node:path';
import type { DisplayItem } from '../shared/types';
import { atomicJson } from './reference/store';
import { modelFixture } from './fixture-server';
import { launchTauri } from './tauri-launch';

function textStyle(locator: Locator) {
  return locator.evaluate(element => {
    const { color, opacity, webkitTextFillColor } = getComputedStyle(element);
    return { color, opacity, webkitTextFillColor };
  });
}

test('neutral surfaces, pink accent, and readable labels while actions are pending', async () => {
  const root = path.resolve('.local', `appearance-e2e-${Date.now()}`);
  const data = path.join(root, 'app');
  const workspace = path.join(root, 'project');
  await mkdir(workspace, { recursive: true });
  const fixture = await modelFixture();
  await atomicJson(path.join(data, 'settings.json'), {
    defaultWorkspace: workspace,
    deepseek: { authMode: 'api', provider: 'deepseek-official', baseUrl: fixture.origin },
  });
  const desktop = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data });
  try {
    const page = await desktop.firstWindow();
    await page.evaluate(async () => {
      const api = window.entrotect!;
      await api.saveSettings((await api.bootstrap()).settings, { deepseek: 'appearance-test-key' });
    });
    const input = page.getByRole('textbox', { name: '任务输入' });
    const state = page.getByRole('status', { name: '运行状态' });
    await input.fill('界面颜色验证');
    await input.press('Enter');
    await expect(page.locator('.message.assistant')).toContainText('ALPHA-731');
    await expect(state).toHaveText('就绪');

    const model = page.getByRole('button', { name: '选择模型' });
    const harness = page.getByRole('combobox', { name: '选择 Harness' });
    const reasoning = page.getByRole('button', { name: /^选择思考强度/ });
    const activeChat = page.locator('.conversation-row.selected');
    await expect(activeChat).toHaveCSS('box-shadow', 'none');
    const response = page.locator('.message.assistant .message-body').first();
    const labels = [activeChat, input, model, harness, reasoning, response];
    const ready = await Promise.all(labels.map(textStyle));

    // Hold the picker request so the workspace stays in its disabled state.
    await page.evaluate(() => {
      window.entrotect!.chooseDirectory = () => new Promise(resolve => {
        window.addEventListener('test-cancel-directory', () => resolve(null), { once: true });
      });
    });
    await page.locator('.project-crumb').click();
    await expect(activeChat).toBeDisabled();
    await expect(model).toBeDisabled();
    expect.soft(await Promise.all(labels.map(textStyle)), 'pending labels keep their ready-state contrast').toEqual(ready);
    await page.evaluate(() => window.dispatchEvent(new Event('test-cancel-directory')));
    await expect(activeChat).toBeEnabled();

    fixture.hold(true);
    await input.fill('运行中检查字色');
    await input.press('Enter');
    await expect(state).toHaveText('正在工作');
    await expect(model).toBeDisabled();
    expect.soft(await Promise.all(labels.map(textStyle)), 'running labels keep their ready-state contrast').toEqual(ready);
    await page.screenshot({ path: '.local/screenshots/appearance-running.png' });
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await expect(page.locator('.working .spin')).toHaveCSS('animation-name', 'none');
    expect(await page.locator('.live-dot.busy').evaluate(element => getComputedStyle(element, '::after').display)).toBe('none');
    await page.getByRole('button', { name: '暂停任务' }).click();
    await expect(state).toHaveText('就绪');

    expect.soft(await page.locator('html').evaluate(element => getComputedStyle(element).backgroundColor)).toBe('rgb(244, 244, 244)');
    expect.soft(await page.locator('.sidebar').evaluate(element => getComputedStyle(element).backgroundColor)).toBe('rgb(247, 247, 247)');
    expect.soft(await page.locator('.message.user').first().evaluate(element => getComputedStyle(element).backgroundColor)).toBe('rgb(250, 238, 244)');
    expect.soft((await textStyle(response)).color).toBe('rgb(26, 28, 31)');

    await page.getByRole('button', { name: '添加项目', exact: true }).click();
    await expect(page.getByRole('dialog', { name: '添加项目' })).toBeVisible();
    await expect(page.locator('.modal-backdrop')).toHaveCSS('background-color', 'rgba(0, 0, 0, 0.08)');
    await page.screenshot({ path: '.local/screenshots/appearance-project.png' });
    await page.getByRole('dialog', { name: '添加项目' }).getByRole('button', { name: '取消' }).click();
    const settings = page.getByRole('dialog', { name: '设置与连接' });
    async function appearance() {
      await page.getByRole('button', { name: '设置与连接' }).click();
      await settings.getByRole('button', { name: '外观', exact: true }).click();
    }
    const html = page.locator('html');
    await appearance();
    await expect(settings.locator('.accent-swatch').first()).toHaveCSS('border-radius', '7px');
    await expect(settings.locator('.accent-swatch').first()).toHaveCSS('background-color', 'rgb(250, 238, 244)');
    await expect(settings.locator('.accent-swatch > *')).toHaveCount(0);
    await settings.getByRole('button', { name: /^月之暗面/ }).click();
    await settings.getByRole('button', { name: '蓝色', exact: true }).click();
    await expect(html).toHaveAttribute('data-theme', 'dark');
    await expect(html).toHaveAttribute('data-accent', 'blue');
    await settings.getByRole('button', { name: '取消', exact: true }).click();
    await expect(html).toHaveAttribute('data-theme', 'light');
    await expect(html).toHaveAttribute('data-accent', 'pink');
    await appearance();
    await settings.getByRole('button', { name: '紫色', exact: true }).click();
    await settings.getByRole('button', { name: '保存设置', exact: true }).click();
    await expect(settings).toBeHidden();
    await page.reload();
    await expect(html).toHaveAttribute('data-accent', 'violet');
  } finally {
    await desktop.close();
    await fixture.close();
  }
});

test('composer focus reflects the selected accent and consecutive work folds into activity', async () => {
  await mkdir('.local', { recursive: true });
  const data = await mkdtemp(path.resolve('.local/chat-appearance-'));
  const workspace = path.join(data, 'project');
  const id = randomUUID();
  const time = Date.now();
  const title = '对话活动预览';
  const directory = path.join(data, 'conversations', id);
  await Promise.all([mkdir(workspace), mkdir(directory, { recursive: true }), mkdir('.local/screenshots', { recursive: true })]);
  await atomicJson(path.join(data, 'settings.json'), { defaultWorkspace: workspace, theme: 'light', startup: { followLast: false }, autoAppUpdate: false });
  await atomicJson(path.join(data, 'conversations.json'), [{ id, title, workspace, harness: 'deepseek', revision: 1, createdAt: time, updatedAt: time, state: 'idle', bindings: {} }]);
  const items: Omit<DisplayItem, 'id' | 'harness' | 'time'>[] = [
    { kind: 'user', text: '请检查项目当前的构建情况。' },
    { kind: 'reasoning', runId: 'first-turn', text: '先核对入口文件和构建脚本。' },
    { kind: 'tool', runId: 'first-turn', toolName: 'read_file', input: 'src/main.rs', text: '已找到应用入口。', status: 'done',
      files: [{ path: 'src/main.rs', action: 'read' }] },
    { kind: 'tool', runId: 'first-turn', toolName: 'pwsh', input: 'cargo check', text: '检查通过。', status: 'done' },
    { kind: 'assistant', runId: 'first-turn', text: '应用入口和构建脚本已检查，当前构建通过。' },
    { kind: 'notice', text: '已保存上下文' },
    { kind: 'command', commandName: 'compact', text: '压缩已完成。', status: 'done' },
  ];
  await writeFile(path.join(directory, 'display.jsonl'), items.map((item, index) => JSON.stringify({ id: `item-${index}`, harness: 'deepseek', time: time + index, ...item })).join('\n') + '\n');
  const desktop = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data });
  try {
    const page = await desktop.firstWindow();
    await page.getByRole('button', { name: title, exact: true }).click();
    const group = page.locator('.activity-group');
    const summary = group.locator(':scope > summary');
    await expect(summary).toContainText('思考过程 · 读取文件 · 运行命令');
    await expect(summary).toContainText('3 个步骤');
    await expect(page.locator('.activity-steps')).toHaveCount(0);
    await expect(page.locator('.message.assistant')).toBeVisible();
    await expect(page.locator('.tool-message.command > summary')).toContainText('/compact');

    await summary.press('Enter');
    await expect(group).toHaveAttribute('open', '');
    await expect(group.locator('.activity-steps > details')).toHaveCount(3);
    const command = group.locator('.tool-message').filter({ hasText: 'pwsh' });
    await command.locator('summary').click();
    await expect(command.getByText('cargo check')).toBeVisible();
    await expect(command.getByText('检查通过。')).toBeVisible();

    const input = page.getByRole('textbox', { name: '任务输入' });
    const composer = page.locator('.composer-light');
    const reflection = () => composer.evaluate(element => getComputedStyle(element, '::before').opacity);
    const color = await page.locator('.composer').evaluate(element => getComputedStyle(element).borderColor);
    await input.fill('继续检查发布配置');
    await expect.poll(reflection).toBe('1');
    await expect(page.locator('.composer')).toHaveCSS('border-color', color);
    const pink = await composer.evaluate(element => getComputedStyle(element, '::before').boxShadow);
    await page.screenshot({ path: '.local/screenshots/composer-activity-light.png' });
    await summary.click();
    await expect(group).not.toHaveAttribute('open', '');
    await expect(command.getByText('cargo check')).toBeHidden();
    await expect.poll(reflection).toBe('0');
    await summary.click();
    await expect(command.getByText('cargo check')).toBeVisible();

    const settings = page.getByRole('dialog', { name: '设置与连接' });
    await page.getByRole('button', { name: '设置与连接' }).click();
    await settings.getByRole('button', { name: '外观', exact: true }).click();
    await settings.getByRole('button', { name: /^月之暗面/ }).click();
    await settings.getByRole('button', { name: '蓝色', exact: true }).click();
    await settings.getByRole('button', { name: '保存设置', exact: true }).click();
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
    await expect(page.locator('html')).toHaveAttribute('data-accent', 'blue');
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await summary.click();
    await expect(group).not.toHaveAttribute('open', '');
    await input.click();
    await expect.poll(reflection).toBe('1');
    const after = await composer.evaluate(element => {
      const style = getComputedStyle(element, '::before');
      return { shadow: style.boxShadow, transition: style.transitionDuration };
    });
    expect(after.shadow).not.toBe(pink);
    expect(after.transition).toBe('0s');
    await page.screenshot({ path: '.local/screenshots/composer-activity-dark.png' });
  } finally { await desktop.close(); }
});
