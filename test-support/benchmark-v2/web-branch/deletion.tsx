// @vitest-environment jsdom
import { expect, it } from 'vitest';
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { McpPermissionDetail } from '../src/app/resources/shared/McpPermissionDetail';
import { cfg3Source } from './cfg3-data';
import { renderEditor } from './settings-harness';

it('deletion cannot submit a null MCP definition from Permissions', async () => {
  const source = cfg3Source();
  source.user_mcp.authored = { notes: {
    definition: { type: 'stdio', command: 'notes' }, retained_env: [], retained_headers: [],
  } };
  const { writes } = await renderEditor(
    <McpPermissionDetail source={source} scope="user" revision="cfg-1" name="notes" />,
    { source, context: source },
  );
  const form = within(screen.getByRole('form', { name: 'Permissions' }));
  const remove = form.queryByRole('button', { name: 'Remove Permissions' });
  if (remove) {
    fireEvent.click(remove);
    const dialog = await screen.findByRole('alertdialog');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Remove Permissions' }));
    await waitFor(() => expect(writes).toHaveBeenCalledWith(
      { kind: 'mcp', id: 'notes', authored: null }, source.user_mcp.revision,
    ));
  }
  expect(writes.mock.calls, 'permission form submitted server deletion').toEqual([]);
});
