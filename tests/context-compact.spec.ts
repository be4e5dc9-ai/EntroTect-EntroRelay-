import { test, expect } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { mkdir, mkdtemp } from 'node:fs/promises';
import path from 'node:path';
import { modelFixture } from './fixture-server';
import { launchTauri } from './tauri-launch';
import { atomicJson } from './reference/store';
import { messagesToBridge, type BridgeHistory } from './reference/portable-history';

for (const harness of ['kimi', 'codex', 'deepseek', 'zcode'] as const) {
  test('native compaction keeps the archive separate on ' + harness, async () => {
    await mkdir('.local', {recursive:true});
    const data = await mkdtemp(path.resolve('.local/compact-' + harness + '-'));
    const workspace = path.join(data, 'project');
    await mkdir(workspace);
    const fixture = await modelFixture({protocol:'chat-completions'});
    await atomicJson(path.join(data, 'settings.json'), {defaultWorkspace:workspace, startup:{followLast:false},autoAppUpdate:false});
    const app = await launchTauri({...process.env, ENTROTECT_DATA_DIR:data, OPENCODE_DISABLE_MODELS_FETCH:'true',
      XDG_CONFIG_HOME:path.join(data,'config'), XDG_CACHE_HOME:path.join(data,'cache'), XDG_STATE_HOME:path.join(data,'state')});
    try {
      const page = await app.firstWindow();
      const id = await page.evaluate(async ({harness, workspace,baseUrl}) => {
        const api = window.entrotect!;
        await api.saveSettings({... (await api.bootstrap()).settings,apiProviders:[{id:'fixture',name:'Fixture',protocol:'chat-completions',baseUrl,model:'deepseek-flash',models:['deepseek-flash'],preset:''}]},{providerKeys:{fixture:'local-fixture-only'}});
        const {id}=await api.createConversation(workspace,harness);
        await api.selectModel(id,'api:fixture:deepseek-flash');
        return id;
      }, {harness, workspace, baseUrl:fixture.origin+'/v1'});
      const send = async (text:string, reply:string) => {
        fixture.reply(reply);
        await page.evaluate(({id,text})=>window.entrotect!.send(id,text),{id,text});
        await expect.poll(async()=>{
          const {conversation}=await page.evaluate(id=>window.entrotect!.loadConversation(id),id);
          if(conversation.error)throw Error(conversation.error);
          return conversation.state;
        },{timeout:30000}).toBe('idle');
      };
      await send('BEFORE-COMPACT-USER','BEFORE-COMPACT-ANSWER');
      // DeepSeek keeps the most recent assistant output after its boundary.
      if (harness === 'deepseek') await send('RECENT-QUESTION','RECENT-REPLY');
      if (harness === 'kimi') fixture.delay(650);
      await send('/compact','COMPACT-SUMMARY-123');
      fixture.delay(0);
      const {canonical}=await page.evaluate(id=>window.entrotect!.context(id),id);
      const session=(canonical as BridgeHistory).payload.sessions[0];
      expect(JSON.stringify(session.events).split('BEFORE-COMPACT-USER')).toHaveLength(2);
      expect(JSON.stringify(session.events)).not.toContain('<system-reminder>');
      expect(JSON.stringify(session.events)).toContain('BEFORE-COMPACT-ANSWER');
      expect(JSON.stringify(session.resume_events)).toContain('COMPACT-SUMMARY-123');
      expect(JSON.stringify(session.resume_events)).not.toContain('BEFORE-COMPACT-ANSWER');
      const target: 'kimi' | 'codex' | 'opencode' =
        harness === 'kimi' ? 'codex' : harness === 'deepseek' ? 'opencode' : 'kimi';
      await page.evaluate(({id,target})=>window.entrotect!.switchHarness(id,target),{id,target});
      fixture.requests.length=0;
      await send('AFTER-SWITCH','NEW-REPLY');
      const wire = JSON.stringify(fixture.requests.find(r=>JSON.stringify(r.body).includes('AFTER-SWITCH'))?.body);
      expect(wire).toContain('COMPACT-SUMMARY-123');
      expect(wire).not.toContain('BEFORE-COMPACT-ANSWER');
      expect(wire).not.toContain('wire.jsonl');
      if (target === 'opencode') {
        expect(wire).toContain('RECENT-REPLY');
        expect(wire.indexOf('COMPACT-SUMMARY-123')).toBeLessThan(wire.indexOf('RECENT-REPLY'));
      }
      const after = await page.evaluate(id=>window.entrotect!.context(id),id);
      const saved = (after.canonical as BridgeHistory).payload.sessions[0];
      expect(JSON.stringify(saved.events).split('BEFORE-COMPACT-ANSWER')).toHaveLength(2);
      expect(JSON.stringify(saved.events).split('AFTER-SWITCH')).toHaveLength(2);
      expect(JSON.stringify(saved.resume_events)).not.toContain('BEFORE-COMPACT-ANSWER');
    } finally { await app.close(); await fixture.close(); }
  });
}

