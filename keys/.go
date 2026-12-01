#!/bin/sh
# .go next|prev|last|N|NAME|=NAME [WORKSPACE]: shows a tab of WORKSPACE (its directory; default: the one
# shown), and says in the viewer's corner which: `4/9 build · make`. N counts the tabs in the
# order the viewer has them (the order they were born, 1 first); last is the tab shown before this one.
# Next and prev count from `pane`; the tab left, noted for `last`, is `shown` if the key's folder has
# that link (the picker's, where `pane` is the tab chosen), else `pane`.
# Run by a key's script, in its folder. It notes in the cache ($XDG_CACHE_HOME, else ~/.cache, in
# fux-keys/) the tab it leaves, for `last`, and the notices of the two tabs as seen: the picker
# (.picker) marks a tab with a newer one.
# .go --seen PANE-DIRECTORY: notes that pane's notices as seen, and nothing else.
# .go --tabs WORKSPACE: prints the names of its tabs, in the viewer's order, a line each.
c=${XDG_CACHE_HOME:-$HOME/.cache}/fux-keys
seen() {
  r= seen=0
  [ -f "$1/run" ] && read -r r < "$1/run" && [ -n "$r" ] || return 0
  [ -f "$1/notice" ] && read -r seen _ < "$1/notice"
  mkdir -p "$c/seen" && printf '%s\n' "${seen:-0}" > "$c/seen/$r"
}
# tabs WORKSPACE: the viewer's order is the mtime of each tab's `run`, to the nanosecond, then the
# name. `ls -t` cannot give it (it breaks ties by name the other way round when reversed, and
# busybox's counts whole seconds): `stat` can, as `-c` (GNU, busybox) or `-f` (macOS, the BSDs).
# Only the tabs' names are given it, so its lines are NAME/run SECONDS then the time: `%y`'s
# `DATE HH:MM:SS[.FRACTION] [ZONE]` (no fraction, or no zone, in some busybox builds: the fraction
# is then 0), or `%.9Fm`'s SECONDS.NANOSECONDS (BSD stat prints tv_sec and tv_nsec as two integers,
# `%lld.%09ld`, not a float). Each field is checked; a line that fails is left out.
tabs() (
  set +f; cd "$1" 2> /dev/null || exit 0
  set --
  for d in */; do
    d=${d%/}
    case $d in '' | -* | .* | *[!A-Za-z0-9._-]*) continue ;; esac
    [ ${#d} -le 64 ] && [ -f "$d/run" ] && set -- "$@" "$d/run"
  done
  [ $# -gt 0 ] || exit 0
  if stat -c %Y / > /dev/null 2>&1; then stat -c '%n %Y %y' -- "$@"; else stat -f '%N %m %.9Fm' -- "$@"; fi 2> /dev/null |
    awk '
      $1 !~ /^[A-Za-z0-9_][A-Za-z0-9._-]*\/run$/ || $2 !~ /^[0-9]+$/ { next }
      {
        n = $1; sub(/\/run$/, "", n); f = ""
        if (NF >= 4 && $4 ~ /^[0-9]+:[0-9]+:[0-9]+\.[0-9]+$/) { f = $4; sub(/^[^.]*\./, "", f) }
        else if (NF == 3 && $3 ~ /^[0-9]+\.[0-9]+$/) { f = $3; sub(/^[^.]*\./, "", f) }
        printf "%s %s %s\n", $2, substr(f "000000000", 1, 9), n
      }' | LC_ALL=C sort -k1,1n -k2,2 -k3,3 | awk '{ print $3 }'
)
[ "$1" = --seen ] && { seen "$2"; exit 0; }
[ "$1" = --tabs ] && { tabs "$2"; exit 0; }
t=$1 w=${2:-$(readlink workspace)}
[ -n "$w" ] || exit 0
now= p=$(readlink pane 2>/dev/null) && [ "${p%/*}" = "$w" ] && now=${p##*/}
was=$now; q=$(readlink shown 2>/dev/null) && was= && [ "${q%/*}" = "$w" ] && was=${q##*/}
# (A tab's name has no blank.)
set -f; set -- $(tabs "$w"); set +f
n=$#
[ "$n" -gt 0 ] || { echo "no tabs here"; exit 0; }
at=0 i=0
for x; do i=$((i + 1)); [ "$x" = "$now" ] && at=$i; done
place() { j=0 i=0; for x; do i=$((i + 1)); [ "$x" = "$want" ] && j=$i; done; }
case $t in
  # (=NAME: a tab by its name, even one named as a number or as next, prev, last.)
  =?*) want=${t#=}; place "$@"; [ "$j" -gt 0 ] || { printf 'no tab %s\n' "${t#=}"; exit 0; } ;;
  next) j=$((at % n + 1)) ;;
  prev) j=$((at <= 1 ? n : at - 1)) ;;
  last)
    want=; [ -f "$c/last/${w##*/}" ] && read -r want < "$c/last/${w##*/}"
    place "$@"
    [ "$j" -gt 0 ] || { echo "no tab was shown before this one"; exit 0; } ;;
  '' | *[!0-9]*) want=$t; place "$@"; [ "$j" -gt 0 ] || { printf 'no tab %s\n' "$t"; exit 0; } ;;
  *) j=$t; [ "$j" -ge 1 ] && [ "$j" -le "$n" ] || { printf 'no tab %s: there are %s\n' "$t" "$n"; exit 0; } ;;
esac
eval "to=\${$j}"
if [ -n "$was" ] && [ "$was" != "$to" ]; then
  mkdir -p "$c/last" && printf '%s\n' "$was" > "$c/last/${w##*/}"
  seen "$w/$was"
fi
seen "$w/$to"
# (The title is a program's, one line with no control character but what a program may say: it is
# printed as text, never read by echo, whose backslashes would make it lines of commands.)
title=; [ -f "$w/$to/title" ] && IFS= read -r title < "$w/$to/title"
case $title in *[[:cntrl:]]*) title=$(printf '%s' "$title" | LC_ALL=C tr '\001-\037\177' ' ') ;; esac
printf 'pane %s\n' "$to"
printf '%s\n' "$j/$n $to${title:+ · $title}"
