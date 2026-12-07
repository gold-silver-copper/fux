#!/usr/bin/env python3
"""The C-b picker's test bench. Runs in the container that `run` starts: a fux session of made-up
tabs, a real `fux view` in a pane of its own, keys sent to it, and every screen the viewer publishes
read back and held to contracts:

  frames    every screen is a tab's or a whole picker frame: never blank, torn (a frame without its
            head), or of another size than the terminal's (a frame drawn before the resize);
  errors    no shell or awk error ever shows;
  landing   enter goes to the tab chosen, digits go by place, the keys act on the chosen row;
  leftovers once the picker is left, none of its folders, files or processes remain.

Then a fuzzer sends random keys (seeded: `--seed` repeats a run) and holds every screen to the same.
It prints one line a check, and exits 1 if any failed. No screen is compared to a stored one.
"""
import argparse, glob, os, random, re, shutil, subprocess, sys, threading, time, unicodedata

S = os.path.join(os.environ["XDG_RUNTIME_DIR"], "fux")
VIEWS = "/tmp/views"  # the viewer's own pane, outside the session it shows
K = dict(up="\x1b[A", down="\x1b[B", right="\x1b[C", left="\x1b[D", home="\x1b[H", end="\x1b[F",
         pgup="\x1b[5~", pgdn="\x1b[6~", btab="\x1b[Z", enter="\r", esc="\x1b", tab="\t", bs="\x7f",
         cb="\x02", cu="\x15", cd="\x04", cn="\x0e", cp="\x10")
ERRORS = re.compile(r"(syntax error|not found|bad number|Illegal number|unexpected|fatal:|division by zero|"
                    r"parameter not set|integer expression expected|unary operator|bad substitution|"
                    r"No such file|Permission denied|awk:|^\S*sh: |line \d+:)")
SEP = re.compile(r"^[─┬]+$")
failures = []


def check(ok, what, detail=""):
    print(("ok   " if ok else "FAIL ") + what + (f": {detail}" if detail and not ok else ""), flush=True)
    if not ok:
        failures.append(what)
    return ok


def fux_start(pane, argv, cols=None, lines=None):
    env = dict(os.environ)
    if cols:
        env.update(COLUMNS=str(cols), LINES=str(lines))
    out = subprocess.run(["fux", "start", pane, "--", *argv], env=env, cwd=os.environ["HOME"],
                         capture_output=True, text=True)
    if out.returncode:
        raise RuntimeError(f"fux start {pane}: {out.stderr.strip()}")
    return out.stdout.strip()


def tab(ws, name, title=None, busy=False, ends=False):
    """A tab that says which it is (MARK ws/name) on every line it writes."""
    t = f"printf '\\033]0;{title}\\007'; " if title else ""
    if busy:
        body = f"i=0; while :; do i=$((i+1)); echo \"MARK {ws}/{name} tick $i\"; sleep 0.05; done"
    elif ends:
        body = f"echo 'MARK {ws}/{name}'; exit 3"
    else:
        body = f"echo 'MARK {ws}/{name}'; exec sleep 100000"
    return fux_start(f"{ws}/{name}", ["sh", "-c", t + body])


def until(cond, timeout=3.0, step=0.02):
    end = time.time() + timeout
    while time.time() < end:
        v = cond()
        if v:
            return v
        time.sleep(step)
    return cond()


def lines_of(path):
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            return [l.rstrip("\n").rstrip() for l in f]
    except OSError:
        return []


def pickers():
    """The picker's drawing processes that run."""
    n = 0
    for c in glob.glob("/proc/[0-9]*/cmdline"):
        try:
            a = open(c, "rb").read().split(b"\0")
        except OSError:
            continue
        if any(x.endswith(b"/.picker") for x in a) and b"--draw" in a:
            n += 1
    return n


def leftovers():
    return (glob.glob(f"{S}/.ui.*") + glob.glob(f"{S}/.pick.*") + glob.glob(f"{S}/.view.*/.pick.*")
            + glob.glob(f"{VIEWS}/.view.*/.pick.*"))


