--------------------------- MODULE Checkpoint ---------------------------
EXTENDS Naturals, Sequences

\* One correlated submission to a single root. Turn one can finish directly
\* or request one non-repeatable tool. Its result is input to turn two.
\* The retry timer is already due. Each turn permits one provider retry.
CONSTANT Limit
VARIABLES input, db, online, owner, staged, writes, sends, effects, reply, fork
host == <<online, owner, staged, writes>>
external == <<sends, effects>>
vars == <<input, db, host, external, reply, fork>>

Empty == [step |-> "empty", attempt |-> 0, turn |-> 0, payload |-> "",
          generation |-> 0, lost |-> 0]
Free == [task |-> Empty, action |-> "idle"]
Blank == [task |-> Empty, receipt |-> <<>>, starts |-> 0, requests |-> <<>>,
          tool |-> "none", terminal |-> ""]
Init ==
    /\ input \in {"ordinary", "goal"}
    /\ db = Blank /\ online = TRUE /\ owner = Free
    /\ staged = FALSE /\ writes = Blank
    /\ sends = {} /\ effects = 0 /\ reply = <<>>
    /\ fork = [visible |-> <<>>, task |-> Empty]

t == db.task
done == db.terminal # ""
key(x) == <<x.attempt, x.turn, x.generation, x.payload>>
ready(x) == x.step \in {"prepare", "afterTools", "retry"}
exhausted(x) == IF x.step = "retry" THEN x.lost >= Limit
                ELSE x.lost + 1 >= Limit

\* Only the process that committed an external intent has the live grant.
\* All other decisions depend on the task alone, including a cold Prepare.
Select(x, fresh) ==
    CASE x.step = "empty" -> Free
      [] OTHER -> [task |-> x, action |->
         CASE ready(x) -> "start"
           [] x.step = "request" -> IF fresh THEN "send"
                   ELSE IF x.generation = 0 THEN "retry" ELSE "abort"
           [] x.step = "tools" -> IF fresh THEN "execute" ELSE "unknown"]

\* Claim is a separate, atomic counter write. A failed claim transaction
\* stutters. Losing a committed claim counts against that phase's budget.
Claim ==
    /\ online /\ ~staged /\ owner = Free /\ t.step # "empty"
    /\ LET counted == ready(t) /\ ~exhausted(t)
           claimed == IF counted THEN [t EXCEPT !.lost = @ + 1] ELSE t
       IN /\ db' = [db EXCEPT !.task = claimed]
          /\ owner' = IF ready(t) /\ exhausted(t)
                      THEN [task |-> t, action |-> "abort"]
                      ELSE Select(claimed, FALSE)
    /\ UNCHANGED <<input, online, staged, writes, external, reply, fork>>

Accept ==
    [db EXCEPT !.receipt = <<1, input>>, !.starts = @ + 1,
        !.task = [Empty EXCEPT !.step = "prepare", !.attempt = 1,
                              !.turn = 1, !.payload = input]]
Start ==
    LET next == [owner.task EXCEPT !.step = "request", !.lost = 0,
                       !.generation = IF t.step = "retry" THEN @ + 1 ELSE 0]
    IN [db EXCEPT !.task = next, !.requests = Append(@, key(next))]
Retry == [db EXCEPT !.task.step = "retry", !.task.lost = 0]
Intent == [db EXCEPT !.task.step = "tools", !.tool = "started"]
Result(status) ==
    [db EXCEPT !.tool = status, !.task.step = "afterTools",
        !.task.turn = @ + 1, !.task.generation = 0, !.task.lost = 0]
Finish(outcome) == [db EXCEPT !.task = Empty, !.terminal = outcome]

Stage ==
    /\ online /\ ~staged /\ ~done
    /\ CASE db.receipt = <<>> -> writes' = Accept
         [] owner.action = "start" -> writes' = Start
         [] owner.action = "retry" -> writes' = Retry
         [] owner.action = "returned" ->
              writes' \in (IF t.turn = 1 THEN {Intent, Finish("ok")} ELSE {Finish("ok")})
         [] owner.action = "executed" -> writes' = Result("known")
         [] owner.action = "unknown" -> writes' = Result("unknown")
         [] owner.action = "abort" -> writes' = Finish("failed")
         [] OTHER -> FALSE
    /\ staged' = TRUE
    /\ UNCHANGED <<input, db, online, owner, external, reply, fork>>

Commit ==
    /\ online /\ staged
    /\ db' = writes /\ owner' = Select(writes.task, TRUE)
    /\ staged' = FALSE /\ writes' = Blank
    /\ UNCHANGED <<input, online, external, reply, fork>>
Rollback ==
    /\ staged /\ staged' = FALSE /\ writes' = Blank
    /\ UNCHANGED <<input, db, online, owner, external, reply, fork>>
Kill ==
    /\ online /\ online' = FALSE /\ owner' = Free
    /\ staged' = FALSE /\ writes' = Blank
    /\ UNCHANGED <<input, db, external, reply, fork>>
Restart ==
    /\ ~online /\ online' = TRUE
    /\ UNCHANGED <<input, db, owner, staged, writes, external, reply, fork>>

