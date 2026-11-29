---------------------------- MODULE Pane ----------------------------
(* fux's pane-folder protocol, FORMAT 2 (FORMAT.md sections 3.1 to 3.5): the names of one
   workspace, the folders (one per run), a folder's files and flock, and the processes that
   use them: fux start, the holder, a committed read (lib/text), lib/held, fux wait and
   lib/close. A folder is named by the run that made it (1..NR); 0 = none.
   Each switch below is one rule of FORMAT 2; FALSE puts the FORMAT 1 rule back. *)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Names,          \* pane names in the workspace
          NR,             \* how many runs (= starts that claim a folder)
          MaxGen,         \* highest generation a holder writes (even)
          BlockingLock,   \* fux start: flock blocking (F2) vs try_lock once (F1)
          StrictTogether, \* a dead holder never makes a read whole (F2) vs whole || !held (F1)
          CheckRun,       \* a committed read also compares run before and after (F2)
          WaitNeedsRun,   \* fux wait refuses a folder with no run (F2)
          LogOdd,         \* the holder appends to log only while generation is odd (F2) vs at any time (F1)
          WaitOddLost,    \* fux wait says lost at an odd generation (F2) vs whatever state says (F1)
          Actors          \* which of "look" "read" "wait" "close" "log" run (starters and holders always)

Runs  == 1..NR
Alive == {"birth", "run", "state", "wA", "wB", "rm", "even", "idle", "over"}
Ended == {"done", "failed", "taken", "lockfail"}   \* how a start can end

VARIABLES
  where,   \* where[r]: the name folder r has, or "none" (not made), "closed" (.closed.X/pane), "gone" (rm -rf)
  hasRun,  \* the file `run` is there (written once, by the holder): the commit of birth
  gen,     \* `generation` (0 = no file yet)
  fa, fb,  \* two frame files (say main/lines and main/screen): the round that wrote them, 0 = none
  state,   \* `state`: "none" until the outcome, then "exited" (written in the last round only)
  ctl,     \* `in` and `ctl` are there (made and removed together; `ctl` is the sentinel)
  log,     \* lines the holder appended to `log`
  dirty,   \* (history) the holder changed something in its folder since the read's first look at generation
  excl,    \* the folder's exclusive flock is held (by the starter, then the holder it hands it to)
  shared,  \* who holds a shared flock on the folder: "l" (lib/held), "w" (fux wait)
  hpc,     \* holder of run r: "none" (not spawned), Alive, "dead"
  spc,     \* fux start of run r
  lk,      \* lib/held: holds folder f shared for a moment
  rd,      \* the committed read
  wt,      \* fux wait
  cl       \* lib/close

vars == <<where, hasRun, gen, fa, fb, state, ctl, log, dirty, excl, shared, hpc, spc, lk, rd, wt, cl>>

\* What a path NAME reaches now (a read by path sees whatever folder has the name).
At(n)      == IF \E r \in Runs : where[r] = n THEN CHOOSE r \in Runs : where[r] = n ELSE 0
Of(n, x)   == <<At(n), IF At(n) = 0 THEN 0 ELSE x[At(n)]>>      \* <<the folder, its file x>>; 0: none
ReadRun(n) == IF At(n) # 0 /\ hasRun[At(n)] THEN At(n) ELSE 0
Even(g)    == g > 0 /\ g % 2 = 0

Init ==
  /\ where = [r \in Runs |-> "none"] /\ hasRun = [r \in Runs |-> FALSE]
  /\ gen = [r \in Runs |-> 0] /\ fa = [r \in Runs |-> 0] /\ fb = [r \in Runs |-> 0]
  /\ state = [r \in Runs |-> "none"] /\ ctl = [r \in Runs |-> FALSE]
  /\ log = [r \in Runs |-> 0] /\ dirty = [r \in Runs |-> FALSE]
  /\ excl = [r \in Runs |-> FALSE] /\ shared = [r \in Runs |-> {}]
  /\ hpc = [r \in Runs |-> "none"] /\ spc = [r \in Runs |-> "idle"]
  /\ lk = [pc |-> "idle", f |-> 0]
  /\ rd = [pc |-> "idle", n |-> "none", run1 |-> 0, g1 |-> <<0, 0>>, a |-> <<0, 0>>, b |-> <<0, 0>>,
           g2 |-> <<0, 0>>, dirty |-> FALSE]
  /\ wt = [pc |-> "idle", f |-> 0, out |-> "none", g |-> 0]
  /\ cl = [pc |-> "idle", f |-> 0]

