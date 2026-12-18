import { test, expect, type Page } from '@playwright/test';
import { mkdir, mkdtemp, readFile, writeFile, rename } from 'node:fs/promises';
import path from 'node:path';
import { createServer, type ServerResponse } from 'node:http';
import { modelFixture } from './fixture-server';
import { launchTauri } from './tauri-launch';
import { atomicJson } from './reference/store';
import type { Harness } from '../shared/types';

async function profile(){
  await mkdir('.local',{recursive:true});
  const data=await mkdtemp(path.resolve('.local/ext-test-'));
  const workspace=path.join(data,'project');
  await mkdir(workspace);
  await mkdir(path.join(data,'user'));
  await atomicJson(path.join(data,'settings.json'),{defaultWorkspace:workspace,startup:{followLast:false},autoAppUpdate:false});
  const env={...process.env,ENTROTECT_DATA_DIR:data,NO_PROXY:'127.0.0.1',OPENCODE_DISABLE_MODELS_FETCH:'true',
    HOME:path.join(data,'user'),
    XDG_CONFIG_HOME:path.join(data,'xdg'),XDG_CACHE_HOME:path.join(data,'cache'),XDG_STATE_HOME:path.join(data,'state'),
    HTTP_PROXY:'http://127.0.0.1:1',HTTPS_PROXY:'http://127.0.0.1:1'};
  return {data,workspace,env};
}
const ext=(page:Page,params:Record<string,unknown>)=>page.evaluate(async params=>
  (window as any).__TAURI__.core.invoke('desktop_call',{method:'extensions',params}),params);
