import { readdirSync, readFileSync } from 'node:fs';
import { dirname, relative, resolve } from 'node:path';
import ts from 'typescript';

export interface BoundaryViolation {
  file: string;
  line: number;
  specifier: string;
  layer: string;
  rule: string;
  remediation: string;
}

const NODE_BUILTINS = new Set([
  'assert', 'async_hooks', 'buffer', 'child_process', 'cluster', 'console',
  'constants', 'crypto', 'dgram', 'diagnostics_channel', 'dns', 'domain',
  'events', 'fs', 'fs/promises', 'http', 'http2', 'https', 'inspector',
  'module', 'net', 'os', 'path', 'perf_hooks', 'process', 'punycode',
  'querystring', 'readline', 'repl', 'stream', 'stream/promises',
  'string_decoder', 'timers', 'timers/promises', 'tls', 'trace_events',
  'tty', 'url', 'util', 'v8', 'vm', 'wasi', 'worker_threads', 'zlib',
  'node-pty',
]);

const REACT_PACKAGES = new Set(['react', 'react-dom', 'react-dom/client', 'react/jsx-runtime']);

const PROTOCOL_TOOLING = new Set(['generate.mjs', 'check-types.mjs']);

function isNodeOnlySpecifier(specifier: string): boolean {
  return specifier.startsWith('node:') || NODE_BUILTINS.has(specifier);
}

function isReactSpecifier(specifier: string): boolean {
  return REACT_PACKAGES.has(specifier) || specifier.startsWith('react/') || specifier.startsWith('react-dom/');
}

function stripExt(filePath: string): string {
  return filePath.replace(/\.(tsx?|mts|cts|mjs|cjs|js)$/, '');
}

function normalizePosix(value: string): string {
  return value.replaceAll('\\', '/');
}

function resolveImportTarget(filePath: string, specifier: string, webDir: string): string | undefined {
  if (specifier.startsWith('@/')) {
    return resolve(webDir, 'src', specifier.slice(2));
  }
  if (specifier.startsWith('.')) {
    return resolve(dirname(filePath), specifier);
  }
  return undefined;
}

function collectSpecifiers(sf: ts.SourceFile): { specifier: string; line: number }[] {
  const results: { specifier: string; line: number }[] = [];
  const push = (node: ts.StringLiteral) => {
    const { line } = sf.getLineAndCharacterOfPosition(node.getStart(sf));
    results.push({ specifier: node.text, line: line + 1 });
  };
  function visit(node: ts.Node) {
    if ((ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) && node.moduleSpecifier && ts.isStringLiteral(node.moduleSpecifier)) {
      push(node.moduleSpecifier);
    } else if (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword && node.arguments[0] && ts.isStringLiteral(node.arguments[0])) {
      push(node.arguments[0]);
    } else if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'require' && node.arguments[0] && ts.isStringLiteral(node.arguments[0])) {
      push(node.arguments[0]);
    } else if (ts.isImportTypeNode(node) && ts.isLiteralTypeNode(node.argument) && ts.isStringLiteral(node.argument.literal)) {
      push(node.argument.literal);
    } else if (ts.isImportEqualsDeclaration(node) && ts.isExternalModuleReference(node.moduleReference) && ts.isStringLiteral(node.moduleReference.expression)) {
      push(node.moduleReference.expression);
    }
    ts.forEachChild(node, visit);
  }
  visit(sf);
  return results;
}

function isInside(target: string, dir: string): boolean {
  const prefix = dir.endsWith('/') ? dir : `${dir}/`;
  return target === dir || target.startsWith(prefix);
}