class Viewer:
    def __init__(self, ws, w, h):
        self.w, self.h = w, h
        self.dir = fux_start(f"{VIEWS}/v/{ws}-{w}x{h}-{random.randrange(1 << 30)}", ["fux", "view", ws], w, h)
        self.samples = []  # (time, lines), every screen the viewer published
        self.sent = []  # (time, key), every key sent
        self.stop = False
        self.t = threading.Thread(target=self.sample, daemon=True)
        self.t.start()
        until(lambda: self.shown() is not None, 5)

    def sample(self):
        g = None
        while not self.stop:
            try:
                n = open(f"{self.dir}/generation").read()
            except OSError:
                n = None
            if n != g:
                g = n
                self.samples.append((time.time(), lines_of(f"{self.dir}/shown/screen")))
            time.sleep(0.001)

    def keys(self, *ks, gap=0.05):
        for k in ks:
            with open(f"{self.dir}/in", "wb", buffering=0) as f:
                f.write(K.get(k, k).encode())
            self.sent.append((time.time(), k))
            # (A lone esc waits, so that what follows is not taken for its sequence.)
            time.sleep(0.25 if k == "esc" else gap)

    def screen(self):
        return lines_of(f"{self.dir}/shown/screen")

    def shown(self):
        """The tab shown (ws/name of its MARK), or None (a picker, or nothing yet)."""
        sc = self.screen()
        if is_picker(sc):
            return None
        for l in reversed(sc):
            m = re.search(r"MARK (\S+)", l)
            if m:
                return m.group(1)
        return None

    def open(self, mode=""):
        t0 = time.time()
        self.keys("cb")
        if mode:
            self.keys(mode)
        ok = until(lambda: is_picker(self.screen()) and len(self.screen()) > 2, 5)
        return time.time() - t0 if ok else None

    def picker_gone(self, timeout=4):
        return until(lambda: not glob.glob(f"{S}/.ui.*") and not is_picker(self.screen()), timeout)

    def close(self):
        self.stop = True
        self.t.join()
        subprocess.run(["sh", "-c", f'echo kill 1<>"{self.dir}/ctl"; sleep 0.3; rm -rf "{self.dir}" 2>/dev/null'])


def is_picker(sc):
    return len(sc) > 1 and bool(SEP.match(sc[1]))


def own_text(sc):
    """What of a picker frame the picker writes itself: its head, its list (not the screen it shows
    beside it), its foot. A tab's own lines are its program's, not checked."""
    foot = next((i for i in range(len(sc) - 1, 1, -1) if re.match(r"^[─┴]+$", sc[i])), len(sc))
    return [sc[0]] + [l.split("│")[0] for l in sc[2:foot] if not l.startswith(("┌", "│", "└"))] + sc[foot + 1:]


def frame_faults(sc, w, h):
    """What is wrong with one screen: torn, the wrong size, an error shown; else blank, or neither a
    tab's nor the picker's."""
    if is_picker(sc) and any(ERRORS.search(l) for l in own_text(sc)):
        return "an error shows: " + next(l for l in own_text(sc) if ERRORS.search(l)).strip()[:100]
    if is_picker(sc):
        if not sc[0].strip():
            return "torn: a picker frame without its head"
        if len(sc[1]) != w:
            return f"drawn at another size: its rule is {len(sc[1])} wide, the terminal {w}"
        if len(sc) < h or not sc[h - 1].strip():
            return "torn: a picker frame without its foot"
        return None
    if not any(l.strip() for l in sc):
        return "blank"
    if not any("MARK " in l for l in sc):
        return "neither a tab's screen nor a picker frame"
    return None


