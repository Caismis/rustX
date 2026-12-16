import { createHash } from 'node:crypto';
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { relative, resolve } from 'node:path';
import ts from 'typescript';

export interface EffectSite {
  file: string;
  line: number;
  owner: string;
  hash: string;
  callee: string;
}

export interface EffectBaselineEntry {
  owner: string;
  hash: string;
}

export interface EffectAllowlistEntry {
  file: string;
  purpose: string;
}

export interface EffectBaseline {
  allowlist: EffectAllowlistEntry[];
  entries: Record<string, EffectBaselineEntry[]>;
}

export const EFFECT_REMEDIATION = [
  '禁止新增裸 useEffect。',
  '',
  '请根据使用目的选择：',
  '',
  '- 外部状态订阅：useSyncExternalStore 或现有 useClientSelector。',
  '- 后台任务状态：useJobsSessionStore。',
  '- 语言状态：useLocale。',
  '- 用户触发的操作：事件处理函数。',
  '- 纯派生数据：直接计算或使用 memo。',
  '- 请求状态：参考现有 useActivityRequest 模式。',
  '',
  '只有底层订阅和桥接 Hook 可以使用明确白名单。',
].join('\n');

export const DEFAULT_ALLOWLIST: EffectAllowlistEntry[] = [
  {
    file: 'src/presentation/markdown/useViewportHighlighting.ts',
    purpose: 'IntersectionObserver DOM bridge activating viewport syntax highlighting on first intersection',
  },
  {
    file: 'src/app/trajectory/useTraceLive.ts',
    purpose: 'Async live-trace revision stream bridge with explicit cancellation/unmount cleanup',
  },
];

function normalizePosix(value: string): string {
  return value.replaceAll('\\', '/');
}

function enclosingOwnerName(node: ts.Node): string {
  let current: ts.Node | undefined = node.parent;
  while (current) {
    if (ts.isFunctionDeclaration(current) && current.name) return current.name.text;
    if (ts.isMethodDeclaration(current) && ts.isIdentifier(current.name)) return current.name.text;
    if ((ts.isArrowFunction(current) || ts.isFunctionExpression(current)) && current.parent && ts.isVariableDeclaration(current.parent) && ts.isIdentifier(current.parent.name)) {
      return current.parent.name.text;
    }
    if ((ts.isArrowFunction(current) || ts.isFunctionExpression(current)) && current.parent && ts.isPropertyAssignment(current.parent) && ts.isIdentifier(current.parent.name)) {
      return current.parent.name.text;
    }
    current = current.parent;
  }
  return '<module>';
}

const printer = ts.createPrinter({ removeComments: true });

function siteHash(sf: ts.SourceFile, node: ts.CallExpression): string {
  const normalized = printer.printNode(ts.EmitHint.Expression, node, sf);
  return createHash('sha256').update(normalized).digest('hex').slice(0, 12);
}

