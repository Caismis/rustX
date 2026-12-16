import { message, type DisplayText } from '../../../locale/translation';
import { assign, fromPromise, setup, type ActorRefFrom } from 'xstate';
import type { AppServerClient } from '../../../client/app-server';
import type { ProductHostWorkspaces } from '../../../../shared/workspaces/host';
import type { SourceTarget } from '../../../../../protocol/app-server/v96';
import type { RepairIdentity } from '../../repair-notices';
import {
  settingsTargetKey, userSettingsTarget, workspaceSettingsTarget,
  type SettingsTarget,
} from '../projection';

/** The product pages Settings is organized around.
 *
 * They are user tasks, not native semantic-unit names: a user configures a
 * Provider, chooses a default model, writes guidance, grants Tool access or
 * inspects an extension without ever meeting `root_model`, `native_tools` or
 * `source_tools`. Native identities, exact CAS writes and application facts are
 * unchanged underneath — only what the browser groups them into is new. */
export type SettingsPage = 'general' | 'models' | 'agent' | 'tools' | 'extensions' | 'advanced';
const globalSettingsPages: readonly SettingsPage[] = ['general', 'models', 'agent', 'tools', 'extensions', 'advanced'];

/** The secondary focus of each primary page, by page.
 *
 * This is presentation navigation with exactly one owner, this machine. It
 * carries identities only: no draft, no CAS base and no mutation lives here, so
 * focusing, leaving and refocusing a detail can never create, migrate or
 * discard editing intent. A page with no secondary surface admits no focus at
 * all, and a focus is typed by the page that owns it, so no page can be handed
 * another page's detail. */
export interface PageFocus {
  general: never;
  /** `provider` on a Model records which Provider detail it was opened from,
   * so leaving the Model returns to that Provider rather than the bare list. */
  models: { kind: 'provider'; id: string } | { kind: 'model'; id: string; provider?: string };
  agent: never;
  tools: { kind: 'tool'; name: string };
  extensions: { kind: 'extension'; family: 'managed_python'; name: string };
  /** Connection is the client-owned sub-surface of Advanced; Auto Repair is
   * the owner's own automatic `rustx.toml` repair section (Issue #464). */
  advanced: { kind: 'connection' } | { kind: 'auto_repair' };
}
export type SettingsFocus = PageFocus[SettingsPage];
export type FocusMap = { [P in SettingsPage]?: PageFocus[P] };

/** The pages one exact owner authorizes.
 *
 * Workspace Settings is a constrained override surface, not a second copy of
 * global Settings: General holds client-owned preferences that no native source
 * authors at all, so a Workspace has no General page rather than an empty one. */
export function settingsPages(target: SettingsTarget): readonly SettingsPage[] {
  return target.kind === 'user' ? globalSettingsPages : globalSettingsPages.filter(page => page !== 'general');
}
/** The page an owner's Settings opens at: the first page it authorizes. */
export function settingsLanding(target: SettingsTarget): SettingsPage {
  return settingsPages(target)[0];
}
/** Whether one owner's Settings may display this page. */
export function admitsPage(target: SettingsTarget, page: SettingsPage): boolean {
  return settingsPages(target).includes(page);
}
/** Whether one owner's page may focus this detail.
 *
 * This is the whole secondary-navigation capability matrix, decided once:
 *
 * - Models focuses a Provider or a Model;
 * - Extensions focuses one extension resource;
 * - Advanced focuses Connection, and only for the User target — Connection is
 *   client-owned global configuration, and a Workspace is a constrained
 *   source-authoring surface that never exposes it;
 * - Advanced focuses Auto Repair for every owner: each source has its own;
 * - General, Agent and Tools & Permissions have no secondary focus.
 *
 * A focus that belongs to another page is never this page's focus. */
