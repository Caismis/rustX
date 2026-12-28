import { useState } from 'react';
import { IconChevronDownOutline14, IconQuestionOutline14, IconTrashOutline16 } from '../../../../../presentation/primitives/icons';
import { Tooltip } from '../../../../../presentation/primitives/Tooltip';
import { useTranslation } from '../../../../../locale/react';
import { reviewReachesDeadline } from '../../../document/checklist';
import { CommandRejected, freshIdentifier, renameExit, replaceNodeExits } from '../../../document/commands';
import { encodeField, type ArrayEdit } from '../../../document/fields';
import { blockAt, nodeAt, type NodeDefinition } from '../../../document/model';
import { IconPlus } from '../../icons';
import { PromptCard } from '../forms/PromptCard';
import { DraftTextField, WorkflowSecondsField } from '../forms/fields';
import { PromptEditor } from '../forms/PromptEditor';
import { promptText } from '../summary';
import { InsertVariable, RouteId } from './InferencePanels';
import { useNode, type PanelProps } from './shared';
import { editorCss } from '../editorCss';

type Review = Extract<NodeDefinition, { type: 'review' }>;

/** As Dify's Human Input panel: the content shown to the person, the
 * actions they may choose, each its own exit, then the timeout. */
export function ReviewPanel(props: PanelProps) {
  return <>
    <ReviewContent {...props} />
    <ReviewActions {...props} />
    <div className={editorCss.panelDivider} />
    <ReviewTimeout {...props} />
    <div className={editorCss.panelDivider} />
    <ReviewOutputs />
  </>;
}

function Heading({ title, tip, children }: { title: string; tip: string; children?: React.ReactNode }) {
  return <h3 className={editorCss.groupHeading}>
    <span className={editorCss.headingText}>{title}
      <Tooltip label={tip} side="bottom" maxWidth={260}><span className={editorCss.promptHint} tabIndex={0} aria-label={tip}><IconQuestionOutline14 /></span></Tooltip></span>
    {children}
  </h3>;
}

function ReviewContent(props: PanelProps) {
  const tx = useTranslation(), { node, at, update } = useNode(props, 'review');
  const [expanded, setExpanded] = useState(false), [session, setSession] = useState(0);
  const address = at('content'), field = encodeField(address), label = tx('workflows:review.content');
  return <section className={editorCss.group}>
    <PromptEditor parts={node.content} address={address} edit={props.edit} label={label} expanded={expanded} invalid={!node.content.length}
      placeholder={tx('workflows:review.content-placeholder')} variablePlaceholder={tx('workflows:branch.select-variable')}
      onChange={content => update(current => ({ ...current, content }), address, undefined, `${field}:${session}`)}>
      {editable => <PromptCard label={label} hint={tx('workflows:review.content-tip')} text={promptText(node.content)} expanded={expanded} onExpand={() => setExpanded(value => !value)}
        role={<b className={editorCss.promptRoleFixed}>{label}</b>} tools={<InsertVariable />}>
        <div onFocus={() => setSession(value => value + 1)}>{editable}</div>
      </PromptCard>}
    </PromptEditor>
  </section>;
}

function useReviewExits(props: PanelProps) {
  return (change: (review: Review) => Review, array?: ArrayEdit) => props.edit(document => {
    const owner = blockAt(document, props.block), current = owner && nodeAt(owner, props.id);
    if (current?.type !== 'review') throw new CommandRejected('missing_node');
    return replaceNodeExits(document, props.block, props.id, change(current));
  }, undefined, array);
}

function ReviewActions(props: PanelProps) {
  const tx = useTranslation(), { node, at } = useNode(props, 'review'), exits = useReviewExits(props);
  const add = () => exits(review => {
    const id = freshIdentifier({ input: {}, nodes: Object.fromEntries(review.actions.map(action => [action.id, { type: 'start' }])), edges: [] }, `action_${review.actions.length + 1}`);
    return { ...review, actions: [...review.actions, { id, title: tx('workflows:review.default-title', { p0: String(review.actions.length + 1) }) }] };
  }, { array: at('actions'), inserted: node.actions.length });
  return <section className={editorCss.group} aria-label={tx('workflows:review.actions')}>
    <Heading title={tx('workflows:review.actions')} tip={tx('workflows:review.actions-tip')}>
      <button type="button" className={editorCss.iconButton} disabled={node.actions.length >= 12} aria-label={tx('workflows:review.add-action')} title={tx('workflows:review.add-action')} onClick={add}><IconPlus size={14} /></button>
    </Heading>
    {!node.actions.length && <p className={editorCss.reviewEmpty}>{tx('workflows:review.actions-empty')}</p>}
    <div className={editorCss.reviewActions}>
      {node.actions.map((action, index) => <div key={action.id} className={editorCss.reviewAction}>
        <div className={editorCss.reviewActionId}><RouteId value={action.id} address={at('actions', index, 'id')} label={tx('workflows:review.action-id')}
          rename={(document, from, to) => renameExit(document, props.block, props.id, from, to)} /></div>
        <div className={editorCss.reviewActionTitle}><DraftTextField value={action.title} label={tx('workflows:review.action-title')} placeholder={tx('workflows:review.action-title')} address={at('actions', index, 'title')} /></div>
        <button type="button" className={editorCss.iconButton} aria-label={tx('workflows:review.remove-action', { p0: action.id })} title={tx('workflows:review.remove-action', { p0: action.id })}
          onClick={() => exits(review => ({ ...review, actions: review.actions.filter(item => item.id !== action.id) }), { array: at('actions'), removed: index })}><IconTrashOutline16 /></button>
      </div>)}
    </div>
  </section>;
}

function ReviewTimeout(props: PanelProps) {
  const tx = useTranslation(), { node, at } = useNode(props, 'review');
  return <>
    <WorkflowSecondsField label={tx('workflows:review.timeout')} hint={tx('workflows:review.timeout-hint')}
    value={node.timeout_seconds} address={at('timeout_seconds')} />
    {reviewReachesDeadline(props.document, node) &&
      <p role="status" className="text-xs text-warning-foreground">{tx('workflows:review.total-warning')}</p>}
  </>;
}

function ReviewOutputs() {
  const tx = useTranslation(), [open, setOpen] = useState(true);
  return <section className={editorCss.group} aria-label={tx('workflows:prompt.output-variables')}>
    <h3 className={editorCss.groupHeading}>
      <button type="button" className={editorCss.outputToggle} aria-expanded={open} onClick={() => setOpen(value => !value)}>{tx('workflows:prompt.output-variables')}<IconChevronDownOutline14 /></button>
    </h3>
    {open && <dl className={editorCss.outputVars}>
      <div><dt><b>{/* i18n-raw: native output field name */ 'action'}</b><code>{/* i18n-raw: JSON Schema type name */ 'string'}</code></dt><dd>{tx('workflows:review.output-action')}</dd></div>
      <div><dt><b>{/* i18n-raw: native output field name */ 'content'}</b><code>{/* i18n-raw: JSON Schema type name */ 'string'}</code></dt><dd>{tx('workflows:review.output-content')}</dd></div>
    </dl>}
  </section>;
}
