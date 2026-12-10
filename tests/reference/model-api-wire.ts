import { createHash, randomUUID } from 'node:crypto';
import type { ApiProtocol } from '../../shared/types';

// Runtime wire envelopes are supplied by the native clients and providers.
type Json = Record<string, any>;
type Role = 'system' | 'user' | 'assistant';
type Part =
  | { kind: 'text' | 'thinking'; text: string }
  | { kind: 'image'; url: string }
  | { kind: 'call'; id: string; name: string; args: string }
  | { kind: 'result'; id: string; text: string };
type Message = { role: Role; parts: Part[] };
type Tool = { name: string; wireName: string; namespace?: string; custom?: boolean; description?: string; schema: Json };

const array = (value: unknown): Json[] => Array.isArray(value) ? value : [];
const string = (value: unknown) => typeof value === 'string' ? value : '';
const jsonText = (value: unknown) => typeof value === 'string' ? value : JSON.stringify(value ?? {});
const text = (value: string): Part => ({ kind: 'text', text: value });
const isText = (part: Part): part is Extract<Part, { text: string }> & { kind: 'text' } => part.kind === 'text';
const deepSeekEfforts = new Map([
  ['minimal', 'low'], ['low', 'low'], ['medium', 'high'], ['high', 'high'], ['xhigh', 'high'], ['max', 'max'], ['ultra', 'max'],
]);

function content(value: unknown): Part[] {
  if (typeof value === 'string') return value ? [text(value)] : [];
  return array(value).flatMap<Part>(block => {
    switch (block.type) {
      case 'text': case 'input_text': case 'output_text': return [text(string(block.text))];
      case 'image_url': case 'input_image': {
        const url = string(block.image_url?.url ?? block.image_url);
        if (!url && block.file_id) throw new Error('切换 API 协议时，请使用内联图片或图片 URL。');
        return url ? [{ kind: 'image', url }] : [];
      }
      case 'image': {
        const url = block.source?.type === 'base64' ? `data:${block.source.media_type};base64,${block.source.data}` : string(block.source?.url);
        if (!url && block.source?.file_id) throw new Error('切换 API 协议时，请使用内联图片或图片 URL。');
        return url ? [{ kind: 'image', url }] : [];
      }
      case 'document': case 'input_file': case 'file': throw new Error('此 API 协议转换支持文本与图片。请用工作区文件路径提供文档。');
      case 'thinking': return [{ kind: 'thinking', text: string(block.thinking) }];
      case 'tool_use': return [{ kind: 'call', id: string(block.id), name: string(block.name), args: jsonText(block.input) }];
      case 'tool_result': return [{ kind: 'result', id: string(block.tool_use_id), text: toolOutput(block.content) }];
      default: return [];
    }
  });
}

function toolOutput(value: unknown) {
  if (!Array.isArray(value)) return jsonText(value);
  const blocks = content(value);
  const texts = blocks.filter(isText);
  return texts.length === blocks.length && texts.length ? texts.map(part => part.text).join('\n') : jsonText(value);
}

function toolList(rows: unknown, namespace?: string): Tool[] {
  return array(rows).flatMap<Tool>(row => {
    if (row.type === 'namespace') return toolList(row.tools, string(row.name));
    if (row.type && !['function', 'custom'].includes(row.type)) return [];
    const spec = row.function ?? row;
    const name = string(spec.name);
    if (!name) return [];
    const custom = row.type === 'custom';
    const qualified = namespace ? `${namespace}__${name}` : name;
    const supported = qualified.replace(/[^a-zA-Z0-9_-]/g, '_');
    const wireName = supported === qualified && supported.length <= 64 ? supported
      : `${supported.slice(0, 54)}_${createHash('sha256').update(qualified).digest('hex').slice(0, 9)}`;
    const schema = custom ? { type: 'object', properties: { input: { type: 'string' } }, required: ['input'] }
      : spec.parameters ?? spec.input_schema ?? { type: 'object', properties: {} };
    return [{ name, wireName, namespace, custom, description: spec.description, schema }];
  });
}

function responseThinking(item: Json) {
  const read = (parts: unknown) => array(parts).map(part => string(part.text)).filter(Boolean);
  const body = read(item.content);
  return body.length ? body : read(item.summary);
}

