#!/usr/bin/env python3
import json
import re
import statistics
import subprocess
import sys
from collections import defaultdict

samples = defaultdict(list)
for i in range(6):
    pair = list(zip(['baseline', 'preview'], sys.argv[1:3], strict=True))
    for version, exe in pair[::1 if i % 2 == 0 else -1]:
        output = subprocess.check_output([exe, 'summary_capture_reprices', '--nocapture', '--test-threads=1'], text=True)
        rows = [json.loads(s) for s in re.findall(r'SUMMARY_CAPTURE (\{.*\})', output)]
        assert len(rows) == 4 and '1 passed' in output, output
        for row in rows:
            samples[version, row['native'], row['limit']].append(row)
for native in (True, False):
    for limit in (5000, 30000):
        before = samples['baseline', native, limit][0]
        after = samples['preview', native, limit][0]
        assert after['argument_bytes'] == before['argument_bytes'] > 0
        for field in ('body_bytes', 'estimated', 'calls'):
            assert 0 < after[field] < before[field], field
for key, runs in samples.items():
    assert len(runs) == 6
    result = dict(runs[0])
    for field in result.keys() - {'prep_us', 'dispatch_us'}:
        assert all(r[field] == result[field] for r in runs), field
    for field in ['prep_us', 'dispatch_us', 'sum_us']:
        times = [r['prep_us'] + r['dispatch_us'] if field == 'sum_us' else r[field] for r in runs]
        result[field] = [min(times), statistics.median(times), max(times)]
    print(key[0], json.dumps(result))
