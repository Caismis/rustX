import { assign, enqueueActions, fromPromise, raise, setup, stateIn, type ActorRefFrom, type SnapshotFrom } from 'xstate';
import type { ConfigurationApplication, Model, SourceMutation, SourceSettings } from '../../../../../protocol/app-server/v100';
import { isOutcomeUncertain, RpcFailure } from '../../../client/errors';
import type { ConnectionState } from '../../../client/contracts';
import { WorkspaceHostError } from '../../../../shared/workspaces/host';
import { applicationScope, revisionSelector, selectedRevision, separateUnitsInDocument, type RevisionSelector, type SettingsTarget } from '../projection';
import type { ConfigurationPort, WriteOutcome } from './port';
import { editingCompletion, unitTransactionMachine, type UnitRefusal } from './unit-transaction';

export type UnitTransactionRef = ActorRefFrom<typeof unitTransactionMachine>;

type WriteFailureKind = 'conflict' | 'rejected' | 'uncertain';

/** Where this target's last submitted mutation stands, projected from the
 * `mutation` region alone. It is a fact about the mutation, so neither a
 * connection generation replacement nor a successful read changes it; only a
 * new submission does. */
export type MutationOutcome =
  | { kind: 'none' }
  | { kind: 'submitting' }
  /** Definitively committed; its authoritative observation is still owed. */
  | { kind: 'committed' }
  /** Committed, and the observation that followed it is `observed` or
   * explicitly unavailable. Never "unsaved" and never "applied". */
  | { kind: 'saved'; observed: boolean }
  | UnitRefusal;

export interface SettingsTargetContext {
  /** The one owner this actor is bound to for its whole lifetime. Session focus
   * never retargets it; only authority replacement retires it. */
  readonly target: SettingsTarget;
  /** The native authority of this exact target, fixed for the actor's life:
   * endpoint, target and Product Host access are all part of its identity. */
  readonly port: ConfigurationPort;
  connection: ConnectionState;
  /** The App Server connection generation. A new generation retires this
   * lifetime's observation but never its editing transactions or the outcome
   * of a mutation already submitted. */
  generation: number;
  /** The native application publication of exactly this target's source scope,
   * as its `ConfigurationPort` projects it from the client's publications. A
   * level, never an edge. No other scope's publication — a Session, another
   * Workspace, anything else native publishes — ever reaches this actor, so none
   * can retry, refresh, unblock or advance its reads. */
  publication: ConfigurationApplication | undefined;
  /** The latest adopted authoritative projection of the *current* presentation
   * attachment and connection generation. Only authoritative reads reach it: a
   * write acknowledgement is not a projection. This field being present is
   * exactly what "authoritative observation established" means, so it is
   * written only by `adoptProjection` and demoted at every lifetime boundary. */
  observation?: SourceSettings;
  /** The last observation, demoted when the presentation attachment or the
   * connection generation that established it ended. Stale presentation data
   * only: no guard, action or convergence decision reads it. Retaining the last
   * observation for presentation is never declaring it the fresh authority of a
   * newly attached presentation. */
  staleObservation?: SourceSettings;
  /** Owned by the `authority` region alone and scoped to the connection
   * generation that observed it. A successful read clears only this and the
   * convergence report it re-answers; it never erases a mutation outcome. */
  readError: string;
  /** Owned by the `authority` region: the authoritative read issued after a
   * native publication settled measurably below it. An observation fact of one
   * connection generation, re-answered by every adopted read. */
  convergenceError: string;
  /** Owned by the `mutation` region: native's rejection of the last submitted
   * mutation, present exactly while `mutation.rejected` is active. Conflict and
   * unknown outcome carry no detail beyond their state. The outcome belongs to
   * the mutation, not to the connection generation it was observed on, so only
   * a new submission, or discarding the intent it rejected, replaces it. */
  rejection?: string;
  /** Owned by the `maintenance` region: why the last explicit rescan failed. */
  maintenanceError: string;
  /** The publication version the read in flight was started to observe, so a
   * read that settles below it is reported as measurably stale exactly once
   * instead of driving another read. */
  chasing?: bigint;
  /** The last source mutation that crossed the native submission boundary and
   * settled — definitively committed, conflicted, rejected or with an unknown
   * outcome — while no authoritative read issued after that settlement has been
   * adopted yet. For a commit it carries the revision that commit produced.
   *
   * This is the post-settlement read obligation, and it is a different fact
   * from the settled transaction's own outcome. A read discharges it when it was
   * issued after the settlement, or — for a commit, whenever it was issued —
   * when it already carries exactly the committed revision, which is a direct
   * observation of the commit. While it stands, the observation this target
   * holds is known to predate the settlement, so it admits no new source
   * mutation (see `admitsSourceMutation`). */
  unobservedSettlement?: { identity: string; selector: RevisionSelector; committed: boolean; revision?: string; expected?: string };
  /** The mutation in flight: its owning transaction, the token that identifies
   * it, its non-sensitive revision selector and the exact CAS revision it is
   * fenced on. Deliberately never the authored payload. */
  submission?: { identity: string; token: number; selector: RevisionSelector; expected: string };
  /** The unit whose mutation the `mutation` region's current outcome is
   * about. Set by the submission that produces the outcome, so discarding that
   * unit's browser intent can retire a failed outcome that describes it. */
  outcomeUnit?: string;
  /** A retired unit's proven editor completion. New authoring or submission
   * invalidates it; native mutation outcomes retain their separate meaning. */
  completions: Record<string, number>;
  /** The read order a Workspace write reserved for its own authoritative
   * reread, named by the token of the submission that reserved it.
   *
   * This is observation publication authority, and it is a different fact from
   * `submission`, the write transaction that will eventually deliver the
   * reread. The transaction may outlive its connection generation and any
   * number of presentation attachments, and still settles. The reservation may
   * not: it is taken only when the `authority` region enters `awaitingWrite`
   * for that submission, and it is revoked by the first of a newer
   * authoritative read starting, its connection generation being replaced, or
   * the write ending. Revocation is permanent — nothing but a new submission
   * ever takes a reservation — so no later `ATTACH` can restore publication
   * authority that a replacement or a newer read took away. `DETACH` alone
   * neither takes nor revokes it.
   *
   * The reservation also records the native publication watermark it was
   * established against: the version published for this target's own source
   * scope at that moment.
   * Approval writes compare the returned application version directly before
   * adoption. For other writes, the Host's reread answers every
   * publication up to that watermark and no newer one. Whether a later
   * publication supersedes the reservation is decided against this watermark
   * alone — never against the current presentation observation, which every
   * `ATTACH` demotes. */
  rereadReservation?: { token: number; publication?: bigint };
  /** One live transaction actor per native semantic unit whose transaction
   * still owns something: browser intent, a pinned CAS base or a definitive
   * commit whose observation is owed. Owned here, not by the editors that
   * render them. A transaction that owns nothing announces its own retirement
   * and is stopped and removed at once, so touched units do not accumulate
   * over a long-lived target; a later edit starts a fresh transaction from the
   * revision the editor then presents. */
  units: Record<string, UnitTransactionRef>;
  /** Per unit identity, how many times its owner reset what editors present:
   * a discarded intent, a reviewed revision, or a retired transaction (a
   * discard or a settled commit with nothing left to own). It outlives the
   * transactions it counts, so an editor tells an owner reset apart from a new
   * transaction beginning, and from an unrelated source observation. */
  resets: Record<string, number>;
  nextToken: number;
}

