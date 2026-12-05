import { useId, useState } from 'react';
import type { PluginBindingKey, PluginDirectorySource } from '../../../../../protocol/app-server/v85';
import { useTranslation } from '../../../locale/react';
import { Button } from '../../../presentation/primitives/Button';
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
  const [failed, setFailed] = useState(false);
  const dismiss = () => { if (!busy) close(); };
  return <Modal open onClose={dismiss} title={tx('resources:plugins.import')} closeLabel={tx('resources:close')}
    description={tx('resources:plugins.destination', { p0: scope })} footer={<>
      <Button variant="outline" disabled={busy} onClick={dismiss}>{tx('resources:cancel')}</Button>
      <Button variant="primary" type="submit" form={form} disabled={!editable || busy || !path.trim() || !binding.trim() || (machine === 'client' && !clientSource)}>{tx('resources:plugins.import')}</Button>
    </>}>
    <form id={form} className="grid min-w-0 gap-3" onSubmit={event => {
      event.preventDefault();
      if (!editable || busy || !path.trim() || !binding.trim()) return;
      const source: PluginDirectorySource | undefined = machine === 'server' ? { kind: 'server', directory: path.trim() }
        : clientSource && { kind: 'client', workspace: clientSource.directory, execution_session: clientSource.session, relative_directory: path.trim() };
      if (source) {
        setFailed(false);
        void submit(binding.trim(), source).catch(() => setFailed(true));
      }
    }}>
      <label className="grid gap-1">{tx('resources:plugins.source-machine')}
        <select className={pluginInput} disabled={busy} value={machine} onChange={event => {
          setMachine(event.target.value === 'client' ? 'client' : 'server');
          setPath('');
        }}>
          <option value="server">{tx('resources:plugins.server')}</option>
          <option value="client" disabled={!clientSource}>{tx('resources:plugins.execution-client')}</option>
        </select>
      </label>
      {machine === 'client' && clientSource && <p className="m-0 wrap-anywhere">{tx('resources:plugins.source-workspace', { p0: clientSource.label })}</p>}
      <label className="grid gap-1">{tx(machine === 'server' ? 'resources:plugins.server-path' : 'resources:plugins.client-path')}
        <input className={pluginInput} required value={path} disabled={busy} onChange={event => setPath(event.target.value)} />
      </label>
      <label className="grid gap-1">{tx('resources:plugins.binding')}
        <input className={pluginInput} required value={binding} disabled={busy} onChange={event => setBinding(event.target.value)} />
      </label>
      {failed && <p role="alert">{tx('resources:plugins.write-failed')}</p>}
    </form>
  </Modal>;
}

export const pluginInput = 'min-w-0 w-full rounded-md border border-[var(--dsw-alias-border-l2)] bg-[var(--dsw-alias-bg-layer-1)] text-[var(--dsw-alias-label-primary)] px-2 py-1 focus-visible:outline-2 focus-visible:outline-[var(--dsw-focus-ring-color)]';
