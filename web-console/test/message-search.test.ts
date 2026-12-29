import { afterEach, expect, it, vi } from 'vitest';
import { MessageSearch } from '../src/workspaces/message-search';
import { RpcFailure } from '../src/client/errors';
import type { AppServerClient } from '../src/client/app-server';
import type { ClientView } from '../src/client/contracts';

afterEach(() => { vi.useRealTimers(); });

function setup() {
  vi.useFakeTimers();
  const state = { generation: 1 } as ClientView;
  const searchMessages = vi.fn<AppServerClient['searchMessages']>();
  const search = new MessageSearch({ getSnapshot: () => state, searchMessages });
  return { state, searchMessages, search };
}
const page = { type: 'session_search_messages' as const, hits: [], indexing: false, next_cursor: 'first' };

it('debounces, trims and ignores late pages after tool changes, clearing and generation replacement', async () => {
  const { state, search, searchMessages } = setup();
  let finish!: (value: typeof page) => void;
  searchMessages.mockResolvedValueOnce(page).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValue({ ...page, next_cursor: 'fresh' });
  search.search('x', false);
  search.search(' 中文 ', false);
  await vi.advanceTimersByTimeAsync(149);
  expect(searchMessages).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(1);
  expect(searchMessages.mock.calls[0][0]).toMatchObject({ query: '中文', include_tools: false });
  search.search('中文', false, true);
  expect(searchMessages.mock.calls[1][0].cursor).toBe('first');
  search.search('中文', true);
  await vi.advanceTimersByTimeAsync(150);
  finish(page);
  await vi.advanceTimersByTimeAsync(0);
  expect(search.snapshot().next_cursor).toBe('fresh');
  search.search('clear', true);
  search.search('  ', true);
  expect(search.snapshot()).toMatchObject({ hits: [], status: 'ready', next_cursor: null });
  search.search('old endpoint', true);
  state.generation++;
  await vi.advanceTimersByTimeAsync(150);
  expect(searchMessages).toHaveBeenCalledTimes(3);
});

it('restarts stale pagination from scratch, keeping ordinary errors recoverable', async () => {
  const { search, searchMessages } = setup();
  searchMessages.mockResolvedValueOnce(page)
    .mockRejectedValueOnce(new RpcFailure({ code: -32602, message: 'stale search cursor' }))
    .mockRejectedValueOnce(new Error('offline'));
  search.search('test', false);
  await vi.advanceTimersByTimeAsync(150);
  search.search('test', false, true);
  await vi.advanceTimersByTimeAsync(150);
  expect(searchMessages.mock.calls[2][0].cursor).toBeNull();
  expect(search.snapshot()).toMatchObject({ status: 'failed', next_cursor: null });
});
