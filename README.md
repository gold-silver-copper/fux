# fux

A terminal multiplexer that is a view over directories.

- **A pane is a directory kept by one small process** (its *holder*). The
  holder owns the program's terminal and writes what it shows into files; it
  takes typed bytes and commands from two FIFOs. There is no server and no
  socket: `cat`, `ls`, `printf`, `rm` are the clients.
- **A workspace is a folder; panes are folders in it.**
- **The viewer is one more client.** It shows a workspace's panes as tabs,
  one on the whole terminal, and sends keys to the pane shown.
- **A key binding is a shell script.** A directory of them is the key table;
  the menu is one more script, that shows a pane of its own.

fux runs on Linux and macOS with no external dependencies. Run `./sizes.sh` for the current line counts.
Every name fux writes, who writes it and what it means is in [FORMAT.md](FORMAT.md), the signed
contract; where this page and it disagree, FORMAT.md is right.

```sh
cargo build --release                       # fux builds entirely from this tree (three crates, no others)
export PATH="$PWD/target/release:$PATH"     # so that `fux` below is this one
D=$(fux dir); fux start build -- sh       # a pane is a directory kept by one small process
printf 'echo hi\n' > "$D/main/build/in"; cat "$D/main/build/shown/screen"     # plain tools are the clients
ls "$D" "$D/main"                           # workspaces are folders, panes are folders in them
fux view                                   # tabs, workspaces; vim, less and htop work in a pane
# a key is a script: C-b then `c` runs an executable file you can read and replace
cat ~/.config/fux/keys/C-b.d/c         # or under $XDG_CONFIG_HOME, if you set it
echo kill > "$D/main/build/ctl"             # hangs up the program; what Unix does next is what happens
```

