import { access, mkdir, readFile, readdir, unlink } from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import { isDeepStrictEqual } from 'node:util';
import { agentHarnesses, apiProtocols, bundledHarnesses, harnesses, type AgentHarness, type BundledHarness, type ConnectionKeys, type Harness, type HarnessStartup, type HarnessUpdatePreferences, type LaunchConfig, type RuntimeHealth, type Settings, type SettingsView } from '../../shared/types';
import { connectionFor, defaultModel, explicitNativeMode, harnessApiProtocol, isAgentHarness, isAuthMode, isHarness, sharedApiMode } from '../../shared/harnesses';
import { atomicJson } from './store';
import { zcodeReasoningRules } from '../../shared/reasoning';
import { isLanguagePreference } from '../../shared/language';
import { defaultAccent, isAccentColor } from '../../shared/appearance';
import { standaloneApiCredentials, zcodeNativeProfile } from './native-providers';
import { ModelApiRelay, modelApiUrl } from './model-api-relay';

const samePath = (a: string, b: string) => path.resolve(a).toLowerCase() === path.resolve(b).toLowerCase();

function connectionDetail(mode: LaunchConfig['authMode']) {
  return mode === 'native' ? '使用原生账号配置' : mode === 'login' ? '使用账号登录'
    : mode === 'native-api' ? '使用独立 Harness 的 API Key' : '使用 API Key';
}

function startupPreferences(value?: HarnessStartup): HarnessStartup {
  const additional = Array.isArray(value?.additional) ? value.additional : [];
  return { followLast: value?.followLast !== false, additional: harnesses.filter(harness => additional.includes(harness)) };
}

function updatePreferences(value?: HarnessUpdatePreferences): HarnessUpdatePreferences {
  return Object.fromEntries(harnesses.map(harness => [harness, value?.[harness] !== false]));
}

export const codexWindowsPackage = `@openai/codex-win32-${process.arch}`;
export const openCodeWindowsPackage = `opencode-windows-${process.arch}`;
export const sharedApiProvider = 'entrotect-shared';

export function bundledRuntimeKey(harness: Harness) { return harness === 'deepseek' ? 'dsh' : harness; }

export function harnessEntry(harness: Harness, directory: string) {
  switch (harness) {
    case 'deepseek': return path.join(directory, 'node_modules', '@deepseek-ai', 'dsh', 'lib', 'bin.js');
    case 'zcode': return path.join(directory, 'resources', 'glm', 'zcode.cjs');
    case 'kimi': return path.join(directory, 'node_modules', '@moonshot-ai', 'kimi-code', 'dist', 'main.mjs');
    case 'opencode': return path.join(directory, 'node_modules', openCodeWindowsPackage, 'bin', 'opencode.exe');
    case 'codex': return path.join(directory, 'node_modules', codexWindowsPackage, 'vendor',
      process.arch === 'arm64' ? 'aarch64-pc-windows-msvc' : 'x86_64-pc-windows-msvc', 'bin', 'codex.exe');
  }
}

export function defaultAgentConnection(harness: AgentHarness): LaunchConfig {
  const home = harness === 'codex' ? process.env.CODEX_HOME || path.join(os.homedir(), '.codex')
    : harness === 'kimi' ? process.env.KIMI_CODE_HOME || path.join(os.homedir(), '.kimi-code')
    : path.join(process.env.XDG_DATA_HOME || path.join(os.homedir(), '.local', 'share'), 'opencode');
  return {
    executable: `${harness}.exe`, args: harness === 'codex' ? ['app-server', '--listen', 'stdio://'] : ['acp'],
    home: path.resolve(home), provider: '', model: '', authMode: 'native',
    baseUrl: harness === 'kimi' ? 'https://api.moonshot.ai/v1' : 'https://api.openai.com/v1',
  };
}