export function findEffectSitesInSource(relFile: string, content: string): EffectSite[] {
  const sf = ts.createSourceFile(relFile, content, ts.ScriptTarget.Latest, true);
  const effectIdentifiers = new Set<string>(['useEffect']);
  const reactNamespaces = new Set<string>(['React']);

  for (const stmt of sf.statements) {
    if (ts.isImportDeclaration(stmt) && ts.isStringLiteral(stmt.moduleSpecifier) && stmt.moduleSpecifier.text === 'react' && stmt.importClause) {
      if (stmt.importClause.name) reactNamespaces.add(stmt.importClause.name.text);
      const nb = stmt.importClause.namedBindings;
      if (nb && ts.isNamespaceImport(nb)) reactNamespaces.add(nb.name.text);
      if (nb && ts.isNamedImports(nb)) {
        for (const el of nb.elements) {
          const imported = el.propertyName ? el.propertyName.text : el.name.text;
          if (imported === 'useEffect') effectIdentifiers.add(el.name.text);
        }
      }
    }
  }

  function collectAliases(node: ts.Node) {
    if (ts.isVariableDeclaration(node) && node.initializer) {
      if (ts.isIdentifier(node.initializer) && reactNamespaces.has(node.initializer.text)) {
        if (ts.isIdentifier(node.name)) {
          reactNamespaces.add(node.name.text);
        } else if (ts.isObjectBindingPattern(node.name)) {
          for (const el of node.name.elements) {
            const prop = el.propertyName && ts.isIdentifier(el.propertyName) ? el.propertyName.text : ts.isIdentifier(el.name) ? el.name.text : undefined;
            if (prop === 'useEffect' && ts.isIdentifier(el.name)) effectIdentifiers.add(el.name.text);
          }
        }
      } else if (ts.isPropertyAccessExpression(node.initializer) && ts.isIdentifier(node.initializer.expression) && reactNamespaces.has(node.initializer.expression.text) && node.initializer.name.text === 'useEffect' && ts.isIdentifier(node.name)) {
        effectIdentifiers.add(node.name.text);
      } else if (ts.isIdentifier(node.initializer) && effectIdentifiers.has(node.initializer.text) && ts.isIdentifier(node.name)) {
        effectIdentifiers.add(node.name.text);
      }
    }
    ts.forEachChild(node, collectAliases);
  }
  collectAliases(sf);

  const sites: EffectSite[] = [];
  function visit(node: ts.Node) {
    if (ts.isCallExpression(node)) {
      const expr = node.expression;
      let callee: string | undefined;
      if (ts.isIdentifier(expr) && effectIdentifiers.has(expr.text)) {
        callee = expr.text;
      } else if (ts.isPropertyAccessExpression(expr) && ts.isIdentifier(expr.expression) && reactNamespaces.has(expr.expression.text) && expr.name.text === 'useEffect') {
        callee = `${expr.expression.text}.useEffect`;
      } else if (ts.isElementAccessExpression(expr) && ts.isIdentifier(expr.expression) && reactNamespaces.has(expr.expression.text) && ts.isStringLiteral(expr.argumentExpression) && expr.argumentExpression.text === 'useEffect') {
        callee = `${expr.expression.text}['useEffect']`;
      }
      if (callee) {
        const { line } = sf.getLineAndCharacterOfPosition(node.getStart(sf));
        sites.push({
          file: normalizePosix(relFile),
          line: line + 1,
          owner: enclosingOwnerName(node),
          hash: siteHash(sf, node),
          callee,
        });
      }
    }
    ts.forEachChild(node, visit);
  }
  visit(sf);
  return sites;
}

export interface RetiredBaselineEntry {
  file: string;
  owner: string;
  hash: string;
  count: number;
}

export function checkEffectsAgainstBaseline(
  sites: EffectSite[],
  baseline: EffectBaseline,
): {
  violations: EffectSite[];
  retired: RetiredBaselineEntry[];
  allowlistedCount: number;
  baselinedCount: number;
} {
  const allowlistedFiles = new Set(baseline.allowlist.map(entry => normalizePosix(entry.file)));
  const remaining = new Map<string, Map<string, number>>();
  for (const [file, entries] of Object.entries(baseline.entries)) {
    const counts = new Map<string, number>();
    for (const entry of entries) {
      const key = `${entry.owner}#${entry.hash}`;
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
    remaining.set(normalizePosix(file), counts);
  }

  const violations: EffectSite[] = [];
  let allowlistedCount = 0;
  let baselinedCount = 0;

  for (const site of sites) {
    if (allowlistedFiles.has(site.file)) {
      allowlistedCount++;
      continue;
    }
    const counts = remaining.get(site.file);
    const key = `${site.owner}#${site.hash}`;
    const available = counts?.get(key) ?? 0;
    if (available > 0) {
      counts!.set(key, available - 1);
      baselinedCount++;
    } else {
      violations.push(site);
    }
  }

  const retired: RetiredBaselineEntry[] = [];
  for (const [file, counts] of remaining.entries()) {
    for (const [key, count] of counts.entries()) {
      if (count <= 0) continue;
      const sep = key.lastIndexOf('#');
      retired.push({
        file,
        owner: key.slice(0, sep),
        hash: key.slice(sep + 1),
        count,
      });
    }
  }
  return { violations, retired, allowlistedCount, baselinedCount };
}

export function pruneRetiredBaselineEntries(sites: EffectSite[], baseline: EffectBaseline): EffectBaseline {
  const allowlistedFiles = new Set(baseline.allowlist.map(entry => normalizePosix(entry.file)));
  const liveCounts = new Map<string, Map<string, number>>();
  for (const site of sites) {
    if (allowlistedFiles.has(site.file)) continue;
    const key = `${site.owner}#${site.hash}`;
    let fileMap = liveCounts.get(site.file);
    if (!fileMap) {
      fileMap = new Map<string, number>();
      liveCounts.set(site.file, fileMap);
    }
    fileMap.set(key, (fileMap.get(key) ?? 0) + 1);
  }

  const entries: Record<string, EffectBaselineEntry[]> = {};
  for (const [file, baselineEntries] of Object.entries(baseline.entries)) {
    const normFile = normalizePosix(file);
    const fileLive = liveCounts.get(normFile);
    if (!fileLive) continue;
    const kept: EffectBaselineEntry[] = [];
    for (const entry of baselineEntries) {
      const key = `${entry.owner}#${entry.hash}`;
      const available = fileLive.get(key) ?? 0;
      if (available > 0) {
        fileLive.set(key, available - 1);
        kept.push(entry);
      }
    }
    if (kept.length > 0) {
      entries[normFile] = kept;
    }
  }
  return { allowlist: baseline.allowlist, entries };
}

function walkSrc(directory: string): string[] {
  const results: string[] = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    if (entry.name === 'node_modules' || entry.name === 'dist') continue;
    const full = resolve(directory, entry.name);
    if (entry.isDirectory()) results.push(...walkSrc(full));
    else if (/\.(ts|tsx)$/.test(entry.name)) results.push(full);
  }
  return results;
}

