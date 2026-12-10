import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { createServer } from 'node:net';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { setTimeout as delay } from 'node:timers/promises';
import path from 'node:path';
import { chromium, expect } from '@playwright/test';

const exe = path.resolve('release/rust-preview/EntroTect-Rust.exe');
async function launch(source, privateDir) {
  const socket = createServer();
  socket.listen(0, '127.0.0.1');
  await once(socket, 'listening');
  const {port} = socket.address();
  await new Promise(resolve => socket.close(resolve));
  const child = spawn(exe, [], {stdio:'ignore', env:{...process.env, ENTROTECT_DATA_DIR:source,
    ENTROTECT_RUST_PROFILE:privateDir, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:'--remote-debugging-port='+port}});
  const exited = once(child, 'exit');
  let browser;
  try {
    const url = 'http://127.0.0.1:'+port;
    for (let n=0; n<150; n++){
      if (child.exitCode !== null) throw Error('Desktop exited with code '+child.exitCode);
      try { if ((await fetch(url+'/json/version')).ok) break; } catch {}
      await delay(100);
    }
    browser = await chromium.connectOverCDP(url);
    const context=browser.contexts()[0], page=context.pages()[0] ?? await context.waitForEvent('page');
    await page.waitForSelector('main.shell',{timeout:15000});
    return {page, async close(){
      try {
        execFileSync('powershell.exe',['-NoProfile','-NonInteractive','-Command',
          `if (-not [Diagnostics.Process]::GetProcessById(${child.pid}).CloseMainWindow()) {exit 1}`],{windowsHide:true});
        await expect.poll(()=>child.exitCode,{timeout:10000}).toBe(0);
        await exited;
      } finally { if(child.exitCode===null) child.kill(); await browser.close().catch(()=>{}); }
    }};
  } catch(error) { child.kill(); await browser?.close().catch(()=>{}); throw error; }
}

test('Rust WebView reads legacy chats and keeps rapid edits and line-range notes through restart',async()=>{
  await mkdir('.local',{recursive:true});
  const base=await mkdtemp(path.resolve('.local/rust-workbench-')), source=path.join(base,'original'), privateDir=path.join(base,'preview');
  const workspace=path.join(base,'sample'),id='00000000-0000-4000-8000-000000000001';
  const folder=path.join(source,'conversations',id);
  await Promise.all([mkdir(workspace,{recursive:true}),mkdir(folder,{recursive:true})]);
  const board={pins:[id],drafts:{[id]:{text:'先前的草稿',submission:'prior',notes:[]}},future:{version:3}};
  const files=new Map([
    [path.join(workspace,'示例.rs'),'first\nsecond\nthird'],
    [path.join(source,'projects.json'),JSON.stringify([{workspace,origin:'codex'}])],
    [path.join(source,'conversations.json'),JSON.stringify([{workspace,id,title:'Rust 验证',updatedAt:1}])],
    [path.join(folder,'display.jsonl'),[{id:'m',text:'part'},{id:'m',text:'最终消息'}].map(x=>JSON.stringify({...x,kind:'assistant'})).join('\n')],
    [path.join(source,'settings.json'),JSON.stringify({language:'zh-CN',theme:'dark'})],
    [path.join(source,'workbench.json'),JSON.stringify(board)],
  ]);
  await Promise.all([...files].map(([file,text])=>writeFile(file,text)));
  const app=await launch(source,privateDir);
  try {
    const {page}=app;
    await page.getByRole('button',{name:'Rust 验证'}).click();
    await expect(page.locator('article')).toHaveCount(1);
    await expect(page.locator('article')).toContainText('最终消息');
    await expect(page.getByRole('textbox',{name:'草稿'})).toHaveValue('先前的草稿');
    await expect(page.locator('html')).toHaveAttribute('data-theme','dark');
    await page.getByRole('button',{name:'示例.rs'}).click();
    await page.locator('[data-line="1"]').click();
    await page.locator('[data-line="2"]').click({modifiers:['Shift']});
    await page.getByPlaceholder('写下批注').fill('请看这两行');
    await page.getByRole('button',{name:'加入草稿'}).click();
    await page.getByRole('textbox',{name:'草稿'}).fill('最终的草稿');
    await page.screenshot({path:path.join(base,'workbench.png')});
  } finally {await app.close();}
  const next=JSON.parse(await readFile(path.join(privateDir,'workbench.json'),'utf8'));
  assert.deepEqual(next.future,board.future);
  assert.equal(next.drafts[id].text,'最终的草稿');
  assert.deepEqual(next.drafts[id].notes.map(n=>[n.path,n.line,n.end,n.quote,n.comment]),
    [['示例.rs',1,2,'first\nsecond','请看这两行']]);
  for(const [file,text] of files)assert.equal(await readFile(file,'utf8'),text);
  const settings=path.join(source,'settings.json');
  files.set(settings,JSON.stringify({language:'en',theme:'light'}));
  await writeFile(settings,files.get(settings));
  const restarted=await launch(source,privateDir);
  try{
    await restarted.page.getByRole('button',{name:'Rust 验证'}).click();
    await expect(restarted.page.locator('html')).toHaveAttribute('data-theme','light');
    await expect(restarted.page.getByRole('textbox',{name:'Draft'})).toHaveValue('最终的草稿');
    await expect(restarted.page.locator('.note')).toContainText('请看这两行');
  }finally{await restarted.close();}
  for(const [file,text] of files)assert.equal(await readFile(file,'utf8'),text);
});
