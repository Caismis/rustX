// Conversation metrics scale together with the reading preference on body.
const result = 'min-w-0 my-1 ml-1';

export const blockCss = {
  injection: 'box-border mt-1 mb-0 ml-(--message-inset) mr-0 max-h-[141px] overflow-auto overscroll-contain rounded-[12px] bg-context-surface pt-[10px] pr-4 pb-3 pl-3 text-muted-foreground wrap-anywhere',
  bubble: '[font-size:var(--dsh-content-font-size,14px)] leading-[max(1.5em,calc(22px+var(--dsh-content-font-delta)))]',
  prose: '[font-size:var(--dsh-content-font-size,14px)] leading-(--message-row-height)',
  rowText: '[font-size:var(--dsh-content-font-size-secondary)] leading-(--message-row-height)',
  detail: '[font-size:var(--dsh-content-font-size-secondary)] leading-[calc(20px+var(--dsh-content-font-delta-secondary))]',
  caption: '[font-size:var(--dsh-content-font-size-secondary)] leading-[calc(18px+var(--dsh-content-font-delta-secondary))]',
  triggerTitle: '[font-size:var(--dsh-content-font-size,14px)] [line-height:normal]',
  running: /* i18n-raw: running label CSS classes */ '[font-size:max(12px,calc(var(--dsh-content-font-size,14px)-2px))] leading-[calc(22px+var(--dsh-content-font-delta))]',
  turnActionHeight: 'h-[calc(28px+var(--dsh-content-font-delta,0px))] max-[480px]:h-[36px]',
  turnMetadata: '[font-size:max(12px,calc(var(--dsh-content-font-size-secondary,13px)-1px))] leading-[calc(24px+var(--dsh-content-font-delta,0px))]',
  code: '[font:var(--type-markdown-code-block-small)]',
  row: 'flex items-center min-w-0 h-(--message-row-height) text-process-foreground',
  leading: 'relative flex-none inline-flex items-center justify-center size-(--message-icon-slot) mr-[6px] [&_svg:not([data-state])]:size-(--message-glyph)',
  separator: 'flex-none size-[2px] mx-2 rounded-full bg-current',
  inset: 'min-w-0 py-1 pl-(--message-inset)',
  result,
  output: 'max-h-[min(320px,40vh)] overflow-auto px-[14px] py-3 [font:var(--type-markdown-code-block-small)]',
  summary: 'flex-1 min-w-0 truncate',
  panel: `${result} max-h-[360px] overflow-auto rounded-lg border bg-card px-4 py-3`,
};
