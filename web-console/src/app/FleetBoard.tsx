import { Fragment, useState } from 'react';
import { CheckIcon, CopyIcon, FileTextIcon, ListTodoIcon, PaperclipIcon, PlayIcon, SendIcon, XIcon } from 'lucide-react';
import type { BoardPage, Fleet, FleetAction, FleetTask } from '../../../protocol/app-server/v104';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { randomUuid } from '../../../protocol/app-server/random';
import { Spinner } from '@/components/ui/spinner';
import { Textarea } from '@/components/ui/textarea';
import { actionError } from '../bindings/action-error';
import type { AppServerClient } from '../client/app-server';
import { useTranslation } from '../locale/react';
import { StateDot } from '../presentation/primitives/StateDot';
import { useCopyFeedback } from '../presentation/primitives/use-copy-feedback';
import type { Activity } from './FleetCard';
import { FleetSegments } from './FleetSegments';
import { fleetCss, initials } from './fleetCss';
import { useReadSnapshot } from './useReadSnapshot';

type Props = {
  client: AppServerClient;
  fleet: Fleet;
  refresh: number;
  disabled: boolean;
  active: boolean;
  activities: Record<string, Activity>;
  tasks?: readonly FleetTask[];
  /** Text placed in the composer, for example by Ask on Board. The key replaces the draft once. */
  prefill?: { key: number; body: string; recipient?: string };
  /** Display name for a membership ID, including departed ones. */
  name: (membershipId: string) => string;
  send: (action: FleetAction) => Promise<boolean>;
  start: () => void;
  addMembers: () => void;
  openTask: (task: FleetTask) => void;
};
type Mode = 'untargeted' | 'all' | 'selected';

/** Post text with each known task ID shown as its title. */
function PostText({ body, tasks, openTask }: { body: string; tasks?: readonly FleetTask[]; openTask: Props['openTask'] }) {
  const known = tasks?.filter(task => body.includes(task.task_id)) ?? [];
  if (!known.length) return <>{body}</>;
  const byId = new Map(known.map(task => [task.task_id, task]));
  const pattern = new RegExp(`(${known.map(task => task.task_id.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|')})`);
  return <>{body.split(pattern).map((part, index) => {
    const task = byId.get(part);
    return task ? <button key={index} type="button" className={fleetCss.taskChip} onClick={() => openTask(task)}>
      <ListTodoIcon className="size-3.5" aria-hidden="true"/>{task.title}
    </button> : <Fragment key={index}>{part}</Fragment>;
  })}</>;
}

function FilePath({ path, description }: { path: string; description?: string | null }) {
  const tx = useTranslation();
  const { copied, onCopy } = useCopyFeedback(path);
  return <div className={fleetCss.file}>
    <FileTextIcon className="size-3.5 flex-none text-muted-foreground" aria-hidden="true"/>
    <code className="min-w-0 wrap-anywhere">{path}</code>
    {description && <span className="min-w-0 text-muted-foreground wrap-anywhere">{description}</span>}
    <Button size="icon-xs" variant="ghost" aria-label={copied ? tx('sidebar:fleet.copied') : tx('sidebar:fleet.copyPath')} title={tx('sidebar:fleet.copyPath')} onClick={onCopy}>
      {copied ? <CheckIcon aria-hidden="true"/> : <CopyIcon aria-hidden="true"/>}
    </Button>
  </div>;
}