export async function resolveAgentExecutable(executable: string) {
  const packageEntries: Record<string, string[]> = {
    'codex.exe': [harnessEntry('codex', ''), harnessEntry('codex', path.join('node_modules', '@openai', 'codex')), 'node_modules/@openai/codex/bin/codex.js'],
    'kimi.exe': [harnessEntry('kimi', '')],
    'opencode.exe': [harnessEntry('opencode', ''), harnessEntry('opencode', path.join('node_modules', 'opencode-ai'))],
  };
  const npmEntries = packageEntries[executable.toLowerCase()] ?? [];
  const candidates = path.isAbsolute(executable) ? [executable] : (process.env.PATH ?? '').split(path.delimiter)
    .filter(path.isAbsolute).flatMap(folder => [path.join(folder, executable), ...npmEntries.map(entry => path.join(folder, entry))]);
  for (const file of candidates) if (/\.(?:exe|mjs|cjs|js)$/i.test(file) && await access(file).then(() => true, () => false)) return file;
  return undefined;
}

export class SettingsStore {
  value!: Settings;
  private keys: Record<string, string> = {};
  private updatedEntries: Partial<Record<Harness, string>> = {};
  private readonly relay = new ModelApiRelay();
  codexKeychain?: (home: string) => Promise<string | undefined>;
  constructor(readonly root: string, readonly runtimeRoot: string, readonly node: string, private crypto: { protect(value: string): Promise<string>; unprotect(value: string): Promise<string> }) {}
  private bundledArgs(harness: BundledHarness) {
    const entry = this.updatedEntries[harness] ?? harnessEntry(harness, path.join(this.runtimeRoot, bundledRuntimeKey(harness)));
    return harness === 'deepseek'
      ? [entry, '--profile', 'sdk']
      : [entry, 'agent-server', '--stdio'];
  }
  useManagedRuntime(harness: Harness, directory: string) {
    const bundled = !isAgentHarness(harness) && this.usesBundledLauncher(harness);
    this.updatedEntries[harness] = harnessEntry(harness, directory);
    if (bundled && !isAgentHarness(harness)) this.value[harness].args = this.bundledArgs(harness);
  }
  usesManagedLauncher(harness: Harness) {
    if (!isAgentHarness(harness)) return this.usesBundledLauncher(harness);
    const config = connectionFor(this.value, harness) ?? defaultAgentConnection(harness);
    const standard = defaultAgentConnection(harness);
    return config.executable.toLowerCase() === standard.executable &&
      config.args.length === standard.args.length && config.args.every((arg, index) => arg === standard.args[index]);
  }
  async agentExecutable(harness: AgentHarness) {
    if (this.usesManagedLauncher(harness)) {
      const bundled = harnessEntry(harness, path.join(this.runtimeRoot, bundledRuntimeKey(harness)));
      for (const entry of [this.updatedEntries[harness], bundled]) {
        if (entry && await access(entry).then(() => true, () => false)) return entry;
      }
    }
    return resolveAgentExecutable((this.value.agents?.[harness] ?? defaultAgentConnection(harness)).executable);
  }
  usesBundledLauncher(harness: BundledHarness) {
    const { executable, args } = this.value[harness];
    const bundled = this.bundledArgs(harness);
    return path.isAbsolute(executable) && samePath(executable, this.node)
      && args.length === bundled.length && path.isAbsolute(args[0]) && samePath(args[0], bundled[0])
      && args.slice(1).every((arg, index) => arg === bundled[index + 1]);
  }
  async init() {
    const defaults: Settings = {
      deepseek: { executable: this.node, args: this.bundledArgs('deepseek'), home: path.join(os.homedir(), '.dsh'), provider: 'deepseek-account', model: 'deepseek-flash', authMode: 'login', baseUrl: 'https://api.deepseek.com/anthropic' },
      zcode: { executable: this.node, args: this.bundledArgs('zcode'), home: os.homedir(), provider: '', model: '', reasoning: 'high', authMode: 'login', baseUrl: 'https://api.z.ai/api/coding/paas/v4' },
      defaultWorkspace: os.homedir(),
      language: 'system',
      theme: 'light',
      accentColor: defaultAccent,
      quotaRegion: 'auto',
    };
    try { const saved = JSON.parse(await readFile(path.join(this.root, 'settings.json'), 'utf8')); delete saved.bridge; delete saved.history; this.value = { ...defaults, ...saved, deepseek: { ...defaults.deepseek, ...saved.deepseek }, zcode: { ...defaults.zcode, ...saved.zcode } }; }
    catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error; this.value = defaults; }
    this.value.agents = Object.fromEntries(agentHarnesses.map(harness => [harness, {
      ...defaultAgentConnection(harness), authMode: this.value.agents?.[harness] ? 'native' : 'login', ...this.value.agents?.[harness],
    }]));
    // The account preset already uses the account route.
    const deepseek = this.value.deepseek;
    if (deepseek.authMode === 'native' && deepseek.provider === 'deepseek-account') deepseek.authMode = 'login';
    for (const harness of bundledHarnesses) {
      const config = this.value[harness];
      if (config.executable === '@bundled/node') config.executable = this.node;
      if (config.args[0] === `@bundled/${harness}`) config.args[0] = defaults[harness].args[0];
    }
    this.value.startup = startupPreferences(this.value.startup);
    this.value.harnessUpdates = updatePreferences(this.value.harnessUpdates);
    if (!['light', 'dark', 'system'].includes(this.value.theme ?? '')) this.value.theme = 'light';
    if (!isLanguagePreference(this.value.language)) this.value.language = 'system';
    if (!isAccentColor(this.value.accentColor)) this.value.accentColor = defaultAccent;
    if (!['auto', 'zai', 'bigmodel'].includes(this.value.quotaRegion ?? '')) this.value.quotaRegion = 'auto';
    try { this.keys = JSON.parse(await readFile(path.join(this.root, 'credentials.v2.json'), 'utf8')); }
    catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error; }
    // The single-instance lock is held before init. Remove only this app's
    // temporary provider files left behind by an interrupted process.
    const conversations = await readdir(path.join(this.root, 'conversations')).catch(error => { if (error.code !== 'ENOENT') throw error; return []; });
    await Promise.all(conversations.filter(id => /^[\da-f-]{36}$/i.test(id)).map(id => this.cleanupRuntime(path.join(this.root, 'conversations', id, 'native'))));
  }
  view(): SettingsView { return { ...this.value, hasDeepseekKey: !!this.keys.deepseek, hasZcodeKey: !!this.keys.zcode, hasZcodeUsageKey: !!this.keys.zcodeUsage, hasSharedApiKey: !!this.keys.sharedApi, hasAgentKeys: Object.fromEntries(agentHarnesses.map(harness => [harness, !!this.keys[harness]])) }; }
  async key(harness: string) { const encrypted = this.keys[harness]; if (!encrypted) return undefined; return this.crypto.unprotect(encrypted); }

  runtimeConfig(harness: Harness): LaunchConfig {
    const config = connectionFor(this.value, harness) ?? defaultAgentConnection(harness as AgentHarness);
    const mode = sharedApiMode(this.value, harness);
    if (!mode) return config;
    return { ...config, model: defaultModel(this.value, harness), authMode: 'api', provider: sharedApiProvider,
      baseUrl: mode === 'api' ? this.value.sharedApi!.application!.baseUrl : '' };
  }

  async apiConnection(harness: Harness) {
    const mode = sharedApiMode(this.value, harness);
    if (!mode) {
      const config = connectionFor(this.value, harness);
      const key = config?.authMode === 'api' ? await this.key(harness) : undefined;
      return key && config ? { key, baseUrl: config.baseUrl, model: config.model, protocol: harnessApiProtocol(harness) } : undefined;
    }
    return this.readSharedApi(mode);
  }

  private async readSharedApi(mode: 'api' | 'native-api') {
    if (mode === 'api') {
      const key = await this.key('sharedApi');
      const application = this.value.sharedApi?.application;
      if (!application || !key) throw new Error('请先在「共享 API」中保存应用内连接。');
      return { key, ...application };
    }
    const standalone = this.value.sharedApi?.standalone;
    const config = standalone && connectionFor(this.value, standalone.source);
    if (!standalone || !config) throw new Error('请先在「共享 API」中选择独立端来源。');
    return standaloneApiCredentials(standalone.source, config, this.codexKeychain, standalone.modelOverride);
  }

  async runtimeApi(harness: Harness) {
    const mode = sharedApiMode(this.value, harness);
    return mode ? this.relay.register(mode, () => this.readSharedApi(mode)) : this.apiConnection(harness);
  }

  close() { return this.relay.close(); }

  deepSeekRuntimeHome() {
    return sharedApiMode(this.value, 'deepseek') ? path.join(this.root, 'agents', 'deepseek-shared-api') : this.value.deepseek.home;
  }
  async save(value: Settings, keys?: ConnectionKeys) {
    const agents = Object.fromEntries(agentHarnesses.map(harness => [harness, { ...defaultAgentConnection(harness), ...this.value.agents?.[harness], ...value.agents?.[harness] }]));
    for (const config of [value.deepseek, value.zcode, ...Object.values(agents)]) {
      if (!config.executable.trim() || !path.isAbsolute(config.home) || !Array.isArray(config.args) || config.args.some(a => typeof a !== 'string')) throw new Error('执行路径、参数数组或原生数据目录无效');
      if (!isAuthMode(config.authMode)) throw new Error('无效的连接方式。');
    }
    if (!path.isAbsolute(value.defaultWorkspace)) throw new Error('默认工作目录无效');
    if (value.language !== undefined && !isLanguagePreference(value.language)) throw new Error('界面语言选项无效');
    if (value.theme && !['light', 'dark', 'system'].includes(value.theme)) throw new Error('主题选项无效');
    if (value.accentColor !== undefined && !isAccentColor(value.accentColor)) throw new Error('强调色选项无效');
    if (value.quotaRegion && !['auto', 'zai', 'bigmodel'].includes(value.quotaRegion)) throw new Error('用量地区选项无效');
    const sharedApi = value.sharedApi ? structuredClone(value.sharedApi) : this.value.sharedApi;
    let sharedKey = this.keys.sharedApi;
    if (keys?.reuseApiFrom !== undefined) {
      if (!isHarness(keys.reuseApiFrom) || !this.keys[keys.reuseApiFrom]) throw new Error('此连接没有可沿用的 API Key。');
      sharedKey = this.keys[keys.reuseApiFrom];
    }
    if (typeof keys?.sharedApi === 'string' && keys.sharedApi.trim()) {
      if (/[\r\n]/.test(keys.sharedApi.trim())) throw new Error('API Key 必须为单行。');
      sharedKey = await this.crypto.protect(keys.sharedApi.trim());
    }
    if (sharedApi?.application) {
      const { baseUrl, model, protocol } = sharedApi.application;
      if (typeof baseUrl !== 'string' || typeof model !== 'string' || !model.trim() || !apiProtocols.includes(protocol)) throw new Error('请填写共享 API 的地址、协议和默认模型。');
      modelApiUrl(sharedApi.application);
      if (!sharedKey) throw new Error('请先在「共享 API」中保存应用内连接。');
      sharedApi.application = { baseUrl: baseUrl.trim(), model: model.trim(), protocol };
    }
    if (sharedApi?.standalone) {
      const { source } = sharedApi.standalone;
      if (!isHarness(source)) throw new Error('无效的独立端 API Key 来源。');
      const modelOverride = sharedApi.standalone.modelOverride?.trim() || undefined;
      const nativeConfig = isAgentHarness(source) ? agents[source] : value[source];
      const previous = this.value.sharedApi?.standalone;
      if (!previous?.model || previous.source !== source || previous.modelOverride !== modelOverride ||
          !sharedApi.standalone.model || connectionFor(this.value, source)?.home !== nativeConfig.home) {
        const resolved = await standaloneApiCredentials(source, nativeConfig, this.codexKeychain, modelOverride);
        modelApiUrl(resolved);
        sharedApi.standalone = { source, model: resolved.model, modelOverride };
      } else sharedApi.standalone = previous;
    }
    const savedKeys: Record<string, string> = { ...this.keys, ...(sharedKey ? { sharedApi: sharedKey } : {}) };
    const sharedChanged = sharedKey !== this.keys.sharedApi || !isDeepStrictEqual(sharedApi, this.value.sharedApi);
    for (const name of [...harnesses, 'zcodeUsage'] as const) {
      const key = keys?.[name];
      if (typeof key === 'string' && key.trim()) savedKeys[name] = await this.crypto.protect(key.trim());
    }
    if (keys?.zcodeUsage === null) delete savedKeys.zcodeUsage;
    if (Object.keys(savedKeys).some(name => savedKeys[name] !== this.keys[name]) || keys?.zcodeUsage === null && this.keys.zcodeUsage) {
      await atomicJson(path.join(this.root, 'credentials.v2.json'), savedKeys);
      this.keys = savedKeys;
    }
    const stored: Settings = {
      deepseek: { ...value.deepseek, args: [...value.deepseek.args] },
      zcode: { ...value.zcode, args: [...value.zcode.args] },
      agents,
      sharedApi,
      defaultWorkspace: value.defaultWorkspace,
      startup: startupPreferences(value.startup ?? this.value.startup),
      harnessUpdates: updatePreferences(value.harnessUpdates ?? this.value.harnessUpdates),
      autoAppUpdate: (value.autoAppUpdate ?? this.value.autoAppUpdate) !== false,
      language: value.language ?? this.value.language ?? 'system',
      theme: value.theme ?? this.value.theme ?? 'light',
      accentColor: value.accentColor ?? this.value.accentColor ?? defaultAccent,
      quotaRegion: value.quotaRegion ?? this.value.quotaRegion ?? 'auto',
    };
    for (const harness of ['deepseek', 'zcode'] as const) {
      const config = stored[harness];
      if (samePath(config.executable, this.node)) config.executable = '@bundled/node';
      const [entry] = this.bundledArgs(harness);
      if (config.args[0] && samePath(config.args[0], entry)) config.args[0] = `@bundled/${harness}`;
    }
    await atomicJson(path.join(this.root, 'settings.json'), stored);
    this.value = { ...stored, deepseek: { ...value.deepseek, args: [...value.deepseek.args] }, zcode: { ...value.zcode, args: [...value.zcode.args] } };
    if (sharedChanged) this.relay.reset();
    return this.view();
  }
  async environment(harness: 'deepseek' | 'zcode', nativeRoot: string, modelId?: string, reasoning?: string) {
    const config = { ...this.runtimeConfig(harness), ...(modelId ? { model: modelId } : {}) };
    const env: NodeJS.ProcessEnv = { ...process.env, NO_COLOR: '1' };
    delete env.ELECTRON_RUN_AS_NODE;
    const shared = sharedApiMode(this.value, harness);
    if (shared) {
      env.NO_PROXY = [env.NO_PROXY ?? env.no_proxy, '127.0.0.1'].filter(Boolean).join(',');
      env.no_proxy = env.NO_PROXY;
    }
    // Each conversation gets isolated native histories while account settings stay native.
    if (harness === 'deepseek') {
      Object.assign(env, { DSH_HOME: this.deepSeekRuntimeHome() });
      if (config.authMode === 'api') {
        const api = await this.runtimeApi(harness); if (!api) throw new Error('请先在设置中保存 DeepSeek API Key');
        Object.assign(env, { DEEPSEEK_API_KEY: api.key, DEEPSEEK_BASE_URL: api.baseUrl });
      }
      if (config.authMode === 'native-api') delete env.DEEPSEEK_API_KEY;
    } else {
      const db = path.join(nativeRoot, 'zcode', 'db.sqlite'); await mkdir(path.dirname(db), { recursive: true });
      Object.assign(env, { ZCODE_DATA_BASE_DIR: config.home, ZCODE_SESSION_DB_PATH: db, ZCODE_STORAGE_DIR: path.dirname(db) });
      if (shared) {
        // ZCode manages its own network egress and removes the standard proxy
        // variables on startup. Keep the model relay on its local connection.
        env.ZCODE_NO_PROXY = [env.ZCODE_NO_PROXY ?? env.NO_PROXY, '127.0.0.1'].filter(Boolean).join(',');
        env.NODE_USE_ENV_PROXY = '0';
      }
      if (explicitNativeMode(config.authMode)) {
        const file = path.join(nativeRoot, 'zcode', 'provider.runtime.json');
        const { document } = await zcodeNativeProfile(config, config.authMode, modelId);
        if (reasoning) document.config.defaultModelSelection.options = { ...document.config.defaultModelSelection.options, reasoningLevel: reasoning };
        await atomicJson(file, document);
        env.ZCODE_PERSONAL_PROVIDER_CONFIG_FILE = file;
      } else if (config.authMode === 'api') {
        const api = await this.runtimeApi(harness); if (!api) throw new Error('请先在设置中保存 GLM API Key');
        const file = path.join(nativeRoot, 'zcode', 'provider.runtime.json');
        const providerId = config.provider || 'entrotect-glm';
        const modelId = config.model || 'glm-5.3';
        const rules = zcodeReasoningRules(modelId, providerId);
        // Its registry requires a choice even for a model with no verified
        // reasoning tiers. This internal option emits no upstream fields.
        if (shared && !rules.length) rules.push({ providerId, modelId, config: { optionSpecs: { reasoningLevel: { values: ['disabled'], map: '{}' } } } });
        const provider = { providerId, providerName: shared ? 'EntroTect API' : 'GLM API', config: {
          group: 'standard-personal', access: { type: 'api-key', apiKey: api.key },
          api: { type: 'openai-chat-completions', baseUrl: api.baseUrl }, personalModelIds: [modelId],
        } };
        await atomicJson(file, { schemaVersion: 1, config: {
          providerConfigRules: { providerRules: [provider] }, modelConfigRules: { providerModelRules: rules, manualProviderModelRules: [] },
          defaultModelSelection: { providerId, modelId, ...(reasoning ? { options: { reasoningLevel: reasoning } } : {}) },
        } });
        Object.assign(env, { ZCODE_PERSONAL_PROVIDER_CONFIG_FILE: file });
      }
    }
    return env;
  }
  async cleanupRuntime(nativeRoot: string) { await unlink(path.join(nativeRoot, 'zcode', 'provider.runtime.json')).catch(error => { if (error.code !== 'ENOENT') throw error; }); }
  async agentHealth(harness: AgentHarness): Promise<RuntimeHealth> {
    const config = this.value.agents?.[harness] ?? defaultAgentConnection(harness);
    const executable = await this.agentExecutable(harness);
    const detail = executable ? connectionDetail(config.authMode)
      : this.usesManagedLauncher(harness) ? '内置运行时缺失，请重新解压 EntroTect' : '请检查连接设置中的启动文件';
    return { harness, available: !!executable, executable: executable ?? config.executable, detail };
  }
  async health() {
    const bundled = bundledHarnesses.map(async harness => {
      const config = this.value[harness];
      try { await access(config.executable); if (config.args[0] && /\.(?:mjs|cjs|js)$/.test(config.args[0])) await access(config.args[0]); return { harness, available: true, executable: config.executable, detail: connectionDetail(config.authMode) }; }
      catch { return { harness, available: false, executable: config.executable, detail: '运行时尚未就绪，请配置启动路径' }; }
    });
    const agents = agentHarnesses.map(harness => this.agentHealth(harness));
    return Promise.all([...bundled, ...agents]);
  }
}
