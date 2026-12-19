// @vitest-environment node
import { beforeEach, expect, it, vi } from 'vitest';
import { deferred } from '../host/documents/deferred';
import { OfficeSettlementError } from '../host/documents/office-cgroup';
import { OfficeConverter } from '../host/documents/converter';

const run = vi.hoisted(() => vi.fn());
vi.mock('../host/documents/office-sandbox.ts', () => ({ runOfficeSandbox: run }));
beforeEach(() => { run.mockReset().mockResolvedValue(Buffer.from('%PDF-success')); });

const linux = it.skipIf(process.platform !== 'linux');
linux('starts no idle process and streams each snapshot into a new sandbox', async () => {
  const engine = new OfficeConverter(), signal = new AbortController().signal;
  expect(run).not.toHaveBeenCalled();
  for (const extension of ['docx', 'pptx'] as const) {
    const bytes = Buffer.from(extension);
    expect(await engine.render(bytes, extension, signal)).toEqual(Buffer.from('%PDF-success'));
    expect(run.mock.lastCall?.[3]).toBe(bytes);
    expect(run.mock.lastCall?.[1]).toContain(`.${extension}`);
  }
  expect(run).toHaveBeenCalledTimes(2);
  await engine.dispose();
  await expect(engine.render(Buffer.from('late'), 'docx', signal)).rejects.toThrow('converter_unavailable');
});
linux('discards invalid output and permits another job only after known retirement', async () => {
  const engine = new OfficeConverter(), signal = new AbortController().signal;
  const render = () => engine.render(Buffer.from('input'), 'docx', signal);
  run.mockResolvedValueOnce(Buffer.from('invalid'));
  await expect(render()).rejects.toThrow('converter_failure');
  await expect(render()).resolves.toEqual(Buffer.from('%PDF-success'));
  run.mockRejectedValueOnce(new OfficeSettlementError());
  await expect(render()).rejects.toThrow('converter_unavailable');
  await expect(render()).rejects.toThrow('converter_unavailable');
  expect(run).toHaveBeenCalledTimes(3);
});
linux('cancel and disposal wait for physical retirement and suppress a late PDF', async () => {
  const engine = new OfficeConverter(), cancel = new AbortController(), gate = deferred<Buffer>();
  run.mockReturnValueOnce(gate.promise);
  const work = engine.render(Buffer.from('input'), 'docx', cancel.signal);
  const rejected = expect(work).rejects.toThrow('obsolete');
  cancel.abort();
  expect(run.mock.lastCall?.[2].aborted).toBe(true);
  await expect(engine.render(Buffer.from('next'), 'pptx', new AbortController().signal)).rejects.toThrow('capacity');
  const finished = vi.fn(), closing = engine.dispose().then(finished);
  await Promise.resolve(); expect(finished).not.toHaveBeenCalled();
  gate.resolve(Buffer.from('%PDF-late'));
  await rejected; await closing; expect(finished).toHaveBeenCalledOnce();
});
