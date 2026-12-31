------------------------ MODULE ExecutionTransport ------------------------
EXTENDS Naturals

VARIABLES phase, owner, closing, expired, confirmed, dispatched, closedBy
vars == <<phase, owner, closing, expired, confirmed, dispatched, closedBy>>
Pair(n) == [data |-> n, control |-> n + 2, generation |-> 1]
Pairs == {Pair(1), Pair(2)}
Init == /\ phase = "reserved" /\ owner = Pair(0)
        /\ closing = FALSE /\ expired = FALSE /\ confirmed = 0 /\ dispatched = 0 /\ closedBy = 0

ReserveData == /\ closedBy' = 0
               /\ phase \in {"reserved", "detached"} /\ owner.data < 2
               /\ ~expired /\ confirmed = 0 /\ phase' = "pairing"
               /\ UNCHANGED <<owner, closing, expired, confirmed, dispatched>>
PairControl == /\ closedBy' = 0
               /\ phase = "pairing" /\ ~expired /\ phase' = "live"
               /\ owner' = Pair(owner.data + 1)
               /\ dispatched' = 0 /\ UNCHANGED <<closing, expired, confirmed>>
CloseData(p) == /\ p.data <= owner.data /\ closedBy' = p.data
                /\ phase = "live" /\ confirmed = 0
                /\ phase' = IF p.data = owner.data THEN "detached" ELSE phase
                /\ UNCHANGED <<owner, closing, expired, confirmed, dispatched>>
LoseControl == /\ closedBy' = 0
               /\ phase = "live" /\ confirmed = 0 /\ phase' = "detached"
               /\ UNCHANGED <<owner, closing, expired, confirmed, dispatched>>
Dispatch(p) == /\ p.data <= owner.data /\ closedBy' = 0
               /\ phase = "live" /\ ~closing /\ ~expired /\ p.data = owner.data
               /\ dispatched' = p.data
               /\ UNCHANGED <<phase, owner, closing, expired, confirmed>>
BeginClose == /\ closedBy' = 0
              /\ ~closing /\ closing' = TRUE
              /\ UNCHANGED <<phase, owner, expired, confirmed, dispatched>>
Deadline == /\ closedBy' = 0
            /\ closing /\ expired' = TRUE
            /\ UNCHANGED <<phase, owner, closing, confirmed, dispatched>>
Confirm(p) == /\ p.data <= owner.data /\ closedBy' = 0
              /\ phase = "live" /\ closing /\ ~expired /\ confirmed = 0
              /\ p.control = owner.control /\ confirmed' = p.control
              /\ UNCHANGED <<phase, owner, closing, expired, dispatched>>
Next == ReserveData \/ PairControl \/ LoseControl \/ BeginClose \/ Deadline
        \/ (\E p \in Pairs : CloseData(p))
        \/ (\E p \in Pairs : Dispatch(p))
        \/ (\E p \in Pairs : Confirm(p))

LateClose == closedBy = 0 \/ closedBy = owner.data \/ phase = "live"
CurrentDispatch == [][dispatched' # dispatched /\ dispatched' # 0 => dispatched' = owner.data /\ ~closing]_vars
CurrentConfirmation == confirmed = 0 \/ confirmed = owner.control
BeforeDeadline == [][confirmed' # confirmed => ~expired]_vars
=============================================================================
