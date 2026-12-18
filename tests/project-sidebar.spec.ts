import {test,expect} from '@playwright/test';
import {execFile} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {createServer} from 'node:http';
import {promisify} from 'node:util';
import {mkdir,writeFile} from 'node:fs/promises';
import path from 'node:path';
import {pathToFileURL} from 'node:url';
import {atomicJson,Store} from './reference/store';
import {launchTauri} from './tauri-launch';

const execute = promisify(execFile);
async function sidebarWindow(pid: number, clickFixture=false) {
  const { stdout } = await execute('powershell.exe', [
    '-NoProfile', '-NonInteractive', '-File', path.resolve('tests/sidebar-window.ps1'), String(pid), ...(clickFixture?['-ClickFixture']:[]),
  ], { windowsHide: true, timeout: 5000 });
  return JSON.parse(stdout) as { visible: boolean; onTop: boolean; x: number; y: number; width: number; height: number } | null;
}
test('project sidebar browses real files and staged and unstaged Git changes',async()=>{
 const base=path.resolve('.local',`sidebar-e2e-${Date.now()}`),workspace=path.join(base,'example-project'),data=path.join(base,'app');
 await mkdir(path.join(workspace,'src'),{recursive:true});
 const run=promisify(execFile),git=(...args:string[])=>run('git',['-C',workspace,...args],{windowsHide:true});
 await git('init','--initial-branch=main');await git('config','user.name','Local Test');await git('config','user.email','test@example.invalid');
 await writeFile(path.join(workspace,'package.json'),'{"name":"example-project","version":"1.0.0"}\n');
 const file=path.join(workspace,'src/index.ts');await writeFile(file,'export const message = "first version";\n');
 await git('add','.');await git('commit','-m','initial');
 await writeFile(file,'export const message = "staged version";\n');await git('add','src/index.ts');
 await writeFile(file,'export const message = "current version";\n');
 await writeFile(path.join(workspace,'src/new file.ts'),'export const added = true;\n');
 await writeFile(path.join(workspace,'preview.png'),Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNgYAAAAAMAASsJTYQAAAAASUVORK5CYII=','base64'));
 await atomicJson(path.join(data,'settings.json'),{defaultWorkspace:workspace});
 const desktop=await launchTauri({...process.env,ENTROTECT_DATA_DIR:data});
 try{
  const page=await desktop.firstWindow();
  const input=page.getByRole('textbox',{name:'任务输入'});
  await input.fill('已有草稿');
  await page.getByRole('button',{name:'梳理项目',exact:true}).click();
  await expect(input).toHaveValue(/^已有草稿\n\n请梳理/);
  await expect(input).toBeFocused();
  await page.getByRole('button',{name:'查看工作区改动',exact:true}).click();
  await expect(page.getByRole('tab',{name:/改动/})).toHaveAttribute('aria-selected','true');
  await page.getByRole('tab',{name:'文件',exact:true}).click();
  await page.getByRole('button',{name:'收起项目侧栏',exact:true}).click();
  await page.getByRole('button',{name:'展开项目侧栏',exact:true}).click();
  const panel=page.getByRole('complementary',{name:'项目侧栏'});
  await expect(panel.getByText('工作现场',{exact:true})).toHaveCount(0);
  await panel.getByRole('button',{name:'src',exact:true}).click();
  await expect(panel.getByTitle('src/index.ts',{exact:true})).toBeVisible();
  await panel.screenshot({path:'.local/screenshots/project-sidebar-panel.png'});
  await page.screenshot({path:'.local/screenshots/project-sidebar.png'});
  await panel.getByTitle('src/index.ts',{exact:true}).click();
  const preview=panel.getByRole('region',{name:'文件预览',exact:true});
  await expect(preview.locator('.source-lines')).toContainText('current version');
  const files=panel.getByRole('tabpanel',{name:'项目文件'});
  await expect(files.getByTitle('src/index.ts',{exact:true})).toBeVisible();
  // Exercise the stacked layout retained for smaller screens.
  await page.setViewportSize({width:1120,height:850});
  const divider = panel.getByRole('separator', { name: '调整预览高度' });
  await divider.dblclick();
  await expect(divider).toHaveAttribute('aria-valuenow', '42');
  const height = async () => (await preview.boundingBox())!.height;
  const originalHeight = await height();
  await divider.press('ArrowUp');
  await expect.poll(height).toBeGreaterThan(originalHeight);
  const split = (await divider.boundingBox())!;
  await page.mouse.move(split.x + 40, split.y + split.height / 2);
  await page.mouse.down();
  await page.mouse.move(split.x + 40, split.y + 90, { steps: 5 });
  await page.mouse.up();
  await expect.poll(height).toBeLessThan(originalHeight);
  await divider.dblclick();
  await expect(divider).toHaveAttribute('aria-valuenow', '42');
  await preview.getByTitle('隐藏列表').click();
  await expect(files).toBeHidden();
  await expect.poll(height).toBeGreaterThan(originalHeight);
  await preview.getByTitle('显示列表').click();
  await expect(files.getByTitle('src/index.ts',{exact:true})).toBeVisible();
  await preview.getByTitle('查看文件改动').click();
  const savedDiff = panel.getByRole('region', { name: '更改预览' });
  const changes = panel.getByRole('tabpanel', { name: 'Git 改动' });
  await expect(savedDiff.locator('.diff-add')).toHaveCount(2);
  const staged = savedDiff.locator('.diff-block').first();
  await expect(staged.locator('.diff-plus')).toHaveText('+1');
  await expect(staged.locator('.diff-minus')).toHaveText('−1');
  const metadata = staged.locator('.diff-meta').first();
  await expect(metadata).toBeHidden();
  await staged.getByTitle('Git 差异文件头').click();
  await expect(metadata).toBeVisible();
  await staged.getByTitle('Git 差异文件头').click();
  await expect(metadata).toBeHidden();
  await writeFile(file, 'export const message = "external version";\n');
  await panel.getByTitle('刷新项目', { exact: true }).click();
  await expect(savedDiff.locator('.diff-add').last()).toContainText('external version');
  await panel.getByRole('tab', { name: '文件', exact: true }).click();
  await expect(preview.locator('.source-lines')).toContainText('external version');
  await writeFile(file, 'export const message = "current version";\n');
  await panel.getByTitle('刷新项目', { exact: true }).click();
  await expect(preview.locator('.source-lines')).toContainText('current version');
  await panel.getByRole('tab', { name: '改动', exact: true }).click();
  await expect(savedDiff.locator('.diff-add').last()).toContainText('current version');
  await changes.getByRole('checkbox', { name: '只看待审阅' }).check();
  await panel.getByRole('button', { name: '已审阅并看下一个' }).click();
  await expect(changes.locator('.review-progress')).toContainText('已审阅 1 / 3');
  await expect(changes.getByTitle('src/index.ts', { exact: true })).toHaveCount(0);
  await expect(savedDiff.locator('header strong')).not.toHaveText('index.ts');
  await changes.getByRole('checkbox', { name: '只看待审阅' }).uncheck();
  await changes.getByTitle('src/index.ts', { exact: true }).click();
  await panel.getByRole('button', { name: '标记为未审阅' }).click();
  await expect(changes.locator('.review-progress')).toContainText('已审阅 0 / 3');
  await savedDiff.getByTitle('查看源文件').click();
  await expect(preview).toBeVisible();
  const query = panel.getByRole('textbox', { name: '搜索文件' });
  await query.fill('index.ts');
  await expect(files.locator('.file-results button')).toHaveCount(1);
  await query.press('Escape');
  await expect(query).toHaveValue('');
  await expect(files.getByTitle('src/index.ts', { exact: true })).toBeVisible();
  await panel.getByTitle('折叠所有文件夹').click();
  await expect(files.getByTitle('src/index.ts', { exact: true })).toHaveCount(0);
  await files.getByRole('button', { name: 'src', exact: true }).click();
  await page.screenshot({path:'.local/screenshots/sidebar-file-content.png'});
  await preview.getByTitle('展开文件预览',{exact:true}).click();
  const expanded=page.getByRole('dialog',{name:'文件预览',exact:true});await expect(expanded.locator('.source-lines')).toContainText('current version');
  await page.keyboard.press('Escape');await expect(expanded).toBeHidden();await expect(preview).toBeVisible();
  await panel.getByTitle('返回文件列表',{exact:true}).click();await expect(preview).toBeHidden();
  await files.getByTitle('preview.png',{exact:true}).click();
  const image=preview.getByRole('img',{name:'preview.png'});
  await expect.poll(()=>image.evaluate(element=>(element as HTMLImageElement).naturalWidth)).toBe(1);
  await panel.getByRole('tab',{name:/改动/}).click();
  await expect(changes.getByTitle('src/new file.ts',{exact:true})).toBeVisible();
  await panel.screenshot({path:'.local/screenshots/project-changes-panel.png'});
  await changes.getByTitle('src/index.ts',{exact:true}).click();
  const diff=panel.getByRole('region',{name:'更改预览',exact:true});
  await expect(diff.getByRole('heading',{name:'已暂存的改动'})).toBeVisible();
  await expect(diff.getByRole('heading',{name:'未暂存的改动'})).toBeVisible();
  await expect(diff.locator('.diff-add')).toContainText(['+export const message = "staged version";','+export const message = "current version";']);
  await page.screenshot({path:'.local/screenshots/project-diff.png'});
  await diff.getByTitle('展开文件预览',{exact:true}).click();
  await expect(page.getByRole('dialog',{name:'更改预览',exact:true})).toBeVisible();
  await page.getByRole('dialog',{name:'更改预览',exact:true}).getByRole('button',{name:'带入对话'}).click();
  await expect(input).toHaveValue(/^已有草稿[\s\S]*请审阅「src\/index.ts」的 Git 改动。$/);
  await expect(input).toBeFocused();
  await diff.getByTitle('关闭文件预览',{exact:true}).click();
  await changes.getByTitle('src/new file.ts',{exact:true}).click();
  await expect(diff.locator('.diff-add')).toContainText('+export const added = true;');
  await page.keyboard.press('Escape');
  await writeFile(path.join(workspace,'extra.txt'),'new external file\n');await panel.getByTitle('刷新项目',{exact:true}).click();
  await expect(changes.getByTitle('extra.txt',{exact:true})).toBeVisible();
  await page.setViewportSize({width:1000,height:700});
  const route=await page.locator('.composer-route').boundingBox();
  const actions=await page.locator('.composer-actions').boundingBox();
  expect(route!.y + route!.height).toBeLessThanOrEqual(actions!.y);
 }finally{await desktop.close();}
});

test('conversation links open files at their cited lines and browse websites in the project sidebar', async () => {
  const base = path.resolve('.local', `sidebar-links-${Date.now()}`);
  const workspace = path.join(base, 'preview project'), data = path.join(base, 'app');
  const file = path.join(workspace, 'src', 'example file.ts');
  await mkdir(path.dirname(file), { recursive: true });
  await writeFile(file, Array.from({ length: 200 }, (_, index) => `// Line ${index + 1}`).join('\n'));
  const outside = path.join(base, 'outside.txt');
  await writeFile(outside, 'outside project contents');

  const scripts: string[] = [];
  const server = createServer((req, res) => {
    if (req.url?.startsWith('/signal?')) {
      scripts.push(req.url);
      res.writeHead(204).end();
      return;
    }
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'X-Frame-Options': 'DENY', 'Cache-Control': 'no-store' });
    res.end(`<!DOCTYPE html><title>Preview fixture</title><a id="next" style="display:block;padding:24px" href="/second" target="_blank">Second</a>
      <script>fetch('/signal?path='+location.pathname+'&bridge='+Boolean(window.__TAURI_INTERNALS__ || window.ipc))</script>`);
  });
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('Test server has no port');
  const origin = `http://127.0.0.1:${address.port}`;
  const id = randomUUID(), now = Date.now(), store = new Store(data);
  await store.save({ id, title: '预览链接', workspace, harness: 'deepseek', createdAt: now, updatedAt: now, revision: 0, state: 'idle', bindings: {} });
  const absolute = encodeURI(file.replaceAll('\\', '/'));
  await store.replaceItems(id, [{ id: 'references', kind: 'assistant', harness: 'deepseek', time: now, text: [
    `[绝对路径](/${absolute}:123:2)`,
    '[相对路径](src/example%20file.ts#L8-L10)',
    `[本地文件 URI](${pathToFileURL(file).href}#L198)`,
    '`src/example file.ts:44`',
    `[项目外文件](${pathToFileURL(outside).href})`,
    `[打开开发页面](${origin}/first)`,
    ['```ts', 'const answer = 42;', '```'].join('\n'),
  ].join('\n\n') }]);
  await atomicJson(path.join(data, 'settings.json'), { defaultWorkspace: workspace });
  let desktop: Awaited<ReturnType<typeof launchTauri>> | undefined;
  try {
    desktop = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data });
    const page = await desktop.firstWindow();
    await page.getByRole('region', { name: 'preview project', exact: true }).getByRole('button', { name: '预览链接', exact: true }).click();
    const code = page.locator('.chat-code');
    await expect(code.locator('.chat-code-bar span')).toHaveText('ts');
    await page.evaluate(() => Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async (text: string) => { document.body.dataset.copied = text; } },
    }));
    await code.getByRole('button', { name: '复制代码' }).click();
    await expect(code.getByRole('button', { name: '已复制' })).toBeVisible();
    expect(await page.locator('body').getAttribute('data-copied')).toBe('const answer = 42;\n');
    const panel = page.getByRole('complementary', { name: '项目侧栏' });
    const preview = panel.getByRole('region', { name: '文件预览' });
    await page.getByRole('link', { name: '绝对路径' }).click();
    await expect(preview.locator('.source-selection')).toHaveText('// Line 123');
    await preview.locator('.source-code').evaluate(code => {
      const range = document.createRange();
      range.setStartBefore(code.querySelector('[data-line="2"]')!);
      range.setEndAfter(code.querySelector('[data-line="3"]')!);
      window.getSelection()!.removeAllRanges();
      window.getSelection()!.addRange(range);
      code.dispatchEvent(new PointerEvent('pointerup', { bubbles: true }));
    });
    await preview.getByRole('button', {name:'引用第 2–3 行'}).click();
    await expect(page.getByRole('textbox', {name:'任务输入'})).toHaveValue('关于「src/example file.ts#L2-L3」，');
    await page.getByRole('textbox', {name:'任务输入'}).clear();
    await expect.poll(() => preview.locator('.file-viewer-content').evaluate(element => element.scrollTop)).toBeGreaterThan(1000);
    await page.getByRole('link', { name: '相对路径' }).click();
    await expect(preview.locator('.source-selection')).toHaveText('// Line 8 // Line 9 // Line 10');
    await preview.getByRole('button', {name:'带入对话'}).click();
    await expect(page.getByRole('textbox', {name:'任务输入'})).toHaveValue('关于「src/example file.ts#L8-L10」，');
    await page.getByRole('link', { name: '本地文件 URI' }).click();
    await expect(preview.locator('.source-selection')).toHaveText('// Line 198');
    await page.getByRole('link', { name: 'src/example file.ts:44' }).click();
    await expect(preview.locator('.source-selection')).toHaveText('// Line 44');
    await page.getByRole('link', { name: '项目外文件' }).click();
    await expect(panel.getByRole('alert')).toContainText('只能预览当前项目内的文件');
    await expect(panel.getByText('outside project contents')).toHaveCount(0);

    await page.getByRole('link', { name: '打开开发页面' }).click();
    const web = panel.getByRole('tabpanel', { name: '网页预览' });
    const input = web.getByRole('textbox', { name: '网址' });
    const surface = web.locator('.web-preview-surface');
    const native = () => sidebarWindow(desktop!.pid);
    await expect(input).toHaveValue(`${origin}/first`);
    await expect.poll(() => scripts.includes('/signal?path=/first&bridge=false'), { timeout: 15_000 }).toBe(true);
    await expect(surface).not.toHaveAttribute('aria-busy', 'true');
    const expected = await surface.evaluate(slot => {
      const rect = slot.getBoundingClientRect();
      const x = Math.round(rect.left * devicePixelRatio), y = Math.round(rect.top * devicePixelRatio);
      return { x, y, width: Math.round(rect.right * devicePixelRatio) - x, height: Math.round(rect.bottom * devicePixelRatio) - y };
    });
    await expect.poll(native, { timeout: 10_000 }).toEqual({ ...expected, visible: true, onTop: true });

    await web.getByTitle('批注网页元素').click();
    await expect.poll(async()=>{await sidebarWindow(desktop!.pid,true);return page.getByRole('textbox',{name:'批注意见'}).isVisible();},{timeout:10000}).toBe(true);
    const editor=page.getByRole('dialog',{name:'批注',exact:true});
    await expect(editor.locator('pre')).toHaveText('Second');
    await editor.getByRole('textbox').fill('Review the link label');
    await editor.getByRole('button',{name:'保存到草稿'}).click();
    await expect(page.locator('.note-chips')).toContainText('/first');
    await expect(input).toHaveValue(`${origin}/first`);
    await input.fill(`127.0.0.1:${address.port}/second`);
    await input.press('Enter');
    await expect.poll(() => scripts.includes('/signal?path=/second&bridge=false')).toBe(true);
    const back = web.getByRole('button', { name: '后退' });
    const forward = web.getByRole('button', { name: '前进' });
    await back.click();
    await expect(input).toHaveValue(`${origin}/first`);
    await forward.click();
    await expect(input).toHaveValue(`${origin}/second`);
    const loaded = scripts.length;
    await web.getByRole('button', { name: '重新加载网页' }).click();
    await expect.poll(() => scripts.length).toBeGreaterThan(loaded);

    const handle = page.getByRole('separator', { name: '调整右侧栏宽度' });
    const box = (await handle.boundingBox())!;
    const x = box.x + box.width / 2, y = box.y + 180;
    await page.mouse.move(x, y);
    await page.mouse.down();
    await expect.poll(async () => (await native())?.visible).toBe(false);
    await page.mouse.move(x - 32, y, { steps: 4 });
    await page.mouse.up();
    await expect.poll(async () => (await native())?.width ?? 0).toBeGreaterThan(expected.width);

    await panel.getByRole('tab', { name: '文件' }).click();
    await expect(web).toBeHidden();
    await expect.poll(async () => (await native())?.visible).toBe(false);
    await panel.getByRole('tab', { name: '网页' }).click();
    await expect(input).toHaveValue(`${origin}/second`);
    await page.getByRole('button', { name: '设置与连接' }).click();
    await expect.poll(async () => (await native())?.visible).toBe(false);
    await page.getByRole('button', { name: '工作区', exact: true }).click();
    await expect.poll(async () => (await native())?.visible).toBe(true);
    await page.getByRole('button', { name: '收起项目侧栏' }).click();
    await expect.poll(async () => (await native())?.visible).toBe(false);
    await page.getByRole('button', { name: '展开项目侧栏' }).click();
    await expect(input).toHaveValue(`${origin}/second`);
    await expect.poll(async () => (await native())?.visible).toBe(true);
    await page.reload();
    await expect.poll(native).toBeNull();
  } finally {
    await desktop?.close();
    await new Promise<void>(resolve => server.close(() => resolve()));
  }
});

