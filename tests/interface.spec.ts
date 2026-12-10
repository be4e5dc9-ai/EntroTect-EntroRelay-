import { chooseModel } from './model-picker';
import {test,expect} from '@playwright/test';
import path from 'node:path';
import {launchTauri} from './tauri-launch';
import { mkdir, writeFile } from 'node:fs/promises';
import { atomicJson } from './reference/store';
test('Tauri interface keeps model and Harness choices independent and exposes credential sources',async()=>{
 const desktop=await launchTauri({...process.env,ENTROTECT_DATA_DIR:path.resolve('.local',`tauri-ui-${Date.now()}`)});
 try {
  const page=await desktop.firstWindow();
  await expect(page.getByRole('heading',{name:'想法，从这里展开。'})).toBeVisible();
  await page.screenshot({path:'.local/screenshots/desktop-tauri.png'});
  const model=page.getByRole('button',{name:'选择模型',exact:true});
  const harness=page.getByRole('combobox',{name:'选择 Harness',exact:true});
  await harness.click();
  await expect.poll(()=>harness.evaluate(element=>element.matches(':open'))).toBe(true);
  const current=harness.getByRole('option',{name:'DeepSeek Harness',exact:true});
  await expect(harness.getByRole('option')).toHaveCount(5);
  await expect(current).toHaveCSS('background-color','rgb(250, 238, 244)');
  const optionBox=(await current.boundingBox())!;
  const triggerBox=(await harness.boundingBox())!;
  expect(optionBox.y+optionBox.height).toBeLessThan(triggerBox.y);
  await page.keyboard.press('Escape');
  await expect(harness).toHaveValue('deepseek');
  await expect.poll(()=>harness.evaluate(element=>element.matches(':open'))).toBe(false);
  await model.click();
  const picker=page.getByRole('dialog',{name:'选择模型'});
  const supplierRail=picker.getByRole('navigation', {name:'模型供应商'});
  await expect(supplierRail.getByRole('button')).toHaveCount(1);
  await expect(picker.getByRole('button',{name:'账号登录',exact:true})).toHaveAttribute('aria-pressed','true');
  await picker.getByRole('button',{name:'管理 API 供应商'}).click();
  const settings=page.getByRole('dialog',{name:'设置与连接'});
  await expect(settings.getByRole('heading',{name:'API 供应商'})).toBeVisible();
  await settings.getByRole('button',{name:'添加供应商'}).click();
  const editor=settings.getByRole('region',{name:'供应商设置'});
  await expect(editor.getByLabel('供应商预设').locator('option')).toHaveCount(18);
  await editor.getByLabel('供应商预设').selectOption('openai');
  await editor.getByLabel('API Key',{exact:true}).fill('test-interface-supplier-key');
  await editor.getByRole('button',{name:'保存供应商'}).click();
  const saved=settings.getByRole('region',{name:'已保存供应商'});
  await expect(saved.getByRole('button',{name:/OpenAI/})).toBeVisible();
  await expect(editor).toBeHidden();
  const inserted=(await page.evaluate(()=>window.entrotect!.bootstrap())).settings.apiProviders![0];
  expect(inserted).toMatchObject({name:'OpenAI',protocol:'responses',baseUrl:'https://api.openai.com/v1'});
  expect((await page.evaluate(()=>window.entrotect!.bootstrap())).settings).not.toHaveProperty('providerKeys');
  const apiModel=`api:${inserted.id}:${inserted.model}`;
  await page.screenshot({path:'.local/screenshots/api-provider-settings.png'});
  await settings.getByRole('button',{name:'返回工作区'}).click();
  await model.click();
  await expect(supplierRail.getByRole('button')).toHaveCount(2);
  await supplierRail.getByRole('button',{name:'OpenAI',exact:true}).click();
  const entry=picker.locator('.model-row').filter({has:page.locator(`.model-choice[data-model="${apiModel}"]`)});
  await entry.hover();
  await picker.screenshot({path:'.local/screenshots/model-picker.png', animations:'disabled'});
  await entry.getByRole('button',{name:'收藏模型',exact:true}).click();
  await supplierRail.getByRole('button',{name:'收藏',exact:true}).click();
  await expect(picker.locator('.model-choice')).toHaveCount(1);
  await page.keyboard.press('Escape');
  await expect.poll(()=>page.evaluate(async ()=>(await window.entrotect!.bootstrap()).workbench?.favoriteModels)).toEqual([apiModel]);
  await page.reload();
  await model.click();
  await supplierRail.getByRole('button',{name:'收藏',exact:true}).click();
  await expect(picker.locator('.model-choice')).toHaveAttribute('data-model',apiModel);
  await picker.getByRole('button',{name:'取消收藏'}).click();
  await expect(picker.getByText('暂无收藏模型')).toBeVisible();
  await page.keyboard.press('Escape');
  await model.press('Space');
  await page.getByRole('textbox', {name: '搜索模型'}).fill(inserted.model);
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await expect(model).toHaveAttribute('data-model', apiModel);
  await expect(page.locator('.active-harness')).toHaveText('DeepSeek Harness');
  for (const [id, name] of [['zcode','ZCode'], ['kimi', 'Kimi Code'], ['opencode', 'OpenCode'], ['codex', 'Codex']]) {
    await harness.selectOption(id);
    await expect(page.locator('.active-harness')).toHaveText(name);
    await expect(model).toHaveAttribute('data-model', apiModel);
  }
  await chooseModel(page,'login:codex:');
  await expect(harness).toHaveValue('codex');
  await harness.selectOption('deepseek');
  await expect(model).toHaveAttribute('data-model', 'login:deepseek:');
  expect(await page.evaluate(async ()=>(await window.entrotect!.bootstrap()).conversations)).toHaveLength(0);
  await page.getByRole('button',{name:/设置与连接/}).click();
  const nav=page.getByRole('navigation',{name:'设置导航'});
  await nav.getByRole('button',{name:'外观',exact:true}).click();
  await page.getByRole('button',{name:/^月之暗面/}).click();
  await nav.getByRole('button',{name:'用量',exact:true}).click();
  await page.locator('[aria-label="用量来源"]').getByRole('button',{name:'GLM / ZCode'}).click();
  const region=page.getByRole('combobox',{name:'查询区域'});
  await region.click();
  await expect.poll(()=>region.evaluate(element=>element.matches(':open'))).toBe(true);
  await expect(region.getByRole('option',{name:'Z.ai 国际版'})).toHaveCSS('background-color','rgb(30, 30, 30)');
  await page.keyboard.press('Escape');
  await expect(region).toBeVisible();
  await expect.poll(()=>region.evaluate(element=>element.matches(':open'))).toBe(false);
  await nav.getByRole('button',{name:'DeepSeek',exact:true}).click();
  const modes=page.getByRole('group',{name:'连接方式'});
  await expect(modes.getByRole('button')).toHaveText(['账号登录','API Key']);
  await modes.getByRole('button',{name:'API Key',exact:true}).click();
  await expect(page.getByLabel('默认供应商')).toHaveValue(inserted.id);
  await page.getByRole('button',{name:'保存连接',exact:true}).click();
  await expect(page.locator('.settings-modal')).toBeHidden();
  const boot=await page.evaluate(()=>window.entrotect!.bootstrap());
  expect(boot.settings.deepseek).toMatchObject({authMode:'api',apiProviderId:inserted.id});
  expect(boot.settings.zcode.authMode).toBe('login');
 }finally{await desktop.close();}
});

