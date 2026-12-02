import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Source-derived; see PROVENANCE.md. */
// Adapted from DeepSeek Harness ui-chat ChatGroupSeat ProcessGroupHeader and
// step-process processTitle: a settled process group's activity title with its
// hover/expanded chevron, over a capped body whose scrollable ends fade.
// Native composition supplies live titles and whether a presentation mode
// exposes the body directly; manual disclosure state remains with its owner.
import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from 'react';
import clsx from 'clsx';
import { IconAgentPresetOutline16, IconApiOutline14, IconBrowseOutline16, IconChevronDownOutline14, IconChevronUpOutline14, IconCodeOutline16, IconEditOutline16, IconGlobeOutline14, IconPlanOutline14, IconQuestionOutline14, IconSearchOutline16, IconSparkle16, IconThinkOutline14 } from '../primitives/icons';
import { TextShimmer } from '../primitives/TextShimmer';
import { useFlowHidden } from './flow-motion';
import { useProcessScroll } from './use-process-scroll';

const PROCESS_TITLE_MINIMUM_MS = 150;

/** Harness step-process categories, ranked by distinct calls in a group's title. */
export type StepActivity = 'read' | 'readImage' | 'search' | 'write' | 'edit' | 'commands' | 'code'
 | 'webSearch' | 'webFetch' | 'subagents' | 'plan' | 'questions' | 'tools';
export type StepCounts = readonly { readonly kind: StepActivity; readonly count: number }[];

const ICONS: Record<StepActivity | 'thinking', ReactNode> = {
 thinking: <IconThinkOutline14/>,
 read: <IconBrowseOutline16 size={14}/>,
 readImage: <IconBrowseOutline16 size={14}/>,
 search: <IconSearchOutline16 size={14}/>,
 edit: <IconEditOutline16 size={14}/>,
 write: <IconEditOutline16 size={14}/>,
 commands: <IconApiOutline14/>,
 code: <IconCodeOutline16 size={14}/>,
 webSearch: <IconGlobeOutline14/>,
 webFetch: <IconBrowseOutline16 size={14}/>,
 subagents: <IconAgentPresetOutline16 size={14}/>,
 plan: <IconPlanOutline14/>,
 questions: <IconQuestionOutline14/>,
 tools: <IconSparkle16 size={14}/>,
};

interface LiveTitleState {
  readonly activity: StepActivity | 'thinking';
  readonly title: string;
  readonly detail: string;
}

function useStableLiveTitle(desired: LiveTitleState, active: boolean): LiveTitleState {
  const [displayed, setDisplayed] = useState(desired);
  const displayedRef = useRef(displayed);
  const desiredRef = useRef(desired);
  const displayedAtRef = useRef(Date.now());
  useEffect(() => {
    desiredRef.current = desired;
    if (!active || (displayedRef.current.activity === desired.activity
      && displayedRef.current.title === desired.title
      && displayedRef.current.detail === desired.detail)) return;
    const remaining = PROCESS_TITLE_MINIMUM_MS - (Date.now() - displayedAtRef.current);
    const commit = () => {
      const next = desiredRef.current;
      displayedRef.current = next;
      displayedAtRef.current = Date.now();
      setDisplayed(next);
    };
    if (remaining <= 0) {
      commit();
      return;
    }
    const timer = setTimeout(commit, remaining);
    return () => { clearTimeout(timer); };
  }, [active, desired.activity, desired.title, desired.detail]);
  return active ? displayed : desired;
}

/** A closed group's title from its top three categories, without counts. */
function useProcessTitle(counts: StepCounts) {
 const tx = useTranslation();
 const labels = counts.slice(0, 3).map(({ kind }) => tx(`agent:step-process.done.${kind}`));
 const [first, second] = labels;
 if (first === undefined) return tx('agent:step-process.done.thinking');
 const continuation = (label: string) => label.charAt(0).toLowerCase() + label.slice(1);
 if (second === undefined) return first;
 if (labels.length === 2) {
 const prefix = tx('agent:step-process.shared-prefix');
 const shared = prefix !== '' && first.startsWith(prefix) && second.startsWith(prefix);
 return tx('agent:step-process.join-two', { first, second: continuation(shared ? second.slice(prefix.length) : second) });
 }
 const title = [first, ...labels.slice(1).map(continuation)].join(tx('agent:step-process.comma'));
 return counts.length > 3 ? tx('agent:step-process.more', { title }) : title;
}

