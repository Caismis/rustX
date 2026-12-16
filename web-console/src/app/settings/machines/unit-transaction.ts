import { and, assign, not, raise, sendParent, setup, stateIn, type SnapshotFrom } from 'xstate';
import type { RevisionSelector } from '../projection';

/** The editing transaction of exactly one native semantic unit.
 *
 * Three facts about a unit are genuinely independent, so they are three regions
 * rather than a combination of `draft?` / `pinned` / `submitting?` flags:
 *
 * - `intent`   — does this browser hold a value override for the unit;
 * - `base`     — is the CAS revision the next mutation is fenced on frozen at a
 *                revision the user reviewed, or following native authority;
 * - `mutation` — where the last submitted mutation stands natively.
 *
 * A clean Remove is exactly the combination `intent.clean` + `base.pinned`:
 * delete intent pins the reviewed revision without manufacturing a value draft.
 * A late acknowledgement of an older intent is exactly `mutation.acknowledged`
 * while `intent.dirty` already holds a newer generation.
 *
 * Whether the current source diverges from the CAS base is a fact of this
 * actor, not of the editor that renders it: `requiresReview` answers it from
 * the regions above. A definitive commit advances the base before any
 * authoritative read has observed it, so while `mutation.acknowledged` is
 * `awaitingObservation` the difference is the commit not yet observed. Once an
 * authoritative observation issued after the commit has completed, any revision
 * other than the committed one is a real external change — whatever revision
 * value it happens to carry — and `acknowledged.diverged` says so.
 *
 * The actor is owned by the Settings target actor, not by the editor that
 * renders it, so section changes and editor remounts cannot lose a pinned base,
 * and an acknowledgement settles a transaction whose editor is already gone.
 *
 * `DISCARD` abandons browser authoring intent and nothing else: the value
 * draft, and a base pinned as intent — the reviewed revision of a clean Remove
 * or of a draft whose mutation did not commit. A definitive commit is not
 * intent. While `mutation.acknowledged` holds, the base carries the committed
 * revision and the transaction still owes that commit's authoritative
 * observation and any divergence it reveals, so the pinned base, the committed
 * revision and the review requirement all survive the gesture. While a
 * mutation is in flight the intent belongs to it, and the gesture is not
 * accepted.
 *
 * A definitive commit is also the one point at which the CAS base and the
 * presented value part: the base names the committed revision at once, while
 * the authoritative projection — and every editor rendering it — still
 * carries the source before the commit until the post-commit observation
 * arrives. A draft begun in between would be fenced on the committed revision
 * yet derived from the pre-commit value, so no exact CAS could stop it from
 * silently restoring what the commit replaced. While `mutation.acknowledged`
 * is `awaitingObservation` the unit therefore accepts no `EDIT` at all: a
 * newer intent authored before the acknowledgement survives it untouched, and
 * editing resumes once an authoritative observation has either settled the
 * commit or revealed its divergence.
 *
 * The fourth region, `lifetime`, is the transaction's own ownership decision.
 * The transaction retires once it owns nothing at all — no intent, no pinned
 * base and no commit left to observe — which is a fact about the other three
 * regions, not about the event that led there. Two events can release the last
 * thing it owns: the discard gesture, and the authoritative observation that
 * settles a definitive commit. Each is answered by every region in its own
 * microstep and then raises `RELEASE`, which XState processes as the next
 * microstep, after all of them. Only `RELEASE` evaluates ownership, so the
 * decision always sees the regions *after* the releasing event: a base pinned
 * by the settled commit has already followed native authority, and a newer
 * intent is still dirty. `lifetime.retired` has no way out, so its entry
 * announces the retirement to the owning target exactly once.
 *
 * Memory only. Nothing here is persisted, merged with sources, or used as
 * runtime state. */
