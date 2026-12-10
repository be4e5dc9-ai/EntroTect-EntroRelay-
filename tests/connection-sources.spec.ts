import { expect, test } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { defaultAgentConnection } from './reference/settings';
import { atomicJson } from './reference/store';
import { zcodeNativeProfile } from './reference/native-providers';
import type { AuthMode, Harness, LaunchConfig } from '../shared/types';
import { modelFixture } from './fixture-server';
import { launchTauri } from './tauri-launch';

async function profile() {
  await mkdir('.local', { recursive: true });
  return mkdtemp(path.resolve('.local/connection-sources-'));
}

async function codexTls(dir: string) {
  // Codex workspace discovery requires HTTPS. The optional test CA is only
  // passed to the fixture process and never installed into Windows.
  const openssl = process.env.ENTROTECT_TEST_OPENSSL;
  if (!openssl) return;
  await mkdir(dir);
  const run = (args: string[]) => execFileSync(openssl, args, { cwd: dir, stdio: 'pipe', windowsHide: true });
  run(['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-keyout', 'ca.key', '-out', 'ca.pem', '-days', '1', '-subj', '/CN=EntroTect test CA']);
  run(['req', '-newkey', 'rsa:2048', '-nodes', '-keyout', 'server.key', '-out', 'server.csr', '-subj', '/CN=127.0.0.1']);
  await writeFile(path.join(dir, 'tls.cnf'), 'subjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n');
  run(['x509', '-req', '-in', 'server.csr', '-CA', 'ca.pem', '-CAkey', 'ca.key', '-set_serial', '1', '-out', 'server.pem', '-days', '1', '-extfile', 'tls.cnf']);
  return { ca: path.join(dir, 'ca.pem'), key: await readFile(path.join(dir, 'server.key')), cert: await readFile(path.join(dir, 'server.pem')) };
}

test('every Harness settings page offers account login and API Key', async () => {
  const data = await profile();
  await atomicJson(path.join(data, 'settings.json'), { defaultWorkspace: data, startup: { followLast: false }, autoAppUpdate: false });
  const app = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data });
  try {
    const page = await app.firstWindow();
    await page.getByRole('button', { name: '设置与连接', exact: true }).click();
    const navigation = page.getByRole('navigation', { name: '设置导航' });
    const modes = page.getByRole('group', { name: '连接方式' });
    for (const name of ['DeepSeek', 'GLM / ZCode', 'Kimi Code', 'OpenCode', 'Codex']) {
      await navigation.getByRole('button', { name, exact: true }).click();
      await expect(modes.getByRole('button')).toHaveText(['账号登录', 'API Key']);
      await expect(modes.getByRole('button', { name: 'API Key', exact: true })).toBeDisabled();
      await modes.getByRole('button', { name: '账号登录', exact: true }).click();
      await expect(page.getByLabel('Provider ID', { exact: true })).toHaveCount(0);
      await expect(page.getByRole('button', { name: '管理 API 供应商' })).toBeVisible();
    }
    await page.getByRole('button', { name: '保存连接', exact: true }).click();
    await expect(page.getByRole('dialog', { name: '设置与连接' })).toBeHidden();
    const boot = await page.evaluate(() => window.entrotect!.bootstrap());
    expect([boot.settings.deepseek, boot.settings.zcode, ...Object.values(boot.settings.agents ?? {})]
      .map(connection => connection.authMode)).toEqual(Array(5).fill('login'));
  } finally { await app.close(); }
});

