# Pane.tla: a model of fux's pane-folder protocol, FORMAT 2

The model is trimmed to the signed contract (FORMAT.md sections 3.1 to 3.5): birth, a round, a
committed read, close and `fux wait`, death. Restore, the layout, the workspace lock, settle and
jobs are gone from it, with `TileKept`, `RestoreMovesChecked` and their configs.

- Each FORMAT 1 mutation gives a counterexample, in at most 2 seconds.
- Each FORMAT 2 config passes its whole state space.
- The gate takes about 7 minutes on 4 cores, under 4 GiB. `F2-bug3` is 5 minutes of it.

Files:
- `Pane.tla`: the model, 188 lines, plain TLA+.
- `gen.sh`: writes the `.cfg` files.
- `check.sh`: runs the gate, and fails unless each config ends as expected.
- `trace.py`: prints a TLC counterexample as one line per step.
- `README.md`: how to run it.

How it is built:
- A folder is named by the run that made it (`NR = 2` runs). There are two names, `{a, b}`, under
  a symmetry. `MaxGen = 4` allows two rounds.
- Every step of every process is an action. A holder can be killed at every step (`HCrash`): its
  lock drops and its files stay.
- Each FORMAT 2 rule is a boolean constant, and `FALSE` puts the FORMAT 1 rule back. A config
  `F1-X` is FORMAT 2 with exactly one rule put back, so its trace has to come from that rule.
  `F2-X` has the same actors and bounds with every rule on.
- `Actors` chooses which of `look`, `read`, `wait`, `close`, `log` run. Starters and holders
  always run.

## Results

A FORMAT 1 run stops at its first counterexample, so its state count is partial, and with 4
workers it and the trace's length change a little from run to run. A FORMAT 2 run is exhaustive:
"states" is distinct states, the queue ended empty, and the counts were the same in two runs.

| Gate | Invariant | Rule (constant) | FORMAT 1 (`F1-X`) | FORMAT 2 (`F2-X`) |
|---|---|---|---|---|
| bug 1 | `StartNotRefused`: no start ends `lockfail` | `BlockingLock` | violated: 3 steps, 80 states, <1 s | holds: 13,983 states, depth 33, <1 s |
| bug 2 | `FrameWhole`: a whole read does not mix two rounds of one run | `StrictTogether` | violated: 13 steps, 3,350 states, <1 s | holds: 2,023,089 states, depth 41, 15 s |
| bug 3 | `RunWhole`: a whole read is all of the run it read first | `CheckRun` | violated: 18 steps, 328,992 states, 2 s | holds (with `CloseOrder`): 35,126,063 states, depth 44, 5 min |
| wait | `WaitMeansOver`: `fux wait` says "over" only of a run that will not live afterwards | `WaitNeedsRun` | violated: 6 steps, 180 states, <1 s | holds (with `WaitTorn`): 25,547 states, depth 35, <1 s |
| wait at an odd generation (`F1-waitodd`; its FORMAT 2 run is `F2-wait`) | `WaitTorn`: `fux wait` says `lost` of a folder whose `generation` was odd when it read `state` | `WaitOddLost` | violated: 14 steps, 2,164 states, <1 s | holds: as `F2-wait` |
| rule 4 | `Bracket`: two equal even reads of a folder's `generation` mean its holder changed nothing between them | `LogOdd` | violated: 13 steps, 5,053 states, <1 s | holds: 8,305,652 states, depth 43, 76 s |

Outside the gate, because it is close to the 10-minute cap:

| Config | Invariants | Result |
|---|---|---|
| `F2-all`: every actor, one name, `MaxGen = 2` (one round) | all six | holds, exhaustive: 75,151,895 states, depth 40, 9 min 20 s |

That run was before `WaitTorn` and the generation `fux wait` notes (`wt.g`) were added; it was
not run again, and does not check `WaitTorn`.

With `MaxGen = 4`, `F2-all` did not end in 10 minutes (74.6M states, queue still growing, no
violation), so only the one-round version is a full result.

The counterexamples (`./check.sh F1-bug2 && python3 trace.py out/F1-bug2.out`):

1. **`try_lock` once.** `fux start a` makes the folder (`Claim`). `lib/held` takes its lock shared
   for a moment (`Look`). The start's `try_lock` fails (`Lock` → `lockfail`), and the folder stays
   with no holder. Under FORMAT 2, `Lock` waits until the shared lock is dropped.
2. **`whole || !held`.** The holder writes generation 1, `run` and file A of round 1, and is
   killed before file B. The reader reads `generation` = 1, A = round 1, B = none and
   `generation` = 1. The probe finds the lock free, and FORMAT 1 certifies that as whole. Under
   FORMAT 2 a free lock makes the read torn, for good (3.3 step 4).
3. **Generation only, not run.** The reader reads `run` = run 1 at name `a`. `lib/close` moves
   run 1 away, and a new `fux start a` publishes its first round at generation 2. The reader then
   reads 2, both files and 2 again, all from run 2, and certifies them as the pane it began with.
   Under FORMAT 2 the second read of `run` differs, so the read is not whole.
4. **`fux wait` on a folder being born.** `fux wait a` enters a folder made a moment ago and gets
   its shared lock before the starter locks it. It prints `state lost`, and then the start goes
   on. Under FORMAT 2 it refuses a folder with no `run`.
