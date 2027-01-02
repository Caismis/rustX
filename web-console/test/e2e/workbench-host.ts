import { nativeHelper } from './native-binary';
/** Browser fixture uses real Host filesystem and PTY; only native cwd lookup is controlled. */
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, rmSync, copyFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { Plugin } from 'vite';
import { FixtureWorkspaceHost } from '../fixture-workspace-host.ts';
import { workspaceHandler } from '../../host/http.ts';
import { PNG } from 'pngjs';
import { stepRootCases } from '../geometry-step-fixtures.ts';
export function workbenchFixture(): Plugin {
  return { name: 'workbench-fixture', configureServer(server) {
    const root = mkdtempSync(join(tmpdir(), 'rustx-workbench-browser-')); mkdirSync(join(root, 'src')); writeFileSync(join(root, 'src/hello.txt'), 'Workspace preview works.');
    const otherRoot = mkdtempSync(join(tmpdir(), 'rustx-workbench-other-'));
    writeFileSync(join(otherRoot, 'other.txt'), 'Other workspace.');
    writeFileSync(join(root, 'src/test.py'), 'def greet(name):\n    return "Hello, " + name\n\n' + '# long line ' + 'source '.repeat(120) + '\n');
    writeFileSync(join(root, 'src/file10.txt'), 'ten'); writeFileSync(join(root, 'src/file2.txt'), 'two');
    mkdirSync(join(root, 'docs'));
    writeFileSync(join(root, 'docs/モルガン_解説.md'), '# モルガン 解説\n\n**Rendered file reference**');
    writeFileSync(join(root, 'lines.py'), Array.from({length: 6200}, (_, i) => `# line ${i + 1}`).join('\n'));
    writeFileSync(join(root, 'docs/guide.md'), '---\ntitle: Sidebar documentation\nauthor: Example\n---\n# Rendered document\n\n| Feature | Status |\n| --- | --- |\n| Markdown | Ready |\n\n**Bold text** and $x^2$.\n\n![diagram](diagram.png)\n\n[Read source](../src/test.py)\n');
    const diagram = new PNG({ width: 800, height: 300 });
    for (let at = 0; at < diagram.data.length; at += 4) { diagram.data[at] = 66; diagram.data[at + 1] = 133; diagram.data[at + 2] = 244; diagram.data[at + 3] = 255; }
    writeFileSync(join(root, 'docs/diagram.png'), PNG.sync.write(diagram));
    writeFileSync(join(root, 'docs/diagram.svg'), '<svg xmlns="http://www.w3.org/2000/svg" width="800" height="300"><rect width="800" height="300" fill="#4285f4"/><script>throw Error("SVG script ran")</script><image href="https://svg.invalid/external.png" width="50" height="50"/></svg>');
    writeFileSync(join(root, 'docs/page.html'), '<!doctype html><style>h1{color:rgb(200,0,0)}</style><h1>HTML document</h1><script>parent.postMessage("unexpected-script", "*")</script>');
    writeFileSync(join(root, 'docs/interactive.html'), '<!doctype html><link rel="stylesheet" href="counter.css?v=1"><button id="counter">Count 0</button><output id="boundary"></output><script src="counter.js?v=1"></script>');
    writeFileSync(join(root, 'docs/counter.css'), '#counter{color:rgb(12,34,56)}');
    writeFileSync(join(root, 'docs/counter.js'), 'let n=0;counter.onclick=()=>counter.textContent="Count "+(++n);try{parent.localStorage.getItem("secret");boundary.textContent="exposed"}catch{boundary.textContent="isolated"}');
    writeFileSync(join(root, 'docs/table.csv'), 'Name,Amount\nApples,12\nPears,8\n');
    for (const name of ['sample.pdf','sample.xlsx','linked.docx','linked.pptx','slides.pptx']) copyFileSync(new URL(`../fixtures/documents/${name}`,import.meta.url),join(root,'docs',name));
    const executable = process.env.RUSTX_NATIVE_STEP_EXECUTABLE;
    if (executable) {
      const cube = readFileSync(new URL('../fixtures/geometry/cube.step', import.meta.url), 'utf8');
      writeFileSync(join(root, 'cube.step'), cube);
      copyFileSync(new URL('../fixtures/geometry/cube-inch.step', import.meta.url), join(root, 'inch.stp'));
      writeFileSync(join(root, 'malformed.step'), 'malformed');
      const roots = stepRootCases(cube);
      writeFileSync(join(root, 'external.step'), roots.external);
      writeFileSync(join(root, 'partial-model.step'), roots.partial);
      writeFileSync(join(root, 'empty-wire.step'), roots.emptyWire);
    }
    const host = new FixtureWorkspaceHost({ registrations: [{ id: 'A', cwd: root, displayName: 'Workspace A' }, { id: 'B', cwd: otherRoot, displayName: 'Workspace B' }], endpoint: 'ws://localhost:8080', metadataFile: join(root, 'registry.json'), nativeFilesystem: 'shared', terminalSupervisor: nativeHelper('interactive-supervisor'), transportToken: 'fixture', stepPreviewConverter: executable ? { executable, threads: 1 } : undefined }, undefined, async (_endpoint, _token, target) => { if (!['A', 'pty', 'shell'].includes(target.session_id) || target.active_node !== `node-${target.session_id}`) throw new Error('Wrong native Session'); return { cwd: root, ownershipGeneration: '1' }; }, async () => async () => {});
    const handler = workspaceHandler(host);
    server.middlewares.use('/product-host/workbench-fixture', (request, response, next) => { request.url = '/product-host' + request.url; void handler(request, response, next); });
    server.httpServer?.on('close', () => { void host.close().then(() => { for (const path of [root, otherRoot]) rmSync(path, { recursive: true, force: true }); }); });
  } };
}
