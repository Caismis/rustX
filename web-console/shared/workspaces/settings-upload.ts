import { sha256 } from '@noble/hashes/sha2.js';
import { bytesToHex } from '@noble/hashes/utils.js';
import { WorkspaceHostError, type WorkspaceConfigurationCommit, type WorkspaceConfigurationOperation } from './host.ts';

export const SETTINGS_CHUNK_BYTES = 64 * 1024;
export const SETTINGS_CHUNK_BASE64 = 4 * Math.ceil(SETTINGS_CHUNK_BYTES / 3);
// The chunk route carries only a canonical UUID, an exact offset and padded base64.
export const SETTINGS_CHUNK_BODY = SETTINGS_CHUNK_BASE64 + JSON.stringify({
  upload_id: '0'.repeat(36), offset: Number.MAX_SAFE_INTEGER, data: '',
}).length;

type Target = { id: string; endpoint: string };
type Upload = { upload_id: string };
export interface SettingsUpload {
  begin(request: Target & { expected_directory?: string; expected_revision: string; byte_length: number; sha256: string }): Promise<Upload & { directory: string }>;
  write(request: Upload & { offset: number; data: string }): Promise<void>;
  commit(request: Target & Upload & { expected_directory: string }): Promise<WorkspaceConfigurationCommit>;
  abort(request: Upload): Promise<void>;
}

/** The mutation stays on one native picker connection. Only a lost commit
 * acknowledgement can leave the source outcome uncertain. Never replay it. */
export async function writeWorkspaceSettings(transport: SettingsUpload, id: string, endpoint: string,
  { expected_directory, expected_revision, mutation }: Extract<WorkspaceConfigurationOperation, { kind: 'write' }>) {
  if (mutation.kind === 'resource_transfer') throw new WorkspaceHostError('Transfer requires Workspace authority');
  const bytes = new TextEncoder().encode(JSON.stringify(mutation));
  const { upload_id, directory } = await transport.begin({ id, endpoint, expected_directory, expected_revision,
    byte_length: bytes.length, sha256: bytesToHex(sha256(bytes)) });
  try {
    for (let offset = 0; offset < bytes.length; offset += SETTINGS_CHUNK_BYTES) {
      let binary = '';
      for (const byte of bytes.subarray(offset, offset + SETTINGS_CHUNK_BYTES)) binary += String.fromCharCode(byte);
      await transport.write({ upload_id, offset, data: btoa(binary) });
    }
    try {
      return await transport.commit({ id, endpoint, expected_directory: directory, upload_id });
    } catch (cause) {
      if (cause instanceof WorkspaceHostError) throw cause;
      throw new WorkspaceHostError('Workspace settings acknowledgement lost', undefined, true);
    }
  } catch (cause) {
    // Commit consumes its upload even on rejection. Abort also covers failures
    // before dispatch. Disconnect and native idle expiry own lost aborts.
    try { await transport.abort({ upload_id }); } catch { /* Preserve the original failure. */ }
    throw cause;
  }
}