export function admitsFocus(target: SettingsTarget, page: SettingsPage, focus: SettingsFocus): boolean {
  if (!admitsPage(target, page)) return false;
  switch (focus.kind) {
    case 'provider': case 'model': return page === 'models';
    case 'tool': return page === 'tools';
    case 'extension': return page === 'extensions' && focus.family === 'managed_python';
    case 'connection': return page === 'advanced' && target.kind === 'user';
    case 'auto_repair': return page === 'advanced';
  }
}
/** The Connection focus, which Advanced admits only for the User target. */
export const connectionFocus: PageFocus['advanced'] = { kind: 'connection' };
/** The Auto Repair focus of an owner's Advanced page. */
export const autoRepairFocus: PageFocus['advanced'] = { kind: 'auto_repair' };

/** What an owning-Workspace lookup can truthfully answer. There is deliberately
 * no error channel: a lookup that completes under a retired authority answers
 * `retired`, which commits nothing and reports nothing. */
export type OwnerResolution =
  | { kind: 'resolved'; id: string; displayName: string }
  | { kind: 'unregistered'; directory: string }
  | { kind: 'failed'; message: string }
  | { kind: 'retired' };

/** The Product Host catalog lookup of one native source owner, with the App
 * Server authority it is allowed to commit under captured at its start. */
export type OwnerLookup = (directory: string) => Promise<OwnerResolution>;

export function createOwnerLookup(host: ProductHostWorkspaces, client: AppServerClient): OwnerLookup {
  return async directory => {
    const authority = client.getSnapshot().authorityRevision;
    const current = () => client.getSnapshot().authorityRevision === authority;
    try {
      const catalog = await host.listWorkspaces();
      if (!current()) return { kind: 'retired' };
      const row = catalog.workspaces.find(workspace => workspace.displayPath === directory);
      return row ? { kind: 'resolved', id: row.id, displayName: row.displayName } : { kind: 'unregistered', directory };
    } catch (cause) {
      return current() ? { kind: 'failed', message: String(cause) } : { kind: 'retired' };
    }
  };
}

/** One View details request: the exact receipt of one App Server authority,
 * and the configuration source whose Auto Repair details show it. */
export interface RepairInspection extends RepairIdentity {
  source: SourceTarget;
}

function sameSource(left: SourceTarget, right: SourceTarget): boolean {
  return left.kind === 'user' ? right.kind === 'user' : right.kind === 'workspace' && left.directory === right.directory;
}

export interface SettingsNavigationContext {
  lookup: OwnerLookup;
  /** Completes a View details inspection: called once the exact source's Auto
   * Repair details were presented for the receipt it names, and never
   * otherwise. Acknowledgement is the caller's; this machine only decides
   * when an inspection happened. */
  inspected?: (inspection: RepairInspection) => void;
  /** Internal section, always authorized by `target`. Shell owns visibility. */
  page: SettingsPage;
  /** The secondary focus of each primary page — a Provider, a Model, an
   * extension resource, or the Advanced Connection sub-surface.
   *
   * Focus is kept per page rather than as one current value, so leaving a
   * detail for another page and coming back restores exactly the detail the
   * user left. Every entry is one `admitsFocus` accepts for `target`. It is
   * presentation navigation and nothing else: no draft, no CAS base and no
   * mutation identity lives here, so discarding a focus can never discard
   * editing intent. */
  focus: FocusMap;
  /** The owner an opened Settings instance is permanently bound to. */
  target: SettingsTarget;
  lastWorkspaceId?: string;
  /** An unresolved owner never borrows the previous target's authoring UI. */
  targetReady: boolean;
  /** Where an owner lookup in flight lands once it resolves: the landing page
   * by default, or Advanced → Auto Repair for `OPEN.REPAIRS`. */
  landing?: 'auto_repair';
  /** A View details inspection whose Workspace owner lookup is in flight. */
  pendingInspection?: RepairInspection;
  /** A View details inspection whose navigation has landed at the exact
   * owner's Advanced → Auto Repair, awaiting the details being presented.
   * Every other navigation decision discards it. */
  inspection?: RepairInspection;
  error: DisplayText;
}

