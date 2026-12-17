import { useTranslation } from '../../../locale/react';
import { FollowingGlobalContext } from './following-global';
import { useContext, useId, useRef, useState, type ReactNode, type RefObject } from 'react';
import { SearchIcon } from 'lucide-react';
import { DialogSurface } from '../../../presentation/primitives/DialogSurface';
import { Button } from '@/components/ui/button';
import {
  Collapsible,
  CollapsiblePanel,
  CollapsibleTrigger,
} from '@/components/ui/collapsible';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';
import {
  Select as CossSelect,
  SelectItem,
  SelectPopup,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { Switch as CossSwitch } from '@/components/ui/switch';
import { Tabs as CossTabs, TabsContent, TabsList, TabsTab } from '@/components/ui/tabs';
import { IconTrashOutline16 } from '../../../presentation/primitives/icons';
import { settingsWorkflowCss } from '../../../presentation/settings/settingsWorkflowCss';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

/** Closed enum select backed by coss Select. */
export function Choice<T extends string>({
  label,
  value,
  onChange,
  options,
  disabled = false,
  disabledKeys,
  description,
  placeholder,
  hideLabel = false,
  rowLabel,
}: {
  label: string;
  value: T | null;
  onChange: (value: T) => void;
  options: readonly (readonly [T, string])[];
  disabled?: boolean;
  disabledKeys?: readonly T[];
  description?: ReactNode;
  placeholder?: string;
  hideLabel?: boolean;
  rowLabel?: string;
}) {
  const following = useContext(FollowingGlobalContext);
  const disabledSet = new Set(disabledKeys ?? []);
  const labelId = useId();
  return (
    <div className={rowLabel ? 'grid min-w-0 grid-cols-[minmax(0,1fr)_min(48%,12rem)] items-center gap-3 py-2.5 text-[13px]' : settingsWorkflowCss.select}>
      {!hideLabel && <span id={labelId} className="font-medium text-[13px] text-foreground wrap-anywhere">{rowLabel ?? label}</span>}
      <CossSelect
        items={options.map(([optionValue, optionLabel]) => ({ value: optionValue, label: optionLabel }))}
        value={value}
        disabled={disabled || following}
        onValueChange={next => { if (next !== null) onChange(next as T); }}
      >
        <SelectTrigger aria-label={label} size="sm">
          <SelectValue placeholder={placeholder} />
        </SelectTrigger>
        <SelectPopup>
          {options.map(([key, text]) => (
            <SelectItem key={key} value={key} disabled={disabledSet.has(key)}>
              {text}
            </SelectItem>
          ))}
        </SelectPopup>
      </CossSelect>
      {description && <span className={settingsContentCss.hintCls}>{description}</span>}
    </div>
  );
}

/** Resource search box backed by coss InputGroup. */
export function Search({
  label,
  value,
  onChange,
  placeholder,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
}) {
  return (
    <div className={settingsWorkflowCss.search}>
      <InputGroup>
        <InputGroupInput
          value={value}
          onChange={event => onChange(event.currentTarget.value)}
          placeholder={placeholder}
          aria-label={label}
          type="search"
        />
        <InputGroupAddon align="inline-start">
          <SearchIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
        </InputGroupAddon>
      </InputGroup>
    </div>
  );
}

/** Progressive disclosure backed by coss Collapsible (zero react-aria-components). */
export function Advanced({ title, children, expanded }: { title: string; children: ReactNode; expanded?: boolean }) {
  return (
    <Collapsible className={settingsWorkflowCss.disclosure} defaultOpen={expanded}>
      <h4 className="m-0">
        <CollapsibleTrigger className={settingsWorkflowCss.disclosureButton}>
          <span className={settingsWorkflowCss.disclosureMarker} aria-hidden="true">▸</span>
          {title}
        </CollapsibleTrigger>
      </h4>
      <CollapsiblePanel keepMounted className={settingsWorkflowCss.disclosurePanel}>{children}</CollapsiblePanel>
    </Collapsible>
  );
}

/** Boolean enablement control backed by coss Switch with clickable row. */
export function Toggle({
  label,
  checked,
  onChange,
  disabled = false,
}: {
  label: string;
  checked: boolean;
  onChange: (value: boolean) => void;
  disabled?: boolean;
}) {
  const following = useContext(FollowingGlobalContext);
  return (
    <div
      className={settingsWorkflowCss.switchRow}
      onClick={event => {
        if ((event.target as HTMLElement).closest('[role="switch"]') !== null) return;
        if (!disabled && !following) onChange(!checked);
      }}
    >
      <span className="min-w-0 flex-1 text-[13px] font-medium text-foreground">{label}</span>
      <CossSwitch
        checked={checked}
        disabled={disabled || following}
        onCheckedChange={next => onChange(next)}
        aria-label={label}
      />
    </div>
  );
}

/** Confirmation of one native removal. Keeps DialogSurface focus/inert lifecycle
 * with coss Button actions. */
export function ConfirmAction({
  label,
  triggerText,
  title,
  description,
  confirm,
  onConfirm,
  tone,
  settle,
  disabled = false,
  renderTrigger,
}: {
  label: string;
  triggerText?: string;
  title: string;
  description: ReactNode;
  confirm: string;
  onConfirm: () => void;
  tone: 'destructive' | 'restore';
  settle: RefObject<HTMLElement | null>;
  disabled?: boolean;
  renderTrigger?: (open: () => void, ref: RefObject<HTMLButtonElement | null>) => ReactNode;
}) {
  const tx = useTranslation();
  const trigger = useRef<HTMLButtonElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const closing = useRef<'dismissed' | 'confirmed'>('dismissed');
  const destructive = tone === 'destructive';
  const show = () => { closing.current = 'dismissed'; setOpen(true); };
  return (
    <span className={settingsWorkflowCss.removal} data-tone={tone}>
      {renderTrigger ? (
        renderTrigger(show, trigger)
      ) : (
        <Button
          ref={trigger}
          type="button"
          disabled={disabled}
          aria-label={label}
          variant={destructive ? 'destructive-outline' : 'outline'}
          size="sm"
          onClick={show}
        >
          {destructive && <IconTrashOutline16 aria-hidden="true" />}
          {triggerText ?? label}
        </Button>
      )}
      <DialogSurface
        open={open}
        onClose={() => setOpen(false)}
        title={title}
        role={destructive ? 'alertdialog' : 'dialog'}
        overlayClassName={settingsWorkflowCss.confirmOverlay}
        panelClassName={settingsWorkflowCss.confirmModal}
        className={settingsWorkflowCss.confirmDialog}
        initialFocus={cancel}
        finalFocus={() => {
          const targets = closing.current === 'confirmed' ? [settle.current] : [trigger.current, settle.current];
          const measurable = document.documentElement.getClientRects().length > 0;
          return targets.find(
            target =>
              target?.isConnected &&
              !target.matches(':disabled, [aria-disabled="true"]') &&
              (!measurable || target.getClientRects().length > 0),
          ) ?? false;
        }}
      >
        <h2 className="m-0 mb-2 text-base font-semibold text-foreground">{title}</h2>
        <div className="text-[13px] leading-5 text-muted-foreground">{description}</div>
        <div className={settingsWorkflowCss.confirmActions}>
          <Button type="button" ref={cancel} variant="ghost" size="sm" onClick={() => setOpen(false)}>
            {tx('settings:aria.cancel')}
          </Button>
          <Button
            type="button"
            variant={destructive ? 'destructive' : 'default'}
            size="sm"
            onClick={() => {
              closing.current = 'confirmed';
              setOpen(false);
              onConfirm();
            }}
          >
            {confirm}
          </Button>
        </div>
      </DialogSurface>
    </span>
  );
}

/** Secondary filter strip using coss borderless pill Tabs. */
export function FilterTabs<T extends string>({
  label,
  value,
  onChange,
  options,
  children,
}: {
  label: string;
  value: T;
  onChange: (value: T) => void;
  options: readonly (readonly [T, string])[];
  children: ReactNode;
}) {
  return (
    <CossTabs value={value} onValueChange={next => onChange(String(next) as T)}>
      <TabsList
        activateOnFocus
        variant="underline"
        className={`${settingsWorkflowCss.filterTabs} [&>[data-slot=tab-indicator]]:hidden`}
        aria-label={label}
      >
        {options.map(([key, text]) => (
          <TabsTab key={key} value={key} className={settingsWorkflowCss.filterTab}>
            {text}
          </TabsTab>
        ))}
      </TabsList>
      <TabsContent value={value} className={settingsWorkflowCss.filterTabPanel}>
        {children}
      </TabsContent>
    </CossTabs>
  );
}
