"""Trace native callbacks and drains in a separate discovery build."""
import json
from ports import prior_watch, replace_once
from run import BASE, HERE, OUT, WATCH, build, command, git, save, source, witness
from hashlib import sha256


data = json.loads((HERE/'682.json').read_text())
name = next(n for n in data['inventory']['discovery-combined'] if 'real_native_watcher' in n)
text = witness('682', prior_watch(source(BASE, WATCH)))
assert sha256(text.encode()).hexdigest() == data['builds']['682-discovery-clean']['files'][WATCH]
text = replace_once(text, '        let should_wake = match event {',
                    '        eprintln!("callback {event:?}");\n        let should_wake = match event {')
text = replace_once(text, '        ConfigWatchReply::Drained(batch)\n    }',
                    '        eprintln!("drain {batch:?}");\n        ConfigWatchReply::Drained(batch)\n    }')
ref = git('rev-parse', BASE)
build('trace', ref, True, {WATCH:text})
rows = []
for i in range(100):
    row, log = command(f'trace-{i+1}', OUT/ref, [OUT/'trace', '--exact', '--test-threads=1', name, '--nocapture'])
    rows.append(row)
save(OUT/'traces.json', rows)
