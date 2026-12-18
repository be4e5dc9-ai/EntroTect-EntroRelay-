import { expect, test } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { defaultAgentConnection } from './reference/settings';
import { atomicJson } from './reference/store';
import { bridgePayloadChecksum, messagesToBridge } from './reference/portable-history';
import { modelFixture } from './fixture-server';
import { launchTauri } from './tauri-launch';

test('an archived conversation resumes through all five local Harnesses using only its retained context', async () => {
  const key = 'local-fixture-only';
  const fixture = await modelFixture({ deepseekKey: key });
  await mkdir('.local', { recursive: true });
  const data = await mkdtemp(path.resolve('.local/internal-relay-'));
  const workspace = path.join(data, 'project');
  const deepseekHome = path.join(data, 'deepseek-login');
  const deepseekCredentials = path.join(deepseekHome, '.credentials.yaml');
  const oldDeepseekCredentials = 'version: 1\nrefs:\n  DEEPSEEK_API_KEY: native-fixture-key\n';
  const codexHome = path.join(data, 'codex-login');
  const standalone = path.join(codexHome, 'sessions', 'existing.jsonl');
  await mkdir(workspace);
  await mkdir(deepseekHome);
  await writeFile(deepseekCredentials, oldDeepseekCredentials, { mode: 0o600 });
  await mkdir(path.dirname(standalone), { recursive: true });
  await writeFile(standalone, 'standalone history fixture\n');
  const baseUrl = fixture.origin + '/v1';
  await atomicJson(path.join(data, 'settings.json'), {
    defaultWorkspace: workspace, startup: { followLast: false },
    deepseek: { home: deepseekHome, authMode: 'api', provider: 'deepseek-official',
      model: 'deepseek-flash', baseUrl: fixture.origin },
    zcode: { home: path.join(data, 'zcode-login'), authMode: 'api', provider: 'fixture', model: 'glm-5.3', baseUrl },
    agents: {
      kimi: { ...defaultAgentConnection('kimi'), authMode: 'api', model: 'kimi-fixture', baseUrl, home: path.join(data, 'kimi-login') },
      opencode: { ...defaultAgentConnection('opencode'), authMode: 'api', provider: 'fixture', model: 'fixture/opencode-model', baseUrl, home: path.join(data, 'opencode-login') },
      codex: { ...defaultAgentConnection('codex'), authMode: 'api', model: 'gpt-5.4', baseUrl, home: codexHome },
    },
  });
  const id = randomUUID(), time = Date.now();
  const title = 'Compacted local chat';
  const original = path.join(data, 'conversations', id, 'context', 'legacy.hbridge.json');
  const older = { role: 'user' as const, text: 'ARCHIVED-ONLY-MESSAGE-42', time };
  const resume = { role: 'user' as const, text: 'RETAINED-CONTEXT-43', time: time + 1 };
  await atomicJson(original, messagesToBridge([older, resume], {
    id, title, cwd: workspace, createdAt: time, updatedAt: time + 1, source: 'codex',
  }, [resume]));
  await atomicJson(path.join(data, 'conversations.json'), [{
    id, title, workspace, harness: 'codex', createdAt: time, updatedAt: time + 1,
    revision: 1, state: 'idle', canonicalPath: original, harnessMode: 'auto',
    bindings: { codex: { sessionId: 'legacy-standalone-id', revision: 1, location: codexHome } },
  }]);
  const app = await launchTauri({
    ...process.env, ENTROTECT_DATA_DIR: data, OPENCODE_DISABLE_MODELS_FETCH: 'true',
    XDG_CONFIG_HOME: path.join(data, 'xdg-config'), XDG_CACHE_HOME: path.join(data, 'xdg-cache'),
    XDG_STATE_HOME: path.join(data, 'xdg-state'),
  });
  try {
    const page = await app.firstWindow();
    await page.evaluate(async key => {
      const api = window.entrotect!;
      await api.saveSettings((await api.bootstrap()).settings, { deepseek: key, zcode: key, kimi: key, opencode: key, codex: key });
    }, key);
    let priorReply = '';
    const sequence = [
      ['deepseek', 'deepseek-flash'], ['zcode', 'glm-5.3'], ['kimi', 'kimi-fixture'],
      ['opencode', 'fixture/opencode-model'], ['codex', 'gpt-5.4'],
    ] as const;
    for (const [harness, model] of sequence) {
      const prompt = `LOCAL-QUESTION-${harness}`;
      const reply = `LOCAL-REPLY-${harness}`;
      fixture.reply(reply);
      const requestsBeforeSwitch = fixture.requests.length;
      const before = await page.evaluate(async id => (await window.entrotect!.loadConversation(id)).conversation, id);
      const modelOnly = await page.evaluate(({ id, model }) => window.entrotect!.selectModel(id, model), { id, model });
      expect(modelOnly).toMatchObject({ harness: before.harness, modelId: model, revision: before.revision });
      expect(modelOnly.bindings).toEqual(before.bindings);
      const selected = await page.evaluate(({ id, harness }) => window.entrotect!.switchHarness(id, harness), { id, harness });
      expect(selected.harness).toBe(harness);
      expect(selected.modelId).toBe(model);
      expect(selected.id).toBe(id);
      if (harness === 'codex') expect(selected.bindings.codex?.location).toBe(path.join(data, 'agents', 'codex'));
      expect(fixture.requests.slice(requestsBeforeSwitch).filter(request => /(?:messages|chat\/completions|responses)$/.test(request.path))).toHaveLength(0);
      await page.evaluate(({ id, prompt }) => window.entrotect!.send(id, prompt), { id, prompt });
      await expect.poll(async () => {
        const { conversation, items } = await page.evaluate(id => window.entrotect!.loadConversation(id), id);
        return conversation.error ?? (conversation.state === 'idle' && items.some(item => item.kind === 'assistant' && item.text.includes(reply)));
      }, { timeout: 40_000 }).toBe(true);
      const request = fixture.requests.find(row => JSON.stringify(row.body).includes(prompt));
      const sent = JSON.stringify(request?.body);
      expect(sent).toContain('RETAINED-CONTEXT-43');
      if (priorReply) expect(sent).toContain(priorReply);
      for (const [previous] of sequence.slice(0,sequence.findIndex(([h]) => h === harness))) {
        expect(sent.split('LOCAL-QUESTION-' + previous)).toHaveLength(2);
      }
      expect(sent).not.toContain('ARCHIVED-ONLY-MESSAGE-42');
      const saved = await page.evaluate(id => window.entrotect!.context(id), id);
      const canonical = saved.canonical as { sha256: string; payload: { sessions: { events: unknown[]; resume_events: unknown[] }[] } };
      expect(canonical.sha256).toBe(bridgePayloadChecksum(canonical.payload));
      expect(JSON.stringify(canonical.payload.sessions[0].events)).toContain('ARCHIVED-ONLY-MESSAGE-42');
      expect(JSON.stringify(canonical.payload.sessions[0].events).split(prompt)).toHaveLength(2);
      expect(JSON.stringify(canonical.payload.sessions[0].resume_events)).not.toContain('ARCHIVED-ONLY-MESSAGE-42');
      priorReply = reply;
    }
  } finally { await app.close(); await fixture.close(); }
  expect(await readFile(standalone, 'utf8')).toBe('standalone history fixture\n');
  expect((await readFile(deepseekCredentials, 'utf8')).includes('DEEPSEEK_API_KEY: native-fixture-key')).toBe(true);
});
