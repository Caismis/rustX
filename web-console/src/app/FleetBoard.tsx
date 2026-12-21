import { useState } from 'react';
import type { BoardPage, Fleet, FleetAction } from '../../../protocol/app-server/v101';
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
import { catalogCss } from '../presentation/catalog/catalogCss';
import { useReadSnapshot } from './useReadSnapshot';

type Props = {
  client: AppServerClient;
  fleet: Fleet;
  refresh: number;
  disabled: boolean;
  label: (id: string) => string;
  send: (action: FleetAction) => Promise<boolean>;
};

function History({ client, fleet: { fleet_id } }: Pick<Props, 'client' | 'fleet'>) {
  const tx = useTranslation();
  const [before, page] = useState<string | null>(null);
  const result = useReadSnapshot<BoardPage | { error: string }>((signal, publish) => {
    void client.request({ method: 'fleet/board', params: { fleet_id, before } }, 'fleet_board', undefined, () => !signal.aborted, signal)
      .then(response => publish(response.page), cause => publish({ error: actionError(cause) }));
  }, [client, fleet_id, before]);
  return <>
    {!result ? <Spinner aria-label={tx('sidebar:fleet.board')}/> : 'error' in result ? <p role="alert">{result.error}</p> : <>
      {!result.posts.length && <p>{tx('sidebar:fleet.noPosts')}</p>}
      <ol className={catalogCss.list}>{result.posts.map(post => <li key={post.message_id} className="grid gap-1 py-2">
        <div>{post.sender} · {post.recipients.length ? <code>{post.recipients.map(member => member.session_id).join(', ')}</code> : tx('sidebar:fleet.untargeted')}</div>
        <p className="whitespace-pre-wrap">{post.body}</p>
        {post.files.map(({path, description}, index) => <div key={`${index}:${path}`}><code>{path}</code>{description && <> · {description}</>}</div>)}
        <div className={catalogCss.muted}>{tx('sidebar:fleet.run')} <code>{post.run_id}</code></div>
      </li>)}</ol>
    </>}
    <div className={catalogCss.controlsLeft}>
      {before && <Button variant="outline" onClick={() => page(null)}>{tx('sidebar:fleet.latest')}</Button>}
      {result && 'before' in result && result.before && <Button variant="outline" onClick={() => page(result.before ?? null)}>{tx('sidebar:fleet.older')}</Button>}
    </div>
  </>;
}

export function FleetBoard({ client, fleet, refresh, disabled, label, send }: Props) {
  const tx = useTranslation();
  const [open, expand] = useState(false);
  const [body, edit] = useState('');
  const invalidPath = (path: string) => !/^(?:\/|[a-z]:[\\/]|\\\\)/i.test(path);
  const [files, setFiles] = useState<{id: string; path: string; description: string}[]>([]);
  const [mode, target] = useState('untargeted');
  const [selected, select] = useState<string[]>([]);
  const { fleet_id, run_id, members } = fleet;
  const ids = members.map(member => member.membership_id).filter(id => selected.includes(id));
  return <div className="grid gap-3">
    <Button className="justify-self-start" variant="outline" aria-expanded={open} onClick={() => expand(!open)}>{tx('sidebar:fleet.board')}</Button>
    {open && <>
      {run_id && !fleet.closing ? <form className="grid gap-3" onSubmit={async event => {
        event.preventDefault();
        if (files.some(file => invalidPath(file.path))) return;
        const posted = await send({ kind: 'post', fleet_id, run_id, body, files: files.map(({path, description}) => ({path, description: description.trim() || null})), target: mode === 'all'
          ? { kind: 'all' } : { kind: 'members', membership_ids: mode === 'selected' ? ids : [] } });
        if (posted) { edit(''); setFiles([]); }
      }}>
        <p className={catalogCss.muted}>{tx('sidebar:fleet.public')}</p>
        <RadioGroup aria-label={tx('sidebar:fleet.recipients')} className="flex-row flex-wrap" disabled={disabled} value={mode} onValueChange={target}>
          {(['untargeted', 'all', 'selected'] as const).map(value => <label key={value} className="flex items-center gap-2">
            <Radio value={value}/>{tx(`sidebar:fleet.${value}`)}
          </label>)}
        </RadioGroup>
        {mode === 'selected' && members.map(({ membership_id, session_id }) => <label key={membership_id} className="flex items-center gap-2">
          <Checkbox disabled={disabled} checked={ids.includes(membership_id)} onCheckedChange={checked => select(checked ? [...ids, membership_id] : ids.filter(id => id !== membership_id))}/>
          {label(session_id)} <code>{session_id}</code>
        </label>)}
        <label>{tx('sidebar:fleet.message')}<Textarea required disabled={disabled} value={body} onChange={event => edit(event.target.value)}/></label>
        {files.length > 0 && <p className={catalogCss.muted}>{tx('sidebar:fleet.pathWarning')}</p>}
        {files.map(file => <div key={file.id} className="flex flex-wrap items-end gap-2">
          {(['path','description'] as const).map(field => <label key={field} className="min-w-0 flex-auto">{tx(`sidebar:fleet.${field}`)}
            <Input disabled={disabled} required={field === 'path'} aria-invalid={field === 'path' && !!file.path && invalidPath(file.path)} value={file[field]} onChange={event => setFiles(files.map(row => row === file ? {...row, [field]: event.target.value} : row))}/>
            {field === 'path' && file.path && invalidPath(file.path) && <span role="alert">{tx('sidebar:fleet.absolutePath')}</span>}
          </label>)}
          <Button type="button" variant="outline" disabled={disabled} onClick={() => setFiles(files.filter(row => row !== file))}>{tx('sidebar:fleet.removeFile')}</Button>
        </div>)}
        <Button type="button" className="justify-self-start" variant="outline" disabled={disabled || files.length >= 16} onClick={() => setFiles([...files, {id: randomUuid(), path: '', description: ''}])}>{tx('sidebar:fleet.addFile')}</Button>
        <Button className="justify-self-start" type="submit" disabled={disabled || files.some(file => invalidPath(file.path)) || !body.trim() || (mode === 'selected' && !ids.length)}>{tx('sidebar:fleet.post')}</Button>
      </form> : !fleet.closing && <p>{tx('sidebar:fleet.readOnly')}</p>}
      <History key={refresh} client={client} fleet={fleet}/>
    </>}
  </div>;
}
