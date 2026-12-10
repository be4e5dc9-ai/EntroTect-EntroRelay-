import { mkdir, readFile, stat } from 'node:fs/promises';
import path from 'node:path';
import { explicitNativeMode, harnessNames, nativeModel, sharedApiMode, supportsIsolatedLogin, usesLogin } from '../../shared/harnesses';
import type { AgentHarness, AuthMode, Conversation, ModelReasoning, NativeBinding, NativeModelCatalog, Settings } from '../../shared/types';
import { AgentClient } from './agent-client';
import { readCodexHistory, writeCodexHistory } from './codex-history';
import { readKimiCheckpoint, readKimiHistory, writeKimiHistory, type KimiCheckpoint } from './kimi-history';
import { openCodePartCursor, readOpenCodeStorage, writeOpenCodeHistory } from './opencode-history';
import type { NativeTokenReport } from './token-activity';
import { kimiNativeUsage } from './kimi-usage';
import { completedEntries, nativeContentFingerprint, portableHistoryFingerprint } from './portable-history';
import { LocalContext } from './local-context';
import { sharedApiProvider, type SettingsStore } from './settings';
import { projectKey } from '../../shared/project-path';
import { cachedCodexAccount, codexAccess, codexCredentialStore, prepareSharedHome, sharedRuntimeHome, type CodexAccount } from './native-account';
import { kimiConfigForMode, openCodeConfigForMode } from './native-providers';

export class Agents {
  private catalogSettings?: Settings;
  private catalogs = new Map<string, { expires: number; value: Promise<NativeModelCatalog> }>();
  private codexStarting = new Map<string, Promise<AgentClient>>();
  private accountRefreshes = new Map<string, Promise<CodexAccount | undefined>>();
  constructor(readonly settings: SettingsStore, private readonly context: LocalContext) {
    settings.codexKeychain = async home => {
      const account = await this.codexAccountFromCli(home, settings.root, false);
      return account?.type === 'apiKey' ? account.apiKey : undefined;
    };
  }

  config(harness: AgentHarness) { return this.settings.runtimeConfig(harness); }

  private accountHome(harness: 'codex' | 'kimi') {
    const config = this.config(harness);
    return config.isolatedNative && usesLogin(config.authMode) ? path.join(this.settings.root, 'agents', `${harness}-account`) : config.home;
  }

  location(harness: AgentHarness) {
    const config = this.config(harness);
    if (sharedApiMode(this.settings.value, harness)) return path.join(this.settings.root, 'agents', `${harness}-shared-api`);
    if (config.authMode !== 'api' && supportsIsolatedLogin(harness)) {
      const home = this.accountHome(harness);
      if (config.authMode === 'native' && config.isolatedNative) return home;
      const runtime = sharedRuntimeHome(this.settings.root, harness, home);
      // Codex binds a thread to its original model provider. A credential
      // source change resumes from the workbench context in a private thread.
      return harness === 'codex' && explicitNativeMode(config.authMode) ? path.join(runtime, config.authMode) : runtime;
    }
    return path.join(this.settings.root, 'agents', harness);
  }

