# spec: a TLA+ model of fux's pane protocol (FORMAT 2)
`Pane.tla` models FORMAT.md sections 3.1 to 3.5: birth, a round, a committed read, close and `fux wait`, death.
It needs Java and `tla2tools.jar`; `TLA2TOOLS` names the jar (default `../tools/tla2tools.jar`).

    ./gen.sh && ./check.sh                                    # the gate: about 7 minutes on 4 cores, under 4 GiB
    ./check.sh F1-bug3 && python3 trace.py out/F1-bug3.out    # one config, and its counterexample, one line per step

`check.sh` fails unless every `F1-*` config (one FORMAT 1 rule put back) ends with a counterexample and every
`F2-*` config passes its whole state space. `./check.sh F2-all` (every actor at once, 9 minutes) is extra.
Run it when a protocol file changes. NOTES.md has the results, the action-to-code map and what is not covered.
