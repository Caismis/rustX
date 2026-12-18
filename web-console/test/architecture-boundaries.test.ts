import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { checkSourceFileBoundaries, formatBoundaryViolations } from '../scripts/boundaries.ts';
import {
  checkEffectsAgainstBaseline,
  EFFECT_REMEDIATION,
  findEffectSitesInSource,
  formatEffectViolations,
  formatRetiredBaselineEntries,
  pruneRetiredBaselineEntries,
  type EffectBaseline,
} from '../scripts/effects.ts';

const webDir = resolve(import.meta.dirname, '..');
const repoDir = resolve(webDir, '..');

describe('layered import boundaries', () => {
  it('blocks web src from importing host or Node runtime modules across all import forms', () => {
    const file = resolve(webDir, 'src/app/fake.ts');
    const source = [
      `import { x } from '../../host/workspaces.ts';`,
      `export { y } from '../../host/http.ts';`,
      `import type { Z } from '../../host/desktop.ts';`,
      `const a = () => import('../../host/workbench.ts');`,
      `type Inline = import('../../host/file-read.ts').default;`,
      `import fs from 'node:fs';`,
    ].join('\n');
    const violations = checkSourceFileBoundaries(file, source, { webDir, repoDir });
    expect(violations.map(v => v.rule)).toEqual([
      'web-no-host-import',
      'web-no-host-import',
      'web-no-host-import',
      'web-no-host-import',
      'web-no-host-import',
      'web-no-node-runtime',
    ]);
    const formatted = formatBoundaryViolations(violations);
    expect(formatted).toContain('web-console/shared/');
  });

  it('blocks host from importing web src via relative path, @/ alias, dynamic import, or React', () => {
    const file = resolve(webDir, 'host/fake-host.ts');
    const source = [
      `import { App } from '../src/app/App.tsx';`,
      `import { sel } from '@/client/selectors.ts';`,
      `const dyn = () => import('@/workspaces/authority.ts');`,
      `import React from 'react';`,
    ].join('\n');
    const violations = checkSourceFileBoundaries(file, source, { webDir, repoDir });
    expect(violations.map(v => v.rule)).toEqual([
      'host-no-web-src-import',
      'host-no-web-src-import',
      'host-no-web-src-import',
      'host-no-react',
    ]);
  });

  it('blocks shared from importing React, Node built-ins, src, or host', () => {
    const file = resolve(webDir, 'shared/fake-shared.ts');
    const source = [
      `import { useState } from 'react';`,
      `import { readFileSync } from 'node:fs';`,
      `import { foo } from '../src/app/App.tsx';`,
      `import { bar } from '../host/http.ts';`,
    ].join('\n');
    const violations = checkSourceFileBoundaries(file, source, { webDir, repoDir });
    expect(violations.map(v => v.rule)).toEqual([
      'shared-no-react',
      'shared-no-node-runtime',
      'shared-no-upper-layer-import',
      'shared-no-upper-layer-import',
    ]);
  });

  it('blocks presentation layer escapes via @/ alias and direct authority imports', () => {
    const file = resolve(webDir, 'src/presentation/agent/FakeCard.tsx');
    const source = [
      `import { selectShell } from '@/client/selectors.ts';`,
      `import { x } from '@/workspaces/authority.ts';`,
    ].join('\n');
    const violations = checkSourceFileBoundaries(file, source, { webDir, repoDir });
    expect(violations.some(v => v.rule === 'presentation-no-authority-import')).toBe(true);
    expect(violations.some(v => v.rule === 'presentation-layer-escape')).toBe(true);
  });

  it('blocks shared and web src from importing tui/src/app-server while permitting host -> tui/src/app-server', () => {
    const sharedViolations = checkSourceFileBoundaries(
      resolve(webDir, 'shared/fake-shared.ts'),
      `import { AppServerHost } from '../../tui/src/app-server/client.ts';`,
      { webDir, repoDir },
    );
    expect(sharedViolations.map(v => v.rule)).toEqual(['shared-no-upper-layer-import']);

    const webViolations = checkSourceFileBoundaries(
      resolve(webDir, 'src/app/fake.ts'),
      `import { AppServerHost } from '../../../tui/src/app-server/client.ts';`,
      { webDir, repoDir },
    );
    expect(webViolations.map(v => v.rule)).toEqual(['web-disallowed-layer-import']);

    const hostOutsideViolations = checkSourceFileBoundaries(
      resolve(webDir, 'host/fake-host.ts'),
      `import { something } from '../../dev/scripts/helper.ts';`,
      { webDir, repoDir },
    );
    expect(hostOutsideViolations.map(v => v.rule)).toEqual(['host-disallowed-layer-import']);

    expect(checkSourceFileBoundaries(
      resolve(webDir, 'host/valid-tui-bridge.ts'),
      `import { AppServerHost } from '../../tui/src/app-server/client.ts';`,
      { webDir, repoDir },
    )).toEqual([]);
  });

  it('permits valid cross-layer imports according to the semantic matrix', () => {
    expect(checkSourceFileBoundaries(
      resolve(webDir, 'src/app/valid.ts'),
      `import { sameEndpoint } from '../../shared/workspaces/endpoint.ts';\nimport type { Request1 } from '../../../protocol/app-server/v101.ts';`,
      { webDir, repoDir },
    )).toEqual([]);

    expect(checkSourceFileBoundaries(
      resolve(webDir, 'host/valid.ts'),
      `import { sameEndpoint } from '../shared/workspaces/endpoint.ts';\nimport { readFileSync } from 'node:fs';\nimport type { Request1 } from '../../protocol/app-server/v101.ts';`,
      { webDir, repoDir },
    )).toEqual([]);

    expect(checkSourceFileBoundaries(
      resolve(webDir, 'shared/valid.ts'),
      `import type { Request1 } from '../../protocol/app-server/v101.ts';`,
      { webDir, repoDir },
    )).toEqual([]);
  });
});

