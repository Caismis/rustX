import { useRef, useState } from 'react';
import { XIcon } from 'lucide-react';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { DialogSurface } from '../../../presentation/primitives/DialogSurface';
import { Search } from '../primitives/aria';
import { providerIcons } from './provider-icons.generated';

/** Explicit provider metadata; names and API formats never choose a logo. */
export function ProviderIcon({ icon, size = 20 }: { icon?: string | null; size?: number }) {
  const asset = icon && Object.hasOwn(providerIcons, icon) ? providerIcons[icon] : undefined;
  return <span aria-hidden="true" className="flex-none inline-flex items-center justify-center text-foreground" style={{ width: size, height: size }} data-provider-icon={icon ?? ''}>
    {asset ? asset.color ? <img src={asset.url} alt="" loading="lazy" width={size} height={size} className="block size-full object-contain"/>
      : <span className="block size-full bg-current mask-contain mask-center mask-no-repeat" style={{ maskImage: `url("${asset.url}")` }}/>
      : <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
        {/* Lucide Package (ISC), from the project's pinned @iconify-json/lucide set. */}
        <path d="M11 21.73a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73zm1 .27V12"/>
        <path d="M3.29 7L12 12l8.71-5M7.5 4.27l9 5.15"/>
      </svg>}
  </span>;
}

export function IconPicker({ value, onChange, onClose, finalFocus }: {
  value?: string | null; onChange: (value: string | undefined) => void; onClose: () => void; finalFocus: () => HTMLElement | false;
}) {
  const tx = useTranslation();
  const [query, setQuery] = useState('');
  const [activeKey, setActiveKey] = useState<string>(value ?? 'default');
  const search = useRef<HTMLDivElement>(null);
  const gridRef = useRef<HTMLDivElement>(null);
  const filter = query.trim().toLocaleLowerCase();
  const icons = Object.entries(providerIcons).filter(([slug, asset]) => `${slug} ${asset.name}`.toLocaleLowerCase().includes(filter));
  const items: { id: string; label: string; icon?: string }[] = [
    ...(!filter ? [{ id: 'default', label: tx('settings:models.icon-default') }] : []),
    ...icons.map(([slug, asset]) => ({ id: slug, label: asset.name, icon: slug })),
  ];
  const selectedId = value ?? 'default';
  const focusId = items.some(item => item.id === activeKey)
    ? activeKey
    : items.some(item => item.id === selectedId)
      ? selectedId
      : items[0]?.id;
  const title = tx('settings:models.choose-icon');
  const select = (key: string) => { onChange(key === 'default' ? undefined : key); onClose(); };

  // Vertical arrows must move by one visual row, like the pre-refactor
  // react-aria GridList did. The column count is a layout fact, so read it
  // from the resolved grid template instead of duplicating the CSS math.
  const columnCount = () => {
    const grid = gridRef.current;
    if (!grid) return 1;
    const tracks = getComputedStyle(grid).gridTemplateColumns.split(' ').filter(Boolean).length;
    return Math.max(1, tracks);
  };

  const moveFocus = (index: number) => {
    const clamped = Math.max(0, Math.min(items.length - 1, index));
    const target = items[clamped];
    if (!target) return;
    setActiveKey(target.id);
    const node = gridRef.current?.querySelector<HTMLElement>(`[data-icon-row="${CSS.escape(target.id)}"]`);
    node?.focus();
  };

  return <DialogSurface open title={title} onClose={onClose}
    overlayClassName="fixed inset-0 z-[1250] flex items-center justify-center p-4 box-border bg-black/45 backdrop-blur-[4px]"
    className="w-[min(576px,100%)] max-h-[min(640px,calc(100dvh-32px))] flex flex-col gap-4 box-border p-5 max-[480px]:p-4 text-foreground bg-popover border border-border rounded-2xl shadow-lg/10 outline-none"
    initialFocus={() => search.current?.querySelector('input') ?? false} finalFocus={finalFocus}>
    <div className="flex justify-between items-center gap-4">
      <h2 className="m-0 text-base font-semibold text-foreground">{title}</h2>
      <Button variant="ghost" size="icon-sm" aria-label={tx('settings:models.close')} onClick={onClose}>
        <XIcon className="size-4" aria-hidden="true" />
      </Button>
    </div>
    <div ref={search}><Search label={tx('settings:models.search-icons')} placeholder={tx('settings:models.search-icons')} value={query} onChange={setQuery}/></div>
    {items.length > 0 ? (
      <div
        ref={gridRef}
        role="grid"
        aria-label={tx('settings:models.icon')}
        className="min-h-[100px] grid grid-cols-[repeat(auto-fill,minmax(88px,1fr))] gap-2 overflow-auto overscroll-contain p-1 -m-1"
      >
        {items.map((item, index) => {
          const isSelected = selectedId === item.id;
          const isTabStop = focusId === item.id;
          return (
            <div
              key={item.id}
              data-icon-row={item.id}
              role="row"
              aria-label={item.label}
              aria-selected={isSelected}
              tabIndex={isTabStop ? 0 : -1}
              onClick={() => select(item.id)}
              onFocus={() => setActiveKey(item.id)}
              onKeyDown={event => {
                if (event.key === 'Enter' || event.key === ' ') {
                  event.preventDefault();
                  select(item.id);
                } else if (event.key === 'ArrowRight') {
                  event.preventDefault();
                  moveFocus(index + 1);
                } else if (event.key === 'ArrowDown') {
                  event.preventDefault();
                  moveFocus(index + columnCount());
                } else if (event.key === 'ArrowLeft') {
                  event.preventDefault();
                  moveFocus(index - 1);
                } else if (event.key === 'ArrowUp') {
                  event.preventDefault();
                  moveFocus(index - columnCount());
                } else if (event.key === 'Home') {
                  event.preventDefault();
                  moveFocus(0);
                } else if (event.key === 'End') {
                  event.preventDefault();
                  moveFocus(items.length - 1);
                }
              }}
              className="flex flex-col items-center justify-center min-w-0 min-h-[82px] px-1.5 py-2 box-border border border-transparent rounded-lg text-xs text-foreground cursor-pointer outline-none transition-colors hover:bg-accent hover:border-border aria-selected:bg-accent aria-selected:border-border focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1 focus-visible:ring-offset-popover"
            >
              <div role="gridcell" className="flex flex-col items-center justify-center gap-2 min-w-0">
                <ProviderIcon icon={item.icon} size={28}/>
                <span className="text-center wrap-anywhere leading-tight">{item.label}</span>
              </div>
            </div>
          );
        })}
      </div>
    ) : (
      <p className="py-6 text-center text-[13px] text-muted-foreground">{tx('settings:models.no-icons')}</p>
    )}
    <a className="self-end text-[11px] text-muted-foreground hover:text-foreground transition-colors" href="https://icons.lobehub.com" target="_blank" rel="noreferrer">{/* i18n-raw: upstream project name */ 'LobeHub Icons'}</a>
  </DialogSurface>;
}