test('reader opens conversation and tool files in reusable tabs beside the project tree', async () => {
  const root = path.resolve('.local', 'reader-' + randomUUID());
  const workspace = path.join(root, 'sample'), data = path.join(root, 'profile');
  await mkdir(path.join(workspace, 'src'), { recursive: true });
  const css = Array.from({length: 180}, (_, i) =>
    '.row-' + i + ' { display: grid; gap: 12px; background: var(--surface); }');
  css[0] = '<img src=x onerror="alert(1)">';
  await writeFile(path.join(workspace, 'src/project.css'), css.join('\n'));
  await writeFile(path.join(workspace, 'src/layout.rs'), 'pub fn render() {}\n');
  const id = randomUUID(), store = new Store(data), time = Date.now();
  await store.save({ id, title: '查看布局', workspace, harness: 'deepseek', createdAt: time, updatedAt: time, revision: 0, state: 'idle', bindings: {} });
  await store.replaceItems(id, [
    {id:'tool', kind:'tool', time, harness:'deepseek', toolName:'read_file', status:'done', text:'已读取', files:[{action:'read',path:'src/layout.rs'}]},
    {id:'reply', kind:'assistant', time, harness:'deepseek', text:'[project.css](src/project.css#L137-L138)'},
  ]);
  await atomicJson(path.join(data, 'settings.json'), {defaultWorkspace:workspace, startup:{followLast:false,additional:[]}});
  const app = await launchTauri({...process.env, ENTROTECT_DATA_DIR:data});
  try {
    const page = await app.firstWindow();
    await page.emulateMedia({reducedMotion:'reduce'});
    await page.setViewportSize({width:1720,height:940});
    await page.getByRole('button',{name:'查看布局',exact:true}).click();
    const link = page.getByRole('link',{name:'project.css'});
    await link.click();
    const panel = page.getByRole('complementary',{name:'项目侧栏'});
    const tabs = panel.getByRole('tablist',{name:'已打开的文件'});
    const viewer = panel.getByRole('region',{name:'文件预览'});
    const content = viewer.locator('.file-viewer-content');
    const tree = panel.getByRole('tabpanel',{name:'项目文件'});
    await expect(viewer.locator('.source-selection')).toContainText('.row-136');
    await expect(viewer.locator('.tok-selector').first()).toHaveText('.row-1');
    await expect(viewer.locator('.source-code img')).toHaveCount(0);
    await expect(tree.getByTitle('src/project.css')).toBeVisible();
    await expect.poll(async()=> (await tree.boundingBox())!.x - (await viewer.boundingBox())!.x).toBeGreaterThan(400);
    await expect.poll(()=>content.evaluate(el=>el.scrollTop)).toBeGreaterThan(1000);
    await content.evaluate(el=>el.scrollTop=0);
    await link.click();
    await expect.poll(()=>content.evaluate(el=>el.scrollTop)).toBeGreaterThan(1000);
    await expect(tabs.getByRole('tab')).toHaveCount(1);
    await content.evaluate(el=>el.scrollTop=522);
    const top = await content.evaluate(el=>el.scrollTop);
    expect(Math.abs(top-522)).toBeLessThan(1);
    await page.locator('button.activity-file',{hasText:'layout.rs'}).click();
    await expect(tabs.getByRole('tab')).toHaveCount(2);
    await expect(viewer.locator('.source-code')).toContainText('fn render');
    await tabs.getByRole('tab',{name:'project.css'}).click();
    await expect.poll(()=>content.evaluate(el=>Math.abs(el.scrollTop-522))).toBeLessThan(1);
    await content.locator('.source-code').evaluate(code=>{
      const range=document.createRange();
      range.setStartBefore(code.querySelector('[data-line="26"]')!);
      range.setEndAfter(code.querySelector('[data-line="27"]')!);
      window.getSelection()!.removeAllRanges();
      window.getSelection()!.addRange(range);
      code.dispatchEvent(new PointerEvent('pointerup',{bubbles:true}));
    });
    await expect(viewer.getByRole('button',{name:'引用第 26–27 行'})).toBeVisible();
    await page.screenshot({path:'.local/screenshots/sidebar-reader.png'});
    await tabs.getByTitle('关闭 project.css').click();
    await expect(viewer.locator('.source-code')).toContainText('fn render');
    await panel.getByTitle('打开其他文件').click();
    await expect(panel.getByRole('textbox',{name:'搜索文件'})).toBeFocused();
    await tabs.getByTitle('关闭 layout.rs').click();
    await expect(viewer).toBeHidden();
    await expect(tabs).toHaveCount(0);
  } finally { await app.close(); }
});
