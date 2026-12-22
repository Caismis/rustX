import { useRef, useState } from 'react';
import { PlusIcon } from 'lucide-react';
import { fleetWrite } from './fleetWrite';
import type { Fleet, FleetTask, FleetTaskRequest, FleetTaskResult, FleetTaskStatus } from '../../../protocol/app-server/v103';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Drawer, DrawerDescription, DrawerFooter, DrawerHeader, DrawerPanel, DrawerPopup, DrawerTitle } from '@/components/ui/drawer';
import { Input } from '@/components/ui/input';
import { Select, SelectItem, SelectPopup, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Spinner } from '@/components/ui/spinner';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { Textarea } from '@/components/ui/textarea';
import { actionError } from '../bindings/action-error';
import type { AppServerClient } from '../client/app-server';
import { RpcFailure } from '../client/errors';
import { useTranslation } from '../locale/react';
import { fleetCss } from './fleetCss';
import { useReadSnapshot } from './useReadSnapshot';

type Props = {
  client: AppServerClient;
  fleet: Fleet;
  refresh: number;
  disabled: boolean;
  active: boolean;
  /** Display name for a membership ID, including departed ones. */
  name: (membershipId: string) => string;
};
type Mutation = { [R in Extract<FleetTaskRequest, { operation_id: string }> as R['kind']]: Omit<R, 'operation_id'> };
type Change = Mutation[keyof Mutation];
type Outcome = { kind: 'saving' } | { kind: 'error'; message: string; retry?: Change } | { kind: 'conflict'; task: FleetTask };
type Translate = ReturnType<typeof useTranslation>;

const statusVariant: Record<FleetTaskStatus, 'secondary' | 'info' | 'success' | 'outline'> = {
  pending: 'secondary', in_progress: 'info', completed: 'success', cancelled: 'outline',
};
const statusLabel = (tx: Translate, status: FleetTaskStatus) => tx(`sidebar:fleet.${status === 'pending' ? 'pendingTask' : status}`);
const when = (time: number) => new Date(time).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });

function editable(task: FleetTask) {
  return task.status === 'pending' || task.status === 'in_progress';
}

function newer(a?: FleetTask, b?: FleetTask) {
  return a && b && b.revision > a.revision ? b : a ?? b;
}

function TaskSnapshot({ task, member }: { task: FleetTask; member: (id: string) => string }) {
  const tx = useTranslation();
  return <div className="grid min-w-0 gap-3">
    <div className="flex flex-wrap items-center gap-2">
      <Badge variant={statusVariant[task.status]}>{statusLabel(tx, task.status)}</Badge>
      <span className="text-[13px]">{tx('sidebar:fleet.assignee')} {task.assignee ? member(task.assignee) : tx('sidebar:fleet.unassigned')}</span>
    </div>
    <h4 className="m-0 text-sm font-semibold wrap-anywhere">{task.title}</h4>
    {task.description && <p className="m-0 whitespace-pre-wrap wrap-anywhere text-[13px]">{task.description}</p>}
    {task.progress && <div className="grid gap-1 rounded-lg bg-muted/50 p-3">
      <span className={fleetCss.sectionTitle}>{tx('sidebar:fleet.progress')}</span>
      <p className="m-0 whitespace-pre-wrap wrap-anywhere text-[13px]">{task.progress}</p>
    </div>}
    <dl className={fleetCss.facts}>
      <dt>{tx('sidebar:fleet.creator')}</dt><dd>{member(task.creator)}</dd>
      <dt>{tx('sidebar:fleet.revision')}</dt><dd>{task.revision}</dd>
      <dt>{tx('sidebar:fleet.created')}</dt><dd>{when(task.created_at)}</dd>
      <dt>{tx('sidebar:fleet.updated')}</dt><dd>{when(task.updated_at)}</dd>
    </dl>
  </div>;
}

