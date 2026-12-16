import { blockCss } from './blockCss';

export const messageCss = {
 assistant: 'flex flex-col min-w-0 [&>:where(:not([hidden]))~:where(:not([hidden]))]:mt-[4px] [&>[data-markdown-variant=normal]:not(:first-child)]:mt-[12px] [&>[data-markdown-variant=normal]+:not([hidden])]:mt-[12px]',
 userRow: 'flex flex-col items-end gap-[6px]',
 userStack: 'flex flex-col items-end gap-[8px] min-w-0 max-w-[min(calc(var(--dsh-chat-content-width,748px)*0.702),82%)]',
 bubble: `${blockCss.bubble} max-w-full bg-selection rounded-xl px-4 py-2.5 text-foreground whitespace-pre-wrap wrap-anywhere`,
 stopped: `${blockCss.caption} self-start w-fit px-1.5 rounded-sm bg-accent text-muted-foreground [[data-assistant-message]>&[data-assistant-stopped]:not([hidden])]:mt-4`,
 compactionRow: 'has-[.msg-compaction-body]:[&_.msg-compaction-btn]:sticky has-[.msg-compaction-body]:[&_.msg-compaction-btn]:top-0 has-[.msg-compaction-body]:[&_.msg-compaction-btn]:z-7 has-[.msg-compaction-body]:[&_.msg-compaction-btn]:bg-background',
 compactionButton: `${blockCss.row} ${blockCss.rowText} msg-compaction-btn group/cmp w-full p-0 border-none bg-none transition-colors duration-100 motion-reduce:transition-none text-left enabled:cursor-pointer enabled:hover:text-foreground`,
 compactionContextIcon: 'inline-flex group-hover/cmp:group-enabled/cmp:opacity-0 group-focus-visible/cmp:opacity-0',
 compactionDisclosureIcon: 'absolute inset-0 flex items-center justify-center opacity-0 group-hover/cmp:group-enabled/cmp:opacity-100 group-focus-visible/cmp:opacity-100',
 compactionBody: `${blockCss.inset} ${blockCss.detail} msg-compaction-body text-muted-foreground [&_:has(>[data-code-block-banner])]:top-(--message-row-height)`,
 attachmentRow: 'flex flex-wrap justify-end max-w-full gap-[8px]',
 fileCard: 'inline-flex flex-[0_1_240px] max-w-full items-center gap-2 w-[240px] min-h-16 px-3 py-2 border rounded-lg bg-card box-border text-left [&:is(button)]:cursor-pointer [&:is(button):hover]:bg-accent',
 fileIcon: 'flex-none size-7',
 fileContent: 'flex flex-1 flex-col min-w-0',
 fileName: `${blockCss.prose} truncate text-foreground font-medium`,
 fileMeta: `${blockCss.caption} truncate text-muted-foreground`,
};