  private async environment(harness: AgentHarness, location: string, cwd: string, selected?: string) {
    const config = this.config(harness);
    const ownsLocation = projectKey(location) === projectKey(this.location(harness));
    const mode = config.authMode;
    const sharedHome = ownsLocation && supportsIsolatedLogin(harness) && mode !== 'api' && !(mode === 'native' && config.isolatedNative)
      ? this.accountHome(harness) : undefined;
    if (sharedHome && supportsIsolatedLogin(harness)) await prepareSharedHome(harness, sharedHome, location,
      harness === 'kimi' && explicitNativeMode(mode) ? source => kimiConfigForMode(source, mode) : undefined);
    else if (ownsLocation) await mkdir(location, { recursive: true });
    const env: NodeJS.ProcessEnv = { ...process.env, NO_COLOR: '1' };
    delete env.ELECTRON_RUN_AS_NODE;
    if (harness === 'kimi') {
      env.KIMI_CODE_HOME = location;
      if (explicitNativeMode(mode)) {
        delete env.KIMI_MODEL_NAME;
        delete env.KIMI_MODEL_API_KEY;
        delete env.KIMI_MODEL_BASE_URL;
        delete env.KIMI_MODEL_PROVIDER_TYPE;
      }
    }
    if (harness === 'codex') {
      env.CODEX_HOME = location;
      if (ownsLocation && mode === 'login') delete env.OPENAI_API_KEY;
      if (ownsLocation) env.CODEX_SQLITE_HOME = location;
      else if (projectKey(location) !== projectKey(config.home)) delete env.CODEX_SQLITE_HOME;
    }
    if (harness === 'opencode') {
      env.OPENCODE_DB = path.join(location, 'opencode.db');
      const data = mode !== 'api' && ownsLocation ? config.home : location;
      env.XDG_DATA_HOME = ownsLocation && sharedApiMode(this.settings.value, harness) ? location : path.dirname(data);
      if (ownsLocation && mode !== 'native') delete env.OPENCODE_AUTH_CONTENT;
      if (ownsLocation && explicitNativeMode(mode)) {
        env.OPENCODE_CONFIG_CONTENT = JSON.stringify(await openCodeConfigForMode(config.home, cwd, mode));
      }
    }
    const apiMode = config.authMode === 'api' && ownsLocation;
    const api = apiMode ? await this.settings.runtimeApi(harness) : undefined;
    if (apiMode && !api) throw new Error(`请先在设置中保存 ${harnessNames[harness]} API Key`);
    const shared = sharedApiMode(this.settings.value, harness);
    const modelId = shared ? sharedModel(config, selected) : config.model;
    if (api) {
      const endpoint = new URL(api.baseUrl);
      if (!['https:', 'http:'].includes(endpoint.protocol) || endpoint.username || endpoint.password) throw new Error('API 地址必须是有效的 HTTP(S) 地址');
      if (['localhost', '127.0.0.1', '[::1]'].includes(endpoint.hostname)) {
        env.NO_PROXY = [env.NO_PROXY ?? env.no_proxy, endpoint.hostname.replace(/^\[|\]$/g, '')].filter(Boolean).join(',');
        env.no_proxy = env.NO_PROXY;
      }
    }
    if (api && harness === 'kimi') {
      if (!modelId) throw new Error('请在 Kimi Code 连接中填写 API 模型');
      Object.assign(env, { KIMI_MODEL_API_KEY: api.key, KIMI_MODEL_PROVIDER_TYPE: 'openai', KIMI_MODEL_BASE_URL: api.baseUrl, KIMI_MODEL_NAME: modelId });
    }
    if (api && harness === 'opencode') {
      const model = shared ? { providerID: sharedApiProvider, modelID: modelId } : openCodeModel(config.model, config.provider || 'entrotect');
      if (!model) throw new Error('请在 OpenCode 连接中填写 API 模型');
      env.OPENCODE_CONFIG_CONTENT = JSON.stringify({ model: `${model.providerID}/${model.modelID}`, enabled_providers: [model.providerID], provider: {
        [model.providerID]: { npm: '@ai-sdk/openai-compatible', name: 'EntroTect', options: { apiKey: api.key, baseURL: api.baseUrl }, models: { [model.modelID]: { name: model.modelID } } },
      } });
    }
    return { env, api, sharedHome, modelId };
  }

  async requireExecutable(harness: AgentHarness) {
    const entry = await this.settings.agentExecutable(harness);
    if (!entry) throw new Error(`${harnessNames[harness]} 的启动文件不可用。${this.settings.usesManagedLauncher(harness) ? '请重新解压 EntroTect' : '请检查连接设置'}`);
    return entry;
  }

  private async command(harness: AgentHarness) {
    const config = this.config(harness);
    const entry = await this.requireExecutable(harness);
    const script = /\.(mjs|cjs|js)$/i.test(entry);
    return { executable: script ? this.settings.node : entry, prefix: script ? [entry] : [], args: config.args };
  }

