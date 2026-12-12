import { useState } from 'react';
import { AgentTranscript } from '../src/app/agent/AgentTranscript';
import { TurnNavigator } from '../src/app/agent/TurnNavigator';
import { ConversationLive } from '../src/app/agent/ConversationLive';
import { Server, snapshot } from './fixture';
import { turnAnchor } from '../src/client/transcript';
import type { RuntimeClientTranscriptEntry, TurnProcessView } from '../../protocol/app-server/v90';
import { act, cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { ChatViewport } from '../src/presentation/layout/ChatViewport';
function readerScroll(element: Element) { fireEvent.scroll(element); fireEvent(element, new Event('scrollend')); }
import { railAwareResizeObserver } from './turn-navigator-fixture';
let resize: () => void;
const disconnect = vi.fn();
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });
it('a native scope change retires detached navigation and follows the new tail without replacing the viewport', () => {
  let frame: FrameRequestCallback | undefined;
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => { frame = callback; return 1; });
  vi.stubGlobal('cancelAnimationFrame', () => {});
  vi.stubGlobal('ResizeObserver', railAwareResizeObserver(() => {}));
  let controller: ChatViewport | null = null;
  const ui = render(<ChatViewport ref={value => { controller = value; }} resetKey="original"><div data-chat-anchor-key="prompt">Question</div></ChatViewport>);
  const el = ui.container.querySelector('.conversation-scroll') as HTMLElement;
  Object.defineProperties(el, { scrollHeight: { get: () => 600 }, clientHeight: { get: () => 200 } });
  const flush = () => { const callback = frame; frame = undefined; act(() => callback?.(0)); };
  flush(); expect(el.scrollTop).toBe(400);
  let ticket: ReturnType<ChatViewport['beginNavigation']>;
  act(() => { ticket = controller!.beginNavigation(); });
  ui.rerender(<ChatViewport ref={value => { controller = value; }} resetKey="replay"><div data-chat-anchor-key="prompt">Question</div><div>New response</div></ChatViewport>);
  expect(ui.container.querySelector('.conversation-scroll')).toBe(el);
  expect(ticket!.current()).toBe(false); flush(); expect(el.scrollTop).toBe(400);
});
it('preserves the stable reading anchor for prepend and growth, follows only at bottom', () => {
  vi.stubGlobal('ResizeObserver', class { constructor(callback: () => void) { resize = callback; } observe() {} disconnect = disconnect; });
  let frame: FrameRequestCallback | undefined;
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => { frame = callback; return 1; });
  vi.stubGlobal('cancelAnimationFrame', () => { frame = undefined; });
  const flush = () => { const callback = frame; frame = undefined; callback?.(0); };
  let height = 600;
  const positions: Record<string, number> = { a: 0, b: 200, c: 400 };
  const content = (ids: string[]) => ids.map(id => <div key={id} data-chat-anchor-key={id}>{id}</div>);
  const ui = render(<ChatViewport>{content(['a', 'b', 'c'])}</ChatViewport>);
  const viewport = ui.container.querySelector('.conversation-scroll') as HTMLElement;
  Object.defineProperties(viewport, { scrollHeight: { get: () => height }, clientHeight: { get: () => 200 } });
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    const key = this.dataset.chatAnchorKey;
    const top = key ? positions[key] - viewport.scrollTop : 0;
    return { top, bottom: top + 200, left: 0, right: 500, width: 500, height: 200, x: 0, y: top, toJSON() {} };
  });
  resize(); flush(); expect(viewport.scrollTop).toBe(400);
  viewport.scrollTop = 210; readerScroll(viewport);
  // ResizeObserver after reflow keeps b at -10px, independent of total height.
  positions.a += 100; positions.b += 100; positions.c += 100; height += 100;
  resize(); flush(); expect(viewport.scrollTop).toBe(310);
  // React's pre-mutation snapshot captures b before adding a preceding row.
  const measure = vi.mocked(HTMLElement.prototype.getBoundingClientRect).getMockImplementation()!;
  let prepended = false;
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    if (!prepended && ui.container.querySelector('[data-chat-anchor-key="older"]')) {
      prepended = true; positions.older = 0; positions.a += 150; positions.b += 150; positions.c += 150; height += 150;
    }
    return measure.call(this);
  });
  ui.rerender(<ChatViewport>{content(['older', 'a', 'b', 'c'])}</ChatViewport>);
  flush(); expect(viewport.scrollTop).toBe(460);
  height += 200; resize(); flush(); expect(viewport.scrollTop).toBe(460);
  viewport.scrollTop = height - 200; readerScroll(viewport);
  height += 100; resize(); flush(); expect(viewport.scrollTop).toBe(height - 200);
  ui.unmount(); expect(disconnect).toHaveBeenCalledOnce();
});

it('pre-paint observation coalesces pending React work and newer user intent wins', () => {
  let frame: FrameRequestCallback | undefined;
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => { frame = callback; return 1; });
  const cancel = vi.fn(() => { frame = undefined; });
  vi.stubGlobal('cancelAnimationFrame', cancel);
  vi.stubGlobal('ResizeObserver', railAwareResizeObserver(callback => { resize = callback; }));
  let height = 600, top = 0, writes = 0;
  const ui = render(<ChatViewport><div data-chat-anchor-key="a">0</div></ChatViewport>);
  const el = ui.container.querySelector('.conversation-scroll') as HTMLElement;
  Object.defineProperties(el, { scrollHeight: { get: () => height }, clientHeight: { get: () => 200 }, scrollTop: { get: () => top, set: value => { top = value; writes++; } } });
  const flush = () => { const cb = frame; frame = undefined; cb?.(0); };
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    const y = this.dataset.chatAnchorKey ? -top : 0;
    return { top: y, bottom: y + 1000, x: 0, y, height: 1000, width: 500, left: 0, right: 500, toJSON() {} };
  });
  for (let n = 0; n < 10; n++) resize();
  for (let n = 0; n < 5; n++) ui.rerender(<ChatViewport><div data-chat-anchor-key="a">{n}</div></ChatViewport>);
  flush(); expect(writes).toBe(1); expect(top).toBe(400);
  height += 100; resize(); expect(top).toBe(500);
  const beforeGesture = writes;
  top = 100; readerScroll(el); flush();
  expect(top).toBe(100); expect(writes).toBe(beforeGesture);
  for (let n = 0; n < 100; n++) { height += 10; ui.rerender(<ChatViewport><div data-chat-anchor-key="a">{n}</div></ChatViewport>); resize(); flush(); }
  expect(writes).toBe(beforeGesture); expect(top).toBe(100);
  top = height - 200; readerScroll(el); height += 20; resize(); flush();
  expect(top).toBe(height - 200); expect(writes).toBe(beforeGesture + 1);
  resize(); flush(); expect(writes).toBe(beforeGesture + 1);
  resize(); ui.unmount(); expect(frame).toBeUndefined();
});

