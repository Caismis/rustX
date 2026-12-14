/* Copyright (c) 2026 DeepSeek. MIT. Adapted ui-theme AppearanceRow; see PROVENANCE.md. */
import { IconDarkOutline16, IconFollowsystemOutline16, IconLightOutline16 } from '../primitives/icons';

const choices = [ ['light', IconLightOutline16], ['dark', IconDarkOutline16], ['system', IconFollowsystemOutline16] ] as const;
export function AppearanceRow({ value, onChange, title, labels }: {
 value: 'light' | 'dark' | 'system'; onChange?: (value: 'light' | 'dark' | 'system') => void;
 title: string; labels: Record<'light' | 'dark' | 'system', string>;
}) {
 return <div className="flex flex-col gap-[8px] px-0 py-[16px] [border-bottom:1px_solid_var(--border)]" role="group" aria-label={title}>
 <div className="text-[14px] font-normal leading-[22px] text-foreground">{title}</div>
 <div className="grid grid-cols-3 items-stretch gap-[8px]">{choices.map(([id, Icon]) => <button key={id} type="button"
 className={`box-border min-w-0 flex flex-col items-center justify-center gap-[4px] px-[8px] py-[20px] [border:1px_solid_var(--input)] rounded-xl bg-transparent text-[14px] leading-[22px] text-foreground cursor-pointer [&>span]:flex${value === id ? ' bg-muted! [border-color:var(--color-neutral-400)]!' : ' hover:bg-accent'}`} aria-pressed={value === id}
 onClick={() => onChange?.(id)}><span aria-hidden="true"><Icon/></span>{labels[id]}</button>)}</div>
 </div>;
}
