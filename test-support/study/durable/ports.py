"""Extract the three production reversions and compile isolated port binaries."""
import difflib
import sys
from run import BASE, MAIN, FULL, HERE, WORK, DEATH, FIX, archive, build, command, git, inject


def patches():
    for case, path, first, end, replacement in [
        (366, 'src/runtime/conversation_runtime/bootstrap.rs',
         'ResumeDisposition::ContinueAdoptedTurn { goal } =>', '\n            _ => None,',
         'ResumeDisposition::ContinueAdoptedTurn { .. } => {\n                Some(AttemptProvenance::RecoveredContinuation)\n            }'),
        (672, 'src/local_runtime/configuration/application.rs',
         '            self.available.remove(directory);', '\n        } else {', ''),
        (671, 'src/app_server/connection/history.rs',
         '                    crate::runtime_client::trace_observation::with_immutable_history_cut(',
         '\n                },', None),
    ]:
        text = git('show', FULL+':'+path).decode()
        assert git('show', MAIN+':'+path).decode() == text
        start = text.index(first, text.index('fn publish_membership(') if case == 672 else 0)
        stop = text.index(end, start)
        if case == 672:
            start -= 1
        if case == 671:
            stop = start
            replacement = '''                    let source = store_cut.source_cut.as_ref().ok_or(RuntimeClientError::ReadCutExpired)?;
                    let current = store.observation_read_cut().map_err(RuntimeClientError::observation_store_error)?;
                    if source.read.mutation_revision != current.read.mutation_revision {
                        return Err(RuntimeClientError::ReadCutExpired);
                    }
'''
        bad = text[:start]+replacement+text[stop:]
        patch = ''.join(difflib.unified_diff(text.splitlines(True), bad.splitlines(True), 'a/'+path, 'b/'+path))
        (HERE / f'{case}.patch').write_text(patch)


def capture_adapter(root):
    # Publish the already-read snapshot to the parent before the child's assertion.
    child = root / DEATH / 'child.rs'
    key = '        assert_eq!(after.phase, GoalPhase::Paused);'
    assert child.read_text().count(key) == 1
    child.write_text(child.read_text().replace(key, '''        if std::env::var_os("STUDY_CAPTURE").is_some() {
            note(&format!("interrupted:{}", serde_json::to_string(&after).unwrap()));
            park_owning(child).await;
        }
''' + key))
    parent = root / DEATH / 'conformance.rs'
    key = '    process.wait_note("recovered-interrupt-proved");'
    assert parent.read_text().count(key) == 1
    parent.write_text(parent.read_text().replace(key, '''    if std::env::var_os("STUDY_CAPTURE").is_some() {
        let line = process.wait_note_prefixed("interrupted:");
        let snapshot: crate::goal::GoalSnapshot = serde_json::from_str(&line[12..]).unwrap();
        process.sigkill();
        crate::trace_observation("interrupt", snapshot);
        return;
    }
''' + key))


def ports():
    for suite in [FULL, BASE]:
        for fault in ([0, *FIX] if suite == FULL else [0, 366]):
            name = f'{suite}-{fault}'
            if sys.argv[1:] and name not in sys.argv[1:]:
                continue
            root = archive(FULL, name)
            if suite == BASE:
                for file in ['child.rs', 'conformance.rs']:
                    (root / DEATH / file).write_bytes(git('show', MAIN+':'+DEATH+file))
            if fault:
                _, rc = command(root, 'patch-'+name, ['git','apply',HERE / f'{fault}.patch'],
                                GIT_CEILING_DIRECTORIES=str(WORK))
                assert rc == 0
            for case in FIX:
                inject(root, case)
            if suite == FULL:
                capture_adapter(root)
            # Compile from a stable manifest path to reuse unchanged dependencies.
            common = WORK / (FULL+'-0')
            saved = {}
            if root != common:
                files = [DEATH+'child.rs', DEATH+'conformance.rs'] if suite == BASE else []
                if fault:
                    files.append((HERE/f'{fault}.patch').read_text().splitlines()[1][6:])
                for file in files:
                    dest = common/file
                    saved[dest] = dest.read_bytes()
                    dest.write_bytes((root/file).read_bytes())
            try:
                binary = build(common, name)
            finally:
                for dest, original in saved.items():
                    dest.write_bytes(original)
            for case in ([fault] if fault else FIX):
                command(root, f'qual-{name}-{case}', [binary, f'witness{case}', '--nocapture'])
            if not fault and suite == FULL:
                for package in ['rustx-durable','rustx-types']:
                    build(root, suite+'-'+package, package)


if __name__ == '__main__':
    patches()
    ports()
