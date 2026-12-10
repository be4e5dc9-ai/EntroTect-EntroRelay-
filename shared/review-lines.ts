import type {Anchor} from './workbench';
export type ReviewLine={text:string;style:string;old?:number;next?:number;hunk:number};
export function diffLines(text:string):ReviewLine[]{
 let old=0,next=0,oldLeft=0,newLeft=0,hunk=0;
 return text.replace(/\n$/,'').split('\n').map(text=>{
  const row:ReviewLine={text,style:'diff-meta',hunk};
  const header=/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(text);
  if(header){
    old=Number(header[1]);oldLeft=Number(header[2]??1);next=Number(header[3]);newLeft=Number(header[4]??1);
    row.style='diff-hunk';row.hunk=++hunk;
  }else if(oldLeft&&text.startsWith('-')){row.old=old++;oldLeft--;row.style='diff-remove';}
  else if(newLeft&&text.startsWith('+')){row.next=next++;newLeft--;row.style='diff-add';}
  else if(oldLeft&&newLeft&&text.startsWith(' ')){row.old=old++;row.next=next++;oldLeft--;newLeft--;row.style='';}
  return row;
 });
}
export function anchorPosition(lines:string[],a:Anchor,sameVersion=false){
 const parts=a.quote.split('\n');
 if(sameVersion&&a.line)return a.line;
 let match=0;
 for(let i=0;i<lines.length;i++)if(lines[i]===parts[0]&&parts.every((part,j)=>lines[i+j]===part)){
   if(match)return;match=i+1;
 }
 return match||undefined;
}
export function diffAnchorPosition(rows:ReviewLine[], anchor:Anchor, version?:string){
 if(anchor.version && anchor.version===version){
   const index=rows.findIndex(row=>(anchor.side==='old'?row.old:row.next)===anchor.line && row.text===anchor.quote.split('\n',1)[0]);
   if(index>=0)return index+1;
 }
 return anchorPosition(rows.map(row=>row.text),anchor);
}
