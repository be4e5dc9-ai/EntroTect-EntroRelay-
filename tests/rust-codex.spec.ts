import {test,expect} from '@playwright/test';
import {execFile} from 'node:child_process';
import {promisify} from 'node:util';
import {mkdir,mkdtemp,readFile,readdir} from 'node:fs/promises';
import path from 'node:path';
import {launchTauri} from './tauri-launch';
import {modelFixture} from './fixture-server';
import {defaultAgentConnection} from './reference/settings';
import {atomicJson} from './reference/store';

async function codexChildren(parent:number){
  const script=`Get-CimInstance Win32_Process -Filter "ParentProcessId=${parent} AND Name='codex.exe'" | Select-Object -ExpandProperty ProcessId`;
  const {stdout}=await promisify(execFile)('powershell.exe',['-NoProfile','-NonInteractive','-Command',script],{windowsHide:true});
  return stdout.trim().split(/\s+/).filter(Boolean).map(Number);
}

test('Rust prewarms Codex, keeps the same resident across normal and interrupted turns and releases it on exit',async()=>{
  const fixture=await modelFixture();
  await mkdir('.local',{recursive:true});
  const data=await mkdtemp(path.resolve('.local/rust-codex-'));
  const workspace=path.join(data,'project');
  await mkdir(workspace);
  await atomicJson(path.join(data,'settings.json'),{defaultWorkspace:workspace,agents:{
    codex:{...defaultAgentConnection('codex'),home:path.join(data,'account'),authMode:'api',baseUrl:fixture.origin+'/v1',model:'gpt-5.4'}
  }});
  const env={...process.env,ENTROTECT_DATA_DIR:data};
  let app:Awaited<ReturnType<typeof launchTauri>>|undefined;
  let pid:number|undefined;
  try{
    app=await launchTauri(env);
    let page=await app.firstWindow();
    const id=await page.evaluate(async workspace=>{
      const api=window.entrotect!;
      const boot=await api.bootstrap();await api.saveSettings(boot.settings,{codex:'local-fixture-only'});
      const chat=await api.createConversation(workspace,'codex');
      await api.selectModel(chat.id,'gpt-5.4');
      await api.rememberRuntime({harness:'codex',conversationId:chat.id});
      return chat.id;
    },workspace);
    await app.close();
    app=await launchTauri(env);
    page=await app.firstWindow();
    const parent=app.pid;
    await expect.poll(()=>codexChildren(parent),{timeout:30000}).not.toEqual([]);
    const send=(text:string)=>page.evaluate(async({id,text})=>window.entrotect!.send(id,text),{id,text});
    const idle=()=>expect.poll(async()=>page.evaluate(async id=>(await window.entrotect!.loadConversation(id)).conversation.state,id),{timeout:30000}).toBe('idle');
    await send('RUST-CODEX-ONE');
    await idle();
    await expect.poll(async()=>(await codexChildren(parent)).length,{timeout:15000}).toBe(1);
    [pid]=await codexChildren(parent);
    const nativeId=await page.evaluate(async id=>(await window.entrotect!.loadConversation(id)).conversation.bindings.codex!.sessionId,id);
    expect(nativeId).toBeTruthy();
    fixture.hold(true);
    await send('RUST-CODEX-INTERRUPT');
    await expect.poll(()=>fixture.requests.some(r=>r.path.endsWith('/responses')&&JSON.stringify(r.body).includes('RUST-CODEX-INTERRUPT')),{timeout:30000}).toBe(true);
    await page.evaluate(async id=>window.entrotect!.stop(id),id);
    await idle();
    expect(await codexChildren(parent)).toContain(pid);
    fixture.hold(false);
    fixture.reply('RUST-CODEX-RESUMED');
    await send('RUST-CODEX-THREE');
    await idle();
    const stored=await page.evaluate(async id=>window.entrotect!.loadConversation(id),id);
    expect(stored.conversation.bindings.codex?.sessionId).toBe(nativeId);
    expect(stored.items.some(i=>i.kind==='assistant'&&i.text.includes('RUST-CODEX-RESUMED'))).toBeTruthy();
    expect(await codexChildren(parent)).toContain(pid);
    const events=(await readFile(path.join(data,'conversations',id,'native.jsonl'),'utf8')).trim().split('\n').map(row=>JSON.parse(row).frame);
    expect(events.some(frame=>frame?.method==='turn/completed'&&frame.params.turn.status==='interrupted')).toBeTruthy();
    await app.close();
    const gone = (pid:number) => expect.poll(() => {
      try { process.kill(pid, 0); return false; }
      catch { return true; }
    }).toBe(true);
    await gone(pid!);

    app=await launchTauri(env);
    await expect.poll(()=>codexChildren(app!.pid),{timeout:30000}).not.toEqual([]);
    const children=await codexChildren(app.pid);
    process.kill(app.pid);
    await Promise.all(children.map(gone));
  }finally{await app?.close();await fixture.close();}
});

