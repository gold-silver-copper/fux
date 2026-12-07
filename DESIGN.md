# Design

fux is a view over the filesystem and pane daemons. Everything else follows.
The files themselves, name by name, and the protocols over them (birth, a round, a committed read,
close, death, tabs, the menu, `fux lib`) are [FORMAT.md](FORMAT.md), the signed contract.

## The model

- **What exists.** A session directory. In it, workspaces: folders. In a
  workspace, panes: folders, each kept by one holder process for as long as
  its program runs. Viewers: processes that read all of
  this. Key scripts: files.
- **One source of truth for each fact.** What a terminal shows: the holder's
  emulator, published as a folder for each of its two screens (`main/`
  always, `alt/` while a program has the alternate screen), the same names
  in each. Which of them is drawn: the link `shown` (that `alt/` is there
says the same in the same round, of the program). Whether a pane lives:
  the kernel's lock on its directory, held by its holder. Which run of a
  program a folder is of: its `run`, written once. Which panes exist, and in which order they are tabs:
  the folders and the time of their `run`. Which tab a viewer shows: that viewer's
  memory, and nobody else's. What a key does: the file of its name. Whether the pane's files
  agree: that `generation` is even. A name is a thing and never a role:
  `main/screen` is the main screen whichever is drawn, and a fact counts in
  the numbering of the thing it is of (the marks in the pane's text). In the code as in the
  files: no field mirrors another, and what is kept of a file is kept under
  that file's stamp and read again when the stamp changes.
- **What is derived.** The viewer's picture, from the screen of the pane it shows.
  Its tabs, from the folders. The menu, from the keys directory, by a script.
- **What changes it, and who may.** A program writes to its terminal. Anyone
  writes to `in` and `ctl`, makes, renames and removes folders. Nothing is asked of a server, because there is none.
- **What makes a change correct.** A file is replaced in one rename, so it
  is always whole; `shown` too. `generation` is odd from the first change of
  a round of writing to its last, so files read between two looks at the
  same even number are of one round. History is appended before the screens
  that no longer show those lines, and holds whole lines: one that never
  ends is ended there, in the text's numbering too. A pane's name is claimed by `mkdir`, and
  the pane by the lock on its folder.

## The parts

Three crates in one workspace; the two beside the program name nothing of it, and only fuxix may write `unsafe`.

- `fux-vt/` emulates the terminal (`lib.rs`, `width.rs`) and sizes and cuts sixel pictures (`sixel.rs`).
- `fuxix/` owns the Unix FFI: the pty, `poll`, opens that do not wait, a signal, raw mode that is put back when dropped.
- `src/` is fux, the program. `holder.rs` owns the pty, emulator and pane files.
- `view.rs` shows them as tabs and `keys.rs` names keys for the scripts in `keys/`.
- `lib/` is fux's own scripts (`here`, `text`, `close`, `held`, `menu`), embedded by `build.rs` and installed by
  `fux lib` as `CONFIG/lib/V/`: the sh and perl readers of the format and the default menu, which key scripts
  call as `"$(fux lib)"/NAME`.
- `main.rs` dispatches commands. Run `./sizes.sh` for the current line counts, crate by crate.

## How it works

**Starting.** `fux start` makes the pane's folder (`mkdir` is the claim of
a name, and a name that is there is refused: a pane is one run, so of two
starts of one name the one whose `mkdir` made the folder runs), enters it,
locks it as the directory it stands in (blocking: a reader that looked at the new
folder may hold a shared lock for a moment), and
starts `fux hold` there in a new session with the
pane's lock as its standard input: the lock lives exactly as long as the
holder. The holder makes `main/`, `in`, `ctl`, `generation` (1), `holder` and then `run`, which commits
the birth; then it starts the program and writes `pid`. The start
is done when the holder says, on a pipe, that its program runs and its first round has been tried.
The holder
works inside the folder with relative names, so it does not care what the
folder is called.

**Holding.** One loop waits on the pty, `in`, `ctl` and a pipe on which a
waiting thread reports the program's end. No signal is handled anywhere.
Output goes through the emulator; when the program has gone quiet for a moment, and at a
steady pace while it keeps writing (the README's "Bounds" has the numbers), a round is
written: `generation` (odd), then each file that changed (a fact in a small file of its own, a
screen's text, which is text and nothing else, in its folder), then `generation` (even). A
program that takes the alternate screen has `alt/` filled before `shown` is turned to it, and
one that leaves it has `shown` turned back before `alt/` is removed. When the program ends the holder handles that before any `ctl` line of the same wake, and its
last round writes `state` and its last screen and removes its FIFOs
(once: a failure is a line in `log`, which is only written while `generation` is odd); then it leaves: `fux wait` returns after that. `kill` closes the pty's master: that
is a hangup, and the rest is the kernel's and the program's business. `kill SIGNAL`
is a signal the holder sends the program's group, until it has seen the program end:
the waiting thread has reaped the leader by then, and while any member of the group
lives the group's number is not given out again. `ctl` is the sentinel: if it is
gone (a close, or the folder removed), the pane is gone, and the holder leaves without
writing `state`, which hangs up too.

**Viewing.** The viewer has no channel to holders but each pane's `in` and `ctl`. It looks at files (often just after something happened, seldom at rest), reads a pane's
facts and the `screen.styled` that `shown` leads to when the pane's `generation` is another file
(it is written last), keeps what it read if it is still that file afterwards, and
parses the screen with the same emulator that wrote it. It sends keys with a write to `in` that never waits, opening it by
its path each time, so that the pane typed into is the pane of that name
now, and only if a FIFO has that name (no link there is followed, and no file written). There is no header and no version: what says that
files are of one moment is `generation`, read before and after them (in a
folder made by hand they may still disagree: the viewer takes the rows that
are there and keeps the cursor inside them). It sets the
outer terminal's cursor-key and keypad modes to the focused program's, so key
bytes pass through untouched; mouse reports it asks for in the SGR form, and
gives the program in its own. Sixel pictures are files the viewer passes on after
checking that each is a regular file under its own name (no symlink followed) and
one sixel string; any picture that does not fit whole or has non-square pixels is
clipped to the terminal (`fux-vt/src/sixel.rs`).

**Keys.** The viewer names each key and runs the file of that name at the top
of the keys directory; every other key goes to the pane shown. A script's
lines on the viewer's FIFO say which tab or pane to show. A menu is a script
(`lib/menu`) that starts a pane of its own in a dot-named workspace and asks
the viewer to `show` it: the viewer knows no chords and draws no menus.

## What it deliberately has not

No guard against `mv`, `rm` or `kill -9`; no markers or sweeps (a dot-named folder a killed
script or install leaves stays);
no pane ids; no recipes or restart; no kill of process trees; no embedded
language; no socket. Git history keeps the old design log of why.