def frames(v, since, what, allow_other=False):
    """Every screen published since `since` is whole."""
    bad = []
    prev = "start"
    shown_kinds = set()
    known = 0
    ss = [s for s in v.samples if s[0] >= since]
    for i, (t, sc) in enumerate(ss):
        f = frame_faults(sc, v.w, v.h)
        # (Known, and fux view's: going back from the picker to a tab that is writing just then, the
        # viewer may draw the tab blank once, its first read thrown away. Told, not failed.)
        if f == "blank" and prev == "a picker frame":
            nxt = next((s for s in ss[i + 1:] if frame_faults(s[1], v.w, v.h) is None), None)
            if nxt and not is_picker(nxt[1]):
                known += 1
                continue
        if f and not (allow_other and f.startswith(("blank", "neither"))):
            # (Where it came: after a tab's screen, as the picker opens; after a frame, as it closes.)
            bad.append(f"{f} (after {prev})")
            k = re.sub(r"\d+", "N", bad[-1])[:70]
            last = [(kt, key) for kt, key in v.sent if kt <= t][-1:]
            when = f"{(t - last[0][0]) * 1000:.0f} ms after the key {last[0][1]!r}" if last else "before any key"
            print(f"     {k}, {when}", flush=True)
            if k not in shown_kinds:
                shown_kinds.add(k)
                print("\n".join("     |" + l for l in sc), flush=True)
        if not f:
            prev = "a picker frame" if is_picker(sc) else "a tab"
    n = len(ss)
    if known:
        print(f"warn {what}: {known} blank screen(s) going back to a tab, fux view's (see README)", flush=True)
    kinds = {}
    for b in bad:
        k = re.sub(r"\d+", "N", b)[:70]
        kinds[k] = kinds.get(k, 0) + 1
    return check(not bad, f"{what}: all {n} screens whole",
                 f"{len(bad)} bad: " + "; ".join(f"{c}× {k}" for k, c in sorted(kinds.items(), key=lambda x: -x[1])))


def holders(d):
    hs = []
    for f in glob.glob(f"{d}/*/holder"):
        try:
            hs.append(int(open(f).read().split()[0]))
        except (OSError, ValueError, IndexError):
            pass
    return hs


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except OSError:
        return False


def errors_logged(what):
    """The picker writes what goes wrong to its log: there must be nothing."""
    log = os.path.expanduser("~/.cache/fux-keys/picker.log")
    text = open(log, errors="replace").read().strip() if os.path.exists(log) else ""
    return check(not text, f"{what}: no error in picker.log", text[:300])


def clean():
    """No workspace left: their panes hung up, and their holders gone, before their folders are."""
    for d in glob.glob(f"{S}/*/"):
        hs = holders(d)
        subprocess.run(["sh", "-c", f'for p in "{d}"*/; do [ -p "$p/ctl" ] && echo kill 1<>"$p/ctl"; done'])
        until(lambda: not any(alive(h) for h in hs), 3)
        for h in hs:
            if alive(h):
                os.kill(h, 9)
        shutil.rmtree(d, ignore_errors=True)
    shutil.rmtree(os.path.expanduser("~/.cache/fux-keys"), ignore_errors=True)


# The contracts, each on a session of its own.