  async loginCommand(harness: AgentHarness) {
    const config = this.config(harness);
    if (!supportsIsolatedLogin(harness) || !usesLogin(config.authMode) || !config.isolatedNative) throw new Error('请先保存独立登录设置');
    const { executable, prefix } = await this.command(harness);
    const home = this.accountHome(harness);
    await mkdir(home, { recursive: true });
    return { executable, args: [...prefix, 'login'], home };
  }

  async connect(harness: AgentHarness, cwd: string, location = this.location(harness), probe = false, selected?: string) {
    if (harness !== 'codex') return this.openClient(harness, cwd, location, probe, selected);
    // Probes and the first turn can start together. The first App Server must
    // finish initializing the profile database before another one opens it.
    const key = projectKey(location);
    const previous = this.codexStarting.get(key);
    const startup = (previous?.catch(() => undefined) ?? Promise.resolve()).then(() => this.openClient(harness, cwd, location, probe, selected));
    this.codexStarting.set(key, startup);
    try { return await startup; }
    finally { if (this.codexStarting.get(key) === startup) this.codexStarting.delete(key); }
  }

  private async openClient(harness: AgentHarness, cwd: string, location: string, probe: boolean, selected?: string) {
    const { executable, prefix, args } = await this.command(harness);
    const { env, api, sharedHome, modelId } = await this.environment(harness, location, cwd, selected);
    if (probe && harness === 'opencode') env.OPENCODE_DB = ':memory:';
    const overrides: string[] = [];
    const mode = this.config(harness).authMode;
    if (sharedHome && harness === 'codex') {
      overrides.push('-c', 'cli_auth_credentials_store="ephemeral"');
      if (mode === 'login') overrides.push('-c', 'model_provider="openai"');
    }
    let apiLogin = false;
    const shared = !!sharedApiMode(this.settings.value, harness);
    if (harness === 'codex' && api) {
      const { baseUrl, key } = api;
      apiLogin = baseUrl.replace(/\/$/, '') === 'https://api.openai.com/v1';
      overrides.push('-c', 'cli_auth_credentials_store="ephemeral"');
      if (!apiLogin) {
        env.ENTROTECT_CODEX_API_KEY = key;
        overrides.push('-c', 'model_provider="entrotect_api"', '-c', 'model_providers.entrotect_api.name="EntroTect API"',
          '-c', `model_providers.entrotect_api.base_url=${JSON.stringify(baseUrl)}`,
          '-c', 'model_providers.entrotect_api.env_key="ENTROTECT_CODEX_API_KEY"', '-c', 'model_providers.entrotect_api.wire_api="responses"');
      }
      if (shared && modelId) overrides.push('-c', `model=${JSON.stringify(modelId)}`);
    }
    const client = await AgentClient.connect(harness, { executable, args: [...prefix, ...overrides, ...args] }, cwd, env,
      explicitNativeMode(mode) || shared);
    try {
      if (apiLogin) await client.rpc.request('account/login/start', { type: 'apiKey', apiKey: api!.key }, 15_000);
      if (sharedHome && harness === 'codex') client.useAccount(() => this.attachCodexAccount(client, cwd, sharedHome, mode));
      return client;
    } catch (error) { await client.close(); throw error; }
  }

  private async attachCodexAccount(client: AgentClient, cwd: string, home: string, mode: AuthMode) {
    const store = await codexCredentialStore(home);
    let account = store === 'file' ? await cachedCodexAccount(home) : await this.codexAccountFromCli(home, cwd, false);
    if (mode === 'login' && account?.type !== 'chatgptAuthTokens') throw new Error('请先在 Codex CLI 中登录 ChatGPT 账号。');
    if (mode === 'native-api' && account?.type !== 'apiKey') throw new Error('请先在独立 Codex CLI 中保存 API Key。');
    if (!account) return;
    if (account.type === 'chatgptAuthTokens') {
      client.rpc.handleRequest('account/chatgptAuthTokens/refresh', async params => {
        // Another native client may already have rotated the grant. In that
        // case no second refresh is needed. Keep the refresh token exclusively
        // in the official credential store.
        let next = store === 'file' ? await cachedCodexAccount(home) : undefined;
        if (!next || next.type !== 'chatgptAuthTokens' || next.accessToken === (account?.type === 'chatgptAuthTokens' && account.accessToken))
          next = await this.codexAccountFromCli(home, cwd, true);
        if (next?.type !== 'chatgptAuthTokens' || account?.type !== 'chatgptAuthTokens' ||
          next.chatgptAccountId !== account.chatgptAccountId || params?.previousAccountId && params.previousAccountId !== next.chatgptAccountId)
          throw new Error('Codex 登录账号已变更');
        account = next;
        return { accessToken: next.accessToken, chatgptAccountId: next.chatgptAccountId, chatgptPlanType: next.chatgptPlanType ?? null };
      });
    }
    await client.rpc.request('account/login/start', account, 15_000);
  }