function History({ client, fleet: { fleet_id, run_id }, active, tasks, openTask }: Pick<Props, 'client' | 'fleet' | 'active' | 'tasks' | 'openTask'>) {
  const tx = useTranslation();
  const [before, page] = useState<string | null>(null);
  const result = useReadSnapshot<BoardPage | { error: string }>((signal, publish) => {
    void client.request({ method: 'fleet/board', params: { fleet_id, before } }, 'fleet_board', undefined, () => !signal.aborted, signal)
      .then(response => publish(response.page), cause => publish({ error: actionError(cause) }));
  }, [client, fleet_id, before], active);
  if (!result) return <Spinner className="mx-auto" aria-label={tx('sidebar:fleet.board')}/>;
  if ('error' in result) return <p role="alert" className="m-0 text-center text-destructive-foreground">{result.error}</p>;
  // Pages arrive newest first; the Board reads top to bottom like a conversation.
  const posts = [...result.posts].reverse();
  if (!posts.length && !before) return <p className="m-0 py-10 text-center text-muted-foreground">{tx('sidebar:fleet.noPosts')}</p>;
  return <ol className={`${fleetCss.posts} m-0 list-none p-0`} aria-label={tx('sidebar:fleet.board')}>
    {(result.before || before) && <li className="flex justify-center gap-2">
      {result.before && <Button size="sm" variant="outline" onClick={() => page(result.before ?? null)}>{tx('sidebar:fleet.older')}</Button>}
      {before && <Button size="sm" variant="ghost" onClick={() => page(null)}>{tx('sidebar:fleet.latest')}</Button>}
    </li>}
    {posts.map((post, index) => {
      const user = post.sender.kind === 'user';
      const author = post.sender.kind === 'user' ? tx('sidebar:fleet.user') : post.sender.name;
      return <Fragment key={post.message_id}>
        {posts[index - 1]?.run_id !== post.run_id && <li className={fleetCss.runDivider}>
          <span>{post.run_id === run_id ? tx('sidebar:fleet.currentRun') : tx('sidebar:fleet.earlierRun')}</span>
        </li>}
        <li>
          <article className={fleetCss.post} aria-label={author}>
            <span className={user ? fleetCss.userAvatar : fleetCss.avatar} aria-hidden="true">{initials(author)}</span>
            <div className={fleetCss.postBody}>
              <div className={fleetCss.postHead}>
                <span className="font-semibold text-foreground">{author}</span>
                {post.recipients.length ? <>
                  <span aria-hidden="true">→</span>
                  {post.recipients.map(member => <Badge key={member.membership_id} variant="secondary" data-member-session={member.session_id}>{post.recipient_names[member.membership_id]}</Badge>)}
                </> : <Badge variant="outline">{tx('sidebar:fleet.untargeted')}</Badge>}
              </div>
              <p className="m-0 whitespace-pre-wrap wrap-anywhere text-sm leading-6"><PostText body={post.body} tasks={tasks} openTask={openTask}/></p>
              {post.files.map(({ path, description }, file) => <FilePath key={`${file}:${path}`} path={path} description={description}/>)}
            </div>
          </article>
        </li>
      </Fragment>;
    })}
  </ol>;
}