test('native model groups update the reasoning picker and the slash command menu', async () => {
 const executable = process.env.ENTROTECT_TEST_KIMI;
 test.skip(!executable, 'Set ENTROTECT_TEST_KIMI to the Kimi Code native entry');
 const root = path.resolve('.local', `native-options-ui-${Date.now()}`), workspace = path.join(root, 'project'), home = path.join(root, 'kimi');
 await Promise.all([mkdir(workspace, { recursive: true }), mkdir(home, { recursive: true })]);
 await writeFile(path.join(home, 'config.toml'), [
  'default_model="think"', '[providers.fixture]', 'type="openai"', 'base_url="http://127.0.0.1:9/v1"', 'oauth={storage="file",key="oauth/fixture",oauth_host="http://127.0.0.1:9"}',
  '[models.think]', 'provider="fixture"', 'model="think"', 'max_context_size=32768', 'capabilities=["thinking"]', 'support_efforts=["low","high"]',
  '[models.plain]', 'provider="fixture"', 'model="plain"', 'max_context_size=32768',
 ].join('\n'));
 await atomicJson(path.join(home,'credentials','fixture.json'),{
  access_token:'fixture-account', refresh_token:'test-refresh', expires_in:3600,
  expires_at:Math.floor(Date.now()/1000)+3600, token_type:'Bearer',
 });
 await atomicJson(path.join(root, 'settings.json'), { defaultWorkspace: workspace, agents: { kimi: { executable, home,authMode:'login' } } });
 const desktop = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: root });
 try {
  const page = await desktop.firstWindow();
  const models = page.getByRole('button', { name: '选择模型', exact: true });
  await page.getByRole('combobox', { name: '选择 Harness', exact: true }).selectOption('kimi');
  await models.focus();
  await chooseModel(page, 'login:kimi:think');
  await expect(page.locator('.active-harness')).toHaveText('Kimi Code');
  const thinking = page.getByRole('button', { name: /^选择思考强度/ });
  await thinking.click();
  await expect(page.getByRole('slider', { name: '思考强度', exact: true })).toHaveAccessibleDescription(/auto、off、low、high/);
  await page.keyboard.press('Escape');
  await chooseModel(page, 'login:kimi:plain');
  await expect(thinking).toHaveCount(0);
  const input = page.getByRole('textbox', { name: '任务输入' });
  await input.fill('/');
  await expect(page.getByRole('option', { name: /\/help/ })).toBeVisible();
  await page.getByRole('option', { name: /\/help/ }).click();
  await expect(input).toHaveValue('/help');
  await page.getByRole('button', { name: '发送任务', exact: true }).click();
  await expect(page.locator('.message.assistant')).toContainText('/status');
 } finally { await desktop.close(); }
});
