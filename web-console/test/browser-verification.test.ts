// @vitest-environment node
import { chmodSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import type { JSONReport, JSONReportSuite, JSONReportTest } from '@playwright/test/reporter';
import { afterEach, describe, expect, it } from 'vitest';
import { CARGO_BUILD, EXECUTABLES, INSTALLED_MANIFEST, buildOverrides, check, fileErrors, identityErrors, install, installExecutables, nativeIdentity, record, type Identity, type Manifest } from '../scripts/browser-artifact.ts';
import { assign, cases, inventoryOf, playwrightList, verify, weightsOf, type Inventory, type ShardIdentity, type ShardRun } from '../scripts/browser-shards.ts';

const identity: Identity = {
  commit: 'a'.repeat(40), platform: 'linux', arch: 'x64', rust: '1.100.0',
  cargo: { profile: 'dev', command: 'cargo build --workspace --bins --example document_artifact_fixture --example generate_app_server_protocol --locked', features: 'default', debuginfo: 'stripped' }, build: 'repository-defaults',
  node: { version: 'v24.19.0', abi: '137' }, pnpm: '11.13.1', playwright: '1.63.0', sources: { 'Cargo.lock': 'c'.repeat(64) },
};

describe('sharded browser coverage', () => {
  const prepared = 'p'.repeat(64);
  const inventory = (...ids: string[]): Inventory => ({ commit: identity.commit, prepared, selection: 'full', discovered: ids.length, discoveredFiles: ['spec.ts'], specs: [], presentation: false, tests: ids.map(id => ({ id: `${id}@`, title: `title ${id}`, file: 'spec.ts' })), shards: [['spec.ts'], []] });
  type Ran = { id: string; status?: JSONReportTest['status']; result?: 'passed' | 'failed' | 'skipped'; expected?: JSONReportTest['expectedStatus']; skip?: boolean; repeats?: number };
  /** Playwright's JSON report of one shard that ran `ran`, each spec's id being `id`. */
  function report(...ran: Ran[]): Pick<JSONReport, 'suites'> {
    const suite: JSONReportSuite = { title: 'spec.ts', file: 'spec.ts', line: 0, column: 0, specs: ran.map(({ id, status = 'expected', result = 'passed', expected = 'passed', skip = false, repeats = 1 }) => ({
      id, title: `title ${id}`, tags: [], ok: status !== 'unexpected', file: 'spec.ts', line: 1, column: 1,
      tests: [{ timeout: 1, annotations: skip ? [{ type: 'skip' }] : [], expectedStatus: expected, projectName: '', projectId: '', status, results: Array.from({ length: repeats }, () => ({ workerIndex: 0, parallelIndex: 0, status: result, duration: 1000, error: undefined, errors: [], stdout: [], stderr: [], retry: 0, startTime: new Date(0).toISOString(), attachments: [], annotations: [] })) }],
    })) };
    return { suites: [suite] };
  }
  const shard = (index: number, ran?: Pick<JSONReport, 'suites'>, overrides: Partial<ShardIdentity> = {}): ShardRun => ({ identity: { commit: identity.commit, prepared, shard: index, total: 2, ...overrides }, report: ran });
  const skippedC: Ran = { id: 'c', status: 'skipped', result: 'skipped', expected: 'skipped', skip: true };
  const passing = [shard(1, report({ id: 'a' })), shard(2, report({ id: 'b' }, skippedC))];
  const complete = inventory('a', 'b', 'c');

  it('accepts every discovered test run once across both shards, keeping intentional skips', () => {
    const coverage = verify(complete, passing, 2);
    expect(coverage.errors).toEqual([]);
    expect(coverage).toMatchObject({ total: 3, passed: 2, skipped: ['title c'] });
    expect(coverage.shards.map(({ index, tests }) => [index, tests])).toEqual([[1, 1], [2, 2]]);
  });
  it('FULL covers all discovered tests exactly once in three shards and requires the third report, including intentional skips', () => {
    const three = { ...complete, shards: [['first.spec.ts'], ['second.spec.ts'], ['third.spec.ts']] };
    const runs = [shard(1, report({ id: 'a' }), { total: 3 }), shard(2, report({ id: 'b' }), { total: 3 }), shard(3, report(skippedC), { total: 3 })];
    const coverage = verify(three, runs, three.shards.length);
    expect(coverage.errors).toEqual([]);
    expect(coverage).toMatchObject({ total: 3, passed: 2, skipped: ['title c'] });
    expect(coverage.shards.map(({ index, tests }) => [index, tests])).toEqual([[1, 1], [2, 1], [3, 1]]);
    expect(verify(three, runs.slice(0, 2), three.shards.length).errors).toEqual([
      'shard 3/3: missing its report', 'title c: never executed by any shard', 'shard 3/3: executed no test',
    ]);
    expect(verify(three, [...runs, runs[2]], three.shards.length).errors).toEqual(expect.arrayContaining(['shard 3/3: reported more than once']));
  });
  it('fails when a shard or its report is missing', () => {
    expect(verify(complete, [passing[0]], 2).errors).toEqual(['shard 2/2: missing its report', 'title b: never executed by any shard', 'title c: never executed by any shard', 'shard 2/2: executed no test']);
    expect(verify(complete, [passing[0], shard(2)], 2).errors).toEqual(expect.arrayContaining(['shard 2/2: missing its report']));
  });
  it('fails when a shard ran nothing although it reported', () => {
    expect(verify(inventory('a'), [shard(1, report({ id: 'a' })), shard(2, report())], 2).errors).toEqual(['shard 2/2: executed no test']);
  });
  it('fails a test assigned to two shards or executed twice, and a shard reported twice', () => {
    const errors = verify(complete, [shard(1, report({ id: 'a' })), shard(2, report({ id: 'a' }, { id: 'b' }, { ...skippedC, repeats: 2 }))], 2).errors;
    expect(errors).toEqual(['spec.ts › title a: reported by shard 1 and shard 2', 'title c: executed 2 times']);
    expect(verify(complete, [...passing, passing[1]], 2).errors).toEqual(expect.arrayContaining(['shard 2/2: reported more than once']));
  });
  it('fails a discovered mandatory test that no shard executed, and an undiscovered one that ran', () => {
    const errors = verify(inventory('a', 'b', 'd'), [shard(1, report({ id: 'a' })), shard(2, report({ id: 'b' }, { id: 'e' }))], 2).errors;
    expect(errors).toEqual(['spec.ts › title e: ran but is not in the inventory', 'title d: never executed by any shard']);
  });
  it('fails a test skipped without its own skip, and any failure', () => {
    const errors = verify(complete, [shard(1, report({ id: 'a', status: 'skipped', result: 'skipped' })), shard(2, report({ id: 'b', status: 'unexpected', result: 'failed' }, { id: 'c' }))], 2).errors;
    expect(errors).toEqual(["title a: skipped without the test's own skip, so it never ran", 'title b: failed']);
  });
  it('fails shards that ran another commit or other prepared inputs, or belong to another split', () => {
    const errors = verify(complete, [shard(1, report({ id: 'a' }), { commit: 'b'.repeat(40) }), shard(2, report({ id: 'b' }, skippedC), { prepared: 'q'.repeat(64) })], 2).errors;
    expect(errors).toEqual([`shard 1: ran commit ${'b'.repeat(40)}, inventory is ${identity.commit}`, `shard 2: ran prepared inputs ${'q'.repeat(64)}, inventory is ${prepared}`]);
    expect(verify(complete, [shard(1, report({ id: 'a' }, { id: 'b' }, skippedC), { total: 1 })], 1).errors).toEqual([]);
    expect(verify(complete, [shard(1, report({ id: 'a' }, { id: 'b' }, skippedC), { total: 3 })], 1).errors).toEqual(['shard 1/3: not one of 1 expected shards']);
  });
  it('fails a FULL inventory that lost part of the discovered suite', () => {
    expect(verify({ ...complete, discovered: 4 }, passing, 2).errors).toEqual(['FULL selects 3 of 4 discovered tests; FULL runs them all']);
  });
  it('fails a FAST selection without a smoke test, a changed spec or the presentation contracts', () => {
    const fast = (tests: Inventory['tests'], specs: string[], presentation = false): Inventory => ({ ...complete, selection: 'fast', discovered: 10, discoveredFiles: ['spec.ts', 'other.spec.ts'], specs, presentation, tests });
    const one = [shard(1, report({ id: 'a' }), { total: 1 })];
    expect(verify(fast([{ id: 'a@', title: 'title a', file: 'spec.ts', smoke: true }], ['spec.ts']), one, 1).errors).toEqual([]);
    expect(verify(fast([{ id: 'a@', title: 'title a', file: 'spec.ts' }], []), one, 1).errors).toEqual(['FAST selects no smoke test']);
    expect(verify(fast([{ id: 'a@', title: 'title a', file: 'spec.ts', smoke: true }], ['other.spec.ts']), one, 1).errors).toEqual(['changed spec other.spec.ts is not selected by FAST']);
    // A changed spec Playwright cannot discover on the tested head fails
    // closed; a removed spec is never listed (its removal needs FULL).
    expect(verify(fast([{ id: 'a@', title: 'title a', file: 'spec.ts', smoke: true }], ['gone.spec.ts']), one, 1).errors).toEqual([`changed spec gone.spec.ts was not discovered on ${identity.commit}`]);
    expect(verify(fast([{ id: 'a@', title: 'title a', file: 'spec.ts', smoke: true }], [], true), one, 1).errors).toEqual(['FAST for a presentation change selects no @presentation contract']);
    expect(verify(fast([{ id: 'a@', title: 'title a', file: 'spec.ts', smoke: true, presentation: true }], [], true), one, 1).errors).toEqual([]);
  });
  it('fails an empty inventory instead of treating zero tests as coverage', () => {
    expect(verify(inventory(), [shard(1, report()), shard(2, report())], 2).errors).toEqual(expect.arrayContaining(['the inventory discovered no browser tests']));
  });
});

describe('browser selections', () => {
  const found = (file: string, title: string, tags: string[] = []) => ({ id: `${file}:${title}@`, title: `${file} › ${title}`, file, tags, test: {} as JSONReportTest });
  const discovered = [found('smoke.spec.ts', 'boots', ['@smoke']), found('chat.spec.ts', 'sends'), found('chat.spec.ts', 'settles'), found('shell.spec.ts', 'frame'), found('other.spec.ts', 'x'),
    found('retry-presentation.spec.ts', 'en light 1440', ['@presentation']), found('retry-presentation.spec.ts', 'zh dark 390', ['@presentation'])];
  const identityOf = { commit: identity.commit, prepared: 'p' };
  it('FULL selects every discovered test and splits whole files over three shards', () => {
    const full = inventoryOf(identityOf, discovered, { selection: 'full', shards: [1, 2, 3], specs: [], presentation: false }, ['shell.spec.ts'], {});
    expect(full.shards).toHaveLength(3);
    expect(full.shards.every(files => files.length > 0)).toBe(true);
    expect(full.tests).toHaveLength(discovered.length);
    expect(full.discovered).toBe(discovered.length);
    expect(full.shards.flat().sort()).toEqual(['chat.spec.ts', 'other.spec.ts', 'retry-presentation.spec.ts', 'shell.spec.ts', 'smoke.spec.ts']);
  });
  it('FAST selects smoke tests, every test of a changed spec, and the presentation contracts only when Web presentation changed', () => {
    const fast = (presentation: boolean) => inventoryOf(identityOf, discovered, { selection: 'fast', shards: [1], specs: ['chat.spec.ts'], presentation }, ['shell.spec.ts'], {});
    expect(fast(false).shards).toEqual([['chat.spec.ts', 'smoke.spec.ts']]);
    expect(fast(false).tests.map(test => test.title)).toEqual(['smoke.spec.ts › boots', 'chat.spec.ts › sends', 'chat.spec.ts › settles']);
    expect(fast(false).tests.filter(test => test.smoke).map(test => test.title)).toEqual(['smoke.spec.ts › boots']);
    expect(fast(false).tests.map(test => test.file)).not.toContain('retry-presentation.spec.ts');
    expect(fast(true).shards[0]).toEqual(expect.arrayContaining(['shell.spec.ts', 'retry-presentation.spec.ts']));
    expect(fast(true).tests.filter(test => test.presentation).map(test => test.title)).toEqual(['retry-presentation.spec.ts › en light 1440', 'retry-presentation.spec.ts › zh dark 390']);
    expect(fast(true).tests.map(test => test.file)).not.toContain('other.spec.ts');
    expect(fast(true).presentation).toBe(true);
  });
  it('lists only the selected tests of a partly selected file', () => {
    const mixed = [found('smoke.spec.ts', 'boots', ['@smoke']), found('smoke.spec.ts', 'other')];
    const fast = inventoryOf(identityOf, mixed, { selection: 'fast', shards: [1], specs: [], presentation: false }, [], {});
    expect(fast.shards).toEqual([['smoke.spec.ts › boots']]);
  });
});

describe('presentation contracts in the discovered suite', () => {
  const discovered = cases(playwrightList());
  const identityOf = { commit: identity.commit, prepared: 'p' };
  const titles = (presentation: boolean) => inventoryOf(identityOf, discovered, { selection: 'fast', shards: presentation ? [1, 2] : [1], specs: [], presentation }, [], {}).tests.map(test => test.title);
  it.each([
    ['model-retry-presentation.spec.ts', 'retry notice active and settled'],
    ['compaction-summary.spec.ts', 'context summary card'],
  ])('%s covers both locales, themes and widths when presentation changed, and nothing otherwise', (file, title) => {
    const matrix = titles(true).filter(found => found.startsWith(`${file} › ${title}`));
    expect(matrix.map(found => found.slice(`${file} › ${title} `.length)).sort()).toEqual(
      ['en', 'zh'].flatMap(locale => ['dark', 'light'].flatMap(theme => [1440, 390].map(width => `${locale} ${theme} ${width}`))).sort());
    expect(titles(false).filter(found => found.startsWith(`${file} ›`))).toEqual([]);
  });
  it('keeps the mandatory smoke tests in every FAST selection and every test in FULL', () => {
    for (const presentation of [false, true]) expect(inventoryOf(identityOf, discovered, { selection: 'fast', shards: [1], specs: [], presentation }, [], {}).tests.some(test => test.smoke)).toBe(true);
    expect(inventoryOf(identityOf, discovered, { selection: 'full', shards: [1, 2, 3], specs: [], presentation: false }, [], {}).tests).toHaveLength(discovered.length);
  });
});

describe('shard assignment', () => {
  const tests = (counts: Record<string, number>) => Object.entries(counts).flatMap(([file, count]) => Array.from({ length: count }, () => ({ file })));
  it('places every file exactly once, heaviest first onto the lightest shard', () => {
    const shards = assign(tests({ 'a.spec.ts': 1, 'b.spec.ts': 1, 'c.spec.ts': 1, 'd.spec.ts': 1 }), { 'a.spec.ts': 60, 'b.spec.ts': 50, 'c.spec.ts': 40, 'd.spec.ts': 30 }, 2);
    expect(shards).toEqual([['a.spec.ts', 'd.spec.ts'], ['b.spec.ts', 'c.spec.ts']]);
    expect(shards.flat().sort()).toEqual(['a.spec.ts', 'b.spec.ts', 'c.spec.ts', 'd.spec.ts']);
  });
  it('weighs an unmeasured file by its test count at the measured mean, deterministically', () => {
    const input = tests({ 'measured.spec.ts': 2, 'new.spec.ts': 10, 'small.spec.ts': 1 });
    const shards = assign(input, { 'measured.spec.ts': 20, 'small.spec.ts': 10 }, 2);
    expect(shards).toEqual([['new.spec.ts'], ['measured.spec.ts', 'small.spec.ts']]);
    expect(assign([...input].reverse(), { 'measured.spec.ts': 20, 'small.spec.ts': 10 }, 2)).toEqual(shards);
  });
  it('weighs each test by its wall span until the next test of its run starts', () => {
    const result = (startTime: string, duration: number) => ({ workerIndex: 0, parallelIndex: 0, status: 'passed' as const, duration, error: undefined, errors: [], stdout: [], stderr: [], retry: 0, startTime, attachments: [], annotations: [] });
    const spec = (file: string, id: string, start: string, duration: number) => ({ id, title: 't', tags: [], ok: true, file, line: 1, column: 1, tests: [{ timeout: 1, annotations: [], expectedStatus: 'passed' as const, projectName: '', projectId: '', status: 'expected' as const, results: [result(start, duration)] }] });
    const suite = (file: string, specs: ReturnType<typeof spec>[]) => ({ title: file, file, line: 0, column: 0, specs });
    const report = { suites: [suite('b.spec.ts', [spec('b.spec.ts', '2', '2026-01-01T00:00:04.000Z', 3000)]), suite('a.spec.ts', [spec('a.spec.ts', '1', '2026-01-01T00:00:00.000Z', 1500)])] };
    expect(weightsOf([report])).toEqual({ 'a.spec.ts': 4, 'b.spec.ts': 3 });
    const again = { suites: [suite('a.spec.ts', [spec('a.spec.ts', '1', '2026-01-02T00:00:00.000Z', 2000)])] };
    expect(weightsOf([report, again])).toEqual({ 'a.spec.ts': 3, 'b.spec.ts': 3 });
  });
});

describe('prepared browser inputs', () => {
  const directories: string[] = [];
  afterEach(() => { for (const directory of directories.splice(0)) rmSync(directory, { recursive: true, force: true }); });
  function directory() { const path = mkdtempSync(join(tmpdir(), 'rustx-prepared-')); directories.push(path); return path; }
  function staged(): { stage: string; manifest: Manifest } {
    const stage = directory();
    const write = (file: string, content: string, executable = false) => {
      mkdirSync(dirname(join(stage, file)), { recursive: true });
      writeFileSync(join(stage, file), content);
      if (executable) chmodSync(join(stage, file), 0o755);
    };
    for (const file of EXECUTABLES) write(file, file, true);
    write('web-console/dist/index.html', '<html>');
    const manifest: Manifest = { schema: 1, identity, provenance: { rustc: '', environment: {} }, files: {} };
    manifest.files = Object.fromEntries([...EXECUTABLES, 'web-console/dist/index.html'].map(file => [file, record(join(stage, file))]));
    writeFileSync(join(stage, 'browser-prepared.json'), JSON.stringify(manifest));
    return { stage, manifest };
  }

  it('installs into a clean checkout and re-verifies the installed copy', () => {
    const { stage } = staged();
    const root = directory();
    install(stage, root, identity);
    expect(record(join(root, 'target/debug/workflow-renderer')).executable).toBe(true);
    expect(record(join(root, 'target/debug/rustx-execution-client')).executable).toBe(true);
    expect(check(root, identity).identity).toEqual(identity);
    writeFileSync(join(root, 'target/debug/rustx'), 'tampered');
    expect(() => check(root, identity)).toThrow('target/debug/rustx: content differs from the prepared checksum');
  });
  it('packages the protocol generator from the one default-feature dev build', () => {
    expect(CARGO_BUILD).toEqual(['build', '--workspace', '--bins', '--example', 'document_artifact_fixture', '--example', 'generate_app_server_protocol', '--locked']);
    expect(EXECUTABLES).toContain('target/debug/examples/generate_app_server_protocol');
    expect(nativeIdentity().cargo.command).toBe(identity.cargo.command);
  });
  it.each(['workflow-renderer', 'rustx-code-mode-worker', 'examples/generate_app_server_protocol'])('refuses a prepared artifact that omits %s', (name) => {
    const binary = `target/debug/${name}`;
    const missing = staged();
    rmSync(join(missing.stage, binary));
    expect(() => install(missing.stage, directory(), identity)).toThrow(`${binary}: missing`);
    const incomplete = staged();
    delete incomplete.manifest.files[binary];
    expect(fileErrors(incomplete.manifest, incomplete.stage)).toEqual([`${binary}: not a prepared executable`]);
  });
  it('refuses inputs prepared for another commit', () => {
    const { stage } = staged();
    expect(() => install(stage, directory(), { ...identity, commit: 'b'.repeat(40) })).toThrow(`identity.commit: prepared "${identity.commit}", required "${'b'.repeat(40)}"`);
  });
  it('refuses inputs prepared on another platform or under another build identity', () => {
    expect(identityErrors({ ...identity, platform: 'darwin', arch: 'arm64' }, identity)).toEqual(['identity.platform: prepared "darwin", required "linux"', 'identity.arch: prepared "arm64", required "x64"']);
    expect(identityErrors({ ...identity, cargo: { ...identity.cargo, features: 'all' as 'default' }, node: { ...identity.node, abi: '127' } }, identity)).toEqual(['identity.cargo.features: prepared "all", required "default"', 'identity.node.abi: prepared "127", required "137"']);
    const { stage } = staged();
    expect(() => install(stage, directory(), { ...identity, rust: '1.99.0' })).toThrow('identity.rust: prepared "1.100.0", required "1.99.0"');
  });
  it('refuses inputs built under another build configuration, and never builds under an override', () => {
    expect(identityErrors({ ...identity, build: 'overridden' as 'repository-defaults' }, identity)).toEqual(['identity.build: prepared "overridden", required "repository-defaults"']);
    expect(identityErrors({ ...identity, sources: { ...identity.sources, '.cargo/config.toml': 'absent' } }, identity)).toEqual(['identity.sources..cargo/config.toml: prepared "absent", required undefined']);
    expect(buildOverrides({ RUSTFLAGS: '-C opt-level=3', CARGO_PROFILE_DEV_DEBUG: '0', CARGO_BUILD_JOBS: '1', CARGO_INCREMENTAL: '0', VITE_API: 'x', NODE_ENV: 'development', PATH: '/bin' }))
      .toEqual(['CARGO_PROFILE_DEV_DEBUG', 'NODE_ENV', 'RUSTFLAGS', 'VITE_API']);
    expect(buildOverrides({ CARGO_BUILD_JOBS: '1', CARGO_INCREMENTAL: '0', CARGO_TERM_COLOR: 'always' })).toEqual([]);
  });
  it('refuses a missing manifest, a missing or altered file, a lost executable mode and an extra bundle file', () => {
    expect(() => install(directory(), directory(), identity)).toThrow('No prepared browser manifest');
    const missing = staged();
    rmSync(join(missing.stage, 'target/debug/bash-supervisor'));
    expect(() => install(missing.stage, directory(), identity)).toThrow('target/debug/bash-supervisor: missing');
    const altered = staged();
    writeFileSync(join(altered.stage, 'web-console/dist/index.html'), '<html>stale');
    chmodSync(join(altered.stage, 'target/debug/rustx'), 0o644);
    writeFileSync(join(altered.stage, 'web-console/dist/extra.js'), '');
    const errors = fileErrors(altered.manifest, altered.stage);
    expect(errors).toEqual(expect.arrayContaining(['web-console/dist/index.html: content differs from the prepared checksum', 'target/debug/rustx: executable mode differs', 'web-console/dist/extra.js: not part of the prepared bundle']));
    const incomplete = staged();
    delete incomplete.manifest.files['target/debug/interactive-supervisor'];
    expect(fileErrors(incomplete.manifest, incomplete.stage)).toEqual(['target/debug/interactive-supervisor: not a prepared executable']);
  });
  it('installs only the verified executables for a consumer without the Web toolchain', () => {
    const { stage } = staged();
    const root = directory();
    const { node: _node, pnpm: _pnpm, playwright: _playwright, ...native } = identity;
    installExecutables(stage, root, native);
    for (const file of EXECUTABLES) expect(record(join(root, file)).executable).toBe(true);
    expect(existsSync(join(root, 'web-console/dist/index.html'))).toBe(false);
    expect(existsSync(join(root, INSTALLED_MANIFEST))).toBe(false);
    expect(() => installExecutables(stage, root, native)).toThrow('target/debug/rustx: a build output already exists');
    expect(() => installExecutables(stage, directory(), { ...native, commit: 'b'.repeat(40) })).toThrow(`identity.commit: prepared "${identity.commit}", required "${'b'.repeat(40)}"`);
    const altered = staged();
    writeFileSync(join(altered.stage, 'web-console/dist/index.html'), '<html>stale');
    rmSync(join(altered.stage, 'target/debug/interactive-supervisor'));
    expect(() => installExecutables(altered.stage, directory(), native)).toThrow(/target\/debug\/interactive-supervisor: missing\nweb-console\/dist\/index.html: content differs/);
  });
  it('never overwrites an existing build output, and checks nothing without an installed manifest', () => {
    const { stage } = staged();
    const root = directory();
    mkdirSync(join(root, 'target/debug'), { recursive: true });
    writeFileSync(join(root, 'target/debug/rustx'), 'local build');
    expect(() => install(stage, root, identity)).toThrow('target/debug/rustx: a build output already exists');
    expect(() => check(directory(), identity)).toThrow(`${INSTALLED_MANIFEST} is absent`);
  });
});