describe('useEffect ratchet', () => {
  it('detects direct, React namespace, aliased namespace, aliased named import, and destructured calls', () => {
    const source = [
      `import React, { useEffect, useEffect as fx } from 'react';`,
      `import * as R from 'react';`,
      `const { useEffect: destructured } = R;`,
      `export function Demo() {`,
      `  useEffect(() => {}, []);`,
      `  fx(() => {}, []);`,
      `  React.useEffect(() => {}, []);`,
      `  R.useEffect(() => {}, []);`,
      `  destructured(() => {}, []);`,
      `}`,
    ].join('\n');
    const sites = findEffectSitesInSource('src/app/Demo.tsx', source);
    expect(sites.map(s => s.callee)).toEqual([
      'useEffect',
      'fx',
      'React.useEffect',
      'R.useEffect',
      'destructured',
    ]);
    expect(sites.every(s => s.owner === 'Demo')).toBe(true);
  });

  it('ignores narration but preserves whitespace inside effect literals', () => {
    const hash = (body: string) => findEffectSitesInSource('Widget.tsx', `useEffect(() => { ${body} }, []);`)[0]!.hash;
    expect(hash("/* rationale */ log('a b');")).toBe(hash("log('a b');"));
    expect(hash("log('a  b');")).not.toBe(hash("log('a b');"));
  });

  it('rejects delete-one-add-one replacement in the same file even when total count is unchanged', () => {
    const oldSource = `import { useEffect } from 'react';\nexport function Widget() { useEffect(() => { console.log('old'); }, []); }`;
    const newSource = `import { useEffect } from 'react';\nexport function Widget() { useEffect(() => { console.log('new'); }, []); }`;

    const oldSites = findEffectSitesInSource('src/app/Widget.tsx', oldSource);
    const baseline: EffectBaseline = {
      allowlist: [],
      entries: {
        'src/app/Widget.tsx': oldSites.map(s => ({ owner: s.owner, hash: s.hash })),
      },
    };

    expect(checkEffectsAgainstBaseline(oldSites, baseline).violations).toEqual([]);

    const newSites = findEffectSitesInSource('src/app/Widget.tsx', newSource);
    const result = checkEffectsAgainstBaseline(newSites, baseline);
    expect(result.violations).toHaveLength(1);
    const formatted = formatEffectViolations(result.violations);
    expect(formatted).toContain('src/app/Widget.tsx:2');
    expect(formatted).toContain(EFFECT_REMEDIATION);
  });

  it('permits explicit allowlisted hook files and rejects unallowlisted use*.ts files', () => {
    const baseline: EffectBaseline = {
      allowlist: [{ file: 'src/app/useAllowedBridge.ts', purpose: 'Explicit DOM bridge' }],
      entries: {},
    };
    const allowed = findEffectSitesInSource('src/app/useAllowedBridge.ts', `import { useEffect } from 'react'; export function useAllowedBridge() { useEffect(() => {}, []); }`);
    const blocked = findEffectSitesInSource('src/app/useRandomHook.ts', `import { useEffect } from 'react'; export function useRandomHook() { useEffect(() => {}, []); }`);

    expect(checkEffectsAgainstBaseline(allowed, baseline).violations).toEqual([]);
    expect(checkEffectsAgainstBaseline(blocked, baseline).violations).toHaveLength(1);
  });

  it('requires retiring unused baseline entries so a removed effect cannot be silently restored in a later revision', () => {
    const originalSource = `import { useEffect } from 'react';\nexport function Widget() { useEffect(() => { console.log('legacy'); }, []); }`;
    const originalSites = findEffectSitesInSource('src/app/Widget.tsx', originalSource);
    const baseline: EffectBaseline = {
      allowlist: [],
      entries: {
        'src/app/Widget.tsx': originalSites.map(s => ({ owner: s.owner, hash: s.hash })),
      },
    };

    const rev1RemovedSites = findEffectSitesInSource('src/app/Widget.tsx', `export function Widget() { return null; }`);
    const rev1Check = checkEffectsAgainstBaseline(rev1RemovedSites, baseline);
    expect(rev1Check.violations).toEqual([]);
    expect(rev1Check.retired).toHaveLength(1);
    expect(formatRetiredBaselineEntries(rev1Check.retired)).toContain('--prune');

    const prunedBaseline = pruneRetiredBaselineEntries(rev1RemovedSites, baseline);
    expect(prunedBaseline.entries).toEqual({});
    expect(checkEffectsAgainstBaseline(rev1RemovedSites, prunedBaseline).retired).toEqual([]);

    const rev2RestoredCheck = checkEffectsAgainstBaseline(originalSites, prunedBaseline);
    expect(rev2RestoredCheck.violations).toHaveLength(1);

    const withUnbaselined = findEffectSitesInSource(
      'src/app/NewWidget.tsx',
      `import { useEffect } from 'react';\nexport function NewWidget() { useEffect(() => {}, []); }`,
    );
    const prunedNeverAdmitsNew = pruneRetiredBaselineEntries([...rev1RemovedSites, ...withUnbaselined], baseline);
    expect(prunedNeverAdmitsNew.entries).toEqual({});
  });
});
