#!/bin/sh
# check.sh [CONFIG...]: runs TLC on Pane.tla with each CONFIG (a .cfg here; default: every gate config),
# output in out/CONFIG.out, and fails unless each ends as expected: a counterexample (TLC's 12) for
# F1*, none (0) for F2*. Each run is bounded to 10 minutes and 4 GiB. TLA2TOOLS names the jar.
cd "$(dirname "$0")" || exit
jar=${TLA2TOOLS:-../tools/tla2tools.jar}
[ $# -gt 0 ] || set -- F1-bug1 F2-bug1 F1-bug2 F2-bug2 F1-bug3 F2-bug3 F1-wait F2-wait F1-waitodd F1-rule4 F2-rule4
mkdir -p out
for c in "$@"; do
  c=${c%.cfg}
  timeout 600 java -Xmx4g -XX:+UseParallelGC -cp "$jar" tlc2.TLC -workers 4 -deadlock -noGenerateSpecTE \
    -metadir "${TMPDIR:-..}/tlc-states-$c" -config "$c.cfg" Pane.tla > "out/$c.out" 2>&1
  got=$?
  rm -rf "${TMPDIR:-..}/tlc-states-$c"
  case $c in F1*) want=12 ;; *) want=0 ;; esac
  [ "$got" = "$want" ] && echo "$c: ok ($got)" || echo "$c: exit $got, expected $want"
done | tee out/summary
! grep -q expected out/summary
