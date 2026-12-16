----------------------------- MODULE McpLifecycle -----------------------------
EXTENDS Naturals

VARIABLES scenario, state
vars == <<scenario, state>>

Readers == {1, 2}
MaxEpoch == 2
NoCapture == [generation |-> 0, epoch |-> 0]
Capture == [generation |-> state.generation, epoch |-> state.epoch]

ConnectionInit ==
  [phase |-> "idle", generation |-> 0, attempts |-> 0, owner |-> 0,
   held |-> {}, negotiated |-> FALSE, closing |-> FALSE,
   pendingClose |-> FALSE, unproven |-> FALSE, failure |-> FALSE]

CatalogInit ==
  [generation |-> 1, epoch |-> 0, listing |-> 0, captured |-> NoCapture,
   cached |-> NoCapture, validated |-> [r \in Readers |-> NoCapture],
   observed |-> NoCapture, enqueued |-> NoCapture, enqueueEpoch |-> 0,
   enqueueGeneration |-> 0, accepted |-> NoCapture]

RetirementInit ==
  [retired |-> FALSE, leases |-> {}, phase |-> "open",
   notification |-> "idle", lateAdmission |-> FALSE, serviceStopped |-> FALSE, crossed |-> FALSE,
   failure |-> FALSE, recorded |-> FALSE, admissionReleased |-> FALSE]

Init ==
  \/ /\ scenario = "connection" /\ state = ConnectionInit
  \/ /\ scenario = "catalog" /\ state = CatalogInit
  \/ /\ scenario = "retirement" /\ state = RetirementInit

InScenario(domain) == scenario = domain /\ UNCHANGED scenario

(* The connection state mutex is held across connect and predecessor close.
   Close requests cancellation before it can acquire that mutex. *)
BeginConnect(r) ==
  /\ InScenario("connection")
  /\ state.phase = "idle" /\ state.owner = 0 /\ ~state.closing
  /\ ~state.failure /\ state.attempts < 3 /\ state.generation < 2
  /\ state' = [state EXCEPT !.phase = "connecting", !.owner = r,
                             !.attempts = @ + 1, !.negotiated = FALSE]
Handshake ==
  /\ InScenario("connection")
  /\ state.phase = "connecting" /\ ~state.closing
  /\ ~state.negotiated
  /\ state' = [state EXCEPT !.negotiated = TRUE]
Install ==
  /\ InScenario("connection")
  /\ state.phase = "connecting" /\ state.negotiated
  /\ state' = [state EXCEPT !.phase = "healthy", !.owner = 0,
                             !.generation = @ + 1, !.held = {state.owner}]
FailConnect ==
  /\ InScenario("connection")
  /\ state.phase = "connecting"
  /\ state' = [state EXCEPT !.phase = "startupCleanup"]
FinishStartupCleanup(proven) ==
  /\ InScenario("connection")
  /\ state.phase = "startupCleanup"
  /\ state' = [state EXCEPT !.phase = "idle", !.owner = 0,
                             !.failure = ~proven]
Reuse(r) ==
  /\ InScenario("connection")
  /\ state.phase = "healthy" /\ r \notin state.held
  /\ state' = [state EXCEPT !.held = @ \cup {r}]
TransportLoss ==
  /\ InScenario("connection")
  /\ state.phase = "healthy"
  /\ state' = [state EXCEPT !.phase = "lost", !.held = {}]
RetireLost(r) ==
  /\ InScenario("connection")
  /\ state.phase = "lost" /\ state.owner = 0 /\ ~state.closing
  /\ state' = [state EXCEPT !.phase = "predecessorCleanup", !.owner = r, !.pendingClose = TRUE]
DropAcquire ==
  /\ InScenario("connection")
  /\ state.phase = "predecessorCleanup"
  /\ state' = [state EXCEPT !.phase = "suspended", !.owner = 0]
ResumeCleanup(r) ==
  /\ InScenario("connection")
  /\ state.phase = "suspended" /\ ~state.closing
  /\ state' = [state EXCEPT !.phase = "predecessorCleanup", !.owner = r]
FinishPredecessorCleanup(proven) ==
  /\ InScenario("connection")
  /\ state.phase = "predecessorCleanup"
  /\ state' = [state EXCEPT !.phase = "idle", !.owner = 0,
                             !.pendingClose = FALSE, !.unproven = @ \/ ~proven, !.failure = @ \/ ~proven]
RequestConnectionClose ==
  /\ InScenario("connection")
  /\ ~state.closing
  /\ state' = [state EXCEPT !.closing = TRUE]
DrainTakeover ==
  /\ InScenario("connection")
  /\ state.closing /\ state.phase = "suspended"
  /\ state' = [state EXCEPT !.phase = "drainCleanup"]
