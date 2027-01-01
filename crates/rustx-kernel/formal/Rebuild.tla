--------------------------- MODULE Rebuild ---------------------------
EXTENDS Naturals
CONSTANT Limit, Budget

\* A single turn starts with one frozen provider request. The model counts
\* committed summary installations, not calls to the compaction provider.
\* An ordinal names an immutable failure payload within this turn.
VARIABLES db, cold, draft
vars == <<db, cold, draft>>
Init ==
    /\ db = [phase |-> "request", n |-> 1, source |-> 0, lost |-> 0,
             hint |-> 0, summary |-> 0, spent |-> 0,
             failed |-> 0, corrections |-> 0, compacted |-> 0,
             scheduled |-> 0, waits |-> 0]
    /\ cold = FALSE /\ draft = "-"
p == db.phase
closed == p \in {"done", "failed"}
deliver ==
    CASE closed -> {}
      [] cold -> IF p = "request" THEN {"backoff"} ELSE {"claim"}
      [] p = "request" -> {"ok", "anomaly", "overflow", "backoff"}
      [] p = "compact" -> {"install"}
      [] p = "activate" -> {"schedule"}
      [] OTHER -> {"start"}

\* Failed request and immediate retry decision share one SQLite transaction.
Fail == [db EXCEPT !.failed = @ + 1, !.phase = "failed"]
Correction == IF db.source # 0 THEN Fail ELSE
    [Fail EXCEPT !.phase = "corrective", !.source = db.n, !.corrections = @ + 1]
Overflow == IF db.summary # 0 THEN Fail ELSE [Fail EXCEPT !.phase = "compact"]
Backoff == IF db.spent >= Budget THEN Fail ELSE
    [Fail EXCEPT !.phase = "retry", !.waits = @ + 1]
Claim ==
    IF db.lost + (IF p = "retry" THEN 0 ELSE 1) >= Limit
    THEN [db EXCEPT !.phase = "failed"]
    ELSE [db EXCEPT !.lost = @ + 1]
Start ==
    [db EXCEPT !.n = @ + 1, !.phase = "request", !.lost = 0, !.hint = db.source,
        !.summary = IF p = "prepared" THEN 1 ELSE @,
        !.spent = IF p = "retry" THEN @ + 1 ELSE @]
Apply(e) ==
    CASE e = "ok" -> [db EXCEPT !.phase = "done"]
      [] e = "anomaly" -> Correction
      [] e = "overflow" -> Overflow
      [] e = "backoff" -> Backoff
      [] e = "claim" -> Claim
      [] e = "install" -> [db EXCEPT !.compacted = @ + 1, !.phase = "activate"]
      [] e = "schedule" -> [db EXCEPT !.scheduled = @ + 1, !.phase = "prepared"]
      [] e = "start" -> Start
      [] OTHER -> db

Stage == /\ draft = "-" /\ draft' \in deliver /\ UNCHANGED <<db, cold>>
Commit == /\ draft # "-" /\ db' = Apply(draft) /\ draft' = "-" /\ cold' = FALSE
Rollback == /\ draft # "-" /\ draft' = "-" /\ UNCHANGED <<db, cold>>
Kill == /\ ~cold \/ draft # "-"
        /\ draft' = "-" /\ cold' = TRUE /\ UNCHANGED db
Next == Stage \/ Commit \/ Rollback \/ Kill \/ (closed /\ UNCHANGED vars)
Spec == Init /\ [][Next]_vars /\ WF_vars(Stage) /\ SF_vars(Commit)

Atomic == /\ db.failed = db.corrections + db.waits +
                  (IF p \in {"compact","activate"} THEN 1 ELSE db.scheduled)
                \/ p = "failed"
          /\ IF p \in {"request", "done"} THEN db.n = db.failed + 1
             ELSE db.n = db.failed
CorrectionOnce == /\ db.corrections = (IF db.source = 0 THEN 0 ELSE 1)
                  /\ p = "request" => db.hint = db.source
                  /\ p = "corrective" => db.source = db.n
OneSummary == /\ db.compacted <= 1 /\ db.scheduled <= db.compacted
              /\ p = "compact" => db.compacted = 0
              /\ p = "activate" => db.compacted = 1 /\ db.scheduled = 0
              /\ p = "prepared" => db.scheduled = 1 /\ db.summary = 0
              /\ p \in {"request","retry","corrective","done"} =>
                    db.compacted = db.summary /\ db.scheduled = db.summary
Budgeted == /\ db.spent <= Budget /\ db.waits <= Budget
            /\ p # "failed" => db.waits = db.spent + (IF p = "retry" THEN 1 ELSE 0)
            /\ db.lost <= (IF p \in {"retry","failed"} THEN Limit ELSE Limit - 1)
Stable == [][db.source # 0 => db'.source = db.source]_vars
Isolation == [][(Stage \/ Rollback \/ Kill) => UNCHANGED db]_vars
Replay == [][(cold /\ draft # "-" /\ ~cold') =>
               IF p = "request" THEN p' = (IF db.spent < Budget THEN "retry" ELSE "failed")
               ELSE IF (IF p = "retry" THEN db.lost >= Limit ELSE db.lost >= Limit - 1)
                    THEN p' = "failed" ELSE p' = p /\ db'.lost = db.lost + 1]_vars
Terminal == [][closed => UNCHANGED db]_vars
Converges == (<>[][~Kill]_vars) => <>closed
=======================================================================
