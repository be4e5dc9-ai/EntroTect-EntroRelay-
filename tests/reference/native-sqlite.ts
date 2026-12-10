import { spawn } from 'node:child_process';

// Standalone tests and non-desktop callers retain the previous implementation.
// The Tauri worker sends these operations to the Rust host.
const script = String.raw`
const {DatabaseSync}=require('node:sqlite');
const {randomUUID}=require('node:crypto');
let input='';process.stdin.setEncoding('utf8');process.stdin.on('data',s=>input+=s);
process.stdin.on('end',async()=>{try{
const p=JSON.parse(input);
if(p.action==='create'){
 const db=new DatabaseSync(p.target);try{db.exec('BEGIN IMMEDIATE');const now=Date.now(),project=('proj_'+p.workspace.toLowerCase().replace(/[:()]/g,'').replace(/[^a-z0-9.]/g,'-')).slice(0,85);
 db.prepare('insert into session(id,project_id,slug,directory,path,title,version,permission,time_created,time_updated,task_type,title_source) values(?,?,?,?,?,?,?,?,?,?,?,?)').run(p.sessionId,project,p.sessionId,p.workspace,p.workspace,p.title,'0.17.1',JSON.stringify({mode:'build'}),p.createdAt||now,now,'interactive','first_input');
 const insertEntry=db.prepare('insert into session_entry(id,session_id,type,time_created,time_updated,data) values(?,?,?,?,?,?)');
 insertEntry.run('entry_'+randomUUID(),p.sessionId,'runtime/execution_state',now,now,JSON.stringify({mode:'build',planEnabled:false}));
 if(p.modelSelection)insertEntry.run(p.sessionId+':entrotect-model',p.sessionId,'runtime/model_selection',now,now,JSON.stringify({modelSelection:p.modelSelection}));
 if(p.messages?.length){
  const insertMessage=db.prepare('insert into message(id,session_id,time_created,time_updated,data,sequence) values(?,?,?,?,?,?)');
  const insertPart=db.prepare('insert into part(id,message_id,session_id,time_created,time_updated,data,sequence) values(?,?,?,?,?,?,?)');
  const ids=p.messages.map(()=> 'msg_'+randomUUID());
  let partSequence=0;
  for(const [sequence,message] of p.messages.entries()){
   const id=ids[sequence],time=message.time||now;
   insertMessage.run(id,p.sessionId,time,time,JSON.stringify({...message.info,time:{created:time,completed:time},agent:'zcode-agent',path:{cwd:p.workspace,root:p.workspace},mode:'build',planEnabled:false}),sequence);
   for(const part of message.parts)insertPart.run('part_'+randomUUID(),id,p.sessionId,time,time,JSON.stringify(part),partSequence++);
   if(message.info.entrotectCheckpoint){
    const previous=ids[sequence-1];
    const part={type:'compaction',auto:false,trigger:'manual',phase:'standalone_turn',tail_start_id:previous,
      compactBoundary:{boundaryId:'compact_'+randomUUID(),trigger:'manual',phase:'standalone_turn',preCompactTokenCount:0,
      summarizedMessageCount:sequence,keptMessageCount:0,lastSummarizedMessageId:previous,summaryMessageIds:[id],traceId:randomUUID()}};
    insertPart.run('part_'+randomUUID(),id,p.sessionId,time,time,JSON.stringify(part),partSequence++);
   }
  }
 }
 db.exec('COMMIT');console.log(JSON.stringify({sessionId:p.sessionId}));
 }catch(e){try{db.exec('ROLLBACK');}catch{}throw e;}finally{db.close();}return;
}
if(p.action==='configureModel'){
 const db=new DatabaseSync(p.target);try{db.exec('BEGIN IMMEDIATE');const row=db.prepare('select max(time_updated) as t from session_entry where session_id=?').get(p.sessionId);const now=Math.max(Date.now(),(row.t||0)+1);
 db.prepare('insert into session_entry (id,session_id,type,time_created,time_updated,data) values (?,?,?,?,?,?) on conflict(id) do update set time_updated=excluded.time_updated,data=excluded.data').run(p.sessionId+':entrotect-model',p.sessionId,'runtime/model_selection',now,now,JSON.stringify({modelSelection:p.modelSelection}));
 db.exec('COMMIT');console.log('{}');}finally{db.close();}return;
}
if(p.action==='readContext'){
 const src=new DatabaseSync(p.source,{readOnly:true});
 try{
  src.exec('BEGIN');
  if(!src.prepare('select 1 from session where id=? and time_deleted is null').get(p.sessionId))throw Error('ZCode 原生会话不存在');
  const messages=src.prepare('select id,time_created as time,data from message where session_id=? order by sequence,id').all(p.sessionId);
  const parts=src.prepare('select message_id as messageId,data from part where session_id=? order by sequence,id').all(p.sessionId);
  console.log(JSON.stringify({messages,parts}));
 }finally{src.close();}
 return;
}
throw Error('无效的 ZCode 数据库操作');
}catch(e){process.stderr.write(e.message);process.exitCode=1;}});
`;

type Database = (request: Record<string, unknown>) => Promise<unknown>;
let desktopDatabase: Database | undefined;
export function useDesktopSqlite(database: Database) { desktopDatabase = database; }

export function nativeSqlite<T = any>(node: string, request: Record<string, unknown>): Promise<T> {
  if (desktopDatabase) {
    return desktopDatabase(request) as Promise<T>;
  }
  return new Promise((resolve, reject) => {
    const child = spawn(node, ['--no-warnings', '-e', script], { windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] });
    let stdout = '', stderr = '';
    const timer = setTimeout(() => { child.kill(); reject(new Error('原生数据库操作超时')); }, 60_000);
    child.stdout.on('data', data => stdout += data); child.stderr.on('data', data => stderr += data);
    child.once('error', error => { clearTimeout(timer); reject(error); });
    child.once('close', code => {
      clearTimeout(timer);
      if (code !== 0) return reject(new Error(stderr || '原生数据库操作失败'));
      try { resolve(JSON.parse(stdout)); } catch { reject(new Error('原生数据库结果无效')); }
    });
    child.stdin.on('error', () => {}); child.stdin.end(JSON.stringify(request));
  });
}