export type SettingsTargetEvent =
  | { type: 'TRANSPORT'; connection: ConnectionState; generation: number; publication: ConfigurationApplication | undefined }
  | { type: 'ATTACH' }
  | { type: 'DETACH' }
  | { type: 'REFRESH' }
  | { type: 'RECONCILE' }
  | { type: 'UNIT.EDIT'; identity: string; selector: RevisionSelector; revision: string; value: unknown }
  | { type: 'UNIT.RESTORE'; identity: string; selector: RevisionSelector; revision: string; value: unknown }
  | { type: 'UNIT.REVIEW'; identity: string }
  | { type: 'UNIT.DISCARD'; identity: string }
  | { type: 'UNIT.SUBMIT'; identity: string; selector: RevisionSelector; revision: string; mutation: SourceMutation }
  | { type: 'UNIT.RETIRED'; identity: string }
  | { type: 'UNIT.RESET'; identity: string }
  /** Raised once `UNIT.DISCARD` has been forwarded to the unit, so the
   * `mutation` region answers the same gesture from whatever state it is in. */
  | { type: 'INTENT.DISCARDED'; identity: string }
  | { type: 'READ.FORCE' }
  | { type: 'READ.ADOPT'; projection: SourceSettings }
  | { type: 'READ.REREAD_FAILED'; error: unknown }
  | { type: 'WRITE.STARTED' }
  /** An authoritative read issued after the last definitive commit observed it. */
  | { type: 'COMMIT.OBSERVED' }
  | { type: 'COMMIT.UNOBSERVED' }
  /** A definitive commit now awaits an authoritative observation. Raised by the
   * `mutation` region at the moment the acknowledgement is recorded, so the
   * `authority` region classifies it from whatever state it is actually in
   * rather than from the state it happened to be in earlier. */
  | { type: 'COMMIT.PENDING' }
  /** This connection generation has been replaced. */
  | { type: 'GENERATION.REPLACED' }
  | { type: 'TRIGGER' };