export function checkSourceFileBoundaries(
  filePath: string,
  content: string,
  options: { webDir: string; repoDir: string },
): BoundaryViolation[] {
  const { webDir, repoDir } = options;
  const absFile = resolve(filePath);
  const relRepo = normalizePosix(relative(repoDir, absFile));
  const srcDir = resolve(webDir, 'src');
  const hostDir = resolve(webDir, 'host');
  const sharedDir = resolve(webDir, 'shared');
  const presentationDir = resolve(webDir, 'src/presentation');
  const uiPrimitivesDir = resolve(webDir, 'src/components/ui');
  const localeDir = resolve(webDir, 'src/locale');
  const protocolDir = resolve(repoDir, 'protocol/app-server');
  const tuiAppServerDir = resolve(repoDir, 'tui/src/app-server');
  const isAllowedTarget = (target: string, roots: string[]) => roots.some(root => isInside(target, root));

  const violations: BoundaryViolation[] = [];
  const sf = ts.createSourceFile(absFile, content, ts.ScriptTarget.Latest, true);
  const specs = collectSpecifiers(sf);

  if (isInside(absFile, presentationDir) || isInside(absFile, uiPrimitivesDir)) {
    const forbiddenApi = /\b(localStorage|sessionStorage|indexedDB|WebSocket)\b|\bfetch\s*\(/;
    const apiMatch = forbiddenApi.exec(content);
    if (apiMatch) {
      const { line } = sf.getLineAndCharacterOfPosition(apiMatch.index);
      violations.push({
        file: relRepo,
        line: line + 1,
        specifier: apiMatch[0],
        layer: 'presentation',
        rule: 'presentation-no-authority-api',
        remediation: 'Keep storage and network access in src/client/ or src/app/; pass data into src/presentation/ via props.',
      });
    }
    const libUtilsTarget = resolve(webDir, 'src/lib/utils');
    for (const { specifier, line } of specs) {
      if (/deepseek|cordis|protocol|client|bindings/.test(specifier)) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'presentation',
          rule: 'presentation-no-authority-import',
          remediation: 'Translate protocol/client DTOs in src/app/ or src/bindings/ before passing plain props to src/presentation/.',
        });
      }
      const target = resolveImportTarget(absFile, specifier, webDir);
      if (target) {
        const cleanTarget = stripExt(target);
        const localePresentation = ['react', 'translation'].some(name => cleanTarget === resolve(localeDir, name));
        const allowedUiPrimitive = isInside(target, uiPrimitivesDir) || (isInside(absFile, uiPrimitivesDir) && cleanTarget === libUtilsTarget);
        if (!localePresentation && !allowedUiPrimitive && !isInside(target, presentationDir)) {
          violations.push({
            file: relRepo,
            line,
            specifier,
            layer: 'presentation',
            rule: 'presentation-layer-escape',
            remediation: 'src/presentation/ may only import within src/presentation/, src/components/ui/, or src/locale/{react,translation}.',
          });
        }
      }
    }
  }

  if (isInside(absFile, localeDir) && absFile.endsWith('.ts')) {
    for (const { specifier, line } of specs) {
      const target = resolveImportTarget(absFile, specifier, webDir);
      if (specifier !== 'react' && (!target || !isInside(target, localeDir))) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'locale',
          rule: 'locale-no-external-authority',
          remediation: 'src/locale/ may only import react or sibling modules under src/locale/.',
        });
      }
    }
    function checkLocaleNetwork(node: ts.Node) {
      if ((ts.isCallExpression(node) || ts.isNewExpression(node)) && ts.isIdentifier(node.expression) && ['fetch', 'WebSocket'].includes(node.expression.text)) {
        const { line } = sf.getLineAndCharacterOfPosition(node.getStart(sf));
        violations.push({
          file: relRepo,
          line: line + 1,
          specifier: node.expression.text,
          layer: 'locale',
          rule: 'locale-no-network-api',
          remediation: 'Do not perform network I/O in src/locale/.',
        });
      }
      ts.forEachChild(node, checkLocaleNetwork);
    }
    checkLocaleNetwork(sf);
  }

  if (isInside(absFile, srcDir)) {
    for (const { specifier, line } of specs) {
      if (isNodeOnlySpecifier(specifier)) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'web',
          rule: 'web-no-node-runtime',
          remediation: 'Move Node-only logic into web-console/host/ and share pure types/helpers via web-console/shared/.',
        });
        continue;
      }
      const target = resolveImportTarget(absFile, specifier, webDir);
      if (target && isInside(target, hostDir)) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'web',
          rule: 'web-no-host-import',
          remediation: 'Web src/ cannot import web-console/host/. Move shared contracts or pure functions to web-console/shared/.',
        });
      } else if (target && !isAllowedTarget(target, [srcDir, sharedDir, protocolDir])) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'web',
          rule: 'web-disallowed-layer-import',
          remediation: 'Web src/ may only import web-console/src/, web-console/shared/, or protocol/app-server/.',
        });
      }
    }
    return violations;
  }

  if (isInside(absFile, hostDir)) {
    for (const { specifier, line } of specs) {
      if (isReactSpecifier(specifier)) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'host',
          rule: 'host-no-react',
          remediation: 'Host code must not depend on React or browser rendering packages.',
        });
        continue;
      }
      const target = resolveImportTarget(absFile, specifier, webDir);
      if (target && isInside(target, srcDir)) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'host',
          rule: 'host-no-web-src-import',
          remediation: 'Host cannot import web-console/src/. Move platform-independent contracts and pure functions to web-console/shared/.',
        });
      } else if (target && !isAllowedTarget(target, [hostDir, sharedDir, protocolDir, tuiAppServerDir])) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'host',
          rule: 'host-disallowed-layer-import',
          remediation: 'Host may only import web-console/host/, web-console/shared/, protocol/app-server/, or tui/src/app-server/.',
        });
      }
    }
    return violations;
  }

  if (isInside(absFile, sharedDir)) {
    for (const { specifier, line } of specs) {
      if (isReactSpecifier(specifier)) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'shared',
          rule: 'shared-no-react',
          remediation: 'web-console/shared/ must stay platform-independent and cannot import React.',
        });
        continue;
      }
      if (isNodeOnlySpecifier(specifier)) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'shared',
          rule: 'shared-no-node-runtime',
          remediation: 'web-console/shared/ must stay platform-independent and cannot import Node built-ins.',
        });
        continue;
      }
      const target = resolveImportTarget(absFile, specifier, webDir);
      if (target && !isAllowedTarget(target, [sharedDir, protocolDir])) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'shared',
          rule: 'shared-no-upper-layer-import',
          remediation: 'web-console/shared/ may only depend on web-console/shared/ and protocol/app-server/.',
        });
      }
    }
    return violations;
  }

  if (isInside(absFile, protocolDir)) {
    const fileName = relRepo.split('/').pop() ?? '';
    if (PROTOCOL_TOOLING.has(fileName)) return violations;
    for (const { specifier, line } of specs) {
      if (isReactSpecifier(specifier) || isNodeOnlySpecifier(specifier)) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'protocol',
          rule: 'protocol-pure-only',
          remediation: 'protocol/app-server/ runtime modules must stay pure and platform-independent.',
        });
        continue;
      }
      const target = resolveImportTarget(absFile, specifier, webDir);
      if (target && !isInside(target, protocolDir)) {
        violations.push({
          file: relRepo,
          line,
          specifier,
          layer: 'protocol',
          rule: 'protocol-no-upper-layer-import',
          remediation: 'protocol/app-server/ cannot import web-console/, tui/, or dev/.',
        });
      }
    }
  }

  return violations;
}