export interface UnitTransactionContext {
  /** Stable browser unit identity; a creation draft exists before its native
   * resource name is chosen, while an existing unit uses its mutation shape. */
  readonly identity: string;
  /** The native descriptor used to observe this unit. A creation draft binds
   * its final resource identity when it submits. Never the authored payload. */
  selector: RevisionSelector;
  /** The exact CAS revision the next mutation is fenced on. */
  base: string;
  /** The exact revision this unit's authoritative projection currently carries. */
  observed: string;
  /** This browser's value override. Present only after an explicit Override or
   * a real edit — never created by rendering, opening or navigating. It is the
   * only place an authored secret lives, and acknowledging its commit drops it. */
  draft?: { value: unknown };
  /** Monotonic browser-intent generation. Every edit bumps it, so an older
   * submitted mutation may advance the CAS base but can never retire a newer
   * intent. */
  generation: number;
  /** The last submitted mutation. Deliberately carries no authored payload:
   * settlement needs the token that identifies it, the intent generation it was
   * submitted for, and once confirmed the committed revision — never a Provider
   * credential or a literal environment value. */
  submitted?: { token: number; generation: number; committed?: string };
  /** Exact submission observed at its committed revision. This may belong to
   * an older intent generation and cannot complete a newer editing flow. */
  completion?: { token: number; generation: number };
  /** How native refused the last submission, while it stands unconfirmed. The
   * owning target reports one mutation outcome at a time, and the next unit of
   * a page save replaces it; this keeps each refusal with its own intent until
   * that intent is submitted again or discarded. */
  refusal?: UnitRefusal;
}

/** A submission that ended without a definitive commit. */
export type UnitRefusal = { kind: 'conflict' } | { kind: 'rejected'; detail: string } | { kind: 'uncertain' };

export type UnitTransactionEvent =
  | { type: 'EDIT'; value: unknown }
  /** Replace a superseded part of the existing draft without making a new
   * authoring generation. Invalid local input uses this to withdraw a pending
   * value; it must not re-authorize a generation native already refused. */
  | { type: 'RESTORE'; value: unknown }
  | { type: 'DISCARD' }
  | { type: 'REVIEW' }
  | { type: 'SUBMIT'; token: number; selector: RevisionSelector }
  | { type: 'COMMITTED'; token: number; revision: string }
  | { type: 'FAILED'; token: number; refusal: UnitRefusal }
  /** An authoritative projection carries `revision` for this unit.
   * `postCommit` is true exactly when the read that produced it was issued after
   * every definitive commit the owning target has recorded, so it is evidence
   * about this unit's commit rather than about the source before it. */
  | { type: 'OBSERVED'; revision: string; postCommit: boolean; previousRevision?: string }
  /** Internal: a discard or a commit settlement has been answered by every
   * region; retire if the transaction now owns nothing. */
  | { type: 'RELEASE' };