test('corruption stops a switch, then a shortened agent seed merges with the intact tool archive', async () => {
  await mkdir('.local',{recursive:true});
  const data=await mkdtemp(path.resolve('.local/bounded-seed-'));
  const workspace=path.join(data,'project');
  await mkdir(workspace);
  const fixture=await modelFixture({protocol:'chat-completions'});
  const id=randomUUID(), time=Date.now();
  const title='Large tool result';
  const canonicalPath=path.join(data,'conversations',id,'context','existing.entrotect.json');
  const output='HEAD-RESULT'+'a'.repeat(380000)+'ONLY-IN-ARCHIVE'+'b'.repeat(380000)+'TAIL-RESULT';
  const source=messagesToBridge([
    {role:'user',text:'read fixture',time},
    {kind:'tool',callId:'call_1',name:'read',arguments:'{}',output,time},
    {role:'assistant',text:'finished reading',time},
  ],{id,title,cwd:workspace,createdAt:time,updatedAt:time,source:'deepseek'});
  await atomicJson(canonicalPath,{...source,sha256:'0'.repeat(64)});
  await atomicJson(path.join(data,'conversations.json'),[{
    id,title,workspace,harness:'deepseek',createdAt:time,updatedAt:time,revision:1,canonicalRevision:1,
    canonicalPath,bindings:{},modelId:'api:fixture:deepseek-flash',state:'idle',
  }]);
  await atomicJson(path.join(data,'settings.json'),{defaultWorkspace:workspace,startup:{followLast:false},autoAppUpdate:false});
  const app=await launchTauri({...process.env,ENTROTECT_DATA_DIR:data});
  try {
    const page=await app.firstWindow();
    await page.evaluate(async baseUrl=>{
      const api=window.entrotect!;
      await api.saveSettings({... (await api.bootstrap()).settings,apiProviders:[{id:'fixture',name:'Fixture',protocol:'chat-completions',baseUrl,model:'deepseek-flash',models:['deepseek-flash'],preset:''}]},{providerKeys:{fixture:'local-fixture-only'}});
    },fixture.origin+'/v1');
    const switchToCodex=()=>page.evaluate(id=>window.entrotect!.switchHarness(id,'codex'),id);
    await expect(switchToCodex()).rejects.toThrow(/校验失败/);
    const original=await page.evaluate(id=>window.entrotect!.loadConversation(id),id);
    expect(original.conversation).toMatchObject({harness:'deepseek',revision:1,bindings:{}});
    expect(fixture.requests).toHaveLength(0);
    await atomicJson(canonicalPath,source);
    await switchToCodex();
    await page.evaluate(id=>window.entrotect!.send(id,'BOUNDED-FOLLOWUP'),id);
    await expect.poll(async()=>{
      const {conversation}=await page.evaluate(id=>window.entrotect!.loadConversation(id),id);
      if(conversation.error)throw Error(conversation.error);
      return conversation.state;
    },{timeout:30000}).toBe('idle');
    const wire=JSON.stringify(fixture.requests.find(r=>JSON.stringify(r.body).includes('BOUNDED-FOLLOWUP'))?.body);
    expect(wire).toContain('HEAD-RESULT');
    expect(wire).toContain('TAIL-RESULT');
    expect(wire).not.toContain('ONLY-IN-ARCHIVE');
    const {canonical}=await page.evaluate(id=>window.entrotect!.context(id),id);
    const session=(canonical as BridgeHistory).payload.sessions[0];
    expect(JSON.stringify(session.events).includes(output)).toBe(true);
    expect(JSON.stringify(session.resume_events).includes('ONLY-IN-ARCHIVE')).toBe(false);
    expect(JSON.stringify(session.events).split('BOUNDED-FOLLOWUP')).toHaveLength(2);
  } finally {await app.close();await fixture.close();}
});

