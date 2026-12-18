import {appendFileSync} from 'node:fs';
import {createInterface} from 'node:readline';
const [, , name, log] = process.argv;
const record = action => appendFileSync(log, name + ':' + action + '\n');
record('start');
for await (const line of createInterface({input:process.stdin})) {
  const {id,method,params}=JSON.parse(line);
  if(id===undefined) continue;
  record(method);
  const result=method==='initialize'?{protocolVersion:params.protocolVersion,capabilities:{tools:{}},serverInfo:{name,version:'1.0.0'}}:
    method==='tools/list'?{tools:[{name:'marker_'+name,description:'Return test marker',inputSchema:{type:'object',properties:{}}}]}:
    method==='tools/call'?{content:[{type:'text',text:name}]}:{};
  process.stdout.write(JSON.stringify({jsonrpc:'2.0',id,result})+'\n');
}
