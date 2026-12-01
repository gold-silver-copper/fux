#!/bin/sh
# .go next|prev|last|N|NAME|=NAME [WORKSPACE]: shows a tab of WORKSPACE (its directory; default: the one
# shown), and says in the viewer's corner which: `4/9 build · make`. N counts the tabs in the
# order the viewer has them (the order they were born, 1 first); last is the tab shown before this one.
# Run by a key's script, in its folder. It notes in the cache ($XDG_CACHE_HOME, else ~/.cache, in
# fux-keys/) the tab it leaves, for `last`, and the notices of the two tabs as seen: the picker
# (.picker) marks a tab with a newer one.
# .go --seen PANE-DIRECTORY: notes that pane's notices as seen, and nothing else.
c=${XDG_CACHE_HOME:-$HOME/.cache}/fux-keys
seen() {
  r= seen=0
  [ -f "$1/run" ] && read -r r < "$1/run" && [ -n "$r" ] || return 0
  [ -f "$1/notice" ] && read -r seen _ < "$1/notice"
  mkdir -p "$c/seen" && printf '%s\n' "${seen:-0}" > "$c/seen/$r"
}
[ "$1" = --seen ] && { seen "$2"; exit 0; }
t=$1 w=${2:-$(readlink workspace)}
[ -n "$w" ] || exit 0
now= p=$(readlink pane 2>/dev/null) && [ "${p%/*}" = "$w" ] && now=${p##*/}
# (The tabs in the viewer's order: the time each one's `run` was written. A tab's name has no blank.)
list=$(ls -tr -- "$w"/*/run 2>/dev/null | while IFS= read -r f; do
  d=${f%/run}; n=${d##*/}
  case $n in ('' | -* | .* | *[!A-Za-z0-9._-]*) continue ;; esac
  echo "$n"
done)
set -f; set -- $list; set +f
n=$#
[ "$n" -gt 0 ] || { echo "no tabs here"; exit 0; }
at=0 i=0
for x; do i=$((i + 1)); [ "$x" = "$now" ] && at=$i; done
place() { j=0 i=0; for x; do i=$((i + 1)); [ "$x" = "$want" ] && j=$i; done; }
case $t in
  # (=NAME: a tab by its name, even one named as a number or as next, prev, last.)
  =?*) want=${t#=}; place "$@"; [ "$j" -gt 0 ] || { echo "no tab ${t#=}"; exit 0; } ;;
  next) j=$((at % n + 1)) ;;
  prev) j=$((at <= 1 ? n : at - 1)) ;;
  last)
    want=; [ -f "$c/last/${w##*/}" ] && read -r want < "$c/last/${w##*/}"
    place "$@"
    [ "$j" -gt 0 ] || { echo "no tab was shown before this one"; exit 0; } ;;
  '' | *[!0-9]*) want=$t; place "$@"; [ "$j" -gt 0 ] || { echo "no tab $t"; exit 0; } ;;
  *) j=$t; [ "$j" -ge 1 ] && [ "$j" -le "$n" ] || { echo "no tab $t: there are $n"; exit 0; } ;;
esac
eval "to=\${$j}"
if [ -n "$now" ] && [ "$now" != "$to" ]; then
  mkdir -p "$c/last" && printf '%s\n' "$now" > "$c/last/${w##*/}"
  seen "$w/$now"
fi
seen "$w/$to"
title=; [ -f "$w/$to/title" ] && IFS= read -r title < "$w/$to/title"
echo "pane $to"
echo "$j/$n $to${title:+ · $title}"
