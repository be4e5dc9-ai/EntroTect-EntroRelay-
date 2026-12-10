import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import { createGunzip, createZstdDecompress } from 'node:zlib';
import type { ApiEndpoint, ApiProtocol } from '../../shared/types';
import type { ApiCredentials } from './native-providers';
import { ModelReply, modelRequest } from './model-api-wire';

type Mode = 'api' | 'native-api';
type Route = { token: string; read: () => Promise<ApiCredentials> };
const protocols: Record<string, ApiProtocol | undefined> = { messages: 'messages', 'chat/completions': 'chat-completions', responses: 'responses', 'responses/compact': 'responses' };
const paths: Record<ApiProtocol, string> = { messages: 'messages', 'chat-completions': 'chat/completions', responses: 'responses' };

export function modelApiUrl(connection: Pick<ApiEndpoint, 'baseUrl' | 'protocol'>, compact = false) {
  let url: URL;
  try { url = new URL(connection.baseUrl); }
  catch { throw new Error('共享 API 地址必须是有效的 HTTP(S) 地址。'); }
  if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.hash) {
    throw new Error('共享 API 地址必须是有效的 HTTP(S) 地址。');
  }
  const base = url.pathname.replace(/\/+$/, '');
  const full = /\/(messages|chat\/completions|responses)$/.exec(base);
  if (full && full[1] !== paths[connection.protocol]) throw new Error('共享 API 地址与所选协议不匹配。');
  const prefix = connection.protocol === 'messages' && !base.endsWith('/v1') || !base ? `${base}/v1` : base;
  url.pathname = (full ? base : `${prefix}/${paths[connection.protocol]}`) + (compact ? '/compact' : '');
  return url;
}

async function readRequest(req: IncomingMessage) {
  const encoding = req.headers['content-encoding'];
  const stream = encoding === 'zstd' ? req.pipe(createZstdDecompress()) : encoding === 'gzip' ? req.pipe(createGunzip()) : req;
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of stream) {
    size += chunk.length;
    if (size > 64 * 1024 * 1024) throw new Error('共享 API 请求超过 64 MB。');
    chunks.push(chunk);
  }
  const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
  if (!body || typeof body !== 'object' || Array.isArray(body)) throw new Error('共享 API 请求必须是 JSON 对象。');
  return body;
}

function sendJson(response: ServerResponse, status: number, value: unknown) {
  response.writeHead(status, { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'no-store' });
  response.end(JSON.stringify(value));
}

function safeError(error: unknown, key?: string) {
  const message = error instanceof Error ? error.message : String(error);
  return (key ? message.replaceAll(key, '[API Key]') : message).slice(0, 800);
}

async function* chunks(body: ReadableStream<Uint8Array>) {
  const reader = body.getReader();
  try {
    for (;;) {
      const next = await reader.read();
      if (next.done) return;
      yield next.value;
    }
  } finally { await reader.cancel().catch(() => {}); reader.releaseLock(); }
}

async function* sse(body: ReadableStream<Uint8Array>) {
  const decoder = new TextDecoder();
  let pending = '';
  for await (const chunk of chunks(body)) {
    pending += decoder.decode(chunk, { stream: true });
    for (let cut = /\r?\n\r?\n/.exec(pending); cut; cut = /\r?\n\r?\n/.exec(pending)) {
      const rows = pending.slice(0, cut.index).split(/\r?\n/);
      pending = pending.slice(cut.index + cut[0].length);
      const data = rows.filter(row => row.startsWith('data:')).map(row => row.slice(5).trimStart()).join('\n');
      if (data === '[DONE]') { yield data; return; }
      if (data) {
        const value = JSON.parse(data);
        const event = rows.find(row => row.startsWith('event:'))?.slice(6).trim();
        yield event && !value.type ? { ...value, type: event } : value;
      }
    }
  }
}

export class ModelApiRelay {
  private readonly routes = new Map<Mode, Route>();
  private server?: Promise<{ instance: Server; origin: string }>;

  async register(mode: Mode, read: Route['read']) {
    let route = this.routes.get(mode);
    if (!route) {
      route = { token: randomBytes(24).toString('hex'), read };
      this.routes.set(mode, route);
    }
    this.server ??= this.listen().catch(error => { this.server = undefined; throw error; });
    const { origin } = await this.server;
    return { baseUrl: `${origin}/${route.token}/v1`, key: route.token };
  }

  reset() { this.routes.clear(); }

  async close() {
    this.reset();
    const server = await this.server?.catch(() => undefined);
    if (server) {
      server.instance.close();
      server.instance.closeAllConnections();
    }
    this.server = undefined;
  }

  private async listen() {
    const instance = createServer({ requestTimeout: 0 }, (req, res) => { void this.respond(req, res); });
    instance.listen(0, '127.0.0.1');
    await once(instance, 'listening');
    instance.unref();
    const address = instance.address();
    if (!address || typeof address === 'string') throw new Error('无法启动共享 API 转发。');
    return { instance, origin: `http://127.0.0.1:${address.port}` };
  }

