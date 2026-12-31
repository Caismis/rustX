import { interactionPage, type InteractionPage } from '../../../protocol/app-server/interaction.ts';
import type { RuntimeClientInteractionHeader } from "../../../protocol/app-server/v108.ts";
import type { SizeValue } from "@earendil-works/pi-tui";
import type { AppServerSession } from "../app-server/session.ts";
import type { PreferenceChange } from "../commands/outcome.ts";
import { hasInteractionBody } from "../presentation/interaction-display.ts";
import { findPendingInteraction, sameInteractionRef } from "../presentation/interaction-focus.ts";
import type { PresentationState } from "../presentation/state.ts";
import type { InteractionRef, InteractionResponse } from "../protocol/app-server.ts";
import { HumanInteractionOverlay, PendingAnswers, type ApprovalField } from "./components/hitl.ts";
import type { PopupContent } from "./components/popup-frame.ts";
import type { PresentationLease } from "./presentation-lease.ts";
import { compactDiagnostic } from "../diagnostic-text.ts";
import type { PresentationPreferences } from "./preferences.ts";

/** What the human-input controller reads from and asks of the terminal app. */
export interface HumanInputPort {
  session(): AppServerSession | undefined;
  lease(): PresentationLease;
  isCurrent(lease: PresentationLease): boolean;
  render(state: PresentationState): void;
  requestRender(): void;
  showTransient(level: "info" | "error", text: string): void;
  showPopup(content: PopupContent, options: { width: SizeValue; heightPercent: number; minWidth?: number }): void;
  closeOverlay(): void;
  interrupt(): void;
  applyPreference(change: PreferenceChange): void;
  preferences(): PresentationPreferences;
}

export class HumanInputController {
  readonly #port: HumanInputPort;
  constructor(port: HumanInputPort) { this.#port = port; }
  #overlay: HumanInteractionOverlay | undefined;
  readonly #answers = new PendingAnswers();
  /**
   * Presentation-only focus over `pendingInteractions`, reconciled against
   * the authoritative projection on every render. Never a semantic fact: it
   * picks which interaction the human-input surface shows, nothing else.
   */
  #focus: InteractionRef | undefined;
  #focusIndex = 0;
  #bodyRead = 0;
  #argumentRange?: InteractionPage & { session: AppServerSession; header: RuntimeClientInteractionHeader; field: ApprovalField | 'request' };
  /**
   * The interaction the user dismissed the human-input surface on (approval
   * Esc), plus the pending queue exactly as it stood at dismissal.
   *
   * Presentation-only: the dismissed interaction stays pending and
   * unanswered, and the surface reopens on Ctrl+G. The dismissal is scoped
   * to that exact interaction and that exact queue: the moment a *distinct*
   * interaction arrives, the dismissal is superseded — a previously
   * dismissed approval must never silently hide newly required human input.
   * Settlement or removal of the dismissed interaction retires the marker.
   */
  #dismissed:
    | { interaction: InteractionRef; known: ReadonlySet<InteractionRef> }
    | undefined;
  #pageTo(direction: -1 | 1) {
    const session = this.#port.session();
    if (!session) return;
    const rows = session.state.pendingInteractions;
    const index = rows.findIndex(row => this.#focus && sameInteractionRef(row.interaction, this.#focus));
    const next = rows[Math.max(0, Math.min(index + direction * 32, rows.length - 1))];
    if (!next) return;
    this.#focus = next.interaction;
    this.#port.render(session.state);
  }

  async #readArguments(interaction: InteractionRef, next: boolean, selectedField: ApprovalField = "arguments"): Promise<void> {
    const session=this.#port.session(), overlay=this.#overlay;
    if(!session || !overlay) return;
    const header = findPendingInteraction(session.state.pendingInteractions, interaction);
    if (!header || hasInteractionBody(header) || header.kind !== 'approval') return;
    const previous = this.#argumentRange?.header === header ? this.#argumentRange : undefined;
    const offset = next ? previous?.next : 0;
    const field = next ? previous?.field ?? selectedField : selectedField;
    if (offset == null) return;
    const lease = this.#port.lease(), generation = ++this.#bodyRead;
    const current = () => this.#overlay === overlay && this.#port.isCurrent(lease) && generation === this.#bodyRead
      && this.#focus && sameInteractionRef(this.#focus, interaction) && session.state.pendingInteractions.includes(header);
    try {
      const chunk = await session.interactionValue(header, offset, field === 'request' ? [] : ['kind', field]);
      if (!current()) return;
      this.#argumentRange = { session, header, field, ...interactionPage(chunk, next ? previous : undefined) };
      this.#port.requestRender();
    } catch (error) {
      if (current()) this.#port.showTransient('error', `Arguments unavailable: ${compactDiagnostic(error)}`);
    }
  }

