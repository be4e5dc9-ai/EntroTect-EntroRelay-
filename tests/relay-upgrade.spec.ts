import {expect,test} from '@playwright/test';
import {execFile} from 'node:child_process';
import {promisify} from 'node:util';
import {mkdir, mkdtemp, readFile, writeFile} from 'node:fs/promises';
import path from 'node:path';
import {modelFixture} from './fixture-server';
import {launchTauri} from './tauri-launch';
import {atomicJson} from './reference/store';

async function setup() {
  await mkdir('.local',{recursive:true});
  const data=await mkdtemp(path.resolve('.local/relay-v2-'));
  const workspace=path.join(data,'project');
  await mkdir(workspace);
  const fixture=await modelFixture({protocol:'chat-completions'});
  await atomicJson(path.join(data,'settings.json'),{defaultWorkspace:workspace,startup:{followLast:false},autoAppUpdate:false});
  const env={...process.env,ENTROTECT_DATA_DIR:data,OPENCODE_DISABLE_MODELS_FETCH:'true',
    XDG_CONFIG_HOME:path.join(data,'config'),XDG_CACHE_HOME:path.join(data,'cache'),XDG_STATE_HOME:path.join(data,'state')};
  let app=await launchTauri(env);
  let page=await app.firstWindow();
  const id=await page.evaluate(async ({workspace,url})=>{
    const api=window.entrotect!;
    await api.saveSettings({... (await api.bootstrap()).settings,apiProviders:[{id:'fixture',name:'Fixture',protocol:'chat-completions',baseUrl:url,model:'deepseek-flash',models:['deepseek-flash','gpt-5.4','summary-test'],preset:''}]},{providerKeys:{fixture:'local-fixture-only'}});
    const {id}=await api.createConversation(workspace,'codex');
    await api.selectModel(id,'api:fixture:deepseek-flash');
    return id;
  },{workspace,url:fixture.origin+'/v1'});
  const rpc=(method:string,params:Record<string,unknown>={})=>page.evaluate(({method,params})=>
    (window as any).__TAURI__.core.invoke('desktop_call',{method,params,locale:'zh-CN'}),{method,params:{id,...params}});
  async function send(text:string,reply:string,params:Record<string,unknown>={}){
    const start=fixture.requests.length;
    fixture.reply(reply);
    await rpc('conversation:send',{text,...params});
    await expect.poll(async()=>{
      const {conversation}=await rpc('conversation:load',params.id?{id:params.id}:{});
      if(conversation.error)throw Error(conversation.error);
      return conversation.state;
    },{timeout:45000}).toBe('idle');
    return JSON.stringify(fixture.requests.slice(start).find(r=>JSON.stringify(r.body).includes(text))?.body);
  }
  return {data,workspace,fixture,id,rpc,send,page:()=>page,pid:()=>app.pid,
    restart:async()=>{await app.close();app=await launchTauri(env);page=await app.firstWindow();},
    close:async()=>{await app.close();await fixture.close();}};
}

test('twenty directed handoffs retain each user prompt once',async()=>{
  test.setTimeout(480000);
  const t=await setup();
  try{
    const names=['codex','kimi','deepseek','opencode','zcode'];
    const route=[0,1,0,2,0,3,0,4,1,2,1,3,1,4,2,3,2,4,3,4,0];
    const edges=new Set<string>();
    for(const [i,index] of route.entries()){
      if(i===2)await t.restart();
      const start=Date.now();
      const selected=i?await t.rpc('conversation:switch',{harness:names[index]}):{};
      const elapsed=Date.now()-start;
      const wire=await t.send('TURN-'+i+'-END','REPLY-'+i+'-END');
      if(i){
        edges.add(route[i-1]+'>'+index);
        if(i===2){
          expect(selected.handoff.mode).toBe('delta');
          expect(selected.handoff.sent).toBe(2);
        }
        expect(wire).toContain('REPLY-'+(i-1)+'-END');
        console.log(names[route[i-1]],names[index],selected.handoff?.mode,elapsed,Date.now()-start-elapsed,selected.handoff?.sent);
      }
      for(let n=0;n<=i;n++)expect(wire.split('TURN-'+n+'-END').length).toBe(2);
    }
    expect(edges.size).toBe(20);
  }finally{await t.close();}
});

