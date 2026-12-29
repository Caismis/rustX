/* Copyright (c) 2026 DeepSeek. MIT. Rewritten from ui-chat/ChatView.tsx; see PROVENANCE.md. */
import { createPortal } from 'react-dom';
import { Component, createRef, type ReactNode } from 'react';
import { IconChevronDownOutline14 } from '../primitives/icons/index.tsx';

interface Anchor { key: string; top: number }
interface ReadingPosition { anchors: Anchor[]; top: number }
const FOLLOW_THRESHOLD = 25;
const TURN_TOP_INSET = 24;
const TOP_LOAD_THRESHOLD = 160;
const SCROLL_SAMPLE_MS = 500;
const SCROLL_MEMORY_LIMIT = 200;
const scrollMemory = new Map<string, ReadingPosition>();
function turnStart(row: HTMLElement) {
  let start = row;
  for (let previous = row.previousElementSibling; previous instanceof HTMLElement && previous.dataset.chatFlowKind === 'user'; previous = previous.previousElementSibling)
    if (!previous.hidden) start = previous;
  return start;
}
interface ViewportProps {
  /** Stable logical reading identity; attachment admission is a separate owner. */
  resetKey?: unknown;
  /** Session-scoped identity for detached-reading memory across remounts. */
  memoryKey?: string;
  children: ReactNode;
  overlay?: ReactNode;
  latestLabel?: string;
  /** Resident hidden chats must not portal floating chrome into a visible sibling. */
  chromeVisible?: boolean;
  historical?: boolean;
  /** Loading the initial reading window is passive; it does not detach a following reader. */
  initialHistoryLoading?: boolean;
  onLatest?: () => void;
  /** Called once per top-edge anchor when a reader scrolls near the top edge. */
  onReachTop?: () => void;
  latestTurn?: string;
  /** null means observed detached reading with no native owner; undefined is
   * unobserved/follow mode, where the rail may use current native state. */
  onActiveTurn?: (key: string | null | undefined) => void;
}
/** One coordinator owns every automatic Chat correction before paint. Native
 * scrolling changes intent synchronously, including while a frame is pending. */