export function scanWebSrcEffects(webDir: string): EffectSite[] {
  const sites: EffectSite[] = [];
  for (const file of walkSrc(resolve(webDir, 'src')).sort()) {
    const rel = normalizePosix(relative(webDir, file));
    sites.push(...findEffectSitesInSource(rel, readFileSync(file, 'utf8')));
  }
  return sites;
}

export function formatEffectViolations(violations: EffectSite[]): string {
  const locations = violations
    .map(v => `  - ${v.file}:${v.line} (${v.callee} in ${v.owner}, signature ${v.hash})`)
    .join('\n');
  return `Detected ${violations.length} unbaselined useEffect call(s):\n${locations}\n\n${EFFECT_REMEDIATION}`;
}

export function formatRetiredBaselineEntries(retired: RetiredBaselineEntry[]): string {
  const locations = retired
    .map(r => `  - ${r.file} (${r.owner}, signature ${r.hash}, unused=${r.count})`)
    .join('\n');
  return [
    `Detected ${retired.length} retired useEffect baseline entry(s) that must be removed so the ratchet cannot move backward:`,
    locations,
    '',
    'Run `node web-console/scripts/effects.ts --prune` to drop retired entries (this only removes unused entries and never admits new useEffect calls).',
  ].join('\n');
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const webDir = resolve(import.meta.dirname, '..');
  const baselinePath = resolve(webDir, 'effect-baseline.json');
  const baseline = JSON.parse(readFileSync(baselinePath, 'utf8')) as EffectBaseline;
  const sites = scanWebSrcEffects(webDir);
  if (process.argv.includes('--prune')) {
    const { retired } = checkEffectsAgainstBaseline(sites, baseline);
    const pruned = pruneRetiredBaselineEntries(sites, baseline);
    writeFileSync(baselinePath, JSON.stringify(pruned, null, 2) + '\n', 'utf8');
    const removedCount = retired.reduce((sum, entry) => sum + entry.count, 0);
    const remainingTotal = Object.values(pruned.entries).reduce((sum, list) => sum + list.length, 0);
    console.log(`Pruned ${removedCount} retired baseline entry(s) (${remainingTotal} baselined sites remaining)`);
    process.exit(0);
  }
  const { violations, retired, allowlistedCount, baselinedCount } = checkEffectsAgainstBaseline(sites, baseline);
  if (violations.length > 0 || retired.length > 0) {
    if (violations.length > 0) {
      console.error(formatEffectViolations(violations));
    }
    if (retired.length > 0) {
      console.error(formatRetiredBaselineEntries(retired));
    }
    process.exit(1);
  }
  console.log(`Verified useEffect ratchet (${baselinedCount} baselined, ${allowlistedCount} allowlisted, 0 new, 0 retired)`);
}
