#!/bin/sh
# Temporary: what macOS's sh and awk make of the picker's text (removed once understood).
set -x
uname -a; sw_vers 2>/dev/null; locale; awk --version 2>&1 | head -1; awk -V 2>&1 | head -1
ls -l /bin/sh; /bin/sh --version 2>&1 | head -1
k=$(cd "$(dirname "$0")/../../keys" && pwd)
# The caption of the folder x, as .picker makes it.
cap=; { IFS= read -r cap; } < "$k/C-b.d/x/.about"; cap="$cap…"
printf '%s' "$cap" | od -c
LC_ALL=C awk 'BEGIN { s = "close\342\200\246"; print "length", length(s); print "length %c 200:", length(sprintf("%c", 200)); n = 0; for (i = 1; i < 256; i++) ORD[sprintf("%c", i)] = i; for (x in ORD) n++; print "ORD keys", n }'
LC_ALL=C awk 'BEGIN { print ENVIRON["X"] }' X="$cap" | od -c
X="$cap" LC_ALL=C awk 'BEGIN { print ENVIRON["X"] }' | od -c
# A frame of the picker's, 80 by 24, of one tab, with the keys' strip as .picker builds it.
d=$(mktemp -d)
T=$(printf '\t') GS=$(printf '\035') RS=$(printf '\034')
printf 'one\t1\t2\t0\t1\tone\ttitle\t~\truns\t/x\t-\t/x\n' > "$d/rows"
keys="c${GS}new tab${RS}x${GS}${cap}${RS}o${GS}output${RS}"
printf '%s' "$keys" | od -c | head -5
ROWS=$d/rows MODE=t SEL= DEF=one OP= FILTERING= F= COLS=80 LINES=24 WSNAME=main POS='1/1 one' NT=1 NWL= NWA= \
  KEYS=$keys PROMPT= MSG= STATE=$d/state LC_ALL=C awk -f "$k/.picker.awk" > "$d/frame"
echo "awk exit $?"
od -c "$d/frame" | tail -12
tr '\033' '^' < "$d/frame" | tr '\r' '\n' | tail -4
rm -rf "$d"
