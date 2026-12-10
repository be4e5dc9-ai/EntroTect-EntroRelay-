(describe, anchor, url) => {
  if (location.href !== url || !anchor) return false;
  try {
    const el = document.querySelector(anchor.selector);
    const detail = describe(el);
    if (!detail || detail.role !== anchor.role || detail.quote !== anchor.quote) return false;
    el.scrollIntoView({block:'center'});
    el.animate([{outline:'3px solid #d35487'},{outline:'3px solid transparent'}],2000);
    return true;
  } catch { return false; }
}