test('the five native API key routes use saved keys from their own Harnesses', async () => {
  test.setTimeout(120_000);
  const data = await profile();
  let expected = '';
  const fixture = await modelFixture({ authorizeTurn: (_body, key) => key === expected });
  const accountId = 'fixture-codex-account';
  const tls = await codexTls(path.join(data, 'tls'));
  const accountFixture = tls && await modelFixture({ tls, codexWorkspace: accountId, authorizeTurn: (_body, key) => key === expected });
  const workspace = path.join(data, 'project');
  const dsh = path.join(data, 'dsh'), zcode = path.join(data, 'zcode'), kimi = path.join(data, 'kimi');
  const codex = path.join(data, 'codex'), opencode = path.join(data, 'opencode');
  const baseUrl = fixture.origin + '/v1';
  const profileDir = path.join(zcode, '.zcode', 'v2');
  await Promise.all([workspace, dsh, profileDir, kimi, codex, opencode].map(directory => mkdir(directory, { recursive: true })));
  const nativeKey = (harness: Harness) => `native-fixture-${harness}`;
  const dshFile = path.join(dsh, '.credentials.yaml');
  await writeFile(dshFile, `version: 1\nrefs:\n  DEEPSEEK_API_KEY: ${nativeKey('deepseek')}\n`, { mode: 0o600 });
  await atomicJson(path.join(profileDir, 'provider_config.json'), { schemaVersion: 1, config: {
    providerConfigRules: { providerRules: [{ providerId: 'saved', providerName: 'Saved ZCode provider', config: {
      group: 'standard-personal', access: { type: 'api-key', apiKey: nativeKey('zcode') },
      api: { type: 'openai-chat-completions', baseUrl }, personalModelIds: ['GLM-5.3'],
    } }] }, modelConfigRules: { providerModelRules: [], manualProviderModelRules: [] },
    defaultModelSelection: { providerId: 'saved', modelId: 'GLM-5.3' },
  } });
  const kimiSource = [
    'default_model = "account"', '[providers.account]', 'type = "openai"', `base_url = "${baseUrl}"`,
    `oauth = { storage = "file", key = "oauth/mixed", oauth_host = "${fixture.origin}" }`,
    '[providers.saved]', 'type = "openai"', `base_url = "${baseUrl}"`, `api_key = "${nativeKey('kimi')}"`,
    '[models.account]', 'provider = "account"', 'model = "account"', 'max_context_size = 32768',
    '[models.saved]', 'provider = "saved"', 'model = "saved"', 'max_context_size = 32768',
  ].join('\n');
  await writeFile(path.join(kimi, 'config.toml'), kimiSource);
  await atomicJson(path.join(kimi, 'credentials', 'mixed.json'), { access_token: 'native-kimi-account', refresh_token: 'fixture-refresh',
    expires_at: Math.floor(Date.now() / 1_000) + 3600, expires_in: 3600, token_type: 'Bearer' });
  const openCodeAuth = { saved: { type: 'api', key: nativeKey('opencode') }, account: { type: 'oauth', access: 'native-opencode-account',
    refresh: 'fixture-refresh', expires: Date.now() + 3_600_000 } };
  await atomicJson(path.join(opencode, 'auth.json'), openCodeAuth);
  await atomicJson(path.join(workspace, 'opencode.json'), { model: 'account/account', provider: Object.fromEntries(['saved', 'account'].map(id => [id, {
    npm: '@ai-sdk/openai-compatible', name: id, options: { baseURL: baseUrl }, models: { [id]: { name: id } },
  }])) });
  const plugin = path.join(workspace, '.opencode', 'plugins', 'fixture-auth.js');
  await mkdir(path.dirname(plugin), { recursive: true });
  // The fixture plugin has no imports. Keep OpenCode's dependency check local.
  for (const directory of [path.join(workspace, '.opencode'), path.join(data, 'xdg-config', 'opencode')]) {
    await mkdir(path.join(directory, 'node_modules'), { recursive: true });
    await atomicJson(path.join(directory, 'package-lock.json'), { lockfileVersion: 3,
      packages: { '': { dependencies: { '@opencode-ai/plugin': '1.19.5' } } } });
  }
  await writeFile(plugin, `export const FixtureAuth = async () => ({ auth: { provider: 'account', methods: [],
    async loader(getAuth) { const record = await getAuth(); return record?.type === 'oauth' ? { apiKey: record.access } : {}; }
  } });`);
  await writeFile(path.join(codex, 'config.toml'), [
    'model = "gpt-5.4"', 'model_provider = "saved"', 'cli_auth_credentials_store = "file"',
    ...(accountFixture ? [`chatgpt_base_url = "${accountFixture.origin}/backend-api/"`] : []),
    '[model_providers.saved]', 'name = "Saved Codex provider"', `base_url = "${baseUrl}"`,
    'wire_api = "responses"', 'requires_openai_auth = true', 'stream_max_retries = 0', 'request_max_retries = 0',
  ].join('\n'));
  await atomicJson(path.join(codex, 'auth.json'), { OPENAI_API_KEY: nativeKey('codex'), auth_mode: 'apikey' });
  await atomicJson(path.join(data, 'settings.json'), {
    defaultWorkspace: workspace, autoAppUpdate: false, startup: { followLast: false },
    deepseek: { authMode: 'api', home: dsh, model: 'deepseek-flash', baseUrl: fixture.origin },
    zcode: { authMode: 'api', home: zcode, model: 'glm-5.3', baseUrl },
    agents: {
      kimi: { ...defaultAgentConnection('kimi'), home: kimi, authMode: 'api', model: 'app-fixture', baseUrl },
      opencode: { ...defaultAgentConnection('opencode'), home: opencode, authMode: 'api', model: 'app-fixture', baseUrl },
      codex: { ...defaultAgentConnection('codex'), home: codex, authMode: 'api', model: 'gpt-5.4', baseUrl },
    },
  });
  const app = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data, DEEPSEEK_BASE_URL: fixture.origin,
    NO_PROXY: '127.0.0.1', HTTP_PROXY: 'http://127.0.0.1:1', HTTPS_PROXY: 'http://127.0.0.1:1',
    ...(tls ? { CODEX_CA_CERTIFICATE: tls.ca, CODEX_DISABLE_TELEMETRY: '1' } : {}),
    OPENCODE_DISABLE_MODELS_FETCH: 'true', XDG_CONFIG_HOME: path.join(data, 'xdg-config'), XDG_STATE_HOME: path.join(data, 'xdg-state') });
  try {
    const page = await app.firstWindow();
    await page.evaluate(async () => {
      const api = window.entrotect!;
      await api.saveSettings((await api.bootstrap()).settings, { deepseek: 'app-fixture-deepseek', codex: 'app-fixture-codex' });
    });
    const chats = new Map<Harness, string>();
    async function turn(harness: Harness, mode: AuthMode, key: string, server = fixture) {
      expected = key;
      server.reply(`${harness} ${mode} reply`);
      const id = await page.evaluate(async ({ harness, mode, workspace, previous }) => {
        const api = window.entrotect!;
        const { settings } = await api.bootstrap();
        if (harness === 'deepseek' || harness === 'zcode') settings[harness].authMode = mode;
        else settings.agents![harness]!.authMode = mode;
        await api.saveSettings(settings);
        const id = previous ?? (await api.createConversation(workspace, harness)).id;
        await api.send(id, `Credential fixture for ${harness} ${mode}`);
        return id;
      }, { harness, mode, workspace, previous: chats.get(harness) }).catch(error => {
        throw new Error(`${harness} ${mode}: ${error.message}`, { cause: error });
      });
      chats.set(harness, id);
      await expect.poll(async () => {
        const { conversation, items } = await page.evaluate(id => window.entrotect!.loadConversation(id), id);
        if (conversation.error) throw new Error(`${harness} ${mode}: ${conversation.error}`);
        return conversation.state === 'idle' && items.some(item => item.kind === 'assistant' && item.text.includes(`${harness} ${mode} reply`));
      }, { timeout: 30_000, message: `${harness} ${mode} should finish with its own credential` }).toBe(true);
    }
    for (const harness of ['deepseek', 'zcode', 'kimi', 'opencode'] as const) await turn(harness, 'native-api', nativeKey(harness));
    await turn('kimi', 'login', 'native-kimi-account');
    await turn('opencode', 'login', 'native-opencode-account');
    await turn('deepseek', 'api', 'app-fixture-deepseek');
    await turn('codex', 'api', 'app-fixture-codex');
    await turn('codex', 'native-api', nativeKey('codex'));
    const codexNative = fixture.requests.find(request => request.path.endsWith('/responses') &&
      request.authorization === `Bearer ${nativeKey('codex')}` && Array.isArray(request.body.input));
    expect(JSON.stringify(codexNative?.body)).toContain('Credential fixture for codex api');
    if (accountFixture) {
      const token = (id: string) => [
        { alg: 'RS256', typ: 'JWT' },
        { jti: id, exp: Math.floor(Date.now() / 1_000) + 3600, email: 'fixture@example.invalid',
          'https://api.openai.com/auth': { chatgpt_account_id: accountId, chatgpt_plan_type: 'plus' } },
      ].map(value => Buffer.from(JSON.stringify(value)).toString('base64url')).concat('signature').join('.');
      const accessToken = token('access');
      await atomicJson(path.join(codex, 'auth.json'), { auth_mode: 'chatgpt', last_refresh: new Date().toISOString(),
        tokens: { id_token: token('identity'), access_token: accessToken, refresh_token: 'fixture-refresh', account_id: accountId } });
      await turn('codex', 'login', accessToken, accountFixture);
      const codexLogin = accountFixture.requests.find(request => request.path.endsWith('/responses') &&
        request.authorization === `Bearer ${accessToken}` && Array.isArray(request.body.input));
      expect(JSON.stringify(codexLogin?.body)).toContain('Credential fixture for codex native-api');
    }
    expect((await readFile(dshFile, 'utf8')).includes(`DEEPSEEK_API_KEY: ${nativeKey('deepseek')}`)).toBe(true);
    expect((await readFile(path.join(kimi, 'config.toml'), 'utf8')) === kimiSource).toBe(true);
    expect(JSON.stringify(JSON.parse(await readFile(path.join(opencode, 'auth.json'), 'utf8'))) === JSON.stringify(openCodeAuth)).toBe(true);
  } finally { await app.close(); await Promise.all([fixture.close(), accountFixture?.close()]); }
});

test('ZCode separates an account login from a manually saved Coding Plan key', async () => {
  const home = await profile();
  const id = 'account:zai-individual-coding-plan';
  const profileDir = path.join(home, '.zcode', 'v2');
  const credentials = path.join(profileDir, 'credentials.json');
  const access = { [`account-provider:${id}:identity`]: 'fixture', 'oauth:zai:access_token': 'fixture-account' };
  const config = { home, args: [path.resolve('.runtime/zcode/resources/glm/zcode.cjs')] } as LaunchConfig;
  await atomicJson(credentials, { ...access, [`account-provider:${id}:auth-source`]: 'oauth' });
  expect((await zcodeNativeProfile(config, 'login')).selection.providerId).toBe(id);
  await expect(zcodeNativeProfile(config, 'native-api')).rejects.toThrow('API Key');
  await atomicJson(credentials, { ...access, [`account-provider:${id}:auth-source`]: 'manual',
    [`account-provider:coding-plan:${id}:account:fixture:api-key`]: 'fixture-saved' });
  expect((await zcodeNativeProfile(config, 'native-api')).selection.providerId).toBe(id);
  await expect(zcodeNativeProfile(config, 'login')).rejects.toThrow('登录');
});