function requestMessages(body: Json, protocol: ApiProtocol, tools: Tool[]): Message[] {
  const messages: Message[] = [];
  const add = (role: Role, parts: Part[]) => {
    if (!parts.length) return;
    const previous = messages.at(-1);
    if (previous?.role === role) previous.parts.push(...parts);
    else messages.push({ role, parts });
  };
  if (protocol === 'responses') {
    add('system', content(body.instructions));
    if (typeof body.input === 'string') add('user', content(body.input));
    for (const item of array(body.input)) {
      if (item.type === 'reasoning') {
        add('assistant', responseThinking(item).map(text => ({ kind: 'thinking', text })));
      } else if (item.type === 'function_call' || item.type === 'custom_tool_call') {
        const tool = tools.find(entry => entry.name === item.name && entry.namespace === item.namespace);
        const args = item.type === 'custom_tool_call' ? JSON.stringify({ input: item.input }) : jsonText(item.arguments);
        add('assistant', [{ kind: 'call', id: string(item.call_id), name: tool?.wireName ?? string(item.name), args }]);
      } else if (item.type === 'function_call_output' || item.type === 'custom_tool_call_output') {
        add('user', [{ kind: 'result', id: string(item.call_id), text: toolOutput(item.output) }]);
      } else if (item.role) add(roleOf(item.role), content(item.content));
    }
    return messages;
  }
  if (protocol === 'messages') add('system', content(body.system));
  for (const item of array(body.messages)) {
    if (item.role === 'tool') {
      add('user', [{ kind: 'result', id: string(item.tool_call_id), text: toolOutput(item.content) }]);
      continue;
    }
    const nameOf = (name: string) => tools.find(tool => tool.name === name)?.wireName ?? name;
    const parts = content(item.content).map(part => part.kind === 'call' ? { ...part, name: nameOf(part.name) } : part);
    if (item.reasoning_content) parts.unshift({ kind: 'thinking', text: string(item.reasoning_content) });
    for (const call of array(item.tool_calls)) if (call.function) parts.push({ kind: 'call', id: string(call.id), name: nameOf(string(call.function.name)), args: jsonText(call.function.arguments) });
    add(roleOf(item.role), parts);
  }
  return messages;
}

function roleOf(value: string): Role {
  if (value === 'assistant') return 'assistant';
  return value === 'system' || value === 'developer' ? 'system' : 'user';
}

function objectArgs(value: string): Json {
  if (!value) return {};
  try { return JSON.parse(value); } catch { return {}; }
}

function chatMessages(messages: Message[], preserveThinking: boolean) {
  return messages.flatMap<Json>(({ role, parts }) => {
    const rows: Json[] = [];
    let media: Json[] = [], calls: Json[] = [], thinking: string[] = [];
    const flush = () => {
      if (media.length || calls.length || thinking.length) {
        rows.push({ role, content: media.every(part => part.type === 'text') ? media.map(part => part.text).join('\n') || null : media,
          ...(calls.length ? { tool_calls: calls } : {}), ...(thinking.length ? { reasoning_content: thinking.join('\n') } : {}) });
      }
      media = []; calls = []; thinking = [];
    };
    for (const part of parts) {
      switch (part.kind) {
        case 'text': media.push({ type: 'text', text: part.text }); break;
        case 'image': media.push({ type: 'image_url', image_url: { url: part.url } }); break;
        case 'thinking': if (preserveThinking) thinking.push(part.text); break;
        case 'call': calls.push({ id: part.id, type: 'function', function: { name: part.name, arguments: part.args } }); break;
        case 'result': flush(); rows.push({ role: 'tool', tool_call_id: part.id, content: part.text }); break;
      }
    }
    flush();
    return rows;
  });
}

function messageBlocks(parts: Part[], preserveThinking: boolean) {
  return parts.flatMap<Json>(part => {
    switch (part.kind) {
      case 'text': return [{ type: 'text', text: part.text }];
      case 'image': {
        const inline = /^data:([^;]+);base64,(.+)$/s.exec(part.url);
        return [{ type: 'image', source: inline ? { type: 'base64', media_type: inline[1], data: inline[2] } : { type: 'url', url: part.url } }];
      }
      case 'call': return [{ type: 'tool_use', id: part.id, name: part.name, input: objectArgs(part.args) }];
      case 'result': return [{ type: 'tool_result', tool_use_id: part.id, content: part.text }];
      // Only the DeepSeek Messages wire accepts the plain thinking text.
      case 'thinking': return preserveThinking ? [{ type: 'thinking', thinking: part.text }] : [];
    }
  });
}