  async #loadBody(interaction: InteractionRef): Promise<void> {
    const session = this.#port.session(), overlay = this.#overlay;
    if (!session || !overlay) return;
    const header = findPendingInteraction(session.state.pendingInteractions, interaction);
    if (!header || hasInteractionBody(header)) return;
    const lease = this.#port.lease(), generation = ++this.#bodyRead;
    const current = () => this.#overlay === overlay && this.#port.isCurrent(lease) && generation === this.#bodyRead
      && this.#focus && sameInteractionRef(this.#focus, interaction);
    try {
      const body = await session.loadInteractionBody(header);
      if (!current()) return;
      if (!('request' in body)) {
        if (!session.state.pendingInteractions.includes(header)) return;
        this.#argumentRange = { session, header, field: 'request', ...body };
      }
      this.#port.render(session.state);
    } catch (error) {
      if (current() && session.state.pendingInteractions.includes(header)) {
        this.#port.showTransient('error', `Interaction body unavailable: ${compactDiagnostic(error)}`);
      }
    }
  }

  /**
   * Presents the unified human-input surface from authoritative state.
   *
   * One surface serves every pending routed interaction — approvals and
   * questionnaires, primary and subagent. It opens when the projection holds
   * a focused interaction the user has not dismissed, updates in place while
   * the projection evolves, and disappears when the interaction set empties
   * or the surface is dismissed. The runtime remains the only owner: closing
   * or dismissing this surface settles nothing, and a response always names
   * the exact `InteractionRef` it was collected for.
   */
  sync(state: PresentationState): void {
    const dismissed = this.#dismissed;
    if (dismissed !== undefined) {
      if (
        !state.pendingInteractions.some(entry => entry.interaction === dismissed.interaction)
      ) {
        this.#dismissed = undefined;
      } else {
        const arrival = state.pendingInteractions.find(
          (entry) => !dismissed.known.has(entry.interaction),
        );
        if (arrival !== undefined) {
          this.#dismissed = undefined;
          this.#focus = arrival.interaction;
        }
      }
    }
    const focused = this.#focus;
    if (focused === undefined) {
      if (this.#overlay !== undefined) this.#port.closeOverlay();
      return;
    }
    const existing = this.#overlay;
    if (existing !== undefined) {
      existing.update(state.pendingInteractions, focused, this.#port.preferences());
      this.#port.requestRender();
      return;
    }
    if (
      this.#dismissed !== undefined &&
      sameInteractionRef(this.#dismissed.interaction, focused)
    ) {
      return;
    }
    const lease = this.#port.lease();
    const overlay = new HumanInteractionOverlay({
      onReview: (interaction, response) => this.#respond(lease, overlay, interaction, { type: "review", response }),
      onDecision: (interaction, decision) =>
        this.#respond(lease, overlay, interaction, {
          type: "approval",
          decision,
        }),
      onQuestionnaireSubmit: (interaction, response) =>
        this.#respond(lease, overlay, interaction, {
          type: "questionnaire",
          response,
        }),
      onQuestionnaireDecline: (interaction) =>
        this.#respond(lease, overlay, interaction, {
          type: "questionnaire",
          response: { type: "declined" },
        }),
      onDismiss: (interaction) => {
        this.#dismissed = {
          interaction,
          known: new Set(
            (this.#port.session()?.state?.pendingInteractions ?? []).map((entry) =>
              entry.interaction,
            ),
          ),
        };
        if (this.#overlay === overlay) {
          this.#port.closeOverlay();
        }
      },
      onInterrupt: () => void this.#port.interrupt(),
      onNavigate: (interaction) => {
        this.#focus = interaction;
        const current = this.#port.session()?.state;
        if (current !== undefined) this.#port.render(current);
      },
      onToggleExpand: (interaction) => {
        this.#port.applyPreference({ type: "expand_interaction", interaction });
      },
      onChange: () => this.#port.requestRender(),
      onPage: (direction) => { void this.#pageTo(direction); },
      pageLabel: () => (this.#port.session()?.state.pendingInteractions.length ?? 0) > 32 ? "Ctrl+PgUp/PgDn jumps 32 requests" : undefined,
      onLoadBody: (interaction) => { void this.#loadBody(interaction); },
      onArguments: (interaction,next,field) => {void this.#readArguments(interaction,next,field);},
      argumentRange: (interaction) => {const range=this.#argumentRange;return range && range.session===this.#port.session() && range.session.state.pendingInteractions.includes(range.header) && sameInteractionRef(range.header.interaction,interaction) ? {label:`${range.field} bytes ${range.offset}–${range.next ?? range.end} of ${range.end}`,text:range.text}:undefined;},
    }, this.#answers);
    overlay.update(state.pendingInteractions, focused, this.#port.preferences());
    this.#port.showPopup(overlay, { width: "94%", minWidth: 44, heightPercent: 90 });
    this.#overlay = overlay;
  }

  #respond(
    lease: PresentationLease,
    overlay: HumanInteractionOverlay,
    interaction: InteractionRef,
    response: InteractionResponse,
  ): void {
    const attachedSession = lease.session;
    if (attachedSession === undefined || !attachedSession.state.pendingInteractions.some(entry => entry.interaction === interaction)) return;
    void attachedSession
      .respondInteraction(interaction, response)
      .catch((error: unknown) => {
        if (!this.#port.isCurrent(lease)) return;
        overlay.submissionFailed(interaction);
        this.#port.showTransient("error", `interaction response failed: ${compactDiagnostic(error)}`);
      });
  }

  /** The open human-input surface, if any. */
  get overlay(): HumanInteractionOverlay | undefined { return this.#overlay; }
  /** The presentation-only focused interaction. */
  get focus(): InteractionRef | undefined { return this.#focus; }
  /** Ctrl+G: forget an Esc dismissal so the surface may reopen on the next render. */
  reopen(): boolean {
    if (this.#overlay !== undefined) return false;
    this.#dismissed = undefined;
    return true;
  }
  /** The app's single popup slot closed or was replaced. */
  overlayClosed(): void { this.#overlay = undefined; }
  /** An authoritative replacement re-derives focus from the new projection:
   * no stale dismissed marker may hide an interaction the runtime owns now. */
  reset(): void { this.#focusIndex = 0; this.#focus = undefined; this.#dismissed = undefined; }
  project(state: PresentationState): PresentationState {
    if (this.#argumentRange && !state.pendingInteractions.includes(this.#argumentRange.header)) this.#argumentRange = undefined;
    const rows = state.pendingInteractions;
    const index = rows.findIndex(row => this.#focus && sameInteractionRef(row.interaction, this.#focus));
    this.#focusIndex = index >= 0 ? index : Math.max(0, Math.min(this.#focusIndex, rows.length - 1));
    this.#focus = rows[this.#focusIndex]?.interaction;
    return state;
  }
}
