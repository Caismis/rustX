import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import { ToolPresentation } from '../src/app/agent/ToolPresentation';
import type { CardTool } from '../src/bindings/tools';

afterEach(cleanup);

const tool: CardTool = {
  tool_id: 'mcp:sha256:lookup', name: 'lookup',
  state: { type: 'running', arguments: '{"incomplete":', progress: { completed: 0, total: 4 } },
};
const disclosure = { open: true, toggle() {} };

it('retains partial MCP arguments and numeric progress until a committed result arrives', () => {
  const call = (tool: CardTool) => <ToolPresentation panelId="lookup" tool={tool} sourceName="catalog" disclosure={disclosure}/>;
  const { rerender, container } = render(call(tool));
  expect(screen.getByText('{"incomplete":')).toBeTruthy();
  expect(screen.getByRole('status').textContent).toBe('0 / 4');
  rerender(call({ ...tool, committed_result: { duration_ms: '18', status: { type: 'denied', reason: 'No access' }, content: [] } }));
  expect(screen.queryByText('0 / 4')).toBeNull();
  expect(screen.getByText('No access')).toBeTruthy();
  expect(container.querySelector('[data-state="error"]')).toBeTruthy();
});

it('does not infer a server from a tool name or a hosted Python identifier', () => {
  const { container, rerender } = render(<ToolPresentation panelId="lookup" tool={tool} disclosure={disclosure}/>);
  expect(container.querySelector('[data-mcp-call]')).toBeNull();
  rerender(<ToolPresentation panelId="lookup" sourceName="python:catalog" tool={tool} disclosure={disclosure}/>);
  expect(container.querySelector('[data-mcp-call]')).toBeNull();
});

it('keeps a mixed committed result visible while the original arguments need recovery', () => {
  render(<ToolPresentation panelId="lookup" sourceName="catalog" disclosure={disclosure}
    placeholder={<button type="button">Retry arguments</button>}
    tool={{ ...tool, committed_result: { duration_ms: '23', status: { type: 'success' }, content: [
      { type: 'text', text: 'Found a match' }, { type: 'json', value: { matches: 1 } },
    ] } }}/>);
  expect(screen.getByRole('button', { name: 'Retry arguments' })).toBeTruthy();
  expect(screen.getByText('Found a match')).toBeTruthy();
  expect(screen.getByRole('tree', { name: 'Result' }).textContent).toContain('matches');
  expect(screen.queryByText('{"incomplete":')).toBeNull();
});
