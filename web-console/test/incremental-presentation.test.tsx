import {traceRefreshed} from './fixture';
import { snapshot } from './fixture';
import { incrementalAgent } from './incremental-agent-fixture';
import { Profiler } from 'react';
import { act, cleanup, render, fireEvent } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import { Server } from './fixture';
import { ConversationLive } from '../src/app/agent/ConversationLive';
import type { RuntimeClientSnapshot } from '../../protocol/app-server/v108';
const servers: Server[] = [];
afterEach(() => { cleanup(); for (const s of servers) s.client.disconnect(); servers.length = 0; });
function streaming(text = ''): RuntimeClientSnapshot {
  return {...snapshot(),attempt:{attempt_id:'a',turn:0,phase:{type:'running'},in_flight:{
    message_id:'m',request_id:'request',blocks:[
      {type:'reasoning',block_index:0,text:'reasoning stays expanded'},
      {type:'text',block_index:1,text},
    ],
  }}};
}
it('native message id keeps both row and Assistant element through canonical correction', async () => {
  const s = new Server(); servers.push(s); await s.attached('A');
  const ui = render(<ConversationLive client={s.client} sessionId="A" mode="chat" disabled={false} onHistorical={() => {}}/>);
  await act(async () => s.durableUpdate('A',streaming()));
  const reasoning = ui.container.querySelector('[data-variant="think"]')!;
  fireEvent.click(reasoning.querySelector('[role="button"]')!);
  expect(reasoning.getAttribute('data-expanded')).toBe('true');
  const row = ui.container.querySelector('[data-chat-anchor-key="message:m"]');
  const assistant = ui.container.querySelector('[aria-label="Streaming response"]');
  expect(row).toBeTruthy(); expect(assistant).toBeTruthy();
  for (const agent of [incrementalAgent(), incrementalAgent('activation-2')]) {
    await act(async () => s.durableUpdate('A',{...streaming(),agents:[agent]}));
  }
  expect(ui.container.querySelector('[data-chat-anchor-key="message:m"]')).toBe(row);
  expect(ui.container.querySelector('[aria-label="Streaming response"]')).toBe(assistant);
  expect(reasoning.getAttribute('data-expanded')).toBe('true');
  for (let i=0;i<20;i++) await act(async () => s.durableUpdate('A',streaming('old'.repeat(i+1))));
  const message = { id: 'm', role: 'assistant' as const, content:[
    { type: 'reasoning' as const, text: 'reasoning stays expanded' }, {type:'text' as const,text:'native final correction'},
  ]};
  await act(async () => s.durableUpdate('A',{...snapshot(),messages:[message],transcript:{entries:[{cursor:'1',item:{type:'message',message}}]}}));
  expect(ui.container.querySelectorAll('[data-chat-anchor-key="message:m"]')).toHaveLength(1);
  expect(ui.container.querySelector('[data-chat-anchor-key="message:m"]')).toBe(row);
  expect(ui.container.querySelector('[aria-label="Assistant response"]')).toBe(assistant);
  expect(ui.container.querySelector('[data-variant="think"]')).toBe(reasoning);
  expect(reasoning.getAttribute('data-expanded')).toBe('true');
  expect(row?.textContent).toContain('native final correction'); expect(row?.textContent).not.toContain('oldold');
  expect(s.client.getSnapshot().views.A.snapshot?.attempt?.in_flight).toBeUndefined();
});
it('Trace, summary and Goal updates preserve transcript references and React commits; controls remain observable', async () => {
  const s = new Server(); servers.push(s); await s.attached('A');
  s.handlers.set('session/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { records: [] } }));
  let commits = 0;
  await act(async () => { render(<Profiler id="chat" onRender={() => commits++}><ConversationLive client={s.client} sessionId="A" mode="chat" disabled={false} onHistorical={() => {}}/></Profiler>); });
  const before = s.client.getSnapshot().views.A.snapshot!, count = commits;
  await act(async () => { s.advanceJournal('1'); await s.client.readSessionSummary('A'); });
  const after = s.client.getSnapshot().views.A.snapshot!;
  expect(after.messages).toBe(before.messages); expect(after.transcript).toBe(before.transcript);
  expect(commits).toBe(count);
  await act(async () => s.durableUpdate('A',{...snapshot(),shutting_down:true}));
  expect(commits).toBe(count + 1);
});
