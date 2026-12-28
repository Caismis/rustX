"""Rebuild the #757 first-parent join from Git and GitHub's merged PR metadata."""
import json
import subprocess
import sys
from pathlib import Path

BASE = 'c23cfb6153eb39eb8e20c12f56977f9170661dad'


def scan(rows):
    merged = {}
    for number, sha, *_ in rows:
        if sha in merged:
            raise ValueError(f'Ambiguous merge {sha}')
        merged[sha] = number
    commits = subprocess.check_output(['git', 'rev-list', '--first-parent', BASE], text=True)
    return ''.join(f'{sha}\t{merged.get(sha, "-")}\n' for sha in commits.splitlines())


if __name__ == '__main__':
    if len(sys.argv) > 1:
        lines = Path(sys.argv[1]).read_text().splitlines()
    else:
        lines = subprocess.check_output([
            'gh', 'api', '--paginate', 'repos/Caismis/rustX/pulls?state=closed&base=main&per_page=100',
            '--jq', '.[] | select(.merged_at) | [.number,.merge_commit_sha] | @json',
        ], text=True).splitlines()
    sys.stdout.write(scan(map(json.loads, lines)))
