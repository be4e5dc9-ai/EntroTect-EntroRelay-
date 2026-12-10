import {test,expect} from '@playwright/test';
import {execFile} from 'node:child_process';
import {promisify} from 'node:util';
import {mkdir,mkdtemp,readFile} from 'node:fs/promises';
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