test('Codex uses the model-advertised Ultra and Persistent efforts on the wire', async () => {
  const data = await mkdtemp(path.resolve('.local/codex-efforts-'));
  const workspace = path.join(data, 'project');
  await mkdir(workspace);
  const fixture = await modelFixture();
  const model = 'gpt-6.3-astra';
  let app: Awaited<ReturnType<typeof launchTauri>> | undefined;
  try {
    await atomicJson(path.join(data, 'settings.json'), {
      defaultWorkspace: workspace, startup: { followLast: false }, autoAppUpdate: false,
      agents: { codex: { ...defaultAgentConnection('codex'), home: path.join(data, 'home'),
        authMode: 'api', baseUrl: fixture.origin + '/v1', model } },
    });
    app = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data });
    const page = await app.firstWindow();
    const { id, levels } = await page.evaluate(async ({ workspace, model }) => {
      const api = window.entrotect!;
      await api.saveSettings((await api.bootstrap()).settings, { codex: 'local-fixture-only' });
      const chat = await api.createConversation(workspace, 'codex');
      await api.selectModel(chat.id, model);
      const catalog = await api.nativeModels({ workspace, harness: 'codex', modelId: model });
      return { id: chat.id, levels: catalog.reasoning.levels.map(item => item.id) };
    }, { workspace, model });
    expect(levels).toEqual(expect.arrayContaining(['ultra', 'persistent']));
    await expect(page.evaluate(id => window.entrotect!.selectReasoning(id, 'invented'), id)).rejects.toThrow();
    await page.reload();
    await page.locator('.conversation-row').first().click({ timeout: 8000 });
    const trigger = page.locator('.reasoning-trigger');
    await trigger.click({ timeout: 8000 });
    const picker = page.locator('.reasoning-popover');
    await expect(picker.getByRole('button', { name: 'Ultra', exact: true })).toBeVisible();
    await expect(picker.getByRole('button', { name: '持续', exact: true })).toBeVisible();
    expect(await picker.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    await page.keyboard.press('Escape');
    // Codex owns the UI aliases. Check both the native turn and the resolved API request.
    for (const [effort, resolved] of [['ultra', 'xhigh'], ['persistent', 'disabled']]) {
      const label = effort === 'ultra' ? 'Ultra' : '持续';
      await trigger.click();
      await picker.getByRole('button', { name: label, exact: true }).click();
      await expect(trigger.locator('strong')).toHaveText(label);
      await page.keyboard.press('Escape');
      await page.evaluate(({ id, effort }) => window.entrotect!.send(id, 'TEST-' + effort), { id, effort });
      await expect.poll(async () => {
        const { conversation } = await page.evaluate(id => window.entrotect!.loadConversation(id), id);
        return conversation.error ?? conversation.state;
      }, { timeout: 25000 }).toBe('idle');
      const request = fixture.requests.filter(r => r.path.endsWith('/responses')).at(-1);
      expect(request?.body.reasoning?.effort).toBe(resolved);
      const sessions = path.join(data, 'agents', 'codex', 'sessions');
      const rollout = (await readdir(sessions, { recursive: true })).find(file => file.endsWith('.jsonl'));
      expect(rollout).toBeTruthy();
      const turns = (await readFile(path.join(sessions, rollout!), 'utf8')).trim().split(/\r?\n/)
        .map(line => JSON.parse(line)).filter(row => row.type === 'turn_context');
      expect(turns.at(-1)?.payload).toMatchObject({ model, effort });
    }
  } finally {
    await app?.close();
    await fixture.close();
  }
});
