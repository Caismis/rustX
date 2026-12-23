import { Fragment, useState } from 'react';
import { FileTextIcon, PaperclipIcon, SendIcon, XIcon } from 'lucide-react';
import type { BoardPage, Fleet, FleetAction } from '../../../protocol/app-server/v104';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { randomUuid } from '../../../protocol/app-server/random';
import { Checkbox } from '@/components/ui/checkbox';
import { Radio, RadioGroup } from '@/components/ui/radio-group';
import { Spinner } from '@/components/ui/spinner';
import { Textarea } from '@/components/ui/textarea';
import { actionError } from '../bindings/action-error';
import type { AppServerClient } from '../client/app-server';
import { useTranslation } from '../locale/react';
import { fleetCss, initials } from './fleetCss';
import { useReadSnapshot } from './useReadSnapshot';

type Props = {
  client: AppServerClient;
  fleet: Fleet;
  refresh: number;
  disabled: boolean;
  active: boolean;
  /** Display name for a membership ID, including departed ones. */
  name: (membershipId: string) => string;
  send: (action: FleetAction) => Promise<boolean>;
};

function History({ client, fleet: { fleet_id }, active }: Pick<Props, 'client' | 'fleet' | 'active'>) {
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
  return <ol className={`${fleetCss.posts} m-0 list-none p-0`} aria-label={tx('sidebar:fleet.board')}>
    {(result.before || before) && <li className="flex justify-center gap-2">
      {result.before && <Button size="sm" variant="outline" onClick={() => page(result.before ?? null)}>{tx('sidebar:fleet.older')}</Button>}
      {before && <Button size="sm" variant="ghost" onClick={() => page(null)}>{tx('sidebar:fleet.latest')}</Button>}
    </li>}
    {!posts.length && <li className="py-10 text-center text-muted-foreground">{tx('sidebar:fleet.noPosts')}</li>}
    {posts.map((post, index) => {
      const user = post.sender.kind === 'user';
      const author = post.sender.kind === 'user' ? tx('sidebar:fleet.user') : post.sender.name;
      return <Fragment key={post.message_id}>
        {posts[index - 1]?.run_id !== post.run_id && <li className={fleetCss.runDivider} aria-hidden="true">
          <span>{tx('sidebar:fleet.run')} <code>{post.run_id}</code></span>
        </li>}
        <li>
          <article className={fleetCss.post} aria-label={author}>
            <span className={user ? fleetCss.userAvatar : fleetCss.avatar} aria-hidden="true">{initials(author)}</span>
            <div className={fleetCss.postBody}>
              <div className={fleetCss.postHead}>
                <span className="font-semibold text-foreground">{author}</span>
                <span>→</span>
                {post.recipients.length ? post.recipients.map(member => <Badge key={member.membership_id} variant="secondary" data-member-session={member.session_id}>{post.recipient_names[member.membership_id]}</Badge>)
                  : <Badge variant="outline">{tx('sidebar:fleet.untargeted')}</Badge>}
              </div>
              <p className="m-0 whitespace-pre-wrap wrap-anywhere text-sm leading-6">{post.body}</p>
              {post.files.map(({ path, description }, file) => <div key={`${file}:${path}`} className={fleetCss.file}>
                <FileTextIcon className="size-3.5 flex-none text-muted-foreground" aria-hidden="true"/>
                <code className="min-w-0 wrap-anywhere">{path}</code>
                {description && <span className="min-w-0 text-muted-foreground wrap-anywhere">{description}</span>}
              </div>)}
            </div>
          </article>
        </li>
      </Fragment>;
    })}
  </ol>;
}