---------------------------------------------------------------------------
(* 3.1 Birth, fux start: mkdir (the claim), flock, spawn the holder, wait for its line. *)
SSet(r, pc) == spc' = [spc EXCEPT ![r] = pc] /\ UNCHANGED <<hasRun, gen, fa, fb, state, ctl, log, dirty, shared, lk, rd, wt, cl>>
Claim(r) == /\ spc[r] = "idle" /\ \A q \in Runs : q < r => spc[q] # "idle"
            /\ \E n \in Names : IF At(n) = 0 THEN where' = [where EXCEPT ![r] = n] /\ SSet(r, "lock")
                                             ELSE UNCHANGED where /\ SSet(r, "taken")   \* EEXIST
            /\ UNCHANGED <<excl, hpc>>
\* The lock, and with it held the spawn (nothing sees the step between: the lock is held).
Lock(r) == /\ spc[r] = "lock" /\ UNCHANGED where
           /\ IF shared[r] = {}
              THEN excl' = [excl EXCEPT ![r] = TRUE] /\ hpc' = [hpc EXCEPT ![r] = "birth"] /\ SSet(r, "waitup")
              ELSE ~BlockingLock /\ SSet(r, "lockfail") /\ UNCHANGED <<excl, hpc>>      \* F2: waits
\* The holder's line comes after its first round (generation 2); else the holder is gone.
WaitUp(r) == /\ spc[r] = "waitup" /\ (gen[r] >= 2 \/ hpc[r] = "dead")
             /\ SSet(r, IF gen[r] >= 2 THEN "done" ELSE "failed") /\ UNCHANGED <<where, excl, hpc>>

(* The holder. 3.1 steps 4 and 5: main/, in, ctl and generation 1 (one step: nothing here tells
   them apart), then run. 3.2: a round is odd generation, the files, even generation. The last
   round also writes state and removes in and ctl. Each step changes its folder: it is dirty
   for a read that is between its two looks at generation. *)
HStep(r, from, to) == /\ hpc[r] = from /\ hpc' = [hpc EXCEPT ![r] = to]
                      /\ dirty' = [dirty EXCEPT ![r] = @ \/ rd.pc \in {"A", "B", "g2"}]
                      /\ UNCHANGED <<where, excl, shared, spc, lk, rd, wt, cl>>
HBirth(r)  == /\ HStep(r, "birth", "run") /\ ctl' = [ctl EXCEPT ![r] = TRUE] /\ gen' = [gen EXCEPT ![r] = 1]
              /\ UNCHANGED <<hasRun, fa, fb, state, log>>
HRun(r)    == HStep(r, "run", "wA") /\ hasRun' = [hasRun EXCEPT ![r] = TRUE] /\ UNCHANGED <<gen, fa, fb, state, ctl, log>>
HRound(r)  == /\ gen[r] < MaxGen /\ \E last \in BOOLEAN : HStep(r, "idle", IF last THEN "state" ELSE "wA")
              /\ gen' = [gen EXCEPT ![r] = @ + 1] /\ UNCHANGED <<hasRun, fa, fb, state, ctl, log>>
HState(r)  == HStep(r, "state", "wA") /\ state' = [state EXCEPT ![r] = "exited"] /\ UNCHANGED <<hasRun, gen, fa, fb, ctl, log>>
HWriteA(r) == HStep(r, "wA", "wB") /\ fa' = [fa EXCEPT ![r] = (gen[r] + 1) \div 2] /\ UNCHANGED <<hasRun, gen, fb, state, ctl, log>>
HWriteB(r) == /\ HStep(r, "wB", IF state[r] = "none" THEN "even" ELSE "rm")
              /\ fb' = [fb EXCEPT ![r] = (gen[r] + 1) \div 2] /\ UNCHANGED <<hasRun, gen, fa, state, ctl, log>>
HRm(r)     == HStep(r, "rm", "even") /\ ctl' = [ctl EXCEPT ![r] = FALSE] /\ UNCHANGED <<hasRun, gen, fa, fb, state, log>>
HEven(r)   == /\ HStep(r, "even", IF state[r] = "none" THEN "idle" ELSE "over")
              /\ gen' = [gen EXCEPT ![r] = @ + 1] /\ UNCHANGED <<hasRun, fa, fb, state, ctl, log>>
\* One line on stderr, at any step: F2 only while generation is odd (or not there yet).
HLog(r)    == /\ "log" \in Actors /\ hpc[r] \in Alive /\ log[r] = 0 /\ (LogOdd => ~Even(gen[r]))
              /\ HStep(r, hpc[r], hpc[r]) /\ log' = [log EXCEPT ![r] = 1] /\ UNCHANGED <<hasRun, gen, fa, fb, state, ctl>>