test('warm returns reuse both managed SDKs and bound ZCode workers',async()=>{
  test.setTimeout(150000);
  const t=await setup();
  const children=async()=>{
    const query=`Get-CimInstance Win32_Process -Filter "ParentProcessId=${t.pid()} AND Name='node.exe'" | Select-Object -ExpandProperty ProcessId`;
    const {stdout}=await promisify(execFile)('powershell.exe',['-NoProfile','-NonInteractive','-Command',query],{windowsHide:true});
    return stdout.trim().split(/\s+/).filter(Boolean).sort();
  };
  try{
    await t.rpc('conversation:switch',{harness:'deepseek'});
    await t.send('START-RETURN','READY');
    const ds=await children();
    expect(ds).toHaveLength(1);
    let both:string[]=[];
    for(let i=0;i<5;i++){
      await t.rpc('conversation:switch',{harness:'zcode'});
      const wire=await t.send('ZCODE-'+i,'ANSWER-Z-'+i);
      expect(wire.split('START-RETURN')).toHaveLength(2);
      if(i===0){
        both=await children();
        expect(both).toHaveLength(2);
        expect(both).toContain(ds[0]);
      }else expect(await children()).toEqual(both);
      await t.rpc('conversation:switch',{harness:'deepseek'});
      expect(await t.send('DS-'+i,'ANSWER-D-'+i)).toContain('ANSWER-Z-'+i);
      expect(await children()).toEqual(i===4?ds:both);
    }
    await t.rpc('conversation:switch',{harness:'zcode'});
    expect(await t.send('AFTER-RETIRE','DONE')).toContain('ANSWER-D-4');
    expect(await children()).not.toEqual(both);
  }finally{await t.close();}
});

test('quiet OpenCode records process counters without replaying a slow prompt',async()=>{
  test.setTimeout(90000);
  const t=await setup();
  try{
    await t.send('PREPARE-QUIET','OK');
    await t.rpc('conversation:switch',{harness:'opencode'});
    t.fixture.delay(17000);
    const wire=await t.send('QUIET-REQUEST','SLOW-RESPONSE');
    expect(wire).toContain('PREPARE-QUIET');
    expect(t.fixture.requests.filter(r=>JSON.stringify(r.body).includes('QUIET-REQUEST'))).toHaveLength(1);
    const log=await readFile(path.join(t.data,'conversations',t.id,'native.jsonl'),'utf8');
    const sample=log.trim().split('\n').map(line=>JSON.parse(line)).find(row=>row.kind==='acp-quiet');
    expect(sample?.quietMs).toBeGreaterThanOrEqual(15000);
    expect(sample.job.cpuMs).toBeGreaterThanOrEqual(0);
    expect(sample.job.processes).toBeGreaterThan(0);
    expect(JSON.stringify(sample)).not.toContain('QUIET-REQUEST');
  }finally{await t.close();}
});

test('file conflicts, branch, rewind, merge and stable attachment replay',async()=>{
  const t=await setup();
  try{
    const file=path.join(t.workspace,'example.txt');
    await writeFile(file,'first');
    const files=await t.rpc('attachment:add',{name:'example.txt',data:Buffer.from('immutable-v1').toString('base64')});
    const wire=await t.send('FIRST-PROMPT','FIRST-ANSWER',{attachments:files,submission:'first-v1'});
    expect(wire).toContain('immutable-v1');
    await writeFile(file,'second');
    await t.send('SECOND-PROMPT','SECOND-ANSWER');
    const branch={mode:'branch',revision:1,withFiles:true};
    const preview=await t.rpc('conversation:preview',branch);
    expect(preview.files[0].diff).toContain('+first');
    await writeFile(file,'manual');
    await expect(t.rpc('conversation:apply',{...branch,token:preview.token,files:['example.txt']})).rejects.toThrow(/已变化/);
    const next=await t.rpc('conversation:preview',branch);
    expect(next.files[0].conflict).toBe(true);
    await expect(t.rpc('conversation:apply',{...branch,token:next.token,files:['example.txt']})).rejects.toThrow(/冲突/);
    const child=await t.rpc('conversation:apply',{...branch,token:next.token,files:[]});
    expect(await readFile(file,'utf8')).toBe('manual');
    await t.restart();
    const childWire=await t.send('CHILD-PROMPT','CHILD-ANSWER',{id:child.id});
    expect(childWire).not.toContain('SECOND-PROMPT');
    expect(childWire.split('immutable-v1').length).toBe(2);
    const merge={mode:'merge',revision:2,id:child.id};
    const mergePreview=await t.rpc('conversation:preview',merge);
    expect(mergePreview.conclusion).toContain('CHILD-ANSWER');
    const result=await t.rpc('conversation:apply',{...merge,token:mergePreview.token});
    const merged=await t.send('AFTER-MERGE','OK',{id:result.id});
    expect(merged).toContain('SECOND-PROMPT');
    expect(merged).toContain('CHILD-ANSWER');
    expect(merged).not.toContain('CHILD-PROMPT');
    const rewind={...branch,mode:'rewind'};
    const rewindPreview=await t.rpc('conversation:preview',rewind);
    await t.rpc('conversation:apply',{...rewind,token:rewindPreview.token,files:['example.txt'],confirmConflict:true});
    expect(await readFile(file,'utf8')).toBe('first');
  }finally{await t.close();}
});