function publicationObligation(context: SettingsTargetContext): bigint | undefined {
  const held = context.observation;
  if (!held) return 0n;
  const publication = context.publication;
  if (!publication) return undefined;
  const settled = held.application?.scope === publication.scope ? held.application.version : undefined;
  return settled === undefined || BigInt(settled) < BigInt(publication.version) ? BigInt(publication.version) : undefined;
}

function publishedVersion(context: SettingsTargetContext): bigint | undefined {
  return context.publication ? BigInt(context.publication.version) : undefined;
}

function publicationAdvanced(context: SettingsTargetContext): boolean {
  const reservation = context.rereadReservation;
  const published = publishedVersion(context);
  return context.connection === 'connected' && reservation !== undefined && published !== undefined
    && (reservation.publication === undefined || published > reservation.publication);
}

function samePublication(a: ConfigurationApplication | undefined, b: ConfigurationApplication | undefined): boolean {
  return a?.scope === b?.scope && a?.version === b?.version;
}

type SubmissionAdmission = Pick<SettingsTargetContext, 'connection' | 'readError' | 'observation' | 'submission' | 'unobservedSettlement'>;

/** Whether this target admits a new source mutation now. This is the one
 * target-wide admission fact: every semantic unit's submission is decided by
 * it, the `UNIT.SUBMIT` guard and the presentation alike.
 *
 * A new source mutation may start only against a current authoritative
 * observation of a live connection that no read failure has invalidated, and
 * only once no earlier source mutation still owns the mutation / observation
 * barrier: none is natively submitting (`submission`), and none has settled
 * without an authoritative read issued after its settlement having been
 * adopted (`unobservedSettlement`). A unit refused here keeps its draft; the
 * browser neither queues nor replays its mutation. */
export function admitsSourceMutation(context: SubmissionAdmission): boolean {
  return context.connection === 'connected' && !context.readError && context.observation !== undefined
    && context.submission === undefined && context.unobservedSettlement === undefined;
}

function classifyWriteFailure(cause: unknown): WriteFailureKind {
  if ((cause instanceof RpcFailure && cause.error.data?.kind === 'source_conflict')
    || (cause instanceof WorkspaceHostError && cause.kind === 'source_conflict')) return 'conflict';
  if (isOutcomeUncertain(cause) || (cause instanceof WorkspaceHostError && cause.uncertain)) return 'uncertain';
  return 'rejected';
}


function unitRevision(projection: SourceSettings, selector: RevisionSelector): string | undefined {
  try { return selectedRevision(projection, selector); } catch { return undefined; }
}

/** The Settings authority of exactly one target.
 *
 * Two facts are genuinely independent and are therefore two regions:
 *
 * - `authority` owns every authoritative read of this target and is the single
 *   convergence owner. Read ordering is structural, not a comparison: starting
 *   a newer read *stops* the older read actor, so an older response can never
 *   be delivered at all, whatever order the network answers in.
 * - `mutation` owns the one source mutation this presentation may have in
 *   flight, and records where it ended up.
 *
 * The lifetimes this actor sits between are explicit, and deliberately nested
 * rather than collapsed:
 *
 * - *App Server authority* — the actor is created per (endpoint, authority
 *   revision, target) and retired when that authority is replaced, so an old
 *   lifetime can never publish into its replacement. A retired actor outlives
 *   its authority only while `mutationInFlight` holds.
 * - *connection generation* — inside one authority, `authority.attached` is
 *   entered by exactly one generation and re-entered by its replacement. An
 *   observation belongs to the generation that acquired it: once a newer
 *   generation is current, no read, read failure, Workspace-owned reread or
 *   convergence comparison from the older one can become authoritative, because
 *   the state that owned them has been left, their actor stopped and the
 *   write-owned reread reservation revoked — attached or not, and for good.
 * - *transaction* — the per-unit actors in `units` live until they own nothing,
 *   bounded by the authority lifetime and *across* generation changes, so a
 *   definitive acknowledgement
 *   settles the exact transaction that submitted it even after its editor, the
 *   whole Settings surface, or the connection it was submitted on is gone. What
 *   such a late acknowledgement may never do is publish its generation's
 *   observation into the new one: the pending write (`submission`) and the
 *   authority of its reread to publish (`rereadReservation`) are separate
 *   facts, and only the first outlives the generation.
 * - *presentation* — `ATTACH` / `DETACH`. A detached presentation reads
 *   nothing; a mutation already in flight still settles. `DETACH` retains
 *   editing transactions; `ATTACH` revalidates authoritative observation: the
 *   previous observation is demoted to stale presentation data, so every new
 *   presentation attachment must establish a fresh authoritative read — its
 *   own, or a still-reserved write-owned reread — before any observation is
 *   current again. */
