import { blockCss } from '../../presentation/agent/blockCss';
export const turnTailCss = {
  actions: `${blockCss.turnMetadata} tt-actions flex items-center gap-[8px] min-h-[28px] flex-wrap mt-[4px] data-[clock=end]:-ml-[6px] data-[clock=start]:mt-0 max-[480px]:gap-[4px] motion-reduce:transition-none! data-[clock=start]:[&_.tt-time]:pr-[12px] data-[clock=end]:[--turn-action-icon:16px] data-[clock=end]:[&_.tt-time]:[font:inherit] transition-opacity duration-[80ms] [@media(hover:hover)_and_(pointer:fine)]:[&[data-response-reveal=hover]:not(:hover):not(:focus-within)]:opacity-0 [@media(hover:hover)_and_(pointer:fine)]:[[data-response-reveal=hover]:not(:hover):not(:focus-within)_&]:opacity-0`,
  action: 'inline-flex items-center justify-center w-[calc(28px+var(--dsh-content-font-delta,0px))] h-[calc(28px+var(--dsh-content-font-delta,0px))] p-[6px] border-0 rounded-sm bg-transparent text-muted-foreground cursor-pointer hover:bg-accent hover:text-muted-foreground focus-visible:[outline:2px_solid_var(--primary)] focus-visible:outline-offset-2 disabled:opacity-40 disabled:cursor-default aria-busy:opacity-100 aria-busy:[color:var(--primary)] [&_svg]:flex-none [&_svg]:size-[calc(var(--turn-action-icon,15px)+var(--dsh-content-font-delta,0px))] max-[480px]:w-[36px] max-[480px]:h-[36px]',
  time: `tt-time text-muted-foreground ${blockCss.rowText} whitespace-nowrap`,
  endInfo: 'inline-flex items-center gap-[8px] min-w-0 ml-[8px] text-muted-foreground',
  root: 'flex flex-col gap-[16px] min-w-0 [&>.tt-actions]:mt-[4px] [&>.tt-actions]:only:mt-0',
};
