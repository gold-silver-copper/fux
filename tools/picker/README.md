# The C-b picker's test bench

`tools/picker/run` tests the default keys (`keys/`: the C-b picker, `.picker`, `.picker.awk`,
`.go`, and the scripts of `keys/C-b.d/` it runs) against a real `fux view` of the release build,
in podman containers, under several shells and awks. It changes nothing of yours: fux and the keys
are lent read-only, and each run has a session of its own. It is not run by CI (it takes minutes,
and holds the picker to timings): run it after changing the keys. `tests/panes.rs` has the
picker's contracts that CI does run.

    cargo build --release
    tools/picker/run                        # the contracts, under 6 shell:awk pairs (~2 min)
    tools/picker/run dash:mawk -- --only landing      # one contract, one pair
    tools/picker/run bash:gawk dash:mawk -- --only none --fuzz 150 --seed 42   # random keys (~4 min)
    tools/picker/run -j 5 ...               # 5 containers at once (default 3)
    FUX_KEYS=~/.config/fux/keys tools/picker/run      # your own keys instead

Pairs are `SH:AWK`, of the shells bash, bash32 (bash 3.2, built in the image: macOS's `/bin/sh`),
dash, busybox and the awks gawk, mawk, nawk (the one true awk, as macOS has it), busybox; all run in
a UTF-8 locale. `bash32:nawk` is as near macOS as Linux gets. bash 3.2 reads some sh unlike the
others: a name right before a byte that is not ASCII (`"$cap…"` is the unset `cap\342`: write
`"${cap}…"`), and a `case` in `$( )` (its pattern's `)` ends the `$(`: write `(pattern)`). Logs:
`~/.cache/fux-picker-test/`.
The image (`Containerfile`) is built the first time; `podman rmi fux-picker-test` makes it be built again.

## What it holds the picker to

`harness.py` starts made-up tabs (quiet, busy, ended, named like numbers, wide titles), a viewer at a
given size, sends keys to it, and reads every screen the viewer publishes (each `generation`):

- **frames**: every screen is a tab's or a whole picker frame. Not blank, not torn (a frame without
  its head or foot), not drawn at another size than the terminal's; below 24×8, the fallback, and
  `.picker.awk` run alone at 20×6 exits 0 and draws the fallback ("bigger window"), no more than
  6 lines, none over 20 columns.
- **errors**: nothing in the picker's error log (`~/.cache/fux-keys/picker.log`, where `.picker`
  sends what goes wrong instead of over its frame), and no error text in what the picker draws itself
  (its head, its list, its foot; not the screens it shows, which are the tabs' programs').
- **landing**: enter goes to the tab chosen (by filter, by arrows; with tabs `1` and `01`, the one
  shown), C-b 1-9 by place, n from the
  row chosen and C-b l back to the tab shown before, x y closes the row chosen, `,` renames and the
  viewer stays on it, space goes to the tab with a notice, a new name starts a tab, a key on a tab of
  another workspace acts there, the workspace view goes to and removes what it says (C-d the ended by
  their locks, one with a notice too, one lost whose holder's pid another process has; x y one that
  runs, its holders gone).
- **leftovers**: once left, no `.ui.*` or `.pick.*` folder and no picker process remain.
- **speed**: C-b opens in under 600 ms (p95), and with 60 tabs and 40 ended workspaces in under 1.5 s.
- **fuzz**: random bursts of keys, then esc; the same contracts after each. `--seed` repeats a run.

A failing check prints the first bad screen of its kind and when it came (so many ms after which key).

## Known, and not the picker's

`warn ... blank screen(s) going back to a tab, fux view's`: going back from the picker to a tab that
is writing just then, `fux view` (0.46) may draw that tab blank for one frame: in `Pane::read` a first
read taken while the holder writes is thrown away, and the pane drawn is the empty one before it. About
1 return in 80 to a busy tab. The fix is in fux: not to draw a pane until its first read is kept.