  private async codexAccountFromCli(home: string, cwd: string, refresh: boolean) {
    const key = projectKey(home) + (refresh ? ':refresh' : ':read');
    const pending = this.accountRefreshes.get(key);
    if (pending) return pending;
    const query = (async () => {
      const { executable, prefix, args } = await this.command('codex');
      const sqliteHome = path.join(sharedRuntimeHome(this.settings.root, 'codex', home), 'account-service');
      await mkdir(sqliteHome, { recursive: true });
      const env: NodeJS.ProcessEnv = { ...process.env, CODEX_HOME: home, CODEX_SQLITE_HOME: sqliteHome, NO_COLOR: '1' };
      delete env.ELECTRON_RUN_AS_NODE;
      const helper = await AgentClient.connect('codex', { executable, args: [...prefix, ...args] }, cwd, env);
      try {
        const status = await helper.rpc.request('getAuthStatus', { includeToken: true, refreshToken: refresh }, 30_000);
        if (!status?.authToken) return;
        if (status.authMethod === 'apikey') return { type: 'apiKey' as const, apiKey: String(status.authToken) };
        if (status.authMethod === 'chatgpt' || status.authMethod === 'chatgptAuthTokens') return codexAccess(status.authToken);
        throw new Error('当前 Codex 账号类型不支持工作台登录复用');
      } finally { await helper.close(); }
    })();
    this.accountRefreshes.set(key, query);
    try { return await query; } finally { this.accountRefreshes.delete(key); }
  }

  model(harness: AgentHarness, selected?: string) {
    const config = this.config(harness);
    if (config.authMode === 'api' && harness === 'kimi') return undefined;
    if (sharedApiMode(this.settings.value, harness)) {
      const id = sharedModel(config, selected);
      return harness === 'opencode' ? `${sharedApiProvider}/${id}` : id;
    }
    const model = nativeModel(selected) ?? (explicitNativeMode(config.authMode) ? undefined : nativeModel(config.model));
    if (config.authMode === 'api' && harness === 'opencode') {
      const entry = openCodeModel(model, config.provider || 'entrotect');
      return entry && `${entry.providerID}/${entry.modelID}`;
    }
    return model;
  }

  catalog(harness: AgentHarness, cwd: string, modelId: string) {
    if (this.catalogSettings !== this.settings.value) {
      this.catalogs.clear();
      this.catalogSettings = this.settings.value;
    }
    const key = JSON.stringify([harness, projectKey(cwd), modelId]);
    const cached = this.catalogs.get(key);
    if (cached && cached.expires > Date.now()) return cached.value;
    const entry = { expires: Date.now() + 120_000, value: this.readCatalog(harness, cwd, modelId).catch(error => {
      if (this.catalogs.get(key) === entry) this.catalogs.delete(key);
      throw error;
    }) };
    this.catalogs.set(key, entry);
    if (this.catalogs.size > 64) this.catalogs.delete(this.catalogs.keys().next().value!);
    return entry.value;
  }

