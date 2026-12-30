from hashlib import sha256
import json
import os
from pathlib import Path
import signal
import subprocess
import time

BASE = 'c23cfb6153eb39eb8e20c12f56977f9170661dad'
COMBINED = 'da5a43e83d7c779335bc91ecb47fc1db9eca2a0a'
# PR head after Verus left FULL and Loom moved to rustx-loom.
CURRENT = '4dbc01445a7e4c358c472461cae0cae4d15e8233'


def digest(path):
    return sha256(Path(path).read_bytes()).hexdigest()


def measure(cwd, output, name, command, *, limit=1200, **env):
    output.mkdir(parents=True, exist_ok=True)
    log = output / f'{name}.log'
    usage = log.with_suffix('.time')
    start = time.monotonic()
    with log.open('wb') as stream:
        process = subprocess.Popen(['/usr/bin/time', '-o', usage, '-f', '%M', *command], cwd=cwd,
                                   start_new_session=True, stdout=stream, stderr=subprocess.STDOUT,
                                   env={**os.environ, **env})
        try:
            status = process.wait(timeout=limit)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
            status = 'timeout'
    elapsed = round(time.monotonic() - start, 3)
    rss = None if status == 'timeout' else int(usage.read_text().splitlines()[-1])
    print(name, status, elapsed, flush=True)
    return dict(id=name, command=list(map(str, command)), exit=status, seconds=elapsed,
                peakKiB=rss, logSha256=digest(log)), log.read_text(errors='replace')


def save(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=1) + '\n')