export const settingsTargetMachine = setup({
  types: {
    context: {} as SettingsTargetContext,
    events: {} as SettingsTargetEvent,
    input: {} as {
      target: SettingsTarget; port: ConfigurationPort; connection: ConnectionState;
      generation: number; publication: ConfigurationApplication | undefined;
    },
    tags: {} as 'mutationInFlight',
  },
  actors: {
    readSource: fromPromise(({ input }: { input: { port: ConfigurationPort } }) => input.port.read()),
    writeSource: fromPromise(({ input }: { input: { port: ConfigurationPort; expected: string; mutation: SourceMutation } }) =>
      input.port.write(input.expected, input.mutation)),
    reconcileSource: fromPromise(({ input }: { input: { port: ConfigurationPort } }) => input.port.reconcile()),
    unitTransaction: unitTransactionMachine,
  },
  guards: {
    owesRead: ({ context }) => context.connection === 'connected'
      && (context.unobservedSettlement !== undefined || publicationObligation(context) !== undefined),
    publicationSupersedesReservation: ({ context }) => {
      const selector = context.submission?.selector;
      if (selector?.kind === 'config' && selector.unit === 'approval') return false;
      return publicationAdvanced(context);
    },
    admitsSourceMutation: ({ context }) => admitsSourceMutation(context),
    cannotObserve: ({ context }) => context.connection !== 'connected',
    convergenceSatisfied: ({ context }) => publicationObligation(context) === undefined,
    convergenceAdvanced: ({ context }) => {
      const remaining = publicationObligation(context);
      return remaining !== undefined && (context.chasing === undefined || remaining > context.chasing);
    },
    applicationUnmeasurable: ({ context }) => {
      const held = context.observation;
      return !held || held.application?.scope !== applicationScope(held.target);
    },
    carriesOwnedReread: ({ event }) => (event as unknown as { output?: WriteOutcome }).output?.reread !== undefined,
    portOwnsReread: ({ context }) => context.port.ownsReread,
    holdsRereadReservation: ({ context }) => context.rereadReservation !== undefined,
    generationChanged: ({ context, event }) => event.type === 'TRANSPORT' && event.generation !== context.generation,
    transportChanged: ({ context, event }) => event.type === 'TRANSPORT'
      && (event.connection !== context.connection || !samePublication(event.publication, context.publication)),
    isConflict: ({ event }) => classifyWriteFailure((event as unknown as { error: unknown }).error) === 'conflict',
    readPredatesCommit: stateIn({ authority: { attached: { reading: 'predatesCommit' } } }),
    isUncertain: ({ event }) => classifyWriteFailure((event as unknown as { error: unknown }).error) === 'uncertain',
    discardsOutcomeUnit: ({ context, event }) => event.type === 'INTENT.DISCARDED' && event.identity === context.outcomeUnit,
  },
  actions: {
    applyTransport: assign({
      connection: ({ context, event }) => event.type === 'TRANSPORT' ? event.connection : context.connection,
      generation: ({ context, event }) => event.type === 'TRANSPORT' ? event.generation : context.generation,
      publication: ({ context, event }) => event.type === 'TRANSPORT' ? event.publication : context.publication,
    }),
    retireObservation: assign({
      observation: () => undefined, staleObservation: () => undefined,
      readError: () => '', convergenceError: () => '',
      chasing: () => undefined,
    }),
    demoteObservation: assign({
      observation: () => undefined,
      staleObservation: ({ context }) => context.observation ?? context.staleObservation,
    }),
    recordChasing: assign({ chasing: ({ context }) => publicationObligation(context) }),
    reserveOwnedReread: assign({
      rereadReservation: ({ context }) => ({ token: context.submission!.token, publication: publishedVersion(context) }),
    }),
    revokeRereadReservation: assign({ rereadReservation: () => undefined }),
    reportStaleApplication: assign({
      convergenceError: ({ context }) => {
        const held = context.observation!;
        return `Native ${applicationScope(held.target)} published application version ${context.chasing}, but the authoritative read issued after it settled at ${held.application?.version}.`;
      },
    }),
    recordReadFailure: assign({ readError: ({ event }) => String((event as unknown as { error?: unknown }).error) }),
    recordRereadFailure: assign({
      readError: ({ event }) => `Saved, but the authoritative reread failed. Application status is uncertain. ${String((event as unknown as { error: unknown }).error)}`,
    }),
    classifyUnobservedCommit: enqueueActions(({ context, enqueue }) => {
      if (context.unobservedSettlement?.committed) enqueue.raise({ type: 'COMMIT.UNOBSERVED' });
    }),

    /** The one commit point at which an authoritative projection becomes this
     * presentation's truth.
     *
     * Only an authoritative read reaches here — an ordinary read or the reread
     * a Workspace write owns — and only from a state that still owns the read
     * order. Adopting broadcasts the exact revision each live transaction is
     * settled by, so an acknowledged mutation retires even when the editor, or
     * the whole dialog, that submitted it is gone. Adopting also drops the
     * demoted stale copy: once a fresh observation exists, nothing presents
     * the old one.
     *
     * `postCommit` states whether the read was issued after every mutation
     * settlement this target has recorded. Only such a read is the
     * post-settlement observation a settlement awaits: it discharges the
     * observation obligation — and with it the submission barrier — and it
     * tells each transaction that a revision other than its committed one is a
     * real divergence. A read issued before the latest commit is still this
     * target's authoritative observation; unless it already carries the
     * committed revision it is evidence about the source before that commit, so
     * it discharges nothing and the standing obligation drives the post-commit
     * read. A failed mutation's settlement forces a new read at once, which
     * stops every read issued before it, so no read that predates a failure
     * can be adopted after it. */
    adoptProjection: enqueueActions(({ context, event, enqueue }, params: { postCommit: boolean }) => {
      const projection = (event as unknown as { output?: SourceSettings; projection?: SourceSettings }).output
        ?? (event as unknown as { projection: SourceSettings }).projection;
      enqueue.assign({ observation: () => projection, readError: () => '', convergenceError: () => '', staleObservation: () => undefined });
      const settlement = context.unobservedSettlement;
      for (const unit of Object.values(context.units)) {
        const { identity, selector, draft } = unit.getSnapshot().context;
        const revision = unitRevision(projection, selector);
        if (revision === undefined) continue;
        const ownCommit = settlement?.committed && revision === settlement.revision ? settlement : undefined;
        if (ownCommit?.selector.kind === 'config' && ownCommit.selector.removesModels
          && selector.kind === 'config' && selector.unit === 'model' && selector.entry && draft) {
          const before = context.observation ?? context.staleObservation;
          const model = before?.[projection.target.kind]?.authored?.models?.[selector.entry] ?? draft.value as Model;
          if (model.provider === ownCommit.selector.entry) enqueue.sendTo(unit, { type: 'DISCARD' });
        }
        const previousRevision = ownCommit && identity !== ownCommit.identity && separateUnitsInDocument(selector, ownCommit.selector)
          ? ownCommit.expected : undefined;
        enqueue.sendTo(unit, { type: 'OBSERVED', revision, postCommit: params.postCommit, previousRevision });
      }
      if (settlement && (params.postCommit || (settlement.revision !== undefined && unitRevision(projection, settlement.selector) === settlement.revision))) {
        enqueue.assign({ unobservedSettlement: () => undefined });
        if (settlement.committed) enqueue.raise({ type: 'COMMIT.OBSERVED' });
      }
    }),

    ensureUnit: enqueueActions(({ context, event, enqueue }) => {
      const request = event as Extract<SettingsTargetEvent, { type: 'UNIT.EDIT' | 'UNIT.RESTORE' | 'UNIT.SUBMIT' }>;
      if (context.units[request.identity]) return;
      enqueue.assign({
        completions: Object.fromEntries(Object.entries(context.completions).filter(([identity]) => identity !== request.identity)),
        units: ({ context: current, spawn }) => ({
          ...current.units,
          [request.identity]: spawn('unitTransaction', {
            id: `unit:${request.identity}`,
            input: { identity: request.identity, selector: request.selector, revision: request.revision },
          }),
        }),
      });
    }),
    forwardEdit: enqueueActions(({ context, event, enqueue }) => {
      const request = event as Extract<SettingsTargetEvent, { type: 'UNIT.EDIT' }>;
      const unit = context.units[request.identity];
      if (unit) enqueue.sendTo(unit, { type: 'EDIT', value: request.value });
    }),
    forwardRestore: enqueueActions(({ context, event, enqueue }) => {
      const request = event as Extract<SettingsTargetEvent, { type: 'UNIT.RESTORE' }>;
      const unit = context.units[request.identity];
      if (unit) enqueue.sendTo(unit, { type: 'RESTORE', value: request.value });
    }),
    forwardReview: enqueueActions(({ context, event, enqueue }) => {
      const unit = context.units[(event as Extract<SettingsTargetEvent, { type: 'UNIT.REVIEW' }>).identity];
      if (unit) enqueue.sendTo(unit, { type: 'REVIEW' });
    }),
    forwardDiscard: enqueueActions(({ context, event, enqueue }) => {
      const unit = context.units[(event as Extract<SettingsTargetEvent, { type: 'UNIT.DISCARD' }>).identity];
      if (unit) enqueue.sendTo(unit, { type: 'DISCARD' });
    }),
    retireUnit: enqueueActions(({ context, event, enqueue }) => {
      const identity = (event as Extract<SettingsTargetEvent, { type: 'UNIT.RETIRED' }>).identity;
      const unit = context.units[identity];
      if (!unit) return;
      const token = editingCompletion(unit.getSnapshot());
      enqueue.stopChild(unit);
      enqueue.assign({
        completions: token === undefined
          ? Object.fromEntries(Object.entries(context.completions).filter(([key]) => key !== identity))
          : { ...context.completions, [identity]: token },
        units: ({ context: current }) => Object.fromEntries(Object.entries(current.units).filter(([key]) => key !== identity)),
      });
    }),

    countReset: assign({
      resets: ({ context, event }) => {
        const { identity } = event as Extract<SettingsTargetEvent, { type: 'UNIT.RESET' | 'UNIT.RETIRED' }>;
        return { ...context.resets, [identity]: (context.resets[identity] ?? 0) + 1 };
      },
    }),
    openSubmission: enqueueActions(({ context, event, enqueue }) => {
      const request = event as Extract<SettingsTargetEvent, { type: 'UNIT.SUBMIT' }>;
      const unit = context.units[request.identity]!;
      const token = context.nextToken;
      const selector = revisionSelector(request.mutation);
      enqueue.assign({
        nextToken: () => token + 1,
        completions: Object.fromEntries(Object.entries(context.completions).filter(([identity]) => identity !== request.identity)),
        rejection: () => undefined,
        outcomeUnit: () => request.identity,
        submission: () => ({ identity: request.identity, token, selector, expected: unit.getSnapshot().context.base }),
      });
      enqueue.sendTo(unit, { type: 'SUBMIT', token, selector });
      enqueue.raise({ type: 'WRITE.STARTED' });
    }),
    /** The definitive commit point.
     *
     * The acknowledgement confirms exactly this mutation and supplies its
     * committed revision. It is recorded on the transaction that submitted it
     * before anything interprets the reread, and it stays a committed fact even
     * if that reread fails, if this presentation has since been detached, or if
     * the whole Settings surface unmounted while it was in flight. */
    recordAcknowledgement: enqueueActions(({ context, event, enqueue }) => {
      const outcome = (event as unknown as { output: WriteOutcome }).output;
      const submission = context.submission!;
      const revision = outcome.acknowledgement.revision;
      const unit = context.units[submission.identity];
      if (unit && revision !== undefined) enqueue.sendTo(unit, { type: 'COMMITTED', token: submission.token, revision });
      enqueue.assign({
        unobservedSettlement: () => ({ identity: submission.identity, selector: submission.selector, committed: true, revision, expected: submission.expected }),
        submission: () => undefined,
        rereadReservation: () => undefined,
      });
    }),
    offerOwnedReread: enqueueActions(({ context, event, enqueue }) => {
      const { reread } = (event as unknown as { output: WriteOutcome }).output;
      if (!reread || context.rereadReservation === undefined || context.rereadReservation.token !== context.submission?.token) return;
      const published = context.publication;
      const needsRead = reread.status === 'observed'
        ? published && (reread.projection.application?.scope !== published.scope
          || BigInt(reread.projection.application.version) < BigInt(published.version))
        : publicationAdvanced(context);
      if (needsRead) {
        enqueue.raise({ type: 'READ.FORCE' });
        return;
      }
      enqueue.raise(reread.status === 'observed'
        ? { type: 'READ.ADOPT', projection: reread.projection }
        : { type: 'READ.REREAD_FAILED', error: reread.error });
    }),
    recordWriteFailure: enqueueActions(({ context, event, enqueue }) => {
      const submission = context.submission!;
      const unit = context.units[submission.identity];
      const error = (event as unknown as { error: unknown }).error;
      const kind = classifyWriteFailure(error);
      const refusal: UnitRefusal = kind === 'rejected' ? { kind, detail: String(error) } : { kind };
      if (unit) enqueue.sendTo(unit, { type: 'FAILED', token: submission.token, refusal });
      enqueue.assign({
        submission: () => undefined,
        rereadReservation: () => undefined,
        unobservedSettlement: () => ({ identity: submission.identity, selector: submission.selector, committed: false }),
      });
    }),
    recordRejection: assign({ rejection: ({ event }) => String((event as unknown as { error: unknown }).error) }),
    forgetOutcome: assign({ rejection: () => undefined, outcomeUnit: () => undefined }),
  },
}).createMachine({
  id: 'settingsTarget',
  context: ({ input }) => ({
    target: input.target,
    port: input.port,
    connection: input.connection,
    generation: input.generation,
    publication: input.publication,
    readError: '',
    convergenceError: '',
    maintenanceError: '',
    units: {},
    completions: {},
    resets: {},
    nextToken: 1,
  }),
  type: 'parallel',
  states: {
    authority: {
      initial: 'suspended',
      on: {
        ATTACH: [
          { guard: 'holdsRereadReservation', target: '.attached.awaitingWrite', actions: 'demoteObservation' },
          { target: '.attached', actions: 'demoteObservation' },
        ],
        DETACH: { target: '.suspended', actions: 'demoteObservation' },
      },
      states: {
        suspended: {},

        attached: {
          initial: 'idle',
          on: { 'GENERATION.REPLACED': { target: 'attached', reenter: true } },
          states: {
            idle: {
              always: [
                { guard: 'owesRead', target: 'reading' },
                { guard: 'cannotObserve', target: 'blocked' },
              ],
              on: {
                REFRESH: 'reading',
                'READ.FORCE': 'reading',
                'WRITE.STARTED': { guard: 'portOwnsReread', target: 'awaitingWrite', actions: 'reserveOwnedReread' },
              },
            },
            reading: {
              entry: ['revokeRereadReservation', 'recordChasing'],
              invoke: {
                src: 'readSource',
                input: ({ context }) => ({ port: context.port }),
                onDone: [
                  { guard: 'readPredatesCommit', target: 'settling', actions: { type: 'adoptProjection', params: { postCommit: false } } },
                  { target: 'settling', actions: { type: 'adoptProjection', params: { postCommit: true } } },
                ],
                onError: { target: 'blocked', actions: 'recordReadFailure' },
              },
              initial: 'current',
              states: {
                current: { on: { 'COMMIT.PENDING': 'predatesCommit' } },
                predatesCommit: {},
              },
              on: {
                REFRESH: { target: 'reading', reenter: true },
                'READ.FORCE': { target: 'reading', reenter: true },
                'WRITE.STARTED': { guard: 'portOwnsReread', target: 'awaitingWrite', actions: 'reserveOwnedReread' },
              },
            },
            awaitingWrite: {
              always: { guard: 'publicationSupersedesReservation', target: 'reading' },
              on: {
                'READ.ADOPT': { target: 'settling', actions: { type: 'adoptProjection', params: { postCommit: true } } },
                'READ.REREAD_FAILED': { target: 'blocked', actions: 'recordRereadFailure' },
                REFRESH: 'reading',
                'READ.FORCE': 'reading',
              },
            },
            settling: {
              always: [
                { guard: 'convergenceSatisfied', target: 'idle' },
                { guard: 'convergenceAdvanced', target: 'idle' },
                { guard: 'applicationUnmeasurable', target: 'blocked' },
                { target: 'blocked', actions: 'reportStaleApplication' },
              ],
            },
            blocked: {
              entry: 'classifyUnobservedCommit',
              on: {
                'COMMIT.PENDING': { actions: 'classifyUnobservedCommit' },
                TRIGGER: 'idle',
                REFRESH: 'reading',
                'READ.FORCE': 'reading',
              },
            },
          },
        },
      },
    },

    mutation: {
      initial: 'idle',
      states: {
        idle: { on: { 'UNIT.SUBMIT': { guard: 'admitsSourceMutation', target: 'submitting', actions: ['ensureUnit', 'openSubmission'] } } },
        submitting: {
          tags: 'mutationInFlight',
          invoke: {
            src: 'writeSource',
            input: ({ context, event }) => ({
              port: context.port,
              expected: context.submission!.expected,
              mutation: (event as Extract<SettingsTargetEvent, { type: 'UNIT.SUBMIT' }>).mutation,
            }),
            onDone: [
              { guard: 'carriesOwnedReread', target: 'observing', actions: [raise({ type: 'COMMIT.PENDING' }), 'offerOwnedReread', 'recordAcknowledgement'] },
              { target: 'observing', actions: ['recordAcknowledgement', raise({ type: 'READ.FORCE' })] },
            ],
            onError: [
              { guard: 'isConflict', target: 'conflicted', actions: ['recordWriteFailure', raise({ type: 'READ.FORCE' })] },
              { guard: 'isUncertain', target: 'uncertain', actions: ['recordWriteFailure', raise({ type: 'READ.FORCE' })] },
              { target: 'rejected', actions: ['recordWriteFailure', 'recordRejection', raise({ type: 'READ.FORCE' })] },
            ],
          },
        },
        observing: {
          on: {
            'COMMIT.OBSERVED': 'saved',
            'COMMIT.UNOBSERVED': 'unobserved',
          },
        },
        saved: { on: { 'UNIT.SUBMIT': { guard: 'admitsSourceMutation', target: 'submitting', actions: ['ensureUnit', 'openSubmission'] } } },
        unobserved: { on: { 'COMMIT.OBSERVED': 'saved' } },
        conflicted: {
          on: {
            'UNIT.SUBMIT': { guard: 'admitsSourceMutation', target: 'submitting', actions: ['ensureUnit', 'openSubmission'] },
            'INTENT.DISCARDED': { guard: 'discardsOutcomeUnit', target: 'idle', actions: 'forgetOutcome' },
          },
        },
        rejected: {
          on: {
            'UNIT.SUBMIT': { guard: 'admitsSourceMutation', target: 'submitting', actions: ['ensureUnit', 'openSubmission'] },
            'INTENT.DISCARDED': { guard: 'discardsOutcomeUnit', target: 'idle', actions: 'forgetOutcome' },
          },
        },
        uncertain: { on: { 'UNIT.SUBMIT': { guard: 'admitsSourceMutation', target: 'submitting', actions: ['ensureUnit', 'openSubmission'] } } },
      },
    },

    maintenance: {
      initial: 'idle',
      states: {
        idle: { on: { RECONCILE: 'reconciling' } },
        reconciling: {
          entry: assign({ maintenanceError: () => '' }),
          invoke: {
            src: 'reconcileSource',
            input: ({ context }) => ({ port: context.port }),
            onDone: { target: 'idle', actions: ['demoteObservation', raise({ type: 'READ.FORCE' })] },
            onError: { target: 'idle', actions: assign({ maintenanceError: ({ event }) => String(event.error) }) },
          },
        },
      },
    },
  },
  on: {
    TRANSPORT: [
      { guard: 'generationChanged', actions: ['applyTransport', 'retireObservation', 'revokeRereadReservation', raise({ type: 'GENERATION.REPLACED' })] },
      { guard: 'transportChanged', actions: ['applyTransport', raise({ type: 'TRIGGER' })] },
    ],
    'UNIT.EDIT': { actions: ['ensureUnit', 'forwardEdit'] },
    'UNIT.RESTORE': { actions: ['ensureUnit', 'forwardRestore'] },
    'UNIT.REVIEW': { actions: 'forwardReview' },
    'UNIT.DISCARD': { actions: ['forwardDiscard', raise(({ event }) => ({ type: 'INTENT.DISCARDED' as const, identity: event.identity }))] },
    'UNIT.RETIRED': { actions: ['retireUnit', 'countReset'] },
    'UNIT.RESET': { actions: 'countReset' },
  },
});

