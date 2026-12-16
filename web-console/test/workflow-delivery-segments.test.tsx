import { cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { workflowRun } from './workflow-data';
import { WorkflowRunCanvasContext } from '../src/app/workflows/run-canvas/context';
import { WorkflowRunPanel } from '../src/app/agent/WorkflowRunPanel';

afterEach(cleanup);

const delivery = (sequence: number, afterNodes: number) => ({
  sequence, afterNodes, content: <article>Delivery {sequence}</article>,
});
const rows = (root: Element) => [...root.querySelectorAll('[data-workflow-node]')].map(row => row.getAttribute('data-workflow-node'));

it('interleaves adjacent deliveries outside independent disclosures without empty segments', () => {
  const run = workflowRun();
  run.instances.splice(2, 0, run.instances[0]);
  const ui = render(<WorkflowRunPanel run={run} deliveries={[delivery(1, 0), delivery(2, 2), delivery(3, 2), delivery(4, 4)]}/>);
  expect([...ui.container.children].map(item => item.matches('article') ? item.textContent : rows(item))).toEqual([
    'Delivery 1', ['read', 'triage'], 'Delivery 2', 'Delivery 3', ['analyze', 'gate'], 'Delivery 4',
  ]);
  const [first, second] = ui.getAllByRole('button');
  fireEvent.click(first);
  expect(second.getAttribute('aria-expanded')).toBe('true');
  expect(rows(ui.container)).toEqual(['analyze', 'gate']);
  fireEvent.click(second);
  expect(ui.getAllByRole('article')).toHaveLength(4);
  expect(rows(ui.container)).toEqual([]);
});

it('keeps later nodes after the card when finished nodes leave the live window', () => {
  const run = workflowRun();
  run.instances.splice(1, 1);
  run.omitted_instances = 1;
  const ui = render(<WorkflowRunPanel run={run} deliveries={[delivery(1, 2)]}/>);
  expect(ui.getAllByRole('region').map(rows)).toEqual([['triage'], ['analyze', 'gate']]);
});

it('updates an earlier parallel branch in place when a continuation starts and preserves its failure', () => {
  const run = workflowRun();
  run.state = { type: 'running' };
  const [block, read, parallel, next] = run.instances;
  parallel.state = run.state;
  run.instances = [block, read, parallel];
  const panel = () => <WorkflowRunPanel run={run} deliveries={[delivery(1, 2)]}/>;
  const ui = render(panel());
  const original = ui.getByText('triage').closest('[data-workflow-node]');
  expect(ui.getAllByRole('region')).toHaveLength(1);
  run.instances.push(next);
  ui.rerender(panel());
  expect(ui.getAllByRole('region').map(rows)).toEqual([['read', 'triage'], ['analyze']]);
  expect(ui.getByText('triage').closest('[data-workflow-node]')).toBe(original);
  parallel.state = { type: 'settled', outcome: 'failed' };
  run.state = { type: 'settled', outcome: 'completed' };
  ui.rerender(panel());
  expect(original?.textContent).toContain('failed');
  expect(ui.getAllByRole('button').map(button => button.getAttribute('aria-expanded'))).toEqual(['true', 'false']);
  expect(ui.getByRole('article').textContent).toBe('Delivery 1');
});

it('opens the same live run from every segment and selects the exact loop visit', () => {
  const run = workflowRun(), openRunCanvas = vi.fn();
  const [block, read] = run.instances;
  run.instances = [block, read, { ...read, visit: 2, admission: 2 }];
  const ui = render(<WorkflowRunCanvasContext.Provider value={{ openRunCanvas }}>
    <WorkflowRunPanel run={run} deliveries={[delivery(1, 1)]}/>
  </WorkflowRunCanvasContext.Provider>);
  const target = { runId: run.id, workflowId: run.workflow_id, conversationId: run.id.conversation_id, sourceMode: 'live' };
  expect(ui.getByText('read · 2')).toBeTruthy();
  const headers = ui.getAllByRole('button', { name: 'View run graph' });
  expect(headers).toHaveLength(2);
  for (const header of headers) {
    fireEvent.click(header);
    expect(openRunCanvas).toHaveBeenLastCalledWith({ ...target, selectedVisit: undefined }, header);
  }
  const visits = ui.container.querySelectorAll('[data-workflow-node="read"]');
  expect(visits).toHaveLength(2);
  visits.forEach((trigger, index) => {
    fireEvent.click(trigger);
    expect(openRunCanvas).toHaveBeenLastCalledWith({ ...target, selectedVisit: { block: read.block, node: 'read', visit: index + 1 } }, trigger);
  });
});
