#!/bin/sh
# gen.sh: writes the .cfg files. A config is FORMAT 2 with at most one rule put back to FORMAT 1.
# cfg NAME ACTORS RULE-PUT-BACK INVARIANT...
cd "$(dirname "$0")" || exit
cfg() {
  name=$1 actors=$2 back=$3; shift 3
  {
    printf 'SPECIFICATION Spec\nSYMMETRY Sym\nCONSTANTS\n  Names = {%s}\n  NR = 2\n  MaxGen = %s\n' "${NAMES:-a, b}" "${MAXGEN:-4}"
    for rule in BlockingLock StrictTogether CheckRun WaitNeedsRun LogOdd WaitOddLost; do
      [ "$rule" = "$back" ] && v=FALSE || v=TRUE
      printf '  %s = %s\n' "$rule" "$v"
    done
    printf '  Actors = {%s}\nINVARIANTS TypeOK %s\n' "$actors" "$*"
  } > "$name.cfg"
}
cfg F1-bug1 '"look"' BlockingLock StartNotRefused
cfg F2-bug1 '"look"' none StartNotRefused
cfg F1-bug2 '"read"' StrictTogether FrameWhole
cfg F2-bug2 '"read"' none FrameWhole
cfg F1-bug3 '"read", "close"' CheckRun RunWhole
cfg F2-bug3 '"read", "close"' none RunWhole CloseOrder
cfg F1-wait '"wait"' WaitNeedsRun WaitMeansOver
cfg F2-wait '"wait"' none WaitMeansOver WaitTorn
cfg F1-waitodd '"wait"' WaitOddLost WaitTorn
cfg F1-rule4 '"read", "log"' LogOdd Bracket
cfg F2-rule4 '"read", "log"' none Bracket
# Every actor at once, one name.
NAMES=a MAXGEN=2 cfg F2-all '"look", "read", "wait", "close", "log"' none StartNotRefused FrameWhole RunWhole WaitMeansOver Bracket CloseOrder
