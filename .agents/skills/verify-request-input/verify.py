#!/usr/bin/env python3
"""Check the request-input contract using local TLC and Lean installations."""

import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

MODEL = Path(__file__).resolve().parent / "model"
sys.path.insert(0, str(MODEL.parents[3] / "test-support"))
from formal_checks import REQUEST_MODELS, check_lean

JAR = Path(os.environ["TLC_JAR"]).resolve()
LEAN = Path(os.environ["LEAN_BIN"]).resolve()


def checked(command, directory, expected, success=True):
    run = subprocess.run(command, cwd=directory, text=True, stdout=subprocess.PIPE,
                         stderr=subprocess.STDOUT, check=False)
    if (run.returncode == 0) != success or expected not in run.stdout:
        raise SystemExit(run.stdout or f"unexpected exit {run.returncode} for {command}")
    return run.stdout


def changed(source, before, after):
    if source.count(before) != 1:
        raise ValueError(f"mutation no longer has a unique site: {before}")
    return source.replace(before, after)


def tlc_checks(directory, name):
    source = (MODEL / f"{name}.tla").read_text()
    spec = directory / f"{name}.tla"
    spec.write_text(source)
    shutil.copy(MODEL / f"{name}.cfg", directory)
    command = ["java", "-XX:+UseParallelGC", "-Xmx768m", "-cp", str(JAR), "tlc2.TLC",
               "-workers", "1", "-fp", "0", "-seed", "1", "-noGenerateSpecTE", name]
    result = checked(command, directory, "Model checking completed. No error has been found.")
    print(result.splitlines()[0])
    print("TLC JAR SHA-256", hashlib.sha256(JAR.read_bytes()).hexdigest())
    print(next(line for line in result.splitlines() if line.startswith("Model checking completed.")))
    print(re.search(r"^\d+ states generated, .*queue\.$", result, re.MULTILINE)[0])
    print(re.search(r"The depth of the complete state graph search is \d+\.", result)[0])
    mutations = [
        ("announce install before a start", "operation' = \"installed\"\n           /\\ presentation' = Checkpoint\n           /\\ UNCHANGED <<tail, pending, starts, count, boundaries, warm>>",
         "operation' = \"installed\" /\\ presentation' = Checkpoint /\\ boundaries' = {[request |-> count+1, owner |-> 1]}\n           /\\ UNCHANGED <<tail, pending, starts, count, warm>>", "CommittedOwner"),
        ("let retries replace tools", "IF pending.retry THEN presentation ELSE count+1", "count+1", "PresentationOwner"),
        ("overwrite checkpoint on overflow retry", "IF pending.retry THEN presentation ELSE count+1",
         "IF pending.retry /\\ presentation # Checkpoint THEN presentation ELSE count+1", "PresentationOwner"),
        ("retain tools across installation", "presentation' = Checkpoint", "presentation' = presentation", "PresentationOwner"),
        ("use another attempt's owner", "request |-> count+1, owner |-> pending.owner", "request |-> count+1, owner |-> 3 - pending.owner", "CommittedOwner"),
        ("repeat the adoption boundary", "IF pending.compact /\\ boundaries = {}", "IF pending.compact", "FirstAdoption"),
        ("read live tail at commit", "input |-> Items(pending)", "input |-> Items([pending EXCEPT !.tail = tail])", "FrozenOccurrences"),
        ("claim reuse after reopen", 'IF ~warm THEN "unconfirmed"', 'IF ~warm THEN "reuse"', "ColdIndependent"),
        ("skip append prefix proof", 'prev.compact # pending.compact THEN "independent"', 'prev.compact # pending.compact THEN "append"', "SoundPrefix"),
    ]
    if name == "Summary":
        mutations = [
            ("trim frozen source on retry", "source' = source", "source' = <<source[1]>>", "Frozen"),
            ("consume rejected fragment", "cursor' = cursor /\\ source'", "cursor' = cursor+1 /\\ source'", "AcceptedOnly"),
            ("authorize incomplete coverage", "Grant == /\\ phase = \"ready\"", "Grant == /\\ phase = \"generating\"", "Complete"),
            ("install failed candidate", "phase' = \"failed\"\n        /\\ UNCHANGED <<source, cursor, accepted, format, left, tail, current, used>>", "phase' = \"failed\" /\\ current' = <<\"summary\", tail>>\n        /\\ UNCHANGED <<source, cursor, accepted, format, left, tail, used>>", "Authorized"),
            ("drop concurrent tail", "current' = <<\"summary\", tail>>", "current' = <<\"summary\", <<>>>>", "TailPreserved"),
            ("use ready summary", "Start == /\\ phase = \"installed\" /\\ phase' = \"started\"", "Start == /\\ phase = \"ready\" /\\ phase' = phase", "StartedOnly"),
        ]
    if name == "Mailbox":
        mutations = [
            ("forget wake at settlement", "Append(queue, result)", "queue", "Wake"),
            ("batch independent tasks", "<<Head(queue)>>", "queue", "Admission"),
            ("ignore Stop", "Claim == /\\ ~stopped", "Claim == /\\ TRUE", "Gated"),
        ]
    if name == "ProducerPolicy":
        mutations = [
            ("collect before publication", r"waiting /\ pending # <<>>", "waiting", "Unique"),
            ("leave collected row pending", "collected' = TRUE /\\ pending' = <<>>",
             "collected' = TRUE /\\ pending' = pending", "Unique"),
            ("consume on timeout", r"IF notified THEN pending", r"IF notified \/ (kind \in Jobs /\ ~waiting) THEN pending", "Unique"),
            ("replay a terminal fact", "IF notified THEN pending", "IF FALSE THEN pending", "Unique"),
            ("adopt after Stop", r"stopAt = <<>> /\ pending", r"TRUE /\ pending", "Stopped"),
            ("deliver a monitored success", 'IF kind = "monitorSuccess" THEN <<>>', 'IF FALSE THEN <<>>', "Unique"),
            ("wake on a notice", 'THEN "passive"', 'THEN "followup"', "Policy"),
            ("steer a schedule", 'kind = "schedule" \\/ phase', 'phase', "Policy"),
            ("lose a closing obligation", 'THEN <<"followup">>', 'THEN pending', "Policy"),
        ]
    if name == "AgentStatus":
        mutations = [
            ("prepare without admission", 'phase = "admitted" /\\ phase\' = "prepared"',
             'phase = "idle" /\\ phase\' = "prepared"', "Passive"),
            ("consume on cancellation", "draft' = <<>> /\\ head' = head", "draft' = <<>> /\\ head' = 1", "CommittedOnce"),
            ("publish stale facts", "draft.snapshot = facts", "TRUE", "Current"),
            ("advance on retry", "head' = head /\\ UNCHANGED", "head' = head + 1 /\\ UNCHANGED", "CommittedOnce"),
            ("drop retry evidence", "delivered' = frozen.group", "delivered' = Empty", "Reuse"),
            ("skip time after compaction", 'f.window > 0 \\/ f.clock', 'f.clock', "Time"),
            ("duplicate visible Todo", "~f.visible", "TRUE", "Todo"),
            ("skip Todo restoration", "f.window > 0 \\/ IF", "FALSE \\/ IF", "Todo"),
            ("repeat cleanup early", "f.age >= 16", "f.age >= 8", "Todo"),
        ]
    if name == "Monitoring":
        mutations = [
            ("wake on observation", "scheduled' = scheduled", "scheduled' = TRUE", "Passive"),
            ("prepare while idle", r"scheduled /\ draft = <<>>", r"TRUE /\ draft = <<>>", "Passive"),
            ("consume on cancellation", "consumed' = consumed", "consumed' = TRUE", "CommittedOnly"),
            ("ignore terminal change", "draft.snapshot = facts",
             "[draft.snapshot EXCEPT !.live = facts.live] = facts", "Live"),
            ("lose child on replacement", "THEN f.live\n", 'THEN f.live \\ Child\n', "Restore"),
            ("repeat immediately", "~sent", "TRUE", "Cadence"),
            ("ignore progress", r"~sent \/ f.changed", "~sent", "Cadence"),
            ("never expire backoff", r"f.changed \/ f.expired", "f.changed", "Cadence"),
        ]
    if name == "WebProjection":
        mutations = [
            ("forget a page receipt", r"echo' = echo \ {id}", "echo' = echo", "PageReceipt"),
            ("settle an unrelated echo", r"echo' = echo \ {id}", "echo' = {}", "PageReceipt"),
            ("count passive activity", r" /\ id \in Followups", "", "FIFO"),
            ("use acceptance order", "queue |-> SelectSeq(Native", "queue |-> SelectSeq(Accepted", "FIFO"),
            ("sort by source", "queue |-> SelectSeq(Native", 'queue |-> SelectSeq(<<"human", "schedule">>', "FIFO"),
            ("retain adopted steer", 'id = "steer" /\\ id \\in live', 'id = "steer" /\\ id \\in p', "Replay"),
            ("attribute schedule to human", '"schedule" -> "trigger"', '"schedule" -> "user"', "Attribution"),
            ("send on reconnect", "sent' = sent", "sent' = TRUE", "Passive"),
            ("lose replayed history", "Project(pending', adopted)", "Project(pending', {})", "Replay"),
        ]
    for label, before, after, rule in mutations:
        spec.write_text(changed(source, before, after))
        result = checked(command, directory, f"Invariant {rule} is violated", success=False)
        path = re.findall(r"State \d+: <([^ >]+)", result)
        print(f"TLC rejected {label} ({rule}) at {' -> '.join(path) or 'Initial'}")
    if name != "RequestInput":
        return
    spec.write_text(changed(source, " /\\ WF_vars(Commit \\/ Cancel)", ""))
    result = checked(command, directory, "Temporal property PreparedResolves was violated.", success=False)
    if "Stuttering" not in result:
        raise SystemExit(result)
    print("TLC rejected removing progress fairness (PreparedResolves): pending request can stutter forever")


