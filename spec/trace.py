"""trace.py TLC-OUTPUT: the counterexample in it, one line per step: the action and what it changed."""
import re
import sys

text = open(sys.argv[1]).read()
steps = re.split(r"\nState \d+: ", text.split("The behavior up to this point is:", 1)[-1])
old = {}
for step in steps[1:]:
    head, _, body = step.partition("\n")
    body = body.split("\n\n")[0]
    now = {}
    for var in re.split(r"\n(?=/\\ )", body):
        name, _, value = var.removeprefix("/\\ ").partition(" = ")
        now[name] = " ".join(value.split())
    changed = [f"{k}={v}" for k, v in now.items() if old.get(k) != v] if old else []
    action = head.split(" line ")[0].strip("<>")
    print(f"{action:16} {'; '.join(changed)}")
    old = now