function TaskEditor({ client, fleet, disabled, name, task, changed, created }: Omit<Props, 'refresh' | 'active'> & {
  task?: FleetTask; changed: () => void; created: (task: FleetTask) => void;
}) {
  const tx = useTranslation();
  const [draft, edit] = useState<{ title: string; description: string; revision?: number }>();
  const [assignee, select] = useState<string>();
  const [outcome, report] = useState<Outcome>();
  const [received, setReceived] = useState<FleetTask>();
  const current = newer(task, received);
  const latest = outcome?.kind === 'conflict' ? newer(current, outcome.task) : current;
  const conflict = latest && outcome?.kind !== 'saving' && !(outcome?.kind === 'error' && outcome.retry) && (outcome?.kind === 'conflict' || (draft && draft.revision !== latest.revision));
  const locked = disabled || outcome?.kind === 'saving' || (outcome?.kind === 'error' && !!outcome.retry);
  const fields = draft ?? { title: current?.title ?? '', description: current?.description ?? '', revision: current?.revision };
  const members = fleet.members.map(({ membership_id, session_id }) => ({ value: membership_id, label: `${name(membership_id)} · ${session_id}` }));
  const member = (id: string) => id === 'user' ? tx('sidebar:fleet.user') : name(id);
  const target = members.find(row => row.value === assignee)?.value;
  async function write(request: Change) {
    report({ kind: 'saving' });
    try {
      const fleet_id = fleet.fleet_id;
      const { result } = await fleetWrite(client, { fleet_id, request }, operation_id =>
        client.request({ method: 'fleet/task', params: { fleet_id, request: { ...request, operation_id } } }, 'fleet_task'));
      if (result.kind === 'conflict') { report(result); return; }
      if (result.kind !== 'task') throw new Error(tx('sidebar:fleet.unavailable'));
      setReceived(result.task);
      if (request.kind === 'edit' || request.kind === 'create') edit(undefined);
      select(undefined);
      report(undefined);
      changed();
      if (request.kind === 'create') created(result.task);
    } catch (cause) {
      report({ kind: 'error', message: actionError(cause), retry: cause instanceof RpcFailure && cause.error.data?.kind === 'fleet_task_rejected' ? undefined : request });
    }
  }
  function review(keep: boolean) {
    setReceived(latest);
    edit(keep && draft ? { ...draft, revision: latest?.revision } : undefined);
    select(undefined);
    report(undefined);
    changed();
  }
  const base = current && { task_id: current.task_id, expected_revision: current.revision };
  const open = current && base && editable(current) && !conflict;
  return <>
    <DrawerHeader className="pe-12">
      <DrawerTitle className="wrap-anywhere">{current ? current.title : tx('sidebar:fleet.newTask')}</DrawerTitle>
      <DrawerDescription>{current ? <><code>{current.task_id}</code> · {tx('sidebar:fleet.revision')} {current.revision}</> : tx('sidebar:fleet.taskHint')}</DrawerDescription>
    </DrawerHeader>
    <DrawerPanel className="grid content-start gap-5">
      {conflict && latest && <Alert variant="warning">
        <AlertTitle>{tx('sidebar:fleet.conflict')}</AlertTitle>
        <AlertDescription className="grid gap-3">
          <div className={fleetCss.diff}>
            {draft && <div className={fleetCss.diffSide}>
              <span className={fleetCss.sectionTitle}>{tx('sidebar:fleet.yourDraft')}</span>
              <span className="font-medium wrap-anywhere">{draft.title}</span>
              {draft.description && <span className="whitespace-pre-wrap wrap-anywhere text-muted-foreground">{draft.description}</span>}
            </div>}
            <div className={`${fleetCss.diffSide} ${draft ? '' : 'sm:col-span-2'}`}>
              <span className={fleetCss.sectionTitle}>{tx('sidebar:fleet.latestVersion', { revision: latest.revision })}</span>
              <TaskSnapshot task={latest} member={member}/>
            </div>
          </div>
          <div className="flex flex-wrap gap-2">
            <Button size="sm" variant="outline" onClick={() => review(false)}>{tx('sidebar:fleet.useLatest')}</Button>
            {draft && editable(latest) && <Button size="sm" variant="outline" onClick={() => review(true)}>{tx('sidebar:fleet.keepDraft')}</Button>}
          </div>
        </AlertDescription>
      </Alert>}
      {current && !conflict && !draft && <TaskSnapshot task={current} member={member}/>}
      {(!current || draft) && <form id="fleet-task-form" className="grid gap-3" onSubmit={event => {
        event.preventDefault();
        if (locked || conflict) return;
        const values = { title: fields.title.trim(), description: fields.description };
        void write(base ? { kind: 'edit', ...base, ...values } : { kind: 'create', ...values });
      }}>
        <label className="grid gap-1">{tx('sidebar:fleet.taskTitle')}<Input required disabled={locked} value={fields.title} onChange={event => edit({ ...fields, title: event.target.value })}/></label>
        <label className="grid gap-1">{tx('sidebar:fleet.description')}<Textarea disabled={locked} value={fields.description} onChange={event => edit({ ...fields, description: event.target.value })}/></label>
      </form>}
      {open && !draft && <section className={fleetCss.section} aria-label={tx('sidebar:fleet.assignee')}>
        <h3 className={fleetCss.sectionTitle}>{tx('sidebar:fleet.assignee')}</h3>
        <div className="flex flex-wrap items-center gap-2">
          <Select items={members} value={target ?? null} disabled={locked || !members.length} onValueChange={value => select(value ?? undefined)}>
            <SelectTrigger aria-label={tx('sidebar:fleet.assignee')} className="min-w-0 flex-[1_1_12rem]"><SelectValue placeholder={current.assignee ? member(current.assignee) : tx('sidebar:fleet.unassigned')}/></SelectTrigger>
            <SelectPopup>{members.map(row => <SelectItem key={row.value} value={row.value}>{row.label}</SelectItem>)}</SelectPopup>
          </Select>
          <Button variant="outline" disabled={locked || !target || target === current.assignee} onClick={() => target && void write({ kind: 'assign', ...base, membership_id: target })}>{current.assignee ? tx('sidebar:fleet.reassign') : tx('sidebar:fleet.assign')}</Button>
          {current.assignee && <Button variant="ghost" disabled={locked} onClick={() => void write({ kind: 'release', ...base })}>{tx('sidebar:fleet.release')}</Button>}
        </div>
        <p className={fleetCss.hint}>{tx('sidebar:fleet.assignHint', { id: current.task_id })}</p>
      </section>}
      {outcome?.kind === 'saving' && <Spinner aria-label={tx('sidebar:fleet.saving')}/>}
      {outcome?.kind === 'error' && <Alert variant="error">
        <AlertDescription className="flex flex-wrap items-center gap-2">{outcome.message}
          {outcome.retry && <Button size="sm" variant="outline" disabled={disabled} onClick={() => outcome.retry && void write(outcome.retry)}>{tx('sidebar:fleet.retry')}</Button>}
        </AlertDescription>
      </Alert>}
    </DrawerPanel>
    {(!current || draft || open) && <DrawerFooter>
      {(!current || draft) ? <>
        {draft && current && !conflict && <Button type="button" variant="ghost" disabled={locked} onClick={() => edit(undefined)}>{tx('sidebar:fleet.cancel')}</Button>}
        <Button key="save" type="submit" form="fleet-task-form" disabled={locked || !!conflict || !draft || !fields.title.trim()}>{current ? tx('sidebar:fleet.saveTask') : tx('sidebar:fleet.createTask')}</Button>
      </> : <>
        <Button variant="ghost" disabled={locked} onClick={() => void write({ kind: 'cancel', ...base! })}>{tx('sidebar:fleet.cancelTask')}</Button>
        <Button variant="outline" disabled={locked} onClick={() => edit(fields)}>{tx('sidebar:fleet.editTask')}</Button>
        <Button disabled={locked} onClick={() => void write({ kind: 'complete', ...base! })}>{tx('sidebar:fleet.complete')}</Button>
      </>}
    </DrawerFooter>}
  </>;
}

