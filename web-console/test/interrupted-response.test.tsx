import { cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import { foldRuntimeEvent } from '../../protocol/app-server/projection';
import { AgentTranscript } from '../src/app/agent/AgentTranscript';
import { snapshot } from './fixture';

afterEach(cleanup);

it('a native discard retires only the matching live response and leaves the attempt running', () => {
  const state = snapshot();
  state.attempt = {
    attempt_id: 'attempt', turn: 1, phase: { type: 'running' },
    in_flight: { message_id: 'partial', request_id: 'request', blocks: [
      { type: 'text', block_index: 0, text: '## Unfinished answer' },
    ] },
  };
  const ui = render(<AgentTranscript snapshot={state}/>);
  expect(ui.getByRole('heading', { name: 'Unfinished answer' })).toBeTruthy();
  const event = { type: 'assistant_message_discarded' as const, attempt_id: 'attempt', message_id: 'partial', request_id: 'request' };
  expect(foldRuntimeEvent(state, { ...event, request_id: 'another' }).attempt).toBe(state.attempt);
  const settled = foldRuntimeEvent(state, event);
  expect(settled.attempt?.phase.type).toBe('running');
  expect(settled.transcript).toBe(state.transcript);
  ui.rerender(<AgentTranscript snapshot={settled}/>);
  expect(ui.queryByRole('heading', { name: 'Unfinished answer' })).toBeNull();
});

it('shows the committed interrupted response and its reasoning after reconnect', () => {
  const state = snapshot();
  state.transcript = { entries: [{ cursor: '2', item: { type: 'message', message: {
    role: 'assistant', id: 'partial', aborted: true, content: [
      { type: 'reasoning', text: 'Reasoning before the interruption' },
      { type: 'text', text: '## Unfinished answer\n\nPreserved response.' },
    ],
  } } }], model_recovery: { drafts: [{ cursor: '2', step: { conversation_id: state.conversation_id, attempt_id: 'attempt', step_id: '1' }, request_id: 'request', provenance: 'interrupted' }], chains: [] } };
  const ui = render(<AgentTranscript snapshot={JSON.parse(JSON.stringify(state))}/>);
  const heading = ui.getByRole('heading', { name: 'Unfinished answer' });
  const marker = ui.getByText('Stopped');
  expect(marker.hasAttribute('data-assistant-stopped')).toBe(true);
  expect(heading.compareDocumentPosition(marker) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  const process = ui.queryByRole('button', { name: /^Analyzing request/ });
  if (process) fireEvent.click(process);
  fireEvent.click(ui.getByRole('button', { name: /^Reasoning/ }));
  expect(ui.getByText('Reasoning before the interruption').closest('[hidden]')).toBeNull();
});