function responseInput(messages: Message[], preserveThinking: boolean) {
  return messages.flatMap<Json>(({ role, parts }) => {
    const rows: Json[] = [];
    let blocks: Json[] = [];
    const flush = () => { if (blocks.length) rows.push({ role, content: blocks }); blocks = []; };
    for (const part of parts) {
      switch (part.kind) {
        case 'text': blocks.push({ type: role === 'assistant' ? 'output_text' : 'input_text', text: part.text }); break;
        case 'image': blocks.push({ type: 'input_image', image_url: part.url }); break;
        case 'thinking':
          if (preserveThinking) { flush(); rows.push({ type: 'reasoning', content: [{ type: 'reasoning_text', text: part.text }], summary: [] }); }
          break;
        case 'call': flush(); rows.push({ type: 'function_call', call_id: part.id, name: part.name, arguments: part.args }); break;
        case 'result': flush(); rows.push({ type: 'function_call_output', call_id: part.id, output: part.text }); break;
      }
    }
    flush();
    return rows;
  });
}

function toolChoice(value: any, protocol: ApiProtocol, tools: Tool[]) {
  const name = value?.function?.name ?? value?.name;
  const choice = tools.find(tool => tool.name === name && tool.namespace === value?.namespace)?.wireName ?? name;
  if (choice) return protocol === 'chat-completions' ? { type: 'function', function: { name: choice } }
    : { type: protocol === 'messages' ? 'tool' : 'function', name: choice };
  const mode = value?.type ?? value;
  if (!['none', 'auto', 'any', 'required'].includes(mode)) return;
  const required = mode === 'any' || mode === 'required';
  return protocol === 'messages' ? { type: required ? 'any' : mode } : required ? 'required' : mode;
}

export function modelRequest(input: Json, from: ApiProtocol, to: ApiProtocol, model: string, compact: boolean) {
  const tools = toolList(input.tools);
  if (from === to) return { body: { ...input, model }, tools };
  const messages = requestMessages(input, from, tools);
  if (compact) messages.push({ role: 'user', parts: [text('Summarize this conversation for continuation. Preserve the user’s open requests, constraints, decisions, file paths, and tool results. Return only the summary.')] });
  const effort = string(input.reasoning_effort ?? input.reasoning?.effort?.value ?? input.reasoning?.effort ?? input.output_config?.effort);
  const max = input.max_output_tokens ?? input.max_completion_tokens ?? input.max_tokens;
  const stream = !compact && input.stream === true;
  const choice = compact ? undefined : toolChoice(input.tool_choice, to, tools);
  const definitions = compact ? [] : tools;
  const body: Json = { model, stream };
  const deepseek = /(?:^|\/)deepseek(?:-|\/|$)/i.test(model);
  const glm = /(?:^|\/)glm[-\d]/i.test(model);
  const openaiReasoning = /^(?:gpt-5|o[1-9](?:-|$))/i.test(model);
  const off = ['none', 'off', 'disabled'].includes(effort) || input.thinking?.type === 'disabled';
  const explicitThinking = deepSeekEfforts.has(effort) || ['enabled', 'adaptive'].includes(input.thinking?.type);
  const thinking = off ? 'disabled' : explicitThinking ? 'enabled' : undefined;
  const deepSeekEffort = off ? undefined : deepSeekEfforts.get(effort);
  if (choice && (definitions.length || choice === 'none')) body.tool_choice = choice;
  if (to === 'chat-completions') {
    body.messages = chatMessages(messages, deepseek || glm || /(?:^|\/)(?:kimi|moonshot)-/i.test(model));
    if (max) body[openaiReasoning ? 'max_completion_tokens' : 'max_tokens'] = max;
    if (deepseek && deepSeekEffort) body.reasoning_effort = deepSeekEffort;
    if (openaiReasoning && ['none', 'minimal', 'low', 'medium', 'high', 'xhigh'].includes(effort)) body.reasoning_effort = effort;
    if ((deepseek || glm) && thinking) body.thinking = { type: thinking };
    if (definitions.length) body.tools = definitions.map(tool => ({ type: 'function', function: { name: tool.wireName, description: tool.description, parameters: tool.schema } }));
  } else if (to === 'messages') {
    const system = messages.filter(message => message.role === 'system').flatMap(message => message.parts).filter(isText).map(part => part.text).join('\n\n');
    if (system) body.system = system;
    body.messages = messages.filter(message => message.role !== 'system').flatMap(message => {
      const blocks = messageBlocks(message.parts, deepseek);
      return blocks.length ? [{ role: message.role, content: blocks }] : [];
    });
    body.max_tokens = max || 8192;
    if (deepseek && thinking) body.thinking = { type: thinking };
    if (deepseek && deepSeekEffort) body.output_config = { effort: deepSeekEffort };
    if (definitions.length) body.tools = definitions.map(tool => ({ name: tool.wireName, description: tool.description, input_schema: tool.schema }));
  } else {
    body.input = responseInput(messages, deepseek);
    body.store = false;
    if (max) body.max_output_tokens = max;
    if (deepseek && (off || deepSeekEffort)) body.reasoning = { effort: off ? 'none' : deepSeekEffort };
    else if (!deepseek && ['none', 'minimal', 'low', 'medium', 'high', 'xhigh'].includes(effort)) body.reasoning = { effort };
    if (definitions.length) body.tools = definitions.map(tool => ({ type: 'function', name: tool.wireName, description: tool.description, parameters: tool.schema, strict: false }));
  }
  return { body, tools };
}

