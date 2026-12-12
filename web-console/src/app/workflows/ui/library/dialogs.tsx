import { useEffect, useState } from 'react';
import { useSelector } from '@xstate/react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { Modal } from '../../../../presentation/primitives/Modal';
import { useTranslation } from '../../../../locale/react';
import type { WorkflowFileDocument } from '../../../../../../protocol/app-server/v90';
import type { LibraryConfirmation, WorkflowLibraryActor } from '../../machines/library';
import { setDisplay } from '../../document/presentation';
import { classifyFailure, type WorkflowFailure } from '../../port';
import { FailureText } from '../notices';
import { DEFAULT_WORKFLOW_ICON, WorkflowIconPicker } from '../WorkflowIcon';
import { catalogCss } from '../../../../presentation/catalog/catalogCss';

const fieldLabel = 'flex flex-col gap-1.5 min-w-0 text-xs font-medium text-foreground';
const fieldHint = 'text-xs font-normal text-muted-foreground';
const fieldError = 'text-xs font-normal text-destructive-foreground';
const factsGrid = 'grid grid-cols-[auto_1fr] gap-x-3.5 gap-y-1.5 m-0 text-xs';
const factsTerm = 'text-muted-foreground';
const factsValue = 'm-0 min-w-0 wrap-anywhere text-foreground';

/** The native identity rule, checked early for presentation; native decides. */
const ID = /^[a-z][a-z0-9_-]{0,63}$/;
export function idProblem(id: string, taken: ReadonlySet<string>) {
  if (!ID.test(id)) return 'workflows:dialog.id-invalid' as const;
  if (id === 'workflow_output') return 'workflows:dialog.id-reserved' as const;
  if (taken.has(id)) return 'workflows:dialog.id-taken' as const;
  return undefined;
}

/** An ID suggested from an ASCII display name; empty when none fits. */
export function suggestedId(title: string) {
  const slug = title.toLowerCase().replace(/[^a-z0-9_-]+/g, '-').replace(/^[^a-z]+|-+$/g, '').slice(0, 64).replace(/-+$/, '');
  return ID.test(slug) ? slug : '';
}

/** One confirmation surface for one file operation, opened by the library
 * machine from one accepted observation. It shows that observation's scope
 * and target before anything is sent, submits only the author's values,
 * and stays open until native settles the operation it sent. */
