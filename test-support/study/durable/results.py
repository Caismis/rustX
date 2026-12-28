"""Check exact libtest IDs and matching failures in both repetitions."""
import gzip
import json
import re
from run import BASE, FULL, FIX, HERE, sha
from score import HOLD, GOAL, select

MATCH = {366: ('goal350_', 'left: Active\n right: Paused'),
         671: ('durable_trace_reads_', 'Some(ReadCutExpired)'),
         672: ('new_session_does_not_prepare_', 'left: true\n right: false')}
QUAL = {366: 'interrupt authority', 671: 'Integer(46800)', 672: 'left: [true, true]'}


def summarize(records):
    rows = {r['name']:r for r in records}
    result = {'attempted':list(FIX), 'qualified':{}, 'modes':{}, 'trace':[]}
    for case, rev in FIX.items():
        pairs = [('h'+str(case)+'-'+rev, '^', ''), (FULL+'-', str(case)+'-'+str(case), '0-'+str(case))]
        if case == 366:
            pairs.append((BASE+'-', '366-366', '0-366'))
        checks = []
        for stem, bad, clean in pairs:
            a, b = [rows['qual-'+stem+suffix] for suffix in (bad, clean)]
            if case == 672 and stem.startswith('h'):
                parents = [a] + [rows[f'repeat{i}-672-parent'] for i in range(2,11)]
                fixes = [b] + [rows[f'repeat{i}-672-fix'] for i in range(2,11)]
                def status(row):
                    if row['rc']==101 and QUAL[case] in row['output'] and 'right: [true, false]' in row['output']:
                        return 'disabled plugin loaded'
                    if row['rc']==0 and '1 passed;' in row['output']:
                        return 'pass'
                    return 'unexpected'
                observed = {side: list(map(status, runs)) for side,runs in [('parent',parents), ('fix',fixes)]}
                violations = observed['parent'].count('disabled plugin loaded')
                observed['parent_violations'] = violations
                observed['intermittent'] = 0 < violations < len(parents)
                result['historical_672'] = observed
                checks.append(violations > 0 and 'unexpected' not in observed['parent']
                              and set(observed['fix']) == {'pass'})
                continue
            checks.append(a['rc']==101 and QUAL[case] in a['output']
                          and (case == 672 or MATCH[case][1] in a['output'])
                          and b['rc']==0 and '1 passed;' in b['output'])
        result['qualified'][case] = all(checks)
    for mode in ['retention','discovery']:
        counts = dict.fromkeys('ABCD?',0)
        details = {}
        for case in FIX:
            outcomes = []
            for suite in [BASE,FULL]:
                inventory = None
                detections = []
                gaps = []
                for rep in (1,2):
                    for state in (0,case):
                        prefix = f's{rep}-{case}-{mode}-{suite}-{state}-'
                        ids, failed = [], []
                        root = f'{suite if case==366 else FULL}-{state}'
                        units = [root] + ([FULL+'-rustx-durable',FULL+'-rustx-types'] if case==366 else [])
                        expected = []
                        for unit in units:
                            listing = rows['list-'+unit]
                            assert listing['rc']==0
                            tests = [line[:-6] for line in listing['output'].splitlines() if line.endswith(': test')]
                            expected.extend(select(tests, case, mode, suite))
                        for name,row in rows.items():
                            if not name.startswith(prefix) or name.endswith(('-native','-all','-omit')):
                                continue
                            tests = row['argv'][2:-1]
                            ran = re.findall(r'^test (\S+) \.\.\. (ok|FAILED|ignored)',row['output'],re.M)
                            ids.extend(tests)
                            if sorted(tests) != sorted(t for t,_ in ran) or any(s=='ignored' for _,s in ran):
                                gaps.append(name+' incomplete')
                            if row['rc']:
                                errors = [t for t,s in ran if s=='FAILED']
                                key, signature = MATCH[case]
                                reports = dict(re.findall(r'^---- (\S+) stdout ----\n(.*?)(?=^---- \S+ stdout ----|^failures:|\Z)',
                                                          row['output'], re.M | re.S))
                                if not state or not errors or row['rc'] != 101 or any(
                                        key not in test or signature not in reports.get(test, '') for test in errors):
                                    gaps.append(name+' unexpected failure')
                                failed.extend(errors)
                        if sorted(ids) != sorted(expected):
                            gaps.append(prefix+' missing or extra checks')
                        if not ids or any('witness' in t or (mode=='discovery' and HOLD.search(t)) for t in ids):
                            gaps.append(prefix+' invalid selection')
                        if inventory is None:
                            inventory = sorted(ids)
                        if inventory != sorted(ids):
                            gaps.append(prefix+' changed inventory')
                        if state:
                            detections.append(sorted(failed))
                if detections[0]!=detections[1]:
                    gaps.append('conflicting repetitions')
                if not result['qualified'][case]:
                    gaps.append('unqualified')
                outcomes.append(None if gaps else bool(detections[0]))
                details.setdefault(case,{})[suite] = dict(n=len(inventory), failures=detections, gaps=gaps)
            grade = {(True,True):'A',(True,False):'B',(False,True):'C',(False,False):'D'}.get(tuple(outcomes),'?')
            details[case]['class'] = grade
            counts[grade]+=1
        a,b,c,d = [counts[k] for k in 'ABCD']
        result['modes'][mode] = dict(counts=counts, cases=details, retention=[a,a+b] if a+b else None,
                                    detection=[a+c,a+b+c+d] if a+b+c+d else None)
    for rep in (1,2):
        for state in (0,366):
            prefix = f's{rep}-366-retention-{FULL}-{state}-'
            native,all_checks,omit = [rows.get(prefix+suffix) for suffix in ['native','all','omit']]
            if not all([native, all_checks, omit]):
                result['trace'].append(dict(rep=rep,state=state,status='missing'))
                continue
            assert native['rc']==omit['rc']==0 and native['output'].count('TLC_OBS ')==6
            if state:
                assert all_checks['rc'] == 1 and 'first unmatched prefix 6' in all_checks['output']
                assert all_checks['output'].strip().endswith('foreign interruption')
            else:
                assert not all_checks['rc'] and 'matched 6, negative control rejected at 2' in all_checks['output']
            assert all_checks['argv'][3:]==omit['argv'][3:]
            assert all_checks['output'].splitlines()[:2] == ['native '+all_checks['argv'][-1],'compare GoalLifecycle']
            assert omit['output'].splitlines()==['native '+omit['argv'][-1]] and GOAL in omit['output']
            result['trace'].append(dict(rep=rep,state=state,capture=native['log'],all_rc=all_checks['rc'],omit_rc=omit['rc'],
                                        diagnostic=all_checks['output'].strip().splitlines()[-1]))
    return result


if __name__ == '__main__':
    logs = {}
    records = []
    with gzip.open(HERE/'commands.jsonl.gz','rt') as stream:
        for line in stream:
            row = json.loads(line)
            if 'output' in row:
                assert sha(row['output'].encode()) == row['log']
                logs[row['log']] = row['output']
            row['output'] = logs[row['log']]
            records.append(row)
    manifest = json.loads((HERE/'manifest.json').read_text())
    for name,digest in manifest['files'].items():
        assert sha((HERE/name).read_bytes()) == digest, name
    schedule = manifest['schedule']
    observed = [r['name'] for r in records if re.match(r'^s[12]-.*-\d+$',r['name'])]
    assert observed == [f's{rep}-{case}-{mode}-{suite}-{state}-{state}'
                        for rep,case,mode,suite,state in schedule]
    summary = summarize(records)
    (HERE/'results.json').write_text(json.dumps(summary,indent=2)+'\n')