export type SettingsNavigationEvent =
  | { type: 'OPEN'; target: SettingsTarget }
  | { type: 'OPEN.CONNECTION' }
  | { type: 'OPEN.OWNER'; directory: string }
  /** Open the exact owner of one native configuration source at Advanced →
   * Auto Repair. A Workspace source resolves its owner through the Product
   * Host like `OPEN.OWNER`; nothing is guessed from a path or a Session. */
  | { type: 'OPEN.REPAIRS'; source: SourceTarget; inspection?: RepairIdentity }
  /** The Auto Repair details of `source` were presented for `receiptId` from a
   * current authoritative read. Completes the landed inspection it matches
   * exactly, and nothing else. */
  | { type: 'INSPECTED'; receiptId: string; source: SourceTarget }
  /** Select another Settings section, keeping its target and
   * every page's own focus. A page the target does not authorize is refused. */
  | { type: 'SELECT'; page: SettingsPage }
  /** Focus a detail of the currently displayed page, or leave it for the list.
   * A focus the displayed page and target do not admit is refused. */
  | { type: 'FOCUS'; focus?: SettingsFocus }
  /** Retire disposable lookup/inspection interest when Shell leaves Settings. */
  | { type: 'SUSPEND' }
  | { type: 'RETIRE' }
  | { type: 'DISMISS' };

/** Settings-internal navigation. Shell alone owns the application route.
 *
 * The invariant this machine exists to make structural is:
 *
 * > Asynchronous owning-Workspace lookup is preparation, not ongoing authority
 * > to navigate.
 *
 * Every navigation-affecting decision — open User Settings, open a Workspace's
 * Settings, open the owning Workspace's Settings, open Connection, select a
 * section, focus a detail, suspend, or authority replacement —
 * re-enters `idle`, which *stops* the lookup actor. A stale lookup then has no
 * completion path at all, so neither its success nor its failure can overwrite
 * a newer decision or publish an obsolete error. Both
 * are silent because neither runs.
 *
 * It is also the one owner of *which* surface is displayed, and of whether that
 * surface is legal for its owner:
 *
 * > A Settings target can never enter a navigation state that the target does
 * > not authorize.
 *
 * `page ∈ settingsPages(target)` and every focus satisfies `admitsFocus`, at
 * all times. `SELECT` and `FOCUS` are guarded by exactly those capabilities, so
 * an illegal request is refused rather than admitted and repaired later; every
 * transition that changes the target also lands on that target's landing page
 * and drops focus that belonged to another owner. The presentation therefore
 * renders machine state as it is and never reinterprets it. */