export function FleetTasks(props: Props) {
  const tx = useTranslation();
  const { client, fleet: { fleet_id }, refresh, active, name } = props;
  const [taskId, inspect] = useState('');
  const [pages, page] = useState<string[]>([]);
  const [version, reload] = useState(0);
  const [selected, choose] = useState<{ task?: FleetTask }>();
  const invoker = useRef<HTMLElement | null>(null);
  const after = pages.at(-1) ?? null;
  type Page = Extract<FleetTaskResult, { kind: 'list' }>;
  const result = useReadSnapshot<{ page?: Page; error?: string }>((signal, publish, previous) => {
    const request: FleetTaskRequest = taskId ? { kind: 'inspect', task_id: taskId } : { kind: 'list', after };
    void client.request({ method: 'fleet/task', params: { fleet_id, request } }, 'fleet_task', undefined, () => !signal.aborted, signal)
      .then(({ result }) => publish({ page: result.kind === 'list' ? result : { kind: 'list', tasks: [result.task] } }), cause => publish({ page: previous?.page, error: actionError(cause) }));
  }, [client, fleet_id, after, taskId], active, `${refresh}:${version}`);
  const next = result?.page?.next_after;
  const changed = () => reload(value => value + 1);
  const listed = selected?.task && result?.page?.tasks.find(task => task.task_id === selected.task!.task_id);
  const detail = newer(selected?.task, listed);
  const member = (id: string) => id === 'user' ? tx('sidebar:fleet.user') : name(id);
  return <div className={fleetCss.scroll}>
    <div className={fleetCss.toolbar}>
      <form className="flex flex-wrap items-center gap-2 me-auto" onSubmit={event => {
        event.preventDefault();
        inspect(String(new FormData(event.currentTarget).get('task')).trim());
        changed();
      }}>
        <Input name="task" required size="sm" className="w-44" aria-label={tx('sidebar:fleet.taskId')} placeholder={tx('sidebar:fleet.taskId')}/>
        <Button size="sm" variant="outline" type="submit">{tx('sidebar:fleet.inspect')}</Button>
        {taskId && <Button size="sm" variant="ghost" type="reset" onClick={() => inspect('')}>{tx('sidebar:fleet.allTasks')}</Button>}
      </form>
      <Button onClick={event => { invoker.current = event.currentTarget; choose({}); }}><PlusIcon aria-hidden="true"/>{tx('sidebar:fleet.newTask')}</Button>
    </div>
    {!result && <Spinner aria-label={tx('sidebar:fleet.tasks')}/>}
    {result?.error && <p role="alert" className="mb-3 text-destructive-foreground">{result.error}</p>}
    {result?.page && <>
      {!result.page.tasks.length ? <p className="py-10 text-center text-muted-foreground">{tx('sidebar:fleet.noTasks')}</p> : <Table aria-label={tx('sidebar:fleet.tasks')}>
        <TableHeader><TableRow>
          <TableHead>{tx('sidebar:fleet.task')}</TableHead>
          <TableHead>{tx('sidebar:fleet.status')}</TableHead>
          <TableHead>{tx('sidebar:fleet.assignee')}</TableHead>
          <TableHead className="max-md:hidden">{tx('sidebar:fleet.creator')}</TableHead>
          <TableHead className="max-md:hidden">{tx('sidebar:fleet.updated')}</TableHead>
        </TableRow></TableHeader>
        <TableBody>{result.page.tasks.map(task => <TableRow key={task.task_id} data-task={task.task_id} className="relative cursor-pointer">
          <TableCell className="max-w-80">
            <button type="button" className={fleetCss.tableTitle} onClick={event => { invoker.current = event.currentTarget; choose({ task }); }}>{task.title}</button>
            <div className="truncate text-xs text-muted-foreground"><code>{task.task_id}</code>{task.progress && <> · {task.progress}</>}</div>
          </TableCell>
          <TableCell><Badge variant={statusVariant[task.status]}>{statusLabel(tx, task.status)}</Badge></TableCell>
          <TableCell className="max-w-48 truncate">{task.assignee ? member(task.assignee) : <span className="text-muted-foreground">{tx('sidebar:fleet.unassigned')}</span>}</TableCell>
          <TableCell className="max-w-40 truncate max-md:hidden">{member(task.creator)}</TableCell>
          <TableCell className="whitespace-nowrap text-xs text-muted-foreground max-md:hidden">{when(task.updated_at)} · {tx('sidebar:fleet.revision')} {task.revision}</TableCell>
        </TableRow>)}</TableBody>
      </Table>}
      <div className="mt-3 flex flex-wrap items-center gap-2">
        {!taskId && after && <Button size="sm" variant="outline" onClick={() => page(pages.slice(0, -1))}>{tx('sidebar:fleet.previous')}</Button>}
        {next && <Button size="sm" variant="outline" onClick={() => page([...pages, next])}>{tx('sidebar:fleet.next')}</Button>}
        <p className={`${fleetCss.hint} ms-auto`}>{tx('sidebar:fleet.taskHint')}</p>
      </div>
    </>}
    <Drawer open={!!selected} onOpenChange={open => { if (!open) choose(undefined); }}>
      <DrawerPopup className="p-0" showCloseButton closeLabel={tx('sidebar:fleet.close')} finalFocus={() => invoker.current ?? false}>
        {selected && <div className={fleetCss.drawer}>
          <TaskEditor key={detail?.task_id ?? 'new'} {...props} disabled={props.disabled || !!result?.error} task={detail}
            changed={changed} created={task => choose(owner => owner === selected ? { task } : owner)}/>
        </div>}
      </DrawerPopup>
    </Drawer>
  </div>;
}