export function StepGroup({ id, counts, open, onToggle, onReveal, hidden = false, direct = false, running = false, liveActivity, activityTitle, detail, showDetail = true, children }: {
  id: string; counts: StepCounts; open: boolean; onToggle: () => void; onReveal?: () => void; hidden?: boolean; direct?: boolean; running?: boolean; liveActivity?: StepActivity | 'thinking'; activityTitle?: string; detail?: string; showDetail?: boolean; children: ReactNode;
}) {
  const defaultTitle = useProcessTitle(counts);
  const stableLive = useStableLiveTitle({
    activity: liveActivity ?? counts[0]?.kind ?? 'thinking',
    title: activityTitle ?? defaultTitle,
    detail: detail ?? '',
  }, running);
  const activity = running ? stableLive.activity : counts[0]?.kind ?? 'thinking';
  const title = running ? stableLive.title : activityTitle ?? defaultTitle;
  const shownDetail = showDetail ? (running ? stableLive.detail : detail ?? '') : '';
  const fullTitle = shownDetail ? `${title} · ${shownDetail}` : title;
  const bodyId = useId();
  const reveal = useCallback(() => {
    if (onReveal) onReveal();
    else if (!open) onToggle();
  }, [onReveal, onToggle, open]);
  const titleRef = useRef<HTMLButtonElement>(null);
  const focusToggle = () => {
    const toggle = titleRef.current;
    if (toggle === null || toggle.closest('[hidden], [inert]') === null) return toggle;
    // A folding process also hides this title. Keep focus on the Turn's visible
    // header instead of reopening the step body.
    const owner = toggle.closest<HTMLElement>('[data-turn-process-owner]')?.dataset.turnProcessOwner;
    if (owner === undefined) return toggle;
    return [...toggle.ownerDocument.querySelectorAll<HTMLElement>('[data-turn-process]')]
      .find(control => control.dataset.turnProcess === owner && control.closest('[hidden], [inert]') === null) ?? toggle;
  };
  const body = useFlowHidden(!open && !direct, reveal, true, focusToggle);
  const content = useRef<HTMLDivElement>(null);
  const { edges, events, initialize } = useProcessScroll(body, content, open && !direct, !direct);
  const handleToggle = useCallback(() => {
    if (!open) initialize(running ? 'bottom' : 'top');
    onToggle();
  }, [initialize, onToggle, open, running]);

  return <div className="min-w-0" hidden={hidden} data-step-process={id} data-group-expanded-mode={direct || undefined}>
    <button ref={titleRef} hidden={direct} type="button" className="group/step flex max-w-full items-center gap-[6px] p-0 border-0 bg-none [color:var(--dsw-alias-label-tertiary)] [font-size:var(--dsh-content-font-size,14px)] leading-[calc(24px+var(--dsh-content-font-delta,0px))] text-left cursor-pointer transition-colors duration-100 motion-reduce:transition-none focus-visible:[color:var(--dsw-alias-label-secondary)] hover:[color:var(--dsw-alias-label-secondary)] aria-[expanded=true]:pb-[8px]" aria-expanded={open} aria-controls={bodyId}
      data-process-activity={activity} onClick={event => { event.currentTarget.focus(); handleToggle(); }}>
      <span className="relative flex-none inline-flex items-center justify-center w-[calc(16px+var(--dsh-content-font-delta,0px))] h-[calc(16px+var(--dsh-content-font-delta,0px))] [color:inherit] [&_svg]:w-[calc(14px+var(--dsh-content-font-delta,0px))] [&_svg]:h-[calc(14px+var(--dsh-content-font-delta,0px))] [&_svg[width='16']]:w-[calc(16px+var(--dsh-content-font-delta,0px))] [&_svg[width='16']]:h-[calc(16px+var(--dsh-content-font-delta,0px))]" aria-hidden="true">
        <span className="absolute inset-0 inline-flex items-center justify-center transition-opacity duration-100 motion-reduce:transition-none opacity-100 group-hover/step:opacity-0 group-focus-visible/step:opacity-0 group-aria-[expanded=true]/step:opacity-0" data-step-process-icon>{ICONS[activity]}</span>
        <span className="absolute inset-0 inline-flex items-center justify-center transition-opacity duration-100 motion-reduce:transition-none opacity-0 group-hover/step:opacity-100 group-focus-visible/step:opacity-100 group-aria-[expanded=true]/step:opacity-100" data-step-process-chevron>{open ? <IconChevronUpOutline14/> : <IconChevronDownOutline14/>}</span>
      </span>
      <TextShimmer active={running}>
        <TextShimmer className="min-w-0 overflow-hidden text-ellipsis whitespace-nowrap">{fullTitle}</TextShimmer>
      </TextShimmer>
    </button>
    <div ref={body} id={bodyId} data-step-process-body tabIndex={open && !direct ? 0 : undefined}
      data-scroll-up={edges.canScrollUp || undefined} data-scroll-down={edges.canScrollDown || undefined}
      className={clsx('max-h-[min(400px,50vh)] overflow-y-auto [&[hidden]]:overflow-clip overscroll-behavior-y-auto [scrollbar-gutter:stable] [--dsh-chat-flow-gap:4px]', direct && 'max-h-none! overflow-visible! [scrollbar-gutter:auto]!', !direct && open && edges.canScrollUp && edges.canScrollDown ? '[mask-image:linear-gradient(to_bottom,transparent_0,#000_24px,#000_calc(100%-24px),transparent_100%)]' : !direct && open && edges.canScrollUp ? '[mask-image:linear-gradient(to_bottom,transparent_0,#000_24px,#000_100%)]' : !direct && open && edges.canScrollDown ? '[mask-image:linear-gradient(to_bottom,#000_0,#000_calc(100%-24px),transparent_100%)]' : undefined)}
      {...events}>
      <div ref={content} className="flex flex-col [&>*]:shrink-0 [&>:not([hidden]):not(:empty)~:not([hidden]):not(:empty)]:mt-[var(--dsh-chat-flow-gap,4px)]" data-step-process-content>{children}</div>
    </div>
  </div>;
}
