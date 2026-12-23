import { useId, useState } from 'react';
import { ChevronDownIcon } from 'lucide-react';
import type { PluginBindingKey, PluginDirectorySource } from '../../../../../protocol/app-server/v104';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Modal } from '../../../presentation/primitives/Modal';

export interface PluginClientSource { directory: string; session: string; label: string }

export function PluginDirectoryForm({ scope, clientSource, busy, editable, submit, close }: {
  scope: string; clientSource?: PluginClientSource; busy: boolean; editable: boolean;
  submit: (binding: PluginBindingKey, source: PluginDirectorySource) => Promise<void>; close: () => void;
}) {
  const tx = useTranslation();
  const form = useId();
  const [machine, setMachine] = useState<'server' | 'client'>('server');
  const [path, setPath] = useState('');
  const [binding, setBinding] = useState('');
  const folder = path.trim().split(/[\\/]/).filter(Boolean).at(-1) ?? '';
  const name = binding.trim() || folder;
  const [failed, setFailed] = useState(false);
  const dismiss = () => { if (!busy) close(); };
  return <Modal open onClose={dismiss} title={tx('resources:plugins.import')} closeLabel={tx('resources:close')}
    description={tx('resources:plugins.destination', { p0: scope })} footer={<div className="flex items-center gap-2">
      <Button variant="outline" size="sm" disabled={busy} onClick={dismiss}>{tx('resources:cancel')}</Button>
      <Button variant="default" size="sm" type="submit" form={form} disabled={!editable || busy || !path.trim() || !name || (machine === 'client' && !clientSource)}>{tx('resources:plugins.import')}</Button>
    </div>}>
    <form id={form} className="grid min-w-0 gap-3.5 px-6" onSubmit={event => {
      event.preventDefault();
      if (!editable || busy || !path.trim() || !name) return;
      const source: PluginDirectorySource | undefined = machine === 'server' ? { kind: 'server', directory: path.trim() }
        : clientSource && { kind: 'client', workspace: clientSource.directory, execution_session: clientSource.session, relative_directory: path.trim() };
      if (source) {
        setFailed(false);
        void submit(name, source).catch(() => setFailed(true));
      }
    }}>
      <label className="grid gap-1.5 text-[13px] font-medium text-foreground">{tx('resources:plugins.source-machine')}
        <div className="relative w-full">
          <select className={pluginSelect} disabled={busy} value={machine} onChange={event => {
            setMachine(event.target.value === 'client' ? 'client' : 'server');
            setPath('');
          }}>
            <option value="server">{tx('resources:plugins.server')}</option>
            <option value="client" disabled={!clientSource}>{tx('resources:plugins.execution-client')}</option>
          </select>
          <ChevronDownIcon className="pointer-events-none absolute right-2.5 top-1/2 -translate-y-1/2 size-3.5 text-muted-foreground" aria-hidden="true" />
        </div>
      </label>
      {machine === 'client' && clientSource && <p className="m-0 text-xs text-muted-foreground wrap-anywhere">{tx('resources:plugins.source-workspace', { p0: clientSource.label })}</p>}
      <label className="grid gap-1.5 text-[13px] font-medium text-foreground">{tx(machine === 'server' ? 'resources:plugins.server-path' : 'resources:plugins.client-path')}
        <Input required value={path} disabled={busy} onChange={event => setPath(event.target.value)} />
      </label>
      <label className="grid gap-1.5 text-[13px] font-medium text-foreground">{tx('resources:plugins.binding')}
        <Input placeholder={folder} value={binding} disabled={busy} onChange={event => setBinding(event.target.value)} />
      </label>
      {failed && <p role="alert" className="m-0 text-xs text-destructive-foreground">{tx('resources:plugins.write-failed')}</p>}
    </form>
  </Modal>;
}

const pluginSelect = 'appearance-none h-8 w-full rounded-lg border border-input bg-card px-2.5 pe-8 text-[13px] font-normal text-foreground shadow-xs/5 outline-none transition-shadow focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/24 disabled:opacity-60 disabled:cursor-not-allowed color-scheme-light [body[data-ds-dark-theme]_&]:color-scheme-dark';
