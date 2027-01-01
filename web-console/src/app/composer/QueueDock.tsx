import { parseObservedValue } from '../../../../protocol/app-server/domain-observation';
import type { AppServerClient } from '../../client/app-server';
import { PagedOriginal } from '../../client/content-text';
import { readTraceValue } from '../../client/trace-content';
import { OriginalViewer } from '../agent/OriginalViewer';
import { readerFor } from '../agent/useComposerContent';
import { useReadSnapshot } from '../useReadSnapshot';
import { Button } from '@/components/ui/button';
import { Modal } from '../../presentation/primitives/Modal';
import { useSubagents } from '../agent/subagent-context';
import { sourceLabel, triggerLabel } from '../../bindings/inbound-labels';
import type { ConversationReadCut1, PendingInboundRef, UserContentBlock, UserInputBlock } from '../../../../protocol/app-server/v109';
import { contentPreview, type InboundRow } from '../../bindings/composer-context';
import type { InboundControlOutcome, SessionView, Submission } from '../../client/contracts';
import type { UploadAttachmentKey, UploadedAttachmentMetadata } from '../../client/session-uploads';
import { message } from '../../locale/translation';
import { useTranslation, useNotice } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Source-derived; see PROVENANCE.md. */
import { useContext, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { FileTypeIcon } from '../../presentation/primitives/FileTypeIcon';
import { writeClipboard } from '../../presentation/primitives/clipboard';
import { fileSizeText } from '../../presentation/primitives/file-size';
import {
 IconCheckOutline14, IconChevronDownOutline14, IconChevronUpOutline14, IconCloseOutline16, IconEditOutline16, IconQueueOutline14, IconSendOutline14, IconTrashOutline16,
} from '../../presentation/primitives/icons';
import { Tooltip } from '../../presentation/primitives/Tooltip';
import { ArtifactContext } from '../components/Artifact';
import { Textarea } from '@/components/ui/textarea';

type OperationKind = 'edit' | 'remove' | 'steer';

type QueueAttachment =
 | { readonly type: 'image'; readonly artifactId?: string; readonly file?: File; readonly alt?: string | null }
 | { readonly type: 'file'; readonly name: string; readonly bytes?: number };

const QueueGlyph = () => <span className="grid flex-none place-items-center text-muted-foreground" aria-hidden><IconQueueOutline14 /></span>;

function queueAttachments(
 content: readonly UserContentBlock[],
 attachmentMetadata?: (key: UploadAttachmentKey) => UploadedAttachmentMetadata | undefined,
): QueueAttachment[] {
 const items: QueueAttachment[] = [];
 for (const block of content) {
 if (block.type === 'image' && typeof block.artifact_id === 'string' && block.artifact_id) {
 items.push({ type: 'image', artifactId: block.artifact_id, alt: block.alt });
 } else if (block.type === 'file' && typeof block.artifact_id === 'string' && block.artifact_id) {
 items.push({ type: 'file', name: block.name ?? block.artifact_id });
 } else if (block.type === 'uploaded_file' && typeof block.name === 'string' && block.name) {
 const meta = attachmentMetadata?.({ file: { batch_id: block.batch_id, name: block.name } });
 if (meta?.imageFile) items.push({ type: 'image', file: meta.imageFile, alt: meta.name });
 else items.push({ type: 'file', name: meta?.name ?? block.name, bytes: meta?.bytes });
 }
 }
 return items;
}

function submissionAttachments(
 content: readonly UserInputBlock[],
 attachmentMetadata?: (key: UploadAttachmentKey) => UploadedAttachmentMetadata | undefined,
): { attachments: QueueAttachment[]; previewBlocks: UserInputBlock[] } {
 const attachments: QueueAttachment[] = [];
 const previewBlocks: UserInputBlock[] = [];
 for (const block of content) {
 if (block.type === 'upload') {
 const meta = attachmentMetadata?.({ receipt: block });
 if (meta?.imageFile) attachments.push({ type: 'image', file: meta.imageFile, alt: block.name });
 else attachments.push({ type: 'file', name: block.name, bytes: meta?.bytes });
 continue;
 }
 previewBlocks.push(block);
 }
 return { attachments, previewBlocks };
}

function rowTextPreview(content: readonly UserContentBlock[]): string {
 return content.flatMap(block => block.type === 'text' ? [block.text] : []).join(' ').replace(/\s+/g, ' ').trim();
}

function QueueFile({ name, bytes, label }: { name: string; bytes?: number; label: string }) {
 return (
 <span className="inline-flex flex-[0_1_180px] items-center gap-[4px] min-w-[74px] h-[24px] px-[6px] py-0 overflow-hidden [border:1px_solid_var(--border)] rounded-sm bg-background box-border" aria-label={label} title={name}>
 <span className="inline-flex flex-none w-[16px] h-[16px]" aria-hidden><FileTypeIcon path={name} size={16} /></span>
 <span className="min-w-0 overflow-hidden text-foreground [font:var(--type-xs-13)] text-ellipsis whitespace-nowrap">{name}</span>
 {bytes !== undefined && <span className="flex-none text-muted-foreground text-[10px] whitespace-nowrap">{fileSizeText(bytes)}</span>}
 </span>
 );
}

function QueueThumb({ artifactId, file, label }: {
 artifactId?: string;
 file?: File;
 label: string;
}) {
 const resources = useContext(ArtifactContext);
 const [url, setUrl] = useState<string | null>(null);
 useEffect(() => {
 if (file) {
 const objectUrl = URL.createObjectURL(file);
 setUrl(objectUrl);
 return () => {
 URL.revokeObjectURL(objectUrl);
 };
 }
 if (!artifactId || !resources) { setUrl(null); return; }
 let alive = true;
 let owned: string | undefined;
 setUrl(null);
 void resources.read(artifactId).then(
 resolved => {
 if (!alive) {
 resources.release(resolved);
 return;
 }
 owned = resolved;
 setUrl(resolved);
 },
 () => {  },
 );
 return () => {
 alive = false;
 if (owned) resources.release(owned);
 };
 }, [artifactId, file, resources]);
 return url === null
 ? <span className="flex-none w-[24px] h-[24px] [border:1px_solid_var(--border)] rounded-sm bg-background object-cover" aria-hidden />
 : <img className="flex-none w-[24px] h-[24px] [border:1px_solid_var(--border)] rounded-sm bg-background object-cover" src={url} alt={label} />;
}

type Inspection = { client: AppServerClient; view: SessionView };

function queuePayloadText(content: readonly UserContentBlock[]) {
 return content.map(block => block.type === 'text' ? block.text : JSON.stringify(block)).join('\n');
}

function QueuePayload({ row, inspection }: { row: InboundRow; inspection: Inspection }) {
 const tx = useTranslation();
 const { client, view } = inspection;
 const { target, attachmentObservation: admission } = view;
 const cut = view.checkpoint?.read_cut;
 const owned = () => client.isAttachmentObservationCurrent(view.id, admission);
 const payload = useReadSnapshot<string | PagedOriginal | null>((signal, publish) => {
 const current = () => !signal.aborted && owned();
 const item_offset = Number(row.sequence);
 if (!target || !cut || !current() || !Number.isSafeInteger(item_offset)) { publish(null); return; }
 void readTraceValue(readerFor(client, target), cut, { domain: 'inbound.pending', item_offset, path: [] }, current)
 .then(({ text }) => {
 if (!current()) return;
 const original = parseObservedValue(text) as InboundRow['message'];
 if (original.id !== row.message.id) { publish(null); return; }
 publish(queuePayloadText(original.content));
 }).catch(error => { if (current()) publish(error instanceof PagedOriginal ? error : null); });
 }, [client, target, admission, cut, row.sequence, row.revision, row.message.id]);
 if (payload == null || !owned()) return <>
 <div className="whitespace-pre-wrap">{queuePayloadText(row.message.content)}</div>
 <p role="status">{tx(payload === undefined && owned() ? 'common:activity.loading' : 'inbound:preview')}</p>
 </>;
 if (payload instanceof PagedOriginal) return <div className="overflow-auto"><OriginalViewer source={payload} owned={owned}/></div>;
 return <div className="whitespace-pre-wrap">{payload}</div>;
}

function QueueSource({ row, inspection }: { row: InboundRow; inspection?: Inspection }) {
 const tx = useTranslation();
 const scope = useSubagents();
 const [open, setOpen] = useState(false);
 const { message, delivery } = row;
 const label = sourceLabel(tx, message, delivery?.trigger);
 const source = typeof message.source === 'object' && 'session' in message.source ? tx('inbound:queued') + ' · ' + label : label;
 const agentId = typeof message.source === 'object' && 'agent' in message.source ? message.source.agent.agent_id : undefined;
 const agent = scope?.agents.find(value => value.agent_id === agentId);
 const trigger = delivery ? triggerLabel(tx, delivery.trigger) : undefined;
 return <>
 <Button variant="ghost" size="sm" className="min-w-0 max-w-[50%] shrink-0" aria-haspopup="dialog" aria-label={tx('inbound:inspect', { source })} onClick={() => setOpen(true)}>
 <span className="truncate">{source}</span>
 </Button>
 <Modal open={open} onClose={() => setOpen(false)} title={source} closeLabel={tx('common:aria.close')} description={trigger !== source ? trigger : undefined}>
 <div className="flex min-w-0 flex-col gap-3 [overflow-wrap:anywhere]">
 {open && row.deferred && inspection ? <QueuePayload row={row} inspection={inspection}/> : <>
 <div className="whitespace-pre-wrap">{queuePayloadText(message.content)}</div>
 {row.deferred && <p>{tx('inbound:preview')}</p>}
 </>}
 <code>{delivery?.correlation ?? message.id}</code>
 {scope && agent && <Button variant="outline" onClick={() => { setOpen(false); scope.open(agent.agent_id); }}>{tx('common:subagents.open', { name: agent.title })}</Button>}
 </div>
 </Modal>
 </>;
}

export function QueueDock({ remaining = 0, loadMore, loadingMore, pageError, inspection, rows, submissions, running, disabled = false, edit, remove, steer, attachmentMetadata, observation, readCut }: {
 remaining?: number;
 loadMore?: () => void;
 loadingMore?: boolean;
 pageError?: string;
 inspection?: Inspection;
 rows: readonly InboundRow[];
 /** Sending or accepted submissions; settled by exact MessageId or sendingInputId. */
 submissions: readonly Submission[];
 running: boolean;
 disabled?: boolean;
 observation?: object;
 readCut?: ConversationReadCut1;
 edit?: (expected: PendingInboundRef, text: string) => Promise<InboundControlOutcome>;
 remove?: (expected: PendingInboundRef) => Promise<InboundControlOutcome>;
 steer?: (expected: PendingInboundRef) => Promise<InboundControlOutcome>;
 attachmentMetadata?: (key: UploadAttachmentKey) => UploadedAttachmentMetadata | undefined;
}) {
 const tx = useTranslation();
 const [collapsed, setCollapsed] = useState(true);
 const listId = useId();
 const alive = useRef(true);
 const latestObservation = useRef(observation);
 latestObservation.current = observation;
 useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
 const [draft, setDraft] = useState<{ expected: PendingInboundRef; messageId: string; text: string; notPending?: boolean }>();
 const [operation, setOperation] = useState<{ status: 'pending' | 'uncertain' | 'readback'; observation?: object; editReceipt?: ConversationReadCut1; returnSequence?: string }>();
 const [copyStatus, setCopyStatus] = useState<'copied' | 'failed'>();
 const [notice, setNotice] = useNotice();
 const editButtons = useRef(new Map<string, HTMLButtonElement>());
 const editorNode = useRef<HTMLTextAreaElement>(null);
 const returnFocus = useRef<string | undefined>(undefined);
 const copySequence = useRef(0);
 const clearCopyState = () => {
 copySequence.current += 1;
 setCopyStatus(undefined);
 };
 useEffect(() => {
 if (!operation || operation.status === 'pending') return;
 const receipt = operation.editReceipt;
 if (receipt) {
 if (!readCut || receipt.conversation_id !== readCut.conversation_id
 || BigInt(readCut.mutation_revision) < BigInt(receipt.mutation_revision)) return;
 if (operation.returnSequence) returnFocus.current = operation.returnSequence;
 copySequence.current += 1;
 setCopyStatus(undefined);
 setDraft(undefined);
 } else if (observation === operation.observation) {
 return;
 }
 setOperation(undefined);
 setNotice('');
 }, [observation, operation, readCut, setNotice]);
 useEffect(() => {
 if (draft || !returnFocus.current) return;
 const sequence = returnFocus.current;
 returnFocus.current = undefined;
 editButtons.current.get(sequence)?.focus({ preventScroll: true });
 }, [draft]);
 const currentDraft = draft && rows.find(row => row.sequence === draft.expected.sequence && row.message.id === draft.messageId);
 const detachedDraft = !!draft && (!currentDraft || !!draft.notPending);
 const staleDraft = !!draft && (detachedDraft || !currentDraft || !!currentDraft.deferred || currentDraft.revision !== draft.expected.revision);
 const pendingOperation = operation?.status === 'pending';
 const locked = disabled || !!operation;
 const expected = (row: InboundRow): PendingInboundRef => ({ sequence: row.sequence, revision: row.revision });
 const failureNotice: Record<OperationKind, string> = {
 edit: tx('agent:queue-dock.edit-failed'),
 remove: tx('agent:queue-dock.remove-failed'),
 steer: tx('agent:queue-dock.steer-failed'),
 };
 const apply = async (work: () => Promise<InboundControlOutcome>, kind: OperationKind) => {
 if (locked) return;
 const editing = kind === 'edit';
 const sequence = draft?.expected.sequence;
 setOperation({ status: 'pending', observation }); setNotice('');
 let result: InboundControlOutcome;
 try {
 result = await work();
 } catch {
 if (!alive.current) return;
 setOperation(undefined);
 setNotice(failureNotice[kind]);
 return;
 }
 if (!alive.current) return;
 if (result.status === 'obsolete') {
 setOperation(undefined);
 return;
 }
 if (result.status === 'uncertain') {
 setOperation({ status: 'uncertain', observation: latestObservation.current });
 setNotice(message('agent:copy.outcome-uncertain-do-not-resend-reconnect-to-read-the-authoritative-queue'));
 return;
 }
 const editReceipt = editing && result.status === 'known' && result.outcome.status === 'applied' ? result.outcome.read_cut : undefined;
 setOperation(result.observed ? undefined : {
 status: 'readback',
 observation: latestObservation.current,
 editReceipt,
 returnSequence: editReceipt ? sequence : undefined,
 });
 if (result.status === 'rejected') { setNotice(result.reason); return; }
 if (result.outcome.status === 'applied') {
 if (editing && result.observed) {
 if (sequence) returnFocus.current = sequence;
 clearCopyState();
 setDraft(undefined);
 }
 setNotice(result.observed ? '' : message('agent:copy.committed-awaiting-authoritative-readback'));
 } else {
 if (editing && result.outcome.status === 'not_pending') {
 setDraft(current => current ? { ...current, notPending: true } : current);
 return;
 }
 setNotice(result.outcome.status === 'conflict' ? message('agent:copy.this-item-changed-your-draft-is-preserved-compare-it-with-the-current-row')
 : result.outcome.status === 'not_pending' ? failureNotice[kind]
 : message('agent:copy.this-item-cannot-be-edited-with-the-text-editor'));
 }
 };
 const admitted = new Set(rows.map(row => row.message.id));
 const admittedInputIds = new Set(
 rows.flatMap(row => row.input_id ? [row.input_id] : []),
 );
 const echoes = submissions.filter(item =>
 !admitted.has(item.messageId)
 && (!item.sendingInputId || !admittedInputIds.has(item.sendingInputId)),
 );
 const queued = rows.length + remaining;
 const count = queued + echoes.length;
 useEffect(() => {
 if (count === 0) setCollapsed(true);
 }, [count]);
 useLayoutEffect(() => {
 const node = editorNode.current;
 if (!node) return;
 const fit = () => {
 node.style.height = 'auto';
 node.style.height = `${node.scrollHeight + node.offsetHeight - node.clientHeight}px`;
 };
 fit();
 const observer = new ResizeObserver(fit);
 observer.observe(node);
 return () => observer.disconnect();
 }, [draft?.text, detachedDraft, staleDraft]);
 if (count === 0 && !draft) return null;
 const listed = count === 1 || !collapsed || !!draft || !!operation;
 const cancelEdit = () => {
 if (draft) returnFocus.current = draft.expected.sequence;
 clearCopyState();
 setDraft(undefined);
 setNotice('');
 };
 const discardDraft = () => {
 if (pendingOperation) return;
 clearCopyState();
 setDraft(undefined);
 if (!operation) setNotice('');
 };
 const copyDraft = () => {
 if (!draft?.text) return;
 const token = ++copySequence.current;
 setCopyStatus(undefined);
 void writeClipboard(draft.text).then(ok => {
 if (alive.current && copySequence.current === token) setCopyStatus(ok ? 'copied' : 'failed');
 });
 };
 const saveDisabled = !draft || locked || staleDraft || !draft.text.trim() || !edit;
 const discardDisabled = pendingOperation;
 const editor = draft ? <div className="flex items-center flex-1 gap-[8px] flex-wrap min-w-0 p-0 text-[13px]">
 <div className="flex-1 min-w-0">
 <Textarea unstyled ref={editorNode} className="box-border block w-full min-w-0 min-h-[28px] max-h-[127px] m-0 px-[8px] py-[3px] [border:1px_solid_var(--input)] rounded-sm outline-none bg-background text-foreground [font:var(--type-xs-13)] [font-family:Inter,var(--font-sans)] overflow-y-auto resize-none focus:[border-color:var(--link)]" autoFocus rows={1} aria-label={tx('agent:queue-dock.edit-queued-message')} value={draft.text} disabled={pendingOperation || (!detachedDraft && locked)} readOnly={!!operation?.editReceipt}
 onChange={event => {
 const text = event.currentTarget.value;
 clearCopyState();
 setDraft(current => current ? { ...current, text } : current);
 }}
 onKeyDown={event => {
 if (event.key === 'Escape' && !detachedDraft && !locked) {
 event.preventDefault();
 cancelEdit();
 }
 if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing && event.nativeEvent.keyCode !== 229 && !saveDisabled && edit) {
 event.preventDefault();
 void apply(() => edit(draft.expected, draft.text), 'edit');
 }
 }} />
 </div>
 <div className="flex flex-none items-center gap-[8px] flex-wrap">
 <Tooltip label={tx('agent:queue-dock.save')} side="bottom" delayMs={500} disabled={saveDisabled}>
 <button aria-label={tx('agent:queue-dock.save')} type="button" className="min-h-[32px] px-[8px] py-[4px] border-0 rounded-sm bg-transparent text-foreground text-[12px] cursor-pointer [&[aria-label]]:grid [&[aria-label]]:flex-none [&[aria-label]]:place-items-center [&[aria-label]]:w-[28px] [&[aria-label]]:h-[28px] [&[aria-label]]:min-h-0 [&[aria-label]]:p-0 [&[aria-label]]:rounded-full [&[aria-label]]:text-muted-foreground hover:not-disabled:bg-accent disabled:opacity-45 disabled:cursor-default focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:-outline-offset-2" disabled={saveDisabled} onClick={() => { if (edit && !saveDisabled) void apply(() => edit(draft.expected, draft.text), 'edit'); }}><IconCheckOutline14 size={14} /></button>
 </Tooltip>
 {staleDraft ? <button type="button" className="min-h-[32px] px-[8px] py-[4px] border-0 rounded-sm bg-transparent text-foreground text-[12px] cursor-pointer [&[aria-label]]:grid [&[aria-label]]:flex-none [&[aria-label]]:place-items-center [&[aria-label]]:w-[28px] [&[aria-label]]:h-[28px] [&[aria-label]]:min-h-0 [&[aria-label]]:p-0 [&[aria-label]]:rounded-full [&[aria-label]]:text-muted-foreground hover:not-disabled:bg-accent disabled:opacity-45 disabled:cursor-default focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:-outline-offset-2" disabled={!draft.text} onClick={copyDraft}>{tx('agent:queue-dock.copy-draft')}</button> : null}
 {detachedDraft ? (
 <button type="button" className="min-h-[32px] px-[8px] py-[4px] border-0 rounded-sm bg-transparent text-foreground text-[12px] cursor-pointer [&[aria-label]]:grid [&[aria-label]]:flex-none [&[aria-label]]:place-items-center [&[aria-label]]:w-[28px] [&[aria-label]]:h-[28px] [&[aria-label]]:min-h-0 [&[aria-label]]:p-0 [&[aria-label]]:rounded-full [&[aria-label]]:text-muted-foreground hover:not-disabled:bg-accent disabled:opacity-45 disabled:cursor-default focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:-outline-offset-2" disabled={discardDisabled} onClick={discardDraft}>{tx('agent:queue-dock.discard-draft')}</button>
 ) : (
 <Tooltip label={tx('agent:queue-dock.cancel-edit')} side="bottom" delayMs={500} disabled={locked}>
 <button aria-label={tx('agent:queue-dock.cancel-edit')} type="button" className="min-h-[32px] px-[8px] py-[4px] border-0 rounded-sm bg-transparent text-foreground text-[12px] cursor-pointer [&[aria-label]]:grid [&[aria-label]]:flex-none [&[aria-label]]:place-items-center [&[aria-label]]:w-[28px] [&[aria-label]]:h-[28px] [&[aria-label]]:min-h-0 [&[aria-label]]:p-0 [&[aria-label]]:rounded-full [&[aria-label]]:text-muted-foreground hover:not-disabled:bg-accent disabled:opacity-45 disabled:cursor-default focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:-outline-offset-2" disabled={locked} onClick={cancelEdit}><IconCloseOutline16 size={14} /></button>
 </Tooltip>
 )}
 {!detachedDraft && staleDraft && currentDraft && !currentDraft.deferred ? (
 <button type="button" className="min-h-[32px] px-[8px] py-[4px] border-0 rounded-sm bg-transparent text-foreground text-[12px] cursor-pointer [&[aria-label]]:grid [&[aria-label]]:flex-none [&[aria-label]]:place-items-center [&[aria-label]]:w-[28px] [&[aria-label]]:h-[28px] [&[aria-label]]:min-h-0 [&[aria-label]]:p-0 [&[aria-label]]:rounded-full [&[aria-label]]:text-muted-foreground hover:not-disabled:bg-accent disabled:opacity-45 disabled:cursor-default focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:-outline-offset-2" disabled={locked} onClick={() => setDraft(current => current ? { ...current, expected: expected(currentDraft), messageId: currentDraft.message.id, notPending: false } : current)}>{tx('agent:queue-dock.use-latest-version')}</button>
 ) : null}
 </div>
 {staleDraft ? (
 <p className="flex-[1_0_100%] m-0 text-muted-foreground [font:var(--type-xs-13)]" role="status">{detachedDraft ? tx('agent:queue-dock.this-message-is-no-longer-queued') : tx('agent:queue-dock.this-queued-message-changed-review-the-latest-version-before-sav')}</p>
 ) : null}
 {copyStatus ? (
 <p className="flex-[1_0_100%] m-0 text-muted-foreground [font:var(--type-xs-13)]" role="status">{tx(copyStatus === 'copied' ? 'agent:queue-dock.draft-copied' : 'agent:queue-dock.copy-draft-failed')}</p>
 ) : null}
 </div> : null;
 return <section className="box-border flex-none mt-0 mx-auto mb-[calc(0px-var(--dsh-composer-stack-gap)-3px)] w-[calc(100%-2*var(--dsh-composer-side-clearance)-4*var(--dsh-composer-dock-inset))] max-w-[calc(var(--dsh-composer-card-max-width)-4*var(--dsh-composer-dock-inset))]" aria-label={tx('agent:queue-dock.queue')} aria-busy={pendingOperation} data-queue-dock="">
 <div className="overflow-hidden w-full px-0 py-[2px] [border:1px_solid_var(--border)] border-b-0! rounded-t-[var(--radius-lg)] rounded-b-none bg-popover [--dsh-scrollbar-thumb:var(--scroll-thumb)] [--dsh-scrollbar-thumb-hover:var(--scroll-hover)]">
 {count > 1 ? <button type="button" className="box-border flex items-center gap-[10px] w-full h-[36px] px-[12px] py-[4px] border-none rounded-md bg-transparent text-foreground text-left cursor-pointer focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:-outline-offset-2 disabled:cursor-default" aria-expanded={listed} disabled={!!draft || !!operation} aria-controls={listId} onClick={() => setCollapsed(value => !value)}>
 <QueueGlyph /><span className="flex-auto min-w-0 [font-family:Inter,var(--font-sans)] text-[13px] font-medium leading-[24px]">{queued === 1 ? tx('inbound:queuedOne') : `${queued} ${tx('agent:queue-dock.queued')}`}</span>
 {/* A collapsed header keeps sending/accepted provisional submissions visible. */}
 {!listed && echoes.length > 0 ? <span className="flex-none text-muted-foreground [font:var(--type-xs-13)] whitespace-nowrap" role="status">{tx('agent:submission.sending')}</span> : null}
 <span className="grid flex-none place-items-center text-muted-foreground w-[14px] h-[14px]" aria-hidden>{listed ? <IconChevronDownOutline14 /> : <IconChevronUpOutline14 />}</span>
 </button> : null}
 {count > 0 ? <ul id={listId} className="max-h-[180px] m-0 p-0 overflow-y-auto list-none" hidden={!listed}>
 {listed && rows.map(row => {
 const attachments = queueAttachments(row.message.content, attachmentMetadata);
 const previewText = attachments.length > 0 ? rowTextPreview(row.message.content) : contentPreview(tx, row.message.content);
 const editableText = row.message.content.length && row.message.content.every(block => block.type === 'text')
 ? row.message.content.map(block => block.text).join('') : undefined;
 const editBlockedReason = row.deferred
 ? tx('inbound:preview')
 : editableText === undefined
 ? tx('agent:queue-dock.text-only-editing')
 : draft
 ? tx('agent:queue-dock.finish-or-discard-draft')
 : undefined;
 const editDisabled = locked || !edit || !!editBlockedReason;
 const removeDisabled = locked || !remove;
 const steerDisabled = locked || !steer || !running;
 return <li key={`inbound:${row.sequence}`} className="qd-row box-border flex items-center gap-[10px] w-full min-h-[36px] pt-[4px] pr-[5px] pb-[4px] pl-[12px] rounded-md [.qd-row+&]:shadow-[inset_0_1px_0_var(--border)]" data-inbound-sequence={row.sequence} data-message-id={row.message.id}>
 {count === 1 ? <QueueGlyph /> : null}
 {currentDraft === row && !staleDraft ? editor : <>
 {attachments.length > 0 ? (
 <span className="flex flex-none gap-[4px] min-w-0 max-w-[55%] overflow-hidden [.qd-pending_&]:shrink">
 {attachments.map((item, index) => item.type === 'image'
 ? <QueueThumb key={`${item.artifactId ?? item.file?.name ?? ''}:${index}`} artifactId={item.artifactId} file={item.file} label={item.alt || tx('agent:queue-dock.image')} />
 : <QueueFile key={`${item.name}:${index}`} name={item.name} bytes={item.bytes} label={tx('agent:queue-dock.file', { name: item.name })} />)}
 </span>
 ) : null}
 <span className="flex-auto min-w-0 overflow-hidden [font:var(--type-xs-13)] [font-family:Inter,var(--font-sans)] text-foreground text-ellipsis whitespace-nowrap">{previewText}</span>
 {row.message.source !== 'human' && <QueueSource key={row.message.id} row={row} inspection={inspection} />}
 {row.message.source === 'human' && row.message.kind === 'queued_message' ? <div className="flex flex-none items-center gap-[8px] flex-wrap">
 <Tooltip label={tx('agent:queue-dock.edit')} side="bottom" delayMs={500} disabled={editDisabled}>
 <button
 ref={element => {
 if (element) editButtons.current.set(row.sequence, element);
 else editButtons.current.delete(row.sequence);
 }}
 aria-label={tx('agent:queue-dock.edit')}
 type="button"
 className="min-h-[32px] px-[8px] py-[4px] border-0 rounded-sm bg-transparent text-foreground text-[12px] cursor-pointer [&[aria-label]]:grid [&[aria-label]]:flex-none [&[aria-label]]:place-items-center [&[aria-label]]:w-[28px] [&[aria-label]]:h-[28px] [&[aria-label]]:min-h-0 [&[aria-label]]:p-0 [&[aria-label]]:rounded-full [&[aria-label]]:text-muted-foreground hover:not-disabled:bg-accent disabled:opacity-45 disabled:cursor-default focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:-outline-offset-2"
 disabled={editDisabled}
 title={editBlockedReason}
 onClick={() => {
 clearCopyState();
 setDraft({ expected: expected(row), messageId: row.message.id, text: editableText ?? '' });
 setNotice('');
 }}
 ><IconEditOutline16 size={14} /></button>
 </Tooltip>
 <Tooltip label={tx('agent:queue-dock.remove')} side="bottom" delayMs={500} disabled={removeDisabled}>
 <button aria-label={tx('agent:queue-dock.remove')} type="button" className="min-h-[32px] px-[8px] py-[4px] border-0 rounded-sm bg-transparent text-foreground text-[12px] cursor-pointer [&[aria-label]]:grid [&[aria-label]]:flex-none [&[aria-label]]:place-items-center [&[aria-label]]:w-[28px] [&[aria-label]]:h-[28px] [&[aria-label]]:min-h-0 [&[aria-label]]:p-0 [&[aria-label]]:rounded-full [&[aria-label]]:text-muted-foreground hover:not-disabled:bg-accent disabled:opacity-45 disabled:cursor-default focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:-outline-offset-2" disabled={removeDisabled} onClick={() => { if (remove) void apply(() => remove(expected(row)), 'remove'); }}><IconTrashOutline16 size={14} /></button>
 </Tooltip>
 <Tooltip label={tx('agent:queue-dock.steer')} side="bottom" delayMs={500} disabled={steerDisabled}>
 <button aria-label={tx('agent:queue-dock.steer')} type="button" className="min-h-[32px] px-[8px] py-[4px] border-0 rounded-sm bg-transparent text-foreground text-[12px] cursor-pointer [&[aria-label]]:grid [&[aria-label]]:flex-none [&[aria-label]]:place-items-center [&[aria-label]]:w-[28px] [&[aria-label]]:h-[28px] [&[aria-label]]:min-h-0 [&[aria-label]]:p-0 [&[aria-label]]:rounded-full [&[aria-label]]:text-muted-foreground hover:not-disabled:bg-accent disabled:opacity-45 disabled:cursor-default focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:-outline-offset-2" disabled={steerDisabled} title={running ? undefined : tx('agent:queue-dock.steer-unavailable')} onClick={() => { if (steer) void apply(() => steer(expected(row)), 'steer'); }}><IconSendOutline14 size={14} /></button>
 </Tooltip>
 </div> : null}
 </>}
 {currentDraft === row && staleDraft && !detachedDraft ? editor : null}
 </li>;
 })}
 {listed && loadMore && <li>
 {pageError && <p role="alert">{pageError}</p>}
 <Button variant="ghost" size="sm" disabled={loadingMore || disabled} onClick={loadMore}>{tx(loadingMore ? 'common:activity.loading' : 'inbound:more')}</Button>
 </li>}
 {listed && echoes.map(submission => {
 const isSending = Boolean(submission.sendingInputId);
 const { attachments, previewBlocks } = submissionAttachments(submission.content ?? [], attachmentMetadata);
 const previewText = previewBlocks.length > 0 ? contentPreview(tx, previewBlocks) : '';
 return <li
 key={isSending ? `sending:${submission.sendingInputId}` : `accepted:${submission.messageId}`}
 className={`qd-row box-border flex items-center gap-[10px] w-full min-h-[36px] pt-[4px] pr-[5px] pb-[4px] pl-[12px] rounded-md [.qd-row+&]:shadow-[inset_0_1px_0_var(--border)] qd-pending`}
 data-submission-echo=""
 data-sending-input-id={submission.sendingInputId}
 data-accepted-message-id={isSending ? undefined : submission.messageId}
 >
 {count === 1 ? <QueueGlyph /> : null}
 {attachments.length > 0 ? (
 <span className="flex flex-none gap-[4px] min-w-0 max-w-[55%] overflow-hidden [.qd-pending_&]:shrink">
 {attachments.map((item, index) => item.type === 'image'
 ? <QueueThumb key={`${item.artifactId ?? item.file?.name ?? ''}:${index}`} artifactId={item.artifactId} file={item.file} label={item.alt || tx('agent:queue-dock.image')} />
 : <QueueFile key={`${item.name}:${index}`} name={item.name} bytes={item.bytes} label={tx('agent:queue-dock.file', { name: item.name })} />)}
 </span>
 ) : null}
 <span className="flex-auto min-w-0 overflow-hidden [font:var(--type-xs-13)] [font-family:Inter,var(--font-sans)] text-foreground text-ellipsis whitespace-nowrap">{previewText}</span>
 <span className="flex-none text-muted-foreground [font:var(--type-xs-13)] whitespace-nowrap" role="status">{tx('agent:submission.sending')}</span>
 <div className="flex flex-none items-center gap-[8px] flex-wrap">
 <button type="button" className="min-h-[32px] px-[8px] py-[4px] border-0 rounded-sm bg-transparent text-foreground text-[12px] cursor-pointer [&[aria-label]]:grid [&[aria-label]]:flex-none [&[aria-label]]:place-items-center [&[aria-label]]:w-[28px] [&[aria-label]]:h-[28px] [&[aria-label]]:min-h-0 [&[aria-label]]:p-0 [&[aria-label]]:rounded-full [&[aria-label]]:text-muted-foreground hover:not-disabled:bg-accent disabled:opacity-45 disabled:cursor-default focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:-outline-offset-2" aria-label={tx('agent:queue-dock.edit')} title={tx('agent:submission.sending')} disabled><IconEditOutline16 size={14} /></button>
 <button type="button" className="min-h-[32px] px-[8px] py-[4px] border-0 rounded-sm bg-transparent text-foreground text-[12px] cursor-pointer [&[aria-label]]:grid [&[aria-label]]:flex-none [&[aria-label]]:place-items-center [&[aria-label]]:w-[28px] [&[aria-label]]:h-[28px] [&[aria-label]]:min-h-0 [&[aria-label]]:p-0 [&[aria-label]]:rounded-full [&[aria-label]]:text-muted-foreground hover:not-disabled:bg-accent disabled:opacity-45 disabled:cursor-default focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:-outline-offset-2" aria-label={tx('agent:queue-dock.remove')} title={tx('agent:submission.sending')} disabled><IconTrashOutline16 size={14} /></button>
 <button type="button" className="min-h-[32px] px-[8px] py-[4px] border-0 rounded-sm bg-transparent text-foreground text-[12px] cursor-pointer [&[aria-label]]:grid [&[aria-label]]:flex-none [&[aria-label]]:place-items-center [&[aria-label]]:w-[28px] [&[aria-label]]:h-[28px] [&[aria-label]]:min-h-0 [&[aria-label]]:p-0 [&[aria-label]]:rounded-full [&[aria-label]]:text-muted-foreground hover:not-disabled:bg-accent disabled:opacity-45 disabled:cursor-default focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:-outline-offset-2" aria-label={tx('agent:queue-dock.steer')} title={tx('agent:submission.sending')} disabled><IconSendOutline14 size={14} /></button>
 </div>
 </li>;
 })}
 </ul> : null}
 {detachedDraft ? <div className={count > 0 ? "box-border flex items-center gap-[10px] w-full px-[5px] pl-[12px] py-[6px] shadow-[inset_0_1px_0_var(--border)]" : "box-border flex items-center gap-[10px] w-full px-[5px] pl-[12px] py-[6px]"} data-queue-draft="detached">
 {count === 0 ? <QueueGlyph /> : null}
 {editor}
 </div> : null}
 {notice && (!detachedDraft || operation) ? <p className="px-[12px] py-[8px] text-[13px]" role="status">{notice}</p> : null}
 </div>
 </section>;
}
