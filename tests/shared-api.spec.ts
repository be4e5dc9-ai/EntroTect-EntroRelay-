import { expect, test } from '@playwright/test';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { ModelReply, modelRequest } from './reference/model-api-wire';
import { modelApiUrl } from './reference/model-api-relay';
import { standaloneApiCredentials } from './reference/native-providers';
import { atomicJson } from './reference/store';
import { apiProtocols, harnesses, type ApiEndpoint, type ApiProtocol, type Harness, type LaunchConfig } from '../shared/types';
import { modelFixture } from './fixture-server';
import { launchTauri } from './tauri-launch';

test.use({ actionTimeout: 10_000 });

type SavedConnection = ApiEndpoint & { key: string };

const nativeProtocols = {
  deepseek: 'messages',
  zcode: 'chat-completions',
  kimi: 'chat-completions',
  opencode: 'messages',
  codex: 'responses',
} as const satisfies Record<Harness, ApiProtocol>;

async function writeStandaloneProfiles(root: string, connections: Record<Harness, SavedConnection>) {
  const home = (engine: Harness) => path.join(root, engine);
  const xdg = path.join(root, 'config');
  const { deepseek, zcode, kimi, opencode, codex } = connections;
  const json = (value: object) => JSON.stringify(value, null, 2) + '\n';
  const files = new Map([
    [path.join(home('deepseek'), '.credentials.yaml'), `version: 1\nrefs:\n  DEEPSEEK_API_KEY: ${deepseek.key}\n`],
    [path.join(home('deepseek'), 'settings.yaml'),
      `llm-deepseek:\n  baseURL: ${deepseek.baseUrl}\n  models:\n    - id: ${deepseek.model}\n`],
    [path.join(home('zcode'), '.zcode', 'v2', 'provider_config.json'), json({ schemaVersion: 1, config: {
      providerConfigRules: { providerRules: [{ providerId: 'fixture', config: {
        group: 'standard-personal', access: { type: 'api-key', apiKey: zcode.key },
        api: { type: `openai-${zcode.protocol}`, baseUrl: zcode.baseUrl }, personalModelIds: [zcode.model],
      } }] }, defaultModelSelection: { providerId: 'fixture', modelId: zcode.model },
    } })],
    [path.join(home('kimi'), 'config.toml'), [
      'default_model = "fixture"', '[providers.fixture]', 'type = "openai"', `base_url = "${kimi.baseUrl}"`,
      `api_key = "${kimi.key}"`, '[models.fixture]', 'provider = "fixture"', `model = "${kimi.model}"`, 'max_context_size = 32768',
    ].join('\n')],
    [path.join(home('opencode'), 'auth.json'), json({ fixture: { type: 'api', key: opencode.key } })],
    [path.join(xdg, 'opencode', 'opencode.json'), json({ model: `fixture/${opencode.model}`, provider: {
      fixture: { options: { baseURL: opencode.baseUrl }, npm: '@ai-sdk/anthropic', models: { [opencode.model]: { name: 'Standalone model' } } },
    } })],
    [path.join(home('codex'), 'auth.json'), json({ auth_mode: 'apikey', OPENAI_API_KEY: codex.key })],
    [path.join(home('codex'), 'config.toml'), [
      `model = "${codex.model}"`, 'model_provider = "fixture"', '[model_providers.fixture]',
      `base_url = "${codex.baseUrl}"`, 'wire_api = "responses"',
    ].join('\n')],
  ]);
  await Promise.all([...files].map(async ([file, value]) => {
    await mkdir(path.dirname(file), { recursive: true });
    await writeFile(file, value);
  }));
  return { home, xdg, files };
}

