import { blockCss } from './blockCss';

const surface = `${blockCss.result} rounded-lg border bg-muted`;

export const toolCss = {
  root: 'group/tool relative flex flex-col min-w-0',
  summary: `${blockCss.summary} data-[error]:text-destructive-foreground data-[stopped]:text-warning-foreground`,
  summarySuffix: 'flex-none ml-1 whitespace-nowrap',
  diffCaption: `${blockCss.caption} mt-1 ml-1 text-muted-foreground`,
  diffStat: 'flex-none ml-2.5 whitespace-nowrap font-mono',
  diffAdded: 'group-hover/dr:text-success-foreground group-aria-expanded/dr:text-success-foreground group-has-[[aria-expanded=true]]/dr:text-success-foreground',
  diffRemoved: 'group-hover/dr:text-destructive-foreground group-aria-expanded/dr:text-destructive-foreground group-has-[[aria-expanded=true]]/dr:text-destructive-foreground',
  fileLink: 'font-mono min-w-0 truncate text-left underline decoration-dotted decoration-1 underline-offset-3 cursor-pointer hover:text-foreground focus-visible:-outline-offset-2',
  handoff: `${blockCss.result} ${blockCss.detail} grid gap-1 text-muted-foreground wrap-anywhere`,
  bodyWrap: `flex min-w-0 flex-col ${blockCss.detail}`,
  inspectButton: 'self-start ml-1 my-1 text-muted-foreground',
  bodyScroll: `${blockCss.result} max-h-[260px] overflow-auto [&>.md-code-block]:my-0 [&>.md-code-block]:[--dsl-code-block-content-font:var(--type-markdown-code-block-small)]`,
  ioCard: `${surface} ${blockCss.code} flex flex-col`,
  ioSection: 'grid grid-cols-[max-content_minmax(0,1fr)] gap-x-[14px] items-baseline px-4 py-3 max-h-[150px] overflow-y-auto [&::-webkit-scrollbar-thumb]:border-2 [&::-webkit-scrollbar-thumb]:border-transparent [&::-webkit-scrollbar-thumb]:bg-clip-padding [&::-webkit-scrollbar-thumb]:rounded-sm [&::-webkit-scrollbar-track]:my-[6px]',
  ioLabel: 'sticky top-0 self-start text-muted-foreground',
  ioDivider: 'flex-none h-px bg-border',
  ioText: 'text-tool-foreground min-w-0 whitespace-pre-wrap wrap-anywhere data-[error]:text-destructive-foreground',
  terminalBody: `${blockCss.result} border [&[data-terminal]]:bg-context-surface [&[data-terminal]]:my-1 [&[data-terminal]]:[--dsl-terminal-font:var(--type-markdown-code-block-small)] [&[data-terminal]]:[--dsl-terminal-line-height:18px] [--dsl-terminal-output-max-height:224px] [--dsl-terminal-command-whitespace:pre-wrap]`,
  result: surface,
  searchRecovery: `${blockCss.result} ${blockCss.code} whitespace-pre-wrap wrap-anywhere text-muted-foreground`,
  imageMeta: `${blockCss.code} mt-1 whitespace-pre-wrap wrap-anywhere text-muted-foreground`,
};
