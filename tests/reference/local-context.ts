import { randomUUID } from 'node:crypto';
import { mkdir, readFile, realpath, stat, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { projectKey } from '../../shared/project-path';
import type { Conversation } from '../../shared/types';
import { bridgeEntries, bundledContext, contextSuffix, messagesToBridge, type BridgeHistory, type PortableEntry } from './portable-history';
import type { Store } from './store';
import { nativeSqlite } from './native-sqlite';
import { readZCodeContext, zcodeContextMessages } from './zcode-context';
import { readDeepSeekContext, writeDeepSeekContext } from './dsh-context';

type ContextHost = (request: Record<string, unknown>) => Promise<unknown>;
type View = 'resume' | 'archive';

export class LocalContext {
  constructor(private readonly store: Store, private readonly host?: ContextHost) {}

  private session(c: Conversation, id: string) {
    return { id, title: c.title, cwd: c.workspace, createdAt: c.createdAt, updatedAt: c.updatedAt, source: c.harness, revision: c.revision };
  }

  async save(c: Conversation, id: string, archive: readonly PortableEntry[], retained?: readonly PortableEntry[]) {
    const session = this.session(c, id);
    if (this.host) return this.host({ action: 'save', id: c.id, session, archive, retained, exportedAt: new Date().toISOString() }) as Promise<string>;
    const directory = path.join(this.store.directory(c.id), 'context');
    await mkdir(directory, { recursive: true });
    const file = path.join(directory, `revision-${c.revision}-${randomUUID()}${contextSuffix}`);
    await writeFile(file, JSON.stringify(messagesToBridge(archive, session, retained)), { flag: 'wx' });
    return file;
  }

  async locate(id: string, file: string): Promise<string | null> {
    if (this.host) return this.host({ action: 'locate', id, file }) as Promise<string | null>;
    const name = path.basename(file);
    if (![contextSuffix, '.hbridge.json'].some(suffix => name.endsWith(suffix))) throw new Error('统一上下文文件无效');
    try {
      const dir = await realpath(path.join(this.store.directory(id), 'context'));
      const root = await realpath(this.store.root);
      const actual = await realpath(path.join(dir, name));
      if (projectKey(path.dirname(actual)) !== projectKey(dir) || path.relative(root, dir).startsWith('..') ||
          !(await stat(actual)).isFile()) throw new Error('上下文不在应用的对话目录中');
      return actual;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null;
      throw error;
    }
  }

  async read(id: string, file: string): Promise<BridgeHistory> {
    if (this.host) return this.host({ action: 'read', id, file }) as Promise<BridgeHistory>;
    const local = await this.locate(id, file);
    if (!local) throw new Error('找不到工作台保存的统一上下文');
    return JSON.parse(await readFile(local, 'utf8'));
  }

  async entries(id: string, file: string, view: View) {
    if (this.host) return this.host({ action: 'entries', id, file, view }) as Promise<PortableEntry[]>;
    return bridgeEntries(await this.read(id, file), view);
  }

  async views(id: string, file: string) {
    if (this.host) return this.host({ action: 'views', id, file }) as Promise<{ archive: PortableEntry[]; retained: PortableEntry[] }>;
    const document = await this.read(id, file);
    return { archive: bridgeEntries(document, 'archive'), retained: bridgeEntries(document, 'resume') };
  }

  async bundle(id: string, file: string) {
    if (this.host) return this.host({ action: 'bundle', id, file }) as Promise<ReturnType<typeof bundledContext>>;
    return bundledContext(await this.read(id, file));
  }

  async snapshotZcode(c: Conversation, sessionId: string, node: string, database: string): Promise<string> {
    if (this.host) {
      return this.host({ action: 'snapshotZcode', id: c.id, session: this.session(c, sessionId), exportedAt: new Date().toISOString() }) as Promise<string>;
    }
    const native = await readZCodeContext(node, database, sessionId);
    return this.save(c, sessionId, native.history, native.retained);
  }

  async seedZcode(c: Conversation, file: string, sessionId: string, modelSelection: unknown, node: string, database: string) {
    const seed = { sessionId, workspace: c.workspace, title: c.title, modelSelection, createdAt: c.createdAt };
    if (this.host) {
      await this.host({ action: 'seedZcode', id: c.id, file, seed });
    } else {
      const messages = zcodeContextMessages(await this.bundle(c.id, file));
      await nativeSqlite(node, { action: 'create', target: database, ...seed, messages });
    }
  }

  async snapshotDeepseek(c: Conversation, sessionId: string, home: string): Promise<string> {
    if (this.host) {
      return this.host({ action: 'snapshotDeepseek', id: c.id, session: this.session(c, sessionId), exportedAt: new Date().toISOString() }) as Promise<string>;
    }
    const native = await readDeepSeekContext(home, c.workspace, sessionId, c.createdAt);
    return this.save(c, sessionId, native.history, native.retained);
  }

  async seedDeepseek(c: Conversation, file: string, home: string): Promise<string> {
    if (this.host) {
      return this.host({ action: 'seedDeepseek', id: c.id, file, workspace: c.workspace, createdAt: c.createdAt }) as Promise<string>;
    }
    return writeDeepSeekContext(home, c.workspace, c.harness, c.createdAt, await this.bundle(c.id, file));
  }
}
