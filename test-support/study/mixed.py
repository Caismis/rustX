from pathlib import Path
import random
import re
import subprocess
import sys

from measure import COMBINED, digest, measure, save


def run(root, out):
    assert subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip() == COMBINED
    browser = root / 'web-console/test/e2e/client-properties.spec.ts'
    number = root / 'tui/test/number-wire.test.ts'
    originals = {p: p.read_text() for p in (browser, number)}
    for path, text in originals.items():
        assert subprocess.check_output(['git', 'show', f'{COMBINED}:{path.relative_to(root)}'], text=True) == text
    reviewed = Path(__file__).resolve().parents[2] / browser.relative_to(root)
    out.mkdir(parents=True)
    web = root / 'web-console'
    server = subprocess.Popen(['node', '--input-type=module', '-e',
        'import {chromium} from "@playwright/test"; const s=await chromium.launchServer();console.log(s.wsEndpoint())'],
        cwd=web, text=True, stdout=subprocess.PIPE)
    rng = random.Random(757)
    records = []
    try:
        endpoint = server.stdout.readline().strip()
        assert endpoint.startswith('ws://')
        env = dict(RUSTX_FC_SCALE='2', RUSTX_FC_SEED='757', RUSTX_BROWSER_WS_ENDPOINT=endpoint,
                   RUSTX_E2E_PREVIEW_PORT='27573', RUSTX_E2E_FIXTURE_PORT='27574', NO_COLOR='1')
        for rep in (1, 2):
            for arm in rng.sample(['all', 'fixed'], 2):
                omit = arm == 'fixed'
                label = f'{rep}-{arm}'
                data = out / f'{label}.inputs'
                env['STUDY_INPUTS'] = str(data)
                code = originals[number]
                if omit:
                    start = code.index('      ...await fc.sample(')
                    code = code[:start] + code[code.index('    ];', start):]
                number.write_text('import {appendFileSync} from "node:fs";\n' + code.replace(
                    '    const rows = execFileSync(', '    appendFileSync(process.env.STUDY_INPUTS!, input.join("\\n"));\n    const rows = execFileSync('))
                node = ['node', '--test', '--test-reporter=tap']
                if omit:
                    node.append('--test-skip-pattern=keeps keyboard selection and settlement identity')
                row, text = measure(root / 'tui', out, label + '-node',
                                    node + ['test/number-wire.test.ts', 'test/deliveries.test.ts'], **env)
                assert row['exit'] == 0, text[-1800:]
                row['checks'] = re.findall(r'^\s*ok \d+ - (.*?)$', text, re.M)
                row['inputSha256'] = digest(data)
                row['numbers'] = len(data.read_text().splitlines())
                assert row['checks'] and row['numbers'] == (33 if omit else 545)
                records.append(row)
                code = reviewed.read_text()
                if omit:
                    code = code.replace('...await fc.sample(fc.integer({min:390,max:1600}), propertyRuns(2))', '')
                browser.write_text('import {appendFileSync} from "node:fs";\n' + code.replace(
                    '    await page.setViewportSize(', '    appendFileSync(process.env.STUDY_INPUTS!+".widths", `${width}\\n`);\n    await page.setViewportSize('))
                cmd = ['pnpm', 'exec', 'playwright', 'test', 'client-properties', '--reporter=list']
                if omit:
                    cmd.extend(['--grep-invert', 'generated chat turns'])
                row, text = measure(web, out, label + '-browser', cmd, **env)
                assert row['exit'] == 0, text[-1800:]
                row['checks'] = re.findall(r'client-properties\.spec\.ts:\d+:\d+ › (.+?) \(', text)
                row['source'] = digest(reviewed)
                row['widths'] = Path(str(data)+'.widths').read_text().splitlines()
                assert len(row['checks']) == (2 if omit else 3) and '390' in row['widths']
                records.append(row)
                save(out / 'mixed.json', records)
            assert (out / f'{rep}-all.inputs').read_text().splitlines()[:33] == (out / f'{rep}-fixed.inputs').read_text().splitlines()
    finally:
        for path, text in originals.items():
            path.write_text(text)
        server.terminate()
        server.wait(timeout=30)


if __name__ == '__main__':
    run(*(Path(p).resolve() for p in sys.argv[1:]))
