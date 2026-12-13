/* Tailwind utility strings replacing scheduler.module.css — shared across scheduler surfaces. */
export const schedCss = {
  loading: 'text-muted-foreground text-xs m-0 py-2',
  inlineActions: 'flex gap-2 flex-wrap justify-end',
  savedVersion: 'whitespace-pre-wrap wrap-anywhere max-h-[140px] overflow-auto p-3 bg-muted/60 border border-border rounded-lg font-mono text-xs text-foreground',
  technical: 'group text-muted-foreground text-xs py-4 wrap-anywhere',
  technicalSummary: 'flex w-fit items-center gap-1.5 rounded-md py-0.5 text-xs font-medium text-muted-foreground cursor-pointer list-none [&::-webkit-details-marker]:hidden hover:text-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring',
  technicalList: 'grid grid-cols-[max-content_minmax(0,1fr)] gap-2 mt-2 mb-0 text-xs',
  technicalValue: 'm-0 select-text font-mono text-foreground',
  taskTab: 'flex min-h-0 h-full [&>aside]:flex-1 [&>aside]:border-0',
  clockMark: 'inline-flex items-center justify-center [color:var(--dsw-alias-label-tertiary)]',
  hoverTasks: '[border-top:0.5px_solid_var(--dsw-alias-border-l4)] mt-[8px] pt-[8px] text-[12px] [&_p]:mt-[6px] [&_p]:mb-0 [&_small]:block [&_small]:[color:var(--dsw-alias-label-tertiary)]',
  created: 'flex gap-[12px] items-center [border:0.5px_solid_var(--dsw-alias-border-l2)] rounded-[var(--dsw-radius-md)] px-[14px] py-[12px] max-w-[520px] my-[12px] [&>div]:flex-1 [&>div]:min-w-0 [&_strong]:block [&_strong]:wrap-anywhere [&_small]:block [&_small]:wrap-anywhere [&_small]:[color:var(--dsw-alias-label-secondary)] [&_small]:mt-[3px]',
};