def t_open_close(cycles):
    clean()
    tab("main", "quiet")
    tab("main", "busy", busy=True)
    tab("main", "other", title="rig · idle")
    v = Viewer("main", 140, 40)
    v.keys("cb", "2")
    until(lambda: v.shown() == "main/busy")
    t0 = time.time()
    lat = []
    for _ in range(cycles):
        d = v.open()
        if d is None:
            check(False, "C-b opens the picker", "no picker within 5 s")
            break
        lat.append(d)
        time.sleep(0.5)  # a few live frames of the busy tab's screen
        v.keys("esc")
        v.picker_gone()
    frames(v, t0, f"C-b, esc ×{cycles} over a busy tab")
    lat.sort()
    if lat:
        p50, p95 = lat[len(lat) // 2], lat[int(len(lat) * 0.95) - 1 if len(lat) > 1 else 0]
        check(p95 < 0.6, f"C-b opens fast (p50 {p50*1000:.0f} ms, p95 {p95*1000:.0f} ms)", "p95 over 600 ms")
    check(not leftovers() and not pickers(), "nothing left once left", str(leftovers()))
    v.close()


def t_live():
    clean()
    tab("main", "busy", busy=True)
    tab("main", "b2", busy=True)
    v = Viewer("main", 120, 36)
    v.open()
    t0 = time.time()
    v.keys("down")
    time.sleep(4)
    frames(v, t0, "4 s of live preview")
    v.keys("esc")
    v.picker_gone()
    v.close()


def landed(v, n, what):
    """After enter: the tab named is shown, and it is the first tab's screen the viewer showed after
    the picker (not the tab shown before, for a moment, between the two)."""
    t = v.sent[-1][0]
    until(lambda: v.shown() == f"main/{n}", 3)
    first = next((tab_of(sc) for st, sc in v.samples if st >= t and tab_of(sc)), None)
    check(v.shown() == f"main/{n}" and first == f"main/{n}", what, f"went to {v.shown()}, showing {first} first")


def tab_of(sc):
    """The tab a screen is of (ws/name of its MARK), or None (a picker frame, or no tab's)."""
    if is_picker(sc):
        return None
    for l in reversed(sc):
        m = re.search(r"MARK (\S+)", l)
        if m:
            return m.group(1)
    return None


def t_landing():
    clean()
    names = ["3", "4", "zeta", "1", "2", "next", "last", "a.b-c_d", "01"]
    for n in names:
        tab("main", n)
        time.sleep(0.02)  # (their order is their birth's)
    v = Viewer("main", 120, 30)
    t0 = time.time()
    for n in names + names[::-1]:
        v.open()
        v.keys("/", *n, gap=0.03)
        until(lambda: any(f"filter: {n}" in l for l in v.screen()), 2)
        v.keys("enter")
        landed(v, n, f"/{n} enter goes to {n}")
    for i, n in enumerate(names, 1):
        v.open()
        # Row 1 is workspace `main`, rows 2..N+1 are tabs 1..N.
        v.keys("home", *(["down"] * i), "enter")
        landed(v, n, f"home, ↓×{i}, enter goes to tab {i} ({n})")
    for i, n in enumerate(names[:8], 1):
        v.keys("cb", str(i))
        got = until(lambda: v.shown() == f"main/{n}" and v.shown(), 2)
        check(got == f"main/{n}", f"C-b {i} goes to the tab in place {i} ({n})", f"went to {v.shown()}")
    # (Names are text: the tab shown, 1, is the one chosen, not 01, which an awk takes for the same number.)
    v.keys("cb", "4")
    until(lambda: v.shown() == "main/1")
    v.open()
    v.keys("enter")
    landed(v, "1", "with tabs 1 and 01, 1 shown: enter stays on 1")
    v.picker_gone()  # (a viewer closed while its picker ends leaves the picker's folder)
    frames(v, t0, "going to tabs")
    v.close()


def t_commands():
    clean()
    for n in ["one", "two", "three"]:
        tab("main", n)
        time.sleep(0.02)
    v = Viewer("main", 120, 30)
    v.keys("cb", "1")
    until(lambda: v.shown() == "main/one")
    # n counts from the row chosen; l then goes back to the tab shown before, not the row chosen.
    v.open()
    v.keys("down", "n")
    check(until(lambda: v.shown() == "main/three", 3), "↓ n goes to the tab after the row chosen", str(v.shown()))
    v.keys("cb", "l")
    check(until(lambda: v.shown() == "main/one", 3), "and C-b l goes back to the tab shown before", str(v.shown()))
    # x y on the row chosen, not the tab shown.
    v.open()
    v.keys("down", "down", "x", "y")
    until(lambda: not os.path.exists(f"{S}/main/three"), 3)
    check(not os.path.exists(f"{S}/main/three") and os.path.exists(f"{S}/main/one"),
          "↓↓ x y closes the row chosen, not the tab shown", str(os.listdir(f"{S}/main")))
    v.picker_gone()
    check(until(lambda: v.shown()) == "main/one", "and the tab shown stays shown", str(v.shown()))
    # , renames; the viewer stays on it.
    v.open()
    v.keys(",", "cu", *"uno", "enter")
    until(lambda: os.path.exists(f"{S}/main/uno"), 3)
    v.keys("esc")
    v.picker_gone()
    check(os.path.exists(f"{S}/main/uno") and not os.path.exists(f"{S}/main/one"), ", renames the tab shown")
    check(until(lambda: v.shown()) == "main/one", "and the viewer stays on it", str(v.shown()))
    # A bad name keeps the question open.
    v.open()
    v.keys(",", "cu", *"bad name", "enter")
    check(until(lambda: any("not a name" in l for l in v.screen()), 2), "a bad name is refused, the question stays")
    v.keys("esc", "esc")
    v.picker_gone()
    # A notice: space goes to it.
    with open(f"{S}/main/two/ctl", "w") as f:
        f.write("notify done\n")
    time.sleep(0.3)
    v.open()
    v.keys(" ")
    check(until(lambda: v.shown() == "main/two", 3), "space goes to the tab with a notice", str(v.shown()))
    # A name no tab has: a new tab.
    v.open()
    v.keys("/", *"brandnew", "enter")
    check(until(lambda: os.path.exists(f"{S}/main/brandnew"), 3), "/brandnew enter starts a tab of that name")
    v.picker_gone()
    check(not leftovers() and not pickers(), "nothing left once left", str(leftovers()))
    v.close()


def choose(v, name):
    """Moves to the row of NAME in the tree shown."""
    def sel():
        return next((l.split("│")[0] for l in v.screen() if l.startswith("▌")), "")
    v.keys("home")
    until(lambda: sel() != "", 2)
    for _ in range(16):
        cur = sel()
        if name in cur:
            return True
        v.keys("down")
        until(lambda: sel() != cur, 1)
    return False


def t_workspaces():
    clean()
    tab("main", "m1")
    tab("main", "m2")
    tab("alpha", "a1")
    tab("alpha", "a2")
    tab("alpha", "a3", busy=True)
    for i in range(3):
        tab(f"dead{i}", "x", ends=True)
    time.sleep(0.5)
    # (An ended workspace with a notice not seen is shown, and is ended all the same: C-d removes it.)
    with open(f"{S}/dead2/x/notice", "w") as f:
        f.write("7 done\n")
    # (A pane lost with no state, whose holder's pid is another process's now: its lock is free, it has ended.)
    os.makedirs(f"{S}/lost0/x")
    for f, t in [("run", "lost0\n"), ("holder", "1\n")]:
        with open(f"{S}/lost0/x/{f}", "w") as fh:
            fh.write(t)
    v = Viewer("main", 120, 30)
    t0 = time.time()
    # Unified tree: current workspace opens expanded, other live workspaces open folded, ended ones stay hidden.
    v.open()
    check(until(lambda: any("▼" in l and "main" in l for l in v.screen()) and any("m1" in l for l in v.screen())
                and any("▶" in l and "alpha" in l for l in v.screen()) and not any(" a1 " in l for l in v.screen()), 3),
          "C-b opens current workspace expanded and other live workspaces folded")
    check(not any("dead0" in l for l in v.screen()), "the ended ones are left out until you filter")
    # Unfolding and folding with → / ←.
    choose(v, "alpha")
    v.keys("right")
    check(until(lambda: any("▼" in l and "alpha" in l for l in v.screen()) and any("a1" in l for l in v.screen()), 2),
          "→ unfolds a folded workspace")
    v.keys("left")
    check(until(lambda: any("▶" in l and "alpha" in l for l in v.screen()) and not any(" a1 " in l for l in v.screen()), 2),
          "← folds it again")
    v.keys("/", "a", "2", "enter")
    check(until(lambda: v.shown() == "alpha/a2", 3), "filter across folded workspaces and enter goes there", str(v.shown()))
    # A key on a tab of another workspace acts there (unfold it first), and the viewer shows it.
    v.open()
    until(lambda: any("▶" in l and "main" in l for l in v.screen()), 3)
    choose(v, "main")
    v.keys("right")
    until(lambda: any("m1" in l for l in v.screen()), 2)
    choose(v, "m1")
    v.keys("n")
    check(until(lambda: v.shown() == "main/m2", 3), "n on a tab of another workspace goes to the next one there", str(v.shown()))
    # W creates a new workspace: bad name is refused, named one works, blank enter auto-picks a number.
    v.open()
    v.keys("W", *"bad name", "enter")
    check(until(lambda: any("not a name" in l for l in v.screen()), 2), "W refuses a bad workspace name and keeps prompt")
    v.keys("cu", *"fresh", "enter")
    check(until(lambda: os.path.isdir(f"{S}/fresh"), 3), "W fresh enter creates workspace fresh")
    v.picker_gone()
    v.open()
    v.keys("W", "enter")
    check(until(lambda: os.path.isdir(f"{S}/1"), 3), "W enter on blank auto-picks workspace 1")
    v.picker_gone()
    # Switch back to main before cleaning ended workspaces.
    v.open()
    v.keys("/", *"m2", "enter")
    until(lambda: v.shown() == "main/m2", 3)
    # Remove fresh and 1 so C-d counts only the 4 ended workspaces, or close them cleanly.
    v.open()
    until(lambda: any("alpha" in l for l in v.screen()), 3)
    v.keys("cd")
    check(until(lambda: any("the 4 ended" in l for l in v.screen()), 3), "C-d asks to remove the 4 ended (by their locks)",
          str(v.screen()[-3:]))
    v.keys("y")
    gone = until(lambda: not any(os.path.exists(f"{S}/{d}") for d in ["dead0", "dead1", "dead2", "lost0"]), 3)
    left = sorted(os.listdir(S))
    check(gone and os.path.exists(f"{S}/alpha") and os.path.exists(f"{S}/main"), "y removes them, and only them",
          f"left: {left}; their holders: " + str({f"dead{i}": [(h, alive(h)) for h in holders(f'{S}/dead{i}')] for i in range(3)}))
    until(lambda: any("removed 4 ended" in l for l in v.screen()), 3)
    # x y on a workspace that runs (a busy tab): its panes closed, their holders gone, its folder too.
    hs = holders(f"{S}/alpha")
    choose(v, "alpha")
    v.keys("x", "y")
    check(until(lambda: not os.path.exists(f"{S}/alpha") and not any(alive(h) for h in hs)
                and any("closed workspace alpha" in l for l in v.screen()), 4),
          "x y closes a workspace that runs: its holders and its folder go",
          f"left: {sorted(os.listdir(S))}; holders alive: {[h for h in hs if alive(h)]}")
    v.keys("esc")
    v.picker_gone()
    frames(v, t0, "the workspaces", allow_other=True)
    v.close()


def t_sizes():
    clean()
    tab("main", "a", title="日本語のタイトル · ünïcödé ✓ " + "long " * 30)
    tab("main", "b", busy=True)
    for w, h in [(30, 10), (60, 15), (250, 70)]:
        v = Viewer("main", w, h)
        t0 = time.time()
        check(v.open() is not None, f"{w}×{h}: the picker opens")
        v.keys("down", "left", "right")
        time.sleep(1)
        v.keys("esc")
        v.picker_gone()
        frames(v, t0, f"{w}×{h}")
        v.close()
    # Smaller than the frame: the viewer shows the fallback; drawn alone (a terminal would wrap what is
    # too wide), it is no more lines than the screen's, none wider.
    v = Viewer("main", 20, 6)
    v.keys("cb")
    check(until(lambda: any("bigger window" in l for l in v.screen()), 3), "20×6: the fallback is shown", str(v.screen()))
    v.keys("esc")
    rows = "/tmp/rows"
    with open(rows, "w") as f:
        f.write("\t".join(["main", "w", "0", "2", "0", "1", "main", "1 of 1 running", "a", "runs", "main", "", "a"]) + "\n")
        f.write("\t".join(["main/a", "t", "1", "2", "0", "1", "a", "日本語のタイトル ünïcödé " * 3, "~", "runs", "main", "-", "-"]) + "\n")
    env = dict(os.environ, ROWS=rows, IN=S, COLS="20", LINES="6", STATE="/tmp/state", LC_ALL="C", OPEN=" main ",
               PROMPT="y closes workspace alpha (3 of 4 running); any other key does not", WSNAME="main")
    r = subprocess.run(["awk", "-f", os.path.expanduser("~/.config/fux/keys/.picker.awk")], env=env, capture_output=True)
    out = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", r.stdout.decode("utf-8", "replace")).split("\r\n")
    cols = [sum(2 if unicodedata.east_asian_width(c) in "WF" else 1 for c in l) for l in out]
    check(r.returncode == 0 and any("bigger window" in l for l in out) and len(out) <= 6 and max(cols) <= 20,
          "20×6: the fallback alone is drawn, 6 lines or fewer, none over 20 columns",
          f"exit {r.returncode}, {len(out)} lines, widths {cols}, {out}, stderr {r.stderr.decode('utf-8', 'replace')!r}")
    v.picker_gone()
    v.close()
    # The terminal resized while the picker is open: the next frames are of the new size.
    v = Viewer("main", 120, 30)
    v.open()
    with open(f"{v.dir}/ctl", "w") as f:
        f.write("resize 90 25\n")
    v.w, v.h = 90, 25
    t0 = time.time()
    check(until(lambda: is_picker(v.screen()) and len(v.screen()[1]) == 90, 3), "resized while open: redrawn at the new size")
    time.sleep(0.5)
    frames(v, t0 + 0.4, "after the resize")
    v.keys("esc")
    v.picker_gone()
    v.close()


def t_many():
    clean()
    for i in range(60):
        tab("main", f"t{i:02d}", title=f"rig · {'idle' if i % 3 else 'working'}")
    for i in range(40):
        tab(f"old{i:02d}", "x", ends=True)
    v = Viewer("main", 140, 40)
    d = v.open()
    check(d is not None and d < 1.5, f"60 tabs, 40 ended workspaces: opens in {d and d*1000:.0f} ms", "over 1.5 s")
    v.keys("end", "enter")
    check(until(lambda: v.shown() == "main/t59", 3), "end, enter goes to the last tab", str(v.shown()))
    v.open()
    time.sleep(1)
    v.keys("esc")
    v.picker_gone()
    v.close()


def t_fuzz(steps, seed):
    rnd = random.Random(seed)
    clean()
    for n in ["f1", "f2", "f3", "4"]:
        tab("main", n)
    tab("main", "fb", busy=True)
    tab("other", "o1")
    v = Viewer("main", 120, 32)
    pool = (["up", "down", "pgup", "pgdn", "home", "end", "left", "right", "enter", "esc",
             "bs", "cu", "cn", "cp", "/", ",", " ", "x", "y", "k", "n", "p", "l", "W", "o", "["]
            + list("abz19.-") + ["cd"])
    t0 = time.time()
    for i in range(steps):
        if not v.open():
            check(False, f"fuzz step {i}: C-b opens the picker", f"screen: {v.screen()[:2]}")
            break
        ks = [rnd.choice(pool) for _ in range(rnd.randint(1, 6))]
        v.keys(*ks, gap=0.04)
        time.sleep(0.3)
        # Leave whatever is open (a question, a filter, the picker), then hold to the contracts.
        v.keys("esc", "esc", "esc")
        if not v.picker_gone(5):
            check(False, f"fuzz step {i} ({ks}): esc leaves the picker", "it stays")
            break
        if leftovers() or pickers():
            check(False, f"fuzz step {i} ({ks}): nothing left once left", str(leftovers()))
            break
        # (Tabs the keys closed come back: there are always some to act on.)
        names = [os.path.basename(p.rstrip("/")) for p in glob.glob(f"{S}/main/*/")]
        for n in ["f1", "f2", "f3", "4"]:
            if n not in names:
                tab("main", n)
    frames(v, t0, f"fuzz, {steps} rounds, seed {seed}", allow_other=True)
    v.close()


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--fuzz", type=int, default=0, help="rounds of random keys (0: none)")
    a.add_argument("--seed", type=int, default=int(time.time()))
    a.add_argument("--only", default="", help="the contracts to run, by name: open,live,landing,commands,workspaces,sizes,many")
    a.add_argument("--cycles", type=int, default=20)
    o = a.parse_args()
    os.makedirs(VIEWS, exist_ok=True)
    print(f"# sh={os.path.realpath('/usr/bin/sh')} awk={os.path.realpath('/usr/bin/awk')} seed={o.seed}", flush=True)
    runs = dict(open=lambda: t_open_close(o.cycles), live=t_live, landing=t_landing, commands=t_commands,
                workspaces=t_workspaces, sizes=t_sizes, many=t_many)
    for name, f in runs.items():
        if not o.only or name in o.only.split(","):
            print(f"## {name}", flush=True)
            try:
                f()
            except Exception as e:  # a contract that could not run is a failure, not the end
                check(False, f"{name} ran", repr(e))
            errors_logged(name)
    if o.fuzz:
        print("## fuzz", flush=True)
        t_fuzz(o.fuzz, o.seed)
        errors_logged("fuzz")
    print(f"# {len(failures)} failed" + (": " + "; ".join(failures[:20]) if failures else ""), flush=True)
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
