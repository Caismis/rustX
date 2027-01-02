"""Check the paired recovery models and run Lean-generated Rust witnesses."""

import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from formal_checks import ROOT, LEAN, check_versions, check_lean, check_tlc, run
from verify_checkpoint import verify_checkpoint
from verify_rebuild import verify_rebuild
from verify_slots import verify_slots
from verify_prefix import verify_prefix

CRATE = ROOT / "crates/rustx-kernel"
FORMAL = CRATE / "formal"


def verify_follow(tmp):
    spec = (FORMAL / "Follow.tla").read_text()
    config = (FORMAL / "Follow.cfg").read_text()
    check_tlc(tmp, "Follow", spec, config)
    for rule, old, new in [
        ("Exact", "pin-base+1,c-base", "pin-base+2,c-base"),
        ("Suffix", r"Last(tail \o staged)", r"Last(staged \o tail)"),
        ("Released", "listeners = 1 THEN Detach",
         "listeners = 1 THEN listeners' = 0 /\\ UNCHANGED <<tail,pin,shown,read>>"),
        ("Atomic", "staged' = <<>> /\\ UNCHANGED <<db,view>>",
         "staged' = <<>> /\\ db' = db \\o staged /\\ UNCHANGED view"),
        ("Passive", "UNCHANGED <<tail,writer>>", "staged' = <<>> /\\ UNCHANGED <<tail,db>>"),
        ("Reset", "Crash == /\\ db' = db", "Crash == /\\ db' = <<>>"),
        ("Shared", "UNCHANGED <<pin,shown>> /\\ read' = 0", "UNCHANGED <<pin,shown>> /\\ read' = 1"),
        ("Incremental", "IF pin < base", "IF pin <= base"),
    ]:
        check_tlc(tmp, "Follow", spec.replace(old, new, 1), config, rule)
    code = (FORMAL / "Follow.lean").read_text()
    check_lean(tmp, "Follow", code)
    for theorem, old, new in [
        ("noLeak", "else f", "else { f with tail := writes }"),
        ("committedOnce", "Feed.mk (f.committed ++ writes)", "Feed.mk (f.committed ++ writes ++ writes)"),
        ("reconnect", "Feed.mk f.committed f.committed.length []", "Feed.mk f.committed 0 []"),
        ("incremental", "step prior, false", "step prior, true"),
        ("catchUp", "f.committed cut, true", "f.committed cut, false"),
        ("materialize", "take (cut - seen)", "take (cut - seen + 1)"),
    ]:
        check_lean(tmp, "Follow", code.replace(old, new, 1), theorem)


def verify_released(tmp):
    spec = (FORMAL / "Released.tla").read_text()
    config = (FORMAL / "Released.cfg").read_text()
    check_tlc(tmp, "Released", spec, config)
    for rule, old, new in [
        ("Exact", "SubSeq(indexed', 1, c)", "indexed'"),
        ("Cadence", "Len(indexed)+1, c", "Len(indexed)+1, Len(held)"),
        ("Passive", "UNCHANGED writer", "saved' = held /\\ UNCHANGED <<held,outcome,consumed>>"),
        ("Retry", "Len(saved)+1, Len(held)", "Len(saved)+1, Len(indexed)"),
        ("Result", "THEN saved ELSE held", "THEN held ELSE held"),
        ("Result", "THEN saved ELSE held", "THEN saved ELSE indexed"),
        ("Rollback", "UNCHANGED <<held,saved,reader,consumed>>",
         "held' = saved /\\ UNCHANGED <<saved,reader,consumed>>"),
        ("Lazy", "UNCHANGED <<saved,reader,outcome,consumed>>",
         "indexed' = held' /\\ UNCHANGED <<saved,pin,shown,outcome,consumed>>"),
    ]:
        check_tlc(tmp, "Released", spec.replace(old, new, 1), config, rule)
    source = (FORMAL / "Released.lean").read_text()
    check_lean(tmp, "Released", source)
    check_lean(tmp, "Released", source.replace("if i < c", "if i ≤ c"), "capped")
    check_lean(tmp, "Released", source.replace("saved := s.held.length", "saved := s.indexed"), "passive")
    check_lean(tmp, "Released", source.replace("indexed := max s.indexed c", "indexed := c"), "preserve")