  private async readCatalog(harness: AgentHarness, cwd: string, modelId: string): Promise<NativeModelCatalog> {
    const client = await this.connect(harness, cwd, undefined, true, modelId);
    const reasoning: ModelReasoning = { modelId, harness, levels: [] };
    const config = this.config(harness);
    try {
      if (harness === 'codex') {
        const rows = (await client.modelCatalog()).filter(row => !row.hidden && typeof (row.model ?? row.id) === 'string');
        const configured = config.authMode === 'api' && config.baseUrl.replace(/\/$/, '') !== 'https://api.openai.com/v1';
        const available = configured ? rows.filter(row => (row.model ?? row.id) === config.model) : rows;
        const selected = this.model(harness, modelId);
        const current = available.find(row => selected ? (row.model ?? row.id) === selected : row.isDefault) ?? (!selected ? available[0] : undefined);
        const levels = Array.isArray(current?.supportedReasoningEfforts) ? current.supportedReasoningEfforts.flatMap((item: any) =>
          typeof item?.reasoningEffort === 'string' ? [{ id: item.reasoningEffort, label: item.reasoningEffort, nativeValue: item.reasoningEffort }] : []) : [];
        return { models: available.map(row => ({ id: row.model ?? row.id, label: row.displayName || row.model || row.id })), currentModel: current?.model ?? current?.id ?? selected,
          reasoning: { ...reasoning, levels, defaultLevel: current?.defaultReasoningEffort, sourceUrl: 'https://learn.chatgpt.com/docs/app-server#models' } };
      }
      return await client.probe(cwd, async session => {
        const requested = this.model(harness, modelId);
        const declared = client.sessionModels(session);
        if (requested && requested !== declared.currentModel && !declared.models.some(model => model.id === requested)) return { ...declared, reasoning };
        await client.configureModel(session, requested);
        const selection = client.sessionModels(session);
        if (config.authMode === 'api' && harness === 'kimi') return { models: [], currentModel: config.model, reasoning };
        return { ...selection, reasoning: { ...reasoning, ...client.sessionReasoning(session) } };
      });
    } finally { await client.close(); }
  }

  async codexRateLimits() {
    const workspace = this.settings.value.defaultWorkspace;
    const cwd = (await stat(workspace).catch(() => undefined))?.isDirectory() ? workspace : this.settings.root;
    const client = await this.connect('codex', cwd);
    try {
      await client.ensureAccount();
      const { account } = await client.rpc.request('account/read', { refreshToken: false }, 8_000);
      if (account?.type !== 'chatgpt') return undefined;
      return await client.rpc.request('account/rateLimits/read', {}, 12_000);
    } finally { await client.close(); }
  }

  async kimiUsage() {
    const home = this.location('kimi');
    const { env } = await this.environment('kimi', home, this.settings.value.defaultWorkspace);
    if (!(await stat(home).catch(() => undefined))?.isDirectory()) return;
    const { executable, prefix } = await this.command('kimi');
    return kimiNativeUsage(executable, prefix, home, env);
  }

  async read(harness: AgentHarness, location: string, cwd: string, id: string, resident?: AgentClient) {
    if (harness === 'kimi') return readKimiHistory(location, cwd, id);
    if (harness === 'opencode') return readOpenCodeStorage(path.join(location, 'opencode.db'), id);
    if (resident?.harness === 'codex') return readCodexHistory(resident, location, id);
    const client = await this.connect(harness, cwd, location);
    try { return await readCodexHistory(client, location, id); }
    finally { await client.close(); }
  }

  async kimiTurn(workspace: string, binding: NativeBinding) {
    return (await readKimiHistory(binding.location ?? this.location('kimi'), workspace, binding.sessionId)).turnId;
  }

  openCodeUsageCursor(location: string, id: string) {
    return openCodePartCursor(path.join(location, 'opencode.db'), id);
  }

  async recoverCodexContext(c: Conversation, binding: NativeBinding) {
    if (binding.seed?.view !== 'archive' || !c.canonicalPath) return;
    const source = await this.context.views(c.id, binding.seed.file);
    const { archive, retained: resume } = source;
    if (!resume.length || completedEntries(resume).length >= completedEntries(archive).length) return;

    const current = await this.context.entries(c.id, c.canonicalPath, 'archive');
    // Recover only an old clone whose sole addition was the rejected prompt.
    // A clone with any additional model or tool activity keeps its thread.
    const attempted = current.at(-1);
    if (current.length !== archive.length + 1 || !attempted || !('role' in attempted) || attempted.role !== 'user' ||
        nativeContentFingerprint({ history: current.slice(0, -1) }) !== nativeContentFingerprint({ history: archive })) return;
    return this.context.save(c, binding.sessionId, current, resume);
  }

