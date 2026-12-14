import { readFileSync, existsSync, readdirSync } from 'node:fs';
import { resolve, relative } from 'node:path';
import { createHash } from 'node:crypto';
import ts from 'typescript';
import { execFileSync } from 'node:child_process';
import { checkLayerBoundaries, formatBoundaryViolations } from './boundaries.ts';
const web = resolve(import.meta.dirname, '..');
const repository = resolve(web, '..');
const inventory = JSON.parse(readFileSync(resolve(web, 'source-inventory.json'), 'utf8'));
function assert(value: unknown, message: string): asserts value { if (!value) throw new Error(message); }
assert(inventory.commit === 'ddefc45fbc7f8e46dd73185e68295696d1297887', 'Unreviewed Harness revision');
assert(inventory.repository === 'https://github.com/deepseek-ai/deepseek-harness', 'Wrong upstream');
// Optional maintainer audit against the external checkout. Ordinary build/CI
// remains offline and never downloads or executes upstream source.
const referenceIndex = process.argv.indexOf('--reference');
const reference = referenceIndex < 0 ? undefined : process.argv[referenceIndex + 1];
if (referenceIndex >= 0) {
  assert(reference && !reference.startsWith('--'), '--reference requires a checkout path');
  assert(execFileSync('git', ['-C', reference, 'rev-parse', 'HEAD'], { encoding: 'utf8' }).trim() === inventory.commit, 'Reference HEAD differs from pinned Harness');
  assert(execFileSync('git', ['-C', reference, 'status', '--porcelain'], { encoding: 'utf8' }).trim() === '', 'Reference checkout is dirty');
}
function verifyReference(source: { upstream: string; upstream_sha256: string; commit?: string }) {
  if (!reference) return;
  assert(!source.upstream.includes('..') && !source.upstream.startsWith('/'), 'Invalid upstream path');
  assert(createHash('sha256').update(execFileSync('git', ['-C', reference, 'show', `${source.commit ?? inventory.commit}:${source.upstream}`])).digest('hex') === source.upstream_sha256, `Upstream hash mismatch: ${source.upstream}`);
}
const destinations = new Set<string>();
for (const entry of inventory.files) {
  assert(!destinations.has(entry.destination), `Duplicate destination ${entry.destination}`);
  destinations.add(entry.destination);
  assert(entry.destination.startsWith('web-console/') && !entry.destination.includes('..'), 'Invalid destination');
  assert(entry.upstream && entry.treatment && /^[a-f0-9]{64}$/.test(entry.upstream_sha256), 'Incomplete provenance');
  verifyReference(entry);
  assert(entry.license.includes('DeepSeek') && Array.isArray(entry.retained_dependencies) && Array.isArray(entry.excluded_dependencies), 'Missing closure/license');
  for (const source of entry.additional_sources ?? []) {
    assert(source.upstream && source.treatment && /^[a-f0-9]{64}$/.test(source.upstream_sha256), 'Incomplete additional source provenance');
    verifyReference({ ...source, commit: source.commit ?? entry.commit });
  }
  const file = resolve(repository, entry.destination);
  assert(/^[a-f0-9]{40}$/.test(entry.commit), 'Missing immutable per-file baseline');
  assert(createHash('sha256').update(readFileSync(file)).digest('hex') === entry.local_sha256, `Local source drift ${file}`);
  assert(existsSync(file), `Missing destination ${entry.destination}`);
  if (/\.(tsx?|css)$/.test(file)) assert(readFileSync(file, 'utf8').includes('Copyright (c) 2026 DeepSeek'), `Missing header ${file}`);
  if (/\.tsx?$/.test(file)) {
    const imports = new Set<string>();
    function collect(node: ts.Node) {
      if ((ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) && node.moduleSpecifier && ts.isStringLiteral(node.moduleSpecifier)) imports.add(node.moduleSpecifier.text);
      if (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword && ts.isStringLiteral(node.arguments[0])) imports.add(node.arguments[0].text);
      ts.forEachChild(node, collect);
    }
    collect(ts.createSourceFile(file, readFileSync(file, 'utf8'), ts.ScriptTarget.Latest, true));
    assert(JSON.stringify([...imports].sort()) === JSON.stringify(entry.retained_dependencies), `Dependency inventory drift ${file}`);
  }

}
function walk(directory: string): string[] { return readdirSync(directory, { withFileTypes: true }).flatMap(item => item.isDirectory() ? walk(resolve(directory, item.name)) : [resolve(directory, item.name)]); }
for (const file of [...walk(resolve(web, 'src')), ...walk(resolve(web, 'test'))]) {
  const content = readFileSync(file, 'utf8');
  if (content.includes('Copyright (c) 2026 DeepSeek')) assert(destinations.has(relative(repository, file)), `Uninventoried derived source ${file}`);
}
const { checkedFiles, violations } = checkLayerBoundaries({ webDir: web, repoDir: repository });
assert(violations.length === 0, `Layer boundary violations:\n${formatBoundaryViolations(violations)}`);
for (const entry of inventory.inspected_only) verifyReference(entry);
const notice = inventory.files.find((entry: { upstream: string }) => entry.upstream === 'LICENSE');
assert(createHash('sha256').update(readFileSync(resolve(repository, notice.destination))).digest('hex') === notice.upstream_sha256, 'Harness license changed');
// Bundled fonts ship byte-identical to the pinned upstream files (PROVENANCE.md);
// the MiSans agreement permits no conversion or subsetting.
const sha256 = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');
const fonts = [
  { source: 'src/presentation/theme/fonts/MiSansVF.ttf', sha256: '0ddef90648998900175cfdca9a6f087a2544c182f130b0ad4f7e94a03a115e79', notice: 'licenses/misans-4.009.txt' },
  { source: 'src/presentation/theme/fonts/JetBrainsMono[wght].ttf', sha256: '662a196d58f1183bf2d77428b6d5283fe3f45161ab021bea4036bc98e5cac016', notice: 'licenses/jetbrains-mono-2.304.txt' },
];
const shippedNotices = readFileSync(resolve(web, 'public/THIRD-PARTY-NOTICES.txt'), 'utf8');
for (const font of fonts) {
  assert(sha256(readFileSync(resolve(web, font.source))) === font.sha256, `Bundled font changed: ${font.source}`);
  assert(shippedNotices.includes(readFileSync(resolve(web, font.notice), 'utf8')), `Missing font notice ${font.notice}`);
}
if (process.argv.includes('--artifact')) {
  for (const name of ['LICENSE-DeepSeek-Harness.txt', 'THIRD-PARTY-NOTICES.txt']) assert(readFileSync(resolve(web, 'dist', name)).equals(readFileSync(resolve(web, 'public', name))), `Missing production notice ${name}`);
  // Form state, secret field values included, must have no devtools channel in
  // the shipped bundle (see src/app/settings/forms/inert-devtools-event-client.ts).
  for (const file of walk(resolve(web, 'dist')).filter(path => path.endsWith('.js'))) assert(!readFileSync(file, 'utf8').includes('tanstack-connect'), `Form devtools channel shipped in ${file}`);
  const shipped = new Set(walk(resolve(web, 'dist')).filter(path => path.endsWith('.ttf')).map(path => sha256(readFileSync(path))));
  for (const font of fonts) assert(shipped.has(font.sha256), `Bundled font missing from dist: ${font.source}`);
  for (const file of walk(resolve(web, 'dist')).filter(path => path.endsWith('.css'))) assert(!/@font-face\s*{[^}]*url\(\s*['"]?(?:https?:)?\/\//.test(readFileSync(file, 'utf8')), `Remote font source in ${file}`);
}
console.log(`Verified ${destinations.size} source records and ${checkedFiles} layered boundary files`);