FinishDrain(proven) ==
  /\ InScenario("connection")
  /\ state.phase = "drainCleanup"
  /\ state' = [state EXCEPT !.phase = "closed", !.pendingClose = FALSE,
                             !.unproven = ~proven, !.failure = ~proven]
DrainProgress == DrainTakeover \/ (\E proven \in BOOLEAN: FinishDrain(proven))
BeginConnectionClose ==
  /\ InScenario("connection")
  /\ state.closing /\ state.owner = 0
  /\ state.phase \in {"idle", "healthy", "lost"}
  /\ state' = [state EXCEPT !.phase = "closing", !.held = {},
                             !.negotiated = state.phase # "idle"]
FinishConnectionClose(proven) ==
  /\ InScenario("connection")
  /\ state.phase = "closing"
  /\ proven \/ state.negotiated
  /\ state' = [state EXCEPT !.phase = "closed", !.failure = @ \/ ~proven]

ConnectionNext ==
  \/ \E r \in Readers: BeginConnect(r) \/ Reuse(r) \/ RetireLost(r) \/ ResumeCleanup(r)
  \/ Handshake \/ Install \/ FailConnect \/ TransportLoss
  \/ DropAcquire \/ DrainProgress \/ RequestConnectionClose \/ BeginConnectionClose
  \/ \E proven \in BOOLEAN:
       FinishStartupCleanup(proven) \/ FinishPredecessorCleanup(proven)
       \/ FinishConnectionClose(proven)

(* Each reader uses the completed catalog through the discovery mutex. The
   read of the epoch and enqueue poll at the request frontier share the
   notification's invalidation mutex. *)
BeginListing(r) ==
  /\ InScenario("catalog")
  /\ state.listing = 0 /\ state.cached # Capture
  /\ state' = [state EXCEPT !.listing = r, !.captured = Capture]
FinishListing ==
  /\ InScenario("catalog")
  /\ state.listing # 0
  /\ state' = [state EXCEPT !.listing = 0,
               !.cached = IF state.captured = Capture THEN state.captured ELSE NoCapture]
CatalogReuse(r) ==
  /\ InScenario("catalog")
  /\ state.listing = 0 /\ state.cached = Capture
  /\ state.validated[r] # state.cached
  /\ state' = [state EXCEPT !.validated[r] = state.cached, !.observed = Capture,
                             !.accepted = state.cached]
CatalogInvalidation ==
  /\ InScenario("catalog")
  /\ state.epoch < MaxEpoch
  /\ state' = [state EXCEPT !.epoch = @ + 1]
ReplaceTransport ==
  /\ InScenario("catalog")
  /\ state.generation = 1 /\ state.epoch < MaxEpoch
  /\ state' = [state EXCEPT !.generation = 2, !.epoch = @ + 1]
Enqueue(r) ==
  /\ InScenario("catalog")
  /\ state.validated[r] # NoCapture /\ state.validated[r] = Capture
  /\ state.enqueued # Capture
  /\ state' = [state EXCEPT !.enqueued = state.validated[r], !.enqueueEpoch = state.epoch,
                             !.enqueueGeneration = state.generation]
RejectObsoleteCapture(r) ==
  /\ InScenario("catalog")
  /\ state.validated[r] # NoCapture /\ state.validated[r] # Capture
  /\ state' = [state EXCEPT !.validated[r] = NoCapture]

CatalogNext ==
  \/ \E r \in Readers:
       BeginListing(r) \/ CatalogReuse(r) \/ Enqueue(r) \/ RejectObsoleteCapture(r)
  \/ FinishListing \/ CatalogInvalidation \/ ReplaceTransport

(* A retired binding can still be cloned until close is scheduled. A
   notification already admitted under the read gate can finish while close
   shuts the service down; the write barrier waits for it. *)
AcquireLease(r) ==
  /\ InScenario("retirement")
  /\ state.phase = "open" /\ r \notin state.leases
  /\ state' = [state EXCEPT !.leases = @ \cup {r}]
ReleaseLease(r) ==
  /\ InScenario("retirement")
  /\ r \in state.leases
  /\ state' = [state EXCEPT !.leases = @ \ {r}]
Retire ==
  /\ InScenario("retirement")
  /\ ~state.retired
  /\ state' = [state EXCEPT !.retired = TRUE]
ScheduleClose ==
  /\ InScenario("retirement")
  /\ state.retired /\ state.leases = {} /\ state.phase = "open"
  /\ state' = [state EXCEPT !.phase = "scheduled"]
FenceRuntime ==
  /\ InScenario("retirement")
  /\ state.phase = "scheduled"
  /\ state' = [state EXCEPT !.phase = "fenced"]
