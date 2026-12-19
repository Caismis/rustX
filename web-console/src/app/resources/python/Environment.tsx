import { useState } from 'react';
import { Box, Plus, Trash2, RefreshCw } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Modal } from '../../../presentation/primitives/Modal';
import { CatalogAlert } from '../../../presentation/catalog/CatalogFeedback';
import { useTranslation } from '../../../locale/react';
import { useReadSnapshot } from '../../useReadSnapshot';
import type { Focus, Request } from './PythonPage';
import type { PythonOutcome } from '../../../../../protocol/app-server/v101';

type ExtensionEntry = Pick<Focus, 'name' | 'owner'>;
type Environment = Extract<PythonOutcome, { kind: 'environment' }>;
const entryKey = ({ owner, name }: ExtensionEntry) => JSON.stringify([owner, name]);
const row = 'flex flex-wrap items-center gap-3 border-b border-border py-3';
const usage = (bytes: string) => (Number(bytes) / 1048576).toFixed(1) + ' MB';

export function EnvironmentManager({
  entries,
  request,
  active,
  open,
}: {
  entries: readonly ExtensionEntry[];
  request: Request;
  active: boolean;
  open: (focus: Focus) => void;
}) {
  const tx = useTranslation();
  const [measure, setMeasure] = useState(false);
  const [selectedPage, setPage] = useState(0);
  const [update, refresh] = useState(0);
  const size = 12;
  const page = Math.min(selectedPage, Math.max(0, Math.ceil(entries.length / size) - 1));
  if (page !== selectedPage) setPage(page);
  const rows = entries.slice(page * size, (page + 1) * size);
  const rowKeys = JSON.stringify(rows.map(entryKey));
  const statuses = useReadSnapshot<Map<string, Environment | string>>(
    (signal, publish) => {
      // Leave room for commands under the Client's four-operation limit.
      const pending = rows.values();
      const results = new Map<string, Environment | string>();
      const read = async () => {
        for (const entry of pending) {
          if (signal.aborted) return;
          const { name, owner } = entry;
          try {
            const result = await request(name, owner, { kind: 'status', measure }, signal);
            if (result.kind === 'environment') results.set(entryKey(entry), result);
          } catch (error) {
            results.set(entryKey(entry), String(error));
          }
          publish(new Map(results));
        }
      };
      void read();
      void read();
    },
    [rowKeys, measure, update],
    active,
  );
  return (
    <>
      <header className="my-6 flex flex-wrap items-center gap-3">
        <h1 className="me-auto text-2xl font-semibold">{tx('resources:python.manage')}</h1>
        <Button variant="outline" disabled={measure || !entries.length || !active} onClick={() => setMeasure(true)}>
          {tx('resources:python.measure')}
        </Button>
      </header>
      {!entries.length && <p>{tx('resources:python.empty')}</p>}
      {rows.map(entry => (
        <EnvironmentRow
          key={entryKey(entry)}
          {...{ entry, request, active, open }}
          status={statuses?.get(entryKey(entry))}
          refresh={() => refresh(value => value + 1)}
        />
      ))}
      {entries.length > size && (
        <div className="mt-4 flex items-center justify-end gap-3">
          <Button variant="outline" disabled={!page} onClick={() => setPage(page - 1)}>
            {tx('common:subagents.previous')}
          </Button>
          {page + 1} / {Math.ceil(entries.length / size)}
          <Button variant="outline" disabled={(page + 1) * size >= entries.length} onClick={() => setPage(page + 1)}>
            {tx('common:activity.next-page')}
          </Button>
        </div>
      )}
    </>
  );
}

