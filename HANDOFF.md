# Handoff: continuing work on fux

Updated 2026-12-08, at `fux` 0.49.0 / `fux-vt` 0.25.0 / `fuxix` 0.14.0 (tag `v0.49.0`, all three on
crates.io). Read this first, then `README.md` (the contract: commands, the pane folder's files, keys,
bounds), `FORMAT.md` (the on-disk pane format), and `DESIGN.md` (one page: the model and the parts).
The old design log, `DECISIONS.md`, is in git history.

## What fux is

A terminal multiplexer that is a view over the filesystem and pane daemons.

- A **pane** is a directory kept by one **holder** process: it owns the program's pty and a terminal
  emulator, and publishes what the terminal shows as files, one file per fact. It takes typed bytes
  from the FIFO `in` and commands from the FIFO `ctl`.
- A **workspace** is a folder of panes shown as tabs in birth order (mtime of `run`, then name).
- The **viewer** (`fux view`) is one more client: it draws one pane at a time (the focused tab, or a
  pane a key script asked it to `show`) on the whole terminal, sends typed bytes to its `in`, and
  runs the script `keys/KEY` for a key that has one. There is no status bar and no corner overlay.
- A **key binding** is an executable script in a directory (`keys/C-b` runs `keys/.picker`, which
  lists live workspaces/tabs and runs scripts from `keys/C-b.d/`). Helper scripts (`here`, `text`,
  `close`, `held`, …) live in `lib/` and are installed on demand by `fux lib`.
- No server, no socket. `cat`, `ls`, `printf`, `rm` are clients. Behaviour is emergent from what the
  filesystem and processes do; there are no safeguards against a user's own `mv`, `rm` or `kill`
  (the README's "don't" list says what happens instead).

## Branches and history

| Name | What it is |
|---|---|
| `master` | this fux, since 2026-11-21 (an orphan branch with no history shared with fux 1) |
| `old-main` | fux 1, fux2 and the first fux3: the earlier `master`, kept as it was |

Old tags (`v0.38.0` and earlier) and crates.io versions up to `fux` 0.38.0, `fux-vt` 0.17.0 and
`fuxix` 0.10.0 are fux 1's. `tools/referee` builds the old emulator from a commit on `old-main`, so
`old-main` must stay.

## The code

Three crates, zero external dependencies (CI checks that `Cargo.lock` names exactly these three).
10,440 hand-written lines (`./sizes.sh`: `fux-vt` 5,645, `fuxix` 395, `fux` 4,400 including `keys/`;
586 generated Unicode table lines apart).

| Crate | What | Notes |
|---|---|---|
| `fuxix` | system calls std does not give: pty, poll, FIFO, new session, signal, winsize, raw mode, `Watch` (inotify/kqueue) | every `unsafe` in the project is here |
| `fux-vt` | `#![no_std]` terminal emulator: sparse `Row`, ring `Grid`, slice CSI, UTF-8 fast path, 2-level O(1) Unicode tables (`tools/unicode.py`), `sixel`, `base64`, `files` (`Shown::read`, `Ctl`), `frame` (`Term::frame`) | `#![forbid(unsafe_code)]`; `Term` has no public fields |
| `fux` | `src/holder.rs` (one process per pane, writes the files), `src/view.rs` (the viewer: `Option<Pane>` ownership, direct single-pass diff into `Render::front`), `src/keys.rs` (key/report parser + embedded `keys/` defaults), `src/lib.rs` (CLI, called by `src/main.rs`), `src/help.txt` (`fux --help`), `keys/` (default key scripts, including `keys/.picker`), `lib/` (installed by `fux lib`) | `#![forbid(unsafe_code)]` |

What the library exports for a carrier (`koh`): `fux::command(args)` and `fux::main()`, `fux::key`,
`fux::FORMAT` (currently `3`), `fux::TERM_PROGRAM`, and pane-file helpers (`is_name`, `plain`, `Meta`,
`Stamp`, `stamp`, `replace`, `staging`, `write_new`, `lines`, `run_of`).

Rules the code follows (the first and the fourth are enforced by clippy; the others are design rules,
kept by review and tests):
- No panics in non-test code: `unwrap`, `expect`, indexing, `panic!`, `todo!`, `unreachable!`,
  `option_option`, `iter_over_hash_type`, `cast_*` are denied in workspace clippy lints.
- One source of truth for every fact, in the code and in the files. Deliberate exceptions are caches
  of what was written, such as the holder's `written` map and `generation`, and the viewer's
  `Render::front` and `From`.
- Everything has a bound (the README gives them under "A pane's files" and "Bounds"). Holder losses
  go to `log` (capped at 64 KiB). Bytes written to `in` after the program hung up are dropped.
- `File::open`, `fs::read` and `fs::read_to_string` are refused by `clippy.toml`: a FIFO put there by
  anyone would hang the caller. Use `sys::open`, `sys::open_regular`, and `sys::open_fifo`.
- Tests state contracts and invariants; no golden snapshots or pixel-exact locks on procedural output.

## The pane folder (summary; `FORMAT.md` and `README.md` are the contract)

```
in, ctl                             FIFOs: typed bytes; commands (kill, resize, colours, notify)
run                                 which run the folder is: 32 hex digits, written once
holder, pid, state, log             holder pid; program pid; exited/killed/hungup/lost; errors (<=64 KiB)
generation                          odd while the holder writes a round, even when files agree
size, modes                         terminal size (COLS ROWS); input modes
title, cwd, clipboard, notice       what the program said (notices forwarded only while pane is shown)
shown -> main | alt                 symlink to the active screen folder
main/ screen screen.styled lines cursor pictures   main screen (always present)
alt/  screen screen.styled lines cursor pictures   alternate screen (present while active)
pic-N.sixel                         sixel pictures referenced by `shown/pictures`
history, history.1                  text that scrolled off the main screen (rotated at 4 MiB)
marks, marks.dropped                OSC 133 prompt marks (<=1000) and count dropped
```

`generation` brackets every round: a reader that needs several files to agree checks the same even
`generation` before and after. The viewer watches the shown pane's directory with `fuxix::Watch`
(inotify on Linux, kqueue on macOS) so atomic renames of `generation` wake it immediately; small
interactive typing echoes publish immediately via `Dirty::Prompt`.

## Standards

Controls follow xterm (`TERM=xterm-256color`); text segmentation follows UAX #29 (Unicode 17.0.0);
widths follow fux's documented rule; protocols follow their specs (kitty keyboard, OSC 8 links, OSC 9
notices, OSC 52 clipboard write, OSC 133 marks, sixel pictures, mode 2026 synchronized output, mode
2027 grapheme clustering, mode 2031 theme, mode 2048 in-band resize) except where `README.md` lists
departures. Clipboard reads and Kitty graphics are left out. `tools/esctest` and `tools/referee` run
in CI and fail on any unlisted disagreement.

