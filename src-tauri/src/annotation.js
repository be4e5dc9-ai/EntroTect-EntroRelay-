(describe => {
 window.__entrotectPick?.stop();
 let hover, result, active=true;
 const overlay=document.createElement('div');
 overlay.setAttribute('aria-hidden','true');
 overlay.style.cssText='position:fixed;pointer-events:none;z-index:2147483647;border:2px solid #d35487;background:#e88faf26;box-sizing:border-box;';
 document.documentElement.append(overlay);
 const valid=e=>e instanceof Element&&!e.closest('input,textarea,select,[contenteditable]:not([contenteditable=false])');
 function point(event){
   hover=valid(event.target)?event.target:null;
   if(!hover){overlay.hidden=true;return;}
   overlay.hidden=false;
   const r=hover.getBoundingClientRect();
   Object.assign(overlay.style,{left:r.left+'px',top:r.top+'px',width:r.width+'px',height:r.height+'px'});
 }
 function selector(e){
   const parts=[];
   while(e&&parts.length<24){
     if(e.id){parts.unshift('#'+CSS.escape(e.id));break;}
     let i=1;for(let s=e.previousElementSibling;s;s=s.previousElementSibling)if(s.localName===e.localName)i++;
     parts.unshift(CSS.escape(e.localName)+':nth-of-type('+i+')');e=e.parentElement;
   }
   return parts.join(' > ').slice(0,2048);
 }
 function block(e){e.preventDefault();e.stopImmediatePropagation();}
 function pick(e){
   block(e);
   if(!e.isTrusted||!valid(e.target))return;
   const el=e.target;
   const detail=describe(el);
   if(!detail)return;
   result={...detail,path:location.href,selector:selector(el)};
   stop();
 }
 function key(e){if(e.key==='Escape'){block(e);stop();}}
 function stop(){
   active=false;overlay.remove();window.removeEventListener('pointermove',point,true);
   for(const type of ['pointerdown','pointerup','mousedown','mouseup','auxclick','contextmenu'])window.removeEventListener(type,block,true);
   window.removeEventListener('click',pick,true);window.removeEventListener('keydown',key,true);
 }
 window.addEventListener('pointermove',point,true);
 for(const type of ['pointerdown','pointerup','mousedown','mouseup','auxclick','contextmenu'])window.addEventListener(type,block,true);
 window.addEventListener('click',pick,true);window.addEventListener('keydown',key,true);
 window.__entrotectPick={stop,read:()=>({active,result})};
})