it('short-history prepend retains reading ownership through disappearing anchors and shrink', () => {
  let frame: FrameRequestCallback | undefined;
  vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => { frame = cb; return 1; });
  vi.stubGlobal('cancelAnimationFrame', () => { frame = undefined; });
  vi.stubGlobal('ResizeObserver', class { constructor(cb: () => void) { resize = cb; } observe() {} disconnect() {} });
  let height = 100, top = 0;
  const positions: Record<string, number> = { a: 0, b: 100, older: -200 };
  const content = (ids: string[]) => ids.map(id => <div key={id} data-chat-anchor-key={id}>{id}</div>);
  const ui = render(<ChatViewport>{content(['a', 'b'])}</ChatViewport>);
  const el = ui.container.querySelector('.conversation-scroll') as HTMLElement;
  Object.defineProperties(el, { scrollHeight: { get: () => height }, clientHeight: { get: () => 200 }, scrollTop: { get: () => top, set: value => { top = value; } } });
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    const offset = ui.container.querySelector('[data-chat-anchor-key="older"]') ? 200 : 0;
    const y = this.dataset.chatAnchorKey ? positions[this.dataset.chatAnchorKey] + offset - top : 0;
    return { top: y, bottom: y + 100, x: 0, y, height: 100, width: 500, left: 0, right: 500, toJSON() {} };
  });
  const flush = () => { const cb = frame; frame = undefined; cb?.(0); };
  flush(); expect(top).toBe(0);
  height = 400; ui.rerender(<ChatViewport>{content(['older', 'a', 'b'])}</ChatViewport>); flush(); expect(top).toBe(200);
  height = 800; resize(); flush(); expect(top).toBe(200); // Prepend transferred ownership even when the old page fitted.
  ui.rerender(<ChatViewport>{content(['older', 'b'])}</ChatViewport>); flush(); expect(top).toBe(200); // Next semantic row remains at +100.
  positions.b += 75; resize(); flush(); expect(top).toBe(275); // Image/Markdown expansion above the survivor.
  height = 350; top = 150; readerScroll(el); resize(); flush(); expect(top).toBe(150); // Browser clamp is not new follow intent.
  height = 800; resize(); flush(); expect(top).toBe(150);
  ui.rerender(<ChatViewport><div>No anchored rows</div></ChatViewport>); flush(); expect(top).toBe(150); // Bounded absolute fallback, never tail.
});

function coordinatedViewport(latestTurn?: string) {
  let frame: FrameRequestCallback | undefined, height = 1000, top = 0;
  const positions: Record<string, number> = { a: 0, b: 200, 'prompt:target': 380, 'turn:target': 500 };
  vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => { frame = cb; return 1; });
  vi.stubGlobal('cancelAnimationFrame', () => { frame = undefined; });
  vi.stubGlobal('ResizeObserver', class { constructor(cb: () => void) { resize = cb; } observe() {} disconnect() {} });
  let owner: ChatViewport | null = null;
  const active=vi.fn();
  const content = (ids: string[]) => ids.map(id => <div key={id} data-chat-anchor-key={id} data-chat-flow-kind={id.startsWith('prompt:') ? 'user' : undefined} data-chat-turn-owner={id.startsWith('turn:') ? id : undefined}>{id}</div>);
  const element = (ids: string[]) => <ChatViewport ref={value => { owner = value; }} latestTurn={latestTurn} onActiveTurn={active} latestLabel="Return to latest">{content(ids)}</ChatViewport>;
  const ui = render(element(['a', 'b', 'turn:target']));
  const el = ui.container.querySelector('.conversation-scroll') as HTMLElement;
  Object.defineProperties(el, { scrollHeight: { get: () => height }, clientHeight: { get: () => 200 }, scrollTop: { get: () => top, set: value => { top = value; } } });
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    const y = this.dataset.chatAnchorKey ? positions[this.dataset.chatAnchorKey] - top : 0;
    return { top: y, bottom: y + 200, x: 0, y, height: 200, width: 500, left: 0, right: 500, toJSON() {} };
  });
  const flush = () => { const cb = frame; frame = undefined; cb?.(0); };
  flush();
  return { ui, el, owner: () => owner!, active, positions, flush, top: () => top,
    scroll(value: number) { top = value; readerScroll(el); },
    grow(value: number) { act(() => { height += value; resize(); }); },
    replace(ids: string[]) { ui.rerender(element(ids)); } };
}

it('ordinary short detached reading exposes Return to latest and subsequently follows streaming', () => {
  const v = coordinatedViewport();
  expect(v.top()).toBe(800); expect(v.ui.queryByRole('button', { name: 'Return to latest' })).toBeNull();
  v.scroll(210); expect(v.ui.getByRole('button', { name: 'Return to latest' })).toBeTruthy();
  v.grow(400); v.flush(); expect(v.top()).toBe(210);
  fireEvent.click(v.ui.getByRole('button', { name: 'Return to latest' })); v.flush();
  expect(v.top()).toBe(1200);
  v.grow(300); v.flush(); expect(v.top()).toBe(1500);
  v.scroll(210); v.grow(200); v.flush(); expect(v.top()).toBe(210);
});

