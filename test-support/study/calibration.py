"""Verify individual calibration tests and collect the selected diagnostics."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys

from measure import BASE, COMBINED, digest, save

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from verification_faults import FAULTS, replay
from runtime import focus


def reference(out):
    root = out / 'tree'
    root.mkdir(parents=True)
    with subprocess.Popen(['git', 'archive', COMBINED], stdout=subprocess.PIPE) as archive:
        subprocess.run(['tar', '-xm', '-C', root], stdin=archive.stdout, check=True)
        assert archive.wait() == 0
    focus.KEEP.update(['src/local_runtime/config/tests.rs', 'src/model/adapter/sse.rs'])
    focus.focus(root)
    for fault in FAULTS:
        if fault.package == 'rustx':
            print(fault.name, replay(root, fault, out), flush=True)


def classify(fault, log):
    results = dict(re.findall(r'^test (\S+) \.\.\. (ok|FAILED)$', log, re.M))
    assert results and all(fault.tests in name for name in results), fault.name
    failed = 'FAILED' in results.values()
    if failed:
        assert 'test result: FAILED' in log and re.search(fault.failure, log), fault.name
    else:
        assert f'test result: ok. {len(results)} passed' in log
    return {'checks': results, 'detected': failed}


def collect(folder):
    observations = {}
    for fault in FAULTS:
        if fault.name in ('timeout', 'heartbeat'):
            selections = [('baseline', folder/'baseline'), ('reviewed', folder/'reference')]
        else:
            selections = [('baseline', folder/'frozen/run'), ('reviewed', folder/'combined/run')]
        arms = {}
        for arm, logs in selections:
            states = {}
            for state in ('clean', 'fault'):
                path = logs/f'{fault.name}.{state}.log'
                text = path.read_text()
                snippet = text[text.index('running '):]
                states[state] = dict(**classify(fault, snippet), log=snippet, sha256=digest(path))
            arms[arm] = states
        observations[fault.name] = arms
    return dict(original=BASE, reviewed=COMBINED, observations=observations)


def audit(data):
    assert data['original'] == BASE and data['reviewed'] == COMBINED
    for fault in FAULTS:
        for arm in ('baseline', 'reviewed'):
            states = data['observations'][fault.name][arm]
            for name, row in states.items():
                assert classify(fault, row['log']) == {k:row[k] for k in ('checks','detected')}
                expected = name=='fault' and fault.name!='header' and (fault.name!='stale' or arm=='reviewed')
                assert row['detected'] == expected, (fault.name, arm, name)
            assert states['clean']['checks'].keys() == states['fault']['checks'].keys()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--collect', type=Path)
    parser.add_argument('--reference', type=Path)
    args = parser.parse_args()
    if args.reference:
        reference(args.reference.resolve())
        sys.exit(0)
    path = HERE/'results/calibration.json'
    if args.collect:
        rows = collect(args.collect)
        audit(rows)
        save(path, rows)
    audit(json.loads(path.read_text()))