`./example.sh` runs the first lines for real; CI runs it on both systems.
Two notes on it: the screen is written a few milliseconds after the program
prints, so a script looks again until it sees what it waits for; and the key
scripts are written on the first `fux view`, to the keys directory ("Keys are
scripts" says where that is).

## Commands

| | |
|---|---|
| `fux dir` | prints the default session's directory: `$XDG_RUNTIME_DIR/fux`, else `~/.cache/fux` |
| `fux start [PANE] [-- PROGRAM…]` | starts a pane and prints its directory, by the folder's own whole path. PANE is `NAME`, `WORKSPACE/NAME`, or `WORKSPACE/` or nothing for the first free number, 1 to 9999 (no workspace named: below); the workspace is a name or a directory's path (below). No program: `$SHELL`, else `/bin/sh`. A pane is one run: a name that is there is refused, whether its pane runs, has ended or never came up, and nothing of it is touched (`rm -r` the folder to start the name anew; a number is the first that is not there). When the system refused to start the program, `fux start` exits 127 if it said there is no such file (the program, the interpreter its `#!` names, a working directory that is gone) and 126 for any other error (not executable, a directory, no permission to enter the working directory); the folder stays, with a `log` that says why. Any other failure of `start` (a name taken, a bad name, the directory could not be printed) exits 1. |
| `fux wait PANE-DIRECTORY` | refuses a folder with no valid `run` (no pane). Otherwise waits until the pane's holder is gone (a shared lock on the folder), then prints `pid N` (`0` if there is no `pid`) and `state S` (`lost` if there is no `state`). A holder that ended by itself opens a last round (`generation` odd), tries its last screen, then `state`, and makes `generation` even only if all of it was written. Once that round is open, a write that failed leaves `generation` odd and `log` says why. If the holder cannot open the round, there is no final `state`, `generation` may stay at the even value before, and `log` may say nothing. One that was killed, or left through a close, or whose program could not be started, wrote no `state`. In each of these `fux wait` says `state lost`. Wait with this before you read a program's last screen, or for a final word in `state` and then an even `generation` |
| `fux lib` | installs fux's own scripts (`here`, `text`, `close`, `held`, `menu`) as `CONFIG/lib/V/` if that folder is not there, and prints it (below: "fux's own scripts"). Exits 1, printing nothing, when they could not be written |
| `fux view [WORKSPACE [KEYS]]` | the viewer of a workspace, with the key scripts of the directory KEYS ("Keys are scripts" says which it is if none is named) |
| `fux --help` | prints the command summary and the complete one-page guide (for people, scripts and agents): how to start a pane, type, read, wait, get a command's exit code, tell a live pane from a dead one and clean up, in plain sh, with the hazards said. It is `src/help.txt`, in the binary; its indented lines are run, in order, as one sh session by `tools/help-agents.sh` (CI, both systems; the perl section where perl is) |

Names are ASCII letters, digits, `.`, `_` and `-`, at most 64, not starting
with `.` or `-`.

**A name or a path.** A workspace is named by its name, which means the
folder of that name in the session `fux dir` prints, or by a directory's
path: an argument that begins with `/` or `.` is a path (no name begins with
either), so `fux view /tmp/s/main`, `fux start /tmp/s/main/build -- make`,
`fux start ./` (the first free number in the directory you are in). A
pane's own name is what follows the last `/`, and nothing there asks for a
number: `/tmp/s/main/build` is the pane `build` of the workspace `/tmp/s/main`,
`/tmp/s/main/` a numbered pane of it, `.` and `/tmp/s/main/.` no pane at all. A
path may be any directory, a session's or not: fux asks nothing of it but
that it can be made, and `fux start ./build -- make` in a project's
directory puts the pane's folder there. What `fux start` prints is the
folder's own path, with links followed and `..` read as the system reads
it, so it holds when the way that led there is gone. The viewer of a
workspace named by a path is the viewer of the session that folder is in
(its parent), and the folder's own name must be a workspace's name; the
viewer of one named by its name is the default session's, whatever the
folder of that name is a link to. A viewer with no terminal on its standard
input says so and makes nothing, not a folder of the path it was given.

**No variable, and no "here".** fux reads no environment variable of its
own and sets none: what it is told, it is told in its arguments, and what it
tells is in files. A name is a name in the default session and no workspace
named is `main`, wherever the command is typed: the binary does not know
which pane a command is typed in. So the example above, typed in a pane of
another workspace or of another session, still starts `build` in `main` of
the default session, without a word of warning. To mean another place, name it by its path.

**fux's own scripts** are in `CONFIG/lib/V/` (`CONFIG` is `$XDG_CONFIG_HOME/fux`, else
`~/.config/fux`; V is the crate's version, `-`, and 8 hex digits of a hash of the scripts):
`fux lib` writes them there if that folder is not there (into `lib/.V.XXXXXX` beside it, then
renamed in one step; it is never compared, rewritten or swept) and prints the folder, so a
script calls one as `"$(fux lib)"/NAME`. They are `here [SESSION]` (below), `text PANE FILE
[MARKS]` (the pane's text, below; exits 0 when its read is whole, 2 when it is torn but written,
1 when it failed), `close PANE` (below), `held DIR` (exits 0 when a holder holds the folder's
lock, 1 when it is free, 2 when that cannot be told) and `menu FOLDER` (a menu of a keys
folder, under "The viewer"; the default prefix is the picker instead). To change one, copy it
into `keys/` and bind the copy. All but `menu`, which is plain sh, need perl.

**Which pane am I in** is a script's to say, from the files: `"$(fux lib)"/here` prints the
folder of the pane it is run in, and fails, saying why, in none. It asks `ps` for its
ancestors, nearest first, and looks in the session for the `holder` or `pid` that
names one of them, believing only a folder a holder
keeps (its lock is held: a file alone is anyone's to write). So it finds
the pane from a program's first instruction, after the pane was renamed, and
whatever environment the program was started with: nothing in a program's
environment says which pane it is in. The session is the one `fux dir` prints, or the directory
given: `here SESSION`. A program in a pane of a session that is not the
default one must give it (nothing in a pane says which session it is in);
without it the answer there is "not in a pane". Its own workspace is the
folder above: `fux start "$(dirname "$("$(fux lib)"/here)")/build" -- make`. It needs `ps` and perl, and `fux` on `PATH` where no session is given (it says so if `fux dir` names none). Not found: a program
whose ancestors have all gone (a daemon, `(job &)`), and one in a container or
behind ssh. Two kept folders that name one process are no answer:
it names both and fails.

**Closing a pane** is `"$(fux lib)"/close PANE`: it makes `SESSION/.closed.XXXXXX/`, moves the
pane's folder into it as `pane` (so no viewer shows it any more), removes its `in`, opens its
`ctl`, removes it and writes a line end there: the holder wakes, finds no `ctl`, and leaves
without writing `state`, and the kernel hangs up the program. Detached from the pane's session
(the pane's own program may be what runs it), it then waits with `fux wait` and removes the
folder.

## A pane's files

| File | What it is |
|---|---|
| `in` | FIFO. Bytes written here are typed to the program (and dropped after a hangup). Made before `run`; removed in the holder's last round, after the program's end, or by a close |
| `ctl` | FIFO, one command a line (a line over 1,280 bytes, counted as they were written, is dropped, with a line in `log`; a blank line is ignored): `kill` (hang up the program), `kill SIGNAL` (send the program's process group that signal, a number, until the holder has seen the program end), `resize COLS ROWS [CELLW CELLH]` (the size in cells, and the size of a cell in pixels of the terminal a viewer shows the pane on, if it knows it; a `resize` without it says none is known), `colours FG BG C0 … C15` (the colours of the terminal a viewer shows the pane on, 18 values each `#rrggbb` or `-` for not known: the default foreground and background and palette 0 to 15; kept in memory only, for a program that asks, below), `notify TEXT` (have something noticed, as a program does: `printf 'notify %s\n' 'the build is done' > ctl`). It is the sentinel: a holder that finds it gone leaves, at once if woken (a line written to it), else within 2 seconds, and writes no `state`. Removed with `in` |
| `main/`, `alt/` | a folder for each of the terminal's two screens, the same five names in each: `screen`, `screen.styled`, `lines`, `pictures`, `cursor` (below). `main/` is there always, made before anything else of the holder's (empty: no frame yet): the main screen, the one a shell prints on and whose rows go to `history`. `alt/` is there while a program has the alternate screen (an editor, a pager), and after a pane ended under one. A name never changes which screen it means: `main/screen` is the shell's screen also while vim covers it, so what was on the terminal before an editor or a pager was opened is read without leaving it; its files are written again only when it changes (a resize wraps it anew under the program; a colour the program sets for its pane is one in `main/screen.styled` too), not when the program draws on the other |
| `shown` | a link to `main` or to `alt` (relative, so it holds in a copy of the folder): the screen that is drawn. `cat shown/screen` is what the pane shows, `readlink shown` says which screen that is. Replaced in one step, as a file is: when a program takes the alternate screen, `alt/` is filled first and `shown` turned to it after; when it leaves, `shown` is turned back first and `alt/` removed after, with all that is in it (a reader standing in `alt/` then is told: "No such file or directory") |
| `screen` (in a screen's folder) | that screen as plain text: one line per row, and nothing else |
| `screen.styled` (in a screen's folder) | the same with colours and links: text, SGR codes and links (OSC 8) only, so `cat` shows it and nothing a program printed can reach your terminal as a control code but a link fux checked (below, "What a link is"), which your terminal opens only when you ask it to. A link is `ESC ] 8 ; ; URI ESC \` before its text and `ESC ] 8 ; ; ESC \` after, ended in each row it is on; a row has 8 KiB of links at most, and one past that is written as none (the row's text is all there). Where two neighbouring characters would read as one (two halves of a flag a program put side by side), U+200B stands between them. The cell a wide character left empty at a row's end, having no room there, is no text; where it has a colour it is told all the same, as U+200B and a blank at the row's end, so that the row is coloured to its last cell |
| `generation` | one number, for a reader of more than one file (below): odd while the holder is writing the pane's files, even when they agree. It grows by one each time, from 1, and is replaced in one step. It is the last file written in each round: to follow a pane, watch it |
| `size` | `COLS ROWS` (`read cols rows < size`) |
| `pictures` (in a screen's folder), `pic-N.sixel` | sixel pictures currently on that screen: one line each (`pic-N.sixel ROW COL COLS ROWS CELLW CELLH`; a negative `ROW` counts rows scrolled off the top), with each picture's `ESC P … q … ESC \` bytes in `pic-N.sixel` at the pane's root (at most 4 MiB each, 8 per screen, removed once neither screen has it). Drawn by the viewer only on terminals whose DA1 advertises sixel (`4`) and that report cell pixel dimensions |
| `cursor` (in a screen's folder) | `ROW COL shown\|hidden SHAPE`: that screen's cursor, row and column from 0, and the shape's number as a program sets it (0 to 6). Behind the alternate screen, `main/cursor` is the cursor saved for the main screen to come back to |
| `modes` | one line of words, empty when none: how input is to be sent to the program. `appcursor`, `keypad`, `paste`, `focus` (it asked to be told when its pane gains and loses the keys), `mouse9`, `mouse1000`, `mouse1002` or `mouse1003` (the mouse reports the program asked for), `mousesgr` (their newer form), `keysN` (the keyboard flags in force for it, below) |
| `state` | absent while the program runs; then what became of it: `hungup` (after `kill`; it may run on), then `exited CODE` or `killed SIGNAL` (`lost ERROR` if the holder could not wait for it), tried after the rest of its round: with a final word here and then an even `generation`, the last screen is there (once the round is open, a write that failed leaves `generation` odd, and `log` says why; a last round that could not be opened has no final word). Probe the lock first: free and a final word is how it ended; free and no `state`, or `hungup`, is a pane that was lost (its holder killed, or closed, or its program never started) |
| `run` | which run of a program this folder is: 128 random bits, as 32 hex digits (`0` to `9`, `a` to `f`) and a line end (`read -r run < run`). Written once, after the FIFOs, `generation` and `holder`, in no round of writing, and never again: it commits the pane's birth (a folder is a pane only once its `run` is valid), and its time is the pane's birth; a name removed and started anew has another, also where the new folder is given the number (the inode) the old one had, and where its holder is given the same process number. A rename keeps it. It tells two runs apart, and proves nothing: whoever copies the file has copied it. A folder without it, or with anything else under the name (a link, other bytes, one more or fewer), is no run that says which it is: made by hand, written by another program, or kept by a holder from before there was this file. |
| `holder` | the holder's number, then a line end: written once, before `run`, so a program finds its holder from its first instruction (the holder is its parent; `lib/here` asks so). Never signal it |
| `pid` | the program's number, then a line end: written once, when the program runs. Absent: it could not be started (`log` says why). The program leads its own session and process group: signal it through `ctl` |
| `lines` (in a screen's folder) | how that screen's rows are lines, a fact a line (`{ read -r top; read -r wraps; } < main/lines`, or `sed -n 2p main/lines`). The first line: how many lines are before the screen's first row, which is the number, from 0, of the line that row is part of. In `main/lines` they are lines of the pane's text, counted since the pane began (after `history` has become `history.1` twice, the oldest of them are in neither file). In `alt/lines` it is `0`: the alternate screen is in no text, nothing of it goes to `history`, and its lines are counted from its own first row (a number and not a sign, so that one rule reads both folders: a row's line is this number plus how many of the rows from 1 to that row do not go on). The second: the screen's rows, numbered from 0, that go on from the row above (the text wrapped into them; in `main/lines` row 0 too, from the last line of `history`), as numbers with a blank between, empty when none. Written when either line changes. A row that goes on in the next keeps the blanks at its end in `screen` and in `screen.styled`, so joining the two gives the line as it was printed (of `screen.styled`, once the U+200B and the blank of a cell a wide character left empty are taken from the row's end; a line feed onto a row that goes on does not end the line above, as in tmux: a shell moves down a wrapped command with one. A program that writes two lines over a wrapped one without erasing it leaves them one line): with it a script can copy a wrapped line whole |
| `marks` | where a shell that marks its prompts (OSC 133) put its marks, a line each: `LINE AT KIND`, KIND being `prompt`, `command` (where what is typed begins), `output` or `end` (with the command's exit code after it, if the shell gave one from 0 to 255). LINE is counted from the pane's first line, as the first line of `main/lines` is, a line being what was printed up to its line break however many rows it takes: the line of that number is the screen's first, a smaller number is in `history`, in `history.1` or older than both. AT is how many bytes of the line's text are before the mark, as `history` and `main/screen` (its rows joined as `main/lines` says) have that text (and the blanks `screen` cuts from a row's end, for a mark that stands past them): `cut -b` and `LC_ALL=C awk` cut there, and never inside a character. In a file made of `history.1`, `history` and the main screen, one after the other (rows that go on joined), the line LINE is line LINE + 1 + N - T, sed's count: N the line ends `history.1` and `history` have, T the first line of `main/lines` (`"$(fux lib)"/text` makes that file and prints 1 + N - T); below 1, it is older than the files. A mark stays on its text: when lines are scrolled, inserted, deleted or wrapped anew its numbers follow. What is erased takes its marks to where the erased part begins, in their order (so does a prompt drawn again higher up, for the marks after it): an output that was cleared away is a pair of marks at one place, and nothing. The marks are in the pane's text, so they are at the pane's root and not in a screen's folder: the alternate screen has none, and `marks` are the shell's while it is shown. Where a line that never ends was ended in `history` (below), the marks after that count from there, in the next line. The last thousand (`marks.dropped` says how many were before them); empty when the shell marks nothing |
| `marks.dropped` | one number: how many marks were dropped from the front of `marks`, which keeps the last thousand (`0` until a pane has had more, and in one whose shell marks nothing). So the mark in line n of `marks`, counted from 1 (awk's `NR`), is the pane's mark number N + n, and that is its number for as long as it is listed: nothing that moves a mark gives it another (a scroll, a line inserted or deleted, a clear, a reset, a resize, its line older than the files). N never goes back while the pane lives. It is written in the round `marks` is: read the two as files that agree (below), and two such readings say exactly what was marked between them, which neither the file's count (a thousand, once it is full) nor the marks' places (they move, and after a clear many are at one place) can. With E the number of the last `end` read before (N of then, if none was listed): the `end`s now numbered above E are the commands that ended since, each once and in their order; and when N is by now above the number of the last mark read before (N of then and its lines), over a thousand marks were made between the two readings and that many came and went unread: the reader knows that it missed some, and how many marks. Count a kind from the last of that kind, not from the file's last mark: a prompt drawn again in its place is one prompt, so a `prompt` and the `command` after it, where they end the file, are taken back, and what is marked next has their numbers (an `output` and an `end` are never taken back, nor any mark before one). A pane kept by a fux from before there was this file has none, and its marks cannot be numbered |
| `history` | plain text of the lines that scrolled off the top: whole lines, however the screen had wrapped them (the last may be unfinished: its rest is on the screen still). Past 4 MiB it becomes `history.1` and a new one starts, where a line ends. A line that never ends is ended where it passes 8 MiB: the text gets a line's end there that the program did not print (with a line in `log`), what follows is the next line, and `main/lines` and `marks` count so: the files hold whole lines whatever a program prints, and a mark points at text that is there. That is looked at when lines are written, so a file gets longer than that (Bounds says by how much). `history` only grows: a resize never takes rows back from it. When what the last line went on in is erased from the screen, the line is ended in `history` too |
| `title` | the window title the program set (OSC 0 or 2), one line, at most 256 characters, control characters taken out; rewritten only when it changes, and not there while the program has set none, or an empty one |
| `clipboard` | the bytes the program last put on the clipboard (OSC 52), at most 1 MiB, replaced in one step: `cat clipboard \| wl-copy`. A program that asks to read the clipboard is refused, with a line in `log` |
| `cwd` | the directory the program says it is in (OSC 7, which shells can be set to send at each prompt), one line. Not there until it says; removed when it names another machine (a shell at the far end of ssh). At most 4,096 bytes. A shell that does not send OSC 7 can write the file itself, into its pane's folder (`"$(fux lib)"/here` says which that is): `pwd > "$P/cwd"` |
| `notice` | what was last to be noticed: a number that grows with each round of writing that had one (from 1), then the words, on one line (at most 1 KiB, control characters taken out); the number alone is the bell. From the program (BEL; OSC 9 with words, not with a number and `;` first, which is a progress bar's and its like) or from anyone through `ctl`. The file is replaced each time: what is unread is each reader's own to remember |
| `log` | what this holder refused or lost and why (a command it does not know, history it could not write), appended only while `generation` is odd (a line that cannot be is lost); stops at 64 KiB |

**One fact, one file.** A screen's text is text and nothing else; everything
else about a pane is a small file of its own. The files are flat, but for a
folder for each screen: the one thing a pane has two of that has several
files. A dot and a word after a name say only how a file is told or how old
it is (`.styled`, `.1`), never which thing it is
of. Each file is written when it changes and
not otherwise (`clipboard`, `cwd` and `notice`: each round in which the program said one, the last it said in it), replaced in one step (written as `.NAME.new` beside it, then renamed: a name with a dot first is no fact's, and `ls` passes it over),
so a reader sees a whole old one or a whole new one (`history` is added to
in place). The file put together under `.NAME.new` is made anew each time: whatever had that name goes unless it is a folder, and a link under it or under the file's own name is not written through. (A folder of that name does not go: the file cannot be replaced until it does, and `log` says so.) A file that could not be written is written in the next round, which the
program's next output, a command on `ctl`, the program's end or (while `generation` is odd) the holder's look every two seconds brings; a clipboard, a directory or a
notice that a failed round did not write is lost (history is not: it waits, in order, and no round ends well until it is written); `log`
says so for each round that failed.

**The format's number** is 3 (`fux::FORMAT`; [FORMAT.md](FORMAT.md) is that format): it is raised when a reader of a folder written by the fux before would misread one written by this one (a file's meaning or shape changed, a file a reader needs is gone), and not when a file is added. No file in a pane says it: a pane kept by a holder of an older build has that build's files.

**Files that agree.** One file read by itself needs nothing more: it is
whole, and of one moment. Two files read one after the other may be of two
rounds of writing: a `main/lines` one scroll behind its `main/screen`, a
`main/cursor` of the frame before. `generation` is for that. The holder makes it
odd before it changes anything in a round (history it adds to between two
rounds too), and even, the next number, after everything else, when the
round ended well. So read it, read your files, read it again, and keep what
you read only if it was the same even number both times:

```sh
# together DIR COMMAND…: runs COMMAND until what it read of the pane DIR is of one round (100 tries)
P=$(fux dir)/main/build     # a pane's folder: here that of the example at the top
together() { d=$1; shift; tries=0; until g=$(cat "$d/generation") && [ $((g % 2)) -eq 0 ] && "$@" && [ "$g" = "$(cat "$d/generation")" ]; do tries=$((tries+1)); [ $tries -lt 100 ] || return 1; sleep 0.05; done; }
first() { top=$(sed -n 1p "$P/main/lines") && row=$(sed -n 1p "$P/main/screen"); }
together "$P" first && echo "line $top of the pane's text is: $row"
```

Resolve `shown` inside the read (`cat "$P/shown/screen"`), not before it, and
have the path name the same pane throughout (`together` keeps what it knows
in `d`, `g` and `tries`, which its command must leave alone, as it must not
call `together` itself; and it runs the command anew each time: a command
that writes a file writes it anew). The number speaks for what the holder alone writes: not for `cwd`,
which is the program's to write too,
nor for `log`, the FIFOs or a script's own files. What is lost for good
does not keep it odd: history a file could not take is a line in `log`, and
the round ends. A round that cannot begin (the odd number cannot be written:
`log` says why) changes no file, and the number stays the even one it was;
history waits meanwhile, up to the 4 MiB of "Bounds". After a round that
failed once it had begun the number stays odd until a later round puts it
right, and after a holder was killed in the middle of one it stays odd for
good: so a reader gives up after some tries and takes
the files as they are, as `lib/text` does: it reads `run`, `generation`, the files, `generation`
and `run` again, and calls the read whole only when both `run`s are one and both `generation`s are
one even number; else, while the lock is held, it reads again 10 ms later, 50 times at most, and
a free lock or the last try makes the read torn for good (a holder killed at an odd number never
makes one whole). A folder copied while its pane
was busy has no such promise (copy it under the same check). The viewer
reads a pane when its `generation` is another file than at the last look,
keeps what it read only if it is still that file afterwards, and does not
read while the number is odd and the holder lives; so a folder you made by
hand is drawn at once, and drawn anew when you write a `generation` into it.

**Bounds.** Each round replaces `generation` twice (as it begins and as it ends) and, between the two, the files that changed: the shown screen's `screen` and `screen.styled` as a rule, `lines` when its numbers did (as when a line scrolls off), and, when lines wait for it, an append to `history`.
While a program keeps writing (never a millisecond without output) that is at most
40 rounds a second: a flood (`yes`) costs 80 replacements of `generation` and 80 of screens a second. What a program
wrote before it wrote nothing for a millisecond is shown at once, though never within 8 ms of
the last round: a program that writes a little every few milliseconds costs at most 125 rounds
a second. Nothing is synced to disk. The holder reads at most
512 KiB of output between two rounds (while a program is in the middle of drawing, below, in
any 25 ms), and past that the program waits, as on any slow terminal. The holder keeps at most 64 KiB of typed bytes for a program that is not
reading; past that it stops reading `in`, and once the FIFO's own buffer
(the kernel's) is full, writers to `in` wait. A screen is at most 500 by 500
cells. A program that says it is in the middle of drawing (mode 2026) is not
written out until it says it is done, or what is not yet written (output, or a line on `ctl`) has waited half a second (history may be added to meanwhile): so one that draws frame after frame without a pause is shown about twice a second, in the middle of a frame if that is where the half second ends.
At most 4 MiB of history and one row wait to be written,
and rows past that (one
write of the program or one resize that makes more, with what still waits from before) are not kept, with
a line in `log`, and the line they were part of ends there. The holder writes what waits once it is past 512 KiB, so a history file
is 4 MiB and one such write long at most: about 4.5 MiB as a rule, and past 12 MiB in the worst cases (two writes of 4 MiB landing after the last one that fitted, or a line that never ends), and the screen's text more. When the program ends, at most 4 MiB of what
it wrote last is still read; a `resize` first draws, at the old size, up to
1 MiB of what the program had already written.

**How fast.** `tools/perf.py` measures fux beside tmux on the same steps, each
in one 200x60 pane seen through its viewer in a pty the script owns: a flood,
a key until its echo, the CPU at rest, a program that repaints every cell,
and a key while the viewer's output is read slowly. It needs python3, takes
about a minute and a half on two cores, and leaves nothing behind:

    cargo build --release && tools/perf.py target/release/fux

One run of 2026-11-20, at 5a5cdbea8, on the machine this was written on (Linux, arm64,
two cores of twelve, tmux 3.8): the median of each (least to most), before the changes it was written
for (at 21cf936b4) and after them. fux has changed since: the script gives today's.

| | fux before | fux after | tmux |
|---|---|---|---|
| `seq 1 2000000`, until its end is on the screen | 4.37 s (4.37 to 4.41) | 1.44 s (1.43 to 1.44) | 0.99 s (0.99 to 1.00) |
| A key until its echo, typed slowly | 9.5 ms (5.6 to 13.2) | 4.1 ms (1.8 to 5.4) | 0.13 ms (0.03 to 0.32) |
| A key until its echo, typed fast (10 ms apart) | 20.1 ms (6.3 to 33.5) | 5.2 ms (2.1 to 6.5) | 0.11 ms (0.02 to 0.25) |
| At rest: the viewer (tmux: the client) | 3.2% of a core (2.6 to 4.3) | 0.12% (0.12 to 0.13) | 0% |
| At rest: the holder (tmux: the server) | 0.001% of a core | 0.001% | 0% (0 to 0.04) |
| All 200x60 cells repainted: frames the program wrote | 704 a second (702 to 707) | 702 a second (698 to 703) | 948 a second (947 to 962) |
| Meanwhile: the viewer (tmux: the client) | 27% of a core (25 to 29) | 13% (13 to 13) | 0% |
| Meanwhile: the holder (tmux: the server) | 55% of a core (52 to 57) | 54% (54 to 55) | 98% |
| Read at 100 KiB a second: a key until the program reads it | 52 ms (0.2 to 264) | 0.17 ms (0.05 to 3.4) | 0.11 ms (0.07 to 1.8) |

(The middle and right columns are that run; the left column is the same steps on the
binary built at 21cf936b4. CPU is the time the scheduler says all of a process's threads
ran, from `/proc/PID/task/*/schedstat` (the script takes `ps`'s where there is none); the
left column's is that of each process's first thread, which in that binary did all
the work. tmux's server writes to the terminal itself, so its client does nothing; and
fux's holder reads only so much between two screens (Bounds), which is what bounds
the frames a program can write. From run to run the key rows move by a millisecond and the flood by a few
hundredths of a second.)

A pane's program runs with `TERM=xterm-256color`, `TERM_PROGRAM=fux`,
`TERM_PROGRAM_VERSION` and `COLORTERM=truecolor`, in
the directory `fux start` was run in, with the rest of that environment and
the signals 1 to 31 at their defaults. Nothing in it names the pane: fux sets no variable
named for itself, and takes none away (one the starter had is passed on as any other is,
so a starter that wants its program to know its pane says so in a variable of its own:
`P=$(fux dir)/main/build; PANE=$P fux start build -- make`; a program that was not told asks `"$(fux lib)"/here`).
Two names are not passed on, `COLUMNS` and `LINES`, which the holder reads for itself: the
pane's first size is 80x24, or the `COLUMNS` and the `LINES` the starter set (each 1 to
500; one that is set and is not such a number fails the start, which says so).

What is this terminal, and what can it do? Programs ask, and fux answers as
itself and for itself, with nobody watching (but for the colours a program did not set, below):

| Asked | Answered |
|---|---|
| `CSI > q` (XTVERSION) | `fux VERSION` |
| `CSI c`, `CSI > c` (device attributes) | `CSI ? 62;22 c` (a VT220 with colour) and `CSI > 70;0;0 c`: a kind of terminal no other gives (xterm is 41, tmux 84, Ghostty 1 with version 10), so nothing a program knows of another terminal's versions is turned on |
| `DCS $ q … ST` (DECRQSS) | what the emulator keeps: `m` (the colours and looks in force, in the form with colons), `r` (the scroll region), `SP q` (the cursor's shape); "not valid" for anything else |
| `OSC 10 ; ?`, `OSC 11 ; ?`, `OSC 4 ; N ; ?` | the colour, in xterm's form `rgb:rrrr/gggg/bbbb` with the question's BEL or ST, as "What a colour is" under "Whose rules it follows" says; not answered when none is known |
| `CSI ? 996 n` | `CSI ? 997 ; 1 n` when the background `OSC 11 ; ?` would be answered with is dark, `; 2 n` when light (dark: 0.2126 R + 0.7152 G + 0.0722 B under half of the most); not answered when none is known. With mode 2031 set the same is sent unasked when that background turns dark from light or back: from the one last known to another, however long none was known between; the first one known is told only to a program that asks |
| `DCS + q NAMES ST` (XTGETTCAP) | each name by itself, from the table below; "not valid" for every other name, so a name fux does not know never hides one it does (answers past the 16 KiB of them the emulator lets wait at once are dropped, with a line in `log`; what waits for the program, typed bytes and answers together, is 64 KiB at most) |

| Name | Value |
|---|---|
| `TN` | `xterm-256color` |
| `name` | `xterm-256color` |
| `Co` | `256` |
| `colors` | `256` |
| `RGB` | `8/8/8` |
| `Tc` | yes |
| `setrgbf` | `\E[38;2;%p1%d;%p2%d;%p3%dm` |
| `setrgbb` | `\E[48;2;%p1%d;%p2%d;%p3%dm` |
| `Smulx` | `\E[4:%p1%dm` |
| `Setulc` | `\E[58:2::%p1%{65536}%/%d:%p1%{256}%/%{255}%&%d:%p1%{255}%&%dm` |
| `Ss` | `\E[%p1%d q` |
| `Se` | `\E[0 q` |

That is all fux answers by name: true colour, the kinds and the colour of an underline, the
cursor's shape (`Se` gives it back to your terminal's own). Setting the
clipboard works (OSC 52 with `c`) and is not in the table: the capability's
name, `Ms`, promises a choice of clipboard and a way to read it, and fux has
neither. All it does is under "Whose rules it
follows". What it leaves out (left and right margins among them: `CSI ? 69 $ p` is
answered "not known"; of the modes that are not private, `CSI Ps $ p`, insert mode is told as it is and every other as not known, the line feed mode too, which xterm tells) a program that asks first does not turn on. A pane's program also has
`COLORTERM=truecolor` in its environment, which is what many read instead of
asking. `TERM` stays `xterm-256color`: fux has no terminal description of
its own to install, and claims no other terminal's. Three things follow.
The viewer passes 24-bit colours on as they are, so on a terminal that has
none of them (few are left) run the program as `env COLORTERM= PROGRAM` (the holder sets it: before `fux start` is too early). A
program that goes by `TERM` alone may use what an xterm has and fux has not:
a nested tmux needs
`set -as terminal-features 'xterm-256color:usstyle'` to pass curly
underlines on. And an answer nobody reads is typed text, as on any terminal:
a program that asks and ends at once leaves it on its last screen (where the terminal echoes: after `stty -echo` nothing shows it), and one
that asks from a shell's prompt finds it on the command line.

A colour a program sets is its pane's, and no other's. It sets one with OSC
4 (a palette number, any number of pairs in one string), 10 (the
foreground) or 11 (the background) and a value: `#` and
3, 6, 9 or 12 hex digits, or `rgb:R/G/B` with one to four hex digits each.
Each part is kept as eight bits (the first eight of `#` digits; `rgb:f/f/f` is white). What sets nothing is said in the pane's
`log`: a value that is none of these (a name such as `red`, `rgbi:` and the
other forms X has, no value at all) and, in OSC 4, a number that is not 0
to 255. A question about such a number is passed over without a word, as is
a number that has no value after it; and one string may ask more than is
answered (the answers past those that may wait are dropped, as above): what
it sets is set all the same. From then on:

- the program is told what it set when it asks;
- the pane is shown in it. `screen.styled` (and so the viewer, and the last
  screen a program leaves when it ends) gives a cell that has that palette number,
  or the default foreground or background, the colour that was set, as
  direct colour (`38;2;R;G;B`, `48;2;R;G;B`): text that was on the screen
  before as well, since the emulator keeps a cell as the program wrote it
  (and tells DECRQSS so). With a background of its own every cell of the
  pane that has the default one has it, the blank ones too: each row of `screen.styled` is then as
  long as the pane is wide (the cell a wide character left empty at a
  row's end among them), and the pane is that colour to its edges. The
  plain `screen` and `history` have no colours and do not change;
- the program gives a colour back with OSC 104 (the whole palette, or the
  numbers it names), 110, 111, or a full reset (`ESC c`): then a program that asks is told
  the colour of the terminal a viewer last showed the pane on, if it said one, and the screen
  is drawn in your terminal's own colour.

The pane has one set of colours for its main and its alternate screen: the
256 palette numbers and these two, no more. The cursor's colour (OSC 12)
is not kept, set or told: the cursor is drawn in the terminal's own colour. A colour the
program did not set is the outer terminal's. A viewer asks its terminal at its start for the
default foreground and background, palette 0 to 15 and its cell in pixels (`CSI 16 t`), then the
device attributes (`CSI c`), whose answer ends the set (a cell not answered by then is none); it asks
the same again when the terminal's size changes (above), and when the terminal says its theme turned (mode
2031, which the viewer turns on: `CSI ? 997 ; 1 n` or `; 2 n`, no other). One set is out at most:
the next is asked only once the device attributes' answer to this one came, and turns or changes of size meanwhile
ask it once. If that answer does not come in 10 seconds, the set is told as far as it was
answered (`-` for the rest) and the terminal is asked no more while the viewer runs: one that
cannot say where its answers end cannot have later ones told apart. An answer that comes when no
set is out is taken and not used. Once the first set is over, it tells
the pane it shows with `colours` on its `ctl` what the last set over was answered, when it shows
it and again when a set gives others;
`-` for each that set was not answered, so a pane shown on a terminal that answered none is told
no colour, whatever another viewer or an earlier set told it before. As with the size, the last
viewer to show a pane is the one it hears. A pane no viewer showed yet, or one shown on a
terminal that answers none, is told nothing (palette 16 to 255: xterm's), and a program that
waits for an answer with `CSI c` after its question goes on. An answer is begun by
`ESC ] 10;`, `11;` or `4;N;` (N 0 to 255), and is then read as the control string it is (ECMA-48)
to its end, BEL or `ESC \` (a lone ESC ends it too, and begins what follows), and judged: `rgb:` and
three parts of 1 to 4 hex digits parted by `/`, `rgba:` and four such (urxvt's, with a translucent
background: the alpha is passed over), or `#` and 3, 6, 9 or 12 hex digits is the colour; anything
else is dropped whole (`ESC ] 11;rgba:ffff/ffff/ffff/junk BEL`: no byte of it is keys). A value cut
short is judged as it stands where its answer ends: in `ESC ] 11;rgb:ffff/ffff/ff` + Up (`ESC [ A`) the
lone ESC ends it, `rgb:ffff/ffff/ff` is the colour, and Up is a key. It waits for
its end however slowly its bytes come, for 10 seconds at most and 64 bytes after its head, and is then
dropped (what follows the 64 is keys; an ESC at its end, held as the start of `ESC \`, is the Escape
key at the 10 seconds; bytes that come after the 10 seconds are never its rest, but keys and answers
of their own, also when the keys waited for a key script between).
Another control byte (Enter, Ctrl-C, CAN, SUB) breaks it off: what came is
dropped, and that byte and what follows are keys. The answer about the cell is read as the control
sequence it is, to its last byte (ECMA-48), its numbers as fux reads a program's (a 0 before one is
that number, one past 65535 is none; the first ends at `;`, at `:` or at an intermediate byte such as
`$`), and then judged: with the first number 6 and the last byte `t` it is `ESC [ 6 ; H ; W t` (H and
W 1 to 65535) or it is dropped whole (so `ESC [ 6 ; 20 ; 09 t` is the cell 9 by 20, and
`ESC [ 6 ; 20 ; 65536 t`, `ESC [ 6 : 0 ; 20 ; 9 t` and `ESC [ 6 $ t` are none: no byte of any is
keys); with another last byte it is a key (Ctrl-PgDn is `ESC [ 6 ; 5 ~`). Once `ESC [ 6` came (or
`ESC [ 0`, which a 6 may follow) it waits for its last byte however long it is (no byte limit) and
however its bytes come, to the 10 seconds, and a control byte breaks it off as it does a colour's. A report of the
terminal's that has not ended (`ESC [ ?` or `ESC [ <` and its numbers) is dropped the same way, at
the first byte that cannot go on with it (so an Enter typed inside it reaches the pane at once), else
after 10 seconds; no byte of it reaches the pane. As the bytes of an answer and typed keys can look
alike, an answer or report that lost bytes has a limit both ways. A character typed just after a
colour's answer cut short is taken as its rest and dropped with it, up to its end, an Enter, 64 bytes
or 10 seconds (in `ESC ] 11;rgb:ffff/ffff/ffff` + `k BEL m`, only `m` is typed). A letter typed just
after a cell's answer cut short is its last byte (`ESC [ 6 ; 20 ;` + `q` is one sequence that is no
key, typed whole, and `q` is not typed by itself), and any character typed just after a report cut
short may be taken as its end and dropped.
Only a terminal or a link (ssh, koh) that loses bytes causes either: an answer that comes late,
or in pieces after its `;`, is whole. Keys typed before `fux view` starts come to it in one read,
and are taken as one: among them, what looks like the start of a colour answer (`Alt-] 1 1 ;`,
`Alt-] 4 ; 1 ; rgb:`) can be taken as one and dropped, with the same limit. An ESC that comes just
before an answer or the terminal's report (the device attributes, 997, a mode, the kitty flags,
focus, the mouse) is the Escape key. Before `ESC [ 6`, which may be the cell's answer or a key
(Alt-PgDn is `ESC ESC [ 6 ~`), the ESC waits with it for its last byte: with `~` both are one key,
with `t` the ESC is the Escape key and the rest the answer; at the 10 seconds the ESC is the Escape
key and the rest is dropped. How long the rest waits depends on how the terminal tells
keys. While the pane shown asked for the kitty keyboard protocol's flag 1, the viewer puts it in
force on its terminal and asks back (`CSI ? u`, only when flag 1 is put in force or taken away: a
terminal never asked never sees it); from the terminal's answer on, Escape and Alt-]
are escape codes of their own and no key is a lone ESC or `ESC ]`, so whatever begins with ESC
waits for its end by what it says alone (10 seconds at most): so in a terminal that takes the
protocol (kitty, foot, Ghostty, Alacritty, among others) with a program that asks (an editor,
fish). Otherwise (xterm, urxvt, the Linux console; any terminal while the pane shown did not ask)
keys come in the old form: there a lone ESC is the Escape key after a moment (4 ms of quiet), and
what may still become an answer's beginning (`ESC ] 1`) waits only that long, else it is keys
(`ESC ]` and the rest are Alt-] and those). That is the one limit for answers that lose no bytes: an answer paused inside its
first bytes, before its `;`, is typed into the pane. A terminal writes an answer in one piece, so
only a link between (ssh, koh) may part it so; xterm and urxvt do not send 997 either, and are
asked at the start only. The viewer never sets a colour of your terminal: a theme a program chose in one pane does not repaint the pane
beside it, and no file is needed to learn a pane's colours, as its cells
carry them.

How are keys told? A terminal tells Tab and Ctrl-I, Enter and Shift-Enter,
Escape and the start of an arrow key with the same bytes, unless the program
asks for the kitty keyboard protocol. A program in a pane may ask: what it
asks for is kept by the pane's holder as the protocol says (set, set aside,
taken back and asked about, apart for the main and the alternate screen, 16
deep), answered with nobody watching, and shown as `keys…` in `modes`. All
five of the protocol's flags can be in force: 1, escape codes told apart; 2,
a key's press, repeat and release; 4, alternate keys; 8, every key as an
escape code; 16, the text a key gives. `keysN` is their sum.

While a pane is shown, the viewer asks
its terminal for that pane's flags, and takes them back when another is shown
or the viewer leaves. The keys go to the program as the terminal sends them. (What
a program was told stays what `modes` says, also when a viewer on a lesser
terminal comes later: that terminal sends what it can.)

With flag 2 the terminal tells of keys held and let go, and the viewer sees
those too. A key belongs, until it is let go, to whoever got its press. A key
that ran a script is the viewer's to the end: its repeats and its release
reach no program. A key that went to a pane is that pane's: its repeats and
its release go there too, unless the pane has ended, another folder has its
name or it has stopped asking meanwhile. When the keys leave a pane with a key
of its still down (another pane or workspace is shown, or the viewer leaves),
the viewer tells that pane itself that the key is let go, since the terminal,
asked for the next pane's flags, may never tell: a press is followed by its
release. Only a press makes a key someone's: a repeat or a release whose press
nobody got goes nowhere. (The viewer knows of the last 64 keys that are down.)

The viewer reads both forms and gives a key one name in both, so the keys in
the keys directory are found whatever the shown program asked for, and a key
that runs a script is not also sent to the program. Held keys are named in the
order `C-`, `M-`, `S-` (`C-M-x`); a sign that needs Shift is named by the sign
(`M-#`) when the terminal says which sign it is, which it does under flag 4 and
not under flag 1 alone (there the key is `M-S-3`); the keypad's keys are named
as the keys they double. Two keys that the old form cannot tell apart have two
names in the new one: Ctrl-I is `C-i` and no longer `tab`, Ctrl-Backspace is
`C-backspace` and no longer `C-h`.

Is a pane alive? Its holder keeps a lock on the directory for as long as it
lives: `flock -n "$D/main/build" true` fails while it does (Linux), and
`fux wait` returns when it is gone.

## The viewer

`fux view [WORKSPACE [KEYS]]` shows a workspace's panes as tabs: its folders whose name is a
pane's name (above) and that have a valid `run`, in birth order (the time of `run`), then by
name. It shows one of them at a time on the whole terminal, and asks that pane, through its
`ctl`, to be the terminal's size (`resize COLS ROWS`), once each time the terminal's size
changes or another pane is shown; a hidden pane keeps its size. When the terminal answered what
its cell is in pixels (`CSI 16 t`, asked with its colours, below), the viewer adds it
(`resize COLS ROWS CELLW CELLH`), and asks so also of a pane that has the size already; a viewer
that knows no cell sends the two numbers alone also to a pane of its size, which may have another's cell.
It asks the terminal again whenever the terminal's size (`TIOCGWINSZ`, its cells or its pixels) changes,
as a change of its font does, and forgets the cell at once: from the change until the terminal answers a
set asked after it, a pane is told its new size with no cell (0 pixels; an answer to a set asked before the
change is not used), and a viewer that has just started tells a pane its size first, with no cell. A
terminal that is asked no more (below) has no cell after a change of its size. A terminal whose size stays the same
when its font changes (xterm keeps the pixels it says while its cells stay the same) is asked at its next
change of size. A pane's program is told
pixels from that cell only, and none are ever guessed: the pty's size in pixels (`TIOCGWINSZ`), the
size in-band (mode 2048) and the answers to `CSI 14 t` (the screen, `CSI 4 ; H ; W t`) and `CSI 16 t`
(a cell, `CSI 6 ; H ; W t`), cut so that the pixels of the whole pane are at most 65535 each way.
Where no cell is known (a pane no viewer that knows one showed, or shown last by one whose terminal
did not answer `CSI 16 t`), the pty's pixels and those of mode 2048 are 0, and `CSI 14 t` and `16 t`
are not answered, as xterm answers none it does not allow. There is no setting for it: the pixels
are the terminal's own or none. When it shows a pane, once its
first set of questions about its terminal's colours is over, and whenever a later set gives others, it tells the pane those colours (`colours`, `-` for each that set was not answered). Which tab has the focus is
the viewer's own: two viewers of one workspace choose apart, and the last of them to ask
sets a pane's size (and its cell in pixels, or none). A viewer starts on the first tab. A new pane is not shown until a script
says `pane NAME`; when the tab shown goes, the next is shown, else the last; with no tab at
all (at the first look, or when the last goes) the viewer runs `keys/.empty`. It types into a
pane's `in` and asks on its `ctl` only where a FIFO has that name: a link there is not followed
and a file there is not written.

The viewer looks at the `notice` of every tab, four times a second. A new one is passed on to
your terminal once (the bell as a bell; the pane's name and the first 200 characters of the
words as OSC 9) and said in the corner. What is there at the first look at a workspace is
old. A program that asked to be told about focus (mode 1004) is told when its pane is shown
and hidden, and when your terminal's window gains and loses the keys.

Your terminal may not count a character's columns as fux does (it may draw three people where
fux joined a family). The viewer keeps that inside the cell: after anything but plain ASCII it
places the next cell by row and column, sends again the cells such a character may have been
drawn over, and where one could reach past the terminal's edge draws a `?` in each of its
columns. It asks your terminal once whether it joins characters as fux does (mode 2027),
turns that on if it is off, and draws no `?` then.

A resize wraps the main screen's text anew: a line that was wrapped is one line again at any
width, and no character is cut in two. Rows that no longer fit go to `history` from the top,
and stay there: `history` only grows, so a screen made narrow for a moment and wide again has
those rows in `history`, and a screen made taller later gets blank rows at its bottom. The
alternate screen (vim, less) is cut or padded, never wrapped, and nothing of it goes to
history. A size that is refused changes nothing and leaves a line in `log`.

### Keys are scripts

The keys directory is the one named to `fux view` after the workspace (`fux view main
~/my-keys`), else `$XDG_CONFIG_HOME/fux/keys`, else `~/.config/fux/keys`; the viewer writes
the default scripts there if it does not exist (and only then: after an upgrade, remove the
folder to get the new defaults). A key that has a file of its name at the top of the keys
directory runs it (a file that cannot be run says so in the corner); every other key goes to
the pane shown. The viewer knows no chords and draws no menus: a folder in the keys directory
is data for scripts, and a dot-file a helper run by its path.

Key names: a character is itself (`v`, `%`, `é`); a capital is `S-` and its small letter, in
any alphabet (`S-h` is H); `C-b`, `M-x`, `enter`, `tab`, `esc`, `space`, `slash`, `dot`,
`backspace`, `up` `down` `left` `right`, `home` `end` `pgup` `pgdn` `insert` `delete`,
`f1`…`f12`, with `C-`, `M-`, `S-` before them when held (`C-left`, `S-f5`). The viewer reads
the old form of keys and the kitty keyboard protocol's, and gives a key one name in both.

A script is run in a folder of its own, with `COLUMNS` and `LINES` (the terminal's size, a
tab's) and this `fux` first in `PATH`. Keys typed after it wait until it ends (two seconds at
most), or until it shows a pane of its own (below), and again when that pane has ended, while
the script runs: so `C-b c` and then text types into the new shell. What it prints goes to the
viewer, a line at a time (a line over 4096 bytes is dropped whole, and the corner says so):

| Line | What the viewer does |
|---|---|
| `quit` | leaves |
| `workspace NAME` | shows another workspace (a name with no folder is shown too, empty) |
| `pane NAME` | shows that tab (a name that is no tab is said in the corner) |
| `next`, `prev` | shows the next or the previous tab, round |
| `show DIR` | shows the pane DIR (a whole path), wherever it is, and keys go to it, until it ends or another `show` or `pane` comes; the panes shown are a stack: when one ends, the one shown before it again if it lives, else the tab with the focus (`pane` empties it) |
| anything else | says it in the bottom right corner until the next key (its first 200 characters) |

Writing the same lines to the viewer's FIFO (`ctl` in the viewer's folder, below) does the
same from anywhere.

**The viewer's folder, and a script's.** A viewer keeps a folder of its own in the session,
`.view.XXXXXX` (made as `mkdtemp` makes one; yours alone to read), for as long as it runs:
`ctl`, its FIFO; `cwd`, the directory it was started in (the path and a line end); and a
folder for each key script that is running, named by a number (`1`, `2`, … as they were
started). A script is run in its folder, and what it is told is there:

| In a script's folder | What it is |
|---|---|
| `pane` | a link to the folder of the tab with the focus; not there when there is none (`[ -L pane ]`) |
| `workspace`, `session`, `keys` | links to the workspace shown, its session and the keys directory |
| `ctl` | a link to the viewer's FIFO |

Each link holds the folder's whole path, so `pane/in` works as it stands, and `readlink pane`
gives the path to hand on. A pane's program runs in the directory `fux start` was run in, so a
script that starts one goes elsewhere first (the defaults: `cd "$(cat ../cwd)"`, where the
viewer was started): the script's folder is removed when the script has ended. Up to 32
scripts run at once: one more is refused, and the corner says so. When the viewer leaves, its
folder goes, with the folders of scripts that still run. A viewer that is killed leaves it.

**The prefix is a script: the picker.** The default `keys/C-b` runs `keys/.picker`, a single
perl script. It makes a dot-named workspace of its own in the session,
`.ui.XXXXXX`, starts there a pane of the terminal's size, and prints `show` with that pane's
path once its first frame is drawn; when the pane has ended, it does what was chosen there. The
pane lists the workspace's tabs in the viewer's order, numbered as `C-b 1`…`9` reach them, with
the tab shown chosen and marked `*`; a tab with a notice not seen yet is marked `●`, one whose
title says idle, waiting, ready or done is green, one that ended is dim. Beside the list is the
chosen tab's screen, drawn again five times a second. In a terminal smaller than 24 columns by 8
lines it shows the tab chosen alone, and its keys work the same.

A key there is a command: a file of `keys/C-b.d/` runs, once the picker has gone, as a key's
script whose `pane` is the tab chosen. It runs in a folder of its own, `.pick.XXXXXX` in the
viewer's folder, with the links a key's script has, `pane` the tab chosen and `workspace` its
workspace (if that is another, the viewer is told `workspace NAME` first, so the script's lines
are about it), and one more, `shown`, the tab the viewer showed: `C-b l` goes back to that one
when the script's tab is of the same workspace (the tab before is kept a workspace each, so `C-b l`
never goes to another workspace's tab). If `,` renamed the tab shown, the viewer is told its new
name before the script runs. A key folder's question is about the tab chosen when it opened. A
script runs only if its tab is still the run it was when chosen (its `run`): closed since, or
another tab started under its name, nothing runs, and the picker's bottom line says so, or the
corner if that is found once the picker has gone, just before the script would run.
So `C-b n`, `C-b x y` and `C-b [` are about the tab shown, and the same keys after ↑ or ↓ about
another. A folder is a question of its own keys, its entries' captions in the bottom line, and
any other key answers no. Keys typed ahead go through: `C-b x y` in one go closes the tab. The
picker's own keys come first: ↑ ↓ (C-p C-n), PgUp PgDn, Home End choose across the tree of live
workspaces and their tabs (the current workspace at the top, expanded by default, with other live
workspaces folded beneath it—those with an unseen notice first, then newest drawn first—and ended
workspaces hidden until you filter); ← jumps to a tab's workspace or folds an expanded workspace,
→ unfolds a folded workspace or steps into its first tab; Enter goes to the tab or workspace
chosen; `W` creates a new workspace (prompting for a name, or Enter on blank to auto-pick the first
free number `1`, `2`, …) with your shell in it and goes there; `/` filters across all workspaces
and tabs, ended ones included (the letters typed, in their order: `wb` finds `web-build`; an unused
name offers `+ new tab` and `+ new workspace` rows; Escape ends the filter); `,` renames the tab or
workspace chosen (except the workspace shown); space goes to the next tab that wants you (one with
a notice, else an idle one); `x` closes a tab (`C-b.d/x`) or another workspace (each of its panes
as `C-b x y` closes one, then its folder); `C-d` asks to remove every workspace in which no pane's
lock is held (`"$(fux lib)"/held`), except the one shown, with a notice not seen or not (`y` removes
those it named whose locks are still free, and no other). Escape leaves. The bottom lines are the
keys of `C-b.d/` by their captions (a script's second line after `# `, a folder's `.about`), then
the picker's own.

The picker writes what goes wrong to `picker.log` in `$XDG_CACHE_HOME/fux-keys` (else
`~/.cache/fux-keys`), not over its frame; that folder also keeps which notices you have seen and
which tab each workspace showed before (for `C-b l`). It is tested in containers under bash,
bash 3.2 (macOS's sh), dash and busybox sh with gawk, mawk, nawk (macOS's awk) and busybox awk:
`tools/picker/run`.

Keys that moved, from the menu before the picker (a keys folder an older fux wrote keeps them
until you remove it, below): `C-b S-c` is `C-b o`, `C-b k` is `C-b x k`, `C-b S-p` is `C-b [`
(which now opens at the last command's prompt), and the `C-b w` workspaces menu is gone: `C-b`
shows every live workspace and its tabs in one tree, and `C-b W` starts a new workspace (was `w n`).

**The menu is a script too.** `"$(fux lib)"/menu FOLDER` is a plainer prefix, for a keys
folder of your own: put `exec "$(fux lib)/menu" "$(readlink keys)/C-b.d"` in `keys/C-b`. The
menu makes a `.ui.XXXXXX` workspace in the same way, starts there a pane that lists the folder's
entries and reads one key, and prints `show` with that pane's path. When the pane has ended, the
chosen entry is run: a file is a key's script, run in the menu's own folder, so its lines reach
the viewer; a folder is a submenu, shown the same way; a key with no entry (Escape, say) ends
the menu. An entry is named by its key, as the keys directory names keys (`c`, `S-c`, `C-b`). A
script's caption is its second line after `# `, and a third line `# group: NAME` puts it under
that heading; a folder's caption and heading are the lines of its `.about`, and a file `.repeat`
in a folder brings the menu back after each script it ran.

The defaults under `keys/C-b.d/`: `c` a new tab (your shell, started where the focused pane's
program says it is, its `cwd`, else where the viewer was started), `n` `p` the next and
previous tab and `l` the tab shown before this one (each says in the corner which:
`4/9 build · make`), `1`…`9` the tab in that place, `x` then `y` close the tab
(`"$(fux lib)"/close`) or `k` hang up its program (`kill` on its `ctl`), `d` detach, `C-b`
send C-b itself, `[` the tab's text in the editor, at the last command's prompt where the shell
marks its prompts (else at its end; while a program has the alternate screen, that screen
alone), and `o` the last command's output in the editor (for a shell that marks its prompts:
for bash from 4.4 on, `PS1='\[\e]133;A\a\]'$PS1'\[\e]133;B\a\]'; PS0='\e]133;C\a';
PROMPT_COMMAND='printf "\e]133;D;%s\a" "$?"'`). Whether a pane closes when its
shell exits is the script's choice too: the defaults start not your shell but `keys/.shell`,
a few lines that run it and then close the pane with `"$(fux lib)"/close` (it asks
`"$(fux lib)"/here` which folder that is, so a pane renamed meanwhile closes too).

**Optional resize key.** Copy `keys/C-b.d/r` and the matching `keys/.picker` from this
checkout into `C-b.d/r` and `.picker` in your keys directory, respectively (keep them executable).
Open `C-b`, choose a tab, and press `r` to fit it to the viewer's size without switching to it.
The script sends `resize COLS ROWS` to the selected pane's `ctl`; it uses the terminal size from
when the picker opened. If `fux view` runs inside a Koh terminal, open the picker after attaching
from the device whose terminal size you want to use. No new fux binary is needed.

The editor keys put the pane's text in one private file (`.text.XXXXXX` in the session) and
open it in a new tab, in `.editor` in the keys directory if you made one (run with the file as
`$1` and the line as `$2`), else `$EDITOR`, else `$PAGER`, else `less`; `vi`, `vim`, `nvim`,
`nano`, `emacs`, `less`, `hx` and `helix` are opened at the line. The file is removed when the
editor ends.

**The look.** The pane shown has every cell. There are no titles and no bar. A message (a
script's words) sits in the bottom right corner until the next key. A pane whose holder is
gone, or whose program ended, says so in the corner of its last row (`exited 0`; `lost` where
no holder is left and `state` names no end).

**Titles and the clipboard.** The viewer gives your terminal the shown pane's title (and its
own back when the pane has none, and when it leaves). What the shown pane's program copies (OSC
52) is passed to your terminal once, when its `clipboard` file changes: looking at a pane, or
coming back to it, never sends an old clipboard again.

**The mouse** passes through. When the shown pane's program asks for mouse reports, the
viewer asks your terminal for the same in the SGR form and forwards each one, in the form the
program asked for. When it does not ask, your terminal's own selection works as ever.

## Don't

fux adds nothing to stop these. What happens is what Unix does:

- **Don't `rm -r` a pane you want.** The directory is the pane: its holder
  notices within 2 seconds (its `ctl` is gone) and leaves, and the kernel hangs
  up the program. (`"$(fux lib)"/close` closes one at once.) `rm -r` of a
  workspace ends all its panes; a viewer that shows it then has no tab, and runs
  `keys/.empty`, whose default starts a shell there, making the folder again.
- **Don't `mv` a live pane across filesystems** (that is a copy and an `rm`).
  Within one, the pane simply has the new name, in a tab of its own. A default shell pane that was
  moved still removes its folder when its shell ends, if it is still a pane of
  its session (`keys/.shell` asks then which folder is its own; it looks, and
  then moves what has the name out of the workspace and removes it, so a pane moved to that name between the two is removed).
- **Don't kill the viewer** (a signal that ends it: it handles none; `C-b d`
  leaves it), **or type `reset` if you do.** Killed, it cannot put your
  terminal back as it found it (the main screen, the mouse, the keyboard
  flags): the terminal stays raw; with a program's keyboard flags left on,
  Ctrl-C reaches your shell as an escape sequence. Its folder `.view.XXXXXX` stays in the session directory
  (`rm -r` it). The panes do not care.
  Closing the terminal's window is such a kill (the hangup ends the viewer): it
  leaves a `.view.XXXXXX` each time, which stay in a session that outlasts a
  reboot. Leave with `C-b d` first.
- **Don't kill a holder with `kill -9`, or expect tidiness if you do.** The
  kernel hangs up its program. `state` stays as it was (absent, as a rule) and the
  FIFOs stay, with no reader: the viewer says `lost` in the pane's corner, and a plain
  `printf > in` then waits for ever, as on any FIFO nobody reads (neither, while something of yours still holds `in` open for reading). The folder
  is the record of that run, and its name is taken: `rm -r` it to start the
  name anew (who still waits on its FIFOs waits on).
  (A holder that ends normally
  removes its FIFOs in its last round, so a late `echo kill > ctl` only leaves a small file.)
- **Don't count on `kill`, or `rm -r`, killing.** They hang up the terminal.
  A program that ignores SIGHUP lives on (after `kill`, with `state hungup`,
  and what is then written to `in` goes nowhere), and so does anything it
  started in a session of its own. Its number is in `pid`.
- **Don't expect a start that failed to tidy up.** `fux start` makes a
  folder and never removes one: a program that could not be run leaves its
  pane's folder with a `log` that says why, a `holder` and a `run`, and no `pid` and no `state` (`fux wait` says `state lost`). The name stays taken until you `rm -r` it.
- **Don't remove a live pane's `ctl`**: that is how its holder knows the
  pane is closed, and it leaves (writing no `state`).
- **Don't expect a pane to drop what its starter had open.** Past 0, 1 and 2, its
  terminal, it inherits the open files of whoever ran `fux start` (`3>&-` closes one).
- **Don't start a pane from a program that blocks signals.** A pane's program gets the
  signals its starter had blocked, blocked: Ctrl-C then does nothing there.
- **Don't write more to `in` in one go than a FIFO takes whole, if others
  write too**: a larger write can interleave with theirs (how much that is:
  "Linux and macOS", below).
- **Don't run the viewer in a pane of the workspace it shows.** It draws its
  own pane as one of its tabs. In a pane of
  another workspace or session it is fine.
- **Don't move a pane into a workspace a viewer shows and expect silence.**
  A notice that appears there is a new one, whoever brought it: the pane's
  last notice is passed on once more (not one this viewer has already seen under that name: a pane moved away and back with the same notice is silent).
- **Don't expect one shell from two viewers that find a workspace empty at
  once.** Each starts one, as each would on its own: close one.
- **Don't put other folders in a workspace**: a folder there with a pane's kind of name and
  a `run` of 32 hex digits is a tab. Files are fine.
- **Don't make `SHELL` a script whose interpreter is gone**: the file is there to run, so the default keys take the status of the start that failed for the shell's own, and the pane closes before the error can be read (`fux start -- "$SHELL"` says it and leaves it in the pane's `log`).
- **Don't take one failed `rm -r` of a busy pane's folder for a refusal**: its holder may write a file in the moment the folder is emptied (`Directory not empty`). Once more removes it.

## Linux and macOS

Differences are left as they are:

- The default session directory is usually in memory on Linux
  (`$XDG_RUNTIME_DIR/fux`) and on disk on macOS, which sets no such
  variable (`~/.cache/fux`): a flood there replaces small files on your
  disk as often as Bounds says. Keep the session on a RAM disk if that
  matters: set `XDG_RUNTIME_DIR` to a directory there (the session is `fux` in it), or name a session there by its path.
- One write of up to 4096 bytes to a FIFO arrives whole on Linux; 512 on macOS.
- macOS ships no `flock(1)`; `fux wait` takes the same lock, and waits for it.
- macOS file names ignore case by default, hence `S-h` for H.
- macOS is covered by CI only (the tests, the viewer among them, and the
  example); nobody has used it there by hand.

## Coming from tmux

`ls -d "$(fux dir)"/*/` lists the workspaces (tmux's sessions); `fux view NAME`
attaches to one and `C-b d` detaches; a workspace with no pane gets a shell
when a viewer comes to show it, and when its last pane ends (`keys/.empty` does that, and is
yours to change). Tabs are tmux's windows, and there are no splits: a pane is shown whole.
`C-b` shows the workspaces and tabs as a tree (tmux's choose-tree) and `C-b W` starts a new workspace;
`C-b l` is the tab shown before, `C-b 1`…`9` a tab by its place, `C-b ,` renames one.

## Whose rules it follows

Terminal standards leave much open and terminals fill it differently, so
each kind of question has one authority here, and every place where fux
does something else is a row below with a case that shows it.

| Question | Authority |
| --- | --- |
| What a control sequence does | DEC STD 070 and ECMA-48, and xterm where they are silent. fux implements what the `xterm-256color` terminal description offers a program (`infocmp -x xterm-256color`) and, beyond it, only: line feed and index forms (`ESC D`, `CSI E`, `F`, `a`, `e`, `` ` ``, `I`), `CSI s` and `u` and mode 1048 (save and restore the cursor), origin mode (`CSI ? 6 h`), the keypad's mode as DECNKM (`CSI ? 66 h`, as `ESC =`), the alternate screens 47 and 1047, `ESC # 8`, the second character set (`ESC )` with SO and SI; a character set is chosen also with more bytes between the `ESC (` or `ESC )` and its letter, as `ESC ( ! ! 0`), SGR 6 (rapid blink, apart from 5; of 5 and 6 in one SGR, as `CSI 5 ; 6 m`, the last is kept, as xterm does), 9, 21, 58 and 59 and the colon forms of 4 (the kinds of underline), 38, 48 and 58, modes 1004 (focus) and 2026 (drawing), mode 2048 and its report, mode 2031 and `CSI ? 996 n`, OSC 7, 8, 9 and 133, the mouse modes 9, 1002 and 1003, the questions `CSI 5 n`, `CSI ? N $ p` and `CSI 14`, `16` and `18 t` (14 and 16 only when a cell in pixels is known), `CSI 22 t` and `23 t` for the title, OSC 0 and 2, OSC 10 and 11 with a value and OSC 110 and 111 (a pane's own foreground and background; the description has the palette's, OSC 4 and 104, and the cursor's, OSC 12 and 112, which fux ignores) |
| Where one character ends and the next begins | Unicode's UAX #29 (grapheme clusters) and its test file, `GraphemeBreakTest.txt`, of Unicode 17. Always: a program that asks about mode 2027 (`CSI ? 2027 $ p`) is told it is set for good. A character goes on while the cursor is where its last part left it and its cell is unchanged: a change of colour or a title between a letter and its accent does not part them (`grep --color` does this), an erase does, and a move that leaves the cursor elsewhere (one away and back again parts nothing: `a`, CR, cursor right, U+0301 is `á`) |
| How many columns a character takes | One rule. A character (a cluster) takes the columns of its parts added up, two at most and one at least. A part adds two if it is East Asian wide or fullwidth or has emoji presentation (half a flag adds one, so a flag is two); none if it is a mark that takes no room (categories Mn and Me, the wide voiced marks of kana among them), a joiner, or the vowel or final consonant that follows in a Hangul syllable; one otherwise: the "ambiguous" ones, a mark that takes room (a vowel sign, a halfwidth voiced mark), a format character that starts a cluster (U+0600). An emoji with U+FE0F in its character is two. A control, U+2028 and U+2029 among them, and a mark that takes no room or a joiner with no character to join, takes no cell and is dropped |
| A newer protocol (OSC 52, bracketed paste, SGR mouse reports, the kitty keyboard protocol) | Its own specification |
| What a link is (OSC 8) | `OSC 8 ; PARAMS ; URI` with its BEL or ST: what is printed after it is part of the link, until an empty URI, a URI refused or a full reset ends it (SGR 0, a soft reset and DECRC do not). PARAMS, `id=` too, are passed over. A URI is kept if it is `http`, `https` or `file`, printable ASCII (anything else percent-encoded, as the specification asks), 2083 bytes at most, and came whole; anything else is printed with no link, and `log` says so. A pane keeps 4096 links at most: when it needs room it takes back those no cell has, and if none, a new one is printed with none (it looks again once as many bytes came as its two screens have cells, and 4096 more, or at once if both screens were erased whole with no link open since). A cell keeps its link wherever it goes (moved, wrapped anew at another width, scrolled); erased or written over, it has none. `screen.styled` and the viewer carry links (the viewer ends each at its row's end, before what it draws of its own, and as it leaves), and so does `Term::frame`; `screen`, `lines`, `history` and the rows a holder hands over (`Out::rows`) do not |
| What a colour is (OSC 10, 11, and 4 with `?`) | What the pane's program set (OSC 4, 10, 11 with a value, until 104, 110, 111 or a full reset gives it back); else the viewer's terminal's, as a viewer last told it (`colours` on `ctl`: the two defaults and palette 0 to 15); else, for palette 16 to 255, xterm's fixed ones (the 6x6x6 cube and the greys); otherwise no answer |

`tools/referee/referee.py` plays the same bytes to fux and to three
witnesses, and compares the screen's text and the cursor: xterm (under Xvfb,
never on your display), tmux (on a socket of its own) and the emulator of
the fux this one replaces. Its cases are files in `tools/referee/corpus/`:
every output capability of the terminal description (`terminfo/`), control
sequences where terminals are known to differ (`controls/`), Unicode strings
(`unicode/`), resizes (`resize/`) and recorded sessions of bash, vim, less
and htop (`sessions/`). xterm is the authority for control sequences only;
tmux and the old emulator are there because a difference from them is worth
a look. It sees text and cursor only: a case for a colour, a mode, an answer
or the bell shows that nothing else moved, and the rows below are the
departures it can see. The others are under "Left out". CI runs it on Linux and fails on
any difference that is not a row here, on a row that says the difference is
elsewhere (`text`, `cursor`), and on a case a witness could not be played.
Witnesses differ between their own versions (the rows were made with CI's
xterm and tmux and with newer ones; the referee prints which it ran): a row
stays while any of them differs, and the referee notes the rows that do not
differ from the ones you have. To replay a row: `cargo build --release &&
cargo build --release --manifest-path tools/referee/old/Cargo.toml &&
tools/referee/referee.py -v CASE` (`--witness tmux` if you have only tmux).
It needs `xterm`, `Xvfb` and `tmux`; its files go under `$TMPDIR` (else
`$XDG_RUNTIME_DIR`, else `~/.cache`) but for one empty file that stays, `~/.cache/fux-referee-display-N.lock`, for each display number it took, and Xvfb, as every X server, puts its socket in
`/tmp/.X11-unix`: under a number from 90 to 99 that the referee asks for and
that has no socket or lock there, never one the server picks (a server that
takes a desktop's number removes the desktop's socket when it ends).

<!-- referee:departures -->
| Cases | Differs from | In | What fux does, and why |
| --- | --- | --- | --- |
| `terminfo/smglp`, `terminfo/smglr`, `terminfo/smgrp` | tmux | text, cursor | Left and right margins (`CSI ? 69 h`, then `CSI Pl ; Pr s`) as DEC STD 070 and xterm keep them; tmux has none: it takes `CSI s` for a cursor save and prints across the whole row |
| `terminfo/mc5+mc4` | xterm | text, cursor | No printer: the printer codes are ignored and the text between them is shown; xterm sends that text to its printer |
| `terminfo/meml+memu` | xterm | text | No memory lock (`ESC l`, `ESC m`): xterm keeps the rows above the cursor from scrolling |
| `controls/newline-mode` | old, xterm | text, cursor | No line feed/new line mode (`CSI 20 h`): a line feed never returns to the first column |
| `controls/sub-in-sequence` | old, xterm | text, cursor | SUB ends a sequence and shows nothing; xterm shows an error character in its place |
| `controls/text-in-sequence` | xterm | text, cursor | A non-ASCII character inside a control sequence ends the sequence, and its last byte shows as U+FFFD; xterm takes `é` for the `i` it resembles in Latin-1's other half, which ends the sequence |
| `controls/text-in-sequence` | old, tmux | text, cursor | The same case: old and tmux drop the character and go on with the sequence |
| `controls/back-tab` | xterm | text, cursor | Back-tab (`CSI Z`) moves the cursor, and so ends a wrap that was waiting at the row's end, as every other move does (DEC STD 070); xterm leaves it waiting and the next character lands on the next row |
| `controls/bad-utf8`, `controls/overlong-utf8` | xterm | text | Bytes that are no character show one U+FFFD for each sequence, in the cells xterm uses too (the cursors agree); xterm's print of its screen writes them otherwise |
| `controls/overlong-utf8` | old | text, cursor | The same bytes: old and tmux count the marks otherwise, and tmux a waiting wrap (below) |
| `controls/bad-utf8` | tmux | cursor | The same bytes: old and tmux count the marks otherwise, and tmux a waiting wrap (below) |
| `controls/overlong-utf8` | tmux | text | The same bytes: old and tmux count the marks otherwise, and tmux a waiting wrap (below) |
| `controls/wide-in-one-column` | old, xterm | cursor | On a screen one column wide a wide character is dropped where the cursor is; xterm and old go to the next row first |
| `controls/wide-in-one-column-then-text` | tmux | text, cursor | The same on tmux, which then writes over the first character |
| `controls/wrap-off-then-on` | old, tmux | text, cursor | A wrap waits at the row's end even while wrapping is off, and is done when wrapping is turned on again, as in xterm; old and tmux forget it |
| `controls/ed-two-parameters` | old | text | `CSI 1 ; 0 J` erases as its first parameter says, as in xterm; old erases for each |
| `controls/wrap-pending-tab` | old | text, cursor | A tab at the row's end leaves the wrap waiting, as in xterm; old ends it |
| `controls/tab-stops` | old | text, cursor | `CSI 2 g` clears no tab stop, as in xterm; old clears all |
| `controls/back-tab`, `controls/tab-stops` | tmux | text | tmux's text of its screen has a tab character where a tab moved the cursor; fux has blanks |
| `controls/line-drawing-underscore`, `terminfo/acsc`, `terminfo/smacs+text` | tmux | text | tmux's text of its screen gives line-drawing characters as the letters that were sent |
| `controls/delete-lines-in-region` | tmux | text | Inserting or deleting lines puts the cursor in the first column, as in xterm; tmux leaves its column |
| `terminfo/dl`, `terminfo/dl1`, `terminfo/il`, `terminfo/il1` | tmux | text, cursor | Inserting or deleting lines puts the cursor in the first column, as in xterm; tmux leaves its column |
| `terminfo/is2`, `terminfo/rs2` | tmux | text, cursor | Leaving 132-column mode (`CSI ? 3 l`) does nothing, as in xterm by default; tmux clears the screen |
| `terminfo/rmcup` | tmux | text, cursor | Leaving the alternate screen when not on it still restores the saved cursor, as in xterm; tmux does nothing |
| `controls/alternate-1049-twice` | tmux | text | Asking for the alternate screen of 1049 while on it clears it again, as in xterm; tmux keeps it |
| `controls/alternate-47`, `controls/wrap-pending-cuf`, `controls/wrap-pending-report`, `resize/narrow-full-screen`, `unicode/mark-after-letter-at-end` | tmux | cursor | A cursor waiting to wrap is in the last column, reported and moved from there, as in xterm; tmux counts it one column further |
| `controls/wrap-pending-bs` | tmux | text, cursor | A cursor waiting to wrap is in the last column, reported and moved from there, as in xterm; tmux counts it one column further |
| `controls/save-restore-pen-and-wrap` | tmux | text, cursor | Saving and restoring the cursor keeps a waiting wrap, as in xterm; tmux forgets it |
| `controls/wrap-pending-el` | tmux | text, cursor | Erasing in the line ends a waiting wrap, as in xterm; tmux keeps it |
| `controls/line-position-relative` | tmux | text | `CSI e` and `CSI a` move down and right, as in xterm; tmux does not know them |
| `controls/wide-insert-inside` | tmux | text | Inserting in the middle of a two-column character blanks the whole character, as in xterm; tmux keeps it |
| `controls/c1-as-text` | tmux | text | A C1 control written as UTF-8 is dropped, as in xterm; tmux keeps it in its text |
| `controls/rep-after-mark` | tmux | text, cursor | REP after a letter with a combining mark repeats the letter, as in xterm; tmux repeats the mark |
| `resize/alternate-narrow` | tmux | cursor | Narrowing brings the cursor inside the screen; tmux reports it where it was |
| `unicode/devanagari-joiner`, `unicode/joiner-after-letter`, `unicode/joiner-after-letter-at-end`, `unicode/mark-after-move`, `unicode/three-marks`, `unicode/three-marks-at-end`, `unicode/vs15`, `unicode/vs15-at-end` | xterm | text | The cells and the cursor agree; xterm's print of its screen leaves out or reorders characters that take no column |
| `unicode/skin-tone`, `unicode/skin-tone-at-end` | xterm | cursor | xterm does not join characters into clusters and does not widen one for U+FE0F: each part takes its own columns, and at a row's end a cluster is cut where fux wraps it whole |
| `unicode/bengali-vowel-sign-at-end`, `unicode/devanagari-at-end`, `unicode/devanagari-joiner-at-end`, `unicode/family`, `unicode/family-at-end`, `unicode/family-four`, `unicode/family-four-at-end`, `unicode/flag-at-end`, `unicode/flags-three-at-end`, `unicode/halfwidth-voiced-mark-at-end`, `unicode/joiner-after-style`, `unicode/keycap`, `unicode/keycap-at-end`, `unicode/prepend-at-end`, `unicode/tamil-at-end`, `unicode/tamil-vowel-sign-at-end`, `unicode/thai-at-end`, `unicode/vs16`, `unicode/vs16-at-end` | xterm | text, cursor | xterm does not join characters into clusters and does not widen one for U+FE0F: each part takes its own columns, and at a row's end a cluster is cut where fux wraps it whole |
| `unicode/zero-width-space`, `unicode/zero-width-space-at-end` | old, tmux | text | A format character that joins nothing (U+200B) takes no cell and is dropped, as in xterm; old and tmux keep it in their text |
| `unicode/devanagari-joiner`, `unicode/flags-three`, `unicode/skin-tone`, `unicode/skin-tone-at-end` | tmux | cursor | tmux joins fewer characters than UAX #29 does (a spacing mark, a conjunct; before 3.8 also a flag, a skin tone, U+FE0F): what it does not join it measures apart and cuts at a row's end |
| `unicode/bengali-vowel-sign-at-end`, `unicode/devanagari-at-end`, `unicode/devanagari-joiner-at-end`, `unicode/flag-at-end`, `unicode/flags-three-at-end`, `unicode/halfwidth-voiced-mark-at-end`, `unicode/keycap-at-end`, `unicode/prepend-at-end`, `unicode/tamil-at-end`, `unicode/tamil-vowel-sign-at-end`, `unicode/thai-at-end`, `unicode/vs16-at-end` | tmux | text, cursor | tmux joins fewer characters than UAX #29 does (a spacing mark, a conjunct; before 3.8 also a flag, a skin tone, U+FE0F): what it does not join it measures apart and cuts at a row's end |
| `unicode/halfwidth-voiced-mark` | old | cursor | old measures the same cluster otherwise |
| `unicode/halfwidth-voiced-mark-at-end` | old | text, cursor | old measures the same cluster otherwise |
| `resize/region-then-resize` | old, tmux, xterm | text | When the text below the cursor no longer fits, rows go to `history` from the top, the cursor's row among them, and the cursor is kept at the top: no text is lost. The others keep the cursor's row and cut rows off the bottom (tmux: off the top) |
| `resize/cursor-above-text` | old, xterm | text | When the text below the cursor no longer fits, rows go to `history` from the top, the cursor's row among them, and the cursor is kept at the top: no text is lost. The others keep the cursor's row and cut rows off the bottom (tmux: off the top) |
| `resize/cursor-above-text` | tmux | text, cursor | When the text below the cursor no longer fits, rows go to `history` from the top, the cursor's row among them, and the cursor is kept at the top: no text is lost. The others keep the cursor's row and cut rows off the bottom (tmux: off the top) |
| `resize/shorter-and-back`, `resize/narrow-and-back-full-screen` | old, tmux, xterm | text, cursor | `history` only grows: what a smaller screen sent there stays there, so the screen made large again gets blank rows where the others bring rows back |
| `resize/taller` | old, tmux, xterm | text, cursor | What scrolled off into `history` stays there (it is a file other programs read): a screen made taller gets blank rows at its bottom, where the others bring rows back from their scrollback |
| `resize/overwrite-last-column` | tmux | cursor | After a line is wrapped anew the cursor is on the character it was on; tmux reports it at the line's end |
| `resize/alternate-leave-after`, `resize/hard-lines-narrow`, `resize/narrow`, `resize/narrow-cursor-mid-line`, `resize/narrow-wide-and-back`, `resize/narrow-wide-characters` | tmux | text, cursor | Narrowed, the screen keeps every row it has room for; tmux sends rows above the cursor to its history though the screen has room, and does not get them back when widened |
| `resize/narrow-full-screen` | xterm | text | The main screen's text is wrapped anew, as in tmux and the old emulator; xterm cuts rows at the right and loses what it cut |
| `resize/alternate-leave-after`, `resize/hard-lines-narrow`, `resize/narrow`, `resize/narrow-cursor-mid-line`, `resize/narrow-wide-characters`, `resize/overwrite-last-column`, `resize/widen` | xterm | text, cursor | The main screen's text is wrapped anew, as in tmux and the old emulator; xterm cuts rows at the right and loses what it cut |
<!-- referee:end -->


## Left out

A shell that does not mark its prompt, after its pane is made narrower: bash
draws a long command you have not entered yet a second time below the first
(it clears and redraws as if nothing had been wrapped anew; tmux shows the
same). Ctrl-L or Enter tidies it. With prompt marks (OSC 133: the bash lines
are with the `C-b o` key, above) it does not happen: while a command is
being typed, its line is not wrapped anew when the width changes (its rows
are cut or padded where they are, as kitty and Ghostty do), and the shell's
own redraw lands on it clean. That is done only where the line is surely the
shell's: its last two marks are a prompt and, after at least one cell of it, where the command begins (a prompt of no cells is not one), the
cursor is at or after that on its line, and the prompt began the line or stands above it. In every other case (output
that did not end its line with the prompt after it, a shell that marks only
its prompts, a command that runs) every line is wrapped anew as always, and
no text is ever cut that the shell would not draw again.


Of the mouse, the UTF-8 and urxvt report forms
(1005, 1015: programs get the SGR form or the oldest one) and any use of the
viewer's own;
a link's own id (OSC 8's `id=`: a link on two rows is two links to your terminal), a link of another scheme (`mailto:`, `ssh:`: its text is printed with none) and links in `history`; reading the clipboard (setting it
works); a colour by its name (`OSC 4;1;red`) and the colours xterm has past the cursor's (OSC 13 to 19); the visual bell, the printer codes and memory lock; left and right margins; line feed mode (`CSI 20 h`);
more than 128
bytes in one character (a letter with seventy two-byte marks loses those past the 63rd),
or more than 4 KiB of characters of more than one part in one row (past that a new one
keeps its first part; the pane's `log` says so of both); prompts of the viewer's own (renaming a pane
is a script's, the picker's `,`); a copy mode (`C-b [` is the
editor on the pane's text); Windows. `clear` clears the screen, not the
`history` file (`CSI 3 J` is ignored).

Pictures: sixel is the one picture format, in a pane and in the viewer (DA1 advertises `4`). A
command of the Kitty graphics protocol (`ESC _ G … ESC \`) is read to its end and ignored, with no
answer, so a program that asks whether Kitty pictures are drawn (`a=q`, then `CSI c`) is told only
what the terminal is and falls back at once. A pixel shape other than square is not kept: cells are
counted as if pixels were square. Text written over any cell of a picture takes the whole picture
away; a resize that changes cell pixel dimensions clears pictures; after a picture the cursor goes
to the start of the line below it. The viewer clips any picture to the terminal (never drawing on
the last row) using `fux-vt/src/sixel.rs`, follows no symlinks for `pic-N.sixel`, and draws sixel
only when the outer terminal advertises `4` in DA1.

`TERM=xterm-256color` is the nearest honest name: the keys that are not the viewer's
reach the program as your terminal sends them, and what that terminal description
offers a program is implemented except for the items above.
