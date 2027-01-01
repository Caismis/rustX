"""Batch cuts complement the single-call Checkpoint and Mixed approval models.

SIGKILL witnesses in tests/boundary/durable/process_death/conformance.rs
cover the Sibling commit on either side of a kill and a second unanswered
restart (mixed_approval_retains_identity_after_sibling_write), both read
values (a_missing_native_wait_interrupts_only_its_slot), and the second
kill after retirement (mixed_hook_batch_crash_keeps_one_result_per_sibling_and_truthful_gate_receipts).
The stopped_batch_publishes_completed_sibling_and_cancellation_atomically
witness reads the database before any further recovery at both commit cuts.
These are independent implementation tests, not a proof of SQLite or Rust.
"""

from formal_checks import check_lean, check_tlc


def verify_slots(tmp, formal):
    spec = (formal / "Slots.tla").read_text()
    config = (formal / "Slots.cfg").read_text()
    check_tlc(tmp, "Slots", spec, config)
    for rule, old, new in [
        ("Once", 'ram[i] = "idle" /\\ kind[i] = "read"', 'ram[i] = "idle"'),
        ("Permit", 'kind[i] = "read"', 'kind[i] # "write"'),
        ("Stopped", 'staged = <<>> /\\ reason = "resume"', 'staged = <<>>'),
        ("Early", 'Move(i,ram[i],"idle")', 'Move(i,"started","idle")'),
        ("Ordered", "<<i,Value(i)>>", "<<3-i,Value(3-i)>>"),
        ("Atomic", "rows' = staged", "rows' = SubSeq(staged,1,1)"),
        ("Result", 'Known(fact[i]) -> fact[i]', 'Known(fact[i]) -> "unknown"'),
        ("Read", ' /\\ kind[i] # "read"', ''),
        ("Stopped", 'IF reason = "stop" THEN', 'IF FALSE THEN'),
        ("Stable", "UNCHANGED <<kind,fact,effects,rows,task>>",
         "fact' = Both(\"new\") /\\ UNCHANGED <<kind,effects,rows,task>>"),
        ("Progress", "Stage \\/ Publish", "Stage"),
    ]:
        check_tlc(tmp, "Slots", spec.replace(old, new, 1), config, rule)
    code = (formal / "Slots.lean").read_text()
    check_lean(tmp, "Slots", code)
    for theorem, old, new in [
        ("sibling", "=> .exact v", "=> .exact (v+1)"),
        ("missing", ".started => .unknown", ".started => .cancelled"),
        ("stopped", "if stop then", "if !stop then"),
        ("displaced", "else .attemptFailed", "else .attemptCancelled"),
        ("boundaries", ".cut => s", ".cut => ⟨s.task, []⟩"),
    ]:
        check_lean(tmp, "Slots", code.replace(old, new, 1), theorem)
