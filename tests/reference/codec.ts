import { readFile } from 'node:fs/promises';
import { randomUUID } from 'node:crypto';
import path from 'node:path';
import type { Conversation, Harness, Settings } from '../../shared/types';
import { explicitNativeMode, isAgentHarness, nativeModel, sharedApiMode } from '../../shared/harnesses';
import { Store } from './store';
import { effectiveReasoning, sharedZcodeReasoning } from '../../shared/reasoning';
import { nativeSqlite } from './native-sqlite';
import type { LocalContext } from './local-context';
import type { Agents } from './agents';
import type { AgentClient } from './agent-client';
import type { KimiCheckpoint } from './kimi-history';
import { zcodeNativeProfile } from './native-providers';

export class ContextCodec {
  constructor(private store: Store, private settings: () => Settings, private node: string, private agents: Agents, readonly context: LocalContext) {}
  nativeRoot(c: Conversation) { return path.join(this.store.directory(c.id), 'native'); }
  private deepSeekHome(c: Conversation) { return path.join(this.nativeRoot(c), 'deepseek'); }
  database(c: Conversation) { return path.join(this.nativeRoot(c), 'zcode', 'db.sqlite'); }

  async snapshot(c: Conversation, publish = true, resident?: AgentClient, checkpoint?: KimiCheckpoint, usageCursor?: number | string) {
    const binding = c.bindings[c.harness];
    if (!binding) throw new Error('尚未创建原生会话');
    let file: string;
    if (isAgentHarness(c.harness)) {
      const { archive, resume, reports, checkpoint: saved } = await this.agents.snapshot(c, c.harness, binding, resident, checkpoint, usageCursor);
      file = await this.context.save(c, binding.sessionId, archive, resume);
      if (reports.length) await this.store.append(c.id, 'native', { kind: 'model-usage', harness: c.harness, runSessionId: binding.sessionId, reports });
      binding.nativeCheckpoint = saved;
    } else if (c.harness === 'deepseek') {
      file = await this.context.snapshotDeepseek(c, binding.sessionId, this.deepSeekHome(c));
    } else {
      file = await this.context.snapshotZcode(c, binding.sessionId, this.node, this.database(c));
    }
    c.canonicalPath = file; c.canonicalRevision = c.revision; c.lastSyncAt = Date.now(); binding.revision = c.revision;
    if (publish) await this.store.save(c);
    return file;
  }

  async import(c: Conversation, target: Harness) {
    if (!c.canonicalPath) throw new Error('当前对话尚无可转换的上下文');
    if (isAgentHarness(target)) {
      return this.agents.import(c, target, c.canonicalPath);
    }
    if (target === 'deepseek') {
      const sessionId = await this.context.seedDeepseek(c, c.canonicalPath, this.deepSeekHome(c));
      return { sessionId, revision: c.revision };
    }
    const sessionId = `sess_${randomUUID()}`;
    const modelSelection = await this.zcodeModelSelection(c);
    await this.context.seedZcode(c, c.canonicalPath, sessionId, modelSelection, this.node, this.database(c));
    return { sessionId, revision: c.revision };
  }

  async configureZcodeModel(c: Conversation, sessionId: string) {
    const modelSelection = await this.zcodeModelSelection(c);
    await nativeSqlite(this.node, { action: 'configureModel', target: this.database(c), sessionId, modelSelection });
  }

  private async zcodeModelSelection(c: Conversation) {
    const selected = nativeModel(c.modelId);
    const config = { ...this.agents.settings.runtimeConfig('zcode'), ...(selected ? { model: selected } : {}), reasoning: effectiveReasoning({ ...c, harness: 'zcode' }, this.settings()) };
    if (sharedApiMode(this.settings(), 'zcode')) config.reasoning ??= sharedZcodeReasoning(config.model);
    if (explicitNativeMode(config.authMode)) {
      const { selection: resolved } = await zcodeNativeProfile(this.settings().zcode, config.authMode, selected);
      if (config.reasoning) resolved.options = { ...resolved.options, reasoningLevel: config.reasoning };
      return resolved;
    }
    let selection: any = config.provider && config.model ? { providerId: config.provider, modelId: config.model } : undefined;
    if (!selection && config.authMode === 'api') selection = { providerId: config.provider || 'entrotect-glm', modelId: config.model || 'glm-5.3' };
    if (!selection) {
      try { selection = JSON.parse(await readFile(path.join(config.home, '.zcode', 'v2', 'provider_config.json'), 'utf8')).config?.defaultModelSelection; }
      catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error; }
    }
    if (!selection) throw new Error('请在 ZCode 原生配置中选择默认模型，或在连接设置中填写 Provider ID 和模型 ID');
    const nativeAlias = config.authMode === 'native' && selection.modelId?.toLowerCase() === selected?.toLowerCase();
    if (selected && !nativeAlias) selection = { ...selection, modelId: selected };
    if (config.reasoning) selection = { ...selection, options: { ...selection.options, reasoningLevel: config.reasoning } };
    return selection;
  }
}