export const unitTransactionMachine = setup({
  types: {
    context: {} as UnitTransactionContext,
    events: {} as UnitTransactionEvent,
    input: {} as { identity: string; selector: RevisionSelector; revision: string },
  },
  guards: {
    isCurrentSubmission: ({ context, event }) =>
      (event.type === 'COMMITTED' || event.type === 'FAILED') && context.submitted?.token === event.token,
    settlesCommit: ({ context, event }) =>
      event.type === 'OBSERVED' && context.submitted?.committed !== undefined && context.submitted.committed === event.revision,
    divergesFromCommit: ({ context, event }) =>
      event.type === 'OBSERVED' && event.postCommit && context.submitted?.committed !== event.revision,
    intentUnchanged: ({ context }) => context.submitted?.generation === context.generation,
    nothingAuthored: ({ context }) => context.draft === undefined,
    editable: not(stateIn({ mutation: { acknowledged: 'awaitingObservation' } })),
    inFlight: stateIn({ mutation: 'submitting' }),
    noMutationObligation: and([not('inFlight'), not(stateIn({ mutation: 'acknowledged' }))]),
    continuesUnaffectedDraft: ({ context, event }) => event.type === 'OBSERVED' && event.previousRevision === context.base,
    ownsNothing: and([stateIn({ intent: 'clean' }), stateIn({ base: 'following' }), 'noMutationObligation']),
  },
  actions: {
    recordObservation: assign({ observed: ({ context, event }) => event.type === 'OBSERVED' ? event.revision : context.observed }),
    followObservation: assign({ base: ({ context, event }) => event.type === 'OBSERVED' ? event.revision : context.observed }),
    beginSubmission: assign({
      completion: () => undefined,
      refusal: () => undefined,
      selector: ({ context, event }) => event.type === 'SUBMIT' ? event.selector : context.selector,
      submitted: ({ context, event }) => event.type === 'SUBMIT'
        ? { token: event.token, generation: context.generation }
        : context.submitted,
    }),
    recordCommit: assign({
      base: ({ context, event }) => event.type === 'COMMITTED' ? event.revision : context.base,
      submitted: ({ context, event }) => event.type === 'COMMITTED' && context.submitted
        ? { ...context.submitted, committed: event.revision }
        : context.submitted,
    }),
    retireSubmission: assign({ submitted: () => undefined }),
    recordRefusal: assign({ refusal: ({ context, event }) => event.type === 'FAILED' ? event.refusal : context.refusal }),
    recordCompletion: assign({ completion: ({ context }) => context.submitted && {
      token: context.submitted.token, generation: context.submitted.generation,
    } }),
    dropDraft: assign({ draft: () => undefined }),
    recordEdit: assign({
      draft: ({ context, event }) => event.type === 'EDIT' || event.type === 'RESTORE' ? { value: event.value } : context.draft,
      generation: ({ context }) => context.generation + 1,
    }),
    restoreDraft: assign({
      draft: ({ context, event }) => event.type === 'RESTORE' ? { value: event.value } : context.draft,
    }),
    reviewObservation: assign({ base: ({ context }) => context.observed }),
    announceRetirement: sendParent(({ context }) => ({ type: 'UNIT.RETIRED' as const, identity: context.identity })),
    announceReset: sendParent(({ context }) => ({ type: 'UNIT.RESET' as const, identity: context.identity })),
  },
}).createMachine({
  id: 'unitTransaction',
  context: ({ input }) => ({
    identity: input.identity,
    selector: input.selector,
    base: input.revision,
    observed: input.revision,
    generation: 0,
  }),
  type: 'parallel',
  states: {
    intent: {
      initial: 'clean',
      on: {
        DISCARD: { guard: not('inFlight'), target: '.clean', actions: ['dropDraft', 'announceReset', raise({ type: 'RELEASE' })] },
      },
      states: {
        clean: { on: {
          EDIT: { guard: 'editable', target: 'dirty', actions: 'recordEdit' },
          RESTORE: { guard: 'editable', target: 'dirty', actions: 'recordEdit' },
        } },
        dirty: {
          on: {
            EDIT: { guard: 'editable', target: 'dirty', actions: 'recordEdit' },
            RESTORE: { guard: 'editable', target: 'dirty', actions: 'restoreDraft' },
            COMMITTED: { guard: 'intentUnchanged', target: 'clean', actions: 'dropDraft' },
          },
        },
      },
    },
    base: {
      initial: 'following',
      states: {
        following: {
          on: {
            OBSERVED: { actions: ['recordObservation', 'followObservation'] },
            EDIT: { guard: 'editable', target: 'pinned' },
            RESTORE: { guard: 'editable', target: 'pinned' },
            SUBMIT: 'pinned',
            REVIEW: { target: 'pinned', actions: ['reviewObservation', 'announceReset'] },
          },
        },
        pinned: {
          on: {
            OBSERVED: [
              { guard: and(['settlesCommit', 'nothingAuthored']), target: 'following', actions: ['recordObservation', 'followObservation'] },
              { guard: and(['continuesUnaffectedDraft', 'noMutationObligation']), actions: ['recordObservation', 'followObservation'] },
              { actions: 'recordObservation' },
            ],
            REVIEW: { actions: ['reviewObservation', 'announceReset'] },
            DISCARD: { guard: 'noMutationObligation', target: 'following', actions: 'followObservation' },
          },
        },
      },
    },
    mutation: {
      initial: 'idle',
      states: {
        idle: { on: { SUBMIT: { target: 'submitting', actions: 'beginSubmission' } } },
        submitting: {
          on: {
            COMMITTED: { guard: 'isCurrentSubmission', target: 'acknowledged', actions: 'recordCommit' },
            FAILED: { guard: 'isCurrentSubmission', target: 'unconfirmed', actions: ['retireSubmission', 'recordRefusal'] },
          },
        },
        acknowledged: {
          initial: 'awaitingObservation',
          on: {
            OBSERVED: {
              guard: 'settlesCommit',
              target: 'settled',
              actions: ['recordObservation', 'recordCompletion', 'retireSubmission', raise({ type: 'RELEASE' })],
            },
            SUBMIT: { target: 'submitting', actions: 'beginSubmission' },
          },
          states: {
            awaitingObservation: {
              on: { OBSERVED: { guard: 'divergesFromCommit', target: 'diverged' } },
            },
            diverged: {},
          },
        },
        settled: {
          on: {
            EDIT: 'idle',
            RESTORE: 'idle',
            SUBMIT: { target: 'submitting', actions: 'beginSubmission' },
          },
        },
        unconfirmed: { on: { SUBMIT: { target: 'submitting', actions: 'beginSubmission' } } },
      },
    },
    lifetime: {
      initial: 'live',
      states: {
        live: { on: { RELEASE: { guard: 'ownsNothing', target: 'retired' } } },
        retired: { type: 'final', entry: 'announceRetirement' },
      },
    },
  },
});