test('translated API requests and streams keep tool calls, results, reasoning, and usage', () => {
  const schema = { type: 'object', properties: { path: { type: 'string' } }, required: ['path'] };
  const messages = {
    system: 'Be precise.', stream: true,
    messages: [{ role: 'user', content: 'Open a file' }, { role: 'assistant', content: [
      { type: 'text', text: 'Reading it now' }, { type: 'tool_use', id: 'call_shared', name: 'read', input: { path: 'notes.txt' } },
    ] }, { role: 'user', content: [{ type: 'tool_result', tool_use_id: 'call_shared', content: 'file contents' }] }],
    tools: [{ name: 'read', input_schema: schema }],
  };
  const chat = modelRequest(messages, 'messages', 'chat-completions', 'shared-model', false).body;
  const responses = modelRequest(messages, 'messages', 'responses', 'shared-model', false).body;
  const samples = { messages, responses, 'chat-completions': chat };
  for (const from of apiProtocols) for (const to of apiProtocols) {
    const { body } = modelRequest(samples[from], from, to, 'shared-model', false);
    const wire = JSON.stringify(body);
    expect(wire, `${from} → ${to}`).toContain('Reading it now');
    expect(wire).toContain('call_shared');
    expect(wire).toContain('file contents');
    expect(wire).toContain('notes.txt');
  }
  const stream: Record<ApiProtocol, Record<string, unknown>[]> = {
    'chat-completions': [
      { choices: [{ delta: { reasoning_content: 'Check the path' } }] },
      { choices: [{ delta: { content: 'Reading it now', tool_calls: [{ index: 0, id: 'call_shared', function: { name: 'read', arguments: '{"path":' } }] } }] },
      { choices: [{ delta: { tool_calls: [{ index: 0, function: { arguments: '"notes.txt"}' } }] }, finish_reason: 'tool_calls' }], usage: { prompt_tokens: 30, completion_tokens: 7 } },
    ],
    messages: [
      { type: 'message_start', message: { usage: { input_tokens: 30 } } },
      { type: 'content_block_delta', index: 0, delta: { type: 'thinking_delta', thinking: 'Check the path' } },
      { type: 'content_block_delta', index: 1, delta: { type: 'text_delta', text: 'Reading it now' } },
      { type: 'content_block_start', index: 2, content_block: { type: 'tool_use', id: 'call_shared', name: 'read', input: {} } },
      { type: 'content_block_delta', index: 2, delta: { type: 'input_json_delta', partial_json: '{"path":"notes.txt"}' } },
      { type: 'message_delta', delta: { stop_reason: 'tool_use' }, usage: { output_tokens: 7 } },
    ],
    responses: [
      { type: 'response.reasoning_summary_text.delta', output_index: 0, delta: 'Check the path' },
      { type: 'response.output_text.delta', output_index: 1, delta: 'Reading it now' },
      { type: 'response.output_item.added', output_index: 2, item: { type: 'function_call', call_id: 'call_shared', name: 'read', arguments: '' } },
      { type: 'response.function_call_arguments.delta', output_index: 2, delta: '{"path":"notes.txt"}' },
      { type: 'response.completed', response: { usage: { input_tokens: 30, output_tokens: 7 } } },
    ],
  };
  for (const from of apiProtocols) for (const to of apiProtocols) {
    const events: string[] = [];
    const reply = new ModelReply(to, 'shared-model', [], (event, body) => events.push(`${event} ${JSON.stringify(body)}`));
    for (const frame of stream[from]) reply.stream(frame, from);
    const body = JSON.stringify(reply.finish());
    for (const part of ['Reading it now', 'Check the path', 'call_shared', 'notes.txt', '30', '7']) expect(body, `${from} → ${to}`).toContain(part);
    expect(events.join('\n')).toContain('notes.txt');
  }
  expect(modelApiUrl({ baseUrl: 'https://example.invalid/plan/v4?api-version=2', protocol: 'chat-completions' }).href)
    .toBe('https://example.invalid/plan/v4/chat/completions?api-version=2');
  expect(modelApiUrl({ baseUrl: 'https://example.invalid/anthropic', protocol: 'messages' }).pathname).toBe('/anthropic/v1/messages');
  expect(modelApiUrl({ baseUrl: 'https://example.invalid/v1/responses', protocol: 'responses' }, true).pathname).toBe('/v1/responses/compact');
});