export const settingsNavigationMachine = setup({
  types: {
    context: {} as SettingsNavigationContext,
    events: {} as SettingsNavigationEvent,
    input: {} as { lookup: OwnerLookup; inspected?: (inspection: RepairInspection) => void },
  },
  actors: {
    resolveOwner: fromPromise(({ input }: { input: { lookup: OwnerLookup; directory: string } }) => input.lookup(input.directory)),
  },
  guards: {
    ownerResolved: ({ event }) => (event as unknown as { output: OwnerResolution }).output.kind === 'resolved',
    ownerUnregistered: ({ event }) => (event as unknown as { output: OwnerResolution }).output.kind === 'unregistered',
    ownerFailed: ({ event }) => (event as unknown as { output: OwnerResolution }).output.kind === 'failed',
    /** Only sections authorized by the exact owner may be selected. */
    pageAdmitted: ({ context, event }) => event.type === 'SELECT' && admitsPage(context.target, event.page),
    /** A detail can be focused only on the open page that owns it, and only if
     * the target authorizes it there. Leaving a detail is always legal. */
    focusAdmitted: ({ context, event }) => event.type === 'FOCUS'
      && (event.focus === undefined || admitsFocus(context.target, context.page, event.focus)),
    /** The presented details are exactly those the landed inspection asked
     * for: the same receipt of the same source, still displayed at Advanced →
     * Auto Repair. A stale presentation, or a newer receipt, matches nothing. */
    inspectionPresented: ({ context, event }) => event.type === 'INSPECTED' && context.inspection !== undefined
      && context.page === 'advanced' && context.focus.advanced?.kind === 'auto_repair'
      && event.receiptId === context.inspection.receiptId && sameSource(event.source, context.inspection.source),
  },
  actions: {
    discardInspection: assign({ inspection: () => undefined, pendingInspection: () => undefined }),
    completeInspection: ({ context }) => { if (context.inspection) context.inspected?.(context.inspection); },
    openTarget: assign({
      lastWorkspaceId: ({ context, event }) => event.type === 'OPEN' && event.target.kind === 'workspace' ? event.target.id : context.lastWorkspaceId,
      targetReady: () => true,
      target: ({ context, event }) => event.type === 'OPEN' ? event.target : context.target,
      // The landing page is derived from the pages that owner authorizes, so a
      // constrained Workspace surface never lands on a page it does not have.
      page: ({ context, event }) => settingsLanding(event.type === 'OPEN' ? event.target : context.target),
      // A different owner's details are not this owner's. Focus never migrates
      // across targets, exactly as a draft never does.
      focus: () => ({}),
      error: () => '',
    }),
    // Connection is a client-owned surface. It is a sub-surface of Advanced
    // rather than a primary page, and it belongs to the global client: a
    // constrained Workspace surface never exposes it, so deciding to open it
    // is also a decision to author globally.
    openConnection: assign({
      targetReady: () => true,
      target: () => userSettingsTarget,
      page: () => 'advanced' as const,
      // The global client's other page focus survives; a Workspace's does not
      // migrate into the global surface.
      focus: ({ context }) => ({
        ...(settingsTargetKey(context.target) === settingsTargetKey(userSettingsTarget) ? context.focus : {}),
        advanced: connectionFocus,
      }),
      error: () => '',
    }),
    select: assign({
      page: ({ context, event }) => event.type === 'SELECT' ? event.page : context.page,
      error: () => '',
    }),
    focus: assign({
      focus: ({ context, event }) => {
        if (event.type !== 'FOCUS' || context.page === undefined) return context.focus;
        const next: Partial<Record<SettingsPage, SettingsFocus>> = { ...context.focus };
        // `focusAdmitted` has proved this focus belongs to exactly this page.
        if (event.focus) next[context.page] = event.focus; else delete next[context.page];
        return next as FocusMap;
      },
    }),
    clearError: assign({ error: () => '' }),
    openRepairs: assign({
      targetReady: () => true,
      target: () => userSettingsTarget,
      page: () => 'advanced' as const,
      focus: ({ context }) => ({
        ...(settingsTargetKey(context.target) === settingsTargetKey(userSettingsTarget) ? context.focus : {}),
        advanced: autoRepairFocus,
      }),
      landing: () => undefined,
      inspection: ({ event }) => event.type === 'OPEN.REPAIRS' && event.inspection ? { ...event.inspection, source: event.source } : undefined,
      pendingInspection: () => undefined,
      error: () => '',
    }),
    landOnRepairs: assign({
      targetReady: () => false,
      landing: () => 'auto_repair' as const,
      inspection: () => undefined,
      pendingInspection: ({ event }) => event.type === 'OPEN.REPAIRS' && event.inspection ? { ...event.inspection, source: event.source } : undefined,
      error: () => '',
    }),
    landOnOwner: assign({ landing: () => undefined, targetReady: () => false }),
    openResolvedOwner: assign({
      lastWorkspaceId: ({ context, event }) => {
        const output = (event as unknown as { output: OwnerResolution }).output;
        return output.kind === 'resolved' ? output.id : context.lastWorkspaceId;
      },
      targetReady: () => true,
      target: ({ context, event }) => {
        const output = (event as unknown as { output: OwnerResolution }).output;
        return output.kind === 'resolved' ? workspaceSettingsTarget(output.id, output.displayName) : context.target;
      },
      page: ({ context, event }) => {
        const output = (event as unknown as { output: OwnerResolution }).output;
        if (output.kind === 'resolved' && context.landing === 'auto_repair') return 'advanced' as const;
        return settingsLanding(output.kind === 'resolved' ? workspaceSettingsTarget(output.id, output.displayName) : context.target);
      },
      focus: ({ context, event }) => (event as unknown as { output: OwnerResolution }).output.kind === 'resolved' && context.landing === 'auto_repair'
        ? { advanced: autoRepairFocus } : {},
      landing: () => undefined,
      // The inspection lands with its owner; it completes only once the
      // owner's details are presented.
      inspection: ({ context }) => context.landing === 'auto_repair' ? context.pendingInspection : undefined,
      pendingInspection: () => undefined,
      error: () => '',
    }),
    reportOwnerLookup: assign({
      error: ({ context, event }) => {
        const output = (event as unknown as { output: OwnerResolution }).output;
        return output.kind === 'unregistered' ? message('settings:navigation.unregistered', { directory: output.directory })
          : output.kind === 'failed' ? output.message : context.error;
      },
    }),
  },
}).createMachine({
  id: 'settingsNavigation',
  context: ({ input }) => ({ lookup: input.lookup, inspected: input.inspected, target: userSettingsTarget, targetReady: true, page: 'general', focus: {}, error: '' }),
  initial: 'idle',
  states: {
    idle: {},
    /** Preparation only. Leaving this state cancels the lookup. */
    resolvingOwner: {
      invoke: {
        src: 'resolveOwner',
        input: ({ context, event }) => ({
          lookup: context.lookup,
          directory: event.type === 'OPEN.REPAIRS' && event.source.kind === 'workspace'
            ? event.source.directory
            : (event as Extract<SettingsNavigationEvent, { type: 'OPEN.OWNER' }>).directory,
        }),
        onDone: [
          { guard: 'ownerResolved', target: 'idle', actions: 'openResolvedOwner' },
          { guard: 'ownerUnregistered', target: 'idle', actions: ['reportOwnerLookup', 'discardInspection'] },
          { guard: 'ownerFailed', target: 'idle', actions: ['reportOwnerLookup', 'discardInspection'] },
          // A retired authority commits nothing and reports nothing.
          { target: 'idle', actions: 'discardInspection' },
        ],
      },
    },
  },
  // Every navigation decision other than the inspection itself discards a
  // pending or landed View details inspection: it was not, and can no longer
  // become, the presentation that inspection asked for.
  on: {
    OPEN: { target: '.idle', reenter: true, actions: ['discardInspection', 'openTarget'] },
    'OPEN.CONNECTION': { target: '.idle', reenter: true, actions: ['discardInspection', 'openConnection'] },
    'OPEN.OWNER': { target: '.resolvingOwner', reenter: true, actions: ['discardInspection', 'clearError', 'landOnOwner'] },
    'OPEN.REPAIRS': [
      { guard: ({ event }) => event.source.kind === 'workspace', target: '.resolvingOwner', reenter: true, actions: 'landOnRepairs' },
      { target: '.idle', reenter: true, actions: 'openRepairs' },
    ],
    SELECT: { guard: 'pageAdmitted', target: '.idle', reenter: true, actions: ['discardInspection', 'select'] },
    FOCUS: { guard: 'focusAdmitted', target: '.idle', reenter: true, actions: ['discardInspection', 'focus'] },
    SUSPEND: { target: '.idle', reenter: true, actions: ['discardInspection', 'clearError', assign({ targetReady: true })] },
    // Authority replacement retires the lookup without reinterpreting the
    // presentation decision the user already made; an inspection of the old
    // authority's receipt cannot complete under the new one.
    RETIRE: { target: '.idle', reenter: true, actions: ['discardInspection', 'clearError', assign({ lastWorkspaceId: undefined })] },
    DISMISS: { actions: 'clearError' },
    INSPECTED: { guard: 'inspectionPresented', actions: ['completeInspection', 'discardInspection'] },
  },
});

export type SettingsNavigationActor = ActorRefFrom<typeof settingsNavigationMachine>;