## Names, and no variables

The default session is `$XDG_RUNTIME_DIR/fux`, else `~/.cache/fux`. Paths starting with `/` or `.`
address workspaces/panes directly. Keys live in the optional second argument to `fux view`, else
`$XDG_CONFIG_HOME/fux/keys`, else `~/.config/fux/keys`. A pane's program sees `TERM_PROGRAM=fux` and
`TERM_PROGRAM_VERSION`; XTVERSION says `fux VERSION`. fux reads no `FUX_*` variables; key scripts
receive symlinks (`pane`, `workspace`, `session`, `keys`, `ctl`) in a private per-script folder under
`SESSION/.view.XXXXXX/`.

## Build, test, try

```sh
cargo build --release --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked -- --test-threads 4          # 203 tests (21 fux, 1 carrier, 96 panes, 85 fux-vt)
cargo test --release --locked --test panes --test carrier -- --test-threads 4
./example.sh                                                 # README example
tools/help-agents.sh                                         # runs every command on `fux --help`
python3 tools/perf.py target/release/fux                     # speed beside tmux (run on desk)
tools/picker/run                                             # C-b picker contracts under podman
```

Needed: stable Rust with clippy, Python 3, sh, less, perl (`keys/.picker` and the help page's perl
section); the referee also needs xterm, Xvfb and tmux. Releases: `cargo publish` for `fuxix`, then
`fux-vt`, then `fux`.

Upgrading a running session: existing holders keep their old binary until panes are restarted. The
viewer writes default key scripts only when the keys folder does not exist: remove it (or pass a new
keys directory to `fux view`) to pick up updated defaults.

CI (`build` on Linux and macOS, `esctest`, `referee`) runs on pushes and PRs to `master` and `next`
and takes ~2 minutes.

## State at handoff

- CI green on `v0.49.0`; **203 tests** (21 `fux`, 1 `carrier`, 96 `panes`, 85 `fux-vt`), 0 clippy
  warnings, `esctest` and `referee` passing.
