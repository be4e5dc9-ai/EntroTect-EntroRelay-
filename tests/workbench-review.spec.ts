import { test, expect, chromium } from '@playwright/test';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { randomUUID } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { atomicJson, Store } from './reference/store';
import { launchTauri } from './tauri-launch';
import { modelFixture } from './fixture-server';

test('web comments exclude form fields and refuse a changed element', async () => {
  const scripts=await Promise.all(['annotation','annotation_element','annotation_reveal']
    .map(file=>readFile(path.resolve('src-tauri/src',file+'.js'),'utf8')));
  const [pick,describe,reveal]=scripts;
  const browser=await chromium.launch({channel:'msedge'});
  try {
    const page=await browser.newPage();
    await page.setContent('<div id="section" style="padding:30px">Visible label<input value="private"><textarea>draft value</textarea><i hidden>hidden text</i></div>');
    await page.evaluate(pick+'('+describe+')');
    await page.locator('textarea').click();
    const picked=()=>page.evaluate(()=> (window as any).__entrotectPick.read());
    expect(await picked()).toEqual({active:true});
    await page.locator('#section').click({position:{x:5,y:5}});
    const anchor=(await picked()).result;
    expect(anchor.quote).toBe('Visible label');
    expect(anchor.selector).toBe('#section');
    const locate=()=>page.evaluate('('+reveal+')('+describe+','+JSON.stringify(anchor)+',location.href)');
    expect(await locate()).toBe(true);
    await page.locator('#section').evaluate(el=>{el.firstChild!.textContent='Replaced label';});
    expect(await locate()).toBe(false);
    await page.evaluate(pick+'('+describe+')');
    await page.keyboard.press('Escape');
    expect(await picked()).toEqual({active:false});
  } finally {await browser.close();}
});

test('file and diff notes survive restart and arrive in one model request', async () => {
  const base = path.resolve('.local', 'review-' + randomUUID());
  const workspace = path.join(base,'review-project'), data = path.join(base,'app');
  await mkdir(workspace,{recursive:true});
  const git = (...args:string[]) => promisify(execFile)('git',['-C',workspace,...args],{windowsHide:true});
  const file=path.join(workspace,'example.ts');
  await git('init');await writeFile(file,'export const price = 12;\n');
  await git('add','.');await git('-c','user.name=Test','-c','user.email=test@example.invalid','commit','-m','setup');
  await writeFile(file,'export const price = 24;\n');
  const fixture=await modelFixture();
  const store=new Store(data), id=randomUUID(), now=Date.now();
  await store.save({id,workspace,title:'价格调整',harness:'deepseek',state:'idle',bindings:{},revision:0,createdAt:now,updatedAt:now});
  await atomicJson(path.join(data,'settings.json'),{defaultWorkspace:workspace,deepseek:{provider:'deepseek-official',authMode:'api',baseUrl:fixture.origin}});
  const env={...process.env,ENTROTECT_DATA_DIR:data};
  let app=await launchTauri(env);
  try {
    let page=await app.firstWindow();
    const chat=()=>page.getByRole('button',{name:'价格调整',exact:true}).first();
    await chat().click();
    const panel=()=>page.getByRole('complementary',{name:'项目侧栏'});
    if(!await panel().isVisible())await page.getByRole('button',{name:'展开项目侧栏'}).click();
    const search=panel().locator('.file-query');
    await search.fill('example.ts');
    await panel().locator('.file-results button').click();
    const viewer=panel().getByRole('region',{name:'文件预览'});
    await viewer.getByRole('button',{name:'批注',exact:true}).click();
    const note=()=>page.getByRole('textbox',{name:'批注意见'});
    await note().fill('请解释这个价格');await note().press('Control+Enter');
    await panel().getByRole('tab',{name:/改动/}).click();
    await panel().locator('.change-row').click();
    await panel().locator('.diff-add button').click();
    await panel().getByRole('button',{name:'问这段改动'}).click();
    await note().fill('改为配置项');await note().press('Control+Enter');
    const input=()=>page.getByRole('textbox',{name:'任务输入'});
    await input().fill('一起审阅');
    await page.screenshot({path:'.local/screenshots/sidebar-review.png'});
    await panel().getByRole('button',{name:/已审阅并看下一个/}).click();
    await expect(panel().locator('.review-progress')).toContainText('已审阅 1 / 1');
    await writeFile(file,'// added\nexport const price = 24;\n');
    await panel().getByTitle('刷新项目').click();
    await expect(panel().locator('.review-progress')).toContainText('已审阅 0 / 1');
    await page.getByTitle('定位批注').first().click();
    await expect(panel().locator('.source-selection')).toHaveText('export const price = 24;');
    await expect(panel().locator('.file-viewer-path small')).toHaveText('第 2 行');
    await chat().click({button:'right'});
    await page.getByRole('dialog').getByRole('button',{name:'置顶'}).click();
    await expect(page.locator('.pinned-list')).toContainText('价格调整');
    await chat().click({button:'right'});await page.getByRole('button',{name:'归档对话'}).click();
    await expect(chat()).toHaveCount(0);
    await app.close();app=await launchTauri(env);page=await app.firstWindow();
    await expect(input()).toBeVisible();await input().focus();await page.keyboard.press('Control+k');const jump=page.getByRole('dialog',{name:'快速跳转'});
    await jump.getByRole('textbox').fill('价格调整');await expect(jump).toContainText('已归档');
    await jump.getByRole('textbox').press('Enter');
    await expect(input()).toHaveValue('一起审阅');await expect(page.locator('.note-chips>div')).toHaveCount(2);
    await page.getByRole('button',{name:'已归档',exact:true}).click();
    await chat().click({button:'right'});await page.getByRole('button',{name:'恢复对话'}).click();
    await expect(page.getByText('没有已归档对话')).toBeVisible();
    await page.locator('.note-chips').getByTitle('请解释这个价格',{exact:true}).click();await note().fill('说明定价原因');await note().press('Control+Enter');
    await page.evaluate(async()=>{const api=window.entrotect!;await api.saveSettings((await api.bootstrap()).settings,{deepseek:'local-test-key'});});
    const pending=await page.evaluate(async(id)=>(await window.entrotect!.bootstrap()).workbench!.drafts[id].submission,id);
    await input().press('Enter');
    const turns=()=>fixture.requests.filter(({body})=>Array.isArray(body.messages) && body.messages.some(
      (m:{role:string;content:unknown})=>m.role==='user' && JSON.stringify(m.content).includes('说明定价原因')));
    await expect.poll(()=>turns().length).toBe(1);
    const request=JSON.stringify(turns()[0].body.messages);
    for(const marker of ['一起审阅','说明定价原因','改为配置项','unstaged','example.ts#L2'])expect(request).toContain(marker);
    await expect(page.locator('.note-chips>div')).toHaveCount(0);
    await expect(page.getByRole('status',{name:'运行状态'})).toHaveText('就绪');
    await app.close();app=await launchTauri(env);page=await app.firstWindow();
    await page.evaluate(async({id,pending})=>window.entrotect!.send(id,'一起审阅',pending),{id,pending});
    expect(turns()).toHaveLength(1);
  } finally {await app.close();await fixture.close();}
});