export function LibraryDialog({ confirmation, scopeLabel, library }: {
  confirmation: LibraryConfirmation; scopeLabel: string; library: WorkflowLibraryActor;
}) {
  const tx = useTranslation();
  const busy = useSelector(library, snapshot => snapshot.context.pending?.confirmation === confirmation.seq);
  const blocked = busy || !!confirmation.uncertain;
  const [id, setId] = useState('');
  const [touched, setTouched] = useState(false);
  const { listing } = confirmation.observation;
  const directory = listing.directory;
  const taken = new Set(listing.files.flatMap(file => file.id ? [file.id] : []));
  const submit = () => library.send({ type: 'SUBMIT', seq: confirmation.seq, id });
  const dismiss = () => { if (!busy) library.send({ type: 'CANCEL', seq: confirmation.seq }); };
  const problem = confirmation.kind === 'delete' ? undefined : idProblem(id, taken);
  const facts = (target: string) => <Facts scopeLabel={scopeLabel} target={target} directory={directory} />;
  const idField = <label className={fieldLabel}>
    <span>{tx('workflows:dialog.id')}</span>
    <Input className="font-mono" value={id} data-modal-autofocus spellCheck={false} placeholder={tx('workflows:dialog.id-placeholder')} aria-invalid={touched && !!problem} aria-describedby="workflow-id-hint"
      onChange={event => { setId(event.target.value.trim()); setTouched(true); }} disabled={blocked} />
    <small id="workflow-id-hint" className={touched && problem ? fieldError : fieldHint}>{touched && problem ? tx(problem) : tx('workflows:dialog.id-hint')}</small>
  </label>;
  const error = <OperationError confirmation={confirmation} />;
  if (confirmation.kind === 'create' || confirmation.kind === 'edit') return <InfoDialog confirmation={confirmation} scopeLabel={scopeLabel} library={library} busy={busy} />;
  const file = confirmation.file!;
  if (confirmation.kind === 'copy') {
    return <Modal open onClose={dismiss} title={tx('workflows:dialog.copy-title')} closeLabel={tx('workflows:dialog.close')} description={tx('workflows:dialog.copy-body', { p0: file.relative_path })} className="w-[min(480px,100%)]"
      footer={<div data-coss-surface="" className="flex items-center gap-2"><Button variant="outline" size="coss-sm" onClick={dismiss} disabled={busy}>{tx('workflows:dialog.cancel')}</Button>
        <Button variant="default" size="coss-sm" disabled={!!problem || blocked} onClick={submit}>{busy ? tx('workflows:dialog.copying') : tx('workflows:dialog.copy')}</Button></div>}>
      <form data-coss-surface="" className="flex flex-col gap-3.5 px-6" onSubmit={event => { event.preventDefault(); if (!problem && !blocked) submit(); }}>
        <dl className={factsGrid}>
          <dt className={factsTerm}>{tx('workflows:dialog.copy-source')}</dt><dd className={factsValue}><code className="font-mono text-[11.5px]">{file.relative_path}</code></dd>
          <dt className={factsTerm}>{tx('workflows:dialog.revision')}</dt><dd className={factsValue}><code className="font-mono text-[11.5px]">{file.revision.slice(0, 19)}</code></dd>
        </dl>
        {idField}
        {facts(relative(id || '<id>'))}
        {error}
      </form>
    </Modal>;
  }
  return <Modal open onClose={dismiss} title={tx('workflows:dialog.delete-title')} closeLabel={tx('workflows:dialog.close')} description={tx('workflows:dialog.delete-body')} className="w-[min(480px,100%)]"
    footer={<div data-coss-surface="" className="flex items-center gap-2"><Button variant="outline" size="coss-sm" onClick={dismiss} disabled={busy}>{tx('workflows:dialog.cancel')}</Button>
      <Button variant="destructive" size="coss-sm" disabled={blocked} onClick={submit}>{busy ? tx('workflows:dialog.deleting') : tx('workflows:dialog.delete')}</Button></div>}>
    <div data-coss-surface="" className="flex flex-col gap-3.5 px-6">
      {facts(file.relative_path)}
      <dl className={factsGrid}><dt className={factsTerm}>{tx('workflows:dialog.revision')}</dt><dd className={factsValue}><code className="font-mono text-[11.5px]">{file.revision.slice(0, 19)}</code></dd></dl>
      {file.shadows_global && <p className="m-0 text-xs text-warning-foreground">{tx('workflows:dialog.delete-override')}</p>}
      <p className={catalogCss.muted}>{tx('workflows:dialog.delete-selection')}</p>
      {error}
    </div>
  </Modal>;
}

const relative = (name: string) => `.agents/workflows/${name}.yaml`;

function Facts({ scopeLabel, target, directory }: { scopeLabel: string; target: string; directory: string }) {
  const tx = useTranslation();
  return <dl className={factsGrid}>
    <dt className={factsTerm}>{tx('workflows:dialog.scope')}</dt><dd className={factsValue}>{scopeLabel}</dd>
    <dt className={factsTerm}>{tx('workflows:dialog.target')}</dt><dd className={factsValue}><code className="font-mono text-[11.5px]">{target}</code></dd>
    <dt className={factsTerm}>{tx('workflows:dialog.directory')}</dt><dd className={factsValue}><code className="font-mono text-[11.5px]">{directory}</code></dd>
  </dl>;
}

function OperationError({ confirmation }: { confirmation: LibraryConfirmation }) {
  const tx = useTranslation(), failure = confirmation.failure;
  return failure ? <p className="m-0 text-xs text-destructive-foreground" role="alert">{confirmation.uncertain
    ? tx('workflows:library.operation-uncertain', { p0: tx(`workflows:library.${confirmation.kind === 'create' ? 'new' : confirmation.kind}`) })
    : <FailureText failure={failure} />}</p> : null;
}

