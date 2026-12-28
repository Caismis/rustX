"""Reduce libtest codegen in the disposable Rust archives only."""
import hashlib
import json
import re
from pathlib import Path

# Keep complete selected files, all fixtures, and every production function.
KEEP = {'src/local_runtime/subagent_child.rs', 'src/tools/mcp/connection/catalog_tests.rs',
        'src/tools/mcp/connection.rs', 'tests/scripted/issue138_subagent_conformance.rs',
        'tests/boundary/subagent/conformance.rs'}
TEST = re.compile(r'(?m)^(\s*?)#\[(?:tokio::)?test(?:\([^\n]*\))?\]\s*(?=(?:async )?fn \w+\(\))')


def focus(root):
    records = {}
    for folder in ['src', 'tests/scripted', 'tests/boundary']:
        for file in sorted((root/folder).rglob('*.rs')):
            name = str(file.relative_to(root))
            if name in KEEP:
                continue
            old = file.read_text()
            new, count = TEST.subn(r'\1#[cfg(any())]\n', old)
            if count:
                file.write_text(new)
                records[name] = [count, hashlib.sha256(new.encode()).hexdigest()]
    if records:
        (root.parent/(root.name+'.focus')).write_text(json.dumps(records, sort_keys=True))


if __name__ == '__main__':
    import sys
    from run import archive
    for ref in sys.argv[1:]:
        focus(archive(ref))