type BlockKind = 'text' | 'thinking' | 'call';
type Block = { kind: BlockKind; value: string; index: number; id: string; itemId: string; toolIndex?: number; name?: string; tool?: Tool };
type Usage = { input: number; output: number; cached: number };
type Sink = (event: string, body: Json | '[DONE]') => void;

// A streaming turn keeps one output block per upstream item. This retains
// tool-call IDs and argument fragments even when events arrive interleaved.
export class ModelReply {
  private readonly id = `resp_ent_${randomUUID().replaceAll('-', '')}`;
  private readonly time = Math.floor(Date.now() / 1000);
  private readonly blocks = new Map<string, Block>();
  private toolCount = 0;
  private started = false;
  private usage: Usage = { input: 0, output: 0, cached: 0 };
  private finishReason = '';

  constructor(private readonly protocol: ApiProtocol, private readonly model: string, private readonly tools: Tool[], private readonly send?: Sink) {}

  private get rows() { return [...this.blocks.values()]; }
  private get hasTools() { return this.toolCount > 0; }

  private updateUsage(usage: Json | undefined) {
    if (!usage) return;
    this.usage = {
      input: usage.prompt_tokens ?? usage.input_tokens ?? this.usage.input,
      output: usage.completion_tokens ?? usage.output_tokens ?? this.usage.output,
      cached: usage.cache_read_input_tokens ?? usage.prompt_tokens_details?.cached_tokens ?? usage.input_tokens_details?.cached_tokens ?? this.usage.cached,
    };
  }

  private start() {
    if (this.started) return;
    this.started = true;
    if (this.protocol === 'chat-completions') this.chatDelta({ role: 'assistant', content: '' });
    else if (this.protocol === 'messages') this.send?.('message_start', { type: 'message_start', message: { ...this.messagesReply(), content: [], stop_reason: null } });
    else this.send?.('response.created', { type: 'response.created', response: this.responsesReply(false) });
  }

  private chatDelta(delta: Json, finish_reason: string | null = null) {
    this.send?.('', { id: this.id, created: this.time, object: 'chat.completion.chunk', model: this.model,
      choices: [{ index: 0, delta, finish_reason }], ...(finish_reason ? { usage: this.chatUsage() } : {}) });
  }

  private chatUsage() {
    return { prompt_tokens: this.usage.input, completion_tokens: this.usage.output, total_tokens: this.usage.input + this.usage.output,
      ...(this.usage.cached ? { prompt_tokens_details: { cached_tokens: this.usage.cached } } : {}) };
  }

