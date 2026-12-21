import { useState } from 'react';
import { fleetWrite } from './fleetWrite';
import type { Fleet, FleetTask, FleetTaskRequest, FleetTaskResult } from '../../../protocol/app-server/v101';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Select, SelectItem, SelectPopup, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Spinner } from '@/components/ui/spinner';
import { Textarea } from '@/components/ui/textarea';
import { actionError } from '../bindings/action-error';
import type { AppServerClient } from '../client/app-server';
import { RpcFailure } from '../client/errors';
import { useTranslation } from '../locale/react';
import { catalogCss } from '../presentation/catalog/catalogCss';
import { useReadSnapshot } from './useReadSnapshot';

type Props = {
  client: AppServerClient;
  fleet: Fleet;
  refresh: number;
  disabled: boolean;
  label: (id: string) => string;
};
type Mutation = { [R in Extract<FleetTaskRequest, {operation_id: string}> as R['kind']]: Omit<R, 'operation_id'> };
type Change = Mutation[keyof Mutation];
type Outcome = {kind: 'saving'} | {kind: 'error'; message: string; retry?: Change} | {kind: 'conflict'; task: FleetTask};

function TaskSnapshot({task, member}: {task: FleetTask; member: (id: string) => string}) {
  const tx = useTranslation();
  return <div className="grid gap-1">
    <h4 className="font-semibold">{task.title}</h4>
    <p className="whitespace-pre-wrap">{task.description}</p>
    <p>{tx(`sidebar:fleet.${task.status === 'pending' ? 'pendingTask' : task.status}`)} · {tx('sidebar:fleet.assignee')} {task.assignee ? member(task.assignee) : tx('sidebar:fleet.unassigned')}</p>
    {task.progress && <p className="whitespace-pre-wrap">{tx('sidebar:fleet.progress')} · {task.progress}</p>}
    <div className={catalogCss.muted}>{tx('sidebar:fleet.creator')} {member(task.creator)} · <code>{task.task_id}</code></div>
    <div className={catalogCss.muted}>{tx('sidebar:fleet.revision')} {task.revision} · {tx('sidebar:fleet.created')} {new Date(task.created_at).toLocaleString()} · {tx('sidebar:fleet.updated')} {new Date(task.updated_at).toLocaleString()}</div>
  </div>;
}

function editable(task: FleetTask) {
  return task.status === 'pending' || task.status === 'in_progress';
}

function TaskEditor({client, fleet, disabled, label, task, changed}: Omit<Props, 'refresh'> & {task?: FleetTask; changed: () => void}) {
  const tx = useTranslation();
  const [draft, edit] = useState<{title: string; description: string; revision?: number}>();
  const [assignee, select] = useState<string>();
  const [outcome, report] = useState<Outcome>();
  const [received, setReceived] = useState<FleetTask>();
  const current = received && task && received.revision > task.revision ? received : task;
  const latest = outcome?.kind === 'conflict' && current && outcome.task.revision > current.revision ? outcome.task : current;
  const conflict = latest && outcome?.kind !== 'saving' && !(outcome?.kind === 'error' && outcome.retry) && (outcome?.kind === 'conflict' || (draft && draft.revision !== latest.revision));
  const locked = disabled || outcome?.kind === 'saving' || (outcome?.kind === 'error' && !!outcome.retry);
  const fields = draft ?? {title: current?.title ?? '', description: current?.description ?? '', revision: current?.revision};
  const members = fleet.members.map(({membership_id, session_id}) => ({value: membership_id, label: `${label(session_id)} · ${session_id}`}));
  const member = (id: string) => members.find(row => row.value === id)?.label ?? id;
  const target = members.find(row => row.value === assignee)?.value;
  async function write(request: Change) {
    report({kind: 'saving'});
    try {
      const fleet_id = fleet.fleet_id;
      const {result} = await fleetWrite(client, {fleet_id, request}, operation_id =>
        client.request({method: 'fleet/task', params: {fleet_id, request: {...request, operation_id}}}, 'fleet_task'));
      if (result.kind === 'conflict') { report(result); return; }
      if (result.kind !== 'task') throw new Error(tx('sidebar:fleet.unavailable'));
      setReceived(result.task);
      if (request.kind === 'edit' || request.kind === 'create') edit(undefined);
      select(undefined);
      report(undefined);
      changed();
    } catch (cause) {
      report({kind: 'error', message: actionError(cause), retry: cause instanceof RpcFailure ? undefined : request});
    }
  }
  function review(keep: boolean) {
    setReceived(latest);
    edit(keep && draft ? {...draft, revision: latest?.revision} : undefined);
    select(undefined);
    report(undefined);
  }
  const base = current && {task_id: current.task_id, expected_revision: current.revision};
  return <div className="grid gap-3">
    {current && !conflict && <TaskSnapshot task={current} member={member}/>}
    {!task && received && <p role="status">{tx('sidebar:fleet.created')} · <code>{received.task_id}</code></p>}
    {(!current || draft) && <form className="grid gap-2" onSubmit={event => {
      event.preventDefault();
      if (locked || conflict) return;
      const values = {title: fields.title.trim(), description: fields.description};
      void write(base ? {kind: 'edit', ...base, ...values} : {kind: 'create', ...values});
    }}>
      <label>{tx('sidebar:fleet.taskTitle')}<Input required disabled={locked} value={fields.title} onChange={event => edit({...fields, title: event.target.value})}/></label>
      <label>{tx('sidebar:fleet.description')}<Textarea disabled={locked} value={fields.description} onChange={event => edit({...fields, description: event.target.value})}/></label>
      <div className={catalogCss.controlsLeft}>
        <Button type="submit" disabled={locked || !!conflict || !draft || !fields.title.trim()}>{current ? tx('sidebar:fleet.saveTask') : tx('sidebar:fleet.createTask')}</Button>
        {draft && !conflict && <Button type="button" variant="outline" disabled={locked} onClick={() => edit(undefined)}>{tx('sidebar:fleet.cancel')}</Button>}
      </div>
    </form>}
    {current && base && editable(current) && !conflict && !draft && <div className={catalogCss.controlsLeft}>
      <Button variant="outline" disabled={locked} onClick={() => edit(fields)}>{tx('sidebar:fleet.editTask')}</Button>
      <Select items={members} value={target ?? null} disabled={locked || !members.length} onValueChange={value => select(value ?? undefined)}>
        <SelectTrigger aria-label={tx('sidebar:fleet.assignee')} className="max-w-full"><SelectValue placeholder={tx('sidebar:fleet.assignee')}/></SelectTrigger>
        <SelectPopup>{members.map(row => <SelectItem key={row.value} value={row.value}>{row.label}</SelectItem>)}</SelectPopup>
      </Select>
      <Button variant="outline" disabled={locked || !target || target === current.assignee} onClick={() => target && void write({kind: 'assign', ...base, membership_id: target})}>{current.assignee ? tx('sidebar:fleet.reassign') : tx('sidebar:fleet.assign')}</Button>
      {(['release','complete','cancel'] as const).map(kind => (kind !== 'release' || current.assignee) && <Button key={kind} variant="outline" disabled={locked} onClick={() => void write({kind, ...base})}>
        {tx(`sidebar:fleet.${kind === 'cancel' ? 'cancelTask' : kind}`)}
      </Button>)}
    </div>}
    {outcome?.kind === 'saving' && <Spinner aria-label={tx('sidebar:fleet.saving')}/>}
    {outcome?.kind === 'error' && <div role="alert">{outcome.message} {outcome.retry && <Button variant="outline" disabled={disabled} onClick={() => outcome.retry && void write(outcome.retry)}>{tx('sidebar:fleet.retry')}</Button>}</div>}
    {conflict && latest && <div className="grid gap-2 border-l pl-3">
      <p role="alert">{tx('sidebar:fleet.conflict')}</p>
      <TaskSnapshot task={latest} member={member}/>
      <div className={catalogCss.controlsLeft}>
        <Button variant="outline" onClick={() => review(false)}>{tx('sidebar:fleet.useLatest')}</Button>
        {draft && editable(latest) && <Button variant="outline" onClick={() => review(true)}>{tx('sidebar:fleet.keepDraft')}</Button>}
      </div>
    </div>}
  </div>;
}