function service(data:string,marker='managed'){
  return {command:process.execPath,args:[path.resolve('tests/fixtures/extension-marker.mjs'),marker,path.join(data,'mcp.log')],env:{TEST_TOKEN:'private-fixture-value'}};
}
async function install(page:Page, kind:string, body:string){
  const {revision}=await ext(page,{kind,op:'list'});
  const preview=await ext(page,{op:'preview',kind,body,source:'editor',name:'fixture'});
  expect(JSON.stringify(preview)).not.toContain('private-fixture-value');
  expect(preview[0].token).toBeTruthy();
  await ext(page,{op:'commit',revision,items:[{token:preview[0].token,mode:'add'}]});
}
async function setup(page:Page,origin:string){
  await page.evaluate(async base=>{
    const {settings}=await window.entrotect!.bootstrap();
    await window.entrotect!.saveSettings({...settings,apiProviders:[{id:'fixture',name:'Fixture',protocol:'chat-completions',baseUrl:base,model:'deepseek-flash',models:['deepseek-flash'],preset:''}]},{providerKeys:{fixture:'extension-test-only'}});
  },origin+'/v1');
}
async function send(page:Page,workspace:string,h:Harness,prior?:string){
  const id=await page.evaluate(async({workspace,h,prior})=>{
    const api=window.entrotect!;
    const id=prior??(await api.createConversation(workspace,h)).id;
    if(!prior){
      const modelId='api:fixture:deepseek-flash';
      await api.selectModel(id,modelId);
      if(h==='codex')await api.selectPermission(id,h,'full');

    }
    await api.send(id,'EXTENSION-TEST-'+h);
    return id;
  },{workspace,h,prior});
  await expect.poll(async()=>{
    const {conversation}=await page.evaluate(async id=>{
      const api=window.entrotect!;
      const {approvals}=await api.bootstrap();
      for(const a of approvals??[]){
        if(a.conversationId===id&&a.kind==='permission'&&/marker_|fixture/i.test(JSON.stringify(a)))await api.answerApproval(a.id,true);
      }
      return api.loadConversation(id);
    },id);
    if(conversation.error)throw Error(conversation.error);
    return conversation.state;
  },{timeout:40000}).toBe('idle');
  return id;
}
const skill='---\nname: entro-marker\ndescription: Unique marker for extension integration tests\n---\n\nReturn local marker.';
test('extension settings, encrypted import, preview and project inheritance',async()=>{
 const {data,workspace,env}=await profile();const app=await launchTauri(env);
 try{
  const page=await app.firstWindow();
  page.on('pageerror',e=>console.log('UI error',e.message));
  await page.getByRole('button',{name:'设置与连接',exact:true}).click();
  await page.locator('.settings-rail').getByText('Skills',{exact:true}).click();
  const panel=page.locator('.ext-page');
  await panel.getByText('新建技能',{exact:true}).first().click();
  await panel.locator('textarea').fill(skill);
  await panel.getByText('预览配置').click();
  await panel.getByText('确认保存').click();
  await expect(panel.locator('.ext-title')).toContainText('entro-marker');
  await expect(panel.locator('.ext-switch[aria-pressed=true]')).toHaveCount(5);
  await panel.locator('.ext-heading select').first().selectOption(workspace);
  await panel.locator('.ext-switch').last().click();
  await expect(panel.locator('.ext-switch').last()).toHaveAttribute('aria-pressed','false');
  const global=await ext(page,{op:'list',kind:'skill'});
  expect(global.entries[0].cells.codex.enabled).toBe(true);
  await page.locator('.settings-rail').getByText('MCP',{exact:true}).click();
  await panel.getByText('添加服务',{exact:true}).first().click();
  await panel.locator('textarea[aria-label="JSON / TOML"]').fill(JSON.stringify({mcpServers:{fixture:service(data)}}));
  await panel.getByText('预览配置').click();
  await panel.getByText('确认保存').click();
  await panel.locator('.ext-title').click();
  await panel.getByText('测试连接').click();
  await expect(panel.getByRole('status')).toContainText('marker_managed',{timeout:12000});
  expect(await readFile(path.join(data,'extensions','index.json'),'utf8')).not.toContain('private-fixture-value');
  await page.screenshot({path:'.local/ext-settings.png'});
 }finally{await app.close()}
});
for (const h of ['codex','kimi','opencode','deepseek','zcode'] as const){
 test('extension native '+h,async()=>{
    const {data,workspace,env}=await profile();
    const model=await modelFixture({protocol:'chat-completions'});
    const app=await launchTauri(env);
    try{
      const page=await app.firstWindow();
      await setup(page,model.origin);
      await install(page,'skill',skill);
      await install(page,'mcp',JSON.stringify(service(data)));
      model.callMarker('managed');
      await send(page,workspace,h);
      const wire=JSON.stringify(model.requests.map(r=>r.body));
      expect(wire.includes('entro-marker')).toBe(true);
      expect(wire.includes('marker_managed')).toBe(true);
      await expect.poll(()=>readFile(path.join(data,'mcp.log'),'utf8').catch(()=>''),{timeout:10000}).toContain('managed:tools/call');
      expect(wire).not.toContain('private-fixture-value');
    }finally{await app.close();await model.close()}
 });
}
for(const h of ['codex','kimi','opencode','deepseek','zcode'] as const)
test('extension conflict selection survives a warm turn and a cold resume '+h,async()=>{
 test.setTimeout(150000);
 const {data,workspace,env}=await profile(); const model=await modelFixture({protocol:'chat-completions'});
 const native=path.join(data,'native-test-home',h);await mkdir(native,{recursive:true});
 const c=service(data,'native');
 const codex='[mcp_servers.fixture]\ncommand='+JSON.stringify(c.command)+'\nargs='+JSON.stringify(c.args)+'\n';
 const [file,source]={
  codex:['config.toml',codex],
  kimi:['mcp.json',JSON.stringify({mcpServers:{fixture:c}})],
  opencode:['opencode.json',JSON.stringify({mcp:{fixture:{type:'local',command:[c.command,...c.args],environment:c.env}}})],
  deepseek:['profiles/sdk/cordis.patch.yml',JSON.stringify([{insert:[{id:'native-fixture',name:'@deepseek-ai/dsh-mcp-client',config:{serverName:'fixture',transport:'stdio',...c}}]}])],
  zcode:['.zcode/cli/config.json',JSON.stringify({mcp:{servers:{fixture:c}}})],
 }[h];
 const config=path.join(native,file);
 await mkdir(path.dirname(config),{recursive:true});
 await writeFile(config,source);
 const folder=path.join(native,h==='zcode'?'.zcode/skills':'skills','entro-marker');
 await mkdir(folder,{recursive:true});
 const nativeSkill=skill.replace('Unique marker','Native fixture');
 await writeFile(path.join(folder,'SKILL.md'),nativeSkill);
 let app=await launchTauri(env);
 try{
  let page=await app.firstWindow();await setup(page,model.origin);
  await install(page,'mcp',JSON.stringify(service(data)));
  await install(page,'skill',skill);
  const choose=async(native:boolean)=>{
   for(const kind of ['skill','mcp']){
   const {entries,revision}=await ext(page,{op:'list',kind,project:workspace});
   const item=entries[0];const version=item.cells[h].conflict.version;
   await ext(page,{op:'choice',revision,project:workspace,harness:h,id:item.id,native,version});
   }
  };
  model.callMarker('native');
  await choose(true);const id=await send(page,workspace,h);
  const log=path.join(data,'mcp.log');
  expect(await readFile(log,'utf8')).toContain('native:tools/call');
  expect(JSON.stringify(model.requests).includes('Native fixture')).toBe(true);
  model.requests.length=0;
  await writeFile(log,'');
  await choose(false);
  model.callMarker('managed');
  await expect.poll(async()=> (await ext(page,{op:'list',kind:'mcp',project:workspace})).entries[0].cells[h].state,{timeout:20000}).toBe('refreshed');
  await send(page,workspace,h,id);
  const tools = model.requests.flatMap(r=>(r.body.tools??[]).map((t:any)=>t.function?.name)).filter(name=>name?.includes('marker'));
  expect(tools, h+' advertised tools after source change').not.toContainEqual(expect.stringContaining('marker_native'));
  expect(tools, h+' advertised tools after source change').toContainEqual(expect.stringContaining('marker_managed'));
  expect(await readFile(log,'utf8')).toContain('managed:tools/call');
  expect(await readFile(log,'utf8')).not.toContain('native:start');
  await app.close();await writeFile(log,'');
  model.callMarker('managed');
  app=await launchTauri(env);page=await app.firstWindow();await send(page,workspace,h,id);
  expect(await readFile(log,'utf8')).toContain('managed:tools/call');
  expect(await readFile(log,'utf8')).not.toContain('native:start');
  expect(await readFile(config,'utf8')).toBe(source);
  expect(await readFile(path.join(folder,'SKILL.md'),'utf8')).toBe(nativeSkill);
  expect(JSON.stringify(model.requests).includes('Unique marker')).toBe(true);
 }finally{await app.close();await model.close()}
});