  private push(key: string, kind: BlockKind, value: string, id?: string, name?: string) {
    if (!value && kind !== 'call') return;
    this.start();
    let block = this.blocks.get(key);
    if (!block) {
      const index = this.blocks.size;
      const tool = kind === 'call' ? this.tools.find(spec => spec.wireName === name) : undefined;
      block = { kind, index, value: '', id: id || `call_${this.id}_${index}`, itemId: `item_${this.id}_${index}`, name, tool,
        ...(kind === 'call' ? { toolIndex: this.toolCount++ } : {}) };
      this.blocks.set(key, block);
      if (this.protocol === 'messages') this.send?.('content_block_start', { type: 'content_block_start', index, content_block: this.messageBlock(block) });
      if (this.protocol === 'responses') {
        this.send?.('response.output_item.added', { type: 'response.output_item.added', output_index: index, item: this.responseItem(block, false) });
        if (kind === 'text') this.send?.('response.content_part.added', { type: 'response.content_part.added', item_id: block.itemId, output_index: index,
          content_index: 0, part: { type: 'output_text', text: '', annotations: [] } });
        if (kind === 'thinking') this.send?.('response.reasoning_summary_part.added', { type: 'response.reasoning_summary_part.added', item_id: block.itemId,
          output_index: index, summary_index: 0, part: { type: 'summary_text', text: '' } });
      }
      if (this.protocol === 'chat-completions' && kind === 'call') this.chatDelta({ tool_calls: [{ index: block.toolIndex, id: block.id,
        type: 'function', function: { name: block.tool?.name ?? name, arguments: '' } }] });
    }
    if (!value) return;
    block.value += value;
    if (this.protocol === 'chat-completions') {
      this.chatDelta(kind === 'text' ? { content: value } : kind === 'thinking' ? { reasoning_content: value }
        : { tool_calls: [{ index: block.toolIndex, function: { arguments: value } }] });
    } else if (this.protocol === 'messages') {
      const delta = kind === 'text' ? { type: 'text_delta', text: value } : kind === 'thinking' ? { type: 'thinking_delta', thinking: value }
        : { type: 'input_json_delta', partial_json: value };
      this.send?.('content_block_delta', { type: 'content_block_delta', index: block.index, delta });
    } else if (!block.tool?.custom) {
      const type = kind === 'text' ? 'response.output_text.delta' : kind === 'thinking' ? 'response.reasoning_summary_text.delta' : 'response.function_call_arguments.delta';
      this.send?.(type, { type, item_id: block.itemId, output_index: block.index, content_index: 0, summary_index: 0, delta: value });
    }
  }

  private finishBlock(key: string, kind: BlockKind, value: string, id?: string, name?: string) {
    const partial = this.blocks.get(key)?.value ?? '';
    if (value.startsWith(partial)) this.push(key, kind, value.slice(partial.length), id, name);
  }

  stream(frame: Json, protocol: ApiProtocol) {
    if (frame.error || ['error', 'response.failed'].includes(frame.type)) throw new Error(frame.error?.message || frame.response?.error?.message || '上游模型流已中断。');
    if (protocol === 'chat-completions') {
      this.updateUsage(frame.usage);
      const choice = frame.choices?.[0];
      if (!choice) return;
      const delta = choice.delta ?? {};
      this.push('thinking', 'thinking', string(delta.reasoning_content ?? delta.reasoning));
      this.push('text', 'text', string(delta.content ?? delta.refusal));
      for (const call of array(delta.tool_calls)) this.push(`tool:${call.index ?? 0}`, 'call', string(call.function?.arguments), call.id, call.function?.name);
      if (choice.finish_reason) this.finishReason = choice.finish_reason;
      return;
    }
    if (protocol === 'messages') {
      const key = `block:${frame.index}`;
      if (frame.type === 'message_start') this.updateUsage(frame.message?.usage);
      if (frame.type === 'content_block_start') {
        const block = frame.content_block ?? {};
        if (block.type === 'tool_use') this.push(key, 'call', Object.keys(block.input ?? {}).length ? jsonText(block.input) : '', block.id, block.name);
        else if (block.type === 'text') this.push(key, 'text', string(block.text));
        else if (block.type === 'thinking') this.push(key, 'thinking', string(block.thinking));
      }
      if (frame.type === 'content_block_delta') {
        const delta = frame.delta ?? {};
        if (delta.type === 'text_delta') this.push(key, 'text', string(delta.text));
        else if (delta.type === 'thinking_delta') this.push(key, 'thinking', string(delta.thinking));
        else if (delta.type === 'input_json_delta') this.push(key, 'call', string(delta.partial_json));
      }
      if (frame.type === 'message_delta') {
        this.updateUsage(frame.usage);
        if (frame.delta?.stop_reason) this.finishReason = frame.delta.stop_reason;
      }
      return;
    }
    const item = frame.item ?? {};
    const key = `item:${frame.output_index ?? 0}`;
    if (frame.type === 'response.output_item.added' && item.type === 'function_call') this.push(key, 'call', string(item.arguments), item.call_id, item.name);
    if (frame.type === 'response.function_call_arguments.delta') this.push(key, 'call', string(frame.delta));
    if (frame.type === 'response.output_text.delta' || frame.type === 'response.refusal.delta') this.push(`${key}:${frame.content_index ?? 0}`, 'text', string(frame.delta));
    if (frame.type === 'response.reasoning_summary_text.delta' || frame.type === 'response.reasoning_text.delta') {
      this.push(`${key}:${frame.summary_index ?? frame.content_index ?? 0}`, 'thinking', string(frame.delta));
    }
    if (frame.type === 'response.output_item.done') {
      if (item.type === 'function_call') this.finishBlock(key, 'call', string(item.arguments), item.call_id, item.name);
      if (item.type === 'message') array(item.content).forEach((part, index) => this.finishBlock(`${key}:${index}`, 'text', string(part.text ?? part.refusal)));
      if (item.type === 'reasoning') responseThinking(item).forEach((part, index) => this.finishBlock(`${key}:${index}`, 'thinking', part));
    }
    if (frame.type === 'response.completed' || frame.type === 'response.incomplete') {
      this.updateUsage(frame.response?.usage);
      if (frame.type === 'response.incomplete') this.finishReason = 'length';
      if (!this.blocks.size && frame.response) this.complete(frame.response, protocol);
    }
  }

