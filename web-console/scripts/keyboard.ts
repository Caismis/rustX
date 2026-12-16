import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import ts from 'typescript';
import { enclosingOwnerName, siteHash } from './source-site.ts';

const root = resolve(import.meta.dirname, '..');
const rules = ['useKeyWithClickEvents', 'useKeyWithMouseEvents', 'useFocusableInteractive'];
interface Diagnostic {
  category: string;
  location: { path: string; start: { line: number; column: number } };
}

export function keyboardSite(source: string, { category, location }: Diagnostic) {
  const file = location.path.replaceAll('\\', '/');
  const tree = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true);
  const { line, column } = location.start;
  const start = tree.getPositionOfLineAndCharacter(line - 1, column - 1);
  function find(node: ts.Node): string | undefined {
    if (node.end <= start || node.pos > start) return;
    if ((ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) && node.getStart(tree) === start) {
      return [file, enclosingOwnerName(node), category, siteHash(tree, node)].join(' ');
    }
    return ts.forEachChild(node, find);
  }
  const key = find(tree);
  if (!key) throw Error(`Cannot locate ${category} at ${file}:${line}:${column}`);
  return key;
}

export function keyboardChanges(baseline: string[], sites: Map<string, number[]>) {
  const remaining = [...baseline];
  const errors: string[] = [];
  for (const [key, lines] of sites) {
    for (const line of lines) {
      const index = remaining.indexOf(key);
      if (index < 0) errors.push(`Fix keyboard access at line ${line} of ${key}`);
      else remaining.splice(index, 1);
    }
  }
  return errors.concat(remaining.map(key => `Remove retired keyboard exception: ${key}`));
}

export function keyboardSites() {
  const scan = spawnSync(process.execPath, [
    resolve(root, 'node_modules/@biomejs/biome/bin/biome'), 'lint', '--reporter=json', '--max-diagnostics=none',
    ...rules.map(rule => `--only=a11y/${rule}`),
  ], { cwd: root, encoding: 'utf8' });
  if (scan.error || ![0, 1].includes(scan.status ?? -1)) throw scan.error ?? Error(scan.stderr);
  const { summary, diagnostics } = JSON.parse(scan.stdout);
  if (!summary.unchanged || summary.skipped || summary.diagnosticsNotPrinted || diagnostics.length !== summary.errors ||
    scan.status !== Number(summary.errors > 0)) throw Error(`Incomplete keyboard audit: ${scan.stderr}`);
  const sites = new Map<string, number[]>();
  for (const diagnostic of diagnostics as Diagnostic[]) {
    if (!rules.some(rule => diagnostic.category === `lint/a11y/${rule}`)) throw Error(diagnostic.category);
    const { path, start } = diagnostic.location;
    const key = keyboardSite(readFileSync(resolve(root, path), 'utf8'), diagnostic);
    sites.set(key, [...(sites.get(key) ?? []), start.line]);
  }
  return sites;
}

if (import.meta.main) {
  const baseline = JSON.parse(readFileSync(resolve(root, 'keyboard-baseline.json'), 'utf8'));
  const errors = keyboardChanges(baseline, keyboardSites());
  if (errors.length) throw Error(errors.join('\n'));
  console.log(`Verified keyboard access against ${baseline.length} existing exceptions`);
}
