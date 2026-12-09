// @vitest-environment node
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { afterEach, expect, it, vi } from 'vitest';
import { FixtureWorkspaceHost as LocalWorkspaceHost } from './fixture-workspace-host.ts';
import { OfficeSettlementError } from '../host/documents/office-cgroup';
import { WorkspaceHostError } from '../src/workspaces/host';

const boundary = vi.hoisted(() => ({ read: vi.fn(), convert: vi.fn() }));
vi.mock('../host/file-read', async original => ({ ...await original<typeof import('../host/file-read')>(), readNativeDelivery: boundary.read }));
vi.mock('../host/documents/converter', () => ({ OfficeConverter: class { warm = async () => {}; render = boundary.convert; dispose = async () => {}; } }));
const directories: string[] = [];
afterEach(() => { vi.resetAllMocks(); directories.splice(0).forEach(path => rmSync(path, { recursive: true, force: true })); });

it.each(['converter', 'native reread'] as const)('real document orchestration preserves %s settlement ownership at the Host boundary', async owner => {
  const directory = mkdtempSync(join(tmpdir(), 'document-owner-')); directories.push(directory);
  const host = new LocalWorkspaceHost({ endpoint: 'ws://127.0.0.1:1234/', productHostToken: 'host-private',
    metadataFile: join(directory, 'registry.json'), picker: false, registrations: [{ id: 'a', cwd: directory, displayName: 'A' }] });
  const scope = await host.listWorkspaces();
  const bytes = readFileSync(new URL('./fixtures/documents/sample.docx', import.meta.url));
  const file = { scope: { conversation_id: 'conv_00000000-0000-7000-8000-000000000002', device: '1', inode: '2' }, path: 'sample.docx', name: 'sample.docx' };
  const read = { target: { session_id: 'ses_00000000-0000-7000-8000-000000000001', conversation_id: 'conv_00000000-0000-7000-8000-000000000001', runtime_incarnation: '1', attachment_id: 'a' }, locator: {type:'by_message_id' as const,message_id:'m'}, delivery_index: 0 };
  const request = { target: read.target, source: { kind: 'session_file' as const, locator: {type:'by_message_id' as const,message_id:'m'}, delivery_index: 0 }, extension: 'docx' as const };
  boundary.read.mockResolvedValue({ file, data: Uint8Array.from(bytes) });
  boundary.convert.mockRejectedValue(new OfficeSettlementError());
  if (owner === 'native reread') boundary.read.mockResolvedValueOnce({ file, data: Uint8Array.from(bytes) })
    .mockRejectedValueOnce(new WorkspaceHostError('native read retirement unknown', 'file_settlement_unknown'));
  try {
    await expect(host.previewDocument(scope, request)).rejects.toMatchObject({ kind: owner === 'converter' ? 'converter_settlement_unknown' : 'file_settlement_unknown' });
    // Initial native read and reauthorization precede converter admission.
    expect(boundary.read).toHaveBeenCalledTimes(2);
    expect(boundary.convert).toHaveBeenCalledTimes(owner === 'converter' ? 1 : 0);
    await expect(host.previewDocument(scope, request)).rejects.toThrow('capacity');
    expect(boundary.read).toHaveBeenCalledTimes(2);
    if (owner === 'converter') {
      expect(await host.readDelivery(scope, read)).toEqual({ file, data: Uint8Array.from(bytes) });
      expect(boundary.read).toHaveBeenCalledTimes(3);
    }
  } finally { host.close(); }
});