/** The people- and model-facing info of a Workflow: creating one, or
 * editing an existing file's name, description and icon. An edit first reads
 * the whole document (the listing bounds descriptions), and replaces it
 * against the revision it read; its ID and file never change. */
function InfoDialog({ confirmation, scopeLabel, library, busy }: { confirmation: LibraryConfirmation; scopeLabel: string; library: WorkflowLibraryActor; busy: boolean }) {
  const tx = useTranslation();
  const editing = confirmation.kind === 'edit', file = confirmation.file;
  const [source, setSource] = useState<{ revision: string; document: WorkflowFileDocument } | { failure: WorkflowFailure }>();
  useEffect(() => {
    if (!editing || !file?.id) return;
    let live = true;
    confirmation.observation.port.read(file.id).then(
      read => { if (live) setSource(read.document ? { revision: read.revision, document: read.document } : { failure: { kind: 'failed', message: read.diagnostic?.reason ?? 'missing' } }); },
      error => { if (live) setSource({ failure: classifyFailure(error, false) }); });
    return () => { live = false; };
  }, [editing, file?.id, confirmation.observation.port]);
  const dismiss = () => { if (!busy) library.send({ type: 'CANCEL', seq: confirmation.seq }); };
  const title = tx(editing ? 'workflows:dialog.edit-title' : 'workflows:dialog.new-title');
  if (editing && (!source || 'failure' in source)) return <Modal open onClose={dismiss} title={title} closeLabel={tx('workflows:dialog.close')} className="w-[min(800px,100%)]"
    footer={<div data-coss-surface=""><Button variant="outline" size="coss-sm" onClick={dismiss}>{tx('workflows:dialog.cancel')}</Button></div>}>
    <div data-coss-surface="" className="px-6">
      {source ? <p className="m-0 text-xs text-destructive-foreground" role="alert"><FailureText failure={source.failure} /></p> : <p className={catalogCss.muted} role="status">{tx('workflows:dialog.loading')}</p>}
    </div>
  </Modal>;
  return <InfoForm confirmation={confirmation} scopeLabel={scopeLabel} library={library} busy={busy} title={title} source={source && !('failure' in source) ? source : undefined} />;
}

