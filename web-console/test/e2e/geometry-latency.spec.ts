import { test, expect } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { instrument, resources, observeGeometryLatency } from './geometry-observation';

const origin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;
test.use({ connectOptions: { wsEndpoint: process.env.RUSTX_BROWSER_WS_ENDPOINT ?? '', exposeNetwork: process.env.RUSTX_GEOMETRY_DIRECT === '1' ? undefined : '<loopback>' } });
function distribution(values: number[]) {
  const samples = values.map(value => Math.round(value * 10) / 10), sorted = [...samples].sort((a, b) => a - b);
  expect(samples.length).toBeGreaterThanOrEqual(80);
  for (const value of samples) { expect(Number.isFinite(value)).toBe(true); expect(value).toBeGreaterThanOrEqual(0); }
  return { samples, p50: sorted[Math.ceil(sorted.length * .5) - 1], p95: sorted[Math.ceil(sorted.length * .95) - 1], max: sorted.at(-1)! };
}

for (const workload of ['stl-735000-vertices', 'cad-96-parts', 'stl-200mib']) test(`browser input and GPU-complete frame opportunity: ${workload}`, async ({ page }, info) => {
  await instrument(page);
  await page.goto(`${origin}/test/fixtures/geometry.html`);
  const source = workload === 'stl-200mib' ? await page.evaluate(() => (window as any).geometryContract.denseBox(591)) : undefined;
  if (workload === 'stl-735000-vertices') await page.evaluate(() => (window as any).geometryContract.grid(350));
  else if (!workload.startsWith('stl')) await page.evaluate(async () => {
    const response = await fetch('/test/fixtures/geometry/bracket-array.step');
    (window as any).geometryContract.replace('cube.step', [...new Uint8Array(await response.arrayBuffer())]);
  });
  await observeGeometryLatency(page);
  const name = workload.startsWith('stl') ? 'cube.stl' : 'cube.step';
  await page.getByRole('button', { name: `Preview ${name} in sidebar`, exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as any).geometryLatency.first), { timeout: 20_000 }).toBeGreaterThan(0);
  const canvas = page.locator('[data-geometry-format] canvas'), box = (await canvas.boundingBox())!;
  const browser = await canvas.evaluate((canvas: HTMLCanvasElement) => {
    const gl = canvas.getContext('webgl2')!, debug = gl.getExtension('WEBGL_debug_renderer_info');
    return { renderer: gl.getParameter(debug?.UNMASKED_RENDERER_WEBGL ?? gl.RENDERER), antialias: gl.getContextAttributes()!.antialias, userAgent: navigator.userAgent, dpr: devicePixelRatio };
  });
  const capture = async (button: 'left' | 'right') => {
    await page.evaluate(() => { (window as any).geometryLatency.samples = []; (window as any).geometryLatency.gpuSamples = []; (window as any).geometryLatency.stages = []; });
    for (let action = 0; action < 10; action++) {
      const x = box.x + box.width / 2, y = box.y + box.height / 2;
      await page.mouse.move(x, y); await page.mouse.down({ button });
      await page.mouse.move(x + 32, y + 12, { steps: 10 }); await page.mouse.up({ button });
    }
    await expect.poll(() => page.evaluate(() => (window as any).geometryLatency.pending)).toBe(0);
    const stages = await page.evaluate(() => (window as any).geometryLatency.stages as Record<string, number>[]);
    return { ...distribution(await page.evaluate(() => (window as any).geometryLatency.samples)), gpuComplete: distribution(await page.evaluate(() => (window as any).geometryLatency.gpuSamples)), stages: Object.fromEntries(['dispatch', 'submission', 'gpu', 'renderOpportunity'].map(key => [key, distribution(stages.map(stage => stage[key]))])) };
  };
  const orbit = await capture('left'), pan = await capture('right');
  expect(await page.evaluate(() => (window as any).geometryLatency.cancelled)).toBe(0);
  await expect(canvas).toHaveAttribute('data-geometry-quality', 'complete');
  await expect.poll(async () => (await resources(page)).workers).toBe(0);
  await expect(page.getByRole('button', { name: 'Model outlines', exact: true })).toHaveAttribute('aria-busy', 'false');
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  const idleDraws = await page.evaluate(async () => { const counter = (window as any).geometryDrawCalls, before = counter.calls; await new Promise(resolve => setTimeout(resolve, 1000)); return counter.calls - before; });
  expect(idleDraws).toBe(0);
  if (source) {
    const imports = await page.evaluate(() => (window as any).geometryImports as { triangles: number }[][]);
    expect(imports).toHaveLength(1); expect(imports[0].reduce((sum, mesh) => sum + mesh.triangles, 0)).toBe(source.triangles);
    expect(await page.evaluate(() => (window as any).geometryDrawCalls.lastModelTriangles)).toBe(source.triangles);
    await page.locator('[data-geometry-format]').screenshot({ path: info.outputPath('stl-200mib-complete.png') });
    await page.getByRole('button',{name:'View angle',exact:true}).click();await page.getByRole('menuitem',{name:'Reset view',exact:true}).click();
    await expect(canvas).toHaveAttribute('data-geometry-quality','complete');
    await canvas.evaluate(async(canvas:HTMLCanvasElement)=>{const gl=canvas.getContext('webgl2')!,fence=gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE,0)!;gl.flush();await new Promise<void>((resolve,reject)=>{const check=()=>{const status=gl.clientWaitSync(fence,0,0);if(status===gl.TIMEOUT_EXPIRED)setTimeout(check,1);else{gl.deleteSync(fence);status===gl.WAIT_FAILED?reject(new Error('Capture fence failed')):resolve();}};check();});});
    const frame=await canvas.boundingBox();await page.mouse.move(frame!.x+frame!.width/2,frame!.y+frame!.height/2);await page.mouse.down();await page.mouse.move(frame!.x+frame!.width/2+12,frame!.y+frame!.height/2+4,{steps:2});
    await expect.poll(()=>page.evaluate(()=>(window as any).geometryDrawCalls.lastModelTriangles)).toBeLessThan(source.triangles);
    await canvas.screenshot({path:info.outputPath('stl-200mib-moving.png')});await page.mouse.up();
    await expect.poll(()=>page.evaluate(()=>(window as any).geometryLatency.pending)).toBe(0);
    await expect(canvas).toHaveAttribute('data-geometry-quality','complete');
    await page.getByRole('button', { name: 'Section', exact: true }).click();
    await expect(canvas).toHaveAttribute('data-geometry-quality', 'complete');
    const sectionBox = (await canvas.boundingBox())!;
    const x = sectionBox.x + sectionBox.width / 2, y = sectionBox.y + sectionBox.height / 2;
    await page.mouse.move(x, y); await page.mouse.down({ button: 'middle' });
    await page.mouse.move(x + 32, y + 12, { steps: 4 });
    await expect.poll(() => page.evaluate(() => (window as any).geometryDrawCalls.lastModelTriangles)).toBeLessThan(source.triangles);
    await page.mouse.up({ button: 'middle' });
    await expect(canvas).toHaveAttribute('data-geometry-quality', 'complete');
    await expect.poll(() => page.evaluate(() => (window as any).geometryDrawCalls.lastModelTriangles)).toBe(source.triangles);
  }
  const result = { workload, source, idleDraws, browser, transport: process.env.RUSTX_GEOMETRY_DIRECT === '1' ? 'native-loopback' : 'Playwright-forwarded-loopback', firstFrameReadyMs: await page.evaluate(() => (window as any).geometryLatency.first), orbit, pan,
    firstModelOpportunityMs: await page.evaluate(() => (window as any).geometryLatency.firstModel),
    firstModelGpuReadyMs: await page.evaluate(() => (window as any).geometryLatency.firstModelGpuReady),
    firstGpuReadyMs: await page.evaluate(() => (window as any).geometryLatency.firstGpuReady),
    imports: await page.evaluate(() => ({ models: (window as any).geometryImports, timings: (window as any).geometryImportTimings })),
    mainPhases: await page.evaluate(() => performance.getEntriesByType('measure').filter(entry => entry.name.startsWith('geometry:')).map(entry => ({ name: entry.name, ms: entry.duration }))),
    drawCommands: await page.evaluate(() => ({ ...(window as any).geometryDrawCalls })),
    previews:await page.evaluate(()=>(window as any).geometryPreviewTimings),modelFrames:await page.evaluate(()=>(window as any).geometryModelFrames),
    targets: { firstDisplayMs: 200, interactionMaxMs: 50 }, method: 'Proxy: trusted browser pointer timestamp to the actual model-render microtask, GPU fence settlement, and next rAF rendering opportunity. This does not observe compositor/physical display presentation. Source modules cold in each context. Original whole-drag display harness is retained separately.' };
  await page.getByRole('button', { name: `Close preview ${name}`, exact: true }).click();
  await expect.poll(() => resources(page)).toEqual({ workers: 0, contexts: 0, buffers: 0, textures: 0, urls: 0 });
  writeFileSync(info.outputPath(`${workload}-latency.json`), JSON.stringify(result, null, 2));
  await info.attach(workload, { body: JSON.stringify(result, null, 2), contentType: 'application/json' });
  expect(result.firstModelGpuReadyMs).toBeGreaterThan(0);
  expect(result.firstModelOpportunityMs).toBeGreaterThanOrEqual(result.firstModelGpuReadyMs);
  if (process.env.RUSTX_GEOMETRY_BUDGET === '1') { expect.soft(result.firstFrameReadyMs).toBeLessThanOrEqual(200); expect.soft(orbit.max).toBeLessThan(50); expect.soft(pan.max).toBeLessThan(50); }
});