def verify_mixed(tmp):
    spec = (FORMAL / "Mixed.tla").read_text()
    config = (FORMAL / "Mixed.cfg").read_text()
    source = (FORMAL / "Mixed.lean").read_text()
    check_tlc(tmp, "Mixed", spec, config)
    check_tlc(tmp, "Mixed", spec.replace("plan EXCEPT", "Empty EXCEPT"), config, "Preserve")
    check_lean(tmp, "Mixed", source)
    for rule, tla, broken, lean, wrong in [
        ("Parked", '<<"park",i>>', 'IF again THEN <<"cancel",0>> ELSE <<"park",i>>',
         ".park id", ".park (id+1)"),
        ("Closed", '<<"cancel",0>>', '<<"launch",0>>', ".cancel", ".launch"),
        ("Interrupted", '<<"unknown",0>>', '<<"launch",0>>', ".unknown", ".launch"),
        ("Committed", '<<"reuse",i>>', '<<"unknown",0>>', ".reuse r", ".reuse (r+1)"),
        ("Isolation", "fact EXCEPT", '[j \\in Slots |-> "closed"] EXCEPT',
         "else b i", "else .closed"),
        ("Decision", "token = i", "token # i", "token = id", "token ≠ id"),
        ("Dispatch", '"granted" -> "closed"', '"granted" -> "granted"',
         ".granted, .crash => .closed", ".granted, .crash => .granted"),
        ("Terminal", 'fact[i] = "granted" /\\ Move', 'fact[i] # "pending" /\\ Move',
         "| f, _ => f", "| .started, .start => .running\n  | f, _ => f"),
    ]:
        check_tlc(tmp, "Mixed", spec.replace(tla, broken, 1), config, rule)
        check_lean(tmp, "Mixed", source.replace(lean, wrong, 1), rule.lower())
    check_lean(tmp, "Mixed", source.replace(".drop n", ".drop (n+1)"), "restart")


def verify_wire_delta(tmp):
    spec = (FORMAL / "WireDelta.tla").read_text()
    config = (FORMAL / "WireDelta.cfg").read_text()
    check_tlc(tmp, "WireDelta", spec, config)
    for rule, old, new in [
        ("ExactInstalled", "v.items \\o ops.append", "ops.append \\o v.items"),
        ("ExactInstalled", "IF ops.hasMeta THEN ops.meta ELSE v.meta", "v.meta"),
        ("MonotonicCursor", "f.cut < applied \\/ (f.cut = applied /\\ phase = \"Following\")",
         "FALSE"),
        ("WrongRegOrTargetIgnored", "IF f.target # Target \\/ f.reg # reg",
         "IF f.target # Target"),
        ("WrongRegOrTargetIgnored", "IF f.target # Target \\/ f.reg # reg",
         "IF FALSE"),
        ("AtomicFailure", "ELSE IF f.base # applied \\/ f.ops.corrupt",
         "ELSE IF f.ops.corrupt"),
        ("AtomicFailure", "THEN /\\ phase' = \"Resyncing\"\n                        /\\ UNCHANGED <<installed, applied>>",
         "THEN /\\ phase' = \"Resyncing\"\n                        /\\ applied' = f.cut\n                        /\\ UNCHANGED installed"),
        ("RingBounded", "IF Len(base_ring) < K", "IF Len(base_ring) <= K"),
        ("ZeroDbOnDelta", "cut - consumed <= MaxDeltaSpan\n         /\\ consumed' = cut\n    /\\ db_reads' = 0",
         "cut - consumed <= MaxDeltaSpan\n         /\\ consumed' = cut\n    /\\ db_reads' = 1"),
    ]:
        check_tlc(tmp, "WireDelta", spec.replace(old, new, 1), config, rule)
    code = (FORMAL / "WireDelta.lean").read_text()
    check_lean(tmp, "WireDelta", code)
    for theorem, old, new in [
        ("delta_exact", "v.items ++ op.appended", "op.appended ++ v.items"),
        ("stale_ignored", "if cut ≤ c.applied then c", "if cut < c.applied then c"),
        ("wrong_identity_ignored", "else if t ≠ c.target ∨ r ≠ c.reg then c",
         "else if t ≠ c.target ∨ r ≠ r then c"),
        ("gap_preserves_state", "else if base ≠ c.applied then { c with resyncing := true }",
         "else if base ≠ c.applied then { c with applied := cut, resyncing := true }"),
        ("failed_apply_preserves_state", "| none => { c with resyncing := true }",
         "| none => { c with applied := cut, resyncing := true }"),
        ("resync_restores_exact", "installed := view, resyncing := false",
         "installed := view, resyncing := true"),
        ("ring_bounded", "next.drop (next.length - r.capacity)",
         "next.drop (next.length - (r.capacity + 1))"),
    ]:
        check_lean(tmp, "WireDelta", code.replace(old, new, 1), theorem)