  private async respond(req: IncomingMessage, res: ServerResponse) {
    const signal = new AbortController();
    res.on('close', () => signal.abort());
    let upstreamKey: string | undefined;
    try {
      const url = new URL(req.url || '/', 'http://127.0.0.1');
      const [, token, suffix] = /^\/([a-f\d]+)\/(?:v1\/)*(messages|chat\/completions|responses(?:\/compact)?|models)$/.exec(url.pathname) || [];
      const route = [...this.routes.values()].find(entry => entry.token === token);
      if (!route || (req.headers['x-api-key'] !== token && req.headers.authorization !== `Bearer ${token}`)) {
        sendJson(res, 401, { error: { message: '无效的共享 API 会话。' } });
        return;
      }
      const source = await route.read();
      upstreamKey = source.key;
      if (req.method === 'GET' && suffix === 'models') {
        sendJson(res, 200, { object: 'list', data: [{ id: source.model, object: 'model', owned_by: 'shared' }] });
        return;
      }
      const wire = protocols[suffix];
      if (req.method !== 'POST' || !wire) { sendJson(res, 404, { error: { message: '共享 API 路由不存在。' } }); return; }

      const input = await readRequest(req);
      const compact = suffix === 'responses/compact';
      const translate = wire !== source.protocol;
      const model = typeof input.model === 'string' && input.model.trim() ? input.model : source.model;
      const { body, tools } = modelRequest(input, wire, source.protocol, model, compact);
      const headers: Record<string, string> = { 'content-type': 'application/json', accept: body.stream ? 'text/event-stream' : 'application/json' };
      if (source.protocol === 'messages') {
        headers['x-api-key'] = source.key;
        headers['anthropic-version'] = typeof req.headers['anthropic-version'] === 'string' ? req.headers['anthropic-version'] : '2023-06-01';
        if (!translate && typeof req.headers['anthropic-beta'] === 'string') headers['anthropic-beta'] = req.headers['anthropic-beta'];
      } else headers.authorization = `Bearer ${source.key}`;
      const upstream = await fetch(modelApiUrl(source, compact && !translate), { method: 'POST', headers, body: JSON.stringify(body), redirect: 'manual', signal: signal.signal });
      if (!upstream.ok) {
        const problem = await upstream.json().catch(() => undefined) as {
          error?: { message?: string; type?: string; code?: string }; message?: string;
        } | undefined;
        const reason = problem?.error?.message || problem?.message || `共享 API 返回 HTTP ${upstream.status}。`;
        const message = safeError(reason, upstreamKey);
        const type = typeof problem?.error?.type === 'string' ? safeError(problem.error.type, upstreamKey) : 'api_error';
        const code = typeof problem?.error?.code === 'string' ? safeError(problem.error.code, upstreamKey) : undefined;
        sendJson(res, upstream.status >= 400 ? upstream.status : 502, { type: 'error', error: { message, type, code } });
        return;
      }
      const media = upstream.headers.get('content-type') || 'application/json';
      if (!upstream.body) throw new Error('上游没有返回模型内容。');
      if (!translate) {
        res.writeHead(upstream.status, { 'content-type': media, 'cache-control': 'no-store' });
        for await (const chunk of chunks(upstream.body)) if (!res.write(chunk)) await once(res, 'drain', { signal: signal.signal });
        res.end();
        return;
      }
      const streaming = !compact && input.stream === true;
      const send = streaming ? (event: string, value: unknown) => {
        if (!res.headersSent) res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' });
        res.write(`${event ? `event: ${event}\n` : ''}data: ${value === '[DONE]' ? value : JSON.stringify(value)}\n\n`);
      } : undefined;
      const reply = new ModelReply(wire, model, tools, send);
      if (media.includes('text/event-stream')) {
        let finished = false;
        for await (const event of sse(upstream.body)) {
          if (event === '[DONE]') { finished = true; break; }
          if (event.choices?.[0]?.finish_reason || ['message_stop', 'response.completed', 'response.incomplete'].includes(event.type)) finished = true;
          reply.stream(event, source.protocol);
          if (res.writableNeedDrain) await once(res, 'drain', { signal: signal.signal });
        }
        if (!finished) throw new Error('上游模型流在结束标记前断开。');
      } else reply.complete(await upstream.json(), source.protocol);
      const value = reply.finish(compact);
      if (streaming) res.end();
      else sendJson(res, 200, value);
    } catch (error) {
      if (signal.signal.aborted || res.writableEnded) return;
      const problem = { type: 'error', error: { type: 'api_error', message: safeError(error, upstreamKey) } };
      if (res.headersSent) res.end(`event: error\ndata: ${JSON.stringify(problem)}\n\n`);
      else sendJson(res, 502, problem);
    }
  }
}