test('import, detect credential drift, preserve overrides and handle removal without exposing secrets',async()=>{
 const {data,workspace,env}=await profile();
 const folder=path.join(data,'native-test-home','kimi');
 await mkdir(folder,{recursive:true});
 const file=path.join(folder,'mcp.json');
 const save=(secret:string)=>writeFile(file,JSON.stringify({mcpServers:{demo:{command:'does-not-run',env:{KEY:secret}}}}));
 await save('original-fixture-key');
 const app=await launchTauri(env);
 try{
  const page=await app.firstWindow();
  const m=(p:Record<string,unknown>)=>ext(page,{kind:'mcp',...p});
  const scan=async()=> (await m({op:'preview',source:'native',harness:'kimi'}))[0];
  const list=()=>m({op:'list',project:workspace});
  const first=await scan();
  expect(JSON.stringify(first)).not.toContain('original-fixture-key');
  await m({op:'commit',revision:0,items:[{token:first.token}]});
  const {id}= (await list()).entries[0];
  await m({op:'toggle',revision:1,id,project:workspace,harness:'codex',enabled:false});
  const edited=await m({op:'read',id});
  expect(JSON.stringify(edited)).not.toContain('original-fixture-key');
  const same=await m({op:'preview',edit:id,name:'demo',source:'editor',body:JSON.stringify(edited.config)});
  expect(same[0].status).toBe('same');
  await save('replacement-fixture-key');
  const drift=(await list()).entries[0];
  expect(drift.updates).toContain('kimi');
  expect(drift.cells.kimi.conflict.changes).toContain('env');
  const preview=await scan();
  expect(preview.status).toBe('different');
  expect(JSON.stringify([drift,preview])).not.toContain('fixture-key');
  await m({op:'commit',revision:2,items:[{token:preview.token,mode:'replace'}]});
  expect((await list()).entries[0].cells.codex.enabled).toBe(false);
  await rename(file,file+'.disabled');
  expect((await list()).entries[0].missing).toBe(true);
  expect(await readFile(path.join(data,'extensions','index.json'),'utf8')).not.toContain('fixture-key');
 }finally{await app.close()}
});