export function FleetBoard({ client, fleet, refresh, disabled, active, name, send }: Props) {
  const tx = useTranslation();
  const [body, edit] = useState('');
  const invalidPath = (path: string) => !/^(?:\/|[a-z]:[\\/]|\\\\)/i.test(path);
  const [files, setFiles] = useState<{ id: string; path: string; description: string }[]>([]);
  const [mode, target] = useState('untargeted');
  const [selected, select] = useState<string[]>([]);
  const { fleet_id, run_id, members } = fleet;
  const ids = members.map(member => member.membership_id).filter(id => selected.includes(id));
  const blocked = disabled || files.some(file => invalidPath(file.path)) || !body.trim() || (mode === 'selected' && !ids.length);
  return <>
    <div className={fleetCss.boardScroll}>
      <History key={refresh} client={client} fleet={fleet} active={active}/>
    </div>
    {fleet.closing ? null : run_id ? <form className={fleetCss.composer} aria-label={tx('sidebar:fleet.composer')} onSubmit={async event => {
      event.preventDefault();
      if (blocked) return;
      const posted = await send({ kind: 'post', fleet_id, run_id, body, files: files.map(({ path, description }) => ({ path, description: description.trim() || null })), target: mode === 'all'
        ? { kind: 'all' } : { kind: 'members', membership_ids: mode === 'selected' ? ids : [] } });
      if (posted) { edit(''); setFiles([]); }
    }}>
      <div className={fleetCss.composerBox}>
        <Textarea aria-label={tx('sidebar:fleet.message')} placeholder={tx('sidebar:fleet.messagePlaceholder')} className={fleetCss.composerInput} unstyled
          disabled={disabled} value={body} onChange={event => edit(event.target.value)}/>
        {files.length > 0 && <div className="grid gap-2">
          <p className={fleetCss.hint}>{tx('sidebar:fleet.pathWarning')}</p>
          {files.map(file => <div key={file.id} className="flex flex-wrap items-start gap-2">
            {(['path', 'description'] as const).map(field => <label key={field} className="grid min-w-0 flex-[1_1_12rem] gap-1 text-xs">{tx(`sidebar:fleet.${field}`)}
              <Input size="sm" disabled={disabled} required={field === 'path'} aria-invalid={field === 'path' && !!file.path && invalidPath(file.path)} value={file[field]}
                onChange={event => setFiles(files.map(row => row === file ? { ...row, [field]: event.target.value } : row))}/>
              {field === 'path' && file.path && invalidPath(file.path) && <span role="alert" className="text-destructive-foreground">{tx('sidebar:fleet.absolutePath')}</span>}
            </label>)}
            <Button type="button" size="icon-sm" variant="ghost" className="mt-5" aria-label={tx('sidebar:fleet.removeFile')} disabled={disabled}
              onClick={() => setFiles(files.filter(row => row !== file))}><XIcon aria-hidden="true"/></Button>
          </div>)}
        </div>}
        {mode === 'selected' && <div className="flex flex-wrap gap-x-4 gap-y-1.5">{members.map(({ membership_id, session_id }) => <label key={membership_id} className="flex min-w-0 items-center gap-2 text-[13px]">
          <Checkbox disabled={disabled} checked={ids.includes(membership_id)} onCheckedChange={checked => select(checked ? [...ids, membership_id] : ids.filter(id => id !== membership_id))}/>
          <span className="truncate">{name(membership_id)}</span> <code className="text-xs text-muted-foreground">{session_id}</code>
        </label>)}</div>}
        <div className={fleetCss.composerFoot}>
          <RadioGroup aria-label={tx('sidebar:fleet.recipients')} className="flex-row flex-wrap gap-x-3 gap-y-1 me-auto" disabled={disabled} value={mode} onValueChange={target}>
            {(['untargeted', 'all', 'selected'] as const).map(value => <label key={value} className="flex items-center gap-1.5 text-[13px]">
              <Radio value={value}/>{tx(`sidebar:fleet.${value}`)}
            </label>)}
          </RadioGroup>
          <Button type="button" size="sm" variant="ghost" disabled={disabled || files.length >= 16} onClick={() => setFiles([...files, { id: randomUuid(), path: '', description: '' }])}>
            <PaperclipIcon aria-hidden="true"/>{tx('sidebar:fleet.addFile')}
          </Button>
          <Button type="submit" size="sm" disabled={blocked}><SendIcon aria-hidden="true"/>{tx('sidebar:fleet.post')}</Button>
        </div>
      </div>
      <p className={`${fleetCss.hint} mt-2`}>{tx('sidebar:fleet.public')}</p>
    </form> : <p className={`${fleetCss.composer} ${fleetCss.hint} text-center`}>{tx('sidebar:fleet.readOnly')}</p>}
  </>;
}