export class ChatViewport extends Component<ViewportProps, { detached: boolean; chromeHost?: HTMLElement }> {
  state: { detached: boolean; chromeHost?: HTMLElement } = { detached: false };
  private scroller = () => this.viewport.current?.closest<HTMLElement>('[data-conversation-scroll]') ?? this.viewport.current;
  private viewport = createRef<HTMLDivElement>();
  private content = createRef<HTMLDivElement>();
  private observer?: ResizeObserver;
  private frame?: number;
  private scrollSample?: ReturnType<typeof setTimeout>;
  private deferredScrollSample = false;
  private pendingReading?: ReadingPosition;
  private pendingFollowing?: boolean;
  private reading?: ReadingPosition;
  private pendingRestore?: ReadingPosition;
  private following = true;
  private writtenTop = 0;
  private mounted = false;
  private intent = 0;
  private retireGesture?: () => void;
  private retireNavigation = () => {
    const retire = this.retireGesture; this.retireGesture = undefined;
    this.explicitLatest = undefined;
    this.intent++; this.navigation = undefined; this.landed = undefined; retire?.();
  };
  private navigation?: { unavailable?: () => void; intent: number; anchor: string; current: () => boolean };
  private landed?: { anchor: string; current: () => boolean };
  private active?: string | null;
  private explicitLatest?: 'turn' | 'bottom';
  private topLoadAnchor?: string;
  private checkTopLoad = () => {
    const el = this.scroller();
    if (!el || el.closest('[hidden]') || this.props.initialHistoryLoading) return;
    const floor = Math.max(0, el.scrollHeight - el.clientHeight);
    if (el.scrollTop > TOP_LOAD_THRESHOLD) {
      this.topLoadAnchor = undefined;
      return;
    }
    if (!this.props.onReachTop || floor <= 0) return;
    const first = this.rows()[0]?.dataset.chatAnchorKey;
    if (!first || this.topLoadAnchor === first) return;
    this.topLoadAnchor = first;
    this.props.onReachTop();
  };
  private rows() { return [...(this.content.current?.querySelectorAll<HTMLElement>('[data-chat-anchor-key]') ?? [])].filter(row => !row.closest('[hidden]')); }
  private position(): ReadingPosition | undefined {
    const el = this.scroller();
    if (!el) return;
    const top = el.getBoundingClientRect().top, rows = this.rows();
    const index = Math.max(0, rows.findIndex(row => row.getBoundingClientRect().bottom > top));
    return { top: el.scrollTop, anchors: [rows[index], rows[index + 1], rows[index - 1]].filter(Boolean).map(row => ({ key: row.dataset.chatAnchorKey!, top: row.getBoundingClientRect().top - top })) };
  }
  private markLayoutDirty = () => {
    if (!this.mounted || this.frame !== undefined) return;
    this.frame = requestAnimationFrame(() => { this.frame = undefined; this.commitLayout(); });
  };
  private onComposerBeforeInput = (event: Event) => {
    if ((event.target as Element).closest('[data-composer-seat]')) this.onScroll();
  };
  private onComposerInput = (event: Event) => {
    if (!(event.target as Element).closest('[data-composer-seat]')) return;
    this.writtenTop = this.scroller()!.scrollTop;
    this.markLayoutDirty();
  };
  private commitLayout = () => {
    if (this.frame !== undefined) cancelAnimationFrame(this.frame);
    this.frame = undefined;
    const el = this.scroller();
    if (!this.mounted || !el || el.closest('[hidden]')) return;
    if (this.deferredScrollSample) this.sampleScroll();
    this.onScroll();
    const floor = Math.max(0, el.scrollHeight - el.clientHeight);
    el.querySelector('[data-composer-seat]')?.toggleAttribute('data-sticky-overflow', floor > 0);
    if (this.scrollSample !== undefined) return;
    let desired = el.scrollTop;
    const navigation = this.navigation;
    this.navigation = undefined;
    if (navigation && navigation.intent === this.intent && navigation.current()) {
      this.retireGesture = undefined;
      const row = this.rows().find(row => row.dataset.chatAnchorKey === navigation.anchor);
      if (row) {
        desired = el.scrollTop + turnStart(row).getBoundingClientRect().top - el.getBoundingClientRect().top;
        this.landed = navigation;
        if (navigation.unavailable) {
          row.dataset.searchHighlight = String(navigation.intent);
          row.classList.add('bg-accent');
          window.setTimeout(() => {
            if (row.dataset.searchHighlight === String(navigation.intent)) {
              delete row.dataset.searchHighlight;
              row.classList.remove('bg-accent');
            }
          }, 2000);
        }
      } else navigation.unavailable?.();
    } else if (this.explicitLatest === 'turn' && !this.props.historical) {
      const row = this.rows().reverse().find(row => row.dataset.chatAnchorKey?.startsWith('turn:'));
      desired = row ? el.scrollTop + turnStart(row).getBoundingClientRect().top - el.getBoundingClientRect().top - TURN_TOP_INSET : floor;
      this.following = floor - desired <= FOLLOW_THRESHOLD;
      this.explicitLatest = this.following ? 'bottom' : undefined;
      if (this.following) desired = floor;
      else if (row) {
        const intent = this.intent;
        this.landed = { anchor: row.dataset.chatAnchorKey!, current: () => this.intent === intent };
        this.setState({ detached: true });
      }
    } else if (this.following) desired = floor;
    else if (this.reading) {
      const rows = this.rows();
      const anchor = this.reading.anchors.find(anchor => rows.some(row => row.dataset.chatAnchorKey === anchor.key));
      const row = anchor && rows.find(row => row.dataset.chatAnchorKey === anchor.key);
      if (row && anchor) {
        desired = el.scrollTop + row.getBoundingClientRect().top - el.getBoundingClientRect().top - anchor.top;
        this.pendingRestore = undefined;
      } else if (this.pendingRestore && this.props.initialHistoryLoading) {
        desired = floor;
      } else {
        desired = this.reading.top;
        this.pendingRestore = undefined;
      }
    }
    desired = Math.max(0, Math.min(floor, desired));
    // The sole automatic scroll-position assignment in Chat.
    if (Math.abs(el.scrollTop - desired) > 0.5) el.scrollTop = desired;
    this.writtenTop = el.scrollTop;
    this.reading = this.following ? undefined : this.pendingRestore ? this.reading : this.position();
    this.publishActive();
  };
  private publishActive = () => {
    const el = this.scroller();
    if (!el) return;
    const regions = [...(this.content.current?.querySelectorAll<HTMLElement>('[data-chat-turn-owner]') ?? [])].filter(row => !row.closest('[hidden]'));
    const line = el.getBoundingClientRect().top + Math.min(96, el.clientHeight * 0.2);
    const first = regions[0];
    const region = this.following ? regions.at(-1)
      : regions.reverse().find(row => row.getBoundingClientRect().top <= line) ?? first;
    const owner = region?.dataset.chatTurnOwner;
    const landed = this.landed;
    const located = landed?.current() && regions.some(row => row.dataset.chatTurnOwner === landed.anchor)
      ? landed.anchor : undefined;
    if (!located) this.landed = undefined;
    const key = located ?? (this.following && this.props.latestTurn ? this.props.latestTurn
      : owner ?? (this.following ? undefined : null));
    if (key !== this.active) { this.active = key; this.props.onActiveTurn?.(key); }
  };
  private onScroll = () => {
    const el = this.scroller()!;
    if (el.closest('[hidden]')) return;
    this.adoptScroll(el.scrollTop, Math.max(0, el.scrollHeight - el.clientHeight));
  };
  private adoptScroll(top: number, floor: number, position?: ReadingPosition) {
    const previous = Math.min(this.writtenTop, floor);
    if (top < previous || Math.abs(top - previous) > 0.5) {
      this.retireNavigation();
      this.pendingRestore = undefined;
      this.pendingReading = position ?? this.position();
      this.pendingFollowing = Math.abs(floor - top) <= FOLLOW_THRESHOLD;
      if (top > previous && Math.abs(floor - top) < 1) {
        this.cancelScrollSample();
        this.following = true; this.reading = undefined;
        if (this.state.detached) this.setState({ detached: false });
        this.publishActive();
      } else this.scrollSample ??= setTimeout(this.sampleScroll, SCROLL_SAMPLE_MS);
      if (top < previous) this.checkTopLoad();
      else if (top > TOP_LOAD_THRESHOLD) this.topLoadAnchor = undefined;
    }
    this.writtenTop = top;
  }
  private cancelScrollSample = () => {
    if (this.scrollSample !== undefined) clearTimeout(this.scrollSample);
    this.scrollSample = undefined;
    this.deferredScrollSample = false;
    this.pendingReading = undefined;
    this.pendingFollowing = undefined;
  };
  private sampleScroll = () => {
    if (this.scrollSample === undefined) return;
    const el = this.scroller();
    if (el?.closest('[hidden]')) { this.deferredScrollSample = true; return; }
    const position = this.pendingReading;
    this.cancelScrollSample();
    if (!el) return;
    // A pending gesture blocks layout corrections immediately. Once it settles,
    // Harness's tail tolerance decides whether the reader is still following.
    this.following = Math.abs(Math.max(0, el.scrollHeight - el.clientHeight) - el.scrollTop) <= FOLLOW_THRESHOLD;
    this.reading = this.following ? undefined : position ?? this.position();
    this.writtenTop = el.scrollTop;
    if (!this.following) this.markLayoutDirty();
    if (this.state.detached === this.following) this.setState({ detached: !this.following });
    if (!this.following) this.checkTopLoad();
    this.publishActive();
  };
  /** Explicit action changes intent; positioning still belongs to the frame. */
  returnToBottom = () => this.resumeLatest('bottom');
  returnToLatestTurn = () => this.resumeLatest('turn');
  private resumeLatest(destination: 'bottom' | 'turn') {
    this.cancelScrollSample();
    this.pendingRestore = undefined;
    this.writtenTop = this.scroller()?.scrollTop ?? this.writtenTop;
    this.retireNavigation();
    this.explicitLatest = destination;
    this.following = true; this.reading = undefined;
    this.setState({ detached: false }); this.markLayoutDirty();
    this.props.onLatest?.();
  };
  beginNavigation = (retired?: () => void) => {
    this.cancelScrollSample();
    this.retireNavigation();
    this.pendingRestore = undefined;
    this.retireGesture = retired;
    this.writtenTop = this.scroller()?.scrollTop ?? this.writtenTop;
    const intent = this.intent;
    this.navigation = undefined; this.following = false; this.reading = this.position();
    this.setState({ detached: true });
    const current = () => { if (this.mounted) this.onScroll(); return this.mounted && this.intent === intent; };
    return { current,
      commit: (anchor: string, current: () => boolean = () => true, unavailable?: () => void) => {
        if (!this.mounted || this.intent !== intent || !current()) return false;
        this.navigation = { intent, anchor, current, unavailable }; this.markLayoutDirty(); return true;
      } };
  };
  private saveMemory(key?: string) {
    if (!key) return;
    const following = this.scrollSample !== undefined && this.pendingFollowing !== undefined
      ? this.pendingFollowing : this.following;
    const reading = following ? undefined : this.pendingReading ?? this.reading;
    scrollMemory.delete(key);
    if (!reading) return;
    if (scrollMemory.size >= SCROLL_MEMORY_LIMIT) scrollMemory.delete(scrollMemory.keys().next().value!);
    scrollMemory.set(key, reading);
  }
  private restoreMemory(key?: string): boolean {
    const saved = key === undefined ? undefined : scrollMemory.get(key);
    if (!saved) return false;
    scrollMemory.delete(key!);
    scrollMemory.set(key!, saved);
    this.following = false;
    this.reading = saved;
    this.pendingRestore = saved;
    return true;
  }
  componentDidMount() {
    this.mounted = true;
    const scroller = this.scroller()!;
    this.writtenTop = scroller.scrollTop;
    if (this.restoreMemory(this.props.memoryKey) && !this.state.detached) {
      this.setState({ detached: true });
    }
    scroller.addEventListener('scroll', this.onScroll);
    scroller.addEventListener('scrollend', this.sampleScroll);
    scroller.addEventListener('beforeinput', this.onComposerBeforeInput, true);
    scroller.addEventListener('input', this.onComposerInput);
    if (scroller !== this.viewport.current) this.setState({ chromeHost: scroller.parentElement! });
    if (scroller.clientHeight) this.commitLayout();
    else this.markLayoutDirty();
    if (typeof ResizeObserver !== 'undefined') {
      this.observer = new ResizeObserver(this.commitLayout);
      this.observer.observe(this.content.current!);
      this.observer.observe(scroller);
      const composer = scroller.querySelector('[data-composer-seat]');
      if (composer) this.observer.observe(composer);
    }
  }
  getSnapshotBeforeUpdate() {
    const el = this.scroller();
    if (!el || el.closest('[hidden]')) return {};
    const floor = Math.max(0, el.scrollHeight - el.clientHeight);
    if (floor < this.writtenTop && el.scrollTop === floor) this.writtenTop = floor;
    const position = this.position();
    if (!this.following && !this.pendingRestore && this.frame === undefined) this.reading = position;
    return { first: this.rows()[0]?.dataset.chatAnchorKey, position, top: el.scrollTop, floor: Math.max(0, el.scrollHeight - el.clientHeight) };
  }
  componentDidUpdate(_previous: Readonly<ViewportProps>, _state: unknown, before: { first?: string; position?: ReadingPosition; top?: number; floor?: number }) {
    if (this.scroller()?.closest('[hidden]')) return;
    if (_previous.resetKey !== this.props.resetKey) {
      const sameMemory = _previous.memoryKey === this.props.memoryKey;
      if (!sameMemory) this.saveMemory(_previous.memoryKey);
      this.cancelScrollSample();
      this.retireNavigation();
      this.pendingRestore = undefined;
      this.topLoadAnchor = undefined;
      this.following = true; this.reading = undefined;
      this.writtenTop = this.scroller()?.scrollTop ?? 0;
      const restored = !sameMemory && this.restoreMemory(this.props.memoryKey);
      if (this.state.detached !== restored) this.setState({ detached: restored });
      this.commitLayout(); return;
    }
    if (before.top !== undefined && before.floor !== undefined) this.adoptScroll(before.top, before.floor, before.position);
    this.writtenTop = this.scroller()?.scrollTop ?? this.writtenTop;
    const rows = this.rows();
    if (!_previous.initialHistoryLoading && !this.explicitLatest && before.first && rows[0]?.dataset.chatAnchorKey !== before.first && rows.some(row => row.dataset.chatAnchorKey === before.first)) {
      if (this.following) this.reading = before.position;
      this.following = false;
      if (!this.state.detached) this.setState({ detached: true });
    }
    if (_previous !== this.props) {
      if (_previous.initialHistoryLoading || this.props.initialHistoryLoading || !before.first && rows.length) this.commitLayout();
      else this.markLayoutDirty();
    }
  }
  componentWillUnmount() {
    this.saveMemory(this.props.memoryKey);
    this.scroller()?.querySelector('[data-composer-seat]')?.removeAttribute('data-sticky-overflow');
    this.scroller()?.removeEventListener('scroll', this.onScroll);
    this.scroller()?.removeEventListener('scrollend', this.sampleScroll);
    this.scroller()?.removeEventListener('beforeinput', this.onComposerBeforeInput, true);
    this.scroller()?.removeEventListener('input', this.onComposerInput);
    this.mounted = false;
    this.cancelScrollSample();
    this.retireNavigation();
    this.observer?.disconnect();
    if (this.frame !== undefined) cancelAnimationFrame(this.frame);
    this.frame = undefined;
  }
  render() {
    const chrome = this.props.chromeVisible === false ? null : <>{this.props.overlay}{this.props.latestLabel && (this.state.detached || this.props.historical && !this.explicitLatest) && <button type="button" data-chat-latest className="chat-return-latest" aria-label={this.props.latestLabel} title={this.props.latestLabel} onClick={this.returnToBottom}><IconChevronDownOutline14 size={16}/></button>}</>;
    return <div className="chat-reading-surface">
      <div ref={this.viewport} className="conversation-scroll" style={{ overflowAnchor: 'none' }}>
        <div ref={this.content}>{this.props.children}</div>
      </div>
      {this.state.chromeHost ? createPortal(chrome, this.state.chromeHost) : chrome}
    </div>;
  }
}
