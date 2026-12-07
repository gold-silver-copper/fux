# fux FORMAT 3 (minimal)

Signed by the owner on 2026-11-29. `fux::FORMAT` then became 2. This file supersedes FORMAT.md. Raised to 3 on 2026-11-30, on the owner's go-ahead for links: `screen.styled` carries them (§2), which a FORMAT 2 reader would show as text (§5). **(chosen)** marks a detail that decisions-v2 left open, settled here in the simplest way. There is no backwards compatibility: FORMAT 1 sessions, panes and keys are deleted on upgrade.

**koh:** koh does not read or write this format, and it needs no fux on the server. It uses the `fux-vt` crate as a library only.

## 1. Rules

The rules have no exceptions. fux writes no name that is not a row in §2.

1. **One fact per name.** No name repeats another name's fact.
2. **A name starting with a dot is never a fact; nothing reads it as one.** Dot-names are staging, scratch, or helper scripts that are run by their path.
3. **A file either grows or is replaced.** A stream (`log`, `history`) only grows at its end. Every other file is built under a dot-name beside it and renamed over the old one, so a reader sees the old file or the new one, whole.
4. **`generation` brackets the holder.** If two reads of `generation` give the same even number, the holder changed nothing in its folder between them. It makes `generation` even only after every change of a round has succeeded.
5. **The lock is life.** A holder lives exactly as long as it holds the exclusive `flock` on its pane folder. No file says "running".
6. **`run` is the commit of birth.** A folder is a pane only once `run` holds 32 lowercase hex digits and a newline. `main/`, `in`, `ctl`, `generation` and `holder` exist before `run` does.
7. **The holder stays in its folder:** it writes only inside its pane folder and reads no other name of fux's.

## 2. The tree and its names

```
CONFIG = $XDG_CONFIG_HOME/fux (else ~/.config/fux)
  keys/   lib/V/{here,text,close,held,menu}   lib/.V.XXXXXX/
SESSION = $XDG_RUNTIME_DIR/fux (else ~/.cache/fux), or any folder
  .view.XXXXXX/{ctl,cwd,N/{pane,workspace,session,keys,ctl}}   .view.XXXXXX/.pick.XXXXXX/{pane,workspace,session,keys,ctl,shown}
  .text.XXXXXX   .ui.XXXXXX/   .closed.XXXXXX/pane/
  WORKSPACE/                 `main` by default; it holds panes and nothing else of fux's
    PANE/  log generation holder run pid in| ctl| state size modes title cwd notice clipboard
           marks marks.dropped history history.1 pic-N.sixel shown->main|alt main/ alt/ .F.new
      main/, alt/: lines pictures screen screen.styled cursor (and their .F.new)
```

T is the type: d folder, f file, p FIFO, l link. The "When" column lists names in birth or round order. In the last column, "No:" says what the name's absence means.