function InfoForm({ confirmation, scopeLabel, library, busy, title: heading, source }: {
  confirmation: LibraryConfirmation; scopeLabel: string; library: WorkflowLibraryActor; busy: boolean; title: string;
  source?: { revision: string; document: WorkflowFileDocument };
}) {
  const tx = useTranslation();
  const blocked = busy || !!confirmation.uncertain;
  const shown = source?.document.editor?.display;
  const [id, setId] = useState(confirmation.file?.id ?? '');
  const [description, setDescription] = useState(source?.document.description ?? '');
  const [title, setTitle] = useState(shown?.title ?? '');
  const [summary, setSummary] = useState(shown?.description ?? '');
  const [icon, setIcon] = useState(shown?.icon ?? DEFAULT_WORKFLOW_ICON);
  const [touched, setTouched] = useState(false);
  const [idEdited, setIdEdited] = useState(false);
  const { listing } = confirmation.observation;
  const taken = new Set(listing.files.flatMap(file => file.id ? [file.id] : []));
  const display = { title: title.trim(), icon, ...(summary.trim() ? { description: summary.trim() } : {}) };
  const problem = source ? undefined : idProblem(id, taken);
  const ready = !problem && description.trim() !== '' && title.trim() !== '';
  const submit = () => library.send(source
    ? { type: 'SUBMIT', seq: confirmation.seq, revision: source.revision, document: setDisplay({ ...source.document, description: description.trim() }, display) }
    : { type: 'SUBMIT', seq: confirmation.seq, id, description, display });
  const dismiss = () => { if (!busy) library.send({ type: 'CANCEL', seq: confirmation.seq }); };
  const action = source ? (busy ? 'workflows:dialog.saving' : 'workflows:dialog.save') : (busy ? 'workflows:dialog.creating' : 'workflows:dialog.create');
  return <Modal open onClose={dismiss} title={heading} closeLabel={tx('workflows:dialog.close')} description={tx(source ? 'workflows:dialog.edit-body' : 'workflows:dialog.new-body')} className="w-[min(800px,100%)]"
    footer={<div data-coss-surface="" className="flex items-center gap-2"><Button variant="outline" size="coss-sm" onClick={dismiss} disabled={busy}>{tx('workflows:dialog.cancel')}</Button>
      <Button variant="default" size="coss-sm" disabled={!ready || blocked} onClick={submit}>{tx(action)}</Button></div>}>
    <form data-coss-surface="" className="flex flex-col gap-3.5 px-6" onSubmit={event => { event.preventDefault(); if (ready && !blocked) submit(); }}>
      <div className="grid grid-cols-2 gap-7 max-[720px]:grid-cols-1 max-[720px]:gap-5">
        <section className="flex flex-col gap-3.5 min-w-0">
          <p className="m-0 pb-2 border-b border-border text-xs font-medium text-muted-foreground">{tx('workflows:dialog.for-people')}</p>
          <div className="flex gap-3 items-start">
            <WorkflowIconPicker value={icon} onChange={setIcon} disabled={blocked} className="mt-5" />
            <label className={`${fieldLabel} flex-1`}>
              <span>{tx('workflows:dialog.title')}</span>
              <Input value={title} data-modal-autofocus maxLength={128} disabled={blocked} placeholder={tx('workflows:dialog.title-placeholder')}
                onChange={event => { setTitle(event.target.value); setTouched(true); if (!source && !idEdited) setId(suggestedId(event.target.value)); }} />
              <small className={touched && !title.trim() ? fieldError : fieldHint}>{touched && !title.trim() ? tx('workflows:dialog.title-required') : tx('workflows:dialog.title-hint')}</small>
            </label>
          </div>
          <label className={fieldLabel}>
            <span>{tx('workflows:dialog.summary')}</span>
            <Textarea rows={3} value={summary} maxLength={1024} onChange={event => setSummary(event.target.value)} disabled={blocked} placeholder={tx('workflows:dialog.summary-placeholder')} />
          </label>
        </section>
        <section className="flex flex-col gap-3.5 min-w-0">
          <p className="m-0 pb-2 border-b border-border text-xs font-medium text-muted-foreground">{tx('workflows:dialog.for-model')}</p>
          <label className={fieldLabel}>
            <span>{tx('workflows:dialog.id')}</span>
            <Input className="font-mono" value={id} spellCheck={false} placeholder={tx('workflows:dialog.id-placeholder')} aria-invalid={touched && !!problem} aria-describedby="workflow-id-hint" readOnly={!!source}
              onChange={event => { setId(event.target.value.trim()); setTouched(true); setIdEdited(true); }} disabled={blocked} />
            <small id="workflow-id-hint" className={touched && problem ? fieldError : fieldHint}>{touched && problem ? tx(problem) : tx(source ? 'workflows:dialog.id-fixed' : 'workflows:dialog.id-hint')}</small>
          </label>
          <label className={fieldLabel}>
            <span>{tx('workflows:dialog.description')}</span>
            <Textarea rows={3} value={description} placeholder={tx('workflows:dialog.description-placeholder')} onChange={event => { setDescription(event.target.value); setTouched(true); }} disabled={blocked} />
            <small className={touched && !description.trim() ? fieldError : fieldHint}>{touched && !description.trim() ? tx('workflows:dialog.description-required') : tx('workflows:dialog.description-hint')}</small>
          </label>
        </section>
      </div>
      <Facts scopeLabel={scopeLabel} target={confirmation.file?.relative_path ?? relative(id || '<id>')} directory={listing.directory} />
      <OperationError confirmation={confirmation} />
    </form>
  </Modal>;
}