test('DeepSeek tool follow-ups preserve thinking when converting API protocols', () => {
  const model = 'deepseek-flash';
  const reply = new ModelReply('responses', model, []);
  reply.stream({ type: 'response.reasoning_text.delta', output_index: 0, delta: 'Look up the current path.' }, 'responses');
  reply.stream({ type: 'response.output_item.done', output_index: 1, item: {
    type: 'function_call', call_id: 'call_read', name: 'read', arguments: '{"path":"a.txt"}',
  } }, 'responses');
  const input = { reasoning: { effort: 'ultra' }, input: [{ role: 'user', content: 'Read the file' },
    ...reply.finish().output, { type: 'function_call_output', call_id: 'call_read', output: 'File content' }] };
  const chat = modelRequest(input, 'responses', 'chat-completions', model, false).body;
  expect(chat).toMatchObject({ reasoning_effort: 'max', thinking: { type: 'enabled' }, messages: [
    { role: 'user' }, { role: 'assistant', reasoning_content: 'Look up the current path.', tool_calls: [{ id: 'call_read' }] },
    { role: 'tool', tool_call_id: 'call_read' },
  ] });
  const messages = modelRequest(chat, 'chat-completions', 'messages', model, false).body;
  expect(messages.messages[1].content[0]).toEqual({ type: 'thinking', thinking: 'Look up the current path.' });
  const responses = modelRequest(messages, 'messages', 'responses', model, false).body;
  expect(responses.input[1]).toMatchObject({ type: 'reasoning', content: [{ type: 'reasoning_text', text: 'Look up the current path.' }] });
  const generic = modelRequest(input, 'responses', 'chat-completions', 'generic-chat', false).body;
  expect(generic.messages[1]).not.toHaveProperty('reasoning_content');
});

test('reads API credentials, models, and protocols from all five standalone formats', async () => {
  await mkdir('.local', { recursive: true });
  const root = await mkdtemp(path.resolve('.local/shared-native-formats-'));
  const model = 'standalone-model';
  const key = 'fixture-standalone-only';
  const url = 'https://provider.example.invalid/api';
  const connections = Object.fromEntries(harnesses.map(engine => [engine, {
    key, model, baseUrl: url, protocol: engine === 'zcode' ? 'responses' : nativeProtocols[engine],
  }])) as Record<Harness, SavedConnection>;
  const { home, xdg } = await writeStandaloneProfiles(root, connections);
  const config = (engine: Harness): LaunchConfig => ({
    home: home(engine), model, args: [], executable: '', provider: '', authMode: 'native-api', baseUrl: '',
  });

  const previousXdg = process.env.XDG_CONFIG_HOME;
  const previousConfig = process.env.OPENCODE_CONFIG;
  process.env.XDG_CONFIG_HOME = xdg;
  delete process.env.OPENCODE_CONFIG;
  try {
    for (const engine of harnesses) {
      expect(await standaloneApiCredentials(engine, config(engine))).toEqual(connections[engine]);
    }
  } finally {
    if (previousXdg === undefined) delete process.env.XDG_CONFIG_HOME;
    else process.env.XDG_CONFIG_HOME = previousXdg;
    if (previousConfig !== undefined) process.env.OPENCODE_CONFIG = previousConfig;
  }
});