function EnvironmentRow({
  entry,
  request,
  active,
  open,
  status,
  refresh,
}: {
  entry: ExtensionEntry;
  request: Request;
  active: boolean;
  open: (focus: Focus) => void;
  status?: Environment | string;
  refresh: () => void;
}) {
  const tx = useTranslation();
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const { name, owner } = entry;
  const clean = async () => {
    setConfirm(false);
    setBusy(true);
    setError('');
    try {
      await request(name, owner, { kind: 'clean' });
      refresh();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className={row}>
      <Button variant="ghost" disabled={busy} onClick={() => open({ name, owner, tab: 'environment' })}>
        <Box />
        {name}
      </Button>
      <span className="me-auto text-muted-foreground">{tx(owner === 'user' ? 'resources:scope.global' : 'resources:scope.workspace')}</span>
      {!status ? (
        tx('resources:loading')
      ) : typeof status === 'string' ? (
        <CatalogAlert>{status}</CatalogAlert>
      ) : (
        <>
          {tx(status.ready ? 'resources:python.ready' : 'resources:python.unready')}
          {status.bytes != null && usage(status.bytes)}
          {Number(status.obsolete) > 0 && (
            <Button size="sm" variant="outline" disabled={busy || !active} onClick={() => setConfirm(true)}>
              {tx('resources:python.clean', { count: Number(status.obsolete) })}
            </Button>
          )}
        </>
      )}
      {error && <CatalogAlert>{error}</CatalogAlert>}
      <Modal
        open={confirm}
        title={tx('resources:python.cleanup', { p0: name })}
        closeLabel={tx('workflows:dialog.close')}
        onClose={() => setConfirm(false)}
      >
        <Button variant="destructive" onClick={clean}>
          {tx('resources:python.delete')}
        </Button>
      </Modal>
    </div>
  );
}

export function EnvironmentPanel({
  status,
  busy,
  dirty,
  requirements,
  change,
  raw,
  prepare,
  measure,
}: {
  status?: Environment;
  busy: boolean;
  dirty: boolean;
  requirements: string;
  change: (value: string) => void;
  raw: () => void;
  prepare: () => void;
  measure: () => void;
}) {
  const tx = useTranslation();
  const [dependency, setDependency] = useState<number>();
  const lines = requirements.split('\n');
  const deps = lines.flatMap((line, index) => (line.trim() && !line.trim().startsWith('#') ? [{ line, index }] : []));
  const edit = (value?: string) => {
    if (dependency === undefined) return;
    lines.splice(dependency, 1, ...(value ? [value] : []));
    change(lines.join('\n') + '\n'.repeat(lines.at(-1) ? 1 : 0));
    setDependency(undefined);
  };
  return (
    <>
      <div className={row}>
        <h2 className="me-auto text-lg font-semibold">{tx('resources:python.runtime')}</h2>
        {status && (
          <>
            {status.python} · {tx(status.ready ? 'resources:python.ready' : 'resources:python.unready')}
            {status.bytes == null ? (
              <Button size="sm" variant="outline" disabled={busy} onClick={measure}>
                {tx('resources:python.measure')}
              </Button>
            ) : (
              usage(status.bytes)
            )}
          </>
        )}
      </div>
      <div className={row}>
        <h2 className="me-auto text-lg font-semibold">
          {tx('resources:python.deps')} {deps.length}
        </h2>
        <Button variant="ghost" disabled={busy} onClick={raw}>
          {/* i18n-raw: package filename */ 'requirements.txt'}
        </Button>
        <Button
          variant="outline"
          disabled={busy}
          size="icon"
          aria-label={tx('resources:python.addDep')}
          onClick={() => setDependency(lines.length - Number(!lines.at(-1)))}
        >
          <Plus />
        </Button>
      </div>
      {deps.map(({ line, index }) => (
        <div key={index} className={row}>
          <Box className="size-4" />
          <Button variant="ghost" className="me-auto max-w-full font-mono" disabled={busy} onClick={() => setDependency(index)}>
            {line}
          </Button>
        </div>
      ))}
      <div className="mt-6 flex justify-end">
        <Button variant="outline" disabled={busy} onClick={prepare}>
          <RefreshCw />
          {tx(dirty ? 'resources:python.savePrepare' : status?.ready ? 'resources:python.rebuild' : 'resources:python.prepare')}
        </Button>
      </div>
      {dependency !== undefined && (
        <Modal open title={tx('resources:python.deps')} closeLabel={tx('workflows:dialog.close')} onClose={() => setDependency(undefined)}>
          <form
            className="grid gap-4"
            onSubmit={e => {
              e.preventDefault();
              edit(String(new FormData(e.currentTarget).get('dep')).trim());
            }}
          >
            <Input
              name="dep"
              aria-label={tx('resources:python.deps')}
              placeholder={/* i18n-raw: package version example */ 'httpx==0.28.1'}
              required
              pattern=".*\S.*"
              defaultValue={lines[dependency]}
            />
            <div className="flex justify-end gap-2">
              {lines[dependency] && (
                <Button type="button" variant="outline" onClick={() => edit()}>
                  <Trash2 />
                  {tx('resources:python.delete')}
                </Button>
              )}
              <Button type="submit">{tx('resources:python.done')}</Button>
            </div>
          </form>
        </Modal>
      )}
    </>
  );
}
