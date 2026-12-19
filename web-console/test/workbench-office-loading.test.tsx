import { act, cleanup, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { WorkspaceFile, fileTabView, type WorkbenchCall } from '../src/app/components/WorkbenchFiles';

const worker = vi.hoisted(() => ({ dispose: vi.fn(), start: vi.fn(), render: vi.fn() }));
vi.mock('../src/app/components/documents/PdfPreview', () => ({
  preparePdfWorker: () => { worker.start(); return { dispose: worker.dispose }; },
  default: ({ bytes, retry }: { bytes: Uint8Array; retry: () => void }) => { worker.render(bytes); return <button type="button" onClick={retry}>Office ready</button>; },
}));
function conversion() {
  type Result = Awaited<ReturnType<WorkbenchCall>>;
  let resolve!: (value: Result) => void, reject!: (error: Error) => void;
  const promise = new Promise<Result>((done, fail) => { resolve = done; reject = fail; });
  const call: WorkbenchCall = async request => request.kind === 'office' ? promise : {};
  return { call, resolve, reject };
}

afterEach(() => { cleanup(); vi.clearAllMocks(); });

it('starts the renderer only for a visible Office preview and waits for converted bytes', async () => {
  const result = conversion();
  const view = fileTabView();
  const preview = (visible: boolean) => <WorkspaceFile path="report.docx" call={result.call} view={view} visible={visible} onOpen={() => {}}/>;
  const panel = render(preview(false));
  expect(worker.start).not.toHaveBeenCalled();
  panel.rerender(preview(true));
  await waitFor(() => expect(worker.start).toHaveBeenCalledOnce());
  expect(worker.render).not.toHaveBeenCalled();
  const data = new Uint8Array([1, 2]);
  await act(async () => result.resolve({ preview: { data, version: 'v1', offset: 0, bytes: 2, eof: true } }));
  await panel.findByText('Office ready');
  expect(worker.render).toHaveBeenCalledWith(data);
  expect(worker.start).toHaveBeenCalledOnce();
});

it.each(['close', 'failure'])('releases the pending renderer on %s', async reason => {
  const result = conversion();
  const panel = render(<WorkspaceFile path="report.pptx" call={result.call} view={fileTabView()} onOpen={() => {}}/>);
  await waitFor(() => expect(worker.start).toHaveBeenCalledOnce());
  if (reason === 'close') panel.unmount();
  await act(async () => result.reject(new Error('converter_failure')));
  expect(worker.dispose).toHaveBeenCalledOnce();
  expect(worker.render).not.toHaveBeenCalled();
});

it('prepares a fresh worker when the renderer retries conversion', async () => {
  const retry = conversion();
  let conversions = 0;
  const call: WorkbenchCall = async request => {
    if (request.kind !== 'office') return {};
    if (++conversions > 1) return retry.call(request);
    return { preview: { data: new Uint8Array([1]), version: 'v1', offset: 0, bytes: 1, eof: true } };
  };
  const panel = render(<WorkspaceFile path="retry.docx" call={call} view={fileTabView()} onOpen={() => {}}/>);
  fireEvent.click(await panel.findByText('Office ready'));
  await waitFor(() => expect(worker.start).toHaveBeenCalledTimes(2));
  expect(conversions).toBe(2);
  expect(worker.dispose).toHaveBeenCalledOnce();
});
