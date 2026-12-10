import {randomUUID} from 'node:crypto';
import type {LaunchConfig} from '../../shared/types';
import {RpcChannel, RpcProcess} from './rpc';

type Host = (method:string, value:unknown)=>Promise<unknown>;
type RuntimeEvent = {token:string; kind:'line'|'diagnostic'|'exit'|'error'|'controlError'; text:string};
let host:Host|undefined;
const connections=new Map<string,DesktopRpc>();
export function useDesktopRuntime(call:Host){host=call;}
export function runtimeEvent(event:RuntimeEvent){connections.get(event.token)?.receive(event);}

class DesktopRpc extends RpcChannel {
  readonly child:{pid?:number}={};
  readonly token=randomUUID();
  private writes:Promise<void>=Promise.resolve();
  private startupEvents?:RuntimeEvent[]=[];

  constructor(private readonly call:Host,jsonrpc:boolean,private readonly deepseekControl:boolean){super(jsonrpc);}
  async start(config:Pick<LaunchConfig,'executable'|'args'>,cwd:string,env:NodeJS.ProcessEnv){
    connections.set(this.token,this);
    try{
      const pid=await this.call('runtime:start',{executable:config.executable,args:config.args,cwd,env,token:this.token,deepseekControl:this.deepseekControl});
      if(typeof pid!=='number')throw Error('桌面宿主未返回执行器进程 ID');
      this.child.pid=pid;
      // A one-shot CLI can finish before the host acknowledges spawn. Let its
      // caller attach the stream and completion handlers before replaying it.
      setImmediate(()=>{
        const events=this.startupEvents!;
        this.startupEvents=undefined;
        for(const event of events)this.receive(event);
      });
      return this;
    }catch(error){connections.delete(this.token);throw error;}
  }
  receive(event:RuntimeEvent){
    if(this.startupEvents){this.startupEvents.push(event);return;}
    switch(event.kind){
      case 'line':this.receiveLine(event.text);break;
      case 'diagnostic':this.diagnostic(event.text);break;
      case 'controlError':if(!this.closing)this.fail(new Error(event.text));break;
      case 'error':this.fail(new Error(event.text));break;
      case 'exit':
        connections.delete(this.token);
        this.fail(new Error(event.text+'\n'+this.stderr.join('').slice(-1800)),true);
        break;
    }
  }
  private enqueue(method:'runtime:write'|'runtime:control',value:unknown){
    if(this.exited||this.failed||this.closing)throw Error('执行器连接已关闭');
    // Queue writes because an initialization notification must reach the server before a turn.
    this.writes=this.writes.then(async()=>{
      if(!this.failed&&!this.exited)await this.call(method,{token:this.token,frame:value});
    }).catch(error=>{this.fail(error instanceof Error?error:new Error(String(error)));});
  }
  write(value:unknown){this.enqueue('runtime:write',value);}
  override dshRequest(action:Parameters<RpcChannel['dshRequest']>[0],timeout:number,sessionId?:string,line?:string){
    if(!this.deepseekControl)return super.dshRequest(action,timeout,sessionId,line);
    return this.requestWith(action,timeout,id=>this.enqueue('runtime:control',{channel:'entrotect.commands',id,action,sessionId,line}));
  }
  protected async closeOnce(){
    if(this.exited)return;
    if(this.deepseekControl&&!this.failed){
      this.enqueue('runtime:control',{channel:'entrotect.commands',action:'cancel'});
      await this.request('shutdown',undefined,2500).catch(()=>{});
    }
    let timer:NodeJS.Timeout|undefined;
    try {
      await Promise.race([this.writes,new Promise<void>(resolve=>{timer=setTimeout(resolve,1000);})]);
    } finally { clearTimeout(timer); }
    await this.call('runtime:close',{token:this.token});
  }
}

export async function connectRuntime(config:Pick<LaunchConfig,'executable'|'args'>,cwd:string,env:NodeJS.ProcessEnv,jsonrpc:boolean,deepseekControl=false){
  if(host)return new DesktopRpc(host,jsonrpc,deepseekControl).start(config,cwd,env);
  return new RpcProcess(config,cwd,env,jsonrpc,deepseekControl);
}
