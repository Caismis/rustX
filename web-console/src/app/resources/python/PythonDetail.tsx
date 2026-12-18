import { randomUuid } from '../../../../../protocol/app-server/random';
import { lazy, Suspense, useCallback, useState } from 'react';
import { Braces, Pencil, Square } from 'lucide-react';
import type { SourceScope, SourceSettings, PythonFunction, PythonOutcome } from '../../../../../protocol/app-server/v100';
import { Button } from '@/components/ui/button';
import { Tabs, TabsList, TabsTab, TabsPanel } from '@/components/ui/tabs';
import { Input } from '@/components/ui/input';
import { useTranslation } from '../../../locale/react';
import { CatalogAlert } from '../../../presentation/catalog/CatalogFeedback';
import { catalogCss as css } from '../../../presentation/catalog/catalogCss';
import { SettingsBackButton } from '../../../presentation/settings/SettingsPageShell';
import { Modal } from '../../../presentation/primitives/Modal';
import { DetailFormSkeleton } from '../../../presentation/primitives/Skeleton';
import { useReadSnapshot } from '../../useReadSnapshot';
import { useNavigationGuard } from '../../settings/forms/guard';
import { AvailabilityDetail } from '../shared/AvailabilityDetail';
import { EnvironmentPanel } from './Environment';
import { Permissions } from './Permissions';
import { Trial } from './Trial';
import { useChecks, warning } from './useChecks';
import type { Focus, Request } from './PythonPage';

const PythonCode = lazy(() => import('./PythonCode'));
const tabs = ['files', 'trial', 'environment', 'permissions'] as const;
type Files = Record<string, string>;
type Package = { revision: string | null; files: Files };
type Props = {
  focus: Focus;
  active: boolean;
  request: Request;
  disabled: boolean;
  source: SourceSettings;
  scope: SourceScope;
  revision?: string;
  refresh: () => void;
  close: () => void;
};
const descriptionLine = (description: string) => (description ? JSON.stringify(description) + '\n' : '');
const starter = (name: string, description = '') => ({
  'server.py':
    descriptionLine(description) +
    `from fastmcp import FastMCP\n\nmcp = FastMCP("${name}")\n\n\n@mcp.tool\ndef greet(name: str) -> str:\n    """Return a greeting."""\n    return f"Hello, {name}!"\n`,
  'requirements.txt': '',
});

export function NameDialog({
  taken,
  submit,
  close,
  module = false,
}: {
  taken: string[];
  submit: (name: string, description: string) => void;
  close: () => void;
  module?: boolean;
}) {
  const tx = useTranslation();
  const [error, setError] = useState(false);
  const title = tx(module ? 'resources:python.module' : 'resources:python.new');
  return (
    <Modal open title={title} onClose={close} closeLabel={tx('workflows:dialog.close')}>
      <form
        className="grid gap-4"
        onSubmit={event => {
          event.preventDefault();
          const data = new FormData(event.currentTarget);
          let name = String(data.get('name')).trim();
          if (module && !name.endsWith('.py')) name += '.py';
          if (!(module ? /^[A-Za-z_]\w*\.py$/ : /^[a-z0-9]+(?:-[a-z0-9]+)*$/).test(name) || taken.includes(name)) {
            setError(true);
            event.currentTarget.querySelector('input')?.focus();
          } else submit(name, String(data.get('description') ?? '').trim());
        }}
      >
        <label className="grid gap-2">
          {tx(module ? 'resources:python.filename' : 'resources:python.directory')}
          <Input
            name="name"
            required
            aria-invalid={error}
            placeholder={module ? /* i18n-raw: module filename */ 'helpers.py' : /* i18n-raw: directory */ 'my-tool'}
            onChange={() => setError(false)}
          />
        </label>
        {!module && (
          <label className="grid gap-2">
            {tx('resources:python.description')}
            <Input name="description" />
          </label>
        )}
        {error && (
          <p role="alert" className="text-destructive-foreground">
            {tx(module ? 'resources:python.badFile' : 'resources:python.badName')}
          </p>
        )}
        <div className="flex justify-end gap-2">
          <Button type="button" variant="outline" onClick={close}>
            {tx('settings:catalog.cancel')}
          </Button>
          <Button type="submit">{tx('resources:python.create')}</Button>
        </div>
      </form>
    </Modal>
  );
}