/** Whether this target has a native mutation in flight: submitted across the
 * native submission boundary and not yet settled on the transaction that
 * submitted it. */
export function mutationInFlight(snapshot: SnapshotFrom<typeof settingsTargetMachine>): boolean {
  return snapshot.hasTag('mutationInFlight');
}

/** The semantic unit whose definitive commit is this target's current
 * mutation outcome. It is a fact of the `mutation` region, so it survives the
 * retirement of the transaction that submitted the commit; only a new
 * submission replaces it. */
export function committedUnit(snapshot: SnapshotFrom<typeof settingsTargetMachine>): string | undefined {
  const committed = snapshot.matches({ mutation: 'observing' }) || snapshot.matches({ mutation: 'saved' })
    || snapshot.matches({ mutation: 'unobserved' });
  return committed ? snapshot.context.outcomeUnit : undefined;
}

/** The `mutation` region's outcome, for presentation. */
export function mutationOutcome(snapshot: SnapshotFrom<typeof settingsTargetMachine>): MutationOutcome {
  if (snapshot.matches({ mutation: 'submitting' })) return { kind: 'submitting' };
  if (snapshot.matches({ mutation: 'observing' })) return { kind: 'committed' };
  if (snapshot.matches({ mutation: 'saved' })) return { kind: 'saved', observed: true };
  if (snapshot.matches({ mutation: 'unobserved' })) return { kind: 'saved', observed: false };
  if (snapshot.matches({ mutation: 'conflicted' })) return { kind: 'conflict' };
  if (snapshot.matches({ mutation: 'rejected' })) return { kind: 'rejected', detail: snapshot.context.rejection! };
  if (snapshot.matches({ mutation: 'uncertain' })) return { kind: 'uncertain' };
  return { kind: 'none' };
}

/** The `mutation` region's outcome, attributed to exactly the unit it is about.
 *
 * A target reports one outcome at a time because it admits one mutation at a
 * time, but a page shows several independent units at once. Attributing the
 * outcome to its own unit is what lets each of them report its own result: a
 * committed definition and a conflicted permission are two facts about two
 * native mutations, and neither may be presented as the other's. */
export function unitOutcome(snapshot: SnapshotFrom<typeof settingsTargetMachine>, identity: string): MutationOutcome {
  return snapshot.context.outcomeUnit === identity ? mutationOutcome(snapshot) : { kind: 'none' };
}
