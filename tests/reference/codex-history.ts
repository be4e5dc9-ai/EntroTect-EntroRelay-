import { createHash } from 'node:crypto';
import { readFile, realpath } from 'node:fs/promises';
import path from 'node:path';
import type { AgentClient } from './agent-client';
import { codexHistoryItems, portableMessages, portableText, type PortableEntry, type PortableMessage, type PortableTool } from './portable-history';

function responseMessage(item: any, time: number): PortableMessage | undefined {
  if (item?.type !== 'message' || !['user', 'assistant'].includes(item.role) || !Array.isArray(item.content)) return;
  const text = item.content.flatMap((block: any) => ['input_text', 'output_text', 'text'].includes(block?.type) && typeof block.text === 'string' ? [block.text] : []).join('\n');
  if (!text.trim() || (item.role === 'user' && /^\s*<(environment_context|user_instructions)>[\s\S]*<\/\1>\s*$/.test(text))) return;
  return { role: item.role, text, time };
}
function readResponseItem(entries: PortableEntry[], calls: Map<string, PortableTool>, item: any, time: number) {
  const message = responseMessage(item, time);
  if (message) { entries.push(message); return; }
  if (['function_call', 'custom_tool_call'].includes(item?.type) && typeof item.call_id === 'string' && typeof item.name === 'string') {
    const tool: PortableTool = { kind: 'tool', callId: item.call_id, name: item.name, arguments: portableText(item.arguments ?? item.input), time };
    calls.set(tool.callId, tool);
    entries.push(tool);
  } else if (['function_call_output', 'custom_tool_call_output'].includes(item?.type)) {
    const tool = calls.get(item.call_id);
    if (tool && item.output != null) { tool.output = portableText(item.output); tool.endedAt = time; }
  } else if (item?.type === 'reasoning') {
    const summary = Array.isArray(item.summary) ? portableText(item.summary) : '';
    if (summary.trim()) entries.push({ kind: 'reasoning', text: summary, time });
  }
}

export async function readCodexHistory(client: AgentClient, home: string, id: string) {
  const { thread } = await client.rpc.request('thread/read', { threadId: id }, 15_000);
  if (thread?.id !== id || typeof thread.path !== 'string' || !path.isAbsolute(thread.path)) throw new Error('Codex 尚未保存此会话');
  const [root, file] = await Promise.all([realpath(home), realpath(thread.path)]);
  const relative = path.relative(root, file);
  if (!relative || relative === '..' || relative.startsWith('..' + path.sep) || path.isAbsolute(relative) || path.extname(file) !== '.jsonl') {
    throw new Error('Codex 返回了会话目录以外的路径');
  }
  const raw = await readFile(file, 'utf8');
  const history: PortableEntry[] = [];
  const archivedCalls = new Map<string, PortableTool>(), retainedCalls = new Map<string, PortableTool>();
  let retained: PortableEntry[] = [];
  for (const line of raw.split(/\r?\n/)) {
    if (!line.trim()) continue;
    const row = JSON.parse(line);
    const time = Date.parse(row.timestamp) || 0;
    if (row.type === 'response_item') {
      readResponseItem(history, archivedCalls, row.payload, time);
      readResponseItem(retained, retainedCalls, row.payload, time);
    } else if (row.type === 'compacted') {
      if (Array.isArray(row.payload?.replacement_history)) {
        retained = [];
        retainedCalls.clear();
        for (const item of row.payload.replacement_history) readResponseItem(retained, retainedCalls, item, time);
      } else if (typeof row.payload?.message === 'string' && row.payload.message.trim()) {
        retainedCalls.clear();
        retained = [{ role: 'assistant', text: `之前的会话摘要\n${row.payload.message}`, time }];
      }
    }
  }
  return { version: createHash('sha256').update(raw).digest('hex'), history, retained, archived: portableMessages(history), resume: portableMessages(retained) };
}

export async function writeCodexHistory(client: AgentClient, cwd: string, title: string, messages: readonly PortableEntry[]) {
  if (!messages.length) throw new Error('没有可导入 Codex 的上下文');
  const session = await client.open(cwd);
  await client.inject(session.id, codexHistoryItems(messages));
  await client.rpc.request('thread/name/set', { threadId: session.id, name: title }, 15_000);
  return session;
}