test('shrinking a model window in place uses the source API for the summary',async()=>{
  const t=await setup();
  try{
    await t.send('ORIGINAL-GOAL','large-'+('x'.repeat(18000)));
    await t.page().evaluate(async()=>{
      const api=window.entrotect!;
      await api.saveSettings({... (await api.bootstrap()).settings,
        contextWindows:{'api:fixture:gpt-5.4':2048},summaryModel:''} as any,{});
    });
    const before=t.fixture.requests.length;
    const selected=await t.rpc('conversation:selection',{modelId:'api:fixture:gpt-5.4'});
    expect(selected.harness).toBe('codex');
    expect(selected.handoff).toMatchObject({summary:'ai',window:2048});
    const summaries=()=>t.fixture.requests.slice(before).filter(r=>r.body.stream===false);
    expect(summaries().map(r=>r.body.model)).toEqual(['deepseek-flash']);
    const wire=await t.send('NEXT-REQUEST','OK');
    expect(wire).toContain('SUMMARY-FIXTURE');
    expect(wire).toContain('ORIGINAL-GOAL');
    expect(wire).not.toContain('x'.repeat(15000));
    expect(summaries()).toHaveLength(1);
  }finally{await t.close();}
});

test('history windows prefer the configured AI summary and fall back locally on error',async()=>{
  const t=await setup();
  try{
    await t.send('PRESERVE-GOAL','output-'+('a'.repeat(16000))+'-tail');
    await t.page().evaluate(async()=>{
      const api=window.entrotect!;
      await api.saveSettings({... (await api.bootstrap()).settings,
        contextWindows:{'api:fixture:deepseek-flash':2048},summaryModel:'api:fixture:summary-test'} as any,{});
    });
    const selected=await t.rpc('conversation:switch',{harness:'kimi'});
    expect(selected.handoff.summary).toBe('ai');
    expect(t.fixture.requests.some(r=>r.body.model==='summary-test')).toBeTruthy();
    const wire=await t.send('AFTER-SUMMARY','fresh');
    expect(wire).toContain('SUMMARY-FIXTURE');
    expect(wire).toContain('PRESERVE-GOAL');
    const archive=await t.rpc('conversation:context');
    expect(JSON.stringify(archive.canonical)).toContain('a'.repeat(15000));
    await expect(t.rpc('conversation:send',{text:'x'.repeat(9000)})).rejects.toThrow(/保留草稿/);
    await t.page().evaluate(async()=>{
      const api=window.entrotect!;
      await api.saveSettings({... (await api.bootstrap()).settings,
        contextWindows:{'api:fixture:deepseek-flash':700},summaryModel:'api:no-such-provider:missing'} as any,{});
    });
    await expect.poll(async()=> (await t.rpc('conversation:load')).conversation.state).not.toBe('starting');
    const local=await t.rpc('conversation:switch',{harness:'codex'});
    expect(local.handoff.summary).toBe('local');
    expect((await t.send('AFTER-FALLBACK','fine'))).toContain('AFTER-SUMMARY');
  }finally{await t.close();}
});