def verify(tmp):
    check_versions()
    verify_prefix(tmp, FORMAL)
    verify_follow(tmp)
    verify_wire_delta(tmp)
    verify_checkpoint(tmp, FORMAL)
    verify_rebuild(tmp, FORMAL)
    verify_released(tmp)
    verify_mixed(tmp)
    verify_slots(tmp, FORMAL)
    publication = (FORMAL / "Publication.tla").read_text()
    config = (FORMAL / "Publication.cfg").read_text()
    check_tlc(tmp, "Publication", publication, config)
    for rule, old, new in [
        ("Atomic", "input' = TRUE", "input' = FALSE"),
        ("Atomic", "reserved /\\ input", "reserved"),
        ("Private", "~reserved /\\ reserved'", "~node /\\ reserved'"),
        ("Published", "selected' = TRUE", "selected' = FALSE"),
        ("Published", "rev = base", "TRUE"),
        ("Sealed", "(~reserved \\/ hook)", "TRUE"),
        ("Independent", "UNCHANGED <<tree,hook,calls,base,query,ack>>",
         "selected' = FALSE /\\ UNCHANGED <<reserved,node,input,rev,hook,calls,base,query,ack>>"),
        ("Paired", "source' \\in {1,2}", "source' = 0"),
        ("Matched", "source = q THEN", "TRUE THEN"),
        ("Matched", "source = q THEN", "FALSE THEN"),
        ("Recover", "target = 0 /\\ target'", "TRUE /\\ target'"),
    ]:
        check_tlc(tmp, "Publication", publication.replace(old, new, 1), config, rule)
    source = (FORMAL / "Publication.lean").read_text()
    check_lean(tmp, "Publication", source)
    check_lean(tmp, "Publication", source.replace("s.live &&", "true &&"), "spent")
    check_lean(tmp, "Publication", source.replace("source = q", "source ≠ q"), "retry")
    journal = (FORMAL / "Journal.tla").read_text()
    config = (FORMAL / "Journal.cfg").read_text()
    check_tlc(tmp, "Journal", journal, config)
    for rule, old, new in [
        ("Released", "accepted /\\ committed /\\ observed", "committed /\\ observed"),
        ("Released", "accepted /\\ committed /\\ observed", "accepted /\\ observed"),
        ("Ordered", "ELSE slot)", "ELSE through)"),
        ("Snapshot", "SubSeq(Sources, First(c,n), c)", "SubSeq(Sources, First(c,n), through)"),
        ("Work", "ELSE 1 + ((Head", "ELSE 2 + ((Head"),
        ("Exact", "IF Hit THEN reads", "IF FALSE THEN reads"),
        ("Independent", "through < 5\n", "through < 5 /\\ Len(headers) < 2\n"),
        ("Passive", "UNCHANGED through", "through' = 0"),
    ]:
        check_tlc(tmp, "Journal", journal.replace(old, new), config, rule)
    page = (FORMAL / "Journal.lean").read_text()
    check_lean(tmp, "Journal", page)
    check_lean(tmp, "Journal", page.replace("rest.2 + 1", "rest.2 + 2"), "ordered")
    check_lean(tmp, "Journal", page.replace("tail.2 + 1", "tail.2 + 2"), "visits")
    check_lean(tmp, "Journal", page.replace("xs.take cut", "xs.take (cut+1)"), "snapshot")
    driver = (FORMAL / "Dispatch.tla").read_text()
    limits = (FORMAL / "Dispatch.cfg").read_text()
    check_tlc(tmp, "Dispatch", driver, limits)
    for rule, old, new in [
        ("Once", "count = 0 /\\ count'", "count <= 1 /\\ count'"),
        ("Stopped", 'ELSE IF stop THEN', 'ELSE IF FALSE THEN'),
        ("OnlyCleanup", 'THEN "idle" ELSE "cleanup"', 'THEN "idle" ELSE "run"'),
        ("Owner", 'job = "claimed" THEN', 'job = "claimed" /\\ ~stop THEN'),
        ("Aborted", 'pending = "aborted" THEN', 'pending = "aborted" /\\ queued THEN'),
        ("Detached", 'pending # "vacant" THEN "run"', 'pending = "runnable" THEN "run"'),
        ("Priority", 'pending # "vacant" THEN "run"', 'pending = "detached" THEN "run"'),
        ("Priority", "ELSE IF queued THEN", "ELSE IF queued /\\ job # \"ready\" THEN"),
        ("Rejected", 'THEN "preparation" ELSE hold', 'THEN "user" ELSE hold'),
        ("Newer", 'IF received = 1', 'IF received >= 1'),
        ("Retry", 'THEN "open" ELSE hold', 'THEN hold ELSE hold'),
        ("Explicit", 'IF hold = "preparation"', 'IF hold # "open"'),
        ("Priority", 'job = "ready" THEN "schedule"', 'job = "ready" THEN "goal"'),
        ("SameOwner", 'pending = "vacant" /\\ job # "claimed"', 'pending # "runnable" /\\ job # "claimed"'),
        ("SameOwner", 'job # "claimed" /\\ (human', 'job = "none" /\\ (human'),
        ("SameOwner", 'human \\/ hold # "user"', 'human \\/ ~stop'),
        ("HumanOwner", 'human \\/ hold # "user"', 'hold # "user"'),
        ("Snapshot", "<<facts, Choose>>", "<<<<>>, Choose>>"),
        ("Stable", "UNCHANGED <<pending,job,stamp,count>>",
         "stamp' = <<>> /\\ UNCHANGED <<pending,job,count>>"),
    ]:
        check_tlc(tmp, "Dispatch", driver.replace(old, new, 1), limits, rule)
    source = (FORMAL / "Dispatch.lean").read_text()
    for theorem, old, new in [
        ("owner", "j == .claimed ||", "(!stop && j == .claimed) ||"),
        ("stopOnlyCloses", "stop && p != .vacant", "stop && p == .cancelled"),
        ("aborted", "p == .cancelled ||", "false ||"),
        ("restart", "then slot.map Prod.snd", "then none"),
        ("detached", "else .runnable", "else .vacant"),
        ("cancelledOwner", "then .cancelled", "then .runnable"),
        ("staleAbort", "attempt == abortedAttempt", "abortedAttempt.isSome"),
        ("arrival", "if occupied then", "if !occupied then"),
        ("arrival", "if claimed then", "if !claimed then"),
        ("arrival", "h == .user && !human", "h != .open && !human"),
        ("arrival", "h == .user && !human", "h == .user && human"),
    ]:
        check_lean(tmp, "Dispatch", source.replace(old, new, 1), theorem)
    check_lean(tmp, "Dispatch", source)
    run([LEAN, "-o", "Dispatch.olean", "Dispatch.lean"], tmp)
    oracle = subprocess.check_output(
        [LEAN, "--run", FORMAL / "DispatchVectors.lean"], cwd=tmp,
        env={**os.environ, "LEAN_PATH": str(tmp)})
    if oracle != (FORMAL / "dispatch.inc").read_bytes():
        raise SystemExit("Dispatch outcomes differ from Lean eligibility rules")
    spec = (FORMAL / "Recovery.tla").read_text()
    config = (FORMAL / "Recovery.cfg").read_text()
    check_tlc(tmp, "Recovery", spec, config)
    for rule, old, new in [
        ("ReplaySafe", "recorded /\\ current /\\ allowed THEN", "current /\\ allowed THEN"),
        ("ReplaySafe", "current /\\ allowed THEN", "allowed THEN"),
        ("ReplaySafe", "current /\\ allowed THEN", "current THEN"),
        ("Reuse", "IF done THEN", "IF FALSE THEN"),
        ("Authorized", "eligible /\\ attempt <= 1 THEN", "attempt <= 1 THEN"),
        ("Authorized", "attempt <= 1 THEN", "attempt <= 2 THEN"),
        ("Deadline", 'phase = "sleep" /\\ now >= 1', 'phase = "sleep"'),
        ("NewAttempt", "ELSE attempt+1", "ELSE attempt"),
        ("Cancellation", 'ELSE IF deferred THEN "cancel" ELSE "stop"', 'ELSE "stop"'),
        ("Bound", "cuts' >= 2 THEN", "cuts' > 2 THEN"),
        ("Passive", "UNCHANGED facts", "now' = 1 /\\ UNCHANGED <<phase,cuts,attempt,deferred,recorded,current,allowed,done>>"),
    ]:
        check_tlc(tmp, "Recovery", spec.replace(old, new, 1), config, rule)
    lifecycle = (FORMAL / "Lifecycle.tla").read_text()
    limits = (FORMAL / "Lifecycle.cfg").read_text()
    check_tlc(tmp, "Lifecycle", lifecycle, limits)
    for rule, old, new in [
        ("Once", 'THEN "unknown" ELSE phase', 'THEN "unknown" ELSE IF phase = "unknown" THEN "fresh" ELSE phase'),
        ("Hidden", "active' = FALSE", "active' = TRUE"),
        ("Reachable", "![pending]", "![1]"),
    ]:
        check_tlc(tmp, "Lifecycle", lifecycle.replace(old, new), limits, rule)
    check_lean(tmp, "Lifecycle", (FORMAL / "Lifecycle.lean").read_text())
    claims = (FORMAL / "Claims.tla").read_text()
    config = (FORMAL / "Claims.cfg").read_text()
    check_tlc(tmp, "Claims", claims, config)
    for rule, old, new in [
        ("Fenced", "caller = owner", "caller # owner"),
        ("Single", "receipt = 0 /\\ receipt", "TRUE /\\ receipt"),
        ("SameHandle", "handle' = handle", "handle' = 8"),
        ("NotEarly", 'due <= now\n    /\\ phase', 'due >= now\n    /\\ phase'),
        ("TimerReady", "due <= now /\\ claims", "TRUE /\\ claims"),
        ("DueProgress", " /\\ WF_vars(Claim)", ""),
        ("Limited", "claims >= 5", "claims > 5"),
        ("Reservation", "claims >= 5", "claims >= 4"),
        ("Limited", "claims' = 0", "claims' = claims"),
        ("StableDue", "THEN 0 ELSE claims", "THEN 0 ELSE 0"),
        ("StableDue", "now+2 ELSE due", "now+2 ELSE now+2"),
    ]:
        check_tlc(tmp, "Claims", claims.replace(old, new), config, rule)
    deferred = (FORMAL / "Deferred.tla").read_text()
    config = (FORMAL / "Deferred.cfg").read_text()
    check_tlc(tmp, "Deferred", deferred, config)
    for rule, old, new in [
        ("NoRestart", 'phase\' = "cleanup"', 'phase\' = "retry"'),
        ("Current", "handle' = latest'", "handle' = handle"),
        ("Current", "target' = handle /\\ UNCHANGED <<handle", "target' = 0 /\\ UNCHANGED <<handle"),
        ("Bound", "due /\\ claims < 5", "due /\\ claims <= 5"),
        ("Preserve", "UNCHANGED <<job,claims,due,target>>", "claims' = 0 /\\ UNCHANGED <<job,due,target>>"),
        ("Charge", "IF attempt > 1 THEN 1 ELSE 0", "0"),
        ("FinalCut", "IF claims < 6", "IF claims <= 6"),
        ("FinalCut", "IF claims < 6", "IF claims < 1"),
        ("Ready", 'phase = "parked" /\\ due', 'phase = "parked" /\\ TRUE'),
    ]:
        check_tlc(tmp, "Deferred", deferred.replace(old, new, 1), config, rule)
    source = (FORMAL / "Recovery.lean").read_text()
    check_lean(tmp, "Recovery", source)
    check_lean(tmp, "Recovery", source.replace(".sleep returned due claims", ".sleep returned due 0"), "rotated")
    check_lean(tmp, "Recovery", source.replace(".cancel h n", ".cancel h (n+1)"), "cleanupRoom")
    check_lean(tmp, "Recovery", source.replace("let bound := 5 +", "let bound := 6 +"), "cleanupBudget")
    check_lean(tmp, "Recovery", source.replace("2000 * 2 ^", "2001 * 2 ^"), "delayMatches")
    check_lean(tmp, "Recovery", source.replace("current && allowed", "current && !allowed"), "refines")
    check_lean(tmp, "Recovery", source.replace("if n < limit then resume", "if n ≤ limit then resume"), "refines")
    check_lean(tmp, "Recovery", source.replace(".claimed due⟩ ⟨a+1,0,h,.request⟩", ".claimed due⟩ ⟨a+1,c,h,.request⟩"), "retryInvariant")
    check_lean(tmp, "Recovery", source.replace(".claimed due⟩ ⟨a+1,0,h,.request⟩", ".claimed due⟩ ⟨a,0,h,.request⟩"), "charge")
    (tmp / "Recovery.lean").write_text(source)
    run([LEAN, "-o", "Recovery.olean", "Recovery.lean"], tmp)
    vectors = subprocess.check_output(
        [LEAN, "--run", FORMAL / "Vectors.lean"], cwd=tmp,
        env={**os.environ, "LEAN_PATH": str(tmp)}, text=True)
    generated = tmp / "correspondence.rs"
    generated.write_text(vectors)
    run(["rustfmt", "--edition", "2024", generated.name], tmp)
    if generated.read_bytes() != (CRATE / "tests" / generated.name).read_bytes():
        raise SystemExit("Rust correspondence vectors differ from Recovery.pi")
    # The formal job needs only the dependency-free kernel and the pinned compiler.
    compiler = ["rustc", "--edition=2024"]
    run([*compiler, "--crate-name", "rustx_kernel", "--crate-type=rlib",
         str(CRATE / "src/lib.rs")], tmp)
    run([*compiler, "--test", str(CRATE / "tests/dispatch.rs"),
         "--extern", "rustx_kernel=librustx_kernel.rlib"], tmp)
    print(run([str(tmp / "dispatch")], tmp).strip())
    run([*compiler, "--test", generated.name, "--extern", "rustx_kernel=librustx_kernel.rlib"], tmp)
    result = run([str(tmp / "correspondence"), "--exact", "correspondence"], tmp)
    if "1 passed" not in result:
        raise SystemExit(result)
    print(result.strip())


if __name__ == "__main__":
    with TemporaryDirectory() as directory:
        verify(Path(directory))