| Name | T | Writer | When | Lifetime | Grammar | A reader may conclude · absence |
|---|---|---|---|---|---|---|
| `keys/` | d | `fux view` | When it is absent: the defaults | For ever; fux never touches it again | A file `keys/KEY` (0755) is the script the viewer runs when KEY is pressed; every other key goes to the shown pane. A folder is data for scripts (the default prefix, `keys/.picker`, reads `keys/C-b.d/`: a file is a key's script, run on the tab chosen, a folder a question of its own keys; `lib/menu` reads a folder as a menu, a folder in it a submenu). A dot-file is a helper run by path, never bound to a key | The user's bindings. The viewer reads only `keys/KEY` files; it knows no chords or menus. No: the next `fux view` writes the defaults |
| `keys/.shell .new-shell .empty .edit .go .picker .picker.awk` | f | `fux view` | With `keys/` | The user's | sh; `.picker.awk` awk | The user's policy. `.empty` is what the viewer runs for an empty workspace. `.go` shows a tab by place, name, next, prev or last, in the viewer's order (`run`'s mtime, then the name, by `stat`), and prints that order (`.go --tabs WORKSPACE`). `.picker` is the default prefix; `.picker.awk` draws its frames. `.editor` is the user's own and is never written |
| `keys/C-b` and `keys/…/.about`, `keys/…/.repeat` | f | `fux view` | With `keys/` | The user's | `keys/C-b` runs `keys/.picker`, which reads `keys/C-b.d/`. `.about`: a caption line, then optionally `# group: NAME`; `.repeat`: may be empty | Read by `.picker` and `lib/menu`, not by the viewer: a folder's caption (and, for `lib/menu`, heading); `.repeat` present: `lib/menu` stays open for the next key. A key script's caption is its line 2 after `# `, its heading line 3 `# group: NAME` |
| `lib/V/` | d | `fux lib` only **(chosen)** | When absent, by §3.8 | For ever; never rewritten or swept | V = crate version, `-`, 8 hex digits of a hash of the scripts | Complete scripts for build V. No: never written, or the write failed |
| `lib/V/here text close held menu` | f 0755 | the same | With `lib/V` | With `lib/V` | `here [SESSION]` prints the pane it runs in · `text PANE FILE [MARKS]` writes the pane's text and prints the line offset; exits 0 whole, 2 torn but written, 1 failed **(chosen)** · `close PANE` (§3.4) · `held DIR` exits 0 held, 1 free, 2 cannot tell · `menu FOLDER` (§3.7) | fux's sh and perl readers of the format. To override one, copy it into `keys/` and bind the copy |
| `lib/.V.XXXXXX/` | d | the same | While `lib/V` is written | Renamed or removed; a crash leaves it | – | Nobody's |
| `SESSION/`, `WORKSPACE/` | d 0700 | `fux start`, `fux view` | `mkdir -p` on first use | The user's | Name: `[A-Za-z0-9._-]{1,64}`, not starting with `.` or `-` **(chosen)**; a workspace may also be a path | Every entry without a dot is a workspace (in a session) or a pane (in a workspace) |
| `.view.XXXXXX/` | d 0700 | `fux view` (mkdtemp) | At the viewer's start | Removed by its viewer; a killed viewer leaves it | – | One viewer's folder |
| `.view.X/ctl` | p | the viewer | At the start | With the folder | Lines up to 4096 B: `quit`, `workspace NAME`, `pane NAME`, `next`, `prev`, `show DIR` **(chosen)**; any other line is a message | Key scripts' stdout and stderr go here |
| `.view.X/cwd` | f | the viewer | Once, at the start | With the folder | Path, then `\n` | Where the viewer was started |
| `.view.X/N/` and its links `pane workspace session keys ctl` | d, l | the viewer; N = 1, 2, … | Before key script N starts | Removed when it ends | Absolute targets | The script's working directory. No `pane`: the workspace shows no pane |
| `.view.X/.pick.XXXXXX/` and its links `pane workspace shown session keys ctl` | d, l | `keys/.picker` (mkdtemp), beside its own `N/` | Before a key script chosen in the picker runs | Removed when that script ends | Absolute targets | That script's working directory: `pane` the tab chosen, `workspace` its workspace, `shown` the tab the viewer showed (none: it showed none) |
| `.text.X` | f | key scripts (mktemp) | Scratch | Removed by the script that made it | Script's own | Nobody's but its maker's |
| `.ui.XXXXXX/` | d | scripts that show a pane of their own (`keys/.picker`, `lib/menu`), by mkdtemp | While that pane lives | Removed by its maker once the pane has ended; `keys/.picker` also removes one a minute old whose pane's holder is gone and whose `.by` names no live process | A dot-named workspace holding the script's pane, and that script's dot-files (the picker's `.ans`, what was chosen, and `.by`, the pid of the picker that reads it) | Nobody's: never listed as a workspace or a tab, by rule 2 |
| `.closed.X/pane/` | d | `lib/close` | At close | Removed once `fux wait` returns | A pane | A pane that is in no workspace |
| `PANE/` | d 0700 | `fux start` (`mkdir`, the claim) | Birth step 1 | Until `rm -r`; one run, never restarted | A name | With a valid `run`: a pane. Without one: being born, or a failed start (see `log`) |
| `log` | f, stream | `fux start` creates it; the holder appends its stderr, while `generation` is odd **(chosen)** | Before the holder starts | Folder | Lines, control characters shown as `?`; at most 64 KiB, the last line then says it is full | Why a start, a round or a write failed |
| `main/` | d | holder | Before the FIFOs | Folder | – | Empty: no frame yet |
| `in` | p | holder | Before `run` | Removed in the holder's last round, or by close | Bytes for the pty; 64 KiB are queued, then writers wait; dropped after a hangup | Bytes only. Opened O_NONBLOCK, ENXIO means nothing reads it |
| `ctl` | p | holder | After `in` | The same | Lines up to 1280 B: `kill [SIGNAL]`, `resize COLS ROWS [CELLW CELLH]` (decimal digits, no sign or leading 0; COLS, ROWS 1 to 500; the size of a cell in pixels, each 1 to 65535, of the viewer's terminal when it knows it, cut so that COLS×CELLW and ROWS×CELLH are at most 65535; without it none is known, and the program is told no pixels), `colours FG BG C0 … C15` (18 values, each `#rrggbb` or `-`; kept in memory only), `notify TEXT`; blank lines are ignored | The sentinel: a holder that finds `ctl` gone leaves, at once if woken, else within 2 s |
| `generation` | f | holder | `1` first, then odd and even around each round | Folder | Decimal u64, then `\n`; it wraps | Rule 4 and §3.3 |
| `holder` | f | holder | Once, after `generation` | Folder | Decimal pid, then `\n` | The holder's process, for `lib/here`. Never signal it |
| `run` | f | holder | Once, after `holder` | Folder | 32 lowercase hex digits, then `\n`; its mtime is the pane's birth | Which run this folder is. The same `run` before and after a read means the same folder. Tabs are shown in birth order, then by name **(chosen)** |
| `pid` | f | holder | Once, after the spawn | Folder | Decimal, then `\n` | The program, which leads its own session and group, for `lib/here`; signal it through `ctl`. No: not recorded (`log` says why) |
| `state` | f | holder, tried after the rest of a round (the last screen is surely there only at an even `generation` after it; no round opened, no final word) | At an outcome | Changes only from `hungup` to a final word | `hungup` · `exited N` · `killed N` · `lost E` (the wait failed) | Probe the lock first. Free and a final word: how it ended. Free and none, or `hungup`: lost. Held and none: it runs. Held and `hungup`: it runs, hung up |
| `size` `modes` `title` `cwd` `notice` `clipboard` | f | holder, in a round | When changed (`clipboard`: at each OSC 52) | Folder | `COLS ROWS` (1–500) · mode words, `mouseN`, `keysN` · one line · absolute path (OSC 7, this host only) · `N[ WORDS]` (no words: a bell) · the bytes copied | No `title`, `cwd` or `notice`: none yet. `cwd` is removed when the program names another host |
| `marks`, `marks.dropped` | f | holder, in a round | When changed | Folder | `LINE BYTE prompt\|command\|output\|end[ CODE]`, where LINE counts from the pane's first line ever · decimal | Line n of `marks` is mark number `marks.dropped` + n |
| `history` | f, stream | holder, while odd | Rows that scroll off are appended; a resize never takes rows back | Folder | Text lines; a line longer than 8 MiB is ended there, and `log` says so | The text above `history.1`'s lines and above the screen |
| `history.1` | f | holder: `history` is renamed to it, while odd | When `history` passes 4 MiB | Until the next rotation | The same | The older text |
| `pic-N.sixel` | f | holder, while odd | When a sixel picture is placed (at most 4 MiB, 8 per screen, 500×500 cells) | While either screen has it | One sixel string `ESC P … q … ESC \` | Sixel bytes for `pictures`; removed once neither screen references it |
| `main/{lines,pictures,screen,screen.styled,cursor}` | f | holder, in a round | When changed | Folder | `TOP\n` then the rows that continue the row above · `pic-N.sixel ROW COL COLS ROWS CELLW CELLH` (negative ROW: rows off the top) · rows as text, trailing blanks cut · rows with SGR codes and links only: `ESC ] 8 ; ; URI ESC \` before a linked run, `ESC ] 8 ; ; ESC \` after it, no row ending in a link (URI: 1 to 2083 bytes of 0x21–0x7e, `http`, `https` or `file`); at most 8 KiB of links a row, a link past that written as none · `ROW COL shown\|hidden SHAPE` | TOP is how many text lines are before row 0. Each screen has its own cursor and pictures. A row of `screen.styled` whose link does not end in it, or whose links are over 8 KiB, is read with none |
| `alt/` and its five files | d | holder | Filled before `shown` turns to it; removed after `shown` turns back | While a program has the alternate screen | As in `main/`; TOP is 0 | No `alt/`: no alternate screen |
| `shown` | l | holder, in a round | When the screen changes | Folder | `main` or `alt` | The screen that is drawn. No: no round yet |
| `.F.new` (any depth) | f, l | holder | During a write | Renamed at once; a crash may leave one | – | Nobody's |

## 3. Protocols

**3.1 Birth** (`fux start [WORKSPACE/]NAME -- PROGRAM …`; with no NAME, the first free number from 1 to 9999)
1. `mkdir -p` the workspace, then `mkdir` the pane folder: this is the claim. EEXIST is refused.
2. `chdir` into the folder, open `.`, and take the exclusive `flock`, blocking.
3. Create `log`. Spawn `fux hold CWD PROGRAM …` in a new session, with the locked descriptor as its stdin, `log` as its stderr and a pipe as its stdout.
4. The holder checks that its stdin is its working directory. It then makes `main/`, opens a pty, and makes `in` and `ctl`.
5. It writes `generation` = 1, then `holder`, then `run`. Birth is committed.
6. It spawns the program on the pty, in its own session. If that fails, it logs why, removes the FIFOs and exits 127 (not found) or 126. The folder keeps a `run` with no `pid` and no `state`, so readers see it as lost **(chosen)**.
7. It writes `pid`, then tries the first round, which ends at `generation` = 2. The holder prints its line once the first round has been tried; a failed first round is retried like any round. `fux start` then prints the folder's path. `fux start` exits with the holder's code.

**3.2 Round** (the holder)
1. Make `generation` odd. If this fails, nothing else of the round is written. In the last round that means no final `state`, `generation` may stay at the even value before, and there may be no `log` line: `fux wait` says `state lost`.
2. Append to `history` the rows that scrolled off. If it passed 4 MiB, rotate it.
3. Rename each changed file into place, in this order: `title marks marks.dropped size modes`, then the screen files (fill `alt/` before `shown` turns to it), then `shown`, then remove a left `alt/`, then `clipboard cwd notice`, then try `state`, even if an earlier write of the round failed (that write can fail too). In the last round, after the program's end, also remove `in` and `ctl` **(chosen)**.
4. Make `generation` even only if every write succeeded. Otherwise it stays odd, and the holder tries again within 2 s. The last round is not tried again: a holder whose last round fails exits, and readers see it as at a death (§3.5).

**3.3 Committed read** (`lib/text`, `fux wait`'s readers, and any script)
1. Read `run` (R1). If it is not valid, stop: this is not a pane.
2. Read `generation` (G1), then the files, then `generation` (G2), then `run` (R2).
3. The read is **whole** if R1 = R2, G1 = G2, and G1 is even.
4. Otherwise probe the lock. If it is held, wait 10 ms and go back to step 2, at most 50 tries **(chosen)**. If it is free, or the tries run out, the read is **torn**, and that is final: a dead holder at an odd `generation` never makes a read whole. A failed probe (EACCES, EIO) means "cannot tell", never "free".
5. A torn read may be displayed. It certifies nothing.

**3.4 Signals and close**
1. `kill N` on `ctl` sends signal N to the program's process group. A bare `kill` makes the holder close the pty master, so the program is hung up, and `state` becomes `hungup`. The holder handles the program's end before `ctl` in the same wake, and refuses a signal once it has seen the end.
2. `lib/close PANE`, used by `C-b x y` and `.shell`:
   1. G = `mktemp -d SESSION/.closed.XXXXXX`.
   2. `mv PANE G/pane`.
   3. `rm G/pane/in`. Then open `ctl` for writing, `rm` it, and write `\n`.
   4. Detached from the pane's session, so the hangup cannot stop it **(chosen)**: `fux wait G/pane`, then `rm -rf G`.
3. The holder wakes, finds no `ctl`, and exits without writing `state` **(chosen)**. The kernel then hangs up the program.
4. `fux wait DIR` refuses a folder with no valid `run`. Otherwise it takes a blocking shared lock and prints `pid N` (0 if `pid` is absent) and `state S` (`lost` if `state` is absent). If `generation` is odd once it has the lock, it prints `state lost`: a torn read certifies nothing.

**3.5 Death** (kill -9, a crash, a reboot)
1. The kernel releases the lock and closes the master, which hangs up the program's session.
2. `in` and `ctl` may be left with no reader, along with `.F.new` files and an odd `generation`. A nonblocking open of a FIFO then gets ENXIO.
3. Readers see a free lock and no final `state`, so the pane is lost. If `generation` is odd, every read is torn.
4. A reboot removes the default session. A session on disk keeps its dead panes until the user removes them. Nothing restores and nothing sweeps.

**3.6 Tabs and focus** (`fux view [WORKSPACE] [KEYS]`)
1. The viewer makes `.view.XXXXXX/` with `ctl` and `cwd`, and writes `keys/` if it is absent.
2. Its tabs are the workspace's entries that have a valid `run`, in birth order (the mtime of `run`), then by name. It looks again whenever the workspace folder changes. Focus is kept in the viewer's memory only, so two viewers focus independently **(chosen)**. It starts on the first tab.
3. The focused pane gets the whole terminal, and the viewer sends it `resize`. A hidden pane keeps its size **(chosen)**.
4. A key K for which `keys/K` is a file runs that script in `N/`; every other key goes to the shown pane. The lines a script prints are read on `ctl`: `pane NAME`, `next`, `prev`, `workspace NAME`, `quit`, `show DIR`, or a message. A NAME that is not a tab is shown as a message.
5. `show DIR` puts the pane DIR, wherever it is, on top of a stack of shown panes, and the top one is shown full screen with the keys: when it ends (its lock is free or its folder another) the one beneath it is shown if it still lives, else the focused tab, and `pane NAME` empties the stack. It is how every UI of fux's own or the user's is a script: a menu, a picker, a whole other view.
6. A new pane is not focused until a script says `pane NAME`. If the focused pane goes, focus moves to the next tab, else to the last. If there is no tab, the viewer runs `keys/.empty`.

**3.7 The menu** (`lib/menu FOLDER`, a prefix for a keys folder of one's own; the default `keys/C-b` runs `keys/.picker`, which shows its pane the same way, in steps 1 and 2, and runs a key script chosen in `.view.X/.pick.X/`)
1. Make `.ui.XXXXXX/` in the session, and start in it a pane running the menu: it draws FOLDER's entries (each file's caption and heading, each folder's `.about`, `…` for a folder) and reads one key.
2. Print `show` with that pane's path, and wait for it to end.
3. The pane prints the chosen entry and ends. A file: run it, here, in this key script's `N/`, so it has the same links and its lines reach `ctl`. A folder: go back to 1 with it. A key with no entry: nothing.
4. If FOLDER has `.repeat` and the chosen entry was a file, go back to 1. Remove `.ui.X/`.

**3.8 lib install** (`fux lib`, which key scripts call as `"$(fux lib)"/NAME` **(chosen)**)
1. P = `CONFIG/lib/V`. If P exists, print P and exit 0. It is never compared or rewritten.
2. `mkdir -p CONFIG/lib`, then S = `mkdtemp lib/.V.XXXXXX`. Write the five scripts (`here text close held menu`) from the binary into S.
3. Rename S to P. If P appeared meanwhile (EEXIST or ENOTEMPTY), another writer won: remove S.
4. On any failure, remove S and exit 1. Otherwise print P.

## 4. What fux does not promise

- **Durability after power loss.** fux never calls fsync. After a power loss any file may be empty, partial or missing, and an invalid `run` means "not a pane".
- **Network filesystems.** fux needs a local filesystem with `flock`, FIFOs and POSIX rename, with the holder and its readers on one host.
- **Protection from the same user.** Anyone with the uid can write any name, hold any lock, or touch `run`, which reorders the tabs. A shared lock held for ever stalls `fux start` for ever.
- **The pid-reuse window.** A `kill N` that arrives after the program was reaped, but before the holder saw its end, goes to a group that may be empty or reused.
- **Other limits.**
  - The 50 tries in §3.3 are not a time bound.
  - Text older than `history.1` is gone.
  - Two viewers on one pane each resize it (with their terminal's cell in pixels, or none) and tell it their terminal's colours (all `-` from one whose terminal answered none), and the last one wins.
  - Killed viewers, scripts and installs leave their dot-names, unswept, but a `.ui.X` a minute old whose pane's holder is gone, which `keys/.picker` removes. Old `lib/V` folders stay until removed by hand.

## 5. Disposition

**Removed** (decisions-v2):
- **Splits:** `layout`, `.layout.new`, `fux layout`, the workspace lock, `N/row` and `N/col`, and the split, resize, move, arrange and zoom keys. Tabs only.
- **`--out` jobs:** `out`, the job kind and the kind test. Every pane is a terminal.
- **Telling programs about the outer terminal:** the `colours` and `keyboard` files, their staging, `told()` and the `../..` trust check. The colours came back as a `ctl` line instead (§2): the viewer asks its terminal (OSC 10, 11, 4 for 0 to 15, DA1 last) at its start and again when it reports a theme turn (2031), one set out at a time (the next only after this one's DA1), and sends `colours …` to the pane it shows once a set is over (its DA1, or 10 s; then it asks no more, and answers that come with no set out are not used) and when a set gives others: that set's answers, `-` for each it did not get (all `-` when none came), the last viewer winning (§4); the holder keeps them in memory, for questions about colours the program did not set and for 996/997.
- **Cell size in pixels** on `resize` (it existed for pictures only; it came back in FORMAT 3 as the terminal's real cell or none, below), and the **cursor colour** a program sets.
- **Styled history** (`history.styled[.1]`, `C-b M-c`, `text`'s `styled` argument). **Links** (`main|alt/links`, the OSC 8 closer) came back in FORMAT 3 inside `screen.styled` (§2), with no file of their own, and **sixel pictures** (`main|alt/pictures`, `pic-N.sixel`, DA1 `4`) came back in FORMAT 3 as well.
- **The viewer's chords and drawn menus:** the menu box, its entries and its key handling. The viewer only runs `keys/KEY` files; the prefix is `keys/.picker` and menus `lib/menu`, scripts that show a pane (§3.7).
- **Scripts:**
  - restore: `.restore`, `command`, `.before`, `.restore.X/`, the session lock;
  - rename: `.rename`, `reserved`;
  - search and find: `.search`, `C-b f *`, `.pick` and its finders (the prefix is `.picker`);
  - zoom: `.alone`.
- **koh's tree** (`STATE/fux/`, `koh-sessions/`, `koh-jobs/`, `.gone.*`), and fux's Rust API for koh (`view_pane`, `command`, the shared pane reader).

**Changed** (decisions-v2):
- `status` became `holder` and `pid`, each written once.
- `state` is never `running`, and is absent until an outcome.
- The root `cursor` became `main/cursor` and `alt/cursor`. A program's cursor colour (OSC 12) is no longer kept: the cursor is drawn in the terminal's own colour.
- `ctl` is the sentinel and takes `kill [SIGNAL]`. `in` is bytes only. Close removes `in` and `ctl`.
- `main/` exists before `run`.
- `fux start` locks blocking. `fux wait` refuses a folder with no `run`.
- A committed read uses `run` plus an even `generation`, and a torn read is final.
- `.view.PID` became `.view.XXXXXX` (mkdtemp).
- `history` is append-only.
- `lib/` holds only `here text close held menu`, in `lib/V`.
- The dot-name rule is worded with no exception. That is possible because the holder's `.F.new` files are not facts.
- **FORMAT 3:** `screen.styled` carries the links (OSC 8) a program printed, row by row (§2); `screen`, `lines` and `history` stay plain. A FORMAT 2 reader would show their markup as text, so the number was raised.
- **FORMAT 3, revised:** `resize` takes the viewer's terminal's cell in pixels after the size, as the terminal answered `CSI 16 t`; a `resize` without it clears it. A program is told pixels (its pty's, mode 2048's, `CSI 14 t` and `16 t`) from that cell only, never a guessed one. The number is not raised: no folder file changed (an older holder refuses the four-number form, and a viewer does not ask again: a pane under it keeps its size until it is restarted).

**Chosen** (where decisions-v2 left a detail open):
- **Layout:**
  - `layout` goes entirely;
  - tabs are in birth order (the mtime of `run`), then by name;
  - focus lives in each viewer's memory, and the viewer starts on the first tab;
  - viewer `ctl` takes `pane NAME`, `next`, `prev`;
  - if the focused pane goes, focus moves to the next tab, else the last;
  - only the shown pane is resized.
- **Names:**
  - names may not start with `-`, and there is no reserved-word list;
  - `lib/V` is written by `fux lib` only, and there is no `N/lib` link: scripts call `"$(fux lib)"`;
  - lib staging is `lib/.V.XXXXXX` (mkdtemp);
  - a menu is a pane: `keys/C-b` runs `keys/.picker`, which shows a pane of its own through `show DIR` and runs a key of `keys/C-b.d/` on the tab chosen; `lib/menu` is the plainer menu; `.about`, captions and `.repeat` are their data (owner's choice, D134).
- **Holder:**
  - the holder appends to `log` only while `generation` is odd, so rule 4 needs no exception;
  - the holder removes `in` and `ctl` inside its last round.
- **Exit codes:**
  - `held` exits 0, 1 or 2;
  - `text` exits 0, 2 (torn but written) or 1.
- **Close:**
  - its wait runs detached;
  - a holder that leaves through close writes no `state`, and neither does a failed spawn, so both read as `lost`;
  - `fux wait` prints `pid 0` when `pid` is absent.
- **Committed read:** 50 tries, 10 ms apart.

## 6. How it is proven and finished

- **Tests first:** real holders, viewers and scripts, synchronised by a held lock or a pipe, never by sleeps. One test per protocol in §3, each written to fail on FORMAT 1 where FORMAT 1 had the bug (the start lock race, a dead holder's odd round read as whole, the same name with another run).
- **A closed-world check:** after every integration test, and in a `kill -9` loop, every name in a pane, workspace and session is a row of §2.
- **Property tests** for line and key chunking and the marks arithmetic (`lib/text` against the emulator). The tmux referee stays as it is. Fuzzing by hand before a release.
- **The TLA+ model** (`spec/`, about 240 lines) is trimmed to this protocol: birth, a round, a committed read, close, death and `fux wait`. Its restore and settle parts go with those features. It runs in CI only when a protocol file changes, and is deleted if its traces stop matching the code.
- **No** Lean, Coq, Alloy, Kani, Verus, loom or Bend.
- **Done:** every name fux writes is a row here and the reverse; all checks are green on Linux and macOS; by hand, a viewer with two tabs, a close, a crash, and copy from the alternate screen.
- **Review:** two rounds. A finding counts only with a failing test, a model trace or a mismatch between this document and the code. Round 2 checks round 1's fixes only.

