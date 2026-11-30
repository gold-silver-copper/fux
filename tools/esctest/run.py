#!/usr/bin/env -S python3 -I
"""esctest2, xterm's conformance suite, against fux-vt; fails on any outcome that differs from expected.txt.

Usage: tools/esctest/run.py [--vtpipe PATH] [--jobs N] [--cache DIR] [--update] [REGEX]

Each test runs alone on its own pty, 80x25: esctest writes to one end, and fux-vt (the vtpipe example,
`cargo build --release -p fux-vt --example vtpipe`) is the terminal on the other. esctest is fetched,
pinned, into the cache directory. --update rewrites expected.txt from this run (new lines get REASON "?").
See README.md.
"""
import argparse, fcntl, os, pty, re, select, shutil, struct, subprocess, sys, tarfile, termios, time
import tempfile, urllib.request
from concurrent.futures import ThreadPoolExecutor

COMMIT = "2798f12149a19c3295e9b4853ab2da4b2eff1b2b"
URL = f"https://github.com/ThomasDickey/esctest2/archive/{COMMIT}.tar.gz"
OPTIONS = ["--expected-terminal=xterm", "--max-vt-level=4", "--timeout=1", "--xterm-reverse-wrap=383"]
REASONS = ("not implemented: ", "departure: ", "xterm-only: ", "bug: ", "esctest: ")
HANG = 60  # seconds a test may take before it counts as a hang
# The exceptions that are a test's result: an assertion failed, a reply never came, or esctest's known
# xterm bug did not show. Any other exception, or one in esctest's reset(), is an error.
FAILURES = ("esctypes.TestFailure: ", "esctypes.ChecksumException: ", "esctypes.BadResponse: ",
            "esctypes.InternalError: Timeout waiting to read.", "esctypes.InternalError: Should have failed")
OUTCOMES = ("fail", "knownbug", "skip")  # the ones expected.txt may give; hang and error always fail a run
HERE = os.path.dirname(os.path.abspath(__file__))
TARGET = os.environ.get("CARGO_TARGET_DIR") or os.path.join(HERE, "..", "..", "target")
CACHE = os.path.join(os.environ.get("XDG_CACHE_HOME") or os.path.expanduser("~/.cache"), "fux-esctest")
# esctest runs with -I, so its own directory is put on the path by hand.
BOOT = "import sys, runpy; d = sys.argv.pop(1); sys.path.insert(0, d); runpy.run_path(d + '/esctest.py', run_name='__main__')"
LIST = """import sys, inspect; sys.path.insert(0, sys.argv[1])
import esc, escargs, esccmd; escargs.args = escargs.parser.parse_args([])
import tests
for c in tests.tests:
    for n, _ in inspect.getmembers(c(), predicate=inspect.ismethod):
        if n.startswith('test_'): print(c.__name__ + '.' + n)
"""


def fetch(cache):
    """The esctest directory of the pinned commit, downloaded once."""
    suite = os.path.join(cache, f"esctest2-{COMMIT}", "esctest")
    if not os.path.exists(os.path.join(suite, "esctest.py")):
        os.makedirs(cache, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=cache) as tmp:
            archive = os.path.join(tmp, "esctest2.tar.gz")
            with urllib.request.urlopen(URL, timeout=120) as response, open(archive, "wb") as out:
                shutil.copyfileobj(response, out)
            with tarfile.open(archive) as tar:
                tar.extractall(tmp, filter="data")
            os.replace(os.path.join(tmp, f"esctest2-{COMMIT}"), os.path.join(cache, f"esctest2-{COMMIT}"))
    return suite


