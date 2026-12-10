import { test, expect } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, readFile } from 'node:fs/promises';
import path from 'node:path';
import { atomicJson, Store } from './reference/store';
import { bridgeMessages, messagesToBridge } from './reference/portable-history';
import { launchTauri } from './tauri-launch';

test('the desktop reads relocated local snapshots and keeps legacy chat and project records', async () => {
  await mkdir('.local', { recursive: true });
  const root = await mkdtemp(path.resolve('.local/rust-storage-'));
  const workspace = path.join(root, 'project');
  const data = path.join(root, 'data');
  const id = randomUUID();
  const time = Date.now();
  const name = 'legacy.hbridge.json';
  const old = path.join(root, 'old-profile', name);
  const local = path.join(data, 'conversations', id, 'context', name);
  const bundle = (text: string) => messagesToBridge([{ role: 'user', time, text }],
    { id, title: 'Legacy chat', cwd: workspace, createdAt: time, updatedAt: time });
  await mkdir(workspace);
  await atomicJson(old, bundle('STANDALONE-OLD'));
  const outside = await readFile(old);
  await atomicJson(local, bundle('WORKBENCH-LOCAL'));
  await atomicJson(path.join(data, 'conversations.json'), [{ id, title: 'Legacy chat', workspace, harness: 'codex',
    canonicalPath: old, createdAt: time, updatedAt: time, state: 'idle', revision: 1, bindings: {},
  }]);
  const app = await launchTauri({ ...process.env, ENTROTECT_DATA_DIR: data });
  let newId: string | undefined;
  try {
    const page = await app.firstWindow();
    const result = await page.evaluate(async ({ id, workspace }) => {
      const api = window.entrotect!;
      const { canonical } = await api.context(id);
      await api.addProject(workspace, 'codex');
      const chat = await api.createConversation(workspace, 'codex');
      return { canonical, newId: chat.id };
    }, { id, workspace });
    expect(bridgeMessages(result.canonical as Parameters<typeof bridgeMessages>[0]).map(item => item.text)).toEqual(['WORKBENCH-LOCAL']);
    newId = result.newId;
  } finally { await app.close(); }
  const prior = new Store(data); await prior.init();
  expect(prior.projects()).toContain(workspace);
  expect(prior.get(id).title).toBe('Legacy chat');
  expect(prior.get(newId!).workspace).toBe(workspace);
  expect(await readFile(old)).toEqual(outside);
});