export function PythonDetail(props: Props) {
  const tx = useTranslation();
  const {
    focus: { name, owner, create },
    active,
    disabled,
    request,
    close,
  } = props;
  const [version, setVersion] = useState(0);
  const initial = useReadSnapshot<Package | string>(
    (signal, publish, previous) => {
      if (previous) return;
      if (create) {
        publish({ revision: null, files: starter(name, props.focus.description) });
        return;
      }
      void request(name, owner, { kind: 'read' }, signal)
        .then(result => {
          if (result.kind === 'package') publish(result);
        })
        .catch(error => publish(String(error)));
    },
    [name, owner, version],
    active && !disabled,
  );
  return (
    <div className="flex-1 overflow-auto px-4 py-6 sm:px-8 sm:py-9">
      {initial && typeof initial !== 'string' ? (
        <Editor key={version} {...props} initial={initial} />
      ) : (
        <div className="mx-auto max-w-3xl">
          <SettingsBackButton label={tx('resources:python.title')} onClick={close} />
          {typeof initial === 'string' || disabled ? (
            <CatalogAlert
              action={
                <Button variant="outline" onClick={() => setVersion(version + 1)}>
                  {tx('resources:refresh')}
                </Button>
              }
            >
              {typeof initial === 'string' ? initial : tx('resources:scope.unavailable')}
            </CatalogAlert>
          ) : (
            <DetailFormSkeleton label={tx('resources:loading')} />
          )}
        </div>
      )}
    </div>
  );
}

function moduleDescription(line: string): string | undefined {
  if (!line.startsWith('"')) return;
  try {
    const value: unknown = JSON.parse(line);
    if (typeof value === 'string' && JSON.stringify(value) === line) return value;
  } catch {
    return;
  }
}