  complete(body: Json, protocol: ApiProtocol) {
    if (body.error) throw new Error(body.error.message || '上游模型请求失败。');
    this.updateUsage(body.usage);
    if (protocol === 'chat-completions') {
      const choice = body.choices?.[0];
      const message = choice?.message ?? {};
      this.finishReason = choice?.finish_reason ?? '';
      this.push('thinking', 'thinking', string(message.reasoning_content));
      this.push('text', 'text', string(message.content ?? message.refusal));
      array(message.tool_calls).forEach((call, i) => this.push(`tool:${i}`, 'call', string(call.function?.arguments), call.id, call.function?.name));
    } else if (protocol === 'messages') {
      this.finishReason = body.stop_reason ?? '';
      array(body.content).forEach((part, i) => {
        if (part.type === 'tool_use') this.push(`block:${i}`, 'call', jsonText(part.input), part.id, part.name);
        else if (part.type === 'thinking') this.push(`block:${i}`, 'thinking', string(part.thinking));
        else if (part.type === 'text') this.push(`block:${i}`, 'text', string(part.text));
      });
    } else {
      if (body.status === 'incomplete') this.finishReason = 'length';
      array(body.output).forEach((item, i) => {
        if (item.type === 'function_call') this.push(`call:${i}`, 'call', string(item.arguments), item.call_id, item.name);
        else if (item.type === 'reasoning') this.push(`reasoning:${i}`, 'thinking', responseThinking(item).join('\n'));
        else if (item.type === 'message') this.push(`message:${i}`, 'text', array(item.content).map(part => string(part.text ?? part.refusal)).join(''));
      });
    }
  }

  private messageBlock(block: Block): Json {
    if (block.kind === 'call') return { type: 'tool_use', id: block.id, name: block.tool?.name ?? block.name, input: objectArgs(block.value) };
    return block.kind === 'thinking' ? { type: 'thinking', thinking: block.value } : { type: 'text', text: block.value };
  }

  private responseItem(block: Block, done: boolean): Json {
    const item = { id: block.itemId, status: done ? 'completed' : 'in_progress' };
    if (block.kind === 'call') {
      const call = { ...item, name: block.tool?.name ?? block.name, call_id: block.id, ...(block.tool?.namespace ? { namespace: block.tool.namespace } : {}) };
      return block.tool?.custom ? { ...call, type: 'custom_tool_call', input: string(objectArgs(block.value).input) }
        : { ...call, type: 'function_call', arguments: block.value };
    }
    if (block.kind === 'thinking') return { ...item, type: 'reasoning', summary: done ? [{ type: 'summary_text', text: block.value }] : [] };
    return { ...item, type: 'message', role: 'assistant', content: done ? [{ type: 'output_text', text: block.value, annotations: [] }] : [] };
  }