export function FleetTasks(props: Props) {
  const tx = useTranslation();
  const {client, fleet: {fleet_id}, refresh} = props;
  const [open, expand] = useState(false);
  const [taskId, inspect] = useState('');
  const [pages, page] = useState<string[]>([]);
  const [version, reload] = useState(0);
  const after = pages.at(-1) ?? null;
  type Page = Extract<FleetTaskResult, {kind:'list'}>;
  const result = useReadSnapshot<{page?: Page; error?: string}>((signal, publish, previous) => {
    const request: FleetTaskRequest = taskId ? {kind:'inspect', task_id:taskId} : {kind:'list', after};
    void client.request({method: 'fleet/task', params: {fleet_id, request}}, 'fleet_task', undefined, () => !signal.aborted, signal)
      .then(({result}) => publish({page: result.kind === 'list' ? result : {kind:'list', tasks:[result.task]}}), cause => publish({page: previous?.page, error: actionError(cause)}));
  }, [client, fleet_id, after, taskId], open, `${refresh}:${version}`);
  const next = result?.page?.next_after;
  const changed = () => reload(value => value + 1);
  return <div className="grid gap-3">
    <Button className="justify-self-start" variant="outline" aria-expanded={open} onClick={() => expand(!open)}>{tx('sidebar:fleet.tasks')}</Button>
    <div hidden={!open}>
      <p className={catalogCss.muted}>{tx('sidebar:fleet.taskHint')}</p>
      <TaskEditor {...props} changed={changed}/>
      <form className="my-3 flex flex-wrap items-end gap-2" onSubmit={event => {
        event.preventDefault();
        inspect(String(new FormData(event.currentTarget).get('task')).trim());
        changed();
      }}>
        <label>{tx('sidebar:fleet.taskId')}<Input name="task" required/></label>
        <Button variant="outline" type="submit">{tx('sidebar:fleet.inspect')}</Button>
        {taskId && <Button variant="outline" type="reset" onClick={() => inspect('')}>{tx('sidebar:fleet.allTasks')}</Button>}
      </form>
      {!result && <Spinner aria-label={tx('sidebar:fleet.tasks')}/>}
      {result?.error && <p role="alert">{result.error}</p>}
      {result?.page && <>
        {!result.page.tasks.length && <p>{tx('sidebar:fleet.noTasks')}</p>}
        <ul className={catalogCss.list}>{result.page.tasks.map(task => <li key={task.task_id} className="py-3">
          <TaskEditor {...props} disabled={props.disabled || !!result.error} task={task} changed={changed}/>
        </li>)}</ul>
        <div className={catalogCss.controlsLeft}>
          {!taskId && after && <Button variant="outline" onClick={() => page(pages.slice(0,-1))}>{tx('sidebar:fleet.previous')}</Button>}
          {next && <Button variant="outline" onClick={() => page([...pages, next])}>{tx('sidebar:fleet.next')}</Button>}
        </div>
      </>}
    </div>
  </div>;
}