it('tail following survives a layout clamp before content rebounds and its scroll event arrives', () => {
  const v = coordinatedViewport();
  expect(v.top()).toBe(800);
  // A shorter native projection clamps the browser before its scroll event.
  v.el.scrollTop = 729; v.grow(-71);
  // The next React update can see that clamped layout before appending output.
  v.replace(['a', 'b', 'turn:target']);
  v.grow(99); v.flush();
  expect(v.top()).toBe(828);
  expect(v.ui.queryByRole('button', { name: 'Return to latest' })).toBeNull();
  // A sampled upward gesture outside the native follow tolerance still detaches.
  v.scroll(700); v.grow(40); v.flush(); expect(v.top()).toBe(700);
  expect(v.ui.getByRole('button', { name: 'Return to latest' })).toBeTruthy();
});

it('newer native user scroll retires navigation both before reply and before its layout frame', () => {
  const v = coordinatedViewport();
  const first = v.owner().beginNavigation(); v.scroll(210);
  expect(first.current()).toBe(false); expect(first.commit('turn:target')).toBe(false);
  v.flush(); expect(v.top()).toBe(210);
  const second = v.owner().beginNavigation(); expect(second.commit('turn:target')).toBe(true);
  v.scroll(250); v.flush(); expect(v.top()).toBe(250); expect(second.current()).toBe(false);
});

it('target replacement exits follow, preserves reflow and missing anchors never enter follow', () => {
  const v = coordinatedViewport();
  const ticket = v.owner().beginNavigation();
  v.replace(['turn:target']); expect(ticket.commit('turn:target')).toBe(true); v.flush(); expect(v.top()).toBe(500);
  // Content, Tool/image disclosure and column/sidebar/panel reflow all deliver
  // the same observer contract; semantic anchor position, not height, wins.
  for (const reflow of [80, 150, 60, 90]) {
    v.positions['turn:target'] += reflow; v.grow(reflow + 100); v.flush();
    expect(v.top()).toBe(v.positions['turn:target']);
  }
  const missing = v.owner().beginNavigation(); v.replace([]); missing.commit('turn:gone'); v.flush();
  const retained = v.top(); v.grow(500); v.flush(); expect(v.top()).toBe(retained);
  fireEvent.click(v.ui.getByRole('button', { name: 'Return to latest' }));
  // Content may prepend before the frame that returns to the tail.
  v.positions.older = 0; v.replace(['older', 'a', 'b', 'turn:target']); v.flush();
  const bottom = v.top(); v.grow(100); v.flush(); expect(v.top()).toBe(bottom + 100);
});

it('authority replacement after native installation still retires the scheduled navigation frame', () => {
  const v = coordinatedViewport(); v.scroll(210);
  const ticket = v.owner().beginNavigation(); let authority = true;
  expect(ticket.commit('turn:target', () => authority)).toBe(true);
  authority = false; v.flush(); expect(v.top()).toBe(210);
});

it('follow publishes the live native turn without a locate cursor; navigated anchors and Return to latest own active reading',()=>{
 const v=coordinatedViewport('turn:live');
 expect(v.active).toHaveBeenLastCalledWith('turn:live');
 const ticket=v.owner().beginNavigation();v.replace(['turn:target']);ticket.commit('turn:target');v.flush();
 expect(v.top()).toBe(500);expect(v.active).toHaveBeenLastCalledWith('turn:target');
 v.grow(300);v.flush();expect(v.top()).toBe(500);
 fireEvent.click(v.ui.getByRole('button',{name:'Return to latest'}));v.replace(['a','b','turn:target']);v.flush();
 expect(v.active).toHaveBeenLastCalledWith('turn:live');const bottom=v.top();v.grow(100);v.flush();expect(v.top()).toBe(bottom+100);
});

it('a Turn jump lands on the user prompt opening the Turn, not its first response row', () => {
  const v = coordinatedViewport();
  const ticket = v.owner().beginNavigation(); v.replace(['a', 'b', 'prompt:target', 'turn:target']); ticket.commit('turn:target'); v.flush();
  expect(v.top()).toBe(380); expect(v.active).toHaveBeenLastCalledWith('turn:target');
});

for (const outcome of ['completed', 'timed_out'] as const) it(`native ${outcome} long-turn regions own reading and rail through reflow and the final tail`, async () => {
  const server = new Server();
  await server.attached('A');
  const owner = (attempt: string, cursor: string): TurnProcessView & { attempt_id: string } => ({attempt_id_source:null,
    conversation_id: 'conversation-A', attempt_id: attempt, control_cursor: cursor,
    outcome, message_count: 2, tool_call_count: 0, final_message_locator:null,final_message_id_deferred:false,final_message_id_source:null,final_message_id: `${attempt}-body`,
  });
  const a = owner('A', '1'), b = owner('B', '3');
  const entry = (cursor: string, id: string, turn_process: TurnProcessView): RuntimeClientTranscriptEntry => ({
    cursor, turn_process, item: { type: 'message', message: { role: 'assistant', id, content: [{ type: 'text', text: id }] } },
  });
  const entries = [entry('1', 'A-start', a), entry('2', 'A-body', a), entry('3', 'B-start', b), entry('4', 'B-body', b)];
  server.handlers.set('session/turns', () => ({ type: 'conversation_turns', page: {
    cut: { conversation_id: 'conversation-A', through: '6', journal: '6', transcript: '4', mutation_revision: '0' ,ledger_through:'0',surface_revision:'0',transcript_total:'0',pending_through:'0',pending_total:'0'},
    offset: 0, total: "2", turns: [a, b].map((turn, index) => ({ id:{conversation_id:turn.conversation_id,attempt_id:turn.attempt_id,attempt_id_source:turn.attempt_id_source}, ordinal: index + 1, cursor: turn.control_cursor, prompt: '', response: '' })),
  } }));
  let frame: FrameRequestCallback | undefined, height = 2000;
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => { frame = callback; return 1; });
  vi.stubGlobal('cancelAnimationFrame', () => { frame = undefined; });
  vi.stubGlobal('ResizeObserver', railAwareResizeObserver(callback => { resize = callback; }));
  const active = vi.fn();
  function Reading() {
    const [current, setCurrent] = useState<string | null>();
    return <ChatViewport onActiveTurn={key => { active(key); setCurrent(key); }}
      overlay={<TurnNavigator client={server.client} sessionId="A" active={current} onNavigate={() => {}}/>}>
      <AgentTranscript snapshot={{ ...snapshot(), transcript: { entries } }}/>
    </ChatViewport>;
  }
  const ui = await act(async () => render(<Reading/>));
  const viewport = ui.container.querySelector<HTMLElement>('.conversation-scroll')!;
  const positions: Record<string, number> = { [turnAnchor(a)]: 0, 'message:A-start': 0, 'message:A-body': 100,
    [turnAnchor(b)]: 1000, 'message:B-start': 1000, 'message:B-body': 1100 };
  Object.defineProperties(viewport, { scrollHeight: { get: () => height }, clientHeight: { get: () => 200 } });
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    const key = this.dataset.chatAnchorKey, top = key ? positions[key] - viewport.scrollTop : 0;
    const size = key?.endsWith('-body') ? 900 : 20;
    return { top, bottom: top + size, left: 0, right: 500, width: 500, height: size, x: 0, y: top, toJSON() {} };
  });
  const flush = () => act(() => { const callback = frame; frame = undefined; callback?.(0); });
  const scroll = (top: number) => { viewport.scrollTop = top; readerScroll(viewport); };
  const expectActive = (turn: TurnProcessView) => {
    expect(active).toHaveBeenLastCalledWith(turnAnchor(turn));
    const marks = [...ui.container.querySelectorAll('[data-turn-id][aria-current="true"]')];
    expect(marks.map(mark => mark.getAttribute('data-turn-id'))).toEqual([turnAnchor(turn).slice(5)]);
  };
  flush(); scroll(400); flush();
  expectActive(a); // A marker ends at 20, A body contains 400, B begins at 1000.
  // Disclosure updates and width/image growth use the same observer and frame.
  if (outcome === 'completed') fireEvent.click(ui.getAllByRole('button', { name: 'Worked' })[0]);
  for (const growth of [80, 150, 60]) {
    positions['message:A-body'] += growth;
    positions[turnAnchor(b)] += growth; positions['message:B-start'] += growth; positions['message:B-body'] += growth;
    height += growth;
    resize(); flush();
    expect(viewport.scrollTop).toBe(positions['message:A-body'] + 300);
    expectActive(a);
  }
  // The reading line is 40px into this 200px viewport; keep the exact 1px boundary.
  scroll(positions[turnAnchor(b)] - 41); expectActive(a);
  scroll(positions[turnAnchor(b)] - 40); expectActive(b);
  scroll(positions['message:B-body'] + 500); flush();
  expectActive(b); // No later anchor; B remains active after its marker is gone.
  ui.unmount(); server.client.disconnect();
});