function Editor({ focus, initial, active, request, source, scope, revision, disabled, close, refresh }: Props & { initial: Package }) {
  const tx = useTranslation();
  const { name, owner } = focus;
  const [saved, setSaved] = useState(initial);
  const [files, setFiles] = useState(initial.files);
  const [file, choose] = useState('server.py');
  const [tab, setTab] = useState(focus.tab === 'delete' ? 'files' : (focus.tab ?? 'files'));
  const [editingInfo, setEditingInfo] = useState(false);
  const server = files['server.py'] ?? '';
  const firstLine = server.split('\n', 1)[0];
  // Only rewrite the single-line string literal created by this form.
  const description = moduleDescription(firstLine);
  const [adding, setAdding] = useState(false);
  const [deleting, setDeleting] = useState(focus.tab === 'delete');
  const [error, setError] = useState('');
  const [failure, setFailure] = useState('');
  const [tools, setTools] = useState<PythonFunction[]>();
  const [output, setOutput] = useState<string>();
  const [job, setJob] = useState<{ token?: string; stopping?: boolean; cancelError?: string }>();
  const [statusVersion, bump] = useState(0);
  const [measure, setMeasure] = useState(false);
  const [locked, setLocked] = useState(false);
  const [latest, setLatest] = useState<Package>();
  const dirty = !saved.revision || files !== saved.files;
  const busy = !!job || disabled;
  const { guard, reportSurface } = useNavigationGuard();
  const register = useCallback(
    (element: HTMLDivElement | null) => {
      if (!element || !dirty) return;
      reportSurface(element, true, close);
      return () => reportSurface(element, false);
    },
    [reportSurface, dirty, close],
  );
  const checks = useChecks(files, active && (tab === 'files' || tab === 'trial' || tab === 'permissions'));
  const blocked = !checks?.issues || checks.issues.some(issue => !warning(issue));
  const status = useReadSnapshot<Extract<PythonOutcome, { kind: 'environment' }> | string>(
    (signal, publish) => {
      void request(name, owner, { kind: 'status', measure }, signal)
        .then(result => {
          if (result.kind === 'environment') publish(result);
        })
        .catch(error => publish(String(error)));
    },
    [saved.revision, statusVersion, measure],
    active && !busy && !!saved.revision && (tab === 'environment' || tab === 'trial'),
  );
  const environment = typeof status === 'string' ? undefined : status;
  const change = (key: string, value: string) => {
    setFiles({ ...files, [key]: value });
    setTools(undefined);
    setOutput(undefined);
    setFailure('');
  };
  const raw = (key: string) => {
    if (!Object.hasOwn(files, key)) change(key, '');
    choose(key);
    setTab('files');
  };
  const review = async () => {
    setJob({});
    try {
      const latest = await request(name, owner, { kind: 'read' });
      if (latest.kind === 'package') setLatest(latest);
    } catch (e) {
      setError(String(e));
    } finally {
      setJob(undefined);
    }
  };
  const accept = (keep: boolean) => {
    if (!latest) return;
    setSaved(latest);
    if (!keep) {
      setFiles(latest.files);
      choose('server.py');
    }
    setError('');
    setLocked(false);
    setLatest(undefined);
    setTools(undefined);
    setOutput(undefined);
    refresh();
  };
  const perform = async (
    kind: 'save' | 'inspect' | 'prepare' | 'rebuild' | 'run' | 'delete',
    tool = '',
    args: Record<string, unknown> = {},
  ) => {
    if (busy || locked) return;
    setJob({});
    setError('');
    setOutput(undefined);
    setFailure('');
    let writing = dirty || kind === 'delete';
    try {
      let current = saved.revision;
      if (kind === 'delete') {
        if (!current) return;
        const result = await request(name, owner, { kind, revision: current });
        if (result.kind === 'deleted') {
          refresh();
          close();
        }
        return;
      }
      if (dirty) {
        const result = await request(name, owner, { kind: 'save', files, revision: current });
        if (result.kind !== 'package') return;
        writing = false;
        current = result.revision;
        setSaved(result);
        setFiles(result.files);
        refresh();
      }
      if (kind === 'save' || !current) return;
      const token = randomUuid();
      setJob({ token });
      const result = await request(
        name,
        owner,
        kind === 'run'
          ? { kind, token, revision: current, tool, arguments: args }
          : kind === 'inspect'
            ? { kind, token, revision: current }
            : { kind, token },
      );
      if (result.kind === 'tools') setTools(result.tools);
      if (result.kind === 'output') setOutput(result.output);
      if (result.kind === 'cancelled') setError(tx('resources:python.stopped'));
      bump(value => value + 1);
    } catch (e) {
      if (!writing && (kind === 'run' || kind === 'inspect') && tab === 'trial') setFailure(e instanceof Error ? e.message : String(e));
      else setError(String(e));
      if (writing && saved.revision) setLocked(true);
    } finally {
      setJob(undefined);
    }
  };
  const cancel = async () => {
    if (!job?.token || job.stopping) return;
    const token = job.token;
    setJob({ token, stopping: true });
    try {
      await request(name, owner, { kind: 'cancel', token });
    } catch (e) {
      setJob(current => (current?.token === token ? { token, cancelError: String(e) } : current));
    }
  };
  const policy = { source, scope, revision, name, definitionOwner: owner, family: 'managed_python' as const };
  const load = (
    <div className="grid gap-3">
      <p className={css.muted}>{tx('resources:python.inspectHint')}</p>
      <Button variant="outline" disabled={busy || blocked || locked} onClick={() => perform('inspect')}>
        {tx(dirty ? 'resources:python.saveLoad' : 'resources:python.load')}
      </Button>
    </div>
  );
  const trial = (
    <>
      <div className="flex items-center justify-between">
        <h2 className="text-base font-semibold">{tx('resources:python.trial')}</h2>
        {environment && (
          <span className="text-xs text-muted-foreground">
            {tx(environment.ready ? 'resources:python.ready' : 'resources:python.unready')}
          </span>
        )}
      </div>
      {!tools ? (
        load
      ) : (
        <Trial
          tools={tools}
          busy={busy}
          disabled={blocked || locked}
          run={(tool, args) => void perform('run', tool, args)}
          output={output}
          reset={() => {
            setOutput(undefined);
            setFailure('');
          }}
        />
      )}
    </>
  );
  return (
    <div ref={register} className={tab === 'files' || tab === 'trial' ? 'mx-auto max-w-6xl' : 'mx-auto max-w-3xl'}>
      <SettingsBackButton label={tx('resources:python.title')} disabled={!!job} onClick={() => guard(close)} />
      <header className="my-6 flex flex-wrap items-center gap-3">
        <span className={css.fileTile}>
          <Braces className="size-5" />
        </span>
        <div className="me-auto min-w-0">
          <div className="flex items-center gap-2">
            <h1 className={css.pageTitle + ' wrap-anywhere'}>{name}</h1>
            {(description !== undefined || server.startsWith('from fastmcp import FastMCP')) && (
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={tx('resources:python.editInfo')}
                disabled={busy}
                onClick={() => setEditingInfo(true)}
              >
                <Pencil />
              </Button>
            )}
          </div>
          <span className={css.muted + ' wrap-anywhere'}>
            {tx(owner === 'user' ? 'resources:scope.global' : 'resources:scope.workspace')}
            {description && ' · ' + description}
          </span>
        </div>
        {saved.revision && <AvailabilityDetail {...policy} quick={{ open: false, close: () => {} }} />}
        {job && <span role="status">{tx(job.stopping ? 'resources:python.stopping' : 'resources:python.running')}</span>}
        {job?.token && (
          <Button variant="outline" disabled={job.stopping} onClick={cancel}>
            <Square />
            {tx('resources:python.stop')}
          </Button>
        )}
        <Button disabled={!dirty || busy || locked} onClick={() => perform('save')}>
          {tx('resources:python.save')}
        </Button>
      </header>
      {job?.cancelError && <CatalogAlert>{job.cancelError}</CatalogAlert>}
      {(error || disabled) && (
        <CatalogAlert
          action={
            !job &&
            locked && (
              <Button variant="outline" onClick={review}>
                {tx('resources:refresh')}
              </Button>
            )
          }
        >
          {error || tx('resources:scope.unavailable')}
        </CatalogAlert>
      )}
      <Tabs value={tab} onValueChange={value => setTab(String(value))}>
        <TabsList variant="underline" className="mb-4 w-full justify-start border-b border-border">
          {tabs.map(value => (
            <TabsTab key={value} value={value} disabled={!!job}>
              {tx(`resources:python.${value}`)}
            </TabsTab>
          ))}
        </TabsList>
        {(tab === 'files' || tab === 'trial') && (
          <TabsPanel value={tab}>
            <Suspense fallback={<DetailFormSkeleton label={tx('resources:loading')} />}>
              <PythonCode
                {...{ name, files, file, choose, busy, dirty }}
                change={value => change(file, value)}
                issues={checks?.issues}
                failed={checks?.error}
                add={() => setAdding(true)}
                trial={tab === 'trial' ? trial : undefined}
                failure={failure}
              />
            </Suspense>
          </TabsPanel>
        )}
        <TabsPanel value="environment">
          {typeof status === 'string' && <CatalogAlert>{status}</CatalogAlert>}
          <EnvironmentPanel
            status={environment}
            busy={busy || locked}
            dirty={dirty}
            requirements={files['requirements.txt'] ?? ''}
            change={value => change('requirements.txt', value)}
            raw={() => raw('requirements.txt')}
            prepare={() => void perform(!dirty && environment?.ready ? 'rebuild' : 'prepare')}
            measure={() => setMeasure(true)}
          />
        </TabsPanel>
        <TabsPanel value="permissions">
          {saved.revision && <AvailabilityDetail {...policy} tools={tools} />}
          {!tools && load}
          <div className="mt-6 flex flex-wrap items-center justify-between gap-2">
            <h2 className="text-lg font-semibold">{tx('resources:python.permissions')}</h2>
            <Button variant="ghost" disabled={busy} onClick={() => raw('permissions.toml')}>
              {/* i18n-raw: package filename */ 'permissions.toml'}
            </Button>
          </div>
          <fieldset disabled={busy} className="divide-y divide-border">
            <Permissions text={files['permissions.toml'] ?? ''} change={value => change('permissions.toml', value)} />
          </fieldset>
        </TabsPanel>
      </Tabs>
      {latest && (
        <Modal open title={tx('resources:python.review')} closeLabel={tx('workflows:dialog.close')} onClose={() => setLatest(undefined)}>
          <div className="max-h-80 overflow-auto">
            {Object.entries(latest.files).map(([key, text]) => (
              <details key={key}>
                <summary className="cursor-pointer py-1 font-mono">{key}</summary>
                <pre className="overflow-auto whitespace-pre-wrap font-mono text-[13px]">{text}</pre>
              </details>
            ))}
          </div>
          <p className="my-3 text-sm">{tx('resources:python.reviewHint')}</p>
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="outline" onClick={() => accept(false)}>
              {tx('resources:python.useLatest')}
            </Button>
            <Button onClick={() => accept(true)}>{tx('resources:python.keep')}</Button>
          </div>
        </Modal>
      )}
      {editingInfo && (
        <Modal open title={tx('resources:python.editInfo')} closeLabel={tx('workflows:dialog.close')} onClose={() => setEditingInfo(false)}>
          <form
            className="grid gap-4"
            onSubmit={event => {
              event.preventDefault();
              const text = String(new FormData(event.currentTarget).get('description') ?? '').trim();
              if (text !== (description ?? ''))
                change('server.py', descriptionLine(text) + (description === undefined ? server : server.slice(firstLine.length + 1)));
              setEditingInfo(false);
            }}
          >
            <label className="grid gap-2">
              {tx('resources:python.description')}
              <Input name="description" defaultValue={description} />
            </label>
            <Button type="submit">{tx('resources:python.done')}</Button>
          </form>
        </Modal>
      )}
      {adding && (
        <NameDialog
          module
          taken={Object.keys(files)}
          close={() => setAdding(false)}
          submit={key => {
            raw(key);
            setAdding(false);
          }}
        />
      )}
      <Modal
        open={deleting}
        title={tx('resources:python.confirm', { p0: name })}
        closeLabel={tx('workflows:dialog.close')}
        onClose={() => setDeleting(false)}
      >
        <p>{tx('resources:python.removeHint')}</p>
        <div className="mt-4 flex justify-end gap-2">
          <Button variant="outline" onClick={() => setDeleting(false)}>
            {tx('settings:catalog.cancel')}
          </Button>
          <Button
            variant="destructive"
            disabled={busy}
            onClick={() => {
              setDeleting(false);
              void perform('delete');
            }}
          >
            {tx('resources:python.delete')}
          </Button>
        </div>
      </Modal>
    </div>
  );
}