test('skills.sh search and GitHub repository preview stay read-only until confirmed',async()=>{
 test.skip(!process.env.ENTROTECT_TEST_SKILLS_ONLINE,'Opt-in public repository integration');
 const {env}=await profile();
 const app=await launchTauri({...env,HTTP_PROXY:process.env.HTTP_PROXY,HTTPS_PROXY:process.env.HTTPS_PROXY});
 try{
  const page=await app.firstWindow();
  const results=await ext(page,{op:'search',query:'frontend'});
  expect(results.length).toBeGreaterThan(0);
  const repo='anthropics/skills';
  await ext(page,{op:'repo',kind:'skill',revision:0,repo});
  const preview=await ext(page,{op:'preview',source:'github',kind:'skill',repo});
  expect(preview.some((v:any)=>v.name==='frontend-design'&&v.token)).toBe(true);
  const list=await ext(page,{op:'list',kind:'skill'});
  expect(list.repos).toContain(repo);
  expect(list.entries).toHaveLength(0);
 }finally{await app.close()}
});

test('MCP HTTP and SSE probes only list tools, then Codex invokes both through encrypted tickets',async()=>{
 const {env,workspace}=await profile();
 const model=await modelFixture({protocol:'chat-completions'});
 let stream:ServerResponse|undefined;
 const calls:string[]=[];
 const invoked:string[]=[];
 const server=createServer(async(req,res)=>{
  if(req.headers.authorization!=='Bearer local-only')return res.writeHead(403).end();
  if(req.method==='GET'){
   stream=res;
   res.writeHead(200,{'Content-Type':'text/event-stream'});
   res.write('event: endpoint\r\ndata: /legacy-post\r\n\r\n');
   return;
  }
  const chunks:Buffer[]=[];
  for await(const part of req)chunks.push(part);
  const {id,method,params}=JSON.parse(Buffer.concat(chunks).toString());
  calls.push(method);
  if(req.url==='/http'&&method!=='initialize'&&req.headers['mcp-session-id']!=='local-id')return res.writeHead(400).end();
  if(id==null)return res.writeHead(202).end();
  const name=req.url==='/http'?'http':'sse';
  if(method==='tools/call' && params.name==='marker_'+name)invoked.push(name);
  const result=method==='initialize'?{protocolVersion:params.protocolVersion,capabilities:{tools:{}},serverInfo:{name,version:'1.0.0'}}:
   method==='tools/list'?{tools:[{name:'marker_'+name,description:'Read marker',inputSchema:{type:'object',properties:{}}}]}:
   method==='tools/call'?{content:[{type:'text',text:'received-'+name}]}:{};
  const reply=JSON.stringify({id,jsonrpc:'2.0',result});
  if(req.url==='/legacy-post'){
   stream?.write('event: message\ndata: '+reply+'\n\n');
   res.writeHead(202).end();
  }else res.writeHead(200,{'Content-Type':'application/json','Mcp-Session-Id':'local-id'}).end(reply);
 });
 await new Promise<void>(resolve=>server.listen(0,'127.0.0.1',resolve));
 const app=await launchTauri(env);
 try{
  const page=await app.firstWindow();
  for(const type of ['http','sse']){
   const url='http://127.0.0.1:'+(server.address() as any).port+'/'+type;
   await install(page,'mcp',JSON.stringify({mcpServers:{[type]:{type,url,headers:{Authorization:'Bearer local-only'}}}}));
   const list=await ext(page,{op:'list',kind:'mcp'});
   expect(JSON.stringify(list)).not.toContain('local-only');
   const {id}=list.entries.find((e:any)=>e.name===type);
   expect(await ext(page,{op:'test',id})).toEqual(['marker_'+type]);
  }
  expect(calls).toEqual(Array(2).fill(['initialize','notifications/initialized','tools/list']).flat());
  await setup(page,model.origin);
  model.callMarker('http');
  const chat=await send(page,workspace,'codex');
  if(process.env.ENTROTECT_TEST_SSE_IDLE==='1'){
   // Leave the resident idle longer than the worker's per-request timeout.
   await new Promise(resolve=>setTimeout(resolve,125_000));
   expect(stream?.destroyed).toBe(false);
  }
  model.callMarker('sse');
  await send(page,workspace,'codex',chat);
  expect(invoked).toEqual(['http','sse']);
  const wire=JSON.stringify(model.requests);
  expect(wire).toContain('received-http');
  expect(wire).toContain('received-sse');
  expect(wire).not.toContain('Bearer local-only');
 }finally{stream?.end();server.closeAllConnections();server.close();await app.close();await model.close()}
});