def one(suite, vtpipe, logs, name):
    """Runs one test; its outcome: pass, fail, knownbug (esctest's own xterm bug), skip, hang or error."""
    log = os.path.join(logs, name + ".log")
    size = struct.pack("HHHH", 25, 80, 0, 0)
    master, slave = os.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, size)
    argv = [sys.executable, "-I", "-B", "-c", BOOT, suite, *OPTIONS, "--logfile=" + log, "--no-print-logs"]
    argv.append("--include=^%s$" % re.escape(name))
    with open(log + ".err", "wb") as err:
        test = subprocess.Popen(argv, stdin=slave, stdout=slave, stderr=err, cwd=logs, start_new_session=True,
                                env=dict(os.environ, TERM="xterm"))
        vt = subprocess.Popen([vtpipe, "80", "25"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err,
                              bufsize=0)
    os.close(slave)
    start, outcome = time.monotonic(), None
    try:
        while time.monotonic() - start <= HANG:
            ready, _, _ = select.select([master, vt.stdout], [], [], 0.5)
            if master in ready:
                try:  # (EIO: esctest is gone; a broken pipe: fux-vt is)
                    data = os.read(master, 1 << 16)
                    if not data:
                        break
                    vt.stdin.write(data)
                except OSError:
                    break
            if vt.stdout in ready:
                data = os.read(vt.stdout.fileno(), 1 << 16)
                if not data:  # fux-vt's output ended before esctest did, whatever its exit status
                    outcome = "error"
                    break
                os.write(master, data)
        else:
            outcome = "hang"
        outcome = outcome or ended(vt, test)
    finally:
        for process in (test, vt):
            process.kill()
            process.wait()
        for pipe in (vt.stdin, vt.stdout):
            try:
                pipe.close()
            except OSError:
                pass
        os.close(master)
    text = open(log, errors="replace").read() if os.path.exists(log) else ""
    if outcome:
        return name, outcome
    if not re.search(r"^\*\*\* \d+ tests? passed, ", text, re.M):  # esctest's summary: it ran to its end
        return name, "error"
    if f"*** TEST {name} FAILED:" in text:
        failure = text.split(f"*** TEST {name} FAILED:", 1)[1]
        trace = failure.rsplit("Traceback (most recent call last):", 1)[-1].splitlines()[1:]
        raised = next((line for line in trace if line and not line[0].isspace()), "")
        return name, "fail" if raised.startswith(FAILURES) and ", in reset\n" not in failure else "error"
    for mark, outcome in (("Fails as expected", "knownbug"), ("Skipped because", "skip"), ("Passed.", "pass")):
        if mark in text:
            return name, outcome
    return name, "error"


def ended(vt, test):
    """Once esctest is done: None if fux-vt, told its input ended, and esctest both exit cleanly within 5 s;
    else hang or error (a panic, say)."""
    vt.stdin.close()
    for process in (vt, test):
        try:
            if process.wait(timeout=5) != 0:
                return "error"
        except subprocess.TimeoutExpired:
            return "hang"
    return None


def read_expected(path):
    """NAME -> (OUTCOME, REASON), and the bad lines."""
    expected, bad = {}, []
    for number, line in enumerate(open(path), 1):
        line = line.rstrip("\n")
        if not line.strip() or line.startswith("#"):
            continue
        fields = line.split("\t")
        if len(fields) != 3 or fields[1] not in OUTCOMES or not fields[2].startswith(REASONS) \
                or fields[0] in expected:
            bad.append(f"expected.txt:{number}: not NAME<TAB>OUTCOME<TAB>REASON with a known kind, once: {line}")
        if len(fields) == 3:
            expected[fields[0]] = (fields[1], fields[2])
    return expected, bad


def update(path, actual):
    """Rewrites expected.txt: its lines kept in order with this run's outcomes, passing ones dropped,
    new ones at the end with REASON "?" for a person to give."""
    kept, seen = [], set()
    for line in open(path):
        fields = line.rstrip("\n").split("\t")
        if line.startswith("#") or not line.strip() or len(fields) != 3:
            kept.append(line.rstrip("\n"))
        elif fields[0] not in actual:
            seen.add(fields[0])
            kept.append(line.rstrip("\n"))
        elif actual[fields[0]] != "pass":
            seen.add(fields[0])
            kept.append("\t".join([fields[0], actual[fields[0]], fields[2]]))
    new = [f"{name}\t{outcome}\t?" for name, outcome in sorted(actual.items()) if outcome != "pass" and name not in seen]
    with open(path, "w") as out:
        out.write("\n".join(kept + (["# New: give each a reason"] + new if new else [])) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--vtpipe", default=os.path.join(TARGET, "release", "examples", "vtpipe"))
    parser.add_argument("--jobs", type=int, default=min(8, os.cpu_count() or 1))
    parser.add_argument("--cache", default=CACHE)
    parser.add_argument("--update", action="store_true")
    parser.add_argument("only", nargs="?", default="", metavar="REGEX", help="only the tests whose names match")
    args = parser.parse_args()
    suite = fetch(os.path.abspath(args.cache))
    names = subprocess.run([sys.executable, "-I", "-B", "-c", LIST, suite], capture_output=True, text=True, check=True)
    names = [name for name in names.stdout.split() if re.search(args.only, name)]
    if not names:
        print(f"no test matches {args.only!r}")
        return 1
    logs = os.path.join(os.path.abspath(args.cache), "logs")
    shutil.rmtree(logs, ignore_errors=True)
    os.makedirs(logs)
    vtpipe = os.path.abspath(args.vtpipe)
    with ThreadPoolExecutor(args.jobs) as pool:
        actual = dict(pool.map(lambda name: one(suite, vtpipe, logs, name), names))
    counts = {}
    for outcome in actual.values():
        counts[outcome] = counts.get(outcome, 0) + 1
    print(f"{len(actual)} tests:", ", ".join(f"{n} {o}" for o, n in sorted(counts.items())))
    broken = sorted(name for name, outcome in actual.items() if outcome in ("hang", "error"))
    for name in broken:
        print(f"{name}: {actual[name]}, never accepted (log: {os.path.join(logs, name)}.log)")
    path = os.path.join(HERE, "expected.txt")
    if broken:
        print(f"{len(broken)} tests hung or broke" + ("; expected.txt left as it was" if args.update else ""))
        return 1
    if args.update:
        update(path, actual)
    expected, problems = read_expected(path)
    for name in sorted(set(expected) - set(actual) if not args.only else ()):
        problems.append(f"{name}: in expected.txt but not a test")
    for name, outcome in sorted(actual.items()):
        want = expected.get(name, ("pass", ""))[0]
        if outcome != want:
            problems.append(f"{name}: expected {want}, got {outcome} (log: {os.path.join(logs, name)}.log)")
    print("".join(problem + "\n" for problem in problems), end="")
    print(f"{len(problems)} problems with expected.txt" if problems else "all as expected.txt says")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