test('saved API providers route the same model across all five Harnesses', async () => {
  test.setTimeout(300_000);
  await mkdir('.local', { recursive: true });
  const data = await mkdtemp(path.resolve('.local/shared-api-'));
  const workspace = path.join(data, 'project');
  const model = 'standalone-model-deepseek';
  const responsesModel = 'shared-responses-fixture';
  const appKey = 'shared-app-fixture-only';
  const authorize = (expectedKey: string, expectedModel: string) => (body: unknown, key?: string) =>
    key === expectedKey && (body as { model?: string })?.model === expectedModel;
  const application = await modelFixture({ protocol: 'chat-completions', cachedInput: 20, authorizeTurn: authorize(appKey, model) });
  const providers = new Map<Harness, { fixture: Awaited<ReturnType<typeof modelFixture>>; connection: SavedConnection }>();
  let app: Awaited<ReturnType<typeof launchTauri>> | undefined;
  try {
    for (const engine of harnesses) {
      const protocol = nativeProtocols[engine];
      const key = `standalone-test-key-${engine}`;
      const defaultModel = `standalone-model-${engine}`;
      const fixture = await modelFixture({ protocol,
        authorizeTurn: authorize(key, engine === 'codex' ? responsesModel : defaultModel) });
      const baseUrl = protocol === 'messages' ? fixture.origin : fixture.origin + '/v1';
      providers.set(engine, { fixture, connection: { key, model: defaultModel, protocol, baseUrl } });
    }
    const connections = Object.fromEntries([...providers].map(([engine, { connection }]) => [engine, connection])) as Record<Harness, SavedConnection>;
    const { home, xdg, files } = await writeStandaloneProfiles(path.join(data, 'standalone'), connections);
    await Promise.all([mkdir(workspace), mkdir('.local/screenshots', { recursive: true })]);
    await atomicJson(path.join(data, 'settings.json'), {
      defaultWorkspace: workspace, deepseek: { home: home('deepseek') }, zcode: { home: home('zcode') },
      agents: { kimi: { home: home('kimi') }, opencode: { home: home('opencode') }, codex: { home: home('codex') } },
      startup: { followLast: false }, autoAppUpdate: false,
    });
    app = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data, NO_PROXY: '127.0.0.1', OPENCODE_DISABLE_MODELS_FETCH: 'true',
      OPENCODE_CONFIG: path.join(xdg, 'opencode', 'opencode.json'), OPENCODE_CONFIG_DIR: path.join(xdg, 'opencode'),
      NODE_USE_ENV_PROXY: '1', HTTP_PROXY: 'http://127.0.0.1:1', HTTPS_PROXY: 'http://127.0.0.1:1',
      XDG_CONFIG_HOME: xdg, XDG_CACHE_HOME: path.join(data, 'xdg-cache'), XDG_STATE_HOME: path.join(data, 'xdg-state') });
    const page = await app.firstWindow();
    await page.getByRole('button', { name: '设置与连接', exact: true }).click();
    await page.getByRole('navigation', { name: '设置导航' }).getByRole('button', { name: 'API 供应商', exact: true }).click();
    const appSettings = page.getByRole('region', { name: '供应商设置', exact: true });
    const savedProviders = async () => (await page.evaluate(() => window.entrotect!.bootstrap())).settings.apiProviders ?? [];
    await page.getByRole('button', { name: '添加供应商', exact: true }).click();
    await appSettings.getByLabel('供应商预设').selectOption('');
    await appSettings.getByLabel('供应商名称').fill('Fixture API');
    await appSettings.getByLabel('API Key', { exact: true }).fill(appKey);
    await appSettings.getByLabel('API 地址', { exact: true }).fill(`${application.origin}/v1`);
    await appSettings.getByLabel('默认模型', { exact: true }).fill(model);
    await appSettings.getByRole('button', { name: '保存供应商', exact: true }).click();
    await expect(appSettings).toBeHidden();
    const idForSource = new Map<string,string>();
    const entry = (await savedProviders()).find(provider => provider.name === 'Fixture API');
    expect(entry).toBeDefined();
    idForSource.set('APP', entry!.id);
    const nativeSettings = page.getByRole('region', { name: '从独立 Harness 导入', exact: true });
    for (const [source, { fixture }] of providers) {
      await page.getByRole('button', { name: '从独立 Harness 导入', exact: true }).click();
      await nativeSettings.getByRole('combobox', { name: '独立 Harness' }).selectOption(source);
      if (source === 'codex') await nativeSettings.getByLabel('默认模型', { exact: true }).fill(responsesModel);
      await nativeSettings.getByRole('button', { name: '导入 API Key', exact: true }).click();
      await expect(nativeSettings).toBeHidden();
      const entry = (await savedProviders()).find(provider => new URL(provider.baseUrl).origin === fixture.origin);
      expect(entry).toBeDefined();
      idForSource.set(source, entry!.id);
    }
    expect(await savedProviders()).toHaveLength(6);
    await page.screenshot({ path: '.local/screenshots/api-provider-imports.png' });
    await page.getByRole('button', { name: '返回工作区', exact: true }).click();
    await page.reload();
    await page.getByRole('button', { name: '选择模型', exact: true }).click();
    const picker = page.getByRole('dialog', { name: '选择模型', exact: true });
    const rail = picker.getByRole('navigation', { name: '模型供应商' });
    await expect(rail.getByRole('button')).toHaveCount(7);
    await picker.getByRole('textbox', { name: '搜索模型' }).fill(model);
    await expect(picker.locator('.model-choice')).toHaveCount(2);
    await expect(picker.locator('.model-choice-source')).toHaveText(['Fixture API', new URL(providers.get('deepseek')!.fixture.origin).host]);
    await page.keyboard.press('Escape');

    const chats = new Map<Harness, string>();
    async function turns(server: typeof application, label: string, expected: ApiEndpoint, previous?: string) {
      for (const harness of harnesses) {
        const prompt = `SHARED-${label}-${harness}`;
        const reply = `REPLY-${label}-${harness}`;
        server.reply(reply);
        const selection = `api:${idForSource.get(label)}:${expected.model}`;
        const id = await page.evaluate(async ({ workspace, harness, prompt, id, selection }) => {
          const api = window.entrotect!;
          const chat = id ?? (await api.createConversation(workspace, harness)).id;
          await api.selectModel(chat, selection);
          await api.send(chat, prompt);
          return chat;
        }, { workspace, harness, prompt, id: chats.get(harness), selection }).catch(error => { throw new Error(`${label} ${harness}: ${error.message}`); });
        chats.set(harness, id);
        await expect.poll(async () => {
          const { conversation, items } = await page.evaluate(id => window.entrotect!.loadConversation(id), id);
          if (conversation.error) throw new Error(`${label} ${harness}: ${conversation.error}`);
          return conversation.harness === harness && conversation.modelId === selection && Boolean(conversation.bindings[harness]?.sessionId) &&
            conversation.state === 'idle' && items.some(item => item.kind === 'assistant' && item.text.includes(reply));
        }, { timeout: 45_000, message: `${label} ${harness} should finish through the shared connection` }).toBe(true);
        if (label === 'APP') {
          const metrics = await page.evaluate(async id => {
            const { conversation } = await window.entrotect!.loadConversation(id);
            return conversation.turnMetrics;
          }, id);
          expect(metrics?.tokensPerSecond, harness).toBeGreaterThan(0);
          expect(metrics?.cacheHitPercent, harness).toBe(25);
        }
        const request = server.requests.find(({ body }) => JSON.stringify(body).includes(prompt));
        const endpoint = expected.protocol === 'chat-completions' ? 'chat/completions' : expected.protocol;
        expect(request?.path, `${label} → ${harness}`).toBe(`/v1/${endpoint}`);
        expect(request?.body.model).toBe(expected.model);
        if (previous) expect(JSON.stringify(request?.body)).toContain(`SHARED-${previous}-${harness}`);
      }
    }
    await turns(application, 'APP', { model, protocol: 'chat-completions', baseUrl: application.origin });
    let previous = 'APP';
    for (const [source, { fixture, connection }] of providers) {
      await test.step(`${source} provider → all five Harnesses`, async () => {
        const expectedModel = source === 'codex' ? responsesModel : connection.model;
        await turns(fixture, source, { ...connection, model: expectedModel }, previous);
      });
      previous = source;
    }

    for (const [file, expected] of files) expect(await readFile(file, 'utf8'), path.basename(file)).toBe(expected);
    const settings = await readFile(path.join(data, 'settings.json'), 'utf8');
    expect(settings).not.toContain(appKey);
    for (const { connection } of providers.values()) expect(settings).not.toContain(connection.key);
    expect(Object.keys(JSON.parse(await readFile(path.join(data, 'credentials.v2.json'), 'utf8'))).sort())
      .toEqual([...idForSource.values()].map(id => `provider:${id}`).sort());
  } finally {
    await app?.close();
    await Promise.all([application.close(), ...[...providers.values()].map(({ fixture }) => fixture.close())]);
  }
});