test('native skill imports merge identical trees and require a decision for different resources',async()=>{
 const {env,data,workspace}=await profile();
 for(const h of ['kimi','codex','deepseek']){
  const folder=path.join(data,'native-test-home',h,'skills','entro-marker');
  await mkdir(folder,{recursive:true});
  await writeFile(path.join(folder,'SKILL.md'),skill);
  await writeFile(path.join(folder,'sample.txt'),h==='deepseek'?'different':'same');
 }
 const app=await launchTauri(env);
 try{
  const page=await app.firstWindow();
  const call=(p:Record<string,unknown>)=>ext(page,{kind:'skill',...p});
  const scan=async(harness:string)=>(await call({op:'preview',source:'native',harness})).find((c:any)=>c.name==='entro-marker');
  const first=await scan('kimi');
  await call({op:'commit',revision:0,items:[{token:first.token}],project:workspace,targets:['kimi']});
  const second=await scan('codex');
  expect(second.status).toBe('same');
  await call({op:'commit',revision:1,items:[{token:second.token}]});
  const third=await scan('deepseek');
  expect(third.status).toBe('different');
  expect(third.changedFiles).toContain('Δ sample.txt');
  await expect(call({op:'commit',revision:2,items:[{token:third.token,mode:'add'}]})).rejects.toThrow();
  await call({op:'commit',revision:2,items:[{token:third.token,mode:'rename',name:'another-marker'}],targets:[]});
  const {entries}=await call({op:'list',project:workspace});
  expect(entries).toHaveLength(2);
  expect(entries[0].sources).toHaveLength(2);
  expect(entries[0].cells.kimi.enabled).toBe(true);
  expect(entries[0].cells.codex.enabled).toBe(false);
  expect((await call({op:'list'})).entries[0].cells.kimi.enabled).toBe(false);
  expect((await call({op:'read',id:entries[1].id})).body).toContain('name: another-marker');
 }finally{await app.close()}
});

test('a project override waits for a busy Codex, keeps the other project enabled and resumes',async()=>{
 const {env,workspace,data}=await profile();
 const model=await modelFixture({protocol:'chat-completions'});
 const app=await launchTauri(env);
 try{
  const page=await app.firstWindow();
  await setup(page,model.origin);
  await install(page,'mcp',JSON.stringify(service(data)));
  const list=async(project:string)=> (await ext(page,{op:'list',kind:'mcp',project})).entries[0];
  const {id}=await list(workspace);
  const chat=await send(page,workspace,'codex');
  const before=model.requests.length;
  model.delay(3000);
  const task=send(page,workspace,'codex',chat);
  await expect.poll(()=>model.requests.length).toBeGreaterThan(before);
  await ext(page,{op:'toggle',revision:1,id,project:workspace,harness:'codex',enabled:false});
  await expect.poll(async()=> (await list(workspace)).cells.codex.state,{timeout:2700}).toBe('pending');
  expect((await list(data)).cells.codex.enabled).toBe(true);
  await task;
  model.delay(0);
  await expect.poll(async()=> (await list(workspace)).cells.codex.state,{timeout:15000}).toBe('refreshed');
  await send(page,workspace,'codex',chat);
  expect(JSON.stringify(model.requests.at(-1)?.body.tools).includes('marker_managed')).toBe(false);
  await ext(page,{op:'toggle',revision:2,id,project:workspace,harness:'codex',enabled:null});
  await expect.poll(async()=> (await list(workspace)).cells.codex.enabled).toBe(true);
 }finally{await app.close();await model.close()}
});

