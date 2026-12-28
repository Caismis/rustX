"""Build fixture companions for the common revision and the December pair."""
import shutil
from run import WORK, FULL, command, archive

PACKAGES = ['rustx-execution-client', 'rustx-process-supervisor', 'rustx-code-mode-worker']


def companions(rev, destination):
    root = archive(rev, 'companions-'+rev)
    target = WORK/'clients'
    args = ['cargo','build','--locked','--profile','test','--bins']
    for package in PACKAGES:
        args.extend(['-p', package])
    _, rc = command(root, 'companions-'+rev, args, CARGO_TARGET_DIR=str(target))
    if rc:
        raise RuntimeError(rev)
    destination.mkdir(exist_ok=True)
    for binary in ['rustx-execution-client','bash-supervisor','interactive-supervisor','rustx-code-mode-worker']:
        shutil.copy2(target/'debug'/binary, destination/binary)


if __name__ == '__main__':
    companions(FULL, WORK)
    companions('49e3e481b', WORK/'december')