test('images, missing files, dialog and project history MCP',async()=>{
  const t=await setup();
  try{
    const png='iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';
    const [picture]=await t.rpc('attachment:add',{name:'pixel.png',data:png});
    const png2=(await readFile('src/assets/brands/kimi.png')).toString('base64');
    const [second]=await t.rpc('attachment:add',{name:'second.png',data:png2});
    const bad=Buffer.from(png,'base64');
    bad[43]^=1;
    const [damaged]=await t.rpc('attachment:add',{name:'invalid.png',data:bad.toString('base64')});
    const [absent]=await t.rpc('attachment:add',{name:'missing.txt',data:Buffer.from('removed').toString('base64')});
    await writeFile(path.join(t.data,'attachments',absent.hash),'changed');
    const initial=await t.send('HISTORY-TEST','HISTORY-ANSWER',{attachments:[picture,second,absent,damaged]});
    expect(initial).not.toContain(png);
    expect((await t.rpc('conversation:load')).conversation.attachmentWarnings).toHaveLength(4);
    const {execFileSync}=await import('node:child_process');
    const {readdir}=await import('node:fs/promises');
    const runtime=path.join(t.data,'extensions','runtime');
    const ticket=(await readdir(runtime,{recursive:true})).find(n=>n.endsWith('.sealed'))!;
    const tool=execFileSync(process.env.ENTROTECT_TEST_EXE!,['--extension-mcp',path.join(runtime,ticket)],{
      input:JSON.stringify({jsonrpc:'2.0',id:1,method:'tools/call',params:{name:'entro_history_search',arguments:{query:'HISTORY-TEST'}}})+'\n',
      windowsHide:true,encoding:'utf8',timeout:8000});
    expect(tool).toContain(t.id);
    await t.rpc('conversation:switch',{harness:'kimi'});
    await t.send('NEXT','OK');
    await t.restart();
    await t.rpc('conversation:selection',{modelId:'api:fixture:gpt-5.4'});
    await t.rpc('conversation:switch',{harness:'codex'});
    const wire=await t.send('IMAGE-TEST','IMAGE-OK');
    expect(wire.split('data:image/png;base64,').length).toBe(3);
    expect(wire.includes(png)).toBe(true);
    expect(wire.includes(png2)).toBe(true);
    const skipped=(await t.rpc('conversation:load')).conversation.attachmentWarnings;
    expect(skipped.map((row:any)=>row.name).sort()).toEqual(['invalid.png','missing.txt']);
    expect(wire).not.toContain('changed</entrotect-file>');
    await t.restart();
    const page=t.page();
    if(!await page.locator('.message.user').count()) await page.getByText('HISTORY-TEST',{exact:true}).first().click();
    await page.locator('.composer textarea').evaluate((el,png)=>{
      const transfer=new DataTransfer();
      const raw=Uint8Array.from(atob(png),c=>c.charCodeAt(0));
      transfer.items.add(new File([raw],'paste.png',{type:'image/png'}));
      el.dispatchEvent(new ClipboardEvent('paste',{bubbles:true,cancelable:true,clipboardData:transfer}));
    },png);
    await expect(page.locator('.relay-files')).toContainText('paste.png');
    await page.locator('.relay-files button').click();
    await expect(page.locator('.relay-files')).toHaveCount(0);
    await page.locator('.context-usage-trigger').click();
    await page.locator('.relay-link').click();
    await expect(page.locator('.relay-dialog')).toBeVisible();
    await expect(page.locator('.relay-turns button')).toHaveCount(3);
    await page.locator('.relay-dialog footer .primary-button').click();
    await expect(page.locator('.relay-dialog')).toContainText('保留磁盘上的全部文件');
    await page.keyboard.press('Escape');
    await expect(page.locator('.relay-dialog')).toBeHidden();
  }finally{await t.close();}
});

test('restart reconciles an uncommitted handoff before starting another turn',async()=>{
  const t=await setup();
  try{
    await t.send('JOURNAL-FIRST','CONFIRMED');
    const before=(await t.rpc('conversation:load')).conversation;
    const selected=await t.rpc('conversation:switch',{harness:'kimi'});
    const journal=path.join(t.data,'conversations',t.id,'handoff.json');
    const row=JSON.parse(await readFile(journal,'utf8'));
    expect(row.status).toBe('verified');
    await atomicJson(journal,{...row,status:'pending'});
    await atomicJson(path.join(t.data,'conversations.json'),[before]);
    await t.restart();
    const recovered=await t.rpc('conversation:switch',{harness:'kimi'});
    expect(recovered.bindings.kimi.sessionId).toBe(selected.bindings.kimi.sessionId);
    const wire=await t.send('JOURNAL-SECOND','OK',{submission:'submit-once'});
    expect(wire.split('JOURNAL-FIRST').length).toBe(2);
    const after=(await t.rpc('conversation:load')).conversation;
    const count=t.fixture.requests.length;
    await atomicJson(path.join(t.data,'conversations.json'),[{...after,state:'running'}]);
    await t.restart();
    await t.rpc('conversation:send',{text:'JOURNAL-SECOND',submission:'submit-once'});
    await expect(t.rpc('conversation:send',{text:'NEW-TURN'})).rejects.toThrow(/核对/);
    expect(t.fixture.requests.length).toBe(count);
    await t.rpc('conversation:acknowledge');
    expect(await t.send('NEW-TURN','OK')).toContain('JOURNAL-SECOND');
  }finally{await t.close();}
});