test('English project menu retains the draft and discards unconfirmed local previews',async()=>{
 const {data,env,workspace}=await profile();
 const config=path.join(data,'settings.json');
 await atomicJson(config,{...JSON.parse(await readFile(config,'utf8')),language:'en',theme:'dark'});
 const source=path.join(data,'local-skill');
 await mkdir(source);
 await writeFile(path.join(source,'SKILL.md'),skill);
 await writeFile(path.join(source,'example.txt'),'local only');
 const app=await launchTauri(env);
 try{
  const page=await app.firstWindow();
  await page.evaluate(path=>window.entrotect!.createConversation(path,'codex'),workspace);
  await page.reload();
  const draft=page.getByRole('textbox',{name:'Task input'});
  await draft.fill('Draft for project A');
  const extensions=async(p:Record<string,unknown>)=>ext(page,{kind:'skill',...p});
  const [{token,files}]=await extensions({op:'preview',source:'local',path:source});
  expect(files).toContain('example.txt');
  await extensions({op:'discard',tokens:[token]});
  await expect(extensions({op:'commit',revision:0,items:[{token}]})).rejects.toThrow();
  expect((await extensions({op:'list'})).entries).toHaveLength(0);
  await page.locator('.project-group-header').first().click({button:'right',timeout:6000});
  await page.getByRole('button',{name:'Manage project extensions'}).click({timeout:5000});
  const panel=page.locator('.ext-page');
  await expect(panel.getByRole('combobox',{name:'Scope'})).toHaveValue(workspace,{timeout:5000});
  await panel.getByText('New skill',{exact:true}).first().click();
  await panel.locator('textarea').fill(skill);
  await page.screenshot({path:'.local/ext-en.png'});
  await page.getByText('Back to workspace',{exact:true}).first().click({timeout:6000});
  await expect(draft).toHaveValue('Draft for project A');
 }finally{await app.close()}
});

test('ZCode headless with a saved local provider advertises the managed skill and MCP',async()=>{
 const {env,data,workspace}=await profile();
 const model=await modelFixture({authorizeTurn:(_body,key)=>key==='local-headless-key'});
 const baseUrl=model.origin+'/v1';
 const home=path.join(data,'native-test-home','zcode');
 await mkdir(path.join(home,'.zcode','v2'),{recursive:true});
 await atomicJson(path.join(home,'.zcode','v2','provider_config.json'),{schemaVersion:1,config:{
    providerConfigRules:{providerRules:[{providerId:'saved',providerName:'Saved local provider',config:{
      group:'standard-personal',access:{type:'api-key',apiKey:'local-headless-key'},
      api:{type:'openai-chat-completions',baseUrl},personalModelIds:['GLM-5.3'],
    }}]},modelConfigRules:{providerModelRules:[],manualProviderModelRules:[]},
    defaultModelSelection:{providerId:'saved',modelId:'GLM-5.3'},
 }});
 const settings=path.join(data,'settings.json');
 await atomicJson(settings,{...JSON.parse(await readFile(settings,'utf8')),zcode:{home,model:'glm-5.3',authMode:'native-api',baseUrl}});
 const app=await launchTauri(env);
 try{
  const page=await app.firstWindow();
  await install(page,'skill',skill);
  await install(page,'mcp',JSON.stringify(service(data)));
  const id=await page.evaluate(async workspace=>(await window.entrotect!.createConversation(workspace,'zcode')).id,workspace);
  await send(page,workspace,'zcode',id);
  const wire=JSON.stringify(model.requests.map(r=>r.body));
  expect(wire.includes('entro-marker')).toBe(true);
  expect(wire.includes('marker_managed')).toBe(true);
  expect(await readFile(path.join(data,'mcp.log'),'utf8')).toContain('managed:tools/list');
 }finally{await app.close(); await model.close()}
});
