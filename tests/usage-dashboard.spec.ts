import { test, expect } from '@playwright/test';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { randomUUID } from 'node:crypto';
import path from 'node:path';
import { launchTauri } from './tauri-launch';
import { atomicJson } from './reference/store';

test('usage dashboard renders local logs in both themes and paginates',async()=>{
 await mkdir('.local/screenshots', {recursive:true});
 const root=await mkdtemp(path.resolve('.local/usage-dashboard-'));
 const id=randomUUID(), workspace=path.join(root,'demo'), directory=path.join(root,'conversations',id);
 await Promise.all([mkdir(workspace),mkdir(directory,{recursive:true})]);
 const now=Date.now();
 await atomicJson(path.join(root,'settings.json'),{defaultWorkspace:workspace,autoAppUpdate:false,startup:{followLast:false}});
 await atomicJson(path.join(root,'conversations.json'),[{id,title:'Dashboard fixture',workspace,modelId:'glm-5.3',harness:'zcode',updatedAt:now,createdAt:now,revision:1,state:'idle',bindings:{}}]);
 const bins=[22,19,17,13,9,7,6,2,0];
 const logs=Array.from({length:36},(_,i)=>{
  const harness=['zcode','kimi','opencode'][i%3], time=now-(bins[i%bins.length]+0.45)*3600000+i*1000;
  const provider=['智谱 Coding Plan','Kimi','DeepSeek'][i%3], model=['glm-5.3','kimi-k3','deepseek-flash'][i%3];
  const input=3925+i*1300, output=77+i*15, cached=Math.round(input*.8);
  const route={kind:'usage-route',harness,runSessionId:harness,provider,model,time:time-10000};
  const report=harness==='zcode'
   ? {harness,runSessionId:harness,time,frame:{method:'session/event',params:{type:'session.updated',payload:{
      type:'model_request_completed',requestId:String(i),attempt:1,durationMs:2800+i*10,timeToFirstTextMs:830+i,
      modelId:model,usage:{totalTokens:input+output,outputTokens:output,cacheReadTokens:cached}
     }}}}
   : {kind:'model-usage',harness,runSessionId:harness,reports:[{id:String(i),time,tokens:input+output,input,output,cached}]};
  return [route,report];
 }).flat().map(row=>JSON.stringify(row)).join('\n')+'\n';
 await writeFile(path.join(directory,'native.jsonl'),logs);
 const app=await launchTauri({...process.env,ENTROTECT_DATA_DIR:root});
 try {
  const page=await app.firstWindow();
  const open=page.getByRole('button',{name:'设置与连接',exact:true});
  const settings=page.getByRole('dialog',{name:'设置与连接',exact:true});
  await open.click();
  await settings.getByRole('button',{name:'用量',exact:true}).click();
  const dashboard=settings.getByRole('region',{name:'用量统计',exact:true});
  await dashboard.getByRole('combobox',{name:'时间范围'}).selectOption('24h');
  await expect(dashboard.locator('.usage-table tbody tr')).toHaveCount(15);
  await expect(dashboard.getByRole('button',{name:'请求数 36'})).toBeVisible();
  await expect(dashboard.getByRole('img', {name:'总 Token · 按小时'})).toBeVisible();
  await page.screenshot({path:'.local/screenshots/usage-dashboard-light.png'});
  await dashboard.getByRole('button',{name:'下一页'}).click({timeout:10000});
  await expect(dashboard.getByText('2 / 3')).toBeVisible();
  await dashboard.getByRole('button',{name:'下一页'}).click({timeout:10000});
  await expect(dashboard.locator('.usage-table tbody tr')).toHaveCount(6);
  await settings.getByRole('button',{name:'外观',exact:true}).click();
  await settings.getByRole('button',{name:/^月之暗面/}).click();
  await settings.getByRole('button',{name:'用量',exact:true}).click();
  await dashboard.getByRole('combobox',{name:'时间范围'}).selectOption('24h');
  await expect(dashboard.getByRole('button',{name:'请求数 36'})).toBeVisible();
  await page.screenshot({path:'.local/screenshots/usage-dashboard-dark.png'});
  const provider=dashboard.getByRole('combobox',{name:'供应商',exact:true});
  await provider.selectOption('智谱 Coding Plan');
  await expect(dashboard.getByRole('button',{name:'请求数 12'})).toBeVisible();
  await expect(dashboard.locator('.usage-table tbody tr')).toHaveCount(12);
  await expect(dashboard.locator('.usage-table tbody tr').first()).toContainText(/0\.\d{2} s/);
 }finally{await app.close()}
});
