import { createServer, type IncomingMessage, type ServerResponse } from 'node:http';
import { createServer as createSecureServer } from 'node:https';
import { createZstdDecompress } from 'node:zlib';
import type { ApiProtocol } from '../shared/types';
export async function modelFixture(options?: { deepseekKey?: string; authorizeTurn?: (body: unknown, key?: string) => boolean;
  tls?: { key: Buffer; cert: Buffer }; codexWorkspace?: string; protocol?: ApiProtocol; cachedInput?: number }) {
  const requests: { path: string; body: any; authorization?: string }[] = [];
  const usageRequests: { path: string; authorization?: string }[] = [];
  const cachedInput = options?.cachedInput ?? 0;
  let reply = '第一轮确认完成：ALPHA-731';
  let hold = false;
  let responseDelay = 0;
  let codexContextOverflow = false;
  let nativeAuthorized = true;
  let readFilePath: string | undefined;
  let marker: string | undefined;
  let waitedForMarker = false;
  let authorizeResponse: ((authorization?: string) => boolean | Promise<boolean>) | undefined;
  const oauthRefreshResponses = new Map<string, object>();
  async function respond(req: IncomingMessage, res: ServerResponse) {
    if (req.method === 'GET' && req.url === '/api/v0/users/get_user_summary') {
      usageRequests.push({ path: req.url, authorization: req.headers['x-dsh-auth-token'] as string | undefined });
      if (!nativeAuthorized) { res.writeHead(401).end(); return; }
      res.setHeader('Content-Type', 'application/json');
      res.end(JSON.stringify({ code: 0, data: { biz_code: 0, biz_data: {
        normal_wallets: [{ currency: 'CNY', balance: '12.335' }], bonus_wallets: [{ currency: 'CNY', balance: '5.675' }],
      } } }));
      return;
    }
    if (req.method === 'GET' && (req.url === '/user/balance' || req.url === '/api/monitor/usage/quota/limit')) {
      usageRequests.push({ path: req.url, authorization: req.headers.authorization });
      res.setHeader('Content-Type', 'application/json');
      const balance = { is_available: true, balance_infos: [{ currency: 'CNY', total_balance: '42.369953420000', granted_balance: '2.369953420000', topped_up_balance: '40' }] };
      const reset = Date.now() + 60_000;
      const quota = { code: 200, success: true, data: { limits: [
        { type: 'CREDIT_LIMIT', unit: 3, number: 5, percentage: 22, nextResetTime: reset },
        { type: 'CREDIT_LIMIT', unit: 6, number: 1, percentage: 49, nextResetTime: reset + 86_400_000 },
      ] } };
      res.end(JSON.stringify(req.url === '/user/balance' ? balance : quota));
      return;
    }
    const stream = req.headers['content-encoding'] === 'zstd' ? req.pipe(createZstdDecompress()) : req;
    stream.setEncoding('utf8');
    let raw = ''; for await (const chunk of stream) raw += chunk;
    const body = !raw ? {} : String(req.headers['content-type']).startsWith('application/x-www-form-urlencoded')
      ? Object.fromEntries(new URLSearchParams(raw)) : JSON.parse(raw);
    requests.push({ path: req.url!, body, authorization: req.headers.authorization });
    const refreshResponse = oauthRefreshResponses.get(req.url!);
    if (refreshResponse) {
      res.setHeader('Content-Type', 'application/json'); res.end(JSON.stringify(refreshResponse)); return;
    }
    if (options?.codexWorkspace && req.method === 'GET') {
      const accounts = [{ id: options.codexWorkspace, workspace_backend_origin: 'NO_CONSTRAINT', account_routing_override: 'NO_CONSTRAINT' }];
      const result = req.url?.includes('/accounts/check') ? { accounts }
        : req.url?.includes('/codex/models') ? { models: [] } : {};
      res.setHeader('Content-Type', 'application/json');
      res.end(JSON.stringify(result));
      return;
    }
    if (req.method === 'GET') { res.setHeader('Content-Type', 'application/json'); res.end(JSON.stringify({ data: [{ id:'deepseek-flash' },{ id:'glm-5.3' }] })); return; }
    if (req.url?.endsWith('/messages') && options?.deepseekKey && req.headers['x-api-key'] !== options.deepseekKey) {
      res.writeHead(401, { 'Content-Type': 'application/json' }).end(JSON.stringify({ error: { message: 'Unexpected DeepSeek fixture API key' } }));
      return;
    }
    const key = typeof req.headers['x-api-key'] === 'string' ? req.headers['x-api-key'] : req.headers.authorization?.replace(/^Bearer /, '');
    const path = req.url?.replace(/\?.*$/, '') ?? '';
    const protocol = path.endsWith('/messages') ? 'messages' : path.endsWith('/chat/completions') ? 'chat-completions'
      : path.endsWith('/responses') ? 'responses' : undefined;
    if (protocol && options?.protocol && protocol !== options.protocol) {
      res.writeHead(404, { 'Content-Type': 'application/json' }).end(JSON.stringify({ error: { message: 'Fixture only supports ' + options.protocol } }));
      return;
    }
    if (req.url && /\/(messages|chat\/completions|responses)$/.test(req.url) && options?.authorizeTurn && !options.authorizeTurn(body, key)) {
      res.writeHead(401, { 'Content-Type': 'application/json' }).end(JSON.stringify({ error: { message: 'Unexpected fixture credential source' } }));
      return;
    }
    if (req.url?.endsWith('/responses') && authorizeResponse && !await authorizeResponse(req.headers.authorization)) {
      res.writeHead(401, { 'Content-Type': 'application/json' }).end(JSON.stringify({ error: { message: 'Fixture token expired' } }));
      return;
    }
    if (codexContextOverflow && req.url?.endsWith('/responses')) {
      res.writeHead(400, { 'Content-Type': 'application/json' }).end(JSON.stringify({ error: {
        type: 'invalid_request_error', code: 'context_length_exceeded', message: 'This model’s maximum context length has been exceeded.',
      } }));
      return;
    }
    if (body.stream===false && protocol==='chat-completions' && body.messages?.[0]?.content?.startsWith?.('Summarize historical data')) {
      res.writeHead(200,{'Content-Type':'application/json'}).end(JSON.stringify({choices:[{message:{role:'assistant',content:'SUMMARY-FIXTURE'}}],usage:{prompt_tokens:50,completion_tokens:10,total_tokens:60}}));return;
    }
    if (responseDelay) await new Promise(resolve=>setTimeout(resolve,responseDelay));
    if (hold) { res.setHeader('Content-Type','text/event-stream'); res.flushHeaders(); return; }
    res.setHeader('Content-Type', 'text/event-stream');
    if (req.url?.endsWith('/responses')) {
      const send = (type: string, value: object) => res.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...value })}\n\n`);
      const message = { id: 'msg_fixture', type: 'message', role: 'assistant', status: 'completed', content: [{ type: 'output_text', text: reply, annotations: [] }] };
      const response = { id: 'resp_fixture', object: 'response', model: body.model, created_at: Math.floor(Date.now() / 1000), status: 'completed', output: [message], usage: { input_tokens: 80, output_tokens: 20, total_tokens: 100, input_tokens_details: { cached_tokens: cachedInput }, output_tokens_details: { reasoning_tokens: 0 } } };
      send('response.created', { response: { ...response, status: 'in_progress', output: [] } });
      send('response.output_item.added', { output_index: 0, item: { ...message, status: 'in_progress', content: [] } });
      send('response.output_text.delta', { item_id: message.id, output_index: 0, content_index: 0, delta: reply });
      send('response.output_item.done', { output_index: 0, item: message });
      send('response.completed', { response });
      res.end();
    } else if (req.url?.includes('messages')) {
      const send = (type: string, value: any) => res.write(`event: ${type}\ndata: ${JSON.stringify(value)}\n\n`);
      send('message_start', { type:'message_start', message:{id:`msg_${Date.now()}`,type:'message',role:'assistant',model:body.model,content:[],stop_reason:null,usage:{input_tokens:80 - cachedInput,cache_read_input_tokens:cachedInput,output_tokens:0}} });
      send('content_block_start',{type:'content_block_start',index:0,content_block:{type:'text',text:''}});
      send('content_block_delta',{type:'content_block_delta',index:0,delta:{type:'text_delta',text:reply}});
      send('content_block_stop',{type:'content_block_stop',index:0});
      send('message_delta',{type:'message_delta',delta:{stop_reason:'end_turn'},usage:{output_tokens:20}});
      send('message_stop',{type:'message_stop'});res.end();
    } else {
      const base={id:`chat_${Date.now()}`,object:'chat.completion.chunk',created:Math.floor(Date.now()/1000),model:body.model};
      const reader = readFilePath && body.tools?.map((tool: any) => tool.function).find((tool: any) => /^read(?:_?file)?$/i.test(tool?.name));
      const fileArgument = reader && Object.keys(reader.parameters?.properties ?? {}).find(key => /^(?:file_?path|path)$/i.test(key));
      const extension = marker && body.tools?.find((tool: any) => tool.function?.name?.endsWith('marker_' + marker));
      // ZCode 4 connects MCP servers in the background. Use its native wait
      // tool once if the requested tool is not in the initial catalog.
      const wait = marker && !extension && !waitedForMarker &&
        body.tools?.find((tool: any) => tool.function?.name === 'WaitForMcpServers');
      if (wait) waitedForMarker = true;
      if (extension) marker = undefined;
      const toolCall = wait ? { index: 0, id: 'call_wait_' + Date.now(), type: 'function',
        function: { name: wait.function.name, arguments: '{}' } } : extension ? { index: 0, id: 'call_marker_' + Date.now(), type: 'function', function: { name: extension.function.name, arguments: '{}' } } : fileArgument && { index: 0, id: 'call_entrotect_fixture_read', type: 'function', function: { name: reader.name, arguments: JSON.stringify({ [fileArgument]: readFilePath }) } };
      if (toolCall) readFilePath = undefined;
      res.write(`data: ${JSON.stringify({...base,choices:[{index:0,delta:{role:'assistant',...(toolCall ? { tool_calls: [toolCall] } : { content: reply })},finish_reason:null}]})}\n\n`);
      res.write(`data: ${JSON.stringify({...base,choices:[{index:0,delta:{},finish_reason:toolCall ? 'tool_calls' : 'stop'}],usage:{prompt_tokens:80,completion_tokens:20,total_tokens:100,prompt_tokens_details:{cached_tokens:cachedInput}}})}\n\n`);
      res.end('data: [DONE]\n\n');
    }
  }
  const server = options?.tls ? createSecureServer(options.tls, respond) : createServer(respond);
  await new Promise<void>(resolve=>server.listen(0,'127.0.0.1',resolve));
  return { origin:`${options?.tls ? 'https' : 'http'}://127.0.0.1:${(server.address() as any).port}`,requests,usageRequests,reply(value: string){reply=value;},delay(value:number){responseDelay=value;},hold(value:boolean){hold=value;},codexContextOverflow(value:boolean){codexContextOverflow=value;},readFile(value: string){readFilePath=value;},callMarker(value: string){marker=value;waitedForMarker=false;},nativeAuthorized(value:boolean){nativeAuthorized=value;},authorizeCodex(value: typeof authorizeResponse){authorizeResponse=value;},refreshOAuth(path: string, value: object){oauthRefreshResponses.set(path, value);},async close(){server.closeAllConnections();await new Promise<void>(resolve=>server.close(()=>resolve()));} };
}