it('the final native turn remains active beyond its location marker', () => {
  const v = coordinatedViewport();
  v.scroll(750);
  expect(v.active).toHaveBeenLastCalledWith('turn:target');
  v.grow(200); v.flush();
  expect(v.top()).toBe(750);
  expect(v.active).toHaveBeenLastCalledWith('turn:target');
});

async function clippedReading(outcome: 'completed' | 'timed_out', later = true) {
  const server = new Server();
  await server.attached('A');
  const owner = (attempt: string, cursor: string): TurnProcessView & { attempt_id: string } => ({attempt_id_source:null,
    conversation_id: 'conversation-A', attempt_id: attempt, control_cursor: cursor,
    outcome, message_count: 2, tool_call_count: 1, final_message_locator:null,final_message_id_deferred:false,final_message_id_source:null,final_message_id: `${attempt}-body`,
  });
  const a = owner('A', '90'), b = owner('B', '120');
  const row = (cursor: string, id: string, turn_process: TurnProcessView): RuntimeClientTranscriptEntry => ({
    cursor, turn_process, item: { type: 'message', message: { role: 'assistant', id, content: [{ type: 'text', text: id }] } },
  });
  const entries = [row('100', 'A-prefix', a), row('101', 'A-body', a), ...(later ? [row('120', 'B-start', b), row('121', 'B-body', b)] : [])];
  const cut = { conversation_id: 'conversation-A', through: '130', journal: '130', transcript: '121', mutation_revision: '0' ,ledger_through:'0',surface_revision:'0',transcript_total:'0',pending_through:'0',pending_total:'0'};
  const turns = [a, b].map((turn, index) => ({ id:{conversation_id:turn.conversation_id,attempt_id:turn.attempt_id,attempt_id_source:turn.attempt_id_source}, ordinal: index + 1, cursor: turn.control_cursor, prompt: '', response: '' }));
  server.handlers.set('session/turns', () => ({ type: 'conversation_turns', page: { cut, offset: 0, total: "2", turns } }));
  let frame: FrameRequestCallback | undefined, height = 2200;
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => { frame = callback; return 1; });
  vi.stubGlobal('cancelAnimationFrame', () => { frame = undefined; });
  vi.stubGlobal('ResizeObserver', railAwareResizeObserver(callback => { resize = callback; }));
  const active = vi.fn();
  function Reading() {
    const [current, setCurrent] = useState<string | null>();
    return <ChatViewport onActiveTurn={key => { active(key); setCurrent(key); }}
      overlay={<TurnNavigator client={server.client} sessionId="A" active={current} onNavigate={() => {}}/>}>
      <AgentTranscript snapshot={{ ...snapshot(), transcript: { entries } }}/>
    </ChatViewport>;
  }
  const ui = await act(async () => render(<Reading/>));
  const viewport = ui.container.querySelector<HTMLElement>('.conversation-scroll')!;
  const positions: Record<string, number> = { 'message:A-prefix': 0, 'message:A-body': 100,
    'message:B-start': 1000, 'message:B-body': 1100, [turnAnchor(a)]: 0, [turnAnchor(b)]: 1000 };
  Object.defineProperties(viewport, { scrollHeight: { get: () => height }, clientHeight: { get: () => 200 } });
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    const key = this.dataset.chatAnchorKey ?? this.dataset.chatTurnOwner;
    const top = key ? positions[key] - viewport.scrollTop : 0;
    const size = key?.endsWith('-body') ? 900 : 20;
    return { top, bottom: top + size, left: 0, right: 500, width: 500, height: size, x: 0, y: top, toJSON() {} };
  });
  const flush = () => act(() => { const callback = frame; frame = undefined; callback?.(0); });
  const scroll = (top: number) => { viewport.scrollTop = top; readerScroll(viewport); flush(); };
  const expectActive = (turn: TurnProcessView) => {
    expect(active).toHaveBeenLastCalledWith(turnAnchor(turn));
    expect([...ui.container.querySelectorAll('[data-turn-id][aria-current="true"]')].map(mark => mark.getAttribute('data-turn-id'))).toEqual([turnAnchor(turn).slice(5)]);
  };
  const expectClipped = () => {
    for (const id of ['message:A-prefix', 'message:A-body']) {
      expect(ui.container.querySelector(`[data-chat-anchor-key="${id}"]`)?.getAttribute('data-chat-turn-owner')).toBe(turnAnchor(a));
    }
    expect([...ui.container.querySelectorAll('[data-chat-anchor-key]')].some(row => row.getAttribute('data-chat-anchor-key') === turnAnchor(a))).toBe(false);
  };
  return { server, a, b, ui, viewport, positions, turns, cut, entries, flush, scroll, expectActive, expectClipped,
    grow(amount: number) { positions['message:A-body'] += amount; positions['message:B-start'] += amount; positions['message:B-body'] += amount; positions[turnAnchor(b)] += amount; height += amount; resize(); flush(); } };
}

