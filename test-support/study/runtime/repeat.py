"""Repeat the saved #682 discovery selection outside the scored schedule."""
import json
from collections import Counter

from score import BASE, HERE, OUT, command, evaluate, save, sha


def repeat():
    data = json.loads((HERE/'682.json').read_text())
    ids = data['inventory']['discovery-combined']
    assert ids == data['inventory']['discovery-baseline']
    rows = []
    for side in ['fault', 'clean']:
        key = '682-discovery-' + side
        assert sha(OUT/key) == data['builds'][key]['binary']
    for i in range(100):
        for side in (['fault', 'clean'] if i % 2 == 0 else ['clean', 'fault']):
            key = '682-discovery-' + side
            row, text = command(f'diagnostic-{i+1}-{side}', OUT/BASE,
                                [OUT/key, '--exact', '--test-threads=1', *ids])
            verdict, actual = evaluate(text, row['exit'], ids)
            row.pop('argv')
            row.update(binary=key, verdict=verdict, actual_count=len(actual),
                       failed=[n for n,v in actual.items() if v == 'FAILED'])
            rows.append(row)
    save(OUT/'diagnostic.json', rows)
    print(Counter((r['binary'],r['verdict']) for r in rows))


if __name__ == '__main__':
    repeat()