- End-to-end speed on `desk` (2026-12-08, Linux x86_64, Intel Core i5-9600K, cores 4–5, `tmux 3.7c`):
  - `seq 1 2000000` flood: **0.84 s** (tmux 1.03 s)
  - key to echo: **0.78 ms** slow / **0.69 ms** fast (tmux 0.24 / 0.22 ms)
  - idle CPU: **0.06%** viewer, **0.0006%** holder (tmux 0%)
  - busy 200×60 repaint: **716 frames/s** at **3.2% viewer + 12.7% holder CPU** (tmux 698 frames/s at 99.8% CPU)
  - slow link (100 KiB/s): **0.18 ms** (tmux 0.15 ms)
- `fux-vt` standalone throughput (50×200, 1 core, Xeon Cascade Lake): **134.1 MB/s** 0-history
  geometric mean (#1 of 7 engines; Ghostty 91.4, Alacritty 88.7) and **112.1 / 103.9 MB/s** at 10,000
  rows of history.

## Decided by the owner (do not reopen without new evidence from use)

- No copy mode: `C-b c` opens the pane's history and screen in an editor (as an executable `.editor`
  in the keys folder runs it, if there is one, else `$EDITOR`, else `$PAGER`, else `less`). No
  observing viewer. Mouse is passed through to programs; no mouse resizing.
- No command in the binary that a script recipe can do; recipes are plain sh (perl alternatives are
  documented, not required).
- Plain and styled screen files both stay; no header lines in files; one file per fact.
- When a pane shrinks, the main screen's text is kept: rows go to history and the cursor may move.
  The alternate screen is cut or padded; it has no history.
- Lowest common denominator of Linux and macOS; no workarounds for a platform's kernel bugs (a failed
  system call is reported, never retried). The holder keeps the pty's slave open while the program
  runs, which keeps a program's last output on macOS too. No Windows.
- The pane folder's format: folder per screen (`main/`, `alt/`), `shown` symlink, `generation`.
- No `Term::replay`: koh and fux draw through `Term::frame` (the visible screen, cursor and input
  modes). Hidden state (protection, DECSACE, the level, saved pens, the drawn mark) stays exact
  inside `fux-vt` and never reaches a terminal.
- No code-generation hints: no `#[cold]`, `#[inline]`, `#[inline(always)]`, `#[inline(never)]`,
  `#[optimize]` or any attribute like them, anywhere. Speed comes from what the code does, not from
  steering the compiler; a benchmark that moves with code layout alone is noise to understand, not a
  reason to add one.
- No viewer corner overlay or background-tab bell/notice forwarding: only the shown pane's new
  notices (BEL / OSC 9) are forwarded to the outer terminal; background tabs stay quiet and keep
  their `●` indicator in the picker.
- Sixel pictures are supported (bounded `#![no_std]` decoder/cutter in `fux-vt/src/sixel.rs`, viewer
  passes regular `.sixel` files on and clips non-square/oversized images); Kitty graphics remains out
  (read to its end and ignored). The kitty keyboard protocol stays.
- The `C-b` picker (`keys/.picker`) is a single persistent Perl script (zero forks per keypress or
  idle tick) showing live workspaces and tabs as a tree (current workspace expanded, other workspaces
  folded by default; `W` creates a new workspace).

## Open work, roughly in order

1. **Daily use.** Use `v0.49.0` daily across real desktop terminals (Linux and macOS); let real
   friction decide the next changes.
2. **Small known items:**
   - `keys/.edit` passes no line number to an `$EDITOR` wrapper script it does not recognize by name
     (an executable `.editor` in the keys folder receives the line number).
   - A pane kept by a holder from an older build writes its old file layout and ignores newer `ctl`
     forms (`resize COLS ROWS CELLW CELLH`, `colours`).
   - A folder whose own name ends in a newline is not supported by the default sh scripts (sh strips
     trailing newlines from `$( )`).
   - A mistyped path to `fux view` creates parent directories before rejecting an invalid workspace
     name.
   - `Session::key` in `tests/panes.rs` does not set `COLUMNS`/`LINES` and reuses folder numbers,
     unlike the real viewer.
3. **koh:** update `koh` to `fux` 0.49.0 / `fux-vt` 0.25.0 / `fuxix` 0.14.0 when ready, and evaluate
   carrying pane folders between machines once the folder format stays settled.
