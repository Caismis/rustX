"""Check one-turn rebuild transactions and return the process-death oracle."""

from pathlib import Path
from tempfile import TemporaryDirectory

from formal_checks import LEAN, ROOT, check_lean, check_tlc, check_versions, run

# After the phase: primary starts, failures, corrective schedules, installations,
# overflow schedules, backoffs, transient and overflow retries on the last
# frozen primary request, and whether that request carried the correction.
TLA_MUTATIONS = [
    ("Atomic", "!.failed = @ + 1", "!.failed = @"),
    ("CorrectionOnce", "!.hint = db.source", "!.hint = 0"),
    ("Stable", "!.waits = @ + 1", "!.waits = @ + 1, !.source = 0"),
    ("OneSummary", '!.phase = "activate"', '!.phase = "compact"'),
    ("OneSummary", "!.scheduled = @ + 1", "!.scheduled = @ + 2"),
    ("Budgeted", 'IF p = "retry" THEN @ + 1', 'IF p = "retry" THEN @'),
    ("Replay", "!.lost = @ + 1", "!.lost = @"),
    ("Replay", "ELSE 1) >= Limit", "ELSE 1) > Limit"),
    ("Isolation", "cold' = TRUE /\\ UNCHANGED db", "cold' = TRUE /\\ db' = Apply(draft)"),
    ("Terminal", "closed -> {}", 'closed -> {"start"}'),
    ("Converges", "/\\ SF_vars(Commit)", ""),
]

LEAN_MUTATIONS = [
    ("preserves", "phase := .retry, waits", "phase := .retry, source := none, waits"),
    ("preserves", "compactions := s.compactions + 1", "compactions := s.compactions + 2"),
    ("activation", "{ s with phase := .prepared, schedules := s.schedules + 1 }", "s"),
    ("replay", "row := recover h.row", "row := h.row"),
]


def mutate(source, old, new):
    if source.count(old) != 1:
        raise SystemExit(f"Rebuild mutation must identify a unique site: {old}")
    return source.replace(old, new)


def verify_rebuild(tmp, formal):
    spec = (formal / "Rebuild.tla").read_text()
    cfg = (formal / "Rebuild.cfg").read_text()
    code = (formal / "Rebuild.lean").read_text()
    check_tlc(tmp, "Rebuild", spec, cfg)
    for rule, old, new in TLA_MUTATIONS:
        check_tlc(tmp, "Rebuild", mutate(spec, old, new), cfg, rule)
    check_lean(tmp, "Rebuild", code)
    output = run([LEAN, "--run", "Rebuild.lean"], tmp)
    vectors = {}
    for line in output.splitlines():
        if "\t" not in line:
            continue
        case, phase, *counts = line.split("\t")
        if case in vectors:
            raise SystemExit(f"Duplicate rebuild oracle: {case}")
        vectors[case] = (phase, *map(int, counts))
    generated = "".join(line + "\n" for line in output.splitlines() if "\t" in line)
    if not vectors or generated != (formal / "rebuild.tsv").read_text():
        raise SystemExit("Regenerate the process-death witnesses from Rebuild.lean")
    # Non-vacuity: TLC must independently reach these Lean observations.
    # Restricting out a failure kind or cutting off claims too soon must fail.
    for case in ("combined", "repeated", "limit"):
        phase, *counts = vectors[case]
        expected = ", ".join(map(str, counts))
        observed = ("<<db.n, db.failed, db.corrections, db.compacted, db.scheduled, "
                    "db.waits, db.spent, db.summary, IF db.hint = 0 THEN 0 ELSE 1>>")
        rule = "Unreachable_" + case
        constraint = f'{rule} == p # "{phase}" \\/ {observed} # <<{expected}>>'
        witness = mutate(spec, "Converges ==", constraint + "\nConverges ==")
        check_tlc(tmp, "Rebuild", witness, cfg + f"\nINVARIANT {rule}\n", rule)
    for theorem, old, new in LEAN_MUTATIONS:
        check_lean(tmp, "Rebuild", mutate(code, old, new), theorem)
    return vectors


if __name__ == "__main__":
    check_versions()
    with TemporaryDirectory() as directory:
        rows = verify_rebuild(Path(directory), ROOT / "crates/rustx-kernel/formal")
        for label, values in rows.items():
            print(label, *values, sep="\t")
