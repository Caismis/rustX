import { execFileSync } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const dir = await mkdtemp(join(tmpdir(), 'rustx-protocol-check-'));
const source = (name) => JSON.stringify(fileURLToPath(new URL(name, import.meta.url)));
try {
  const fixtures = join(dir, 'fixtures.ts');
  const uploads = join(dir, 'host-upload-fixtures.ts');
  const messages = await readFile(new URL('fixtures.json', import.meta.url), 'utf8');
  await writeFile(fixtures, `import type { ProtocolMessage } from ${source('v103.ts')};
import type { Fixture } from ${source('test-support/fixtures.ts')};
export default ${messages.trim()} satisfies Fixture[] satisfies ProtocolMessage[];
`);
  const requests = await readFile(new URL('host-upload-fixtures.json', import.meta.url), 'utf8');
  await writeFile(uploads, `import type { HostUploadEnvelope } from ${source('v103.ts')};
export default ${requests.trim()} satisfies HostUploadEnvelope[];
`);
  execFileSync(process.execPath, [fileURLToPath(import.meta.resolve('typescript/bin/tsc')),
    '--noEmit', '--allowImportingTsExtensions', '--strict', '--skipLibCheck',
    '--module', 'nodenext', '--target', 'es2022', fixtures, uploads, ...process.argv.slice(2),
  ], { stdio: 'inherit' });
} finally {
  await rm(dir, { recursive: true, force: true });
}
