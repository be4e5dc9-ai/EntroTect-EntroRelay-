export type Anchor = {
  kind: 'file' | 'diff' | 'web'; path: string; quote: string;
  line?: number; end?: number; side?: 'old' | 'new'; stage?: 'staged' | 'unstaged';
  stale?:boolean; oldPath?: string; selector?: string; role?: string; version?: string;
};
export type Annotation = Anchor & { id: string; comment: string };
export type Draft = { text: string; notes: Annotation[]; submission: string };
export type Workbench = {
  pins: string[]; archived: string[]; drafts: Record<string,Draft>;
  favoriteModels?: string[];
  reviewed: Record<string,string>; view: 'projects' | 'recent';
};
export const emptyWorkbench: Workbench = { pins: [], archived: [], drafts: {}, reviewed: {}, view:'projects' };
export function anchorLabel(a: Anchor) {
  const lines = a.line ? '#L'+a.line+(a.end && a.end!==a.line ? '-L'+a.end : '') : '';
  return (a.side==='old' ? a.oldPath || a.path : a.path)+lines;
}
export function draftMessage(draft: Draft) {
  return [draft.text,...draft.notes.map((a,i)=>[
    '['+(i+1)+'] '+anchorLabel(a), [a.stage,a.side,a.role,a.selector,a.stale?'original location changed':undefined].filter(Boolean).join(' · '),
    a.quote, a.comment
  ].filter(Boolean).join('\n'))].filter(Boolean).join('\n\n');
}