\* The holder goes: its lock drops, its files stay as they are.
HGo(r)     == /\ hpc' = [hpc EXCEPT ![r] = "dead"] /\ excl' = [excl EXCEPT ![r] = FALSE]
              /\ UNCHANGED <<where, hasRun, gen, fa, fb, state, ctl, log, dirty, shared, spc, lk, rd, wt, cl>>
\* Its own exit: after the last round, or 3.4 step 3: awake between rounds it finds no ctl and leaves, writing no state.
HEnd(r)    == (hpc[r] = "over" \/ (hpc[r] = "idle" /\ ~ctl[r])) /\ HGo(r)
\* 3.5 Death: kill -9 at any step (also the failed spawn of 3.1 step 6). HEnd is the orderly part of it.
HCrash(r)  == hpc[r] \in Alive /\ HGo(r)

---------------------------------------------------------------------------
(* 3.3 Committed read of a pane by its path: run (stop if there is none), then generation, two
   files, generation, run. Whole, or probe the lock: held, try again or give up; free, torn for good. *)
RKeep == "read" \in Actors /\ UNCHANGED <<where, hasRun, gen, fa, fb, state, ctl, log, excl, shared, hpc, spc, lk, wt, cl>>
RSet  == RKeep /\ UNCHANGED dirty
RRun1 == rd.pc = "idle" /\ RSet /\ \E n \in Names : ReadRun(n) # 0 /\ rd' = [rd EXCEPT !.pc = "g1", !.n = n, !.run1 = ReadRun(n)]
RGen1 == rd.pc = "g1" /\ RSet /\ rd' = [rd EXCEPT !.pc = "A", !.g1 = Of(rd.n, gen)]
RA    == rd.pc = "A" /\ RSet /\ rd' = [rd EXCEPT !.pc = "B", !.a = Of(rd.n, fa)]
RB    == rd.pc = "B" /\ RSet /\ rd' = [rd EXCEPT !.pc = "g2", !.b = Of(rd.n, fb)]
RGen2 == /\ rd.pc = "g2" /\ RKeep /\ dirty' = [r \in Runs |-> FALSE]
         /\ rd' = [rd EXCEPT !.pc = "run2", !.g2 = Of(rd.n, gen), !.dirty = At(rd.n) # 0 /\ dirty[At(rd.n)]]
RRun2 == /\ rd.pc = "run2" /\ RSet     \* the reader sees the numbers ([2]), not which folder they came from
         /\ rd' = [rd EXCEPT !.pc = IF Even(rd.g1[2]) /\ rd.g1[2] = rd.g2[2] /\ (CheckRun => rd.run1 = ReadRun(rd.n))
                                    THEN "whole" ELSE "probe"]
\* F1 certified a read whose holder was not there (whole || !held); an empty path counted as not held.
RProbe == /\ rd.pc = "probe" /\ RSet
          /\ IF At(rd.n) # 0 /\ excl[At(rd.n)]
             THEN \E again \in BOOLEAN : rd' = [rd EXCEPT !.pc = IF again THEN "g1" ELSE "torn"]
             ELSE rd' = [rd EXCEPT !.pc = IF StrictTogether THEN "torn" ELSE "whole"]

