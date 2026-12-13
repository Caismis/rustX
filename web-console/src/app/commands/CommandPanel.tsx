import { message, displayText, searchVocabulary, type DisplayText } from '../../locale/translation';
import { useTranslation, useNotice } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Rewritten from ui-commands/PopupSelectView.tsx; see PROVENANCE.md. */
import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import type { AppServerClient } from '../../client/app-server';
import type { CheckpointPage } from '../../../../protocol/app-server/v91';
import { lineageSwitchSafe } from '../../bindings/projection';
import { Modal } from '../../presentation/primitives/Modal';
import { Button } from '../../presentation/primitives/Button';
import { CommandSession, type HistoricalSelection, type HistoryAction } from './native';
import type { CommandId } from './registry';
import { useReadSnapshot } from '../useReadSnapshot';
import { commandsCss } from './commandsCss';
import { Textarea } from '@/components/ui/textarea';
import { Input as TextInput } from '@/presentation/primitives/Input';

export type Choice = { kind: 'history'; action: HistoryAction; selection: HistoricalSelection } | { kind: 'node'; nodeId: string; conversationId: string };
interface Row { id: string; label: DisplayText; detail?: DisplayText; choice: Choice }
export interface CommandRequest { id: Exclude<CommandId, 'new' | 'compact' | 'model'> | 'tree'; messageId?: string }
export function CommandPanel({ request, client, sessionId, current, close, succeeded, navigate }: {
  request: CommandRequest; client: AppServerClient; sessionId: string; current: () => boolean;
  close: () => void; succeeded: () => void; navigate: (choice: Choice) => void;
}) {
  const tx = useTranslation();
  const [rows, setRows] = useState<Row[]>([]), [query, setQuery] = useState(''), [active, setActive] = useState(0);
  const [pending, setBusy] = useState(false), [error, setError] = useNotice(), [detail, setDetail] = useNotice();
  const [next, setNext] = useState<number | null | undefined>();
  const [objective, setObjective] = useState('');
  const [lockedAt, setLockedAt] = useState<object>();
  const lifetime = useRef<AbortSignal>(undefined), selecting = useRef(false);
  const options = useRef<HTMLDivElement>(null);
  const valid = () => !lifetime.current?.aborted && current();
  const [scope] = useState(() => new CommandSession(client, sessionId, valid));
  const view = useSyncExternalStore(client.subscribe, client.getSnapshot).views[sessionId];
  const blocked = ['branch', 'tree'].includes(request.id) && !lineageSwitchSafe(view);
  const historical = request.id === 'fork' || request.id === 'branch';
  const loadBoundaries = async (offset: number) => {
    const action = request.id;
    if (action !== 'fork' && action !== 'branch') { setError(message('commands:copy.not-a-historical-command')); return; }
    setRows([]);
    const page = await scope.boundaries(offset);
    if (!valid()) return;
    const matches = (selection: typeof page.selections[number]) => !request.messageId || selection.boundary.locator.type === 'by_message_id' && selection.boundary.locator.message_id === request.messageId;
    setRows(page.selections.filter(matches).map(selection => ({ id: JSON.stringify(selection.boundary.locator),
      label: selection.boundary.message ? selection.boundary.message.content.map(block => block.type === 'text' ? block.text : block.type === 'uploaded_file' ? block.name : `[${block.type}]`).join(' ').slice(0, 240) : message('common:activity.loading'),

      choice: { kind: 'history', action, selection } })));
    setNext(page.nextOffset); setActive(0);
    if (request.messageId && !page.selections.some(matches)) {
      if (page.nextOffset != null) return loadBoundaries(page.nextOffset);
      setError(message('commands:copy.this-message-is-not-an-available-native-user-boundary-no-mutation-was-sent'));
    }
  };
  const loadTree = async (offset: number) => {
    setRows([]);
    const tree = await scope.tree(offset); if (!valid()) return;
    setRows(tree.nodes.map(node => ({ id: node.id, label: node.id, detail: message('commands:tree.node-detail', { conversation: node.conversation_id, origin: message(`commands:tree.origin.${node.origin.type}`), parent: node.parent ? message('commands:copy.parent-value', { p0: node.parent }) : '' }), choice: { kind: 'node', nodeId: node.id, conversationId: node.conversation_id } })));
    setNext(tree.next_offset); setActive(0);
  };
  const initial = useReadSnapshot<{ toolsPage?: CheckpointPage }>((signal, publish) => {
    lifetime.current = signal;
    const load = async () => {
      switch (request.id) {
        case 'fork': case 'branch':
          setDetail(request.id === 'fork' ? message('commands:copy.independent-session-choose-the-exact-user-boundary-its-prompt-returns-to-the-composer') : message('commands:copy.create-a-native-branch-and-switch-the-idle-session-to-it-the-selected-prompt-returns-to-th'));
          await loadBoundaries(0); break;
        case 'tools': return scope.tools();
        case 'tree': setDetail(message('commands:copy.native-session-lineage-opening-another-node-switches-the-idle-resident-runtime-the-origina')); await loadTree(0); break;
        case 'goal': break;
        default: { const exhaustive: never = request.id; throw new Error(String(exhaustive)); }
      }
    };
    void load().then(toolsPage => {
      if (signal.aborted || !valid()) return;
      publish({ toolsPage });
      if (toolsPage) succeeded();
    }, cause => {
      if (signal.aborted || !valid()) return;
      setError(String(cause)); publish({});
    });
  }, [scope]);
  const busy = pending || !initial, toolsPage = initial?.toolsPage;
  const choose = async (choice: Choice) => {
    if (selecting.current || busy || blocked || !valid()) return;
    selecting.current = true;
    navigate(choice);
  };
  const filtered = rows.filter(row => `${searchVocabulary(row.label)} ${searchVocabulary(row.detail ?? '')}`.toLowerCase().includes(query.toLowerCase()));
  useEffect(() => { options.current?.querySelector('[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest' }); }, [active, query]);
  const stale = !scope.current();
  if (request.id === 'goal') {
    const goal = view?.snapshot?.goal;
    const canCreate = !!goal && (!goal.current || goal.current.phase === 'complete');
    const disabled = busy || stale || !canCreate || lockedAt === goal;
    const create = async () => {
      if (disabled || selecting.current || !scope.current() || !objective.trim()) return;
      selecting.current = true; setBusy(true); setError('');
      const outcome = await client.createGoal(sessionId, objective.trim());
      selecting.current = false;
      if (!valid()) return;
      setBusy(false);
      if (outcome.status === 'obsolete') return;
      if (outcome.status === 'applied' && outcome.observed) { succeeded(); close(); return; }
      if (outcome.status === 'rejected') setError(outcome.reason);
      if (outcome.status === 'uncertain' || !outcome.observed) {
        setLockedAt(client.getSnapshot().views[sessionId]?.snapshot?.goal ?? undefined);
        if (outcome.status !== 'rejected') setError(message(outcome.status === 'uncertain'
          ? 'agent:copy.goal-control-outcome-uncertain-it-was-not-replayed-waiting-for-an-authoritative-reread'
          : 'agent:copy.goal-control-applied-controls-stay-locked-until-the-authoritative-goal-state-is-reread'));
      }
    };
    return <Modal open title={tx('commands:goal.create')} closeLabel={tx('commands:command-panel.close-dialog')} onClose={close}>
      <div className="flex flex-col gap-3" data-coss-surface="">
        {goal?.current?.phase === 'complete' && <p>{tx('commands:goal.finished')} {goal.current.objective}</p>}
        <label htmlFor="new-goal-objective">{tx('agent:goal-dock.goal-objective')}</label>
        <Textarea id="new-goal-objective" data-modal-autofocus="" disabled={disabled} value={objective} onChange={event => setObjective(event.target.value)}/>
        {(!canCreate || stale) && <p role="status">{tx('commands:goal.changed')}</p>}
        {error && <p role="alert">{error}</p>}
        <Button disabled={disabled || !objective.trim()} onClick={() => void create()}>{tx('commands:goal.create')}</Button>
      </div>
    </Modal>;
  }
  return <Modal closeLabel={tx('commands:command-panel.close-dialog')} open title={request.id === 'tree' ? tx('commands:command-panel.session-tree') : tx('commands:command-panel.value', { p0: request.id })} onClose={close}>
    <p style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{detail}</p>
    {toolsPage && <>
      {toolsPage.items.map(item => item.value != null ? <pre key={item.offset}>{JSON.stringify(item.value, null, 2)}</pre> : null)}
    </>}
    {error && <p role="alert">{error}</p>}
    {blocked && <p role="status">{tx('commands:command-panel.waiting-for-native-execution-and-accepted-inbound-to-settle')}</p>}
    {!busy && stale && <p role="status">{tx('commands:command-panel.attachment-changed-close-and-reopen-to-read-current-native-state')}</p>}
    {busy && <p role="status">{tx('commands:command-panel.waiting-for-native-acknowledgement')}</p>}
    {!busy && !error && !rows.length && (historical || request.id === 'tree') && <p role="status">{tx('commands:command-panel.no-native-choices-available')}</p>}
    {!!rows.length && <><TextInput unstyled autoFocus className={commandsCss.search} aria-label={tx('commands:command-panel.filter-options')} value={query} disabled={busy}
      onChange={event => { setQuery(event.target.value); setActive(0); }} aria-controls="command-options" aria-activedescendant={filtered[active] ? `choice-${active}` : undefined}
      onKeyDown={event => {
        if ((event.key === 'ArrowDown' || event.key === 'ArrowUp') && filtered.length) { event.preventDefault(); setActive(index => (index + (event.key === 'ArrowDown' ? 1 : filtered.length - 1)) % filtered.length); }
        if (event.key === 'Enter' && filtered[active] && !event.nativeEvent.isComposing) { event.preventDefault(); void choose(filtered[active].choice); }
      }} />
      <div ref={options} className={commandsCss.options} id="command-options" role="listbox" aria-label={historical ? tx('commands:command-panel.historical-boundaries') : tx('commands:command-panel.native-choices')}>{filtered.map((row, index) => <button type="button" role="option" data-choice-id={row.id} id={`choice-${index}`} aria-selected={active === index} disabled={busy || stale || blocked} key={row.id} className={commandsCss.row} onClick={() => void choose(row.choice)}>
        <span>{displayText(tx, row.label)}</span><small>{displayText(tx, row.detail ?? '')}</small>
      </button>)}</div></>}
    {(historical || request.id === 'tree') && next != null && !request.messageId && <Button disabled={busy} onClick={() => { setBusy(true); void (request.id === 'tree' ? loadTree(next) : loadBoundaries(next)).catch(cause => { if (valid()) setError(String(cause)); }).finally(() => { if (valid()) setBusy(false); }); }}>{tx('commands:command-panel.more')}{' '}{historical ? tx('commands:command-panel.boundaries') : tx('commands:command-panel.nodes')}</Button>}
  </Modal>;
}
