export const commandsCss = {
  menu: 'absolute bottom-[calc(100%+4px)] -inset-x-px z-100 p-[4px] max-h-[400px] overflow-y-auto overscroll-contain [scrollbar-width:thin] border rounded-xl bg-popover [box-shadow:var(--shadow-md)]',
  menuRow: 'flex items-center gap-[6px] w-full min-h-[34px] px-[8px] py-[6px] border-0 rounded-sm bg-transparent text-foreground text-left cursor-pointer text-[13px] leading-[20px] aria-selected:bg-accent',
  sectionTitle: 'min-h-[23px] pt-[5px] px-[8px] pb-[2px] text-muted-foreground text-[11px] font-medium leading-[16px] not-first:mt-[3px]',
  icon: 'inline-flex flex-none w-[14px] h-[14px] text-muted-foreground [&_svg]:w-[14px] [&_svg]:h-[14px]',
  name: 'flex-none max-w-[40%] overflow-hidden text-ellipsis whitespace-nowrap',
  alias: 'flex-none max-w-[20%] overflow-hidden text-ellipsis whitespace-nowrap text-muted-foreground text-[12px] leading-[18px]',
  descriptionCls: 'flex-1 min-w-0 text-right overflow-hidden text-ellipsis whitespace-nowrap text-muted-foreground text-[12px] leading-[18px]',
  options: 'max-h-[40vh] overflow-y-auto',
  search: 'w-full mb-[8px]',
  row: 'flex items-center justify-between gap-[8px] w-full px-[10px] py-[8px] border-0 rounded-sm bg-transparent text-foreground text-left cursor-pointer wrap-anywhere aria-selected:bg-accent hover:bg-accent [&_small]:text-muted-foreground',
};