for (const outcome of ['completed', 'timed_out'] as const) {
  it(`clipped ${outcome} first Attempt owns reading before the exact B boundary through disclosure and reflow`, async () => {
    const v = await clippedReading(outcome);
    try {
      v.flush(); v.scroll(400); v.expectActive(v.a); v.expectClipped();
      if (outcome === 'completed') fireEvent.click(v.ui.getAllByRole('button', { name: 'Worked' })[0]);
      for (const growth of [80, 150]) {
        v.grow(growth); expect(v.viewport.scrollTop).toBe(v.positions['message:A-body'] + 300); v.expectActive(v.a); v.expectClipped();
      }
      // Native ownership switches exactly when B reaches the 40px reading line.
      v.scroll(v.positions['message:B-start'] - 41); v.expectActive(v.a);
      v.scroll(v.positions['message:B-start'] - 40); v.expectActive(v.b);
      v.scroll(v.positions['message:B-body'] + 500); v.expectActive(v.b);
    } finally { v.ui.unmount(); v.server.client.disconnect(); }
  });
  it(`final clipped ${outcome} Attempt owns the whole loaded tail without a fabricated locate anchor`, async () => {
    const v = await clippedReading(outcome, false);
    try {
      v.flush();
      for (const top of [1, 400, 800, 1600]) { v.scroll(top); v.expectActive(v.a); v.expectClipped(); }
      v.grow(100); expect(v.viewport.scrollTop).toBe(1600); v.expectActive(v.a); v.expectClipped();
    } finally { v.ui.unmount(); v.server.client.disconnect(); }
  });
}

it('an older page prepends above the reading position and clipped ownership comes from the merged projection', async () => {
  const v = await clippedReading('completed');
  vi.spyOn(v.server.client, 'loadInitialHistory').mockResolvedValue();
  v.ui.unmount();
  try {
    await act(async () => { v.server.snapshots.set('A', { ...snapshot(), transcript: { entries: v.entries.slice(2), next_cursor: '120' } }); await v.server.client.refresh('A'); });
    await v.server.client.readTurns('A');
    v.server.held.add('session/transcript');
    const ui = await act(async () => render(<ConversationLive client={v.server.client} sessionId="A" mode="chat" disabled={false} onHistorical={() => {}}/>));
    const viewport = ui.container.querySelector<HTMLElement>('.conversation-scroll')!;
    Object.defineProperties(viewport, { scrollHeight: { value: 2200 }, clientHeight: { value: 200 } });
    // Geometry belongs to the rendered window, just as native ownership does.
    vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(function(this: HTMLElement) {
      const key = this.dataset.chatAnchorKey ?? this.dataset.chatTurnOwner;
      const offset = v.server.client.getSnapshot().views.A.history?.page.entries?.[0].cursor === '120' ? 1000 : 0;
      const top = key ? v.positions[key] - offset - viewport.scrollTop : 0;
      return { top, bottom: top + 900, left: 0, right: 500, width: 500, height: 900, x: 0, y: top, toJSON() {} };
    });
    v.flush(); viewport.scrollTop = 400; readerScroll(viewport); v.flush();
    const current = () => [...ui.container.querySelectorAll('[data-turn-id][aria-current="true"]')].map(mark => mark.getAttribute('data-turn-id'));
    expect(current()).toEqual([turnAnchor(v.b).slice(5)]);
    const older = v.server.client.loadEarlier('A'), read = await v.server.waitFor('session/transcript', 1);
    expect(read.params).toMatchObject({ limit: 32 }); expect(read.params).toHaveProperty('at', { type: 'older', before: '120', cut: null });
    await act(async () => {
      v.server.socket.success(read, { type: 'transcript_window', window: { cut: { conversation_id: 'conversation-A', through: '1000', journal: '1000', transcript: '1000', mutation_revision: '0' ,ledger_through:'0',surface_revision:'0',transcript_total:'0',pending_through:'0',pending_total:'0'}, page: { entries: v.entries.slice(0, 2), next_cursor: null } } });
      await older;
    });
    v.flush();
    expect(v.server.client.getSnapshot().views.A.history?.page.entries?.map(row => row.cursor)).toEqual(['100', '101', '120', '121']);
    // The prepended page lands above the reader: B stays where it was read.
    expect(viewport.scrollTop).toBe(1400); expect(current()).toEqual([turnAnchor(v.b).slice(5)]);
    viewport.scrollTop = 400; readerScroll(viewport); v.flush();
    expect(current()).toEqual([turnAnchor(v.a).slice(5)]);
    expect([...ui.container.querySelectorAll('[data-chat-anchor-key]')].some(row => row.getAttribute('data-chat-anchor-key') === turnAnchor(v.a))).toBe(false);
    ui.unmount();
  } finally { v.server.client.disconnect(); }
});