AdmitNotification ==
  /\ InScenario("retirement")
  /\ state.phase \in {"open", "scheduled"} /\ state.notification = "idle"
  /\ state' = [state EXCEPT !.notification = "admitted",
                             !.lateAdmission = state.phase \notin {"open", "scheduled"}]
ApplyNotification ==
  /\ InScenario("retirement")
  /\ state.notification = "admitted"
  /\ state' = [state EXCEPT !.notification = "applied"]
StopService ==
  /\ InScenario("retirement")
  /\ state.phase = "fenced" /\ ~state.serviceStopped
  /\ state' = [state EXCEPT !.serviceStopped = TRUE]
CrossCallGate ==
  /\ InScenario("retirement")
  /\ state.phase = "fenced" /\ state.serviceStopped
  /\ state.notification # "admitted"
  /\ state' = [state EXCEPT !.crossed = TRUE, !.phase = "settling"]
FinishPhysical(proven) ==
  /\ InScenario("retirement")
  /\ state.phase = "settling"
  /\ state' = [state EXCEPT !.phase = "terminal", !.failure = ~proven]
PublishFailure ==
  /\ InScenario("retirement")
  /\ state.phase = "terminal" /\ state.failure /\ ~state.recorded
  /\ state' = [state EXCEPT !.recorded = TRUE]
ReleaseAdmission ==
  /\ InScenario("retirement")
  /\ state.phase = "terminal" /\ (~state.failure \/ state.recorded)
  /\ ~state.admissionReleased
  /\ state' = [state EXCEPT !.admissionReleased = TRUE]
PublishCompletion ==
  /\ InScenario("retirement")
  /\ state.phase = "terminal" /\ state.admissionReleased
  /\ state' = [state EXCEPT !.phase = "finished"]

RetirementNext ==
  \/ \E r \in Readers: AcquireLease(r) \/ ReleaseLease(r)
  \/ Retire \/ ScheduleClose \/ FenceRuntime
  \/ AdmitNotification \/ ApplyNotification \/ StopService \/ CrossCallGate
  \/ \E proven \in BOOLEAN: FinishPhysical(proven)
  \/ PublishFailure \/ ReleaseAdmission \/ PublishCompletion

Next ==
  \/ ConnectionNext
  \/ CatalogNext
  \/ RetirementNext

Spec == Init /\ [][Next]_vars /\ WF_vars(DrainProgress)
DrainSettles ==
  (IF scenario = "connection" THEN state.closing /\ state.phase = "suspended" ELSE FALSE)
    ~> (IF scenario = "connection" THEN state.phase = "closed" ELSE FALSE)

NegotiatedBeforeUse ==
  IF scenario = "connection" THEN state.held # {} => state.negotiated ELSE TRUE
ConnectOwnsCleanup ==
  IF scenario = "connection" THEN
    (state.phase \in {"connecting", "startupCleanup", "predecessorCleanup"})
      <=> state.owner # 0
  ELSE TRUE
SuspendedCloseRetained ==
  IF scenario = "connection" THEN
    state.pendingClose <=> state.phase \in {"suspended", "predecessorCleanup", "drainCleanup"}
  ELSE TRUE
FreshCatalogReuse ==
  IF scenario = "catalog" THEN state.accepted = state.observed ELSE TRUE
FreshEnqueue ==
  IF scenario = "catalog" THEN
    \/ state.enqueued = NoCapture
    \/ /\ state.enqueued.epoch = state.enqueueEpoch
       /\ state.enqueued.generation = state.enqueueGeneration
  ELSE TRUE
CloseWithoutLeases ==
  IF scenario = "retirement" THEN state.phase # "open" => state.leases = {} ELSE TRUE
AdmittedNotificationOnlyWhileOpen ==
  IF scenario = "retirement" THEN ~state.lateAdmission ELSE TRUE
NotificationFenced ==
  IF scenario = "retirement" THEN state.crossed => state.notification # "admitted" ELSE TRUE
CompletionHasEvidence ==
  IF scenario = "retirement" THEN
    state.phase = "finished" => state.admissionReleased /\ (~state.failure \/ state.recorded)
  ELSE TRUE

(* Failed settlement must be retained and block replacement. *)
PredecessorFailureBlocksReplacement ==
  IF scenario = "connection" THEN
    state.unproven => /\ state.phase # "connecting" /\ state.phase # "healthy"
  ELSE TRUE

NoForgottenSettlement ==
  IF scenario = "connection" THEN
    state.phase = "closed" /\ ~state.failure => ~state.unproven /\ ~state.pendingClose
  ELSE TRUE
=============================================================================
