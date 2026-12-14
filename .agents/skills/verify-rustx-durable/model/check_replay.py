"""Check the bounded Code Mode model and require each mutation to fail its own property."""

from pathlib import Path
import subprocess
import sys
import tempfile

MODEL = Path(__file__).parent
JAR = Path.home() / ".cache/tla/tla2tools.jar"
MUTATIONS = [
    ("CommittedFrontier", "s.started < s.frontier", "TRUE"),
    ("AcknowledgedCause", "!.ack = s.seen", "!.ack = 0"),
    ("RecordedDelivery", "s.seen < s.delivery", "s.seen <= s.delivery"),
    ("ParkPending", "s.settled = s.delivery", "TRUE"),
    (
        "SingleWorker",
        's.phase = "parked" /\\ s.settled > s.delivery)',
        's.phase = "reaping")',
    ),
    ("SingleController", 'IF s.phase = "down" THEN @ + 1 ELSE @', "@ + 1"),
    ("NoLateStart", '/\\ s.stop = "none"\n', '/\\ s.stop # "deadline"\n'),
    ("NoLateStart", '/\\ s.stop = "none"\n', '/\\ s.stop # "cancel"\n'),
    (
        "NoLateWorker",
        "Live /\\ ~s.candidate\n    /\\ s.phase",
        "~s.candidate\n    /\\ s.phase",
    ),
    (
        "TerminalUnique",
        's.batch = 0\n    /\\ s\' = [s EXCEPT !.phase = "done"',
        'TRUE\n    /\\ s\' = [s EXCEPT !.phase = "done"',
    ),
    (
        "StoreOnce",
        'IF s.stop = "none" THEN @ + 1 ELSE @',
        "IF s.candidate THEN @ + 1 ELSE @",
    ),
    ("TerminalAbsorbs", 's.batch = 0 /\\ s.phase # "down"', 's.phase # "down"'),
    ("NoLostWake", 's.phase = "parked" /\\ s.settled > s.delivery)', "FALSE)"),
    ("EventualHandover", 's.candidate \\/ s.stop # "none"', "s.candidate"),
]


def check(source, config, expected=None):
    with tempfile.TemporaryDirectory() as tmp:
        Path(tmp, "CodeModeReplay.tla").write_text(source)
        Path(tmp, "CodeModeReplay.cfg").write_text(config)
        run = subprocess.run(
            [
                "java",
                "-XX:+UseParallelGC",
                "-jar",
                str(JAR),
                "-workers",
                "1",
                "CodeModeReplay",
            ],
            cwd=tmp,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
    if expected is None:
        if run.returncode or "No error has been found" not in run.stdout:
            sys.exit(run.stdout)
        print(
            next(
                line
                for line in run.stdout.splitlines()
                if line[0].isdigit() and "states generated" in line
            )
        )
    else:
        errors = [line for line in run.stdout.splitlines() if "violated" in line]
        if run.returncode == 0 or not any(expected in line for line in errors):
            sys.exit(run.stdout)
        print(f"Rejected {expected} mutant")


if __name__ == "__main__":
    source = (MODEL / "CodeModeReplay.tla").read_text()
    config = (MODEL / "CodeModeReplay.cfg").read_text()
    check(source, config)
    for prop, original, broken in MUTATIONS:
        if source.partition("Progress ==")[0].count(original) != 1:
            sys.exit(f"Stale {prop} mutation: {original}")
        focused = "\n".join(
            line
            for line in config.splitlines()
            if not line.startswith(("PROPERTY ", "INVARIANT "))
            or line.endswith(" " + prop)
        )
        check(source.replace(original, broken, 1), focused, prop)