Provider ==
    /\ online /\ owner.action = "send"
    /\ sends' = sends \cup {key(owner.task)}
    /\ owner' = [owner EXCEPT !.action = "returned"]
    /\ UNCHANGED <<input, db, online, staged, writes, effects, reply, fork>>
Execute ==
    /\ online /\ owner.action = "execute"
    /\ effects' = effects + 1
    /\ owner' = [owner EXCEPT !.action = "executed"]
    /\ UNCHANGED <<input, db, online, staged, writes, sends, reply, fork>>

\* The original response can be lost. Repeating the correlation returns the
\* committed receipt. A lineage can copy the input but inherits no work.
Duplicate ==
    /\ online /\ db.receipt # <<>> /\ reply' = db.receipt
    /\ UNCHANGED <<input, db, host, external, fork>>
Observe ==
    /\ fork' = [visible |-> db.receipt, task |-> Empty]
    /\ UNCHANGED <<input, db, host, external, reply>>

Drive == Claim \/ Stage \/ Commit \/ Provider \/ Execute
Next == Drive \/ Kill \/ Restart \/ Rollback \/ Duplicate \/ Observe
Spec == Init /\ [][Next]_vars /\ WF_vars(Drive) /\ SF_vars(Commit) /\ WF_vars(Restart)

Atomic ==
    /\ (db.receipt = <<>> => db = Blank)
    /\ (db.receipt # <<>> =>
          /\ db.receipt = <<1, input>> /\ db.starts = 1
          /\ (done <=> t = Empty))
    /\ (~online => owner = Free /\ ~staged)
    /\ (reply # <<>> => reply = db.receipt)
Identity ==
    /\ (t.step # "empty" => t.attempt = 1 /\ t.payload = input /\
           t.turn = (IF db.tool \in {"known", "unknown"} THEN 2 ELSE 1))
    /\ (owner # Free => owner.task = t)
    /\ \A i \in DOMAIN db.requests :
          db.requests[i][1] = 1 /\ db.requests[i][4] = input
Delivery ==
    /\ (t.step # "empty" /\ owner = Free /\ online => ENABLED Claim)
    /\ (ready(t) /\ owner # Free /\ owner.action # "abort" =>
          owner = Select(t, TRUE))
    /\ (owner.action = "send" => key(t) \notin sends)
    /\ (t.step \in {"request", "retry", "tools"} =>
          Len(db.requests) > 0 /\ db.requests[Len(db.requests)] = key(t))
    /\ (owner.action = "abort" =>
           \/ t.step = "request" /\ t.generation = 1
           \/ ready(t) /\ exhausted(t))
    /\ (owner.action = "retry" => t.step = "request" /\ t.generation = 0)
    /\ (db.tool = "started" <=> t.step = "tools")
    /\ (owner.action = "returned" => key(t) \in sends)
Bounds ==
    /\ (t.step \in {"prepare","afterTools"} => t.lost < Limit)
    /\ (t.step = "retry" => t.lost <= Limit)
    /\ Len(db.requests) <= 4
    /\ \A i \in DOMAIN db.requests :
         LET r == db.requests[i] IN
           /\ r[2] \in 1..2 /\ r[3] \in 0..1
           /\ (r[3] = 1 => i > 1 /\ db.requests[i-1] = <<1,r[2],0,input>>)
           /\ \A j \in 1..(i-1) : db.requests[j] # r
Once ==
    /\ effects <= 1
    /\ (effects = 1 => db.tool # "none")
    /\ (db.tool = "known" => effects = 1)
    /\ (owner.action = "execute" => db.tool = "started" /\ effects = 0)
    /\ (db.terminal = "ok" => Len(db.requests) > 0 /\
          db.requests[Len(db.requests)] \in sends /\ db.tool # "started")
Passive ==
    /\ fork.task = Empty
    /\ (fork.visible # <<>> => fork.visible = db.receipt)
Recovery == [][Claim =>
    /\ (t.step = "tools" => owner'.action = "unknown")
    /\ (t.step = "request" => owner'.action = IF t.generation = 0 THEN "retry" ELSE "abort")
    /\ (ready(t) =>
          IF t.lost = (IF t.step = "retry" THEN Limit ELSE Limit-1)
          THEN owner'.action = "abort"
          ELSE owner'.action = "start" /\ db'.task.lost = t.lost + 1)]_vars
Isolation == [][
    /\ ((Kill \/ Restart \/ Rollback) => UNCHANGED <<db, external>>)
    /\ ((Duplicate \/ Observe) => UNCHANGED <<db, host, external>>)]_vars
Publish == [][Commit =>
    /\ db' = writes
    /\ (db.receipt = <<>> => db'.task.step = "prepare" /\ db'.task.turn = 1)
    /\ (db'.task.step # "empty" => owner'.task = db'.task /\ owner' # Free)
    /\ (db'.task.step = "request" => owner'.action = "send")
    /\ (db'.task.step = "tools" => owner'.action = "execute")
    /\ (done' => (db'.terminal = "ok" <=> owner.action = "returned"))]_vars
Closed == [][done => UNCHANGED <<db, external>>]_vars
Converges == (<>[]online) => <>done
=======================================================================