  async snapshot(c: Conversation, harness: AgentHarness, binding: NativeBinding, resident?: AgentClient,
    checkpoint?: KimiCheckpoint, cursor?: number | string) {
    const location = binding.location ?? this.location(harness);
    const history = harness === 'kimi' && checkpoint
      ? await readKimiCheckpoint(location, c.workspace, binding.sessionId, checkpoint)
      : await this.read(harness, location, c.workspace, binding.sessionId, resident);
    if (!history.archived.length) throw new Error(`${harnessNames[harness]} 尚未保存可转译的对话内容`);
    let archive = history.history;
    const resume = 'retained' in history ? history.retained : history.history;
    if (binding.seed) {
      const source = await this.context.views(c.id, binding.seed.file);
      const transferred = completedEntries(binding.seed.view === 'archive' ? source.archive : source.retained);
      // The imported prefix can omit archive-only records and compaction
      // history. Keep the source archive and add only this runtime's new events.
      const matching = completedEntries(archive);
      if (matching.length < transferred.length || portableHistoryFingerprint(matching.slice(0, transferred.length)) !== portableHistoryFingerprint(transferred)) {
        throw new Error(`${harnessNames[harness]} 的原生历史与导入记录不一致，已保留之前的统一上下文`);
      }
      const boundary = transferred.length ? archive.indexOf(matching[transferred.length - 1]) + 1 : 0;
      archive = [...source.archive, ...archive.slice(boundary)];
    }
    let reports: NativeTokenReport[] = [];
    if (typeof cursor === 'number' && 'turnId' in history && history.tokenReports) {
      reports = history.tokenReports.filter(report => 'turn' in report && report.turn > cursor);
    } else if (typeof cursor === 'string' && 'records' in history && history.tokenReports) {
      reports = history.tokenReports.filter(report => report.id > cursor);
    }
    return { archive, resume, reports, checkpoint: { version: history.version, content: nativeContentFingerprint(history), turnId: 'turnId' in history ? history.turnId : undefined } };
  }

  async import(c: Conversation, harness: AgentHarness, file: string): Promise<NativeBinding> {
    const location = this.location(harness);
    const messages = await this.context.entries(c.id, file, 'resume');
    let sessionId: string;
    if (harness === 'kimi') {
      sessionId = (await writeKimiHistory(location, c.workspace, c.title, messages)).id;
    } else if (harness === 'codex') {
      const client = await this.connect(harness, c.workspace, undefined, false, c.modelId);
      try { sessionId = (await writeCodexHistory(client, c.workspace, c.title, messages)).id; }
      finally { await client.close(); }
    } else {
      const config = this.config(harness);
      let model = openCodeModel(this.model(harness, c.modelId), config.provider);
      if (!model) {
        const scratch = await this.connect('opencode', c.workspace, location, true);
        try {
          const probe = await scratch.open(c.workspace);
          model = openCodeModel(probe.configOptions?.find(option => option.id === 'model')?.currentValue ?? probe.models?.currentModelId, '');
        } finally { await scratch.close(); }
      }
      if (!model) throw new Error('OpenCode 尚未提供默认模型，请先在连接设置中配置');
      const command = await this.command(harness);
      sessionId = await writeOpenCodeHistory({ ...command, ...(await this.environment(harness, location, c.workspace, c.modelId)) }, c.workspace, c.title, messages, model);
    }
    return { sessionId, revision: c.revision, location, seed: { file, view: 'resume' } };
  }
}

function sharedModel(config: { model: string }, selected?: string) {
  const id = nativeModel(selected) || config.model;
  return id.startsWith(`${sharedApiProvider}/`) ? id.slice(sharedApiProvider.length + 1) : id;
}

function openCodeModel(value?: string, fallback = '') {
  if (!value) return undefined;
  const slash = value.indexOf('/');
  const providerID = slash < 0 ? fallback : value.slice(0, slash);
  const modelID = slash < 0 ? value : value.slice(slash + 1);
  return providerID && modelID ? { providerID, modelID } : undefined;
}
