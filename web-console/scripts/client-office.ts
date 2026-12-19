import { OfficeDocuments } from '../host/documents/operation.ts';
import { FILE_PREVIEW_LIMITS } from '../shared/file-preview.ts';

const extension = process.argv[2];
if (extension !== 'docx' && extension !== 'pptx') throw new Error('Invalid Office format');

const demand = new AbortController();
process.once('SIGTERM', () => demand.abort());
const documents = new OfficeDocuments();
try {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of process.stdin) {
    size += chunk.length;
    if (size > FILE_PREVIEW_LIMITS.officeBytes) throw new Error('too_large');
    chunks.push(chunk);
  }
  // The Client verifies the descriptor and reopens the path before serving each range.
  const data = Buffer.concat(chunks);
  const result = await documents.deriveWorkspaceOffice(extension, async () => ({ data, version: 'stdin' }), demand.signal);
  process.stdout.write(result.preview.data);
} catch (error) {
  const code = error instanceof Error ? error.message : '';
  process.exitCode = code === 'too_large' ? 2 : code === 'converter_unavailable' ? 3 : 1;
} finally {
  await documents.dispose();
}
