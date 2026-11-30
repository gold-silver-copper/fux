# esctest: xterm's conformance suite against fux-vt

Baseline (fux-vt 0.21 with DECRQCRA, esctest2 at 2798f121): of 567 tests, **279 pass, 245 fail, 26 are
esctest's own known xterm bugs and 17 are skipped** (VT level 5). Every one that does not pass is in
`expected.txt` with its reason. 70 of the failures are left and right margins, which fux-vt does not have.

## Running it

    cargo build --release --locked -p fux-vt --example vtpipe
    tools/esctest/run.py

`run.py` needs Python 3.12 or later and nothing else. The first run downloads esctest2, pinned at commit
2798f121, into `~/.cache/fux-esctest` (`--cache DIR` puts it elsewhere). Each test runs alone on its own
80x25 pty: esctest is at one end, and `vtpipe` (`fux-vt/examples/vtpipe.rs`) is the terminal at the other.
esctest runs with xterm's expectations, as `--expected-terminal=xterm --max-vt-level=4 --timeout=1
--xterm-reverse-wrap=383`. A whole run takes about half a minute.

Other options: `--jobs N` (the default is 8 or the number of CPUs, whichever is fewer), `--vtpipe PATH`, and
a regular expression that keeps only the tests it matches. Each test's esctest log is in `DIR/logs`.

A run fails (exit 1) when any test's outcome differs from `expected.txt`, in either direction: a test that
now passes must leave the file too. So the file is never stale.

## expected.txt

There is one line per test that does not pass: `NAME<TAB>OUTCOME<TAB>REASON`. Comment lines (`#`) group the
lines by family. The OUTCOME is one of these:
- `fail`: esctest failed the test, or it waited for an answer that never came ("Timeout waiting to read").
- `knownbug`: esctest expects xterm to fail this test and says "fails as expected".
- `skip`: the test needs a higher VT level.
- `hang`: the test took more than a minute.
- `error`: the log has no result.

The REASON starts with one of these:
- `not implemented: <family>`: fux-vt does not have the function. By DEC STD 070 3.5.1.3, a function that is
  not implemented is ignored.
- `departure: <DEC or ECMA section>`: fux-vt does otherwise on purpose. The reason cites the standard.
- `xterm-only: <what>`: esctest tests an xterm extension, or xterm's own answer, that no standard asks for.
- `bug: <what>`: fux-vt is wrong about something it claims to do.
- `esctest: <reason>`: esctest's own note about xterm's known bug.

DEC STD 070 and ECMA-48 decide. xterm decides only where they say nothing.

## Updating it

After a change to fux-vt, run `tools/esctest/run.py --update`. It rewrites `expected.txt` from that run:
- it gives each line this run's outcome;
- it drops the lines of tests that now pass;
- it adds each new non-passing test at the end, with REASON `?`.

A `?` is not a valid reason, so the run fails until someone gives it one and moves the line to its family.
Read the diff before committing it.
