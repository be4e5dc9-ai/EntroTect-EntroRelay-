import { agentHarnesses, connectionModes, harnesses, type AgentHarness, type ApiProtocol, type AuthMode, type Harness, type Settings } from './types';

export const harnessNames: Record<Harness, string> = { deepseek: 'DeepSeek Harness', zcode: 'ZCode', kimi: 'Kimi Code', opencode: 'OpenCode', codex: 'Codex' };
export const harnessApiProtocol = (harness: Harness): ApiProtocol => harness === 'deepseek' ? 'messages' : harness === 'codex' ? 'responses' : 'chat-completions';

export function isHarness(value: unknown): value is Harness { return harnesses.some(harness => harness === value); }
export function isAgentHarness(harness: Harness): harness is AgentHarness { return agentHarnesses.some(agent => agent === harness); }
export function supportsIsolatedLogin(harness: Harness): harness is 'kimi' | 'codex' { return harness === 'kimi' || harness === 'codex'; }
export function isAuthMode(value: unknown): value is AuthMode { return value === 'native' || connectionModes.some(mode => mode === value); }
export function usesLogin(mode: AuthMode) { return mode === 'login' || mode === 'native'; }
export function explicitNativeMode(mode: AuthMode): mode is 'login' | 'native-api' { return mode === 'login' || mode === 'native-api'; }

export function connectionFor(settings: Settings | undefined, harness: Harness) {
  return isAgentHarness(harness) ? settings?.agents?.[harness] : settings?.[harness];
}

export function sharedApiMode(settings: Settings | undefined, harness: Harness) {
  const mode = connectionFor(settings, harness)?.authMode;
  if (mode === 'api' && settings?.sharedApi?.application) return 'api';
  if (mode === 'native-api' && settings?.sharedApi?.standalone) return 'native-api';
}

export function defaultModel(settings: Settings | undefined, harness: Harness) {
  const config = connectionFor(settings, harness);
  const shared = sharedApiMode(settings, harness);
  if (shared === 'api') return settings!.sharedApi!.application!.model;
  if (shared === 'native-api') return settings!.sharedApi!.standalone!.model || `${harness}:default`;
  if (config && explicitNativeMode(config.authMode) && harness !== 'deepseek') return `${harness}:default`;
  return config?.model || (harness === 'deepseek' ? 'deepseek-flash' : harness === 'zcode' ? 'glm-5.3' : `${harness}:default`);
}

export function nativeModel(model: string | undefined) {
  if (!model || harnesses.some(harness => model === `${harness}:default`)) return undefined;
  return catalogModel(model)?.id ?? model;
}

export function modelHarness(settings: Settings | undefined, model: string, preferred?: Harness) {
  return catalogModel(model)?.harness ?? (preferred && defaultModel(settings, preferred) === model
    ? preferred : harnesses.find(harness => defaultModel(settings, harness) === model));
}

export const catalogModelId = (harness: AgentHarness, id: string) => `${harness}:model:${id}`;

export function catalogModel(value: string) {
  for (const harness of agentHarnesses) {
    const prefix = catalogModelId(harness, '');
    if (value.startsWith(prefix) && value.length > prefix.length) return { harness, id: value.slice(prefix.length) };
  }
}