export type UnitTransactionSnapshot = SnapshotFrom<typeof unitTransactionMachine>;

/** Whether the current source diverges from the exact CAS base the next
 * mutation is fenced on, so replacing it needs the explicit reviewed-revision
 * gesture. The one difference that is not a divergence is a definitive commit
 * no post-commit authoritative observation has completed for yet. */
export function requiresReview(snapshot: UnitTransactionSnapshot): boolean {
  return snapshot.context.base !== snapshot.context.observed && !awaitingCommitObservation(snapshot);
}

/** Whether a definitive commit of this unit still awaits the authoritative
 * observation that settles it or reveals its divergence. Until then the
 * presented source predates the commit, so the unit accepts no edit. */
export function awaitingCommitObservation(snapshot: UnitTransactionSnapshot): boolean {
  return snapshot.matches({ mutation: { acknowledged: 'awaitingObservation' } });
}

/** Whether the transaction holds browser authoring intent that `DISCARD`
 * would abandon: a value draft, or a base pinned as intent rather than as the
 * committed revision of a definitive commit. */
export function discardable(snapshot: UnitTransactionSnapshot): boolean {
  if (snapshot.matches({ mutation: 'submitting' })) return false;
  return snapshot.matches({ intent: 'dirty' })
    || (snapshot.matches({ base: 'pinned' }) && !snapshot.matches({ mutation: 'acknowledged' }));
}

/** Whether the transaction holds intent that has NOT been submitted — what a
 * navigation away from the page would lose. A mutation already acknowledged
 * (or settled) is owned by the target actor and completes regardless of what
 * the page does, so it never counts; a still-in-flight submission counts
 * (leaving mid-save still asks, per the guard contract); a draft edited again
 * after its submission counts until that newer intent is itself submitted. */
export function unsavedIntent(snapshot: UnitTransactionSnapshot): boolean {
  const { draft, submitted, generation } = snapshot.context;
  if (snapshot.matches({ mutation: 'unconfirmed' }) && draft === undefined) return false;
  const unsubmittedDraft = draft !== undefined && submitted?.generation !== generation;
  const pinnedIntent = snapshot.matches({ base: 'pinned' })
    && !snapshot.matches({ mutation: 'acknowledged' });
  return unsubmittedDraft || pinnedIntent;
}

/** Whether the last submitted mutation is natively confirmed. */
export function committed(snapshot: UnitTransactionSnapshot): boolean {
  return snapshot.matches({ mutation: 'acknowledged' }) || snapshot.matches({ mutation: 'settled' });
}

/** Editor completion is stronger than native settlement. A later draft, even
 * one subsequently discarded, never belongs to this submission's completion. */
export function editingCompletion(snapshot: UnitTransactionSnapshot): number | undefined {
  const { completion, generation } = snapshot.context;
  return snapshot.matches({ mutation: 'settled' }) && snapshot.matches({ intent: 'clean' })
    && !discardable(snapshot) && completion?.generation === generation ? completion.token : undefined;
}
