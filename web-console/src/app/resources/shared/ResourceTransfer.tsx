import { useId, useRef, useState } from 'react';
import type { ResourceTransfer, SourceScope, TransferOperation } from '../../../../../protocol/app-server/v89';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Modal } from '../../../presentation/primitives/Modal';
import { IconCopyOutline16, IconFolderClose16 } from '../../../presentation/primitives/icons';
import type { CardMenuItems } from '../../../presentation/catalog/CardMenu';
import { WorkspaceHostError } from '../../../../shared/workspaces/host';
import type { TransferResource } from '../../../workspaces/resource-transfer';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

export interface TransferIntent {
  operation: TransferOperation;
  family: ResourceTransfer['family'];
  from: SourceScope;
  name: string;
  revision: string;
  directory: string;
  destinationLabel: string;
  taken: ReadonlySet<string>;
  transfer: TransferResource;
}

export function transferActions(tx: ReturnType<typeof useTranslation>, from: SourceScope, disabled: boolean): CardMenuItems {
  return [
    { id: 'copy-scope', label: tx(from === 'user' ? 'resources:transfer.copy-workspace' : 'resources:transfer.copy-global'), icon: <IconCopyOutline16 />, disabled },
    { id: 'move-scope', label: tx(from === 'user' ? 'resources:transfer.move-workspace' : 'resources:transfer.move-global'), icon: <IconFolderClose16 />, disabled },
  ];
}

function copyName(name: string, taken: ReadonlySet<string>, family: TransferIntent['family']) {
  const base = family === 'skill' ? name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'skill' : name;
  let index = 1;
  while (true) {
    const suffix = index === 1 ? '-copy' : `-copy-${index}`;
    const prefix = family === 'mcp' ? base : base.slice(0, 64 - suffix.length);
    const candidate = (family === 'skill' ? prefix.replace(/-$/, '') : prefix) + suffix;
    if (!taken.has(candidate)) return candidate;
    index += 1;
  }
}

export type TransferReopenReason = 'uncertain' | 'changed';

export function TransferDialog({ intent, close, refresh, onReopen }: {
  intent: TransferIntent;
  close: () => void;
  refresh: () => void;
  onReopen?: (reason: TransferReopenReason, destination: string) => void;
}) {
  const tx = useTranslation();
  const moving = intent.operation === 'move';
  const [name, setName] = useState(() => moving ? intent.name : copyName(intent.name, intent.taken, intent.family));
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string>();
  const [reopen, setReopen] = useState(false);
  const submitting = useRef(false);
  const input = useId();
  const destination = name.trim();
  const invalid = !destination || (intent.family === 'skill'
    ? destination.length > 64 || !/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(destination)
    : intent.family === 'mcp' ? destination.startsWith('python:')
      : !/^[a-z][a-z0-9_-]{0,63}$/.test(destination) || intent.family === 'workflow' && destination === 'workflow_output');
  const taken = intent.taken.has(destination) || !moving && destination === intent.name;
  const submit = async () => {
    if (submitting.current || reopen || invalid || taken) return;
    submitting.current = true;
    setBusy(true);
    setFailure(undefined);
    try {
      await intent.transfer(intent.directory, intent.revision, {
        kind: 'resource_transfer', from: intent.from, operation: intent.operation,
        resource: { family: intent.family, source: intent.name, destination },
      });
      refresh();
      close();
    } catch (cause) {
      const error = cause instanceof WorkspaceHostError ? cause : undefined;
      const native = error?.native;
      const reason = error?.uncertain || native?.kind === 'committed_durability_uncertain' || native?.kind === 'outcome_unknown'
        ? 'uncertain'
        : native?.kind === 'source_conflict' || error?.kind === 'workspace_unavailable' || error?.kind === 'authority_replaced' || error?.kind === 'native_replaced'
          ? 'changed' : undefined;
      if (reason) {
        if (onReopen) onReopen(reason, destination);
        else {
          setFailure(tx(`resources:transfer.${reason}`));
          setReopen(true);
          refresh();
        }
      } else {
        setFailure(native?.kind === 'resource_transfer_rejected' && native.reason !== 'plugin_import_source_denied' ? tx(`resources:transfer.${native.reason}`)
          : native?.kind === 'workflow_invalid' ? native.diagnostic.reason : tx('resources:transfer.failed'));
      }
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  };
  const dismiss = () => { if (!submitting.current) close(); };
  return <Modal open onClose={dismiss} title={tx(moving ? 'resources:transfer.move-title' : 'resources:transfer.copy-title')}
    closeLabel={tx('workflows:dialog.close')} description={tx(moving ? 'resources:transfer.move-body' : 'resources:transfer.copy-body', { p0: intent.name, p1: intent.destinationLabel })}
    footer={<div data-coss-surface="" className="flex items-center gap-2"><Button variant="outline" size="coss-sm" onClick={dismiss} disabled={busy}>{tx('resources:cancel')}</Button>
      <Button variant="default" size="coss-sm" onClick={() => void submit()} disabled={busy || reopen || invalid || taken}>
        {tx(moving ? 'resources:transfer.move' : 'resources:transfer.copy')}
      </Button></div>}>
    <form data-coss-surface="" className={`${settingsContentCss.settings} flex flex-col gap-2 px-6`} onSubmit={event => { event.preventDefault(); void submit(); }}>
      <label htmlFor={input} className="text-[13px] font-medium text-foreground">{tx('resources:transfer.destination-name')}</label>
      <Input id={input} value={name} data-modal-autofocus spellCheck={false} disabled={busy || reopen}
        aria-invalid={invalid || taken} aria-describedby={intent.family === 'skill' ? `${input}-hint` : undefined}
        onChange={event => { setName(event.target.value); setFailure(undefined); }} />
      {intent.family === 'skill' && <small id={`${input}-hint`} className="text-xs text-muted-foreground">{tx('resources:skills.transfer-name-hint')}</small>}
      {(taken || failure) && <p role="alert" className="m-0 text-xs text-destructive-foreground">{taken ? tx('resources:transfer.name_taken') : failure}</p>}
    </form>
  </Modal>;
}
