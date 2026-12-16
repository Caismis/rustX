"""Check the bounded settlement and replay models and require each mutation to fail its own property."""

from pathlib import Path
import subprocess
import sys
import tempfile

MODEL = Path(__file__).parent
JAR = Path.home() / ".cache/tla/tla2tools.jar"
REPLAY_MUTATIONS = [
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


SETTLEMENT_MUTATIONS = [
    ("CommittedBoundaryPersists",
     'durableC, durableBoundary, durableTerminalCount,\n                   faultsLeft, retryRejected>>',
     'durableC, durableTerminalCount,\n                   faultsLeft, retryRejected>>\n    /\\ durableBoundary\' = IF durableBoundary = "steering_adopted" THEN "tools_requested" ELSE durableBoundary'),
    ("StagedOrder", "stagedP, stagedC, stagedBoundary, faultsLeft, crashesLeft, retryRejected>>",
     "stagedC, stagedBoundary, faultsLeft, crashesLeft, retryRejected>> /\\ stagedP' = FALSE"),
    ("BranchAgreement", "stagedBoundary' = BoundaryForBranch(branch)",
     "stagedBoundary' = \"tools_requested\""),
    ("BranchAgreement", "durableBoundary' = stagedBoundary",
     "durableBoundary' = \"tools_requested\""),
]


def check(name, source, config, expected=None):
    with tempfile.TemporaryDirectory() as tmp:
        Path(tmp, f"{name}.tla").write_text(source)
        Path(tmp, f"{name}.cfg").write_text(config)
        run = subprocess.run(
            [
                "java",
                "-XX:+UseParallelGC",
                "-jar",
                str(JAR),
                "-workers",
                "1",
                name,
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
                if line[:1].isdigit() and "states generated" in line
            )
        )
    else:
        errors = [line for line in run.stdout.splitlines() if "violated" in line]
        if run.returncode == 0 or not any(expected in line for line in errors):
            sys.exit(run.stdout)
        print(f"Rejected {expected} mutant")


def verify(name, mutations, end):
    print(name)
    source = (MODEL / f"{name}.tla").read_text()
    config = (MODEL / f"{name}.cfg").read_text()
    check(name, source, config)
    for prop, original, broken in mutations:
        if source.partition(end)[0].count(original) != 1:
            sys.exit(f"Stale {prop} mutation: {original}")
        focused = "\n".join(
            line
            for line in config.splitlines()
            if not line.startswith(("PROPERTY ", "INVARIANT "))
            or line.endswith(" " + prop)
        )
        check(name, source.replace(original, broken, 1), focused, prop)

if __name__ == "__main__":
    verify("FinalSettlement", SETTLEMENT_MUTATIONS, "Fairness ==")
    verify("CodeModeReplay", REPLAY_MUTATIONS, "Progress ==")