it('unowned gaps retain the reading turn and semantic ownership cannot satisfy an exact locate', () => {
  const v = coordinatedViewport('turn:live');
  v.scroll(750); expect(v.active).toHaveBeenLastCalledWith('turn:target');
  v.positions.unowned = 700; v.replace(['turn:target', 'unowned']); v.flush();
  expect(v.active).toHaveBeenLastCalledWith('turn:target');
  v.replace(['unowned']); v.flush();
  expect(v.active).toHaveBeenLastCalledWith(null);
  const owner = v.owner();
  v.ui.rerender(<ChatViewport onActiveTurn={v.active}><div data-chat-anchor-key="b" data-chat-turn-owner="turn:clipped">clipped</div></ChatViewport>);
  v.flush(); expect(v.active).toHaveBeenLastCalledWith('turn:clipped');
  const top = v.top(), intent = owner.beginNavigation();
  expect(intent.commit('turn:clipped')).toBe(true); v.flush();
  expect(v.top()).toBe(top); // The owner exists, but no exact location is loaded.
});

it('reading line selects the first padded turn and the next visible turn before its top reaches the viewport edge', () => {
  const v = coordinatedViewport();
  v.positions['turn:first'] = 20;
  v.positions['turn:second'] = 520;
  v.replace(['turn:first', 'turn:second']); v.flush();
  v.scroll(0); expect(v.active).toHaveBeenLastCalledWith('turn:first');
  v.scroll(470); expect(v.active).toHaveBeenLastCalledWith('turn:first');
  v.scroll(490); expect(v.active).toHaveBeenLastCalledWith('turn:second');
  v.scroll(470); expect(v.active).toHaveBeenLastCalledWith('turn:first');
});

it('following a settled short final turn selects its native owner even while the preceding turn crosses the reading line', () => {
  const v = coordinatedViewport();
  v.positions['turn:first'] = 20;
  v.positions['turn:second'] = 900;
  v.replace(['turn:first', 'turn:second']); v.flush();
  expect(v.top()).toBe(800);
  expect(v.active).toHaveBeenLastCalledWith('turn:second');
  v.scroll(500); expect(v.active).toHaveBeenLastCalledWith('turn:first');
  fireEvent.click(v.ui.getByRole('button', { name: 'Return to latest' })); v.flush();
  expect(v.active).toHaveBeenLastCalledWith('turn:second');
});

it('reading remains continuous across prompts, nested anchors, padding and hidden turns in both directions', () => {
  const v = coordinatedViewport();
  Object.assign(v.positions, { first: 120, nested: 180, prompt: 400, hidden: 450, second: 620, tail: 700 });
  v.ui.rerender(<ChatViewport onActiveTurn={v.active}>
    <div data-chat-anchor-key="first" data-chat-turn-owner="turn:first">
      <div data-chat-anchor-key="nested">Nested response content</div>
    </div>
    <div data-chat-anchor-key="prompt">Next user prompt</div>
    <div hidden><div data-chat-anchor-key="hidden" data-chat-turn-owner="turn:hidden"/></div>
    <div data-chat-anchor-key="second" data-chat-turn-owner="turn:second"/>
    <div data-chat-anchor-key="tail">Unowned tail</div>
  </ChatViewport>);
  v.flush();
  expect(v.active).toHaveBeenLastCalledWith('turn:second');
  for (const top of [0, 100, 200, 380, 500, 579, 580, 650, 580, 579, 500, 380, 200, 0]) {
    v.scroll(top);
    expect(v.active).toHaveBeenLastCalledWith(top >= 580 ? 'turn:second' : 'turn:first');
  }
});

for (const distance of [0.25, 0.5, 1, 6, 24, 25, 26]) it(`settled upward movement ${distance}px from the tail uses the 25px tolerance`, () => {
  const v = coordinatedViewport();
  v.scroll(800-distance); v.flush();
  expect(v.top()).toBe(800-distance);
  expect(v.ui.queryByRole('button',{name:'Return to latest'})!==null).toBe(distance>25);
  v.grow(40);v.flush();
  expect(v.top()).toBe(distance>25?800-distance:840);
});
for (const distance of [0.25, 0.5, 1, 6, 24, 25, 26]) it(`pending upward movement ${distance}px protects reading before sampling`, () => {
  const v = coordinatedViewport();
  v.el.scrollTop=800-distance;fireEvent.scroll(v.el);
  v.grow(40);v.flush();
  expect(v.top()).toBe(800-distance);
  expect(v.ui.queryByRole('button',{name:'Return to latest'})).toBeNull();
  fireEvent(v.el,new Event('scrollend'));
  expect(v.ui.getByRole('button',{name:'Return to latest'})).toBeTruthy();
  v.grow(40);v.flush();
  expect(v.top()).toBe(800-distance);
});
for (const distance of [1, 6, 24, 25, 26]) it(`downward arrival ${distance}px from the tail uses the 25px tolerance`, () => {
  const v = coordinatedViewport();
  v.scroll(400); v.scroll(800-distance); v.flush();
  expect(v.top()).toBe(distance>25?800-distance:800);
  expect(v.ui.queryByRole('button',{name:'Return to latest'})!==null).toBe(distance>25);
  v.grow(40);v.flush();
  expect(v.top()).toBe(distance>25?800-distance:840);
});

it('samples away scrolling at 500ms or scrollend, protects pending reading from growth and immediately hides on exact bottom', () => {
  vi.useFakeTimers();
  try {
    const v=coordinatedViewport();
    v.el.scrollTop=400;fireEvent.scroll(v.el);
    expect(v.ui.queryByRole('button',{name:'Return to latest'})).toBeNull();
    v.grow(100);v.flush();expect(v.top()).toBe(400);
    act(()=>vi.advanceTimersByTime(499));
    expect(v.ui.queryByRole('button',{name:'Return to latest'})).toBeNull();
    act(()=>vi.advanceTimersByTime(1));
    expect(v.ui.getByRole('button',{name:'Return to latest'})).toBeTruthy();
    v.el.scrollTop=900;fireEvent.scroll(v.el);
    expect(v.ui.queryByRole('button',{name:'Return to latest'})).toBeNull();
    v.el.scrollTop=450;fireEvent.scroll(v.el);fireEvent(v.el,new Event('scrollend'));
    expect(v.ui.getByRole('button',{name:'Return to latest'})).toBeTruthy();
    fireEvent.click(v.ui.getByRole('button',{name:'Return to latest'}));v.flush();
    act(()=>vi.advanceTimersByTime(500));
    expect(v.ui.queryByRole('button',{name:'Return to latest'})).toBeNull();
    v.ui.unmount();expect(vi.getTimerCount()).toBe(0);
  } finally {vi.useRealTimers();}
});