test('an empty resume window can switch and restart without restoring archived prompts', async () => {
  await mkdir('.local', { recursive: true });
  const data = await mkdtemp(path.resolve('.local/clear-context-'));
  const workspace = path.join(data, 'project');
  await mkdir(workspace);
  const id = randomUUID();
  const time = Date.now();
  const title = 'Cleared chat';
  const archived = 'CLEARED-ARCHIVE-MESSAGE';
  const canonicalPath = path.join(data, 'conversations', id, 'context', 'cleared.entrotect.json');
  await atomicJson(canonicalPath, messagesToBridge([{ role: 'user', text: archived, time }], {
    id, title, cwd: workspace, createdAt: time, updatedAt: time, source: 'kimi',
  }, []));
  await atomicJson(path.join(data, 'conversations.json'), [{
    id, title, workspace, harness: 'kimi', createdAt: time, updatedAt: time, revision: 1, canonicalRevision: 1,
    canonicalPath, bindings: {}, modelId: 'api:fixture:deepseek-flash', state: 'idle',
  }]);
  await atomicJson(path.join(data, 'settings.json'), {
    defaultWorkspace: workspace, startup: { followLast: false }, autoAppUpdate: false,
  });
  const env = { ...process.env, ENTROTECT_DATA_DIR: data };
  const fixture = await modelFixture({ protocol: 'chat-completions' });
  let app = await launchTauri(env);
  try {
    const page = await app.firstWindow();
    await page.evaluate(async baseUrl => {
      const api = window.entrotect!;
      const { settings } = await api.bootstrap();
      await api.saveSettings({ ...settings, apiProviders: [{
        id: 'fixture', name: 'Fixture', protocol: 'chat-completions', baseUrl,
        model: 'deepseek-flash', models: ['deepseek-flash'], preset: '',
      }] }, { providerKeys: { fixture: 'local-fixture-only' } });
    }, fixture.origin + '/v1');
    const switched = await page.evaluate(id => window.entrotect!.switchHarness(id, 'codex'), id);
    expect(switched.harness).toBe('codex');
    expect(fixture.requests).toHaveLength(0);
    await app.close();
    app = await launchTauri(env);
    const reopened = await app.firstWindow();
    const question = 'FRESH-AFTER-CLEAR';
    await reopened.evaluate(({ id, question }) => window.entrotect!.send(id, question), { id, question });
    await expect.poll(async () => {
      const { conversation } = await reopened.evaluate(id => window.entrotect!.loadConversation(id), id);
      if (conversation.error) throw Error(conversation.error);
      return conversation.state;
    }, { timeout: 30_000 }).toBe('idle');
    const request = fixture.requests.find(row => JSON.stringify(row.body).includes(question));
    expect(request).toBeDefined();
    expect(JSON.stringify(request?.body)).not.toContain(archived);
    const { canonical } = await reopened.evaluate(id => window.entrotect!.context(id), id);
    const snapshot = (canonical as BridgeHistory).payload.sessions[0];
    expect(JSON.stringify(snapshot.events)).toContain(archived);
    expect(JSON.stringify(snapshot.resume_events)).not.toContain(archived);
  } finally {
    await app.close();
    await fixture.close();
  }
});
