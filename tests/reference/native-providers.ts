import { readFile } from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import JSON5 from 'json5';
import { parse as parseToml, stringify as stringifyToml, type TomlTable } from 'smol-toml';
import { parse as parseYaml } from 'yaml';
import { modelReasoning } from '../../shared/reasoning';
import { harnessNames } from '../../shared/harnesses';
import type { ApiEndpoint, ApiProtocol, Harness, LaunchConfig } from '../../shared/types';
import { cachedCodexAccount, codexCredentialStore } from './native-account';

type NativeMode = 'login' | 'native-api';
type Fields = Record<string, unknown>;
type ZCodeSelection = { providerId: string; modelId: string; options?: { reasoningLevel?: string } };
export interface ApiCredentials extends ApiEndpoint { key: string; }

function fields(value: unknown): Fields {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Fields : {};
}

function nonEmpty(value: unknown): string | undefined {
  return typeof value === 'string' && value.trim() ? value.trim() : undefined;
}

function configuredKey(value: unknown) {
  const raw = nonEmpty(value);
  const ref = raw && /^\{env:([a-zA-Z_][a-zA-Z0-9_]*)\}$/.exec(raw);
  if (ref) return nonEmpty(process.env[ref[1]]);
  return raw && !/^(?:\$\{|\{(?:env|file):)/.test(raw) ? raw : undefined;
}

function strings(value: unknown): string[] {
  return Array.isArray(value) ? value.flatMap(item => nonEmpty(item) ?? []) : [];
}

async function readOptional(file: string) {
  return readFile(file, 'utf8').catch(error => {
    if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    return undefined;
  });
}

async function readNativeJson(file: string, errorMessage: string): Promise<Fields> {
  const text = await readOptional(file);
  if (text === undefined) return {};
  try { return fields(JSON5.parse(text)); }
  catch { throw new Error(errorMessage); }
}

type ZCodeProvider = { id: string; models: string[]; mode: NativeMode; family?: string; key?: string; api?: Fields };

function zcodeProviderRules(document: Fields) {
  const rules = fields(fields(document.config).providerConfigRules).providerRules;
  return Array.isArray(rules) ? rules.map(fields) : [];
}

function zcodeProviderId(value: string) {
  const builtin = /^builtin:(bigmodel|zai)(?:-(coding-plan|start-plan))?$/.exec(value);
  if (!builtin) return value;
  const [, family, plan] = builtin;
  return plan ? `account:${family}-${plan === 'coding-plan' ? 'individual-coding-plan' : plan}` : `${family}-api`;
}

export async function zcodeNativeProfile(config: LaunchConfig, mode: NativeMode, model?: string) {
  const profile = path.join(config.home, '.zcode', 'v2');
  const builtinPath = process.env.ZCODE_BUILTIN_PROVIDER_CONFIG_FILE ||
    (path.isAbsolute(config.args[0] ?? '') ? path.join(path.dirname(config.args[0]), 'provider', 'zcode-builtin.json') : undefined);
  const [personal, credentials, builtin] = await Promise.all([
    readNativeJson(path.join(profile, 'provider_config.json'), '无法读取 ZCode 原生供应商配置。'),
    readNativeJson(path.join(profile, 'credentials.json'), '无法读取 ZCode 原生凭据。'),
    builtinPath ? readNativeJson(builtinPath, '无法读取 ZCode 内置供应商配置。') : {},
  ]);
  const configuredDefault = fields(fields(personal.config).defaultModelSelection);
  const defaultId = zcodeProviderId(nonEmpty(configuredDefault.providerId) ?? '');
  const defaultModel = nonEmpty(configuredDefault.modelId);
  const builtinById = new Map(zcodeProviderRules(builtin).map(row => [nonEmpty(row.providerId), fields(row.config)]));
  const providers: ZCodeProvider[] = [];
  const personalRules = zcodeProviderRules(personal);
  for (const row of personalRules) {
    const id = nonEmpty(row.providerId);
    const rule = fields(row.config);
    const access = fields(rule.access);
    const key = nonEmpty(access.apiKey);
    if (!id || !key || !['api-key', 'zhipu-coding-plan-api-key'].includes(String(access.type))) continue;
    providers.push({ id, mode: 'native-api', key, api: { ...fields(builtinById.get(id)?.api), ...fields(rule.api) },
      models: [...strings(rule.personalModelIds), ...strings(rule.builtinModelIds), ...strings(builtinById.get(id)?.builtinModelIds)] });
  }
  // The CLI also stores keys entered via its Coding Plan login command. Its
  // auth-source record distinguishes those keys from actual OAuth logins.
  for (const [id, rule] of builtinById) {
    const access = fields(rule.access);
    const family = nonEmpty(access.accountType);
    if (!id || access.type !== 'zhipu-account' || !family) continue;
    const identity = nonEmpty(credentials[`account-provider:${id}:identity`]);
    if (!identity) continue;
    const source = credentials[`account-provider:${id}:auth-source`];
    const key = nonEmpty(source === 'manual'
      ? credentials[`account-provider:coding-plan:${id}:account:${encodeURIComponent(identity)}:api-key`]
      : credentials[`oauth:${family}:access_token`]);
    if (key) providers.push({ id, mode: source === 'manual' ? 'native-api' : 'login', family, models: strings(rule.builtinModelIds),
      ...(source === 'manual' ? { key, api: fields(rule.api) } : {}) });
  }

  const matching = providers.filter(provider => provider.mode === mode);
  if (!matching.length) throw new Error(mode === 'login' ? '请先在独立 ZCode 中登录套餐账号。' : '请先在独立 ZCode 中保存 API Key 并配置模型。');
  const activeFamily = credentials['oauth:active_provider'];
  const active = mode === 'login' ? matching.filter(provider => provider.family === activeFamily) : [];
  const hasModel = (provider: ZCodeProvider, name: string) => provider.models.some(id => id.toLowerCase() === name.toLowerCase());
  const byModel = model ? matching.filter(provider => hasModel(provider, model)) : [];
  const preferred = matching.find(provider => provider.id === defaultId);
  const provider = preferred && (!model || hasModel(preferred, model) || preferred.models.length === 0) ? preferred
    : byModel.length === 1 ? byModel[0] : active.length === 1 ? active[0] : matching.length === 1 ? matching[0] : undefined;
  if (!provider) throw new Error('独立 ZCode 有多个可用连接，请在独立端为此凭据来源设定默认模型。');
  const nativeDefault = provider.id === defaultId ? defaultModel : undefined;
  if (model && provider.models.length && !hasModel(provider, model) && nativeDefault?.toLowerCase() !== model.toLowerCase()) {
    throw new Error('所选 ZCode 模型不属于当前凭据来源。');
  }
  const modelId = (model && (provider.models.find(id => id.toLowerCase() === model.toLowerCase()) || model))
    || nativeDefault || provider.models[0];
  if (!modelId) throw new Error('请在独立 ZCode 中为当前凭据来源选择模型。');
  const savedEffort = provider.id === defaultId ? nonEmpty(fields(configuredDefault.options).reasoningLevel) : undefined;
  const declared = modelReasoning(modelId, 'zcode');
  const preferredEffort = config.reasoning ?? declared.defaultLevel;
  const effort = savedEffort ?? declared.levels.find(level => level.id === preferredEffort || level.nativeValue === preferredEffort)?.nativeValue;
  const selection: ZCodeSelection = { providerId: provider.id, modelId, ...(effort ? { options: { reasoningLevel: effort } } : {}) };
  return { selection, apiKey: provider.key, api: provider.api, document: { schemaVersion: 1, config: {
    providerOrder: [provider.id],
    providerConfigRules: { providerRules: personalRules.filter(rule => rule.providerId === provider.id) },
    modelConfigRules: fields(personal.config).modelConfigRules ?? { providerModelRules: [], manualProviderModelRules: [] },
    defaultModelSelection: selection,
  } } };
}

function kimiCredential(entry: Fields): NativeMode | undefined {
  const api = nonEmpty(entry.api_key ?? entry.apiKey) || nonEmpty(entry.api_key_env ?? entry.apiKeyEnv)
    || nonEmpty(fields(entry.env).KIMI_API_KEY);
  const oauth = nonEmpty(fields(entry.oauth).key);
  if (api && oauth) throw new Error('Kimi Code 原生配置为同一个模型同时设置了账号和 API Key。');
  return api ? 'native-api' : oauth ? 'login' : undefined;
}

export function kimiConfigForMode(source: string | undefined, mode: NativeMode) {
  let config: TomlTable;
  try { config = parseToml(source || ''); }
  catch { throw new Error('无法读取 Kimi Code 原生配置。'); }
  const providers = fields(config.providers);
  const models = fields(config.models);
  const defaultProvider = nonEmpty(config.default_provider ?? config.defaultProvider);
  const preferred = nonEmpty(config.default_model ?? config.defaultModel);
  const matching = Object.entries(models).flatMap(([id, value]) => {
    const model = fields(value);
    const provider = nonEmpty(model.provider) ?? defaultProvider;
    if (!provider || !Object.hasOwn(providers, provider) || (kimiCredential(model) ?? kimiCredential(fields(providers[provider]))) !== mode) return [];
    return [{ id, provider }];
  });
  if (!matching.length) throw new Error(mode === 'login' ? '请先登录 Kimi Code 套餐账号。' : '请先在独立 Kimi Code 中保存 API Key 并配置模型。');
  const picked = matching.find(model => model.id === preferred) ?? matching[0];
  const matchingProviders = new Set(matching.map(model => model.provider));
  // Each run has its own settings. Keep the native configuration and its
  // credential files available to the original client and its token refresh.
  const projected: TomlTable = { ...config,
    providers: Object.fromEntries(Object.entries(config.providers as TomlTable)
      .filter(([id]) => matchingProviders.has(id))),
    models: Object.fromEntries(matching.map(({ id }) => [id, (config.models as TomlTable)[id]])),
    default_model: picked.id, default_provider: picked.provider,
  };
  delete projected.defaultModel;
  delete projected.defaultProvider;
  return stringifyToml(projected);
}

function openCodeCredential(record: Fields, provider: Fields): NativeMode | undefined {
  const hasKey = !!nonEmpty(fields(provider.options).apiKey);
  if (record.type === 'oauth' && nonEmpty(record.access) || record.type === 'wellknown' && nonEmpty(record.token)) {
    // Both methods on the same provider make its runtime precedence unclear.
    return hasKey ? undefined : 'login';
  }
  return hasKey || record.type === 'api' && nonEmpty(record.key) ? 'native-api' : undefined;
}

export async function openCodeConfigForMode(home: string, cwd: string, mode: NativeMode) {
  const data = await readNativeJson(path.join(home, 'auth.json'), '无法读取 OpenCode 原生凭据。');
  const configHome = path.join(process.env.XDG_CONFIG_HOME || path.join(os.homedir(), '.config'), 'opencode');
  const configPaths = [path.join(configHome, 'config.json'), path.join(configHome, 'opencode.json'),
    path.join(configHome, 'opencode.jsonc'), process.env.OPENCODE_CONFIG,
    path.join(cwd, 'opencode.json'), path.join(cwd, 'opencode.jsonc')];
  const configs = await Promise.all(configPaths.flatMap(file => file ? [readNativeJson(file, '无法读取 OpenCode 原生配置。')] : []));
  const providers: Fields = Object.assign({}, ...configs.map(config => fields(config.provider)));
  const preferred = configs.reverse().map(config => nonEmpty(config.model)).find(Boolean);
  const allowed = [...new Set([...Object.keys(data), ...Object.keys(providers)])].filter(id =>
    openCodeCredential(fields(data[id]), fields(providers[id])) === mode);
  if (!allowed.length) throw new Error(mode === 'login' ? '请先在独立 OpenCode 中登录供应商账号。' : '请先在独立 OpenCode 中保存 API Key。');
  return {
    enabled_providers: allowed,
    provider: Object.fromEntries(allowed.map(id => [id, {}])),
    model: preferred && allowed.includes(preferred.split('/')[0]) ? preferred : '',
  };
}

function apiProtocol(value: unknown, fallback: ApiProtocol): ApiProtocol {
  if (typeof value !== 'string') return fallback;
  const format = value.toLowerCase();
  if (/anthropic|messages/.test(format)) return 'messages';
  if (format.includes('responses') || format === '@ai-sdk/openai') return 'responses';
  return fallback;
}

async function nativeYaml(file: string): Promise<unknown> {
  const source = await readOptional(file);
  try { return source ? parseYaml(source, { maxAliasCount: 20, logLevel: 'silent' }) : undefined; }
  catch { throw new Error('无法读取 DeepSeek 原生 API 配置。'); }
}

async function deepSeekApi(config: LaunchConfig) {
  const patches = ['sdk', 'tui', 'web', 'desktop'].map(profile => path.join(config.home, 'profiles', profile, 'cordis.patch.yml'));
  patches.push(path.join(config.home, 'cordis.patch.yml'));
  const [settings, imported, credentials, ...layers] = await Promise.all([
    nativeYaml(path.join(config.home, 'settings.yaml')), nativeYaml(path.join(config.home, 'settings.yaml.imported')),
    nativeYaml(path.join(config.home, '.credentials.yaml')), ...patches.map(nativeYaml),
  ]);
  const provider = Object.assign({}, fields(fields(imported)['llm-deepseek']), fields(fields(settings)['llm-deepseek']),
    ...layers.flatMap(layer => Array.isArray(layer) ? layer.map(fields).filter(entry => entry.id === 'llm-deepseek').map(entry => fields(entry.config)) : []));
  const model = Array.isArray(provider.models) ? nonEmpty(fields(provider.models[0]).id) : undefined;
  return { key: nonEmpty(fields(fields(credentials).refs)[nonEmpty(provider.apiKeyEnv) || 'DEEPSEEK_API_KEY']),
    baseUrl: nonEmpty(provider.baseURL) || 'https://api.deepseek.com/anthropic',
    model: model || config.model || 'deepseek-flash', protocol: 'messages' as const };
}

async function kimiApi(config: LaunchConfig) {
  const source = await readOptional(path.join(config.home, 'config.toml'));
  const projected = parseToml(kimiConfigForMode(source, 'native-api'));
  const model = fields(fields(projected.models)[String(projected.default_model)]);
  const provider = fields(fields(projected.providers)[String(model.provider ?? projected.default_provider)]);
  const options = { ...provider, ...model };
  const ref = nonEmpty(options.api_key_env ?? options.apiKeyEnv);
  return { key: nonEmpty(options.api_key ?? options.apiKey) || nonEmpty(fields(options.env).KIMI_API_KEY) || (ref && nonEmpty(process.env[ref])),
    baseUrl: nonEmpty(options.base_url ?? options.baseURL), model: nonEmpty(model.model), protocol: apiProtocol(provider.type, 'chat-completions') };
}

const knownOpenCodeApis: Record<string, { api: string; npm: string }> = {
  openai: { api: 'https://api.openai.com/v1', npm: '@ai-sdk/openai' },
  anthropic: { api: 'https://api.anthropic.com/v1', npm: '@ai-sdk/anthropic' },
  opencode: { api: 'https://opencode.ai/zen/v1', npm: '@ai-sdk/openai-compatible' },
  deepseek: { api: 'https://api.deepseek.com/v1', npm: '@ai-sdk/openai-compatible' },
};

async function openCodeApi(config: LaunchConfig) {
  const data = await readNativeJson(path.join(config.home, 'auth.json'), '无法读取 OpenCode 原生凭据。');
  const configHome = path.join(process.env.XDG_CONFIG_HOME || path.join(os.homedir(), '.config'), 'opencode');
  // Shared native credentials use the user's standalone configuration. A
  // project-local provider must not redirect another Harness's saved key.
  const files = [path.join(configHome, 'config.json'), path.join(configHome, 'opencode.json'), path.join(configHome, 'opencode.jsonc'), process.env.OPENCODE_CONFIG];
  const configs = await Promise.all(files.flatMap(file => file ? [readNativeJson(file, '无法读取 OpenCode 原生配置。')] : []));
  const providers = Object.fromEntries(configs.flatMap(value => Object.entries(fields(value.provider))));
  const defaultRoute = [...configs].reverse().map(value => nonEmpty(value.model)).find(Boolean)?.split('/');
  const eligible = [...new Set([...Object.keys(data), ...Object.keys(providers)])].filter(id =>
    openCodeCredential(fields(data[id]), fields(providers[id])) === 'native-api');
  const id = eligible.includes(defaultRoute?.[0] ?? '') ? defaultRoute![0] : eligible.length === 1 ? eligible[0] : undefined;
  if (!id) throw new Error('请在独立 OpenCode 中为 API Key 选择默认模型。');
  const provider = fields(providers[id]);
  const options = fields(provider.options);
  const auth = fields(data[id]);
  const cache = path.join(process.env.XDG_CACHE_HOME || path.join(os.homedir(), '.cache'), 'opencode', 'models.json');
  const registry = await readNativeJson(cache, '无法读取 OpenCode 模型目录。').catch((): Fields => ({}));
  const listed = fields(registry[id]);
  const model = (defaultRoute?.[0] === id ? defaultRoute.slice(1).join('/') : '') || Object.keys(fields(provider.models))[0];
  const modelConfig = fields(fields(provider.models)[model]);
  const modelApi = fields(modelConfig.provider);
  return { key: configuredKey(options.apiKey) || (auth.type === 'api' ? nonEmpty(auth.key) : undefined),
    baseUrl: nonEmpty(options.baseURL) || nonEmpty(modelApi.api) || nonEmpty(provider.api) || nonEmpty(listed.api) || knownOpenCodeApis[id]?.api,
    model, protocol: apiProtocol(modelApi.npm ?? provider.npm ?? listed.npm ?? knownOpenCodeApis[id]?.npm, 'chat-completions') };
}

type CodexStoredKey = (home: string) => Promise<string | undefined>;

async function codexApi(config: LaunchConfig, keychain?: CodexStoredKey) {
  const source = await readOptional(path.join(config.home, 'config.toml'));
  let settings: TomlTable;
  try { settings = parseToml(source || ''); }
  catch { throw new Error('无法读取 Codex 原生 API 配置。'); }
  const id = nonEmpty(settings.model_provider) || 'openai';
  const provider = fields(fields(settings.model_providers)[id]);
  const envKey = nonEmpty(provider.env_key);
  const key = envKey && nonEmpty(process.env[envKey]);
  const store = await codexCredentialStore(config.home);
  const account = !key && store === 'file' ? await cachedCodexAccount(config.home) : undefined;
  const saved = account?.type === 'apiKey' ? account.apiKey : !key && store !== 'file' && keychain ? await keychain(config.home) : undefined;
  return { key: key || saved, baseUrl: nonEmpty(provider.base_url ?? settings.openai_base_url) || (id === 'openai' ? 'https://api.openai.com/v1' : undefined),
    model: nonEmpty(settings.model) || config.model, protocol: apiProtocol(provider.wire_api, 'responses') };
}

export async function standaloneApiCredentials(harness: Harness, config: LaunchConfig, keychain?: CodexStoredKey, modelOverride?: string): Promise<ApiCredentials> {
  let origin: Partial<ApiCredentials>;
  switch (harness) {
    case 'deepseek': origin = await deepSeekApi(config); break;
    case 'kimi': origin = await kimiApi(config); break;
    case 'opencode': origin = await openCodeApi(config); break;
    case 'codex': origin = await codexApi(config, keychain); break;
    case 'zcode': {
      const profile = await zcodeNativeProfile(config, 'native-api');
      origin = { key: profile.apiKey, baseUrl: nonEmpty(profile.api?.baseUrl), model: profile.selection.modelId,
        protocol: apiProtocol(profile.api?.type, 'chat-completions') };
      break;
    }
  }
  const { key, baseUrl, protocol } = origin;
  const model = modelOverride || origin.model;
  if (!key || /[\r\n]/.test(key) || /^(?:\$\{|\{env:|\{file:)/.test(key) || !baseUrl || !model || !protocol) {
    throw new Error(`请在独立 ${harnessNames[harness]} 中保存可读取的 API Key、地址和默认模型。`);
  }
  return { key, baseUrl, model, protocol };
}
