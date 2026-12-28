"""Pack complete command records and logs. Fail on changed or missing log bytes."""
import gzip
import hashlib
import json
import platform
import subprocess
from pathlib import Path
import os
from inputs import digest, inputs
from run import BASE, MAIN, FULL, HERE, WORK, FIX, git, sha, toolchain


def tool(root, *args):
    return subprocess.check_output(args, cwd=root, stderr=subprocess.STDOUT, text=True,
                                   env={**os.environ, **toolchain(root)}).strip()


def file_sha(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def pack():
    records = []
    for path in WORK.glob('*.json'):
        row = json.loads(path.read_text())
        if not isinstance(row, dict) or 'log' not in row:
            continue
        raw = path.with_suffix('.log').read_bytes()
        assert sha(raw) == row['log'], path
        row['output'] = raw.decode()
        records.append(row)
    records.sort(key=lambda r:r['start'])
    logs = set()
    with gzip.open(HERE/'commands.jsonl.gz','wt',encoding='utf-8') as output:
        for row in records:
            if row['log'] in logs:
                row = {k:v for k,v in row.items() if k!='output'}
            logs.add(row['log'])
            output.write(json.dumps(row,separators=(',',':'))+'\n')
    revisions = [BASE,MAIN,FULL,*FIX.values(),*(f+'^' for f in FIX.values())]
    sources = {r:dict(commit=git('rev-parse',r).decode().strip(), lock=sha(git('show',r+':Cargo.lock'))) for r in revisions}
    artifacts = {str(p.relative_to(WORK)):file_sha(p) for root in [WORK, WORK/'december']
                 for p in root.iterdir() if p.is_file() and not p.is_symlink() and
                 (p.suffix == '.bin' or p.name in ['rustx-execution-client','bash-supervisor',
                                                  'interactive-supervisor','rustx-code-mode-worker'])}
    files = {p.name:file_sha(p) for p in HERE.iterdir() if p.suffix in {'.rs','.py','.patch','.md','.gz'}}
    tools = {p.name:[tool(p,'cargo','-V'),tool(p,'rustc','-Vv')]
             for p in WORK.iterdir() if (p/'Cargo.toml').is_file() and
             (p.name.startswith('h') or p.name == FULL+'-0')}
    production = {}
    paired_sources = {}
    for fault in (0,*FIX):
        roots = [WORK/f'{FULL}-{fault}']
        if fault in [0,366]:
            roots.append(WORK/f'{BASE}-{fault}')
        for root in roots:
            paths = [root/'Cargo.toml',root/'Cargo.lock',root/'build.rs']
            for folder in ('src','crates'):
                paths.extend((root/folder).rglob('*'))
            paired_sources[root.name] = digest({str(p.relative_to(root)):file_sha(p) for p in paths if p.is_file()})
        assert len({paired_sources[root.name] for root in roots}) == 1
        digests = {}
        for patch in HERE.glob('*.patch'):
            relative = patch.read_text().splitlines()[1].removeprefix('+++ b/')
            actual = {file_sha(root/relative) for root in roots}
            assert len(actual)==1
            digests[relative] = actual.pop()
            assert (digests[relative] != sha(git('show', FULL+':'+relative))) == (int(patch.stem)==fault)
        production[fault] = digests
    for relative in ['tests/scripted/app_server/protocol/history.rs', 'tests/scripted/app_server/configuration/plugins.rs',
                     'tests/scripted/app_server/configuration/automatic_commit.rs', 'tests/scripted/extensions/mod.rs',
                     'src/runtime_client/trace_observation.rs','crates/rustx-durable/src/recovery.rs']:
        assert git('show',MAIN+':'+relative)==git('show',FULL+':'+relative)
    metadata = dict(sources=sources, production=production, paired_sources=paired_sources, files=files, binaries=artifacts, host=platform.platform(),
                    rust=tools, python=platform.python_version(), java=tool(WORK,'java','-version'),
                    tlc=file_sha(Path(os.environ['TLC_JAR']).expanduser()), jobs=3, test_debug=0,
                    timeout_s=1200, seed=757, schedule=json.loads((WORK/'order.json').read_text()))
    prior = json.loads((HERE/'prior.json').read_text())
    files['prior.json'] = file_sha(HERE/'prior.json')
    current = inputs(FULL, MAIN, records, metadata)
    metadata['inputs'] = current
    metadata['changed'] = {key: prior[key] != value for key,value in current.items() if key != 'inventory'}
    metadata['matching_historical_binaries'] = [name for name,digest in prior['binaries'].items()
                                                if artifacts[name] == digest]
    (HERE/'manifest.json').write_text(json.dumps(metadata,indent=2)+'\n')
    return records


if __name__ == '__main__':
    pack()
