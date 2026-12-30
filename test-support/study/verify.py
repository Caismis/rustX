import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

from measure import CURRENT, digest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def run(script, *args, **env):
    subprocess.run([sys.executable, '-B', script, *args], cwd=ROOT, check=True,
                   env={**os.environ, **env})


def verify(tmp):
    if not __debug__ or os.getenv('PYTHONOPTIMIZE'):
        sys.exit('Enable Python assertions when auditing the study')
    for line in (HERE/'results/SHA256SUMS').read_text().splitlines():
        expected, name = line.split('  ', 1)
        assert digest(HERE/name) == expected, name
    for lane, script, output in [('runtime','summarize.py','summary.json'),
                                 ('durable','results.py','results.json'),
                                 ('client','audit.py','summary.json')]:
        source = HERE/lane
        scratch = shutil.copytree(source, tmp/lane)
        if lane == 'runtime':
            with tarfile.open(source/'logs.tar.gz') as logs:
                logs.extractall(tmp/'evidence', filter='data')
        (scratch/output).unlink()
        run(scratch/script, RUNTIME_STUDY=str(tmp/'evidence'), DURABLE_WORK=str(tmp/'durable-builds'))
        assert (scratch/output).read_bytes() == (source/output).read_bytes(), lane
    for script in ['scope.py', 'calibration.py', 'audit_controls.py', 'aggregate.py', 'omissions.py', 'costs.py']:
        run(HERE/script)
    run(HERE/'costs.py', '--revision', CURRENT)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(dir=ROOT) as directory:
        verify(Path(directory)/'study')