(* lib/held on a folder by its path (a script, the read's own probe): a shared flock, held a moment. *)
LSet == "look" \in Actors /\ UNCHANGED <<where, hasRun, gen, fa, fb, state, ctl, log, dirty, excl, hpc, spc, rd, wt, cl>>
Look   == /\ lk.pc = "idle" /\ LSet /\ \E n \in Names : /\ At(n) # 0 /\ ~excl[At(n)] /\ lk' = [pc |-> "held", f |-> At(n)]
                                                        /\ shared' = [shared EXCEPT ![At(n)] = @ \cup {"l"}]
Unlook == lk.pc = "held" /\ LSet /\ lk' = [lk EXCEPT !.pc = "done"] /\ shared' = [shared EXCEPT ![lk.f] = @ \ {"l"}]

(* 3.4 step 4, fux wait: enter the folder, refuse one with no run, shared flock (blocking), print state. *)
WSet(w, s) == "wait" \in Actors /\ wt' = w /\ shared' = s
              /\ UNCHANGED <<where, hasRun, gen, fa, fb, state, ctl, log, dirty, excl, hpc, spc, lk, rd, cl>>
WEnter == /\ wt.pc = "idle" /\ \E n \in Names : At(n) # 0 /\
             WSet([wt EXCEPT !.f = At(n), !.pc = IF WaitNeedsRun /\ ~hasRun[At(n)] THEN "refused" ELSE "lock"], shared)
WLock  == wt.pc = "lock" /\ ~excl[wt.f] /\ WSet([wt EXCEPT !.pc = "read"], [shared EXCEPT ![wt.f] = @ \cup {"w"}])
\* (An odd generation is a round that never ended: its state certifies nothing.)
WRead  == /\ wt.pc = "read"
          /\ WSet([wt EXCEPT !.pc = "release", !.g = gen[wt.f],
                   !.out = IF state[wt.f] = "none" \/ (WaitOddLost /\ ~Even(gen[wt.f])) THEN "lost" ELSE state[wt.f]], shared)
WDone  == wt.pc = "release" /\ WSet([wt EXCEPT !.pc = "out"], [shared EXCEPT ![wt.f] = @ \ {"w"}])

(* 3.4 step 2, lib/close on a pane (a folder with a run): mv it to .closed.X/pane, rm in and ctl,
   fux wait there (returns once the flock is free), rm -rf. *)
CSet == "close" \in Actors /\ UNCHANGED <<hasRun, gen, fa, fb, state, log, dirty, excl, shared, hpc, spc, lk, rd, wt>>
CMove == /\ cl.pc = "idle" /\ CSet /\ UNCHANGED ctl
         /\ \E n \in Names : ReadRun(n) # 0 /\ where' = [where EXCEPT ![At(n)] = "closed"] /\ cl' = [pc |-> "rm", f |-> At(n)]
CRm   == cl.pc = "rm" /\ CSet /\ ctl' = [ctl EXCEPT ![cl.f] = FALSE] /\ cl' = [cl EXCEPT !.pc = "wait"] /\ UNCHANGED where
CWait == /\ cl.pc = "wait" /\ ~excl[cl.f] /\ CSet /\ UNCHANGED ctl
         /\ where' = [where EXCEPT ![cl.f] = "gone"] /\ cl' = [cl EXCEPT !.pc = "done"]

Next ==
  \/ \E r \in Runs : \/ Claim(r) \/ Lock(r) \/ WaitUp(r)
                     \/ HBirth(r) \/ HRun(r) \/ HRound(r) \/ HState(r) \/ HWriteA(r) \/ HWriteB(r)
                     \/ HRm(r) \/ HEven(r) \/ HLog(r) \/ HEnd(r) \/ HCrash(r)
  \/ RRun1 \/ RGen1 \/ RA \/ RB \/ RGen2 \/ RRun2 \/ RProbe
  \/ Look \/ Unlook
  \/ WEnter \/ WLock \/ WRead \/ WDone
  \/ CMove \/ CRm \/ CWait

Spec == Init /\ [][Next]_vars
Sym  == Permutations(Names)

---------------------------------------------------------------------------
(* Bug 1: a start never fails because someone looked at its folder. *)
StartNotRefused == \A r \in Runs : spc[r] # "lockfail"
(* Bug 2: a whole read never mixes two rounds of one run. *)
FrameWhole == rd.pc = "whole" /\ rd.a[1] = rd.b[1] => rd.a[2] = rd.b[2]
(* Bug 3: a whole read is all of the run it read first. *)
RunWhole == rd.pc = "whole" => rd.a[1] = rd.run1 /\ rd.b[1] = rd.run1
(* fux wait says "over" only of a run that will not live afterwards. *)
WaitMeansOver == wt.pc = "out" => hpc[wt.f] \notin Alive \cup {"none"} \/ spc[wt.f] \in Ended
(* 3.4 step 4: fux wait says lost of a folder whose generation was odd when it read state. *)
WaitTorn == wt.pc \in {"release", "out"} /\ ~Even(wt.g) => wt.out = "lost"
(* Rule 4: two equal even reads of one folder's generation: its holder changed nothing between them. *)
Bracket == rd.pc \in {"run2", "probe", "whole", "torn"} /\ rd.g1 = rd.g2 /\ Even(rd.g1[2]) => ~rd.dirty
(* 3.2 and 3.4: a committed last round has removed in and ctl; lib/close removes only a folder whose holder is gone. *)
CloseOrder == \A r \in Runs : /\ state[r] # "none" /\ Even(gen[r]) => ~ctl[r]
                              /\ where[r] = "gone" => hpc[r] = "dead"

TypeOK == /\ \A r \in Runs : where[r] \in Names \cup {"none", "closed", "gone"}
          /\ \A n \in Names : Cardinality({r \in Runs : where[r] = n}) <= 1
          /\ \A r \in Runs : gen[r] \in 0..MaxGen /\ log[r] \in 0..1 /\ hpc[r] \in Alive \cup {"none", "dead"}
=============================================================================