it('retains a pending reader gesture when its sample expires in a hidden resident chat', () => {
  vi.useFakeTimers();
  try {
    const v = coordinatedViewport();
    v.el.scrollTop = 400; fireEvent.scroll(v.el);
    v.el.hidden = true;
    act(() => vi.advanceTimersByTime(500));
    v.grow(100); v.flush();
    v.el.hidden = false;
    v.grow(0); act(() => v.flush());
    expect(v.top()).toBe(400);
    expect(v.ui.getByRole('button', { name: 'Return to latest' })).toBeTruthy();
    v.grow(100); v.flush(); expect(v.top()).toBe(400);
    fireEvent.click(v.ui.getByRole('button', { name: 'Return to latest' })); v.flush();
    expect(v.top()).toBe(1000);
    v.ui.unmount(); expect(vi.getTimerCount()).toBe(0);
  } finally { vi.useRealTimers(); }
});

it('actual reader movement wins a queued layout frame even before scroll event delivery', () => {
  const v = coordinatedViewport();
  v.grow(40);
  v.el.scrollTop = 794; // Native scrolling has happened; its scroll event is still queued.
  v.flush();
  expect(v.top()).toBe(794);
  readerScroll(v.el); v.flush();
  expect(v.top()).toBe(794);
  v.grow(40); v.flush(); expect(v.top()).toBe(794);
});

it('explicit latest and navigation supersede undelivered earlier scroll samples', () => {
  const v = coordinatedViewport();
  v.el.scrollTop = 700;
  v.owner().returnToBottom(); v.flush(); expect(v.top()).toBe(800);
  v.el.scrollTop = 700;
  const navigation = v.owner().beginNavigation();
  expect(navigation.commit('turn:target')).toBe(true);
  v.flush(); expect(v.top()).toBe(500);
  expect(navigation.current()).toBe(true);
});

for (const when of ['before reply', 'before layout'] as const) it(`real viewport scroll retires a distant native Turn navigation ${when}`, async () => {
 const v=await clippedReading('completed');v.ui.unmount();
 vi.spyOn(v.server.client, 'loadInitialHistory').mockResolvedValue();
 try {
  await act(async()=>{v.server.snapshots.set('A',{...snapshot(),transcript:{entries:v.entries.slice(2),next_cursor:'120'}});await v.server.client.refresh('A');});
  v.server.held.add('session/transcript');
  const ui=await act(async()=>render(<ConversationLive client={v.server.client} sessionId="A" mode="chat" disabled={false} onHistorical={()=>{}}/>));
  const viewport=ui.container.querySelector<HTMLElement>('.conversation-scroll')!;
  Object.defineProperties(viewport,{scrollHeight:{value:2200},clientHeight:{value:200}});
  vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(function(this:HTMLElement){
   const key=this.dataset.chatAnchorKey??this.dataset.chatTurnOwner;
   const top=key?(v.positions[key]??0)-viewport.scrollTop:0;
   return {top,bottom:top+900,left:0,right:500,width:500,height:900,x:0,y:top,toJSON(){}};
  });
  v.flush();viewport.scrollTop=1300;readerScroll(viewport);v.flush();
  const before=v.server.client.getSnapshot().views.A.history;
  fireEvent.click(ui.getByRole('button',{name:'Jump to turn 1'}));
  const intent=v.server.client.getSnapshot().views.A.turnNavigation!.intent;
  const read=await v.server.waitFor('session/transcript',1);
  const respond=()=>v.server.socket.success(read,{type:'transcript_window',window:{cut:v.cut,target:{conversation_id:v.a.conversation_id,attempt_id:v.a.attempt_id,attempt_id_source:v.a.attempt_id_source},target_cursor:'90',page:{entries:[{...v.entries[0],cursor:'90'},...v.entries]}}});
  if(when==='before layout')await act(async()=>respond());
  const valid=v.server.client.getSnapshot().views.A.history;
  viewport.scrollTop=1400;readerScroll(viewport);
  expect(v.server.client.getSnapshot().views.A.turnNavigation!.intent).toBeGreaterThan(intent);
  const content=ui.container.querySelector('.chat-content')?.textContent??ui.container.textContent;
  const marks=()=>[...ui.container.querySelectorAll('[data-turn-id][aria-current="true"]')].map(mark=>mark.getAttribute('data-turn-id'));
  const active=marks();expect(active).toEqual([turnAnchor(v.b).slice(5)]);
  if(when==='before reply')await act(async()=>respond());
  v.flush();
  expect(v.server.client.getSnapshot().views.A.history).toBe(valid);
  if(when==='before reply')expect(valid).toBe(before);else expect(valid).not.toBe(before);
  expect(ui.container.querySelector('.chat-content')?.textContent??ui.container.textContent).toBe(content);
  expect(marks()).toEqual(active);expect(viewport.scrollTop).toBe(1400);
  ui.unmount();
 } finally {v.server.client.disconnect();}
});


