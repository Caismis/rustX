--------------------------- MODULE WireDelta ---------------------------
EXTENDS Naturals, Sequences
CONSTANTS Limit, K, MaxReg, MaxDeltaSpan
VARIABLES server_rev, base_ring, consumed, server_reg,
          reg, applied, installed, phase, db_reads

Target == 1
Targets == {1, 2}
Regs == 1..MaxReg
vars == <<server_rev, base_ring, consumed, server_reg,
          reg, applied, installed, phase, db_reads>>

Items == [i \in 1..Limit |-> i]
Meta(r) == r \div 2
LastTwo(s) == SubSeq(s, IF Len(s) > 2 THEN Len(s) - 1 ELSE 1, Len(s))
TrueView(r) == [items |-> LastTwo(SubSeq(Items, 1, r)), meta |-> Meta(r)]

DeltaOps(b, c, corrupt) ==
    IF corrupt
    THEN [append |-> <<>>, hasMeta |-> FALSE, meta |-> 0, corrupt |-> TRUE]
    ELSE [append |-> SubSeq(Items, b + 1, c),
          hasMeta |-> Meta(c) # Meta(b),
          meta |-> Meta(c),
          corrupt |-> FALSE]

ApplyDelta(v, ops) ==
    [items |-> LastTwo(v.items \o ops.append),
     meta |-> IF ops.hasMeta THEN ops.meta ELSE v.meta]

InRing(r) == \E i \in 1..Len(base_ring) : base_ring[i] = r

DeltaFrames ==
    { [kind |-> "delta", reg |-> r, target |-> t, base |-> b, cut |-> c,
       ops |-> DeltaOps(b, c, bad)]
      : r \in Regs, t \in Targets, b \in 0..server_rev, c \in 1..server_rev,
        bad \in BOOLEAN }

ValidDeltaFrames == { f \in DeltaFrames : f.base < f.cut }

CheckpointFrames ==
    { [kind |-> "checkpoint", reg |-> r, target |-> t, cut |-> c,
       view |-> TrueView(c)]
      : r \in Regs, t \in Targets, c \in 0..server_rev }

UnavailableFrames ==
    { [kind |-> "unavailable", reg |-> r, target |-> t]
      : r \in Regs, t \in Targets }

Frames == ValidDeltaFrames \cup CheckpointFrames \cup UnavailableFrames

Init ==
    /\ server_rev = 0
    /\ base_ring = <<0>>
    /\ consumed = 0
    /\ server_reg = 1
    /\ reg = 1
    /\ applied = 0
    /\ installed = TrueView(0)
    /\ phase = "Following"
    /\ db_reads = 0

Publish ==
    /\ server_rev < Limit
    /\ server_rev' = server_rev + 1
    /\ base_ring' = IF Len(base_ring) < K
                    THEN Append(base_ring, server_rev + 1)
                    ELSE Append(Tail(base_ring), server_rev + 1)
    /\ db_reads' = 0
    /\ UNCHANGED <<consumed, server_reg, reg, applied, installed, phase>>

EmitDelta ==
    /\ InRing(consumed)
    /\ \E cut \in (consumed + 1)..server_rev :
         /\ cut - consumed <= MaxDeltaSpan
         /\ consumed' = cut
    /\ db_reads' = 0
    /\ UNCHANGED <<server_rev, base_ring, server_reg, reg, applied, installed, phase>>

EmitCheckpoint ==
    /\ (~InRing(consumed) \/ server_rev - consumed > MaxDeltaSpan \/ phase = "Resyncing")
    /\ consumed' = server_rev
    /\ db_reads' = 1
    /\ UNCHANGED <<server_rev, base_ring, server_reg, reg, applied, installed, phase>>

EmitUnavailable ==
    /\ (~InRing(consumed) \/ server_rev - consumed > MaxDeltaSpan)
    /\ db_reads' = 0
    /\ UNCHANGED <<server_rev, base_ring, consumed, server_reg, reg, applied, installed, phase>>

ClientResync ==
    /\ phase = "Resyncing"
    /\ server_reg < MaxReg
    /\ server_reg' = server_reg + 1
    /\ reg' = server_reg + 1
    /\ consumed' = server_rev
    /\ db_reads' = 1
    /\ UNCHANGED <<server_rev, base_ring, applied, installed, phase>>

HandleFrame(f) ==
    /\ db_reads' = 0
    /\ UNCHANGED <<server_rev, base_ring, consumed, server_reg, reg>>
    /\ IF f.target # Target \/ f.reg # reg
       THEN UNCHANGED <<installed, applied, phase>>
       ELSE CASE f.kind = "delta" ->
                   IF f.cut <= applied \/ phase # "Following"
                   THEN UNCHANGED <<installed, applied, phase>>
                   ELSE IF f.base # applied \/ f.ops.corrupt
                   THEN /\ phase' = "Resyncing"
                        /\ UNCHANGED <<installed, applied>>
                   ELSE /\ installed' = ApplyDelta(installed, f.ops)
                        /\ applied' = f.cut
                        /\ UNCHANGED phase
              [] f.kind = "checkpoint" ->
                   IF f.cut < applied \/ (f.cut = applied /\ phase = "Following")
                   THEN UNCHANGED <<installed, applied, phase>>
                   ELSE /\ installed' = f.view
                        /\ applied' = f.cut
                        /\ phase' = "Following"
              [] f.kind = "unavailable" ->
                   /\ phase' = "Resyncing"
                   /\ UNCHANGED <<installed, applied>>

Deliver == \E f \in Frames : HandleFrame(f)

Next == Publish \/ EmitDelta \/ EmitCheckpoint \/ EmitUnavailable \/ ClientResync \/ Deliver

ExactInstalled == installed = TrueView(applied)
MonotonicCursor == [][applied' >= applied]_vars
WrongRegOrTargetIgnored ==
    [][(~UNCHANGED <<installed, applied, phase>>)
       => ~(\E f \in Frames : (f.target # Target \/ f.reg # reg) /\ HandleFrame(f))]_vars
AtomicFailure ==
    [][(phase = "Following" /\ (installed' # installed \/ applied' # applied \/ phase' # "Resyncing"))
       => ~(\E f \in ValidDeltaFrames :
               f.target = Target /\ f.reg = reg
               /\ f.cut > applied
               /\ (f.base # applied \/ f.ops.corrupt)
               /\ HandleFrame(f))]_vars
RingBounded == Len(base_ring) <= K
ZeroDbOnDelta == [][EmitDelta => db_reads' = 0]_vars
========================================================================
