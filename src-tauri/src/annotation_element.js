(element => {
  if (!(element instanceof Element) || element.closest('input,textarea,select,[contenteditable]:not([contenteditable=false]),[hidden],[aria-hidden=true]')) return null;
  const role = (element.getAttribute('role') || element.localName).slice(0, 80);
  const label = element.getAttribute('aria-label');
  if (label) return {role, quote:label.trim().slice(0,256)};
  const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
  let quote = '', visited = 0, node;
  while ((node = walker.nextNode()) && quote.length < 256 && ++visited <= 250) {
    const parent = node.parentElement;
    if (parent && !parent.closest('input,textarea,select,[contenteditable]:not([contenteditable=false]),script,style,[hidden],[aria-hidden=true]')
      && parent.checkVisibility({visibilityProperty:true, opacityProperty:true}))
      quote += node.textContent.slice(0,256 - quote.length);
  }
  return {role, quote:quote.trim()};
})