it('uses the shared session scroller including its composer and keeps floating controls outside it', () => {
  let frame: FrameRequestCallback | undefined;
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => { frame = callback; return 1; });
  vi.stubGlobal('cancelAnimationFrame', () => { frame = undefined; });
  const observed: Element[] = [];
  vi.stubGlobal('ResizeObserver', class { constructor(callback: () => void) { resize = callback; } observe(element: Element) { observed.push(element); } disconnect() {} });
  const ui = render(<section><div data-conversation-scroll>
    <ChatViewport latestLabel="Latest"><div data-chat-anchor-key="a">Message</div></ChatViewport>
    <div data-composer-seat><textarea aria-label="Draft"/></div>
  </div></section>);
  const outer = ui.container.querySelector<HTMLElement>('[data-conversation-scroll]')!;
  const inner = ui.container.querySelector<HTMLElement>('.conversation-scroll')!;
  let total = 900;
  Object.defineProperties(outer, {scrollHeight:{get:()=>total},clientHeight:{get:()=>400}});
  const flush = () => act(() => { const callback = frame; frame = undefined; callback?.(0); });
  resize(); flush();
  expect(outer.scrollTop).toBe(500);
  expect(inner.scrollTop).toBe(0);
  expect(observed).toContain(ui.container.querySelector('[data-composer-seat]'));
  outer.scrollTop = 200; readerScroll(outer); flush();
  const latest = ui.getByRole('button',{name:'Latest'});
  expect(latest.parentElement).toBe(outer.parentElement);
  fireEvent.click(latest); flush();
  expect(outer.scrollTop).toBe(500);
  total += 100; resize(); flush();
  expect(outer.scrollTop).toBe(600);
  const draft = ui.getByRole('textbox', { name: 'Draft' });
  fireEvent(draft, new Event('beforeinput', { bubbles: true }));
  total += 100;
  outer.scrollTop = 300; // Browser caret reveal during a multiline replacement.
  fireEvent.input(draft); readerScroll(outer); flush();
  expect(outer.scrollTop).toBe(700);
  // Reader movement before the edit must still detach even if its scroll event
  // has not arrived yet; composer input must not pull it back to the tail.
  outer.scrollTop = 200;
  fireEvent(draft, new Event('beforeinput', { bubbles: true }));
  total += 100; fireEvent.input(draft); resize(); flush();
  expect(outer.scrollTop).toBe(200);
  outer.scrollTop = 200;
  ui.rerender(<section><div data-conversation-scroll>
    <ChatViewport key="next-session" latestLabel="Latest"><div data-chat-anchor-key="b">Next session</div></ChatViewport>
    <div data-composer-seat>Composer</div>
  </div></section>);
  flush(); expect(outer.scrollTop).toBe(800);
});

it('an explicit final-turn jump keeps its mark selected when the short tail clamps above its owner', () => {
  const v = coordinatedViewport();
  v.positions['turn:first'] = 20;
  v.positions['turn:last'] = 900;
  v.replace(['turn:first', 'turn:last']); v.flush();
  v.scroll(400);
  const intent = v.owner().beginNavigation();
  intent.commit('turn:last'); v.flush();
  expect(v.top()).toBe(800);
  expect(v.active).toHaveBeenLastCalledWith('turn:last');
  v.grow(0); v.flush();
  expect(v.active).toHaveBeenLastCalledWith('turn:last');
  v.scroll(740);
  expect(v.active).toHaveBeenLastCalledWith('turn:first');
});

it('locating a prompt selects its turn while the owned response is still below the reading line', () => {
  const v = coordinatedViewport(), owner = v.owner();
  Object.assign(v.positions, { 'turn:first': 20, 'turn:last': 500, response: 620 });
  v.ui.rerender(<ChatViewport onActiveTurn={v.active}>
    <div data-chat-anchor-key="turn:first" data-chat-turn-owner="turn:first"/>
    <div data-chat-anchor-key="turn:last">User prompt</div>
    <div data-chat-anchor-key="response" data-chat-turn-owner="turn:last">Response</div>
  </ChatViewport>);
  v.flush(); v.scroll(200);
  owner.beginNavigation().commit('turn:last'); v.flush();
  expect(v.top()).toBe(500);
  expect(v.active).toHaveBeenLastCalledWith('turn:last');
  v.scroll(499); expect(v.active).toHaveBeenLastCalledWith('turn:first');
});


it('Return to latest survives delayed history backfill after its first frame, until the reader navigates', () => {
  const v = coordinatedViewport();
  v.scroll(210);
  fireEvent.click(v.ui.getByRole('button', { name: 'Return to latest' }));
  v.flush();
  v.positions.older = 0;
  for (const key of ['a', 'b', 'turn:target']) v.positions[key] += 200;
  v.grow(200); v.replace(['older', 'a', 'b', 'turn:target']); v.flush();
  expect(v.top()).toBe(1000);
  v.grow(100); v.flush(); expect(v.top()).toBe(1100);
  expect(v.ui.queryByRole('button', { name: 'Return to latest' })).toBeNull();
  // An explicit history read owns the reading position even for short history.
  v.owner().beginNavigation();
  v.positions.oldest = -200;
  v.grow(200); v.replace(['oldest', 'older', 'a', 'b', 'turn:target']); v.flush();
  const reading = v.top();
  v.grow(100); v.flush(); expect(v.top()).toBe(reading);
  expect(v.ui.getByRole('button', { name: 'Return to latest' })).toBeTruthy();
});

it('initial history hydration follows the latest message and subsequent output without a reader prepend', () => {
 let frame: FrameRequestCallback | undefined, height = 100, top = 0;
 vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => { frame = cb; return 1; });
 vi.stubGlobal('cancelAnimationFrame', () => { frame = undefined; });
 vi.stubGlobal('ResizeObserver', class { constructor(cb: () => void) { resize = cb; } observe() {} disconnect() {} });
 const content = (ids: string[]) => ids.map(id => <div key={id} data-chat-anchor-key={id}>{id}</div>);
 const ui = render(<ChatViewport initialHistoryLoading>{content(['a','b'])}</ChatViewport>);
 const viewport = ui.container.querySelector('.conversation-scroll') as HTMLElement;
 Object.defineProperties(viewport, { scrollHeight: { get: () => height }, clientHeight: { get: () => 200 }, scrollTop: { get: () => top, set: value => { top = value; } } });
 const positions: Record<string, number> = { a: 0, b: 100, older: -200 };
 vi.spyOn(HTMLElement.prototype,'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
  const offset = ui.container.querySelector('[data-chat-anchor-key="older"]') ? 200 : 0;
  const y = this.dataset.chatAnchorKey ? positions[this.dataset.chatAnchorKey] + offset - top : 0;
  return { top:y, bottom:y+100, x:0, y, height:100, width:500, left:0, right:500, toJSON(){} };
 });
 const flush = () => { const callback = frame; frame = undefined; callback?.(0); };
 flush(); expect(top).toBe(0);
 height = 400; ui.rerender(<ChatViewport initialHistoryLoading={false}>{content(['older','a','b'])}</ChatViewport>);flush();
 expect(top).toBe(200);height = 800;resize();flush();expect(top).toBe(600);
 expect(ui.queryByRole('button',{name:'Return to latest'})).toBeNull();
});