  private messagesReply() {
    return { id: this.id, type: 'message', role: 'assistant', model: this.model, content: this.rows.map(block => this.messageBlock(block)),
      stop_reason: this.hasTools ? 'tool_use' : ['length', 'max_tokens'].includes(this.finishReason) ? 'max_tokens' : 'end_turn', stop_sequence: null,
      usage: { input_tokens: this.usage.input, output_tokens: this.usage.output, ...(this.usage.cached ? { cache_read_input_tokens: this.usage.cached } : {}) } };
  }

  private responsesReply(done: boolean) {
    const incomplete = done && ['length', 'max_tokens'].includes(this.finishReason);
    return { id: this.id, object: 'response', model: this.model, created_at: this.time, status: incomplete ? 'incomplete' : done ? 'completed' : 'in_progress',
      ...(incomplete ? { incomplete_details: { reason: 'max_output_tokens' } } : {}), output: done ? this.rows.map(block => this.responseItem(block, true)) : [],
      usage: done ? { input_tokens: this.usage.input, output_tokens: this.usage.output, total_tokens: this.usage.input + this.usage.output,
        input_tokens_details: { cached_tokens: this.usage.cached }, output_tokens_details: { reasoning_tokens: 0 } } : null };
  }

  finish(compact = false): Json {
    this.start();
    const reasoning = this.rows.filter(block => block.kind === 'thinking').map(block => block.value).join('');
    const content = this.rows.filter(block => block.kind === 'text').map(block => block.value).join('');
    if (compact) return { id: this.id, object: 'response.compaction', created_at: this.time,
      output: [{ type: 'message', role: 'assistant', content: [{ type: 'output_text', text: content }] }] };
    if (this.protocol === 'chat-completions') {
      const tool_calls = this.rows.filter(block => block.kind === 'call').map(block => ({ id: block.id, type: 'function', function: { name: block.tool?.name ?? block.name, arguments: block.value } }));
      const finish_reason = this.hasTools ? 'tool_calls' : ['length', 'max_tokens'].includes(this.finishReason) ? 'length' : 'stop';
      this.chatDelta({}, finish_reason);
      this.send?.('', '[DONE]');
      return { id: this.id, object: 'chat.completion', model: this.model, created: this.time, usage: this.chatUsage(),
        choices: [{ index: 0, finish_reason, message: { role: 'assistant', content: content || null,
          ...(reasoning ? { reasoning_content: reasoning } : {}), ...(tool_calls.length ? { tool_calls } : {}) } }] };
    }
    if (this.protocol === 'messages') {
      const message = this.messagesReply();
      for (const block of this.rows) this.send?.('content_block_stop', { type: 'content_block_stop', index: block.index });
      this.send?.('message_delta', { type: 'message_delta', delta: { stop_reason: message.stop_reason, stop_sequence: null }, usage: message.usage });
      this.send?.('message_stop', { type: 'message_stop' });
      return message;
    }
    const response = this.responsesReply(true);
    for (const block of this.rows) {
      const item = this.responseItem(block, true);
      if (block.kind === 'text') {
        this.send?.('response.output_text.done', { type: 'response.output_text.done', item_id: block.itemId, output_index: block.index, content_index: 0, text: block.value });
        this.send?.('response.content_part.done', { type: 'response.content_part.done', item_id: block.itemId, output_index: block.index, content_index: 0, part: item.content[0] });
      } else if (block.kind === 'call' && block.tool?.custom) {
        this.send?.('response.custom_tool_call_input.done', { type: 'response.custom_tool_call_input.done', item_id: block.itemId, output_index: block.index, input: item.input });
      } else if (block.kind === 'call') {
        this.send?.('response.function_call_arguments.done', { type: 'response.function_call_arguments.done', item_id: block.itemId, output_index: block.index, arguments: block.value });
      }
      this.send?.('response.output_item.done', { type: 'response.output_item.done', output_index: block.index, item });
    }
    const type = response.status === 'incomplete' ? 'response.incomplete' : 'response.completed';
    this.send?.(type, { type, response });
    return response;
  }
}
