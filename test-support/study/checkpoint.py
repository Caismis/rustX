from pathlib import Path
import random
import re
import subprocess
import sys

from measure import BASE, COMBINED, digest, measure, save

FIX = 'f4f9f4b803ba3f1a0cad2ee5a6ec2b4aad7697f8'
PARENT = '549f72d7f10eb87fdc489297486e5c7d45092b7d'
TESTS = 'crates/rustx-durable/src/sqlite/observation_checkpoint_tests.rs'
ALWAYS = ['checkpoint_head_preserves_cut_bound_and_source_error_order',
          'checkpoint_head_keeps_one_wal_snapshot_across_concurrent_source_changes']
REGRESSION = ['assistant_message_size_boundary_keeps_body_renderable',
              'dropped_inline_blocks_advertise_an_unloaded_blocks_frontier']
WITNESS = '''
#[test]
fn study_header_has_retrievable_blocks() {
    for length in [13_000, 15_500] {
        let db = store();
        db.initialize(&[]).unwrap();
        let attempt = response_start(&db, "study");
        let message = boundary_message("study", length);
        commit_boundary_message(&db, &attempt, &message);
        response_complete(&db, &attempt);
        let bytes: Vec<u8> = db.lock().unwrap().query_row(
            "SELECT header_json FROM entries WHERE message_ordinal = 1", [], |row| row.get(0),
        ).unwrap();
        let item: MessageHeader = serde_json::from_slice(&bytes).unwrap();
        let paged = item.collections.iter().any(|f| f.domain == "messages.ledger:1.blocks"
            && f.total == 2 && f.loaded == 0 && f.next_offset == Some(0));
        assert!(item.display.is_some() || paged, "unreachable body at {length}");
    }
}
'''


def run(out):
    out.mkdir(parents=True)
    rng = random.Random(757)
    records = []
    env = dict(CARGO_TARGET_DIR=str(out / 'target'))
    binaries = {}
    for production in [FIX, PARENT]:
        tree = out / production
        tree.mkdir()
        with subprocess.Popen(['git', 'archive', production], stdout=subprocess.PIPE) as archive:
            subprocess.run(['tar', '-xm', '-C', tree], stdin=archive.stdout, check=True)
            assert archive.wait() == 0
        for suite in ['witness', BASE, COMBINED]:
            name = f'{production[:9]}-{suite[:9]}'
            tests = tree / TESTS
            text = subprocess.check_output(['git', 'show', f'{BASE if suite == "witness" else suite}:{TESTS}'], text=True)
            tests.write_text(text + (WITNESS if suite == 'witness' else ''))
            setup, log = measure(tree, out, name, ['cargo', 'test', '--locked', '-p', 'rustx-durable',
                                 '--lib', '--no-run', '--message-format=json'], **env)
            if setup['exit']:
                raise RuntimeError(log[-1500:])
            harness, = [j['executable'] for j in (json_line(line) for line in log.splitlines())
                        if j.get('executable') and j['target']['name'] == 'rustx_durable']
            binary = out / name
            binary.hardlink_to(harness)
            binaries[production, suite] = binary
            setup.update(production=production, suite=suite, lock=digest(tree / 'Cargo.lock'),
                         suiteSha256=digest(tests), binary=digest(binary))
            records.append(setup)
    for mode in ['qualify', 'retention', 'discovery']:
        ids = ['study_header_has_retrievable_blocks'] if mode == 'qualify' else ALWAYS.copy()
        if mode == 'retention':
            ids.extend(REGRESSION)
        for rep in (1, 2):
            cells = [(prod, suite) for prod, suite in binaries if (mode == 'qualify') == (suite == 'witness')]
            rng.shuffle(cells)
            for production, suite in cells:
                binary = binaries[production, suite]
                row, log = measure(out / production, out, f'{binary.name}-{mode}-{rep}',
                                   [binary, '--test-threads=1', *ids])
                row['command'][0] = binary.name
                results = dict(re.findall(r'^test (\S+) \.\.\. (ok|FAILED)$', log, re.M))
                assert sorted(key.split('::')[-1] for key in results) == sorted(ids), log[-1000:]
                evidence = re.findall(r'^\d+: (?:raw header dropped display|prepared head captured).*$', log, re.M)
                if mode == 'qualify':
                    evidence = re.findall(r'unreachable body at 15500', log)
                failures = [k.split('::')[-1] for k, v in results.items() if v == 'FAILED']
                row.update(production=production, suite=suite, mode=mode, repetition=rep,
                           results=results, diagnostics=evidence)
                records.append(row)
                save(out / 'checkpoint.json', records)
                if mode == 'qualify' and production == PARENT:
                    assert failures == ids and evidence
                elif failures:
                    assert production == PARENT and mode == 'retention' and evidence and set(failures) <= set(REGRESSION)
                else:
                    assert row['exit'] == 0


def json_line(line):
    import json
    return json.loads(line) if line.startswith('{') else {}


if __name__ == '__main__':
    run(Path(sys.argv[1]).resolve())
