"""Run the Host checkpoint proofs and regenerate the process-death oracles."""

import os
import subprocess

from formal_checks import LEAN, check_lean, check_tlc, run


TLA_MUTATIONS = [
    ("Atomic", "!.starts = @ + 1", "!.starts = @"),
    ("Atomic", "reply' = db.receipt", "reply' = <<2, input>>"),
    ("Identity", "!.turn = 1, !.payload = input", "!.turn = 2, !.payload = input"),
    ("Identity", "!.payload = input", "!.payload = \"wrong\""),
    ("Delivery", "Select(claimed, FALSE)", "[Select(claimed, FALSE) EXCEPT !.task.attempt = 2]"),
    ("Recovery", 'IF fresh THEN "send"', 'IF TRUE THEN "send"'),
    ("Recovery", "!.lost = @ + 1", "!.lost = @"),
    ("Bounds", "x.lost + 1 >= Limit", "x.lost >= Limit"),
    ("Once", 'IF fresh THEN "execute"', 'IF TRUE THEN "execute"'),
    ("Passive", "visible |-> db.receipt, task |-> Empty", "visible |-> db.receipt, task |-> t"),
    ("Isolation", "UNCHANGED <<input, db, online, owner, external, reply, fork>>\nKill",
                  "db' = writes /\\ UNCHANGED <<input, online, owner, external, reply, fork>>\nKill"),
    ("Publish", "Select(writes.task, TRUE)", "Select(writes.task, FALSE)"),
    ("Closed", "UNCHANGED <<input, db, external, reply, fork>>\nRestart",
               "db' = (IF done THEN Blank ELSE db) /\\ UNCHANGED <<input, external, reply, fork>>\nRestart"),
    ("Converges", "/\\ SF_vars(Commit)", ""),
    ("Converges", "Drive == Claim", "Drive == FALSE"),
]


LEAN_MUTATIONS = [
    ("total", "some (.sleep k t)", "some (.sleep (k+1) t)"),
    ("total", "some (.after a r)", "some (.after a (r+1))"),
    ("passive", "| .read | .fork => s", "| .read | .fork => { s with grant := true }"),
    ("rollback", ".rollback => { s with draft := none }", ".rollback => s"),
    ("cutAfter", ".kill => { s with draft := none, grant := false }",
     ".kill => { s with draft := none, grant := true }"),
    ("follow", "=> .continueWith a r", "=> .continueWith a (r+1)"),
    ("noReplay", "else .unknown a", "else .execute a"),
    ("frozen", "else .recover n", "else .send n"),
    ("charge", "started := s.started + 1", "started := s.started + 2"),
    ("charge", "grant := false, started :=", "grant := true, started :="),
]


def verify_checkpoint(tmp, formal):
    spec = (formal / "Checkpoint.tla").read_text()
    config = (formal / "Checkpoint.cfg").read_text()
    check_tlc(tmp, "Checkpoint", spec, config)
    for rule, old, new in TLA_MUTATIONS:
        check_tlc(tmp, "Checkpoint", spec.replace(old, new, 1), config, rule)
    code = (formal / "Checkpoint.lean").read_text()
    check_lean(tmp, "Checkpoint", code)
    for theorem, old, new in LEAN_MUTATIONS:
        check_lean(tmp, "Checkpoint", code.replace(old, new, 1), theorem)
    (tmp / "Checkpoint.lean").write_text(code)
    run([LEAN, "-o", "Checkpoint.olean", "Checkpoint.lean"], tmp)
    oracle = subprocess.check_output(
        [LEAN, "--run", formal / "CheckpointVectors.lean"], cwd=tmp,
        env={**os.environ, "LEAN_PATH": str(tmp)})
    if oracle != (formal / "checkpoint.inc").read_bytes():
        raise SystemExit("Regenerate the process-death witnesses from CheckpointVectors.lean")