def lean_checks(directory, name):
    source = (MODEL / f"{name}.lean").read_text()
    spec = directory / f"{name}.lean"
    version = checked([LEAN, "--version"], directory, "version 4.19.0,")
    print(version.strip())
    command = [LEAN, "-DwarningAsError=true", spec.name]
    check_lean(directory, name, source)
    if name == "WebProjection":
        for before, after, theorem in [
            ("!(page.contains id)", "page.contains id", "pageReceipt"),
            ("xs.filter (queued a)", "(xs.filter (queued a)).reverse", "fifo"),
            ("| .followup => !adopted", "| .followup | .passive => !adopted", "headRule"),
            ("fun e => !a e.id", "fun e => a e.id", "replay"),
            ("(queue a rows).drop limit", "(queue a rows).drop (limit + 1)", "pageOrder"),
            ("pending && !adopted", "pending", "reconcile"),
        ]:
            check_lean(directory, name, changed(source, before, after), theorem)
        return
    if name == "Monitoring":
        for before, after, theorem in [
            ("600 o.launch", "599 o.launch", "age"),
            ("300 (baseline o)", "299 (baseline o)", "quiet"),
            ("if o.continuous", "if true", "sinceLaunch"),
            ("300 o.progress", "300 (o.progress.bind fun _ => o.output)", "measured"),
            ("none => false", "none => true", "unknown"),
            ("!o.waiting && ", "", "suppress"),
            ("!o.service && ", "", "suppress"),
            ("min 3600", "min 4800", "backoff"),
        ]:
            check_lean(directory, name, changed(source, before, after), theorem)
        return
    if name == "AgentStatus":
        for before, after, theorem in [
            (".text | .toolCalls => 1", ".text => 1", "substantive"),
            ("then h else", "then ⟨0, h.warned⟩ else", "rewrite"),
            ("8 ≤ h.age", "7 ≤ h.age", "cadence"),
            ("16 ≤ h.age", "15 ≤ h.age", "cadence"),
            ("last.minute + 30", "last.minute + 29", "elapsed"),
            ("now.minute ∨ last.date ≠ now.date ∨ last.zone ≠ now.zone)", "now.minute ∨ last.date ≠ now.date)", "localChange"),
        ]:
            check_lean(directory, name, changed(source, before, after), theorem)
        return
    if name == "ProducerPolicy":
        check_lean(directory, name, changed(source, ".monitorSuccess => .silent", ".monitorSuccess => .passive"), "silent")
        check_lean(directory, name, changed(source, ".inject | .steer", ".steer"), "closing")
        check_lean(directory, name, changed(source, ".pending, .collect", "_, .collect"), "publication")
        check_lean(directory, name, changed(source, ".absent, .notify", "_, .notify"), "stable")
        check_lean(directory, name, changed(source, "| _, _ => row", "| .pending, .timeout => .absent\n  | _, _ => row"), "timeout")
        return
    if name == "Mailbox":
        check_lean(directory, name, changed(source, "queue.take 1", "queue.take 2"), "partition")
        check_lean(directory, name, changed(source, "queue ++ owed.toList", "queue ++ owed.toList ++ owed.toList"), "wakeOnce")
        return
    if name == "Summary":
        witnesses = [
            ("reset per block", "splitBody n (join blocks)", "splitBody n (join (blocks.map (keep n)))",
             "(preview 1 [['a','b'], ['c','d']]).tail = ['d']"),
            ("lose tail", "else ⟨keep n xs, (keep n xs.reverse).reverse⟩", "else ⟨keep n xs, []⟩",
             "(preview 1 [['a','b','c']]).tail = ['c']"),
            ("lose typed feedback", "notice lost, feedback⟩", "notice lost, []⟩",
             "(render 0 [['a']] [] ['f'] (fun _ => ['!'])).feedback = ['f']"),
            ("mark intact text", "if lost = 0 then [] else notice lost", "if lost = 0 then ['!'] else notice lost",
             "(render 1 [['a']] [] [] (fun _ => ['!'])).marker = []"),
            ("omit wrapper", "r.wrapper ++ r.body", "r.body",
             "bytes (material ⟨['w'], ⟨['b'], []⟩, [], []⟩) = 2"),
            ("omit marker", "r.marker ++ r.body.tail", "r.body.tail",
             "bytes (material ⟨[], ⟨['b'], []⟩, ['!'], []⟩) = 2"),
        ]
        for label, before, after, witness in witnesses:
            original = source.split("theorem charged")[0] + f"\nexample : {witness} := by decide\nend Summary\n"
            spec.write_text(original)
            checked(command, directory, "")
            spec.write_text(changed(original, before, after))
            checked(command, directory, "tactic 'decide' proved that the proposition", success=False)
            print(f"Lean rejected {label} on concrete input")
        return
    fixture = "\ndef snap (h : Nat) (keys : List Nat) (media : Nat) : Frozen := ⟨h, keys, fun _ => some media⟩\n"
    prefix = source.split("private theorem shared_prefix")[0] + fixture
    mutations = [
        ("publish retry tools", ".start (_ + 1) _ => active", ".start (_ + 1) _ => active.map (fun _ => .start 0 0)",
         "publishTools (some (.install 1)) (.start 2 3) = some (.install 1)"),
        ("ignore exact header", "old.header ≠ cur.header ∨ ", "", "classify (snap 0 [1] 0) (snap 1 [1] 0) = .changed"),
        ("ignore frozen media", " ∧ (∀ k ∈ old.keys, old.media k = cur.media k)", "", "classify (snap 0 [1] 0) (snap 0 [1] 1) = .unconfirmed"),
        ("use length as prefix", "old.keys <+: cur.keys", "old.keys.length ≤ cur.keys.length", "classify (snap 0 [1,2] 0) (snap 0 [2,1] 0) = .unconfirmed"),
        ("skip the first suffix item", ".append old.keys.length", ".append (old.keys.length+1)", "classify (snap 0 [2,2] 0) (snap 0 [2,2,3] 0) = .append 2"),
        ("deduplicate input", "s.keys.map fun k", "s.keys.eraseDups.map fun k", "(normalize id (fun k _ => k) (snap 0 [7,7] 0)).2 = [7,7]"),
    ]
    for label, before, after, witness in mutations:
        original = prefix + f"\nexample : {witness} := by decide\nend RequestInput\n"
        spec.write_text(original)
        checked(command, directory, "")
        spec.write_text(changed(original, before, after))
        checked(command, directory, "tactic 'decide' proved that the proposition", success=False)
        print(f"Lean rejected {label} on concrete input")


if __name__ == "__main__":
    models = sys.argv[1:] or REQUEST_MODELS
    if set(models) - set(REQUEST_MODELS):
        sys.exit(f"Unknown model, choose from {list(REQUEST_MODELS)}")
    with tempfile.TemporaryDirectory(prefix="request-input-") as scratch:
        for model in models:
            print(model)
            tlc_checks(Path(scratch), model)
            lean_checks(Path(scratch), model)