function Composer({ fleet, disabled, activities, prefill, name, send }: Pick<Props, 'fleet' | 'disabled' | 'activities' | 'prefill' | 'name' | 'send'>) {
  const tx = useTranslation();
  const [body, edit] = useState(prefill?.body ?? '');
  const invalidPath = (path: string) => !/^(?:\/|[a-z]:[\\/]|\\\\)/i.test(path);
  const [files, setFiles] = useState<{ id: string; path: string; description: string }[]>([]);
  const [mode, target] = useState<Mode>(prefill?.recipient ? 'selected' : 'untargeted');
  const [selected, select] = useState<string[]>(prefill?.recipient ? [prefill.recipient] : []);
  const { fleet_id, run_id, members } = fleet;
  const ids = members.map(member => member.membership_id).filter(id => selected.includes(id));
  const blocked = disabled || files.some(file => invalidPath(file.path)) || !body.trim() || (mode === 'selected' && !ids.length);
  const summary = mode === 'untargeted' ? tx('sidebar:fleet.summaryBoard')
    : mode === 'all' ? tx('sidebar:fleet.summaryAll', { count: members.length })
    : ids.length ? tx('sidebar:fleet.summarySelected', { names: ids.map(name).join(', ') }) : tx('sidebar:fleet.summaryNone');
  async function submit() {
    if (blocked || !run_id) return;
    const posted = await send({ kind: 'post', fleet_id, run_id, body, files: files.map(({ path, description }) => ({ path, description: description.trim() || null })), target: mode === 'all'
      ? { kind: 'all' } : { kind: 'members', membership_ids: mode === 'selected' ? ids : [] } });
    if (posted) { edit(''); setFiles([]); }
  }
  return <form className={fleetCss.composer} aria-label={tx('sidebar:fleet.composer')} onSubmit={event => { event.preventDefault(); void submit(); }}>
    <div className={fleetCss.composerBox}>
      <div className="flex flex-wrap items-center gap-2">
        <FleetSegments label={tx('sidebar:fleet.recipients')} value={mode} onChange={target} disabled={disabled} options={[
          { value: 'untargeted', label: tx('sidebar:fleet.untargeted') },
          { value: 'all', label: tx('sidebar:fleet.all') },
          { value: 'selected', label: tx('sidebar:fleet.selected') },
        ]}/>
      </div>
      {mode === 'selected' && <div className="flex flex-wrap gap-1.5" role="group" aria-label={tx('sidebar:fleet.recipients')}>{members.map(({ membership_id }) => {
        const on = ids.includes(membership_id);
        return <button key={membership_id} type="button" className={fleetCss.recipient} aria-pressed={on} disabled={disabled}
          onClick={() => select(on ? ids.filter(id => id !== membership_id) : [...ids, membership_id])}>
          <StateDot state={activities[membership_id]?.tone ?? 'idle'} size={8}/>
          <span className="truncate">{name(membership_id)}</span>
        </button>;
      })}</div>}
      <Textarea aria-label={tx('sidebar:fleet.message')} placeholder={tx('sidebar:fleet.messagePlaceholder')} className={fleetCss.composerInput} unstyled
        disabled={disabled} value={body} onChange={event => edit(event.target.value)}
        onKeyDown={event => {
          if (event.key === 'Enter' && (event.ctrlKey || event.metaKey) && !event.nativeEvent.isComposing) { event.preventDefault(); void submit(); }
        }}/>
      {files.length > 0 && <div className="grid gap-2">
        {files.map(file => <div key={file.id} className="flex flex-wrap items-start gap-2">
          {(['path', 'description'] as const).map(field => <label key={field} className="grid min-w-0 flex-[1_1_12rem] gap-1 text-xs">{tx(`sidebar:fleet.${field}`)}
            <Input size="sm" disabled={disabled} required={field === 'path'} aria-invalid={field === 'path' && !!file.path && invalidPath(file.path)} value={file[field]}
              className={field === 'path' ? 'font-mono' : undefined}
              onChange={event => setFiles(files.map(row => row === file ? { ...row, [field]: event.target.value } : row))}/>
            {field === 'path' && file.path && invalidPath(file.path) && <span role="alert" className="text-destructive-foreground">{tx('sidebar:fleet.absolutePath')}</span>}
          </label>)}
          <Button type="button" size="icon-sm" variant="ghost" className="mt-5" aria-label={tx('sidebar:fleet.removeFile')} disabled={disabled}
            onClick={() => setFiles(files.filter(row => row !== file))}><XIcon aria-hidden="true"/></Button>
        </div>)}
        <p className={fleetCss.hint}>{tx('sidebar:fleet.pathWarning')}</p>
      </div>}
      <div className={fleetCss.composerFoot}>
        <Button type="button" size="sm" variant="ghost" disabled={disabled || files.length >= 16} onClick={() => setFiles([...files, { id: randomUuid(), path: '', description: '' }])}>
          <PaperclipIcon aria-hidden="true"/>{tx('sidebar:fleet.addFile')}
        </Button>
        <p className={`${fleetCss.hint} me-auto min-w-0`} aria-live="polite">{summary}</p>
        <Button type="submit" size="sm" disabled={blocked} aria-keyshortcuts="Control+Enter Meta+Enter" title={tx('sidebar:fleet.postShortcut')}>
          <SendIcon aria-hidden="true"/>{tx('sidebar:fleet.post')}
        </Button>
      </div>
    </div>
  </form>;
}

export function FleetBoard(props: Props) {
  const tx = useTranslation();
  const { client, fleet, refresh, disabled, active, tasks, prefill, start, addMembers, openTask } = props;
  return <>
    <div className={fleetCss.boardScroll}>
      <History key={refresh} client={client} fleet={fleet} active={active} tasks={tasks} openTask={openTask}/>
    </div>
    {fleet.closing ? <p className={fleetCss.readOnly}>{tx('sidebar:fleet.closingReadOnly')}</p>
      : !fleet.members.length ? <div className={fleetCss.readOnly}>
        <span>{tx('sidebar:fleet.addBeforePosting')}</span>
        <Button size="sm" variant="outline" disabled={disabled} onClick={addMembers}>{tx('sidebar:fleet.join')}</Button>
      </div>
      : !fleet.run_id ? <div className={fleetCss.readOnly}>
        <span>{tx('sidebar:fleet.readOnly')}</span>
        <Button size="sm" disabled={disabled} onClick={start}><PlayIcon aria-hidden="true"/>{tx('sidebar:fleet.start')}</Button>
      </div>
      : <Composer key={`${fleet.run_id}:${prefill?.key ?? 0}`} {...props}/>}
  </>;
}
