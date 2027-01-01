import hashlib
import json
import platform
import shutil
import subprocess
import sys
import traceback
from pathlib import Path

here = Path(__file__).resolve().parent
old, new, directory, n, k = sys.argv[1:]
out = Path(directory).resolve()
out.mkdir(parents=True)
bins = {"base": Path(old).resolve(), "new": Path(new).resolve()}
data = {
    "host": platform.uname(),
    "python": sys.version,
    "pairs": int(k),
    "history": int(n),
    "builds": {
        key: {
            "path": str(b),
            "sha256": hashlib.file_digest(b.open("rb"), "sha256").hexdigest(),
        }
        for key, b in bins.items()
    },
}
(out / "machine.json").write_text(json.dumps(data, indent=2))


def invoke(side, folder, mode):
    with (folder / "driver.log").open("w") as log:
        raw = subprocess.check_output(
            [sys.executable, here / "deep.py", side, bins[side], folder, n, mode],
            stderr=log,
            text=True,
        )
    if mode != "seed":
        return json.loads(raw)


for side in bins:
    fixture = out / side
    fixture.mkdir()
    invoke(side, fixture, "seed")

with (out / "samples.jsonl").open("w") as f:
    for i in range(int(k)):
        for mode in ["edit", "regen", "send"]:
            for side in list(bins)[:: (-1) ** i]:
                folder = out / f"{i}-{mode}-{side}"
                record = {"pair": i, "mode": mode, "side": side}
                try:
                    folder.mkdir()
                    shutil.copy(out / side / "ids", folder)
                    shutil.copytree(out / side / "runtime", folder / "runtime")
                    record.update(invoke(side, folder, mode))
                    shutil.rmtree(folder / "runtime")
                except (OSError, subprocess.SubprocessError, ValueError):
                    record["error"] = traceback.format_exc()
                print(json.dumps(record), file=f, flush=True)
                print(record, flush=True)
subprocess.run([sys.executable, here / "summarize.py", out], check=True)