6. **`fux wait` takes `state` at an odd generation.** The holder makes `generation` odd for its
   last round (`HRound`), writes `state` = exited (`HState`) and is killed (`HCrash`) before it
   makes `generation` even. `fux wait` takes the lock and prints `exited`, of a round that never
   ended. Under FORMAT 2 an odd `generation` makes it print `lost` (3.4 step 4).
5. **`log` written at an even generation.** The reader reads `generation` = 2. The holder, idle
   between rounds, appends a line to `log`. The reader reads 2 again: equal and even, yet the
   folder changed. Under FORMAT 2 the holder appends only while `generation` is odd.

## What the contract's details became

- **The last round removes `in` and `ctl`.** `HRound` chooses whether a round is the last. A last
  round writes `state` (`HState`), then the files, then removes `in` and `ctl` (`HRm`), and only
  then makes `generation` even. `CloseOrder` checks that a committed last round has no `ctl`.
- **`ctl` is the sentinel.** `lib/close` is three steps: `CMove`, `CRm`, `CWait`. A holder awake
  between rounds that finds no `ctl` leaves without writing `state` (`HEnd`). A holder already in
  a round finishes it first. `CloseOrder` also checks that `CWait` removes the folder only once
  the holder is gone.
- **`log` only while odd.** It matters to rule 4, so it is modelled, as a change to the folder
  (`HLog`) and not as a third frame file: no committed read takes `log` in, so `FrameWhole` and
  `RunWhole` cannot see it. `Bracket` can, and `LogOdd = FALSE` breaks it.
- **Rule 4.** `dirty[r]` records that holder r changed its folder while the reader was between
  its two reads of `generation`. `Bracket` says: the same folder, the same even number, so not
  dirty. `lib/close` removing `ctl` is not the holder, so it does not count. Two equal numbers
  from two folders are not rule 4's case: that is rule 6 and `RunWhole`.
- **Birth.** `main/`, `in`, `ctl` and `generation` = 1 are one step (`HBirth`), since nothing in
  the model can tell them apart; `run` is its own step. As two steps, `F2-bug3` did not end in
  10 minutes.

## What each action stands for

| Action | Contract | Code |
|---|---|---|
| `Claim` | 3.1 step 1 | `fux start`: `mkdir` of the pane folder; EEXIST is refused |
| `Lock` | 3.1 steps 2 and 3 | `fux start`: the blocking exclusive `flock`, then the spawn of `fux hold` with the locked descriptor |
| `WaitUp` | 3.1 step 7 | `fux start`: waits for the holder's line, and exits with its code |
| `HBirth` | 3.1 steps 4 and 5 | the holder: `main/`, `in`, `ctl`, `generation` = 1 |
| `HRun` | 3.1 step 5 | the holder: writes `run`, the commit of birth |
| `HRound` | 3.2 step 1 | the holder: makes `generation` odd |
| `HState` | 3.2 step 3 | the holder: `state`, in the last round |
| `HWriteA`, `HWriteB` | 3.2 step 3 | the holder: renames the changed files into place |
| `HRm` | 3.2 step 3 | the holder: removes `in` and `ctl`, in the last round |
| `HEven` | 3.2 step 4 | the holder: makes `generation` even |
| `HLog` | the `log` row of section 2 | the holder: a line on its stderr |
| `HEnd` | 3.4 step 3 | the holder: exits after its last round, or on finding no `ctl` |
| `HCrash` | 3.5; 3.1 step 6 | kill -9 of the holder, or its exit after a failed spawn |
| `RRun1` … `RRun2`, `RProbe` | 3.3 | `lib/text` (and any script's committed read); the probe is `lib/held` |
| `Look`, `Unlook` | the `held` row of section 2 | `lib/held DIR`: a shared `flock` for a moment |
| `WEnter` … `WDone` | 3.4 step 4 | `fux wait`; `WRead` says `lost` at an odd `generation` |
| `CMove`, `CRm`, `CWait` | 3.4 step 2 | `lib/close`: `mv`, `rm in` and `ctl`, then `fux wait` and `rm -rf` |

## What the model does not cover

- **The viewer, tabs, menus and `fux lib`** (3.6 to 3.8), and the `kill` and `resize` lines on
  `ctl` (3.4 step 1).
- **History rotation, `alt/`, `shown`, `pid`, `holder`, `.F.new` files** and the order of the
  files inside a round. Two frame files stand for all of them.
- **A round that fails** and stays odd for a retry (3.2 step 4). A crash at an odd generation is
  covered.
- **The 50 tries** of a committed read: the model retries any number of times, or gives up.
- **`lib/close`'s own `fux wait`** is one step (`CWait`: the lock is free), not the `wait` actor.
- **Crashes of anything but a holder**: a starter, a reader, `lib/close`.
- **Liveness.** Only safety is checked (`-deadlock` is on). "`fux wait` returns once the holder is
  gone" is not checked.
- **Bounds:** two runs, two names, two rounds, one reader, one wait, one close, one `log` line per
  holder. Generation wrap-around and three or more runs are outside them.
- **The link to the code is by names and review.** A change to the code that is not also made in
  the model goes unseen.

## Keeping it

- Run `./gen.sh && ./check.sh` in CI only when a protocol file changes: `fux start`, `fux wait`,
  the holder, `lib/text`, `lib/held`, `lib/close`, or sections 3.1 to 3.5 of FORMAT.md.
- Expected: every `F1-*` ends with a counterexample (TLC's exit 12), every `F2-*` with none (0).
- Change the model with the protocol, in the same PR. Delete it if its traces stop matching what
  the code does.
