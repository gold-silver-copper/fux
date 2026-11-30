//! fux-vt as the terminal at a pty's far end, for tools/esctest: the bytes on stdin are fed
//! to a `Term`, and what it answers is written to stdout. Arguments: COLS ROWS (80 25).
use std::io::{Read, Write};

fn main() {
    let args: Vec<usize> = std::env::args().skip(1).filter_map(|arg| arg.parse().ok()).collect();
    let mut term = fux_vt::Term::new(args.first().copied().unwrap_or(80), args.get(1).copied().unwrap_or(25));
    let (mut input, mut output) = (std::io::stdin().lock(), std::io::stdout().lock());
    let mut buf = vec![0; 1 << 16];
    while let Ok(n @ 1..) = input.read(&mut buf) {
        term.feed(buf.get(..n).unwrap_or_default());
        let reply = term.take(0).reply;
        if !reply.is_empty() && output.write_all(&reply).and_then(|()| output.flush()).is_err() {
            break;
        }
    }
}