function walkSourceFiles(directory: string): string[] {
  const results: string[] = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    if (entry.name === 'node_modules' || entry.name === 'dist' || entry.name === 'build') continue;
    const full = resolve(directory, entry.name);
    if (entry.isDirectory()) {
      results.push(...walkSourceFiles(full));
    } else if (/\.(tsx?|mts|cts|mjs)$/.test(entry.name)) {
      results.push(full);
    }
  }
  return results;
}

export function checkLayerBoundaries(options?: { webDir?: string; repoDir?: string }): {
  checkedFiles: number;
  violations: BoundaryViolation[];
} {
  const webDir = options?.webDir ?? resolve(import.meta.dirname, '..');
  const repoDir = options?.repoDir ?? resolve(webDir, '..');
  const files = [
    ...walkSourceFiles(resolve(webDir, 'src')),
    ...walkSourceFiles(resolve(webDir, 'host')),
    ...walkSourceFiles(resolve(webDir, 'shared')),
    ...walkSourceFiles(resolve(repoDir, 'protocol/app-server')),
  ].sort();

  const violations: BoundaryViolation[] = [];
  for (const file of files) {
    violations.push(...checkSourceFileBoundaries(file, readFileSync(file, 'utf8'), { webDir, repoDir }));
  }
  return { checkedFiles: files.length, violations };
}

export function formatBoundaryViolations(violations: BoundaryViolation[]): string {
  return violations
    .map(v => `${v.file}:${v.line} [${v.layer}/${v.rule}] disallowed import "${v.specifier}"\n  Fix: ${v.remediation}`)
    .join('\n\n');
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const { checkedFiles, violations } = checkLayerBoundaries();
  if (violations.length > 0) {
    console.error(`Import boundary check failed (${violations.length} violation(s)):\n\n${formatBoundaryViolations(violations)}`);
    process.exit(1);
  }
  console.log(`Verified layered import boundaries across ${checkedFiles} files`);
}
