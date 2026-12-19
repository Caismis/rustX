// Emit JavaScript for the Client so Node never needs its TypeScript loader
// during a preview, including when the install path contains node_modules.
import { copyFileSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
import { dirname, join } from 'node:path';

const [source, target] = process.argv.slice(2);
const documents = 'host/documents';
const files = ['scripts/client-office.ts', 'shared/documents.ts', 'shared/file-preview.ts',
  'shared/session-file-identity.ts', ...readdirSync(join(source, documents)).map(name => join(documents, name))];
for (const file of files) {
  const input = join(source, file);
  const output = join(target, file.replace(/\.ts$/, '.mjs'));
  mkdirSync(dirname(output), { recursive: true });
  if (file.endsWith('.mjs')) {
    copyFileSync(input, output);
    continue;
  }
  // Includes the worker URL and the dynamic macOS sandbox import.
  const code = stripTypeScriptTypes(readFileSync(input, 'utf8'));
  writeFileSync(output, code.replace(/(['"]\.\.?\/[^'"\n]+)\.ts(['"])/g, '$1.mjs$2'));
}
