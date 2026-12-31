"""Common-tree ports. Run after run.py history, before score.py."""
from difflib import unified_diff

from run import BASE, HEAD, HERE, MCP, CAT, WATCH, CHILD, BOUNDARY, RACE, build, git, source, witness

UPSTREAM = '32626e8ef'


def replace_once(text, old, new):
    assert text.count(old) == 1
    return text.replace(old, new)


def fault(pr, name, before, after):
    text = source(BASE, name)
    patched = replace_once(text, before, after)
    diff = unified_diff(text.splitlines(True), patched.splitlines(True), 'a/'+name, 'b/'+name)
    assert (HERE/f'{pr}.patch').read_text() == ''.join(diff)
    return patched


def prior_child(child, boundary):
    start = child.index('        let events = runtime', child.index('fn assert_cancelled_before_request'))
    child = child[:start] + child[child.index('    }\n\n    #[tokio::test', start):]
    end = boundary.index('    assert_eq!(\n        terminal_publications', boundary.index("the child's durable cancellation"))
    start = boundary.rindex('    assert_eq!(', 0, boundary.index("the child's durable cancellation"))
    boundary = boundary[:start] + boundary[end:]
    start = boundary.index('        let child_events = journal', boundary.index('async fn '+RACE))
    end = boundary.index('        assert_eq!(\n            terminal_publications', start)
    return child, boundary[:start] + boundary[end:]


def prior_watch(text):
    # Compare the old two-field projection on both sides of each assertion.
    start = text.index('    #[test]\n    fn failed_rebind')
    end = text.index('    #[test]\n    fn teardown_on_unsubscribe', start)
    text = text[:start] + text[end:]
    before, tests = text.split('mod tests {')
    tests = tests.replace('watcher.drain(&ctx', 'prior(watcher.drain(&ctx')
    for suffix in ['', '_a', '_b']:
        prefix = 'prior(watcher.drain(&ctx'+suffix+')'
        tests = tests.replace(prefix, prefix+')')
    return before + '''mod tests {
    fn prior(mut reply: ConfigWatchReply) -> ConfigWatchReply {
        if let ConfigWatchReply::Drained(batch) = &mut reply { batch.coverage_lost = false; }
        reply
    }
''' + tests.replace('coverage_lost: true,', 'coverage_lost: false,')


def catalog():
    paths = [WATCH, CHILD, BOUNDARY, MCP, CAT]
    assert git('diff', '--name-only', UPSTREAM, HEAD, '--', *paths) == CAT
    delta = git('diff', '--no-color', '-U0', UPSTREAM, HEAD, '--', CAT).splitlines()[5:]
    assert len(delta) == 40 and all(line.startswith('+') for line in delta)
    addition = ''.join(line[1:] + '\n' for line in delta)
    anchor = '#[tokio::test]\nasync fn acquired_catalog_waiters_share_one_complete_live_discovery()'
    return replace_once(source(BASE, CAT), anchor, addition + anchor)


def prepare(build=build):
    combined = catalog()
    watch = fault('682', WATCH,
                  '''                        if !self.installed.contains_key(path) && mode == RecursiveMode::Recursive {
                            should_wake |= self.rollback_partial_recursive_watch(path);
                        }
''', '')
    child = fault('158', CHILD, 'let delivered = runtime.cancel_current_or_next_attempt(reason).is_some();',
                  'let delivered = runtime.cancel_current_or_next_attempt(crate::runtime::types::CancellationReason::UserRequested).is_some();')
    mcp = fault('690', MCP, 'Self::close_retired(&mut state).await?;',
                '''if let Some(closing) = state.retiring.as_mut() {
            let _ = closing.await;
            state.retiring = None;
        }''')
    for mode in ['retention', 'discovery']:
        for side, text in [('clean', source(BASE, WATCH)), ('fault', watch)]:
            if mode == 'discovery':
                text = prior_watch(text)
            build(f'682-{mode}-{side}', BASE, True, {WATCH:witness('682', text)})
    # Both arms use the union binary. The baseline excludes the single added test by ID.
    for key in ['clean', '690', '158', '158-prior', 'clean-prior']:
        boundary = source(BASE, BOUNDARY)
        code = child if key.startswith('158') else source(BASE, CHILD)
        if key.endswith('prior'):
            code, boundary = prior_child(code, boundary)
        build('common-'+key, BASE, False, {
            WATCH:source(BASE, WATCH), CHILD:code, BOUNDARY:witness('158', boundary),
            MCP:mcp if key == '690' else source(BASE, MCP), CAT:witness('690', combined),
        })


if __name__ == '__main__':
    prepare()
