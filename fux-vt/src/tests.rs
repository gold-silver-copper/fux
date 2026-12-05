//! Properties of the emulator. None of them
//! fixes what a screen looks like beyond what its program asked for.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use crate::replay::told;
use crate::{
    BOLD, Blink, Cell, CellPx, CellRef, Colours, Cursor, DIM, Frame, HIDDEN, HISTORY_PENDING_MAX, ITALIC, Mark,
    MarkKind, Out, REVERSE, ROWS_FULL, ROWS_MAX, Row, STRIKE, Style, Term, Underline, Which, Width, files, with_next,
};

impl Term {
    /// For tests: of the screen shown, its text plain and with its looks, the rows that go on,
    /// and the lines before it.
    pub fn plain(&self) -> String {
        files::render(self, self.screen.is_alt()).map(|files| files.screen).unwrap_or_default()
    }
    pub fn styled(&self) -> String {
        files::render(self, self.screen.is_alt()).map(|files| files.styled).unwrap_or_default()
    }
    pub fn wraps(&self) -> String {
        files::render(self, self.screen.is_alt())
            .and_then(|files| files.lines.lines().nth(1).map(String::from))
            .unwrap_or_default()
    }
    pub fn top(&self) -> usize {
        files::render(self, self.screen.is_alt())
            .and_then(|files| files.lines.lines().next()?.parse().ok())
            .unwrap_or(0)
    }
    fn words(&mut self) -> String {
        files::modes(self)
    }
    fn marks_text(&self) -> String {
        files::marks(self)
    }

    /// What waits to be taken, for the tests to look at.
    pub fn peek(&self) -> &Out {
        &self.out
    }

    /// For tests: the main screen's text as lines (rows that go on joined), all of it and the part
    /// before the cursor; and whether every wide character on both screens has both its cells.
    pub fn lines(&self) -> (String, String, bool) {
        let (main, row) = (
            &self.screen.main.grid,
            if self.screen.is_alt() { self.screen.main.saved.row } else { self.screen.cursor.row },
        );
        let (mut all, mut before, mut open) = (Out::default(), String::new(), self.tail);
        for (y, (cells, goes_on)) in with_next(main).enumerate() {
            if y == row {
                before.clone_from(&all.history);
                if open.open.is_some() && !cells.continues() {
                    before.push('\n');
                }
                before.extend(cells.cells().iter().take(self.screen.cursor.place().1).map(|cell| cells.str(cell)));
            }
            Term::row_history(cells, cells.text(goes_on), goes_on, HISTORY_PENDING_MAX, &mut open, &mut all);
        }
        let whole = [&self.screen.main.grid, &self.screen.alt.grid].iter().all(|grid| {
            grid.len() == self.screen.rows()
                && grid.iter().map(|row| row.cells()).all(|cells| {
                    cells.len() == self.screen.cols()
                        && (0..=cells.len()).all(|x| {
                            let half = cells.get(x).is_some_and(Cell::is_tail);
                            let lead = x.checked_sub(1).and_then(|x| cells.get(x));
                            half == lead.is_some_and(Cell::is_wide)
                        })
                })
        });
        (all.history, before, whole)
    }
}

fn term(cols: usize, rows: usize, bytes: &str) -> Term {
    let mut term = Term::new(cols, rows);
    term.feed(bytes.as_bytes());
    term
}

#[test]
fn every_line_printed_is_on_the_screen_or_in_history_in_order() {
    let lines: Vec<String> = (0..100).map(|n| format!("line {n}")).collect();
    let term = term(20, 7, &lines.join("\r\n"));
    let all = term.peek().history.clone() + &term.plain();
    assert_eq!(all.lines().filter(|l| !l.is_empty()).collect::<Vec<_>>(), lines);
}

#[test]
fn history_waiting_to_be_written_is_bounded_and_a_row_refused_ends_its_line() {
    let mut term = Term::new(1, 1);
    term.set_history_max(16);
    term.feed(b"x\x1b[31b\r\n");
    let first = term.take(0);
    assert_eq!(first.history, "x".repeat(16) + "\n");
    assert_eq!(first.refused.len(), 1);
    term.feed(b"Y\r\n");
    assert_eq!(term.peek().history, "Y\n");
}

#[test]
fn the_styled_screen_read_back_is_the_same_screen() {
    let mut first = term(30, 6, "plain \x1b[1;31mbold red\x1b[0m \x1b[48;5;200m256\x1b[38;2;1;2;3mrgb\x1b[m\r\n");
    first.feed(
        "wide 日本語 e\u{301} \x1b[4:3mcurly\x1b[m \x1b[7mrev\x1b[27m\x1b[44m\x1b[K\r\n\x1b(0lqk\x1b(B".as_bytes(),
    );
    let second = Term { screen: files::read_screen(&first.styled(), 30), ..Term::new(30, 6) };
    assert_eq!(first.styled(), second.styled());
    assert_eq!(first.plain(), second.plain());
    assert!(first.plain().contains("wide 日本語 e\u{301} curly rev") && first.plain().contains("┌─┐"));
    // (A control character of more than one byte is one `?` like any other, and the row goes on after it.)
    let odd = Term { screen: files::read_screen("A\u{9b}B\n", 8), ..Term::new(8, 1) };
    assert_eq!(odd.plain(), "A?B\n");
}

#[test]
fn what_a_program_writes_never_puts_a_control_code_of_its_own_in_a_file() {
    // Bytes from a fixed generator, rich in escapes, string starts and broken UTF-8.
    let mut seed = 7u32;
    let mut bytes = Vec::new();
    for _ in 0..200_000 {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        let pick = (seed >> 16) as u8;
        bytes.push(
            *b"\x1b\x1b[]P\\;:?0123456789mHJKhlqrABCD\x07\x08\r\n\x9b\x90\xe2\x82\xf0\xff"
                .get(usize::from(pick) % 60)
                .unwrap_or(&pick),
        );
    }
    let mut term = Term::new(40, 10);
    term.feed(&bytes);
    let mut rest = term.styled();
    // Take out the colour codes the emulator wrote itself: nothing else may be a control.
    while let Some(start) = rest.find("\x1b[") {
        let end = rest.get(start..).and_then(|code| code.find('m')).expect("a colour code ends in m");
        assert!(
            rest.get(start + 2..start + end)
                .is_some_and(|inside| inside.bytes().all(|b| b.is_ascii_digit() || b == b';'))
        );
        rest.replace_range(start..=start + end, "");
    }
    for text in [rest, term.plain(), term.peek().history.clone()] {
        assert!(text.chars().all(|c| c == '\n' || !c.is_control()), "a control character reached a file");
    }
    assert!(term.peek().reply.len() <= 4096);
}

#[test]
fn a_colour_a_program_sets_is_its_panes_until_it_gives_it_back() {
    let mut pane = Term::new(4, 2);
    let answers = |pane: &mut Term, asks: &str| {
        pane.feed(asks.as_bytes());
        String::from_utf8(pane.take(0).reply).unwrap().replace("\x1b]", " ").replace('\x07', "")
    };
    // Text in palette colour 1 on colour 2, an underline in colour 3, and text in the defaults.
    pane.feed(b"\x1b[31;42;4;58:5:3ma\x1b[mb\r\n\x1b[7mc");
    let before = pane.styled();
    assert_eq!(before, "\x1b[0;4;31;42m\x1b[58:5:3ma\x1b[0mb\n\x1b[0;7mc\x1b[m\n");
    // The program sets colours in every form there is, several in one string, asking in between:
    // each is told as it was set (its first eight bits; `#f80` is f0 88 00 as X reads it, and
    // `rgb:f/8/0` is ff 88 00), and what it did not set is told as before.
    let told = answers(&mut pane, "\x1b]4;1;#ff8000;2;rgb:1/22/333;1;?;2;?;3;?;3;rgb:ffff/0000/8000;3;?\x07");
    assert_eq!(told, " 4;1;rgb:ffff/8080/0000 4;2;rgb:1111/2222/3333 4;3;rgb:ffff/0000/8080");
    // The cursor's colour (12) is not kept: it is neither set nor told.
    let sets = "\x1b]10;#f80;rgb:f/8/0;#ccc\x07\x1b]4;9;#123456789abc\x07\x1b]12;#fff\x07";
    let told = answers(&mut pane, &format!("{sets}\x1b]10;?;?;?\x07\x1b]4;9;?\x07\x1b]12;?\x07"));
    assert_eq!(told, " 10;rgb:f0f0/8080/0000 11;rgb:ffff/8888/0000 4;9;rgb:1212/5656/9a9a");
    // The cells are as they were written, and are shown in the colours set, text that was there
    // before among it: direct colour for a palette number that was set and for the two defaults,
    // so that every cell of the screen has the background, the blank ones too.
    let (fg, bg) = ("38;2;240;128;0", "48;2;255;136;0");
    let first = format!("\x1b[0;4;38;2;255;128;0;48;2;17;34;51m\x1b[58:2::255:0:128ma\x1b[0;{fg};{bg}mb  \x1b[m\n");
    assert_eq!(pane.styled(), format!("{first}\x1b[0;7;{fg};{bg}mc\x1b[0;{fg};{bg}m   \x1b[m\n"));
    assert_eq!(pane.plain(), "ab\nc\n");
    // The alternate screen has the same colours; what the program asks about its looks is what it wrote.
    pane.feed(b"\x1b[?1049h\x1b[H\x1b[0;31mz");
    assert!(pane.styled().starts_with("\x1b[0;38;2;255;128;0;48;2;255;136;0mz"), "{:?}", pane.styled());
    assert_eq!(answers(&mut pane, "\x1bP$qm\x1b\\\x1b[?1049l\x1b[m"), "\x1bP1$r0;31m\x1b\\");
    // What sets nothing is said in the log, once for each kind until the log is written: what
    // is no colour (a name, `rgbi:`, a part too long, missing or one too many, no value at all),
    // and a number that is no palette number. Each of these alone is said, and none sets a
    // colour; a question about a number that is none is passed over without a word.
    let (no_colour, no_number) = (
        "a colour was not set: it was not `#` with hex digits or `rgb:R/G/B`",
        "a colour was not set: its number was not 0 to 255",
    );
    let slashes = format!("rgb:{}", "/".repeat(1 << 20));
    for bad in ["red", "rgbi:1/0/0", "rgb:12345/0/0", "rgb:0/0", "rgb:1/2/3/4", "#12345", "#+1+2+3", "", &slashes] {
        pane.feed(format!("\x1b]4;3;{bad}\x07\x1b]11;{bad}\x07").as_bytes());
        assert_eq!(pane.take(0).refused, [no_colour], "{bad}");
    }
    for bad in ["256", "x", "-1", ""] {
        pane.feed(format!("\x1b]4;{bad};#000000;{bad};?\x07").as_bytes());
        assert_eq!(pane.take(0).refused, [no_number], "{bad}");
    }
    assert_eq!(answers(&mut pane, "\x1b]4;1;red;1;?;3;?\x07\x1b]10;?;?\x07").split(' ').count(), 5);
    // One string may set more colours than a counter of 16 bits counts, and ask more than is
    // answered: 16 KiB of answers wait at most (said in the log), and what the string sets after
    // them is set all the same.
    pane.feed(format!("\x1b]4;{}7;#070707\x07", "0;#000;".repeat(1 << 16)).as_bytes());
    // (Here 646 answers of 25 bytes and 8 of 26; a ninth would have filled the 16 KiB to the byte.)
    pane.feed(format!("\x1b]4;10;#000;{}{}8;#080808\x07", "0;?;".repeat(646), "10;?;".repeat(9)).as_bytes());
    let (out, dropped) = (pane.take(0), "an answer to the program was dropped: 16 KiB of answers were waiting");
    assert_eq!((out.reply.len(), out.refused), (646 * 25 + 8 * 26, vec![dropped]));
    let told = answers(&mut pane, "\x1b]4;7;?;8;?\x07\x1b]104;0;7;8;10\x07");
    assert_eq!(told, " 4;7;rgb:0707/0707/0707 4;8;rgb:0808/0808/0808");
    // The cell a wide character left empty at a row's end has the background as every other: the
    // screen with colours tells it, after U+200B since it is no text, and no other file does.
    let mut gap = Term::new(4, 2);
    gap.feed("\x1b]11;#123456\x07ABC\u{754c}".as_bytes());
    let bg = "\x1b[0;48;2;18;52;86m";
    assert_eq!(gap.styled(), format!("{bg}ABC\u{200b} \x1b[m\n{bg}\u{754c}  \x1b[m\n"));
    assert_eq!((gap.plain().as_str(), gap.wraps().as_str()), ("ABC\n\u{754c}\n", "1"));
    gap.feed(b"\r\n\r\n");
    assert_eq!(gap.peek().history, "ABC\u{754c}\n");
    // Given back one by one (104 with numbers, 110, 111), a colour is the terminal's again.
    let asks = "\x1b]4;1;?;2;?;3;?\x07\x1b]10;?;?;?\x07";
    let told = answers(&mut pane, &format!("\x1b]104;1;x;300;3\x07\x1b]111\x07{asks}"));
    assert_eq!(told, " 4;2;rgb:1111/2222/3333 10;rgb:f0f0/8080/0000");
    assert_eq!(
        pane.styled().lines().next(),
        Some("\x1b[0;4;31;48;2;17;34;51m\x1b[58:5:3ma\x1b[0;38;2;240;128;0mb\x1b[m")
    );
    // All 256 can be set, and no more is kept than those; 104 alone gives back the palette
    // and 110 the foreground: the screen is published as it was at first.
    let all: String = (0..300).map(|n| format!("\x1b]4;{n};#0000{:02x}\x07", n % 256)).collect();
    assert_eq!(
        answers(&mut pane, &(all + "\x1b]4;255;?;44;?\x07")),
        " 4;255;rgb:0000/0000/ffff 4;44;rgb:0000/0000/2c2c"
    );
    assert_eq!(answers(&mut pane, &format!("\x1b]104\x07\x1b]110\x07{asks}")), "");
    assert_eq!(pane.styled(), before);
    // A full reset gives back all of them.
    let told = answers(&mut pane, &format!("\x1b]4;1;#000001\x07\x1b]11;#000002\x07\x1bc{asks}"));
    assert_eq!(told, "");
    assert_eq!(pane.styled(), "\n\n");
}

#[test]
fn a_program_says_where_it_is_what_to_notice_and_how_it_draws() {
    // The directory it is in (OSC 7), with the host it names; a path's odd bytes come as %XX.
    let mut term = term(20, 2, "\x1b]7;file://box/tmp/a%20b\x07");
    assert_eq!(term.take(0).cwd, Some(("box".to_string(), "/tmp/a b".to_string())));
    term.feed(b"\x1b]7;file:///home\x1b\\\x1b]7;nonsense\x07\x1b]7;file:///a%00b\x07");
    assert_eq!(term.take(0).cwd, Some((String::new(), "/home".to_string())));
    // A path that is no path (a control character, bytes that are no text, too long) is not
    // told: only the machine named is.
    for path in ["/a%00b".to_string(), "/a\u{fffd}".to_string(), "/".repeat(5000)] {
        term.feed(format!("\x1b]7;file://far{path}\x07").as_bytes());
        assert_eq!(term.take(0).cwd, Some(("far".to_string(), String::new())));
    }
    // What it wants noticed: the bell (no words), and words (OSC 9), the last of them kept.
    term.feed(b"\x07");
    assert_eq!(term.take(0).notice.as_deref(), Some(""));
    // (Not a progress bar or another numbered command after `9;`, nor rxvt's 777 or kitty's 99.)
    term.feed(b"\x1b]9;4;1;50\x07\x1b]9;9;/tmp\x07\x1b]99;;hi\x07\x1b]777;notify;make;all\x07");
    assert_eq!(term.peek().notice, None);
    term.feed(b"\x1b]9;hello\x07\x1b]9;make: all\x01 built\x1b\\");
    let out = term.take(0);
    assert_eq!((out.notice.as_deref(), out.bell, term.plain().as_str()), (Some("make: all built"), false, "\n\n"));
    // The bell is told rung, whatever is noticed after it.
    term.feed(b"\x07\x1b]9;after\x07");
    assert!(term.take(0).bell && !term.take(0).bell);
    // That it wants to be told when its pane gains the keys is a word among the modes; that it
    // is in the middle of drawing is the holder's to know. Both are told when asked.
    term.feed(b"\x1b[?1004h\x1b[?2026h\x1b[?1004$p\x1b[?2026$p");
    assert_eq!((term.words().as_str(), term.screen.sync), ("focus", true));
    assert_eq!(term.take(0).reply, b"\x1b[?1004;1$y\x1b[?2026;1$y");
    term.feed(b"\x1b[?2026l\x1b[?2026h\x1b[?2026l\x1bc");
    assert!(!term.screen.sync && term.words().is_empty());
    // An underline has a kind and a colour of its own, and both read back from `styled`.
    let mut lined = crate::tests::term(
        12,
        1,
        "\x1b[4:3m\x1b[58:2::1:2:3ma\x1b[59;21mb\x1b[4:4;58;5;9mc\x1b[4:5md\x1b[24me\x1b[4mf\x1b[4:0mg",
    );
    let styled = lined.styled();
    // (In a code of their own, after the plain underline: a terminal that does not know the
    // form with colons passes that code over and has the rest.)
    let start =
        "\x1b[0;4m\x1b[4:3;58:2::1:2:3ma\x1b[0;4m\x1b[4:2mb\x1b[0;4m\x1b[4:4;58:5:9mc\x1b[0;4m\x1b[4:5;58:5:9md";
    assert!(styled.starts_with(start), "{styled:?}");
    assert!(styled.contains("d\x1b[0m\x1b[58:5:9me\x1b[0;4m\x1b[58:5:9mf\x1b[0m\x1b[58:5:9mg"), "{styled:?}");
    let mut back = Term::new(12, 1);
    back.feed(styled.lines().next().unwrap().as_bytes());
    assert_eq!(back.styled(), lined.styled());
    lined.feed(b"\r\x1b[K");
}

#[test]
fn a_shells_marks_are_line_numbers_of_the_pane_that_scrolling_and_resizing_leave_alone() {
    let (a, b, c, d) = ("\x1b]133;A\x07", "\x1b]133;B\x07", "\x1b]133;C\x07", "\x1b]133;D;3\x07");
    let mut term = term(10, 4, &format!("{a}$ {b}ls\r\n{c}one\r\ntwo\r\n{d}{a}$ {b}"));
    let marks = "0 0 prompt\n0 2 command\n1 0 output\n3 0 end 3\n3 0 prompt\n3 2 command\n";
    assert_eq!(term.marks_text(), marks);
    // The lines scroll into history, are wrapped anew, come back: their numbers are theirs, and
    // the line a number names is the same text.
    let line = |term: &Term, number: usize| {
        let text = term.peek().history.clone() + &term.lines().0;
        text.lines().nth(number).unwrap_or_default().trim_end().to_string()
    };
    term.feed(b"a long command that wraps\r\n");
    assert!(term.top() > 0 && term.marks_text() == marks);
    assert_eq!(
        (line(&term, 0), line(&term, 1), line(&term, 3)),
        ("$ ls".into(), "one".into(), "$ a long command that wraps".into())
    );
    term.resize(4, 2, None);
    term.resize(30, 9, None);
    assert!(term.marks_text() == marks);
    assert_eq!((line(&term, 1), line(&term, 3)), ("one".into(), "$ a long command that wraps".into()));
    // A mark in a line that wraps says how far into the line it is.
    let wrapped = crate::tests::term(4, 3, &format!("{a}$ {b}abcdef{c}"));
    assert_eq!(wrapped.marks_text(), "0 0 prompt\n0 2 command\n0 8 output\n");
    // How far is counted in bytes of the line's text, those history has of it too, and not the
    // cell a wide character left empty at a row's end: wrapped anew, a mark is where it was.
    let mut gone = crate::tests::term(5, 2, &format!("{a}$ {b}x\r\n{c}012345678901234567890{d}"));
    assert!(gone.marks_text().ends_with("1 0 output\n1 21 end 3\n"), "{}", gone.marks_text());
    let mut wide = crate::tests::term(5, 3, &format!("{c}1234界{d}$"));
    assert_eq!((wide.marks_text().as_str(), wide.wraps().as_str()), ("0 0 output\n0 7 end 3\n", "1"));
    wide.resize(12, 3, None);
    gone.resize(30, 4, None);
    gone.resize(5, 2, None);
    assert_eq!((wide.marks_text().as_str(), wide.wraps().as_str()), ("0 0 output\n0 7 end 3\n", ""));
    assert!(gone.marks_text().ends_with("1 0 output\n1 21 end 3\n"), "{}", gone.marks_text());
    // Marks on the screen after one that history has: each is on its own text at a new width.
    let mut both = crate::tests::term(10, 3, &format!("{c}one\r\ntwo\r\nthree\r\nfour\r\n{a}$ {b}abcdefgh{c}"));
    let each = "0 0 output\n4 0 prompt\n4 2 command\n4 10 output\n";
    assert_eq!(both.marks_text(), each);
    both.resize(7, 3, None);
    assert_eq!(both.marks_text(), each);
    // A mark is on its text: when a line above it becomes two (the first row of a wrapped line
    // is erased), the mark's line is one further on, as its text is.
    let mut split = crate::tests::term(6, 6, &format!("abcdefghij\r\n{a}$ {b}go\r\n{c}RESULT\r\n{d}"));
    assert_eq!(split.marks_text(), "1 0 prompt\n1 2 command\n2 0 output\n3 0 end 3\n");
    split.feed(b"\x1b7\x1b[1;1H\x1b[2K\x1b8");
    assert_eq!(split.marks_text(), "2 0 prompt\n2 2 command\n3 0 output\n4 0 end 3\n");
    // What is erased takes its marks to where the erased part begins, in their order: an output
    // on the first row, the screen cleared, and the next prompt is no part of that output.
    let cleared = crate::tests::term(9, 3, &format!("{c}old!{d}\x1b[H\x1b[2J{a}NEXT>{b}"));
    assert_eq!(cleared.marks_text(), "0 0 output\n0 0 end 3\n0 0 prompt\n0 5 command\n");
    let reset = crate::tests::term(9, 3, &format!("x\r\n{c}old!{d}\x1bc{a}NEXT>"));
    assert_eq!(reset.marks_text(), "0 0 output\n0 0 end 3\n0 0 prompt\n");
    // A mark is never inside a character: where a wide one, written later, left the row's last
    // cell empty, a mark that waited there is before the character.
    let padded = crate::tests::term(5, 2, &format!("{c}abcd {d}\x1b[1;5H界"));
    assert_eq!((padded.plain().as_str(), padded.marks_text().as_str()), ("abcd\n界\n", "0 0 output\n0 4 end 3\n"));
    // Erased up to the cursor, an output's end right after the erased part is erased with it.
    let before = crate::tests::term(9, 3, &format!("{c}old!{d}\x1b[1;4H\x1b[1J\x1b[HNEW!"));
    assert_eq!(before.marks_text(), "0 0 output\n0 0 end 3\n");
    // Erased in its line alone (to the line's end, from its start, all of it, so many cells), the
    // same: the marks of what is gone mark nothing of what is written there next.
    let erased = |how: &str| crate::tests::term(9, 3, &format!("ab{c}cde{d}{how}new")).marks_text();
    assert_eq!(erased("\r\x1b[2K"), "0 0 output\n0 0 end 3\n");
    assert_eq!(erased("\x1b[1;4H\x1b[K"), "0 2 output\n0 3 end 3\n");
    assert_eq!(erased("\x1b[1;4H\x1b[1K"), "0 0 output\n0 5 end 3\n");
    assert_eq!(erased("\x1b[1;2H\x1b[2X"), "0 1 output\n0 5 end 3\n");
    // Cells put into a row or taken out of it take the marks after them along: a mark stays
    // before its character, and one on a cell taken out is where the part taken out begins.
    assert_eq!(erased("\r\x1b[@"), "0 3 output\n0 6 end 3\n");
    assert_eq!(erased("\x1b[1;2H\x1b[2P"), "0 1 output\n0 3 end 3\n");
    assert_eq!(erased("\x1b[1;2H\x1b[9@"), "0 9 output\n0 9 end 3\n");
    // A mark that waits at a row's end stays on that side of the wrap when only the height
    // changes; and marks on rows pushed off the bottom are after what stays, in their order.
    let mut waits = crate::tests::term(4, 3, &format!("{c}abcd{d}$"));
    waits.resize(4, 4, None);
    waits.feed(b"\x1b[2;1H\x1b[LNEW");
    assert_eq!((waits.plain().as_str(), waits.marks_text().as_str()), ("abcd\nNEW\n$\n\n", "0 0 output\n0 4 end 3\n"));
    let pushed = crate::tests::term(8, 3, &format!("x\r\np:{c}KEEP\r\nz{d}\x1b[H\x1b[L"));
    assert_eq!(pushed.marks_text(), "2 2 output\n2 8 end 3\n");
    // Only a prompt says that what was marked below it is gone, and only the four letters mark.
    let up = crate::tests::term(
        10,
        5,
        &format!("{a}$ {b}one\r\n{c}alpha\r\n{d}{a}$ {b}two\r\n{c}beta\x1b[A{d}\x1b]133;Any\x07"),
    );
    assert!(up.marks_text().ends_with("3 0 output\n2 4 end 3\n"), "{}", up.marks_text());
    // The screen is cleared: what was marked on it is there no more. Its marks stay, in their
    // order, at the line that took their place, so none is paired with another command's.
    term.feed(format!("{c}out\r\n{d}{a}$ {b}clear\r\n{c}\x1b[H\x1b[2J{d}{a}> ").as_bytes());
    let top = term.top();
    let ends: Vec<String> = term.marks_text().lines().rev().take(4).map(str::to_string).collect();
    assert_eq!(
        ends,
        [format!("{top} 0 prompt"), format!("{top} 0 end 3"), format!("{top} 0 output"), format!("{top} 0 command")]
    );
    // A prompt drawn again in its place is one prompt; the alternate screen has none; a thousand are kept.
    let count = term.marks_text().lines().count();
    term.feed(format!("\r{a}> {b}\x1b[?1049h{a}\x1b[?1049l").as_bytes());
    assert_eq!(term.marks_text().lines().count(), count + 1);
    term.feed(format!("{c}x\r\n").repeat(1200).as_bytes());
    assert_eq!(term.marks_text().lines().count(), 1000);
}

/// What a reader of a pane's folder has of its marks at one look: the number in `marks.dropped`, and the lines of `marks`.
type Reading = (u64, Vec<String>);

fn reading(term: &Term) -> Reading {
    (term.marks_dropped(), term.marks_text().lines().map(String::from).collect())
}

/// What a reader subtracts, of two readings: the codes of the `end`s marked between them, oldest first
/// (line n of `marks`, from 1, is mark number dropped + n: the `end`s numbered above the last `end`
/// read before), and how many marks came and went between the two, in neither.
fn since(was: &Reading, now: &Reading) -> (Vec<String>, u64) {
    let ends = |(dropped, lines): &Reading| {
        let numbered = (dropped + 1..).zip(lines.clone());
        numbered.filter_map(|(n, line)| Some((n, line.split_once(" end ")?.1.to_string()))).collect::<Vec<_>>()
    };
    let last = ends(was).last().map_or(was.0, |end| end.0);
    let codes = ends(now).into_iter().filter(|end| end.0 > last).map(|end| end.1).collect();
    (codes, now.0.saturating_sub(was.0 + was.1.len() as u64))
}

#[test]
fn two_readings_of_the_marks_say_what_was_marked_between_them_whatever_moved_or_went() {
    let codes = |commands: std::ops::Range<usize>| commands.map(|n| (n % 256).to_string()).collect::<Vec<_>>();
    let mark = |kind: &str| format!("\x1b]133;{kind}\x07");
    // A shell that makes all four marks: its prompt, and a command typed there that prints a line
    // and ends with a code, the next prompt after it (on a screen it has `clear`ed, or not).
    let prompt = format!("{}$ {}", mark("A"), mark("B"));
    let run = |code: usize, clear: &str| {
        format!("run\r\n{}x\r\n{}{clear}{prompt}", mark("C"), mark(&format!("D;{}", code % 256)))
    };
    let clear = "\x1b[H\x1b[2J";
    assert_eq!(reading(&term(80, 24, "")), (0, vec![]));

    // The shell clears at each prompt, 255 times in a pane of 80 by 24: the file is full, and every
    // mark in it is on the screen, at one place.
    let mut pane = term(80, 24, &prompt);
    pane.feed(codes(0..255).iter().map(|_| run(0, clear)).collect::<String>().as_bytes());
    let was = reading(&pane);
    assert_eq!((was.0, was.1.len(), was.1.iter().filter(|line| line.starts_with("0 0 ")).count()), (22, 1000, 999));
    // A line is inserted at the top: every mark has another place, and none was made.
    pane.feed(b"\x1b7\x1b[1;1H\x1b[L\x1b8\x1b[B");
    assert!(reading(&pane).1.iter().all(|line| line.starts_with("1 ")) && since(&was, &reading(&pane)).0.is_empty());
    // A command scrolls the screen down and runs on: its output is marked, nothing has ended.
    pane.feed(format!("run\r\n{}\x1b[1T", mark("C")).as_bytes());
    assert_eq!(since(&was, &reading(&pane)), (vec![], 0));
    // It ends with 5; 17 more are run. Each end is there once, in its order, for who read before
    // them all and for who read before the last.
    pane.feed(format!("x\r\n{}{clear}{prompt}{}", mark("D;5"), run(4, clear)).as_bytes());
    assert_eq!(since(&was, &reading(&pane)), (vec!["5".to_string(), "4".to_string()], 0));
    pane.feed((6..21).map(|code| run(code, clear)).collect::<String>().as_bytes());
    let asked = reading(&pane);
    pane.feed(run(21, clear).as_bytes());
    let all = [vec!["5".to_string(), "4".to_string()], codes(6..22)].concat();
    assert_eq!((since(&was, &reading(&pane)), since(&asked, &reading(&pane))), ((all, 0), (codes(21..22), 0)));

    // Three hundred commands between two readings, more than the file keeps: the first fifty's
    // marks came and went, which the reader knows, and how many they were; the rest are all there.
    let mut pane = term(80, 24, &format!("{prompt}{}", run(7, "")));
    let was = reading(&pane);
    assert_eq!((was.0, was.1.len()), (0, 6));
    pane.feed((0..300).map(|code| run(code, "")).collect::<String>().as_bytes());
    assert_eq!((reading(&pane).0, since(&was, &reading(&pane))), (206, (codes(50..300), 200)));
    // Across many thousands, by a reader that looks every seventh command: the seven, each time.
    let mut was = reading(&pane);
    for look in 0..429 {
        let seven = look * 7..look * 7 + 7;
        pane.feed(seven.clone().map(|code| run(code, "")).collect::<String>().as_bytes());
        let now = reading(&pane);
        assert_eq!((since(&was, &now), now.1.len(), now.0 - was.0), ((codes(seven), 0), 1000, 28));
        was = now;
    }
    // A clear, a reset and a prompt drawn again in its place put marks elsewhere, and number none anew.
    pane.feed(format!("{clear}\x1bc{prompt}").as_bytes());
    assert_eq!((reading(&pane).0, reading(&pane).1.len(), since(&was, &reading(&pane))), (was.0, 1000, (vec![], 0)));
    // (A prompt drawn again takes back the `prompt` and the `command` that end the file, and what
    // is marked next has their numbers: an `end` is counted from the last `end`, not from the last mark.)
    pane.feed(format!("\r{}{}", mark("A"), mark("D;9")).as_bytes());
    assert_eq!(
        (reading(&pane).0, reading(&pane).1.len(), since(&was, &reading(&pane))),
        (was.0, 1000, (codes(9..10), 0))
    );
}

#[test]
fn queries_are_answered_with_nobody_watching() {
    let term = term(80, 24, "\x1b[c\x1b[>c\x1b[5n\x1b[3;7H\x1b[6n\x1b[?2004$p\x1b[18t");
    assert_eq!(
        String::from_utf8_lossy(&term.peek().reply),
        "\x1b[?62;22c\x1b[>70;0;0c\x1b[0n\x1b[3;7R\x1b[?2004;2$y\x1b[8;24;80t"
    );
}

#[test]
fn a_rectangle_checksum_is_the_negated_sum_of_its_characters() {
    // DECRQCRA, CSI Pid ; Pp ; Pt ; Pl ; Pb ; Pr * y, on a 10x4 screen; each answer is DCS Pid ! ~ XXXX ST.
    let said = |text: &str| String::from_utf8_lossy(&term(10, 4, text).peek().reply).into_owned();
    let sum = |pid: &str, hex: &str| format!("\x1bP{pid}!~{hex}\x1b\\");
    // One blank cell: a space, 0x20, negated in 16 bits is 0x10000 - 0x20 = FFE0. Pid 5 comes back.
    assert_eq!(said("\x1b[5;1;1;1;1;1*y"), sum("5", "FFE0"));
    // Top below bottom, or left right of right: ignored, no answer.
    assert_eq!(said("\x1b[1;1;3;1;2;1*y\x1b[1;1;1;3;1;2*y"), "");
    // "AB" at row 1: 0x41 + 0x42 = 0x83, and 0x10000 - 0x83 = FF7D. Pp 0, as esctest sends, is the same.
    assert_eq!(said("AB\x1b[1;1;1;1;1;2*y\x1b[1;0;1;1;1;2*y"), sum("1", "FF7D").repeat(2));
    // Omitted (and 0) parameters: Pid 0 and the whole screen, "AB" and 38 spaces:
    // 0x83 + 38 * 0x20 = 0x83 + 0x4C0 = 0x543, and 0x10000 - 0x543 = FABD.
    assert_eq!(said("AB\x1b[*y\x1b[0;;0;0*y"), sum("0", "FABD").repeat(2));
    // Past the screen's edge is the edge: the whole screen again.
    assert_eq!(said("AB\x1b[9;1;1;1;99;99*y"), sum("9", "FABD"));
    // Origin mode with the region at rows 2-4: row 1 is the screen's row 2, where "C" (0x43) is:
    // 0x10000 - 0x43 = FFBD. Rows 1-9 are clipped to screen rows 2-4: "C" and 29 spaces,
    // 0x43 + 29 * 0x20 = 0x43 + 0x3A0 = 0x3E3, and 0x10000 - 0x3E3 = FC1D.
    let origin = "AB\x1b[2;4r\x1b[?6hC\x1b[1;1;1;1;1;1*y\x1b[1;1;1;1;9;10*y";
    assert_eq!(said(origin), sum("1", "FFBD") + &sum("1", "FC1D"));
    // A wide character: U+4E2D in its two cells is 0x10000 - 0x4E2D = B1D3, its second half alone
    // nothing (0000). U+1F600 is 0x1F600, 0xF600 in 16 bits, and 0x10000 - 0xF600 = 0A00.
    let wide = "\u{4e2d}\u{1f600}\x1b[1;1;1;1;1;2*y\x1b[2;1;1;2;1;2*y\x1b[3;1;1;3;1;4*y";
    assert_eq!(said(wide), sum("1", "B1D3") + &sum("2", "0000") + &sum("3", "0A00"));
}

#[test]
fn what_fux_is_and_can_do_is_answered_under_its_own_name_and_no_more() {
    let said = |text: &str| String::from_utf8_lossy(&term(20, 5, text).peek().reply).into_owned();
    let hex = |text: &str| text.bytes().map(|b| format!("{b:02X}")).collect::<String>();
    // Its name and version (XTVERSION); a second device attributes answer that is no other
    // terminal's; neither with parameters that ask something else.
    let mut named = Term::new(20, 5);
    named.told.name = "fux 1.2".into();
    named.feed(b"\x1b[>q\x1bc\x1b[>0q\x1b[>1q");
    assert_eq!(named.peek().reply, b"\x1bP>|fux 1.2\x1b\\\x1bP>|fux 1.2\x1b\\");
    assert_eq!(said("\x1b[>c\x1b[>0c\x1b[>1c"), "\x1b[>70;0;0c\x1b[>70;0;0c");
    // A capability by its terminfo name: each name is answered by itself, so one that is not
    // known cannot hide one that is; true colour and the curly underline are there.
    let asked = format!("\x1bP+q{};{};{}\x1b\\", hex("Tc"), hex("smglr"), hex("Smulx"));
    let answer = format!(
        "\x1bP1+r{}\x1b\\\x1bP0+r{}\x1b\\\x1bP1+r{}={}\x1b\\",
        hex("Tc"),
        hex("smglr"),
        hex("Smulx"),
        hex("\x1b[4:%p1%dm")
    );
    assert_eq!(said(&asked), answer);
    assert_eq!(said("\x1bP+qzz\x1b\\"), "\x1bP0+r\x1b\\");
    // What the emulator keeps is told (DECRQSS): the colours and the underline in force, the
    // scroll region, the cursor's shape; anything else is "not valid".
    assert_eq!(said("\x1b[4:3;38;2;1;2;3m\x1bP$qm\x1b\\"), "\x1bP1$r0;4:3;38:2::1:2:3m\x1b\\");
    // (The looks in xterm's order, which is the screen file's: a style is written one way.)
    assert_eq!(said("\x1b[2;3;4;7m\x1bP$qm\x1b\\"), "\x1bP1$r0;4;7;2;3m\x1b\\");
    assert!(term(20, 5, "\x1b[2;3;4;7mx").styled().starts_with("\x1b[0;4;7;2;3mx"));
    assert_eq!(
        said("\x1b[2;4r\x1b[5 q\x1b[2*x\x1bP$qr\x1b\\\x1bP$q q\x1b\\\x1bP$qs\x1b\\\x1bP$q*x\x1b\\\x1bP$q\"p\x1b\\"),
        "\x1bP1$r2;4r\x1b\\\x1bP1$r5 q\x1b\\\x1bP1$r1;20s\x1b\\\x1bP1$r2*x\x1b\\\x1bP0$r\x1b\\"
    );
    // However many names are asked for, each is answered by itself (the last here is no name),
    // until 16 KiB of answers wait, as for every answer: the rest are dropped, and that is said.
    let each = format!("{}\x1bP0+r\x1b\\", "\x1bP0+r41\x1b\\".repeat(40));
    assert_eq!(said(&format!("\x1bP+q{}\x1b\\", "41;".repeat(40))), each);
    let out = term(20, 5, &format!("\x1bP+q{}\x1b\\", "41;".repeat(3000))).take(0);
    assert!(out.reply.len() > 16000 && out.reply.len() <= 16 << 10 && out.refused == [crate::DROPPED]);
    // What DECRQSS says of the looks in force, fed back, gives the same looks; and the table's
    // own sequences are ones the emulator takes (the curly underline, its colour, the shape).
    for looks in ["1;2;3", "4:2;58:5:9", "4:5;58:2::1:2:3;7", "31;42", "95;107;9", "38;5;200;48;2;9;8;7;5;8", "21"] {
        let mut first = term(20, 5, &format!("\x1b[{looks}mx\x1bP$qm\x1b\\"));
        let answer = String::from_utf8_lossy(&first.take(0).reply).into_owned();
        let body = answer.trim_start_matches("\x1bP1$r").trim_end_matches("\x1b\\");
        let again = term(20, 5, &format!("\x1b[{body}x"));
        assert_eq!(again.styled(), first.styled(), "{looks}: {answer:?}");
    }
    let shaped = term(20, 5, "\x1b[4:3m\x1b[58:2::1:2:3mx\x1b[5 q\x1b[0 q");
    assert!(
        shaped.styled().starts_with("\x1b[0;4m\x1b[4:3;58:2::1:2:3mx") && shaped.screen.cursor_shape.number() == 0,
        "{:?}",
        shaped.styled()
    );
}

#[test]
fn a_cursor_waiting_at_the_right_margin_moves_like_any_other() {
    // After a character in the last column the cursor waits there; a back-tab still goes back.
    let term = term(80, 3, "\x1b[1;80Hb\x1b[Z.");
    assert_eq!((term.screen.cursor.row, term.screen.cursor.col), (0, 73));
}

#[test]
fn a_title_and_a_clipboard_leave_as_text_and_bytes_and_a_string_has_one_bound() {
    use crate::base64_encode;
    let base64_decode = |text: &str| crate::base64::decode_base64(text.as_bytes(), usize::MAX).ok();
    // The title loses its control characters; the clipboard is what the base64 says; text goes on after both.
    let mut term = term(40, 2, "\x1b]2;my \u{9b}title\x07\x1b]52;c;aGVsbG8sIHdvcmxk\x1b\\after");
    let out = term.take(0);
    assert_eq!((term.title(), out.clipboard.as_deref()), ("my title", Some(&b"hello, world"[..])));
    assert_eq!(term.plain(), "after\n\n");
    // A title put aside comes back, as a program that borrows the title for a while expects.
    term.feed(b"\x1b[22;2t\x1b]2;borrowed\x07\x1b[23;2t");
    assert_eq!(term.title(), "my title");
    // A program is never told what is on the clipboard, and is refused in words.
    term.feed(b"\x1b]52;c;?\x07\x1b]52;c;not base64!\x07");
    let out = term.take(0);
    assert!(out.reply.is_empty() && out.clipboard.is_none() && out.refused.len() == 2);
    // Neither is padding in the middle base64, nor a command with nothing to set; a pop with nothing put aside changes nothing.
    term.feed(b"\x1b]52;c;QU=JD\x07\x1b]52;c\x07\x1b[23;2t\x1b[23;2t");
    let out = term.take(0);
    assert!(out.clipboard.is_none() && term.title() == "my title");
    // Asked for its history alone (as the holder asks between two rounds of writing), it keeps
    // what the program said once for the round that writes it.
    let mut asked = self::term(4, 1, "\x1b]52;c;aGk=\x07gone\r\n");
    let (early, whole) = (asked.take(1), asked.take(0));
    assert_eq!(
        (early.history.as_str(), early.clipboard, whole.clipboard.as_deref()),
        ("gone\n", None, Some(&b"hi"[..]))
    );
    // A string of any kind that never ends is dropped at its bound, and said; what follows is text again.
    term.feed(b"\x1b]0;");
    term.feed(&vec![b'x'; (4 << 20) + 2]);
    term.feed(b"\x07ok");
    let out = term.take(0);
    assert!(term.title() == "my title" && out.refused.len() == 1 && term.plain().contains("afterok"));
    // A string that never ends is still said to be dropped, when it passes its bound.
    term.feed(b"\x1b]0;");
    term.feed(&vec![b'x'; (4 << 20) + 2]);
    assert_eq!(term.take(0).refused.len(), 1);
    // What is encoded decodes to itself, whatever its length.
    for bytes in [&b""[..], b"a", b"ab", b"abc", &[0, 255, 128, 7]] {
        assert_eq!(base64_decode(&base64_encode(bytes)).as_deref(), Some(bytes));
    }
}

#[test]
fn the_right_margin_is_xterms() {
    // A bare line feed after a full line goes one line down, not two.
    assert_eq!(term(5, 4, "abcde\nZ").plain(), "abcde\n    Z\n\n\n");
    // The wait at the margin is saved and restored with the cursor, and an erase ends it.
    assert_eq!(term(5, 3, "abcde\x1b7\x1b[H\x1b8Z").plain(), "abcde\nZ\n\n");
    assert_eq!(term(5, 3, "abcde\x1b[KZ").plain(), "abcdZ\n\n\n");
    // A repeat runs on through the wrap.
    let repeated = term(5, 4, "X\x1b[11b");
    assert_eq!(
        (repeated.plain().as_str(), repeated.screen.cursor.row, repeated.screen.cursor.col),
        ("XXXXX\nXXXXX\nXX\n\n", 2, 2)
    );
    // It repeats only a character printed just before it: not across a move, a control or itself.
    assert_eq!(term(8, 2, "A\x1b[2;1H\x1b[3b-\x1b[2b\x1b[2b\rB\r\x1b[b").plain(), "A\nB--\n");
    // With wrapping off a wide character that has no room is dropped; a C1 control as UTF-8 is nothing.
    assert_eq!(term(8, 1, "\x1b[?7l0123456一|a\u{9b}2C").plain(), "0123456C\n");
    // A long way to write a C1 control is no C1 control: it shows the mark of bytes that are no character.
    // A sequence that was cancelled leaves REP nothing to repeat, and a character dropped is what it repeats.
    let mut bad = Term::new(20, 1);
    bad.feed(b"a\xe0\x82\x9bb\xed\xa0\x80c\xe4\xb8e\xffA\x1b[9\x18\x1b[b");
    assert_eq!(bad.plain(), "a\u{fffd}b\u{fffd}c\u{fffd}e\u{fffd}A\n");
    assert_eq!(term(8, 1, "\x1b[?7l0123456一\x1b[b").plain(), "0123456\n");
    // A wrap waits even while wrapping is off: turned on again, the next character goes to the next row.
    assert_eq!(term(4, 2, "\x1b[?7labcdef\x1b[?7hg").plain(), "abcf\ng\n");
    // Asking again for the alternate screen of 1047 keeps what is on it; DECALN lets the whole screen scroll.
    assert_eq!(term(8, 2, "\x1b[?1047hX\x1b[?1047hY").plain(), "XY\n\n");
    assert_eq!(term(3, 3, "\x1b[2;3r\x1b[3;2H\x1b#8X\n\n\nY").plain(), "EEE\nEEE\n Y\n");
}

#[test]
fn the_cursor_stops_at_the_scroll_regions_edge_from_either_side() {
    let down = term(10, 6, "\x1b[2;4r\x1b[1;1H\x1b[9BX");
    let up = term(10, 6, "\x1b[2;4r\x1b[6;1H\x1b[9AX");
    assert_eq!((down.plain().as_str(), up.plain().as_str()), ("\n\n\nX\n\n\n", "\nX\n\n\n\n\n"));
}

#[test]
fn what_is_malformed_changes_nothing_and_what_is_cut_leaves_no_half() {
    // A longer spelling of é is not é; a colour with a part missing is no colour.
    let mut term = Term::new(20, 3);
    term.feed(b"A\xe0\x83\xa9B\x1b[31mR\x1b[38;2;255mX");
    assert_eq!(term.styled().lines().next(), Some("A\u{fffd}B\x1b[0;31mRX\x1b[m"));
    // `?` after a parameter is no private mode, and 33 parameters are no command (and the log hears of it).
    term.feed(format!("\x1b[0;?25l\x1b[{}0m", "1;".repeat(32)).as_bytes());
    assert!(term.screen.cursor_shown && !term.peek().refused.is_empty());
    // Deleting across two wide characters leaves blanks, not a character made of two halves.
    term.feed("\x1b[m\x1b[2;1H漢界X\x1b[2;2H\x1b[2P".as_bytes());
    assert_eq!(term.plain().lines().nth(1), Some("  X"));
    // Tab stops a program set are still there after a resize.
    term.feed(b"\x1b[3g\x1b[3;5H\x1bH");
    term.resize(21, 3, None);
    term.feed(b"\r\tT");
    assert_eq!(term.plain().lines().nth(2), Some("    T"));
}

#[test]
fn the_alternate_screen_gives_the_main_one_back_and_keeps_no_history() {
    let mut term = term(20, 4, "one\r\ntwo\x1b[?1049h\x1b[2Jfull\r\n\n\n\n\n\nscreen");
    assert!(term.screen.is_alt() && term.peek().history.is_empty());
    term.feed(b"\x1b[?1049l!");
    assert_eq!(term.plain(), "one\ntwo!\n\n\n");
}

/// Numbers that are the same on every run: a test over random sizes fails the same way twice.
fn numbers(seed: u64) -> impl FnMut(usize) -> usize {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    move |below| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) as usize % below.max(1)
    }
}

/// Lines of words, some longer than any screen here, with wide, joined and marked characters.
fn some_text(next: &mut impl FnMut(usize) -> usize) -> String {
    let words =
        ["a", "to", "the", "wrapped", "一二三", "e\u{301}", "\u{1f468}\u{200d}\u{1f469}", "\u{1f1ef}\u{1f1f5}", "x"];
    let words =
        words.into_iter().chain(["\x1b[1;31mred\x1b[m", "\x1b[4:3;58:5:9mthe\x1b[44m \x1b[m", "\x1b[7m一\x1b[27m"]);
    let words: Vec<&str> = words.collect();
    let line = |next: &mut dyn FnMut(usize) -> usize| {
        (0..next(40)).map(|_| words[next(words.len())]).collect::<Vec<_>>().join(" ")
    };
    (0..2 + next(12)).map(|_| line(next)).collect::<Vec<_>>().join("\r\n")
}

/// Styled text without its looks: no SGR codes, and none of the U+200B that keep characters apart.
fn bare(styled: &str) -> String {
    let parts = styled.split("\x1b[").enumerate();
    let parts = parts.map(|(i, part)| if i == 0 { part } else { part.split_once('m').map_or("", |(_, text)| text) });
    parts.collect::<String>().replace('\u{200b}', "")
}

/// Text as its lines, without the blanks at a line's end (where a cursor stood, blanks may be
/// kept) and without the empty lines at its end.
fn lines_of(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(|line| line.trim_end_matches(' ')).collect();
    lines.join("\n").trim_end_matches('\n').to_string()
}

#[test]
fn the_command_being_typed_is_not_wrapped_anew_where_the_shell_marks_its_prompt() {
    // A shell that marks its prompt (OSC 133) draws its command line again after a resize,
    // counting rows up from the cursor as it left them. So while a command is being typed
    // (the last marks are a prompt and where its command begins, and the cursor is there), that
    // line's rows are cut or padded, not wrapped anew: the shell's own drawing lands on them.
    // Everything above is wrapped as ever.
    let (a, b, d) = ("\x1b]133;A\x07", "\x1b]133;B\x07", "\x1b]133;D;0\x07");
    let whole = |term: &Term| lines_of(&(term.peek().history.clone() + &term.lines().0));
    let typed = format!("a line of output that is long\r\n{a}p> {b}echo abcdefghijabcdefghij");
    let mut marked = term(20, 6, &typed);
    assert_eq!(marked.plain(), "a line of output tha\nt is long\np> echo abcdefghijab\ncdefghij\n\n\n");
    marked.resize(12, 6, None);
    // (The output above is whole, in more rows; the command's two rows are two rows, cut, and
    // one line still.)
    assert_eq!(marked.plain(), "a line of ou\ntput that is\n long\np> echo abcd\ncdefghij\n\n");
    assert_eq!((marked.screen.cursor.row, marked.screen.cursor.col, marked.wraps().as_str()), (4, 8, "1 2 4"));
    // What the shell then draws (bash: to the line's start, erase, a row up, erase, the line
    // again) is one command line, once.
    let redraw = |rows: usize| format!("\r\x1b[K{}\r{a}p> {b}echo abcdefghijabcdefghij", "\r\x1b[A\x1b[K".repeat(rows));
    marked.feed(redraw(1).as_bytes());
    assert_eq!(marked.plain(), "a line of ou\ntput that is\n long\np> echo abcd\nefghijabcdef\nghij\n");
    // Made narrower twice before the shell has drawn: its rows are the same two rows still.
    let mut twice = term(20, 6, &typed);
    twice.resize(14, 6, None);
    twice.resize(9, 6, None);
    twice.feed(redraw(1).as_bytes());
    assert_eq!(twice.plain().matches("p> echo").count(), 1, "{:?}", twice.plain());
    // The height alone changes nothing of it.
    let mut taller = term(20, 6, &typed);
    let before = whole(&taller);
    taller.resize(20, 7, None);
    assert!(taller.wraps() == "1 3" && whole(&taller) == before);
    // Nothing that may be finished output is ever cut: every case below is wrapped anew, whole.
    let zeros = "0".repeat(50);
    for other in [
        // no marks; the command runs (its output has begun); the prompt's mark alone;
        typed.replace(a, "").replace(b, ""),
        format!("{typed}\x1b]133;C\x07"),
        format!("{a}p> go\r\n{zeros}"),
        // output on the line after the command's (a shell that sends no mark for it);
        format!("{a}p> {b}go\r\n{zeros}"),
        // output that did not end its line, with the prompt after it on that line;
        format!("abcdefghijklmnopqrstuvwxyz0123{d}{a}p> {b}"),
        format!("{a}>{b}run\r\nABCDEFGHIJKLMNOPQRST{d}{a}>{b}x"),
        // the cursor somewhere else; marks whose text was cleared away.
        format!("RESULT-OF-SOMETHING-LONG\r\n{a}>{b}x\x1b[1;1H"),
        format!("old\r\nxx{a}p{b}\x1b[H\x1b[2JRESULT-OF-SOMETHING-LONG"),
    ] {
        let mut term = term(20, 6, &other);
        let before = whole(&term);
        term.resize(7, 6, None);
        assert_eq!(whole(&term), before, "{other:?}");
    }
}

#[test]
fn each_screen_is_told_by_its_own_name_whichever_is_shown_and_in_its_own_numbering() {
    // Colours, a colour of the pane's own and a wrapped line, two lines into the text:
    // covered, the main screen is told as before; the alternate screen is there only while a
    // program has it.
    let mut term = term(8, 4, "0\r\n1\r\n\x1b]10;#102030\x07\x1b[31mred\x1b[m\r\na line that wraps");
    let told = |term: &Term, alt: bool| files::render(term, alt).map(|files| (files.screen, files.styled, files.lines));
    let before = told(&term, false).expect("the main screen is always told");
    assert_eq!((told(&term, true), before.2.as_str()), (None, "2\n2 3\n"));
    assert_eq!((term.plain(), term.styled()), (before.0.clone(), before.1.clone()));
    term.feed(b"\x1b[?1049h\x1b[Hfull\r\nscreen that wraps");
    assert_eq!(told(&term, false), Some(before));
    // The alternate screen is in no text: its lines are counted from its own first row.
    let alt = told(&term, true).expect("a program has it");
    assert!(alt.0.starts_with("full\nscreen t\n") && alt.0 == term.plain() && alt.1 == term.styled());
    assert_eq!(alt.2, "0\n2 3\n");
    // A resize wraps the main screen anew under the program, and it is told anew: as it is
    // shown when the program leaves.
    term.resize(12, 4, None);
    let wrapped = told(&term, false).expect("the main screen is always told");
    assert!(wrapped.2 == "2\n2\n" && wrapped.0.starts_with("red\na line that \nwraps\n"), "{wrapped:?}");
    term.feed(b"\x1b[?1049l");
    assert_eq!((told(&term, true), told(&term, false), term.plain()), (None, Some(wrapped.clone()), wrapped.0));
}

#[test]
fn a_screens_text_alone_is_its_screen_file() {
    // Main, wrapped, wide, trailing blanks; then the alternate screen over it (a row wrapped after a space), and the
    // main one back. Wide glyphs come once, and hard-ended rows lose their trailing blanks, wrapped ones do not.
    let mut term = term(8, 4, "a line that wraps\r\n\u{4e16}\u{754c}x   \r\n\x1b[41m  \x1b[m  ");
    let main = Some("hat wrap\ns\n\u{4e16}\u{754c}x\n\n".to_owned());
    assert_eq!(files::text(&term, false), main);
    let same = |term: &Term| {
        for alt in [false, true] {
            assert_eq!(files::text(term, alt), files::render(term, alt).map(|files| files.screen), "{alt}");
        }
    };
    same(&term);
    term.feed(b"\x1b[?1049h\x1b[Hfull\r\nscreen, it wraps \xe4\xb8\x96   ");
    same(&term);
    let alt = Some("full\nscreen, \nit wraps\n \u{4e16}\n".to_owned());
    assert_eq!((files::text(&term, true), files::text(&term, false)), (alt, main));
    term.feed(b"\x1b[?1049l");
    same(&term);
    assert_eq!(files::text(&term, true), None);
}

#[test]
fn a_line_ended_where_history_has_it_is_two_lines_of_the_text_and_its_marks_are_on_the_second() {
    // A line of 12 characters in rows of 4, a mark at its 8th and one at its end: two rows are
    // in history, and whoever keeps it ends the line in them (a line that never ends is cut).
    let mark = |kind: &str| format!("\x1b]133;{kind}\x07");
    let printed = format!("abcdefgh{}ijkl{}\r\nz", mark("C"), mark("D"));
    let mut term = term(4, 2, &printed);
    let _ = term.take(0);
    assert_eq!((term.marks_text().as_str(), term.top(), term.wraps().as_str()), ("0 8 output\n0 12 end\n", 0, "0"));
    // It is ended 6 bytes before history's end: none and all of it are not places to end it.
    assert!(term.open_line() == Some(8) && !term.end_line(0) && !term.end_line(8) && term.end_line(6));
    // The text is `ab`, a line's end that whoever keeps history writes, then `cdefgh` and `ijkl`:
    // the marks are where what they marked is, and the screen's first row goes on in the second line.
    assert_eq!((term.marks_text().as_str(), term.top(), term.wraps().as_str()), ("1 6 output\n1 10 end\n", 1, "0"));
    assert!(term.open_line() == Some(6) && term.peek().history.is_empty() && term.plain() == "ijkl\nz\n");
    // The text goes on as any: the next rows are that second line's, and the marks stay on it.
    term.feed(b"\r\ny\r\nx");
    assert_eq!(
        (term.peek().history.as_str(), term.marks_text().as_str(), term.top()),
        ("ijkl\nz\n", "1 6 output\n1 10 end\n", 3)
    );
    // While not all of the line's start was taken, nothing is ended.
    let mut waits = crate::tests::term(4, 2, "abcdefghij");
    assert!(waits.open_line().is_none() && !waits.end_line(1) && waits.top() == 0);
}

#[test]
fn a_resize_wraps_the_main_screen_anew_and_loses_nothing() {
    // The case that lost 40 characters of 123: a line of 120, narrowed to 40 columns and widened back.
    let long: String = (0..120).map(|n| char::from(b'a' + n % 26)).collect();
    let mut wide = term(120, 10, &format!("{long}\r\nend"));
    wide.resize(40, 10, None);
    assert!(wide.plain().starts_with(&format!("{}\n{}\n{}\nend\n", &long[..40], &long[40..80], &long[80..])));
    wide.resize(120, 10, None);
    assert_eq!(
        (wide.plain(), wide.screen.cursor.row, wide.screen.cursor.col),
        (format!("{long}\nend\n\n\n\n\n\n\n\n\n"), 1, 3)
    );
    // A row erased from its start, or moved away, is no longer what the row above goes on in:
    // widened, the two do not become one line. And one column is a size like any other.
    let mut parted = term(4, 3, "abcdef\x1b[2;1H\x1b[Kxy");
    parted.resize(8, 3, None);
    assert!(parted.plain() == "abcd\nxy\n\n", "{:?}", parted.plain());
    let mut emptied = term(4, 4, "abcdefghij\x1b[2;1H\x1b[2K");
    emptied.resize(8, 4, None);
    assert!(emptied.plain() == "abcd\n\nij\n\n", "{:?}", emptied.plain());
    let mut moved = term(4, 3, "abcdef\x1b[2;1H\x1b[Lxy");
    moved.resize(8, 3, None);
    assert!(moved.plain() == "abcd\nxy\nef\n", "{:?}", moved.plain());
    let mut thin = term(6, 4, "a\u{4e00}b\u{4e8c}c");
    thin.resize(1, 4, None);
    thin.resize(6, 4, None);
    assert!(thin.lines().2);
    assert_eq!(thin.peek().history.clone() + &thin.lines().0.replace([' ', '\n'], ""), "abc");
    // A line whose first rows are in history, and whose rest is then cleared away, ends there:
    // what is printed next is a line of its own.
    let mut cleared = term(10, 2, "x\r\naaaaaaaaaabbbbb\r\n\x1b[H\x1b[2J$ ls\r\nfile\r\n");
    assert_eq!(cleared.take(0).history, "x\naaaaaaaaaa\n$ ls\n");
    // A line editor draws a long line again row by row: written over, it is one line still.
    let mut drawn = term(5, 2, "abcdefg\x1b[1;5HX\x1b[2;1Hfg");
    drawn.resize(10, 2, None);
    assert!(drawn.plain() == "abcdXfg\n\n", "{:?}", drawn.plain());
    // A saved cursor that waits at a row's end stays there; one in the blank part of a row is
    // kept inside the row and does not wait; the cursor behind the alternate screen comes back
    // to its column; a mark that comes after a resize still finds its letter.
    let mut waits = term(4, 5, "ABCD\x1b7EF");
    waits.resize(2, 5, None);
    waits.feed(b"\x1b8");
    assert_eq!((waits.screen.cursor.row, waits.screen.cursor.col, waits.plain().as_str()), (1, 1, "AB\nCD\nEF\n\n\n"));
    let mut beside = term(20, 3, "ab\x1b[1;15H\x1b7\x1b[3;1H");
    beside.resize(10, 3, None);
    beside.feed(b"\x1b8X");
    assert_eq!(beside.plain(), "ab       X\n\n\n");
    let mut hidden = term(8, 5, "A\x1b[1;8H\x1b[?1049h");
    hidden.resize(3, 5, None);
    hidden.resize(8, 5, None);
    hidden.feed(b"\x1b[?1049l");
    assert_eq!((hidden.screen.cursor.row, hidden.screen.cursor.col), (0, 7));
    let mut later = term(8, 3, "e");
    later.resize(6, 3, None);
    later.feed("\u{301}".as_bytes());
    assert_eq!(later.plain(), "e\u{301}\n\n\n");
    // (Only while the cursor is where the letter left it, as when nothing was resized.)
    let mut away = term(8, 3, "e\x1b[2;1H");
    away.resize(6, 3, None);
    away.feed("\u{301}".as_bytes());
    assert_eq!(away.plain(), "e\n\n\n");
    // A row that ends in coloured blanks stays one row, coloured to its new end; a blank that
    // was given a colour of its own is in `screen.styled`.
    let mut bar = term(8, 3, "\x1b[44m\x1b[K\x1b[m\r\nx");
    bar.resize(4, 3, None);
    assert!(bar.plain() == "\nx\n\n" && bar.peek().history.is_empty());
    assert_eq!(bar.styled().lines().next(), Some("\x1b[0;44m    \x1b[m"));
    assert!(term(4, 1, "\x1b[31m \x1b[m").styled().starts_with("\x1b[0;31m "));
    let mut painted = term(4, 2, "\x1b[41m \x1b[m\r\n");
    painted.resize(5, 2, None);
    assert_eq!(painted.styled(), "\x1b[0;41m \x1b[m\n\n");
    for seed in 0..300 {
        let next = &mut numbers(seed);
        let text = some_text(next);
        let mut term = term(2 + next(60), 1 + next(30), &text);
        let printed = bare(&text.replace("\r\n", "\n"));
        let everything = |term: &Term| lines_of(&(term.peek().history.clone() + &term.lines().0));
        assert_eq!(everything(&term), lines_of(&printed), "seed {seed}: as printed");
        // A saved cursor is put somewhere on the screen, and then the cursor, on text or beside it
        // (not in the last column, where a cell may be the gap a wide character left: no place in the text).
        let place = |term: &Term| term.peek().history.clone() + &term.lines().1;
        term.feed(
            format!("\x1b[{};{}H\x1b7", 1 + next(term.screen.rows()), 1 + next(term.screen.cols() - 1)).as_bytes(),
        );
        let saved_before = place(&term);
        term.feed(format!("\x1b[{};{}H", 1 + next(term.screen.rows()), 1 + next(term.screen.cols() - 1)).as_bytes());
        let (was, at, history) =
            (term.plain(), (term.screen.cursor.row, term.screen.cursor.col), term.peek().history.len());
        let (before, size) = (place(&term), (term.screen.cols(), term.screen.rows()));
        let (mut there, mut quiet) = (true, true);
        for _ in 0..1 + next(4) {
            // (1) Every character printed is in the screen or in history, once and in order; (3) the cursor
            // stays on its character; (4) no character is cut in half.
            let kept = term.peek().history.len();
            term.resize(2 + next(60), 1 + next(30), None);
            assert_eq!(
                everything(&term),
                lines_of(&printed),
                "seed {seed}: at {}x{}",
                term.screen.cols(),
                term.screen.rows()
            );
            assert!(
                term.lines().2,
                "seed {seed}: a character in half at {}x{}",
                term.screen.cols(),
                term.screen.rows()
            );
            // (Unless its own row had to go to history, to make room for text below it: then
            // it is at the top, and on another character from then on.)
            there &= term.screen.cursor.row > 0 || term.peek().history.len() == kept;
            quiet &= term.peek().history.len() == kept;
            if there {
                assert_eq!(
                    place(&term),
                    before,
                    "seed {seed}: the cursor at {}x{}",
                    term.screen.cols(),
                    term.screen.rows()
                );
            }
        }
        // (2) Back at the size it had, with nothing printed between: as it was, if no row went to
        // history on the way (history never gives one back).
        term.resize(size.0, size.1, None);
        if quiet && term.peek().history.len() == history {
            assert_eq!(term.peek().history.len(), history, "seed {seed}: history, back at {size:?}");
            assert_eq!(
                (term.plain(), (term.screen.cursor.row, term.screen.cursor.col)),
                (was, at),
                "seed {seed}: back at {size:?}"
            );
            // The saved cursor too, if its row never left the screen and it was on a character or
            // right after one (in the blank part of a row or on an empty row it is only kept
            // inside the screen).
            term.feed(b"\x1b8");
            let kept = !quiet || place(&term) == saved_before || saved_before.ends_with([' ', '\n']);
            assert!(kept, "seed {seed}: the saved cursor");
        }
    }
}

#[test]
fn a_resize_cuts_the_alternate_screen_and_a_size_no_terminal_has_is_the_nearest_it_may_have() {
    for seed in 0..100 {
        let next = &mut numbers(seed);
        let text = some_text(next);
        let mut term = term(2 + next(60), 1 + next(30), &text);
        let everything = |term: &Term| lines_of(&(term.peek().history.clone() + &term.lines().0));
        let main = everything(&term);
        term.feed(format!("\x1b[?1049h\x1b[H{}", some_text(next).replace('a', "ALT")).as_bytes());
        for _ in 0..1 + next(4) {
            // (4) No character is cut in half on either screen, and the alternate one's rows stay rows.
            term.resize(2 + next(60), 1 + next(30), None);
            assert!(term.lines().2, "seed {seed}");
        }
        // (5) Leaving the alternate screen gives the main one back at the new size, with all its text;
        // nothing of the alternate screen went to history.
        term.feed(b"\x1b[?1049l");
        assert_eq!(everything(&term), main, "seed {seed}: at {}x{}", term.screen.cols(), term.screen.rows());
        assert!(!term.peek().history.contains("ALT") && term.plain().lines().count() == term.screen.rows());
        // (6) A size no terminal may have is the nearest one it may, as for a new terminal: none is refused.
        for (cols, rows) in [(0, 5), (5, 0), (501, 5), (5, 501)] {
            term.resize(cols, rows, None);
            assert_eq!((term.screen.cols(), term.screen.rows()), (cols.clamp(1, 500), rows.clamp(1, 500)));
        }
        assert!(term.peek().refused.is_empty() && term.lines().2, "seed {seed}");
    }
}

#[test]
fn the_words_of_how_input_is_sent_read_back_and_wrapped_rows_and_lines_gone_are_told() {
    let mut term = Term::new(12, 4);
    term.feed("\x1b[?1h\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[4 q\x1b[31m漢x\x1b[m e\u{301}\x1b[2;3H".as_bytes());
    assert_eq!(term.words(), "appcursor paste mousesgr mouse1002");
    let mut back = Term::new(12, 4);
    assert_eq!(crate::Modes::parse(&term.words()), term.screen.modes());
    // Of the mouse reports, the first of 9, 1000, 1002, 1003, whatever their order, spelled as written; the first keys.
    let modes = crate::Modes::parse("mouse1003 mouse+9 mouse1000 keysx keys5 keys7 mouse09 focus");
    assert_eq!((modes.mouse, modes.keys, modes.focus), (crate::MouseMode::Normal, 5, true));
    let modes = crate::Modes::parse("mouse1002 mouse9 mouse0 mouse 1000 paste");
    assert_eq!((modes.mouse, modes.keys, modes.focus, modes.paste), (crate::MouseMode::X10, 0, false, true));
    // The styled rows, fed row by row, are the same screen.
    for (row, line) in term.styled().lines().enumerate() {
        back.feed(format!("\x1b[{};1H{line}", row + 1).as_bytes());
    }
    assert_eq!((back.plain(), back.styled()), (term.plain(), term.styled()));
    // Which rows go on from the row above is what the plain text cannot say; and how many
    // whole lines have gone into history numbers the line the first row is of.
    let mut long = crate::tests::term(4, 3, "abcdefghij\r\nk");
    assert_eq!((long.plain().as_str(), long.wraps().as_str(), long.tail.lines), ("efgh\nij\nk\n", "0 1", 0));
    long.feed(b"\r\nl\r\nm");
    assert_eq!((long.plain().as_str(), long.wraps().as_str(), long.tail.lines), ("k\nl\nm\n", "", 1));
    // Rows a resize sent to history stay there: a resize never takes them back.
    let mut back = crate::tests::term(4, 4, "abcdefgh\r\nx\r\ny");
    back.resize(4, 2, None);
    assert!((back.plain().as_str(), back.tail.lines) == ("x\ny\n", 1));
    back.resize(4, 4, None);
    assert!((back.plain().as_str(), back.tail.lines) == ("x\ny\n\n\n", 1));
    // The form of the mouse's reports is told whether or not any report is on.
    let term = crate::tests::term(20, 2, "\x1b[?1002h\x1b[?1002$p\x1b[?1000$p\x1b[?1006$p");
    assert_eq!(String::from_utf8_lossy(&term.peek().reply), "\x1b[?1002;1$y\x1b[?1000;2$y\x1b[?1006;2$y");
    assert_eq!(crate::tests::term(20, 2, "\x1b[?1006h").words(), "mousesgr");
    // A clipboard's padding must be the padding of its length, and a number too large is no keyboard flags.
    // (What is left over of the last character must be nothing, and no more is read than the bound.)
    let base64_decode = |text: &str| crate::base64::decode_base64(text.as_bytes(), 3).ok();
    assert_eq!(
        (base64_decode("b2xk"), base64_decode("AA=="), base64_decode("AA")),
        (Some(b"old".to_vec()), Some(vec![0]), Some(vec![0]))
    );
    assert_eq!((base64_decode("AA="), base64_decode("AB=="), base64_decode("b2xk=")), (None, None, None));
    assert_eq!((base64_decode("AB"), base64_decode("AAB"), base64_decode("b2xkb2xk")), (None, None, None));
    let mut flags = Term::new(4, 1);
    flags.feed(b"\x1b[=65536u\x1b[?u\x1b[=65535u\x1b[?u");
    assert_eq!(flags.take(0).reply, b"\x1b[?0u\x1b[?31u");
    // A row that goes on in the next keeps the blank at its end, in both screens; when what a
    // line of history went on in is erased, history's line ends there and then, and the screen's
    // first row is the next line, and not listed.
    assert_eq!(crate::tests::term(5, 2, "abc  DEF").styled(), "abc  \nDEF\n");
    let mut spaced = crate::tests::term(3, 2, "ab cd");
    assert_eq!((spaced.plain().as_str(), spaced.wraps().as_str()), ("ab \ncd\n", "1"));
    spaced.feed(b"efg\x1b[1;1H\x1b[2KXYZ");
    assert_eq!((spaced.take(0).history.as_str(), spaced.plain().as_str()), ("ab \n", "XYZ\nfg\n"));
    assert_eq!((spaced.wraps().as_str(), spaced.top()), ("", 1));
}

#[test]
fn a_resize_under_the_alternate_screen_keeps_the_main_screens_lines() {
    // Blank rows are kept down to the saved cursor's row, the one that will come back: the row
    // under the last line with a cursor saved there (1049), no blank row with none saved (1047).
    for (mode, kept) in [(1049, "l1\nl2\nl3\nl4\nl5\n\n"), (1047, "l1\nl2\nl3\nl4\nl5\n")] {
        let mut term = term(10, 8, &format!("l1\r\nl2\r\nl3\r\nl4\r\nl5\r\n\x1b[?{mode}h"));
        term.resize(10, 3, None);
        term.feed(format!("\x1b[?{mode}l").as_bytes());
        assert_eq!(term.peek().history.clone() + &term.plain(), kept, "{mode}");
    }
    // A row with text below the cursor is kept as well: rows leave by the top, into history.
    let mut below = Term::new(10, 6);
    below.feed(b"TOP\x1b[5;1HBOTTOM\x1b[1;1H\x1b[?1049h");
    below.resize(10, 3, None);
    below.feed(b"\x1b[?1049l");
    assert!((below.peek().history.clone() + &below.plain()).contains("TOP") && below.plain().contains("BOTTOM"));
}

#[test]
fn text_is_cut_into_characters_exactly_as_unicodes_own_test_file_says() {
    for line in include_str!("../tests/GraphemeBreakTest.txt").lines() {
        let Some((case, _)) = line.split_once('#').filter(|(case, _)| !case.trim().is_empty()) else { continue };
        // "÷ 0020 × 0308 ÷": the mark before a character says whether it joins the one before.
        let mut joiner = crate::width::Joiner::default();
        let mut words = case.split_whitespace();
        while let (Some(mark), Some(code)) = (words.next(), words.next()) {
            let c = char::from_u32(u32::from_str_radix(code, 16).unwrap()).unwrap();
            assert_eq!(joiner.joins(c), mark == "×", "{line}");
        }
    }
}

#[test]
fn a_character_takes_the_columns_the_width_rule_gives_it_and_one_cell() {
    let named = [
        ("a flag", "\u{1f1ef}\u{1f1f5}", 2),
        ("a family", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 2),
        ("a skin tone", "\u{1f44d}\u{1f3fd}", 2),
        ("Hangul from jamo", "\u{1100}\u{1161}\u{11a8}", 2),
        ("a Devanagari conjunct", "\u{915}\u{94d}\u{937}", 2),
        ("a letter with a mark that takes room", "\u{915}\u{93e}", 2),
        ("an emoji asked for as text", "\u{1f600}\u{fe0e}", 2),
        ("a heart asked for as a picture", "\u{2764}\u{fe0f}", 2),
        ("a keycap", "1\u{fe0f}\u{20e3}", 2),
        ("three marks", "e\u{301}\u{302}\u{303}", 1),
        ("an ambiguous one", "\u{a7}", 1),
        ("a joiner after a letter", "x\u{200d}", 1),
    ];
    for (name, text, columns) in named {
        // In `screen`: the text whole, and the next character right after its columns.
        let first = term(12, 2, &format!("a{text}|"));
        assert_eq!((first.plain(), first.screen.cursor.col), (format!("a{text}|\n\n"), columns + 2), "{name}");
        assert_eq!(first.screen.cell_at(0, 1).map(|cell| cell.width == Width::Two), Some(columns == 2), "{name}");
        // Through `screen.styled`, read back: the same cells.
        let mut second = Term::new(12, 2);
        second.feed(first.styled().lines().next().unwrap().as_bytes());
        assert_eq!((second.plain(), second.screen.cursor.col), (first.plain(), first.screen.cursor.col), "{name}");
        // At a row's end it wraps whole, a joiner at the very end too.
        let end = term(4, 2, &format!("abc{text}|"));
        let wrapped = if columns == 2 { format!("abc\n{text}|\n") } else { format!("abc{text}\n|\n") };
        assert_eq!(end.plain(), wrapped, "{name}");
    }
    // Characters put side by side stay two when read back; one that is too long loses its end, and says so.
    let apart = term(8, 1, "\u{1f1ef}\x1b[1;2H\u{1f1f5}\x1b[1;5H\u{915}\u{94d}\x1b[1;6H\u{937}");
    let mut back = Term::new(8, 1);
    back.feed(apart.styled().lines().next().unwrap().as_bytes());
    assert_eq!(
        (0..8).map(|x| back.screen.cell_at(0, x)).collect::<Vec<_>>(),
        (0..8).map(|x| apart.screen.cell_at(0, x)).collect::<Vec<_>>()
    );
    let mut long = term(8, 1, &format!("e{}", "\u{301}".repeat(70)));
    assert_eq!(long.plain().chars().count(), 1 + 63 + 1);
    assert_eq!(long.take(0).refused.len(), 1);
    // What joins a character that found no room goes with it, and joins nothing else.
    assert_eq!(term(1, 2, "A\u{754c}\u{301}").plain(), "A\n\n");
    assert_eq!(term(4, 2, "\x1b[?7lABC\u{1f468}\u{200d}\u{1f469}").plain(), "ABC\n\n");
    // One that grows wide: in insert mode it puts in a second column; at a row's end it wraps
    // whole and leaves the cell it was in as it found it.
    assert_eq!(term(8, 2, "ABCD\r\x1b[4h\u{2764}\u{fe0f}").plain(), "\u{2764}\u{fe0f}ABCD\n\n");
    assert_eq!(term(4, 2, "abcd\x1b[1;4H\u{2764}\u{fe0f}").plain(), "abcd\n\u{2764}\u{fe0f}\n");
    // Text goes on while the cursor is where the last character left it and that character is
    // still there: a change of style, a title, a sequence that came to nothing or DEL between a
    // letter and its accent, or inside a family, moves nothing (a highlighter colours a letter
    // and not its accent). After a move or an erase a mark has no character.
    for between in ["\x7f", "\u{9b}", "\x1b[1?m", "\x1b[31m", "\x1b]2;title\x07", "\x1b[?25l", "\x07"] {
        assert_eq!(term(4, 1, &format!("a{between}\u{301}")).plain(), "a\u{301}\n", "{between:?}");
        assert_eq!(term(8, 1, &format!("\u{1f468}\u{200d}{between}\u{1f469}|")).screen.cursor.col, 3, "{between:?}");
    }
    assert_eq!(term(4, 1, "a\r\x1b[C\u{301}").plain(), "a\u{301}\n");
    assert_eq!(term(4, 1, "a\x1b[C\u{301}").plain(), "a\n");
    assert_eq!(term(4, 1, "a\x08\x1b[X\x1b[C\u{301}|").plain(), " |\n");
    // A blank joined to the character before it (a mark that goes before its letter) is part of
    // that character at a row's end too: the plain screen and the styled one have the same text.
    let joined = term(8, 1, "a\u{600} ");
    assert_eq!((joined.plain().as_str(), bare(&joined.styled()).as_str()), ("a\u{600} \n", "a\u{600} \n"));
    // A wide mark (a voiced mark of kana) takes no column.
    assert_eq!(term(8, 1, "\u{304b}\u{3099}|").screen.cursor.col, 3);
    // REP's copies are each a character.
    assert_eq!(term(12, 1, "\u{1100}\x1b[3b|").screen.cursor.col, 9);
    // A mark every terminal gives a column has one here (a halfwidth voiced mark; a skin tone alone).
    assert_eq!((term(8, 1, "\u{ff76}\u{ff9e}|").screen.cursor.col, term(8, 1, "\u{1f3fd}|").screen.cursor.col), (3, 3));
    // A program that asks is told clusters are always on.
    assert_eq!(term(8, 1, "\x1b[?2027$p").take(0).reply, b"\x1b[?2027;3$y");
}

#[test]
fn a_mark_joins_its_letter_when_a_scroll_above_parts_its_row() {
    // The letter and the cursor stay put while a scroll above changes whether its row goes on
    // from the one above it: the mark is still the letter's (UAX #29, xterm).
    let scrolled = term(4, 3, "abcdefghijk\x1b[1;2r\x1b[3;1Hi\x1b[S\u{301}");
    assert_eq!(scrolled.plain(), "efgh\n\ni\u{301}jk\n");
    assert_eq!(term(4, 3, "a\x1b[1;2r\x1b[3;1Ha\x1b[T\u{301}").plain(), "\na\na\u{301}\n");
    // A scroll past the cursor moves the letter away: an equal cell it brings in is not the letter.
    assert_eq!(term(4, 3, "abcdefghijk\x1b[2;3r\x1b[2;1Hi\x1b[S\u{301}").plain(), "abcd\nijk\n\n");
    assert_eq!(term(4, 3, "abcda\x1b[Ha\x1b[S\u{301}").plain(), "a\n\n\n");
    assert_eq!(term(4, 3, "a\r\na\x1b[Ha\x1b[S\u{301}").plain(), "a\n\n\n");
    assert_eq!(term(4, 3, "a\x1b[2Ha\x1b[T\u{301}").plain(), "\na\na\n");
    for scroll in ["\n", "\x1bD", "\x1bM"] {
        let at = if scroll == "\x1bM" { "\x1b[H" } else { "\x1b[3H" };
        assert_eq!(term(4, 3, &format!("{at} {scroll}\u{301}")).plain(), "\n\n\n", "{scroll:?}");
    }
    // A move away and back leaves the cursor where the letter left it: the mark is its too, as before.
    assert_eq!(term(8, 2, "i\x1b[C\x1b[D\u{301}").plain(), "i\u{301}\n\n");
    // But not once its cell was moved or written while the cursor was away: by a scroll (S, T, IL,
    // DL) over its row, an insert or delete in its row at or before it, or an erase of it.
    assert_eq!(term(4, 3, "\x1b[1;2ra\x1b[2Ha\x1b[3H\x1b[T\x1b[2;2H\u{301}").plain(), "\na\n\n");
    assert_eq!(term(4, 3, "a\x1b[2Ha\x1b[H\x1b[L\x1b[2;2H\u{301}").plain(), "\na\na\n");
    assert_eq!(term(4, 3, "abcdefghijk\x1b[2;3r\x1b[2;1Hi\x1b[H\x1b[S\x1b[2;2H\u{301}").plain(), "abcd\nijk\n\n");
    assert_eq!(term(4, 3, "abcdefghijk\x1b[2;3r\x1b[2;1Hi\x1b[M\x1b[C\u{301}").plain(), "abcd\nijk\n\n");
    // (CSI @ at column 0 moves the first b into the second's cell, CSI 2P the b at column 2 into the
    // first's: " bb" and "b", the mark dropped.)
    assert_eq!(term(8, 1, "bb\x1b[D\x1b[D\x1b[@\x1b[C\x1b[C\u{301}").plain(), " bb\n");
    assert_eq!(term(8, 1, "\x1b[3Gb\x1b[Hb\x1b[D\x1b[2P\x1b[C\u{301}").plain(), "b\n");
    assert_eq!(term(4, 1, " \x1b[1K\u{301}").plain(), "\n");
    // CSI @ on the second half of a wide letter blanks the whole of it: the mark has nothing to join.
    assert_eq!(term(8, 1, "漢\x1b[D\x1b[@\x1b[C\u{301}").plain(), "\n");
    // (Asked for again, the alternate screen is cleared where the cursor stays.)
    assert_eq!(term(4, 1, "\x1b[?1049h \x1b[?1049h\u{301}").plain(), "\n");
    // An emoji that U+FE0F widens at the row's end scrolls up with its own wrap: it is still the letter.
    for insert in ["", "\x1b[4h"] {
        assert_eq!(term(4, 1, &format!("{insert}abc\u{2764}\u{fe0f}\u{301}")).plain(), "\u{2764}\u{fe0f}\u{301}\n");
    }
}

#[test]
fn what_a_rows_line_is_belongs_to_the_row_and_no_cell_looks_so() {
    // A wide character with no room at the row's end leaves a gap there and goes on in the next row.
    let mut term = term(5, 3, "\x1b[44mabcd日e");
    assert_eq!((term.wraps().as_str(), term.screen.buffer().grid[0].gap()), ("1", true));
    assert!(
        term.screen
            .buffer()
            .grid
            .iter()
            .flat_map(|row| row.cells())
            .all(|cell| cell.style.visual() == Style { bg: cell.style.bg, ..Style::default() })
    );
    // Written over, the gap is text; the first cell keeps its row going on; erased, it does not.
    term.feed(b"\x1b[1;5HX\x1b[2;1HY");
    assert_eq!((term.screen.buffer().grid[0].gap(), term.wraps().as_str()), (false, "1"));
    term.feed(b"\x1b[2;1H\x1b[X");
    assert_eq!(term.wraps(), "");
}

#[test]
fn a_gap_left_inside_a_widened_row_is_one_again_when_the_row_is_as_narrow_as_it_was() {
    // (On the alternate screen, which is cut and padded where it is, not wrapped anew.)
    let mut term = term(4, 2, "\x1b[?1049habc日");
    term.resize(8, 2, None);
    assert!(!term.screen.buffer().grid[0].gap());
    // Another gap at the wider width does not take its place.
    term.feed("\x1b[1;5Hdef日".as_bytes());
    term.resize(4, 2, None);
    assert_eq!((term.screen.buffer().grid[0].gap(), term.plain().as_str()), (true, "abc\n日\n"));
    // Written over while the row was wider, it is no gap.
    term.resize(8, 2, None);
    term.feed(b"\x1b[1;4HX");
    term.resize(4, 2, None);
    assert!(!term.screen.buffer().grid[0].gap());
}

#[test]
fn a_screen_read_from_nothing_is_one_blank_cell_with_the_cursor_shown() {
    let screen = files::Shown::read("", 0, "0 0 shown 0", "");
    assert_eq!(
        (screen.cell_at(1, 0).is_none(), screen.cell_at(0, 1).is_none(), screen.cursor, screen.shape.number()),
        (true, true, Some((0, 0)), 0)
    );
    assert!(screen.cell_at(0, 0).is_some_and(|cell| cell.text == " "));
}

#[test]
fn a_row_that_goes_on_from_the_one_above_still_does_when_characters_are_put_in_or_taken_out_at_its_start() {
    // (Each with the line's text after it; a wide character first in the row is taken out whole.)
    let cases = [
        ("\x1b[P", "aaaaaaaaaabcde", "bcde"),
        ("\x1b[@", "aaaaaaaaaa abcde", " abcde"),
        ("\x1b[2@\x1b[2P", "aaaaaaaaaaabcde", "abcde"),
        ("\x1b[99@", "aaaaaaaaaa", ""),
        ("\x1b[99P", "aaaaaaaaaa", ""),
    ];
    for (edit, line, row) in cases {
        let term = term(10, 3, &format!("aaaaaaaaaaabcde\x1b[2;1H{edit}"));
        assert_eq!((term.wraps().as_str(), term.lines().0.trim_end()), ("1", line), "{edit:?}");
        assert_eq!(term.plain().lines().nth(1), Some(row), "{edit:?}");
    }
    let wide = term(10, 3, "aaaaaaaaaa日bc\x1b[2;1H\x1b[P");
    assert_eq!((wide.wraps().as_str(), wide.plain().as_str(), wide.lines().2), ("1", "aaaaaaaaaa\n bc\n\n", true));
    // Not at its start, nothing of the row's first cell moves; and an erased row goes on no more.
    let erased = term(10, 3, "aaaaaaaaaaabcde\x1b[2;2H\x1b[P\x1b[@\x1b[2K");
    assert_eq!(erased.wraps(), "");
}

#[test]
fn in_insert_mode_a_character_that_wraps_is_put_in_before_what_is_on_the_next_row_however_it_came_to_be_wide() {
    // (An emoji wide from the start, and one that U+FE0F widens in the row's last column.)
    for emoji in ["\u{1f600}", "\u{2764}\u{fe0f}"] {
        let term = term(8, 2, &format!("\x1b[2;1HAB\x1b[1;8H\x1b[4h{emoji}"));
        assert_eq!(term.plain(), format!("       \n{emoji}AB\n"), "{emoji}");
    }
}

#[test]
fn a_row_shortened_keeps_no_sign_of_where_its_end_was() {
    // A wide character with no room leaves the row's last cell as no text. With a character taken
    // out at the row's start (CSI P) that cell is no longer the last: put back at the end (CSI @),
    // it is a blank like any other.
    let term = term(8, 3, "aaaaaaa\u{65e5}\x1b[1;1H\x1b[P\x1b[@");
    assert_eq!(term.lines().0.trim_end(), " aaaaaa \u{65e5}");
}

#[test]
fn a_row_that_goes_on_from_the_one_above_still_does_when_a_character_is_printed_into_its_start_in_insert_mode() {
    // (CSI 4 h: what is printed pushes the rest of the row along, as CSI @ does before a character is written.)
    let narrow = term(10, 3, "aaaaaaaaaaabcde\x1b[2;1H\x1b[4hX");
    assert_eq!((narrow.wraps().as_str(), narrow.lines().0.trim_end()), ("1", "aaaaaaaaaaXabcde"));
    let wide = term(10, 3, "aaaaaaaaaaabcde\x1b[2;1H\x1b[4h日");
    assert_eq!((wide.wraps().as_str(), wide.lines().0.trim_end()), ("1", "aaaaaaaaaa日abcde"));
    // No later cell says so in its place: a character taken out at the row's start brings no second mark back.
    let twice = term(10, 3, "aaaaaaaaaaabcde\x1b[2;1H\x1b[4hXY\x1b[2;2H\x1b[4lZ\x1b[2;1H\x1b[2P");
    assert_eq!((twice.wraps().as_str(), twice.lines().0.trim_end()), ("1", "aaaaaaaaaaabcde"));
    // A shell's mark in that row is on the same line still.
    let marked = term(10, 3, "aaaaaaaaaaabc\x1b]133;B\x07de\x1b[2;1H\x1b[4hX");
    assert!(marked.marks_text().starts_with("0 "), "{}", marked.marks_text());
}

#[test]
fn a_mark_scrolled_off_the_bottom_of_the_scroll_region_is_at_the_end_of_its_last_row_as_any_mark_there() {
    // (ESC M on the first row scrolls the rows down: the row of the prompt's mark leaves at the bottom.)
    let pushed = "x\r\ny\r\n\x1b]133;A\x07z\x1b[H\x1bM\x1b[3;1H";
    let marks = |then: &str| term(8, 3, &format!("{pushed}{then}")).marks_text();
    assert_eq!(marks(""), "2 8 prompt\n");
    // The row erased takes the mark to its start, and one erased from the cursor on to the cursor.
    assert_eq!((marks("\x1b[2K"), marks("\x1b[3G\x1b[K")), ("2 0 prompt\n".into(), "2 2 prompt\n".into()));
    // Characters put in before it leave it at the row's end, and ones taken out take it along.
    assert_eq!(
        (marks("\x1b[@"), marks("\x1b[3@"), marks("\x1b[2P")),
        ("2 8 prompt\n".into(), "2 8 prompt\n".into(), "2 6 prompt\n".into())
    );
}

#[test]
fn the_test_pattern_leaves_the_shells_marks_at_the_screens_start() {
    // (ESC # 8 writes over the whole screen, as CSI 2 J erases it: what the marks marked is gone. CSI J from
    // the screen's first cell, which many a `clear` sends, and CSI 1 J up to its last erase it whole too.)
    for whole in ["\x1b#8", "\x1b[2J", "\x1b[H\x1b[J", "\x1b[99;99H\x1b[1J"] {
        let mut marked = term(10, 4, "one\r\n\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07out\r\n");
        assert_eq!(marked.marks_text(), "1 0 prompt\n1 2 command\n2 0 output\n");
        marked.feed(whole.as_bytes());
        assert_eq!(marked.marks_text(), "0 0 prompt\n0 0 command\n0 0 output\n", "{whole:?}");
        // On the alternate screen it is that screen's alone: the main one's marks are as they were.
        let mut under = term(4, 4, "a\r\nb\r\n\x1b]133;A\x07c\r\nd");
        under.resize(4, 2, None);
        let marks = under.marks_text();
        under.feed(format!("\x1b[?1049h{whole}").as_bytes());
        assert!(under.marks_text() == marks && marks == "2 0 prompt\n", "{whole:?}");
    }
}

#[test]
fn erasing_half_a_wide_character_erases_it_whole_for_the_marks_too() {
    // (Both cells of the character are blanked: the mark after it is on what was erased, as its cells are.)
    let term = term(8, 3, "\x1b]133;C\x07日\x1b]133;D\x07x\x1b[1;2H\x1b[X");
    assert_eq!((term.plain().as_str(), term.marks_text().as_str()), ("  x\n\n\n", "0 0 output\n0 0 end\n"));
    // And from the other side: erased up to its first cell, the mark right after its second is at the start.
    let term = self::term(8, 3, "ab日\x1b]133;D\x07x\x1b[1;3H\x1b[1K");
    assert_eq!((term.plain().as_str(), term.marks_text().as_str()), ("    x\n\n\n", "0 0 end\n"));
}

#[test]
fn text_that_wraps_on_the_last_row_below_the_scroll_region_stays_there_and_joins_no_other_line() {
    // (As in xterm: nothing scrolls and the cursor stays on that row, which is the line it was.)
    let term = term(4, 3, "\x1b[1;2r\x1b[2;1HUP\x1b[3;1HabcdE");
    let cursor = term.shown().cursor;
    assert_eq!((term.plain().as_str(), term.wraps().as_str(), cursor.row, cursor.col), ("\nUP\nEbcd\n", "", 2, 1));
    assert_eq!(term.lines().0, "\nUP\nEbcd\n");
}

#[test]
fn a_sequence_with_an_intermediate_byte_too_many_is_none_of_the_ones_known() {
    let mut term = term(4, 2, "A\x1b##8");
    assert_eq!(term.plain(), "A\n\n");
    term.feed(b"\x1b[?25$$p\x1b[2 !q\x1b[!!p");
    assert!(term.peek().reply.is_empty() && term.shown().cursor_shape().number() == 0);
    // (With one, each is what it was.)
    term.feed(b"\x1b[?25$p\x1b[2 q\x1b#8");
    assert_eq!((term.peek().reply.as_slice(), term.shown().cursor_shape().number()), (&b"\x1b[?25;1$y"[..], 2));
    assert_eq!(term.plain(), "EEEE\nEEEE\n");
}

#[test]
fn a_styled_row_longer_than_the_widest_pane_is_cut_off_as_at_any_width() {
    for cols in [3, 499, 500, 9999, usize::MAX] {
        let wide = cols.min(500);
        let screen = files::Shown::read(&format!("{}Z\n", "a".repeat(wide)), cols, "", "");
        assert_eq!(screen.cell_at(0, wide - 1).map(|cell| cell.text), Some("a"), "{cols}");
        assert_eq!(screen.cell_at(0, wide), None, "{cols}");
    }
}

#[test]
fn a_mark_goes_with_its_cell_when_a_character_is_printed_before_it_in_insert_mode() {
    // (As CSI @ moves it. One printed at the mark itself is after it, as with insert mode off.)
    assert_eq!(term(8, 2, "ab\x1b]133;B\x07cd\r\x1b[4hX").marks_text(), "0 3 command\n");
    assert_eq!(term(8, 2, "ab\x1b]133;B\x07cd\r\x1b[4h日").marks_text(), "0 5 command\n");
    assert_eq!(term(8, 2, "ab\x1b]133;B\x07cd\x1b[1;3H\x1b[4hX").marks_text(), "0 2 command\n");
    // (And when what comes next makes that character a column wider.)
    assert_eq!(term(8, 2, "ab\x1b]133;B\x07cd\r\x1b[4h\u{2764}\u{fe0f}").marks_text(), "0 8 command\n");
}

#[test]
fn a_wrap_that_waits_on_the_alternate_screen_is_done_after_a_resize_that_keeps_the_width() {
    let mut term = term(4, 3, "\x1b[?1049hABCD");
    term.resize(4, 4, None);
    term.feed(b"E");
    let ch = |row, col| term.screen.cell_at(row, col).map(|cell| cell.text);
    assert_eq!((ch(0, 3), ch(1, 0)), (Some("D"), Some("E")));
}

#[test]
fn a_wrap_that_waits_on_the_alternate_screen_is_forgotten_when_its_row_is_cut() {
    let mut term = term(4, 3, "\x1b[?1049hTOP\r\nMID\r\nABCD");
    term.resize(4, 2, None);
    term.feed(b"E");
    let row =
        |row: usize| (0..4).filter_map(|col| term.screen.cell_at(row, col)).map(|cell| cell.text).collect::<String>();
    assert_eq!((row(0).as_str(), row(1).as_str()), ("TOP ", "MIDE"));
}

#[test]
fn the_keypad_mode_is_decnkm_whichever_way_it_is_set() {
    // `ESC =` and `CSI ? 66 h` set one mode, DECNKM (DEC STD 070 5-191); `ESC >` and `CSI ? 66 l` reset it.
    let mut term = term(8, 1, "\x1b=\x1b[?66$p\x1b[?66l\x1b[?66$p");
    assert_eq!(term.take(0).reply, b"\x1b[?66;1$y\x1b[?66;2$y");
    term.feed(b"\x1b[?66h");
    assert_eq!(term.words(), "keypad");
    term.feed(b"\x1b>\x1b[?66$p\x1b=\x1b[?66$p");
    assert_eq!(term.take(0).reply, b"\x1b[?66;2$y\x1b[?66;1$y");
}

#[test]
fn the_private_modes_programs_ask_about_are_answered_as_fux_vt_keeps_them() {
    // nvim, lazygit, fish and Claude Code ask these: a mode fux-vt has is reset (2), grapheme
    // clusters are set for good (3), and one it lacks is unknown (0), so no program turns it on.
    let asked = term(
        8,
        1,
        "\x1b[?2026$p\x1b[?2027$p\x1b[?2031$p\x1b[?2048$p\x1b[?1004$p\x1b[?2004$p\x1b[?1000$p\x1b[?1006$p\x1b[?1016$p\x1b[?12$p\x1b[?69$p",
    );
    let told = "\x1b[?2026;2$y\x1b[?2027;3$y\x1b[?2031;2$y\x1b[?2048;2$y\x1b[?1004;2$y\x1b[?2004;2$y\x1b[?1000;2$y\x1b[?1006;2$y\x1b[?1016;0$y\x1b[?12;0$y\x1b[?69;2$y";
    assert_eq!(String::from_utf8_lossy(&asked.peek().reply), told);
}

#[test]
fn a_program_that_sets_mode_2048_is_told_its_size_at_once_and_after_each_resize_that_changes_it() {
    // In rows and columns, then in pixels of the cell told: of none, 0 and 0, and `CSI 14 t` and `16 t` are not answered.
    let mut term = term(8, 2, "\x1b[?2048h\x1b[?2048$p\x1b[14t\x1b[16t\x1b[18t");
    assert_eq!(term.take(0).reply, b"\x1b[48;2;8;0;0t\x1b[?2048;1$y\x1b[8;2;8t");
    let cell = Some(CellPx { w: 10, h: 20 });
    // A cell told with resize (also of the same size) is told in-band and answered at once.
    term.resize(8, 2, cell);
    term.feed(b"\x1b[14t\x1b[16t");
    assert_eq!(term.take(0).reply, b"\x1b[48;2;8;40;80t\x1b[4;40;80t\x1b[6;20;10t");
    term.resize(10, 3, cell);
    term.resize(10, 3, cell);
    assert_eq!(term.take(0).reply, b"\x1b[48;3;10;60;100t", "one report, none for the same size");
    // DECSTR leaves it; `l` and a full reset end it.
    term.feed(b"\x1b[!p");
    term.resize(9, 3, cell);
    assert_eq!(term.take(0).reply, b"\x1b[48;3;9;60;90t");
    term.feed(b"\x1b[?2048l\x1b[?2048$p");
    term.resize(8, 3, cell);
    assert_eq!(term.take(0).reply, b"\x1b[?2048;2$y");
    term.feed(b"\x1b[?2048h\x1bc\x1b[?2048$p");
    term.resize(9, 3, cell);
    assert_eq!(term.take(0).reply, b"\x1b[48;3;8;60;80t\x1b[?2048;2$y");
    // The largest cell is told whole, as `CSI 14 t` is.
    term.resize(9, 3, Some(CellPx { w: u16::MAX, h: u16::MAX }));
    term.feed(b"\x1b[?2048h\x1b[14t");
    let (height, width) = (3 * 65535, 9 * 65535);
    assert_eq!(
        String::from_utf8_lossy(&term.take(0).reply),
        format!("\x1b[48;3;9;{height};{width}t\x1b[4;{height};{width}t")
    );
    // A cell no longer known is cleared: pixels 0 again, and no answer; a repeat sends none.
    term.resize(9, 3, None);
    term.resize(9, 3, None);
    term.feed(b"\x1b[14t\x1b[16t");
    assert_eq!(term.take(0).reply, b"\x1b[48;3;9;0;0t");
}

#[test]
fn a_colour_question_is_answered_with_the_programs_else_the_outer_terminals_else_xterms_else_not() {
    let answers = |term: &mut Term, asks: &str| {
        term.feed(asks.as_bytes());
        String::from_utf8(term.take(0).reply).unwrap()
    };
    let told = Colours {
        foreground: Some([0, 0, 0]),
        background: Some([0xff, 0xff, 0xf0]),
        palette: std::array::from_fn(|n| (n != 3).then_some([n as u8; 3])),
    };
    let mut term = Term::new(8, 2);
    // Nothing told: the first sixteen and the defaults are not answered; past them, xterm's cube and greys.
    let asks = "\x1b]10;?\x07\x1b]11;?\x1b\\\x1b]4;1;?;16;?;17;?;196;?;231;?;232;?;255;?;256;?;x;?\x1b\\";
    let xterm = ["16;rgb:0000/0000/0000", "17;rgb:0000/0000/5f5f", "196;rgb:ffff/0000/0000", "231;rgb:ffff/ffff/ffff"];
    let greys = ["232;rgb:0808/0808/0808", "255;rgb:eeee/eeee/eeee"];
    let xterm: String = xterm.iter().chain(&greys).map(|told| format!("\x1b]4;{told}\x1b\\")).collect();
    assert_eq!(answers(&mut term, asks), xterm);
    assert_eq!(answers(&mut term, "\x1b[?996n\x1b[?2031$p"), "\x1b[?2031;2$y", "no theme while none is known");
    // Told: the outer terminal's, each pair in one OSC 4 answered, with the question's end (BEL or ST).
    term.tell_colours(told);
    let asks = "\x1b]10;?\x07\x1b]11;?\x1b\\\x1b]4;1;?;3;?;16;?\x07";
    let outer = "\x1b]10;rgb:0000/0000/0000\x07\x1b]11;rgb:ffff/ffff/f0f0\x1b\\\x1b]4;1;rgb:0101/0101/0101\x07";
    assert_eq!(answers(&mut term, asks), format!("{outer}\x1b]4;16;rgb:0000/0000/0000\x07"));
    // The program's own wins, and given back (104, 110, 111) the outer terminal's is answered again.
    let set = "\x1b]10;#123456\x07\x1b]11;#000000\x07\x1b]4;1;#abcdef;16;#010203\x07";
    let mine = "\x1b]10;rgb:1212/3434/5656\x07\x1b]11;rgb:0000/0000/0000\x07\x1b]4;1;rgb:abab/cdcd/efef\x07";
    assert_eq!(
        answers(&mut term, &format!("{set}\x1b]10;?\x07\x1b]11;?\x07\x1b]4;1;?;16;?\x07")),
        format!("{mine}\x1b]4;16;rgb:0101/0202/0303\x07")
    );
    assert_eq!(
        answers(&mut term, "\x1b]110\x07\x1b]111\x07\x1b]104\x07\x1b]10;?\x07\x1b]11;?\x1b\\\x1b]4;1;?;3;?;16;?\x07"),
        format!("{outer}\x1b]4;16;rgb:0000/0000/0000\x07")
    );
    // The theme (2031) is the background's luminance: light (2) here, dark (1) under a program's black.
    assert_eq!(answers(&mut term, "\x1b[?996n\x1b]11;#000000\x07\x1b[?996n\x1b]111\x07"), "\x1b[?997;2n\x1b[?997;1n");
    // Reported unasked only with 2031 set, and only when the class turns: not for another light
    // background, nor for the outer terminal's when the program's own hides it.
    let dark = Colours { background: Some([0x30, 0x30, 0x30]), ..told };
    term.tell_colours(dark);
    assert_eq!(answers(&mut term, "\x1b[?2031h\x1b[?2031$p"), "\x1b[?2031;1$y");
    let mut said = vec![];
    for (colours, set) in [
        (told, ""),
        (Colours { background: Some([0xc0; 3]), ..told }, ""),
        (dark, "\x1b]11;#ffffff\x07"),
        (told, "\x1b]111\x07"),
    ] {
        term.feed(set.as_bytes());
        term.tell_colours(colours);
        said.push(String::from_utf8(term.take(0).reply).unwrap());
    }
    assert_eq!(said, ["\x1b[?997;2n", "", "", "\x1b[?997;2n"], "the last: the outer black under its own, given back");
    // The first one known is no turn, nor the same one again after none was known: the one last known counts.
    let mut fresh = Term::new(8, 2);
    fresh.feed(b"\x1b[?2031h");
    let said: Vec<_> = [told, Colours::default(), told, Colours::default(), dark]
        .map(|colours| {
            fresh.tell_colours(colours);
            String::from_utf8(fresh.take(0).reply).unwrap()
        })
        .into();
    assert_eq!(said, ["", "", "", "", "\x1b[?997;1n"]);
    term.feed(b"\x1b[?2031l");
    term.tell_colours(dark);
    assert_eq!(term.take(0).reply, b"");
    // A replay tells none of the outer terminal's colours: they are its own.
    let replay = String::from_utf8_lossy(&term.replay()).into_owned();
    assert!(!replay.contains("\x1b]1") && !replay.contains("\x1b]4"));
}

#[test]
fn a_program_that_asks_about_a_mode_that_is_not_private_is_answered() {
    // Insert mode (4) has a state, 2 for reset and 1 for set; the other modes ECMA-48 defines have
    // one state for good (4 reset, 3 set: KAM 2, SRM 12); no other is known (0), and each is
    // answered by the number it was asked with, 0 too. Unanswered, the program waits.
    let asked = term(8, 1, "\x1b[4$p\x1b[4h\x1b[4$p\x1b[4l\x1b[4$p\x1b[2$p\x1b[12$p\x1b[1049$p\x1b[0$p\x1b[$p");
    let told = "\x1b[4;2$y\x1b[4;1$y\x1b[4;2$y\x1b[2;4$y\x1b[12;3$y\x1b[1049;0$y\x1b[0;0$y\x1b[0;0$y";
    assert_eq!(String::from_utf8_lossy(&asked.peek().reply), told);
}

#[test]
fn in_memory_vt_api_for_external_consumers() {
    // A screen always has valid positive dimensions (1x1 blank cell at the least).
    let def = Term::new(0, 0);
    let def = def.shown();
    assert_eq!((def.cols(), def.rows(), def.cursor_shown(), def.is_alt()), (1, 1, true, false));
    assert_eq!(def.row(0).and_then(|mut r| r.next()).map(|c| c.text), Some(" "));

    let mut t = Term::new(10, 4);
    // Style flags and underline styles are all directly readable.
    t.feed(b"\x1b[1;2;3;4:3;5;7;8;9mX\x1b[m");
    let st = t.shown().cell_at(0, 0).unwrap().style;
    assert_eq!(st.flags, BOLD | DIM | ITALIC | REVERSE | HIDDEN | STRIKE);
    assert!(
        st.is_bold()
            && st.is_dim()
            && st.is_italic()
            && st.blink == Some(Blink::Slow)
            && st.is_reverse()
            && st.is_hidden()
            && st.is_strike()
    );
    assert_eq!(st.underline, Some(Underline::Curly));

    // OSC 4/10/11 colour getters + alt screen state.
    t.feed(b"\x1b]4;5;#123456\x07\x1b]10;#abcdef\x07\x1b]11;#010203\x07");
    assert_eq!(t.palette(5), Some([0x12, 0x34, 0x56]));
    assert_eq!(t.foreground(), Some([0xab, 0xcd, 0xef]));
    assert_eq!(t.background(), Some([0x01, 0x02, 0x03]));
    assert!(!t.shown().is_alt());
    t.feed(b"\x1b[?1049h");
    assert!(t.shown().is_alt());
    t.feed(b"\x1b[?1049l");
    assert!(!t.shown().is_alt());

    // Structured OSC 133 marks (used directly by koh without parsing strings).
    t.feed(b"\r\n\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C\x07\r\nout\r\n\x1b]133;D;7\x07");
    let marks = t.marks();
    assert_eq!(
        marks,
        vec![
            Mark { line: 1, byte: 0, kind: MarkKind::Prompt, exit: None },
            Mark { line: 1, byte: 2, kind: MarkKind::Command, exit: None },
            Mark { line: 1, byte: 4, kind: MarkKind::Output, exit: None },
            Mark { line: 3, byte: 0, kind: MarkKind::End, exit: Some(7) },
        ]
    );

    // DA1, and set_history_max(0) disables string history buffering.
    let _ = t.take(0);
    t.feed(b"\x1b[c");
    assert_eq!(t.take(0).reply, b"\x1b[?62;22c");
    let mut no_hist = Term::new(10, 2);
    no_hist.set_history_max(0);
    no_hist.feed(b"a\r\nb\r\nc\r\nd\r\n");
    let out = no_hist.take(0);
    assert!(out.history.is_empty() && out.refused.is_empty());
}

#[test]
fn leaving_the_alternate_screen_by_1047_takes_its_text() {
    // `CSI ? 1047 l` clears the alternate screen as it leaves it: its text is not there when the
    // screen is shown again.
    let mut term = term(20, 10, "\x1b[?1047hx");
    assert_eq!(term.plain().trim(), "x");
    term.feed(b"\x1b[?1047l\x1b[?47h");
    assert_eq!((term.shown().is_alt(), term.plain().trim()), (true, ""));
}

#[test]
fn a_kitty_graphics_command_is_read_to_its_end_and_is_nothing() {
    // The Kitty graphics protocol is not taken. A command of it (`ESC _ G … ESC \`) is a string
    // of a kind this terminal does not know, as any other APC: read to its end, and nothing.
    let commands: [(&str, &[u8]); 7] = [
        ("the question whether pictures are drawn", b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\"),
        ("an image sent and shown", b"\x1b_Ga=T,i=1,f=24,s=1,v=1;AAAA\x1b\\"),
        ("the first part of an image sent in parts", b"\x1b_Ga=t,i=2,f=24,s=2,v=1,m=1;AAAA\x1b\\"),
        ("its last part", b"\x1b_Gm=0;AAAA\x1b\\"),
        ("a placement", b"\x1b_Ga=p,i=1,p=3,c=4,r=2\x1b\\"),
        ("a deletion", b"\x1b_Ga=d,d=A\x1b\\"),
        ("a part that is broken off", b"\x1b_Ga=t,i=3,f=24,s=2,v=1,m=1;AAAA\x18"),
    ];
    // What a command could change: the screen's text, the cursor,
    // what is answered, what is said for the log, and what is kept of a string that has ended.
    let mut term = term(20, 3, "\x1b[2;5Hab");
    let state = |term: &mut Term| {
        let (out, at, kept) = (term.take(0), term.shown().cursor, term.string.capacity());
        (term.plain(), (at.row, at.col), String::from_utf8(out.reply).unwrap(), out.refused, kept)
    };
    let before = state(&mut term);
    assert_eq!(before, ("\n    ab\n\n".to_string(), (1, 6), String::new(), vec![], 0));
    for (what, command) in commands {
        term.feed(command);
        assert_eq!(state(&mut term), before, "{what}");
    }
    // A program asks that question and then what the terminal is, and takes the first answer for
    // both: it is told what the terminal is, and so knows at once that no picture of this kind is drawn.
    term.feed(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c");
    assert_eq!(String::from_utf8(term.take(0).reply).unwrap(), "\x1b[?62;22c");
    // 4 MiB of such commands, one after the other, leave the terminal as it was too.
    let all: Vec<u8> = commands.iter().flat_map(|(_, command)| command.iter().copied()).collect();
    term.feed(&all.repeat((4 << 20) / all.len() + 1));
    assert_eq!(state(&mut term), before);
}

#[test]
fn what_decides_how_the_next_bytes_act_can_be_read() {
    // The main screen's saved cursor (behind the alternate screen), the alternate one's, the
    // scroll region, the pen, a wrap that waits, and autowrap.
    let mut term = term(10, 6, "\x1b[3;4H\x1b[1m\x1b[?1049h\x1b[2;2H\x1b7\x1b[2;5r\x1b[31m\x1b[1;7Habcd");
    let (main, alt) = (term.saved(false), term.saved(true));
    assert_eq!((main.row, main.col, main.style().is_bold()), (2, 3, true));
    assert_eq!((alt.row, alt.col, alt.style().is_bold()), (1, 1, true));
    assert_eq!(term.margins(), (1, 4));
    let cursor = term.shown().cursor;
    assert_eq!((cursor.col, cursor.waits_to_wrap()), (9, true));
    assert_eq!(cursor.style().fg, crate::Color::Indexed(1));
    assert!(term.shown().autowrap());
    term.feed(b"\x1b[?7l\x1b[r");
    assert_eq!((term.shown().autowrap(), term.margins()), (false, (0, 5)));
}

#[test]
fn each_screen_keeps_its_own_saved_cursor_and_keyboard_flags_across_switches() {
    let mut term = term(10, 6, "\x1b[2;3H\x1b7\x1b[>1u\x1b[>3u\x1b[?1047h\x1b[4;5H\x1b7\x1b[>5u\x1b[?1047l");
    let at = |cursor: crate::Cursor| (cursor.row(), cursor.col());
    assert_eq!((at(term.saved(false)), at(term.saved(true)), term.shown().modes().keys), ((1, 2), (3, 4), 3));
    term.feed(b"\x1b[<u\x1b[?1047h");
    assert_eq!(term.shown().modes().keys, 5);
    term.feed(b"\x1b[H\x1b8\x1b[<u");
    assert_eq!((at(term.shown().cursor()), term.shown().modes().keys), ((3, 4), 0));
    term.feed(b"\x1b[?1047l\x1b8");
    assert_eq!((at(term.shown().cursor()), term.shown().modes().keys), ((1, 2), 1));
}

#[test]
fn a_scroll_region_is_two_rows_on_the_screen_and_the_whole_screen_after_a_resize() {
    let mut term = term(5, 6, "\x1b[2;4r");
    assert_eq!(term.margins(), (1, 3));
    for not_one in ["\x1b[3;3r", "\x1b[4;2r", "\x1b[7;9r"] {
        term.feed(not_one.as_bytes());
        assert_eq!(term.margins(), (1, 3));
    }
    term.feed(b"\x1b[5;99r");
    assert_eq!(term.margins(), (4, 5));
    term.resize(5, 8, None);
    assert_eq!(term.margins(), (0, 7));
}

#[test]
fn every_cell_is_as_wide_as_its_text_and_a_wide_one_has_its_second_column() {
    let bits = ["日本", "\u{1f468}\u{200d}\u{1f469}", "e\u{301}", "\u{2764}", "\u{fe0f}", "1\u{fe0f}", "ab", "\x1b[2@"];
    let more = ["\x1b[3P", "\x1b[99G", "\x1b[4h", "\x1b[4l", "\r\n", "\x1b[H", "\x1b[2;3H", "\x1b[S", "\x1b[K"];
    let more = more.into_iter().chain(["\x1b[?7l", "\x1b[?7h", "\x08", "\x1b[?1049h", "\x1b[?1049l", "\x1b#8"]);
    let bits: Vec<&str> = bits.into_iter().chain(more).collect();
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut term = Term::new(7, 3);
    for step in 0..3000 {
        term.feed(bits[next(bits.len())].as_bytes());
        if next(20) == 0 {
            term.resize(1 + next(9), 1 + next(4), None);
        }
        sound(&term, step);
    }
}

/// Every cell is as wide as its text, and a wide one has its second column.
fn sound(term: &Term, step: usize) {
    for row in term.screen.main.grid.iter().chain(term.screen.alt.grid.iter()) {
        let cells = row.cells();
        assert!(!cells.last().is_some_and(Cell::is_wide), "{step}");
        for (x, cell) in cells.iter().enumerate() {
            let lead = x.checked_sub(1).and_then(|x| cells.get(x)).is_some_and(Cell::is_wide);
            assert_eq!(cell.is_tail(), lead, "{step}");
            let columns = if cell.is_tail() { 0 } else { 1 + usize::from(cell.is_wide()) };
            assert_eq!(crate::width::width(row.str(cell)), columns, "{step} {:?}", row.str(cell));
        }
    }
}

#[test]
fn a_rows_room_cuts_a_characters_text_only_where_the_log_says_so() {
    // The same steps on a row with little room and on one with all it needs: a step that
    // leaves them apart is one the log tells of. (A step told of, the second is the first again.)
    let long = format!("e{}", "\u{301}".repeat(40));
    let bits = [long.as_str(), &long, &long, "\u{2764}", "\u{2764}\u{fe0f}", "\x1b[99G\u{2764}", "\u{fe0f}", "\u{301}"];
    let more =
        ["日", "a", "\x1b[4h", "\x1b[4l", "\x1b[H", "\x1b[2;3H", "\r", "\r\n", "\x1b[2@", "\x1b[3P", "\x1b[K", "\x08"];
    let bits: Vec<&str> = bits.into_iter().chain(more).collect();
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let step = |term: &mut Term, room: usize, &(bit, size): &(usize, Option<(usize, usize)>)| {
        crate::grid::ROW_ROOM.set(room);
        term.feed(bits[bit].as_bytes());
        if let Some((cols, rows)) = size {
            term.resize(cols, rows, None);
        }
        term.take(0).refused.iter().any(|why| why.contains("4 KiB"))
    };
    let seen = |term: &Term| {
        let rows = term.screen.main.grid.iter().chain(term.screen.alt.grid.iter());
        let cells = rows.map(|row| row.iter().map(|cell| (cell.text.to_owned(), cell.width)).collect::<Vec<_>>());
        (cells.collect::<Vec<_>>(), term.screen.cursor.place(), term.screen.cursor.wrap)
    };
    let (mut small, mut all, mut steps, mut told) = (Term::new(7, 3), Term::new(7, 3), Vec::new(), 0);
    for n in 0..3000 {
        steps.push((next(bits.len()), (next(25) == 0).then(|| (2 + next(8), 1 + next(4)))));
        let last = steps.last().unwrap();
        let cut = step(&mut small, 200, last);
        step(&mut all, 4096, last);
        sound(&small, n);
        if cut {
            told += 1;
            all = Term::new(7, 3);
            steps.iter().for_each(|done| _ = step(&mut all, 200, done));
        }
        assert_eq!(seen(&small), seen(&all), "{n}: {:?}", steps.iter().map(|s| (bits[s.0], s.1)).collect::<Vec<_>>());
    }
    crate::grid::ROW_ROOM.set(4096);
    assert!(told > 10, "{told}");
}

#[test]
fn what_a_row_keeps_of_a_character_is_decided_before_anything_moves() {
    let (m, heart) = ("\u{301}", "\u{2764}");
    let c = format!("\u{e9}{}", m.repeat(63));
    let at =
        |term: &Term, y: usize, x: usize| term.shown().cell_at(y, x).map(|cell| (cell.text.to_string(), cell.width));
    let row = |term: &Term, y: usize| {
        (
            (0..term.shown().cols()).map(|x| at(term, y, x)).collect::<Vec<_>>(),
            term.screen.cursor.place(),
            term.screen.cursor.wrap,
        )
    };
    let full = |term: &mut Term| term.take(0).refused.iter().any(|why| why.contains("4 KiB"));
    let one = |text: &str| Some((text.to_string(), Width::One));
    // In insert mode the room is what the insertion pushes off the row's end: a blank (astra,
    // and sol's second), or a cluster (sol's first).
    let (astra, sol) = (format!("{}\r\x1b[4h{heart}", c.repeat(32)), format!("{}\x1b[1G{heart}\x1b[4h", c.repeat(32)));
    for (cols, start, fits) in
        [(40, astra, false), (35, format!("\x1b[2G{sol}"), false), (35, format!("\x1b[4G{sol}"), true)]
    {
        let mut term = term(cols, 2, &start);
        term.take(0);
        let before = row(&term, 0);
        term.feed("\u{fe0f}".as_bytes());
        assert_eq!(full(&mut term), !fits, "{cols} {}", &start[..6]);
        match fits {
            true => assert_eq!(at(&term, 0, 0), Some((format!("{heart}\u{fe0f}"), Width::Two))),
            false => assert_eq!(row(&term, 0), before, "{cols} {}", &start[..6]),
        }
    }
    // Widened at a row's end onto a full row, it is its first character there, and only that
    // is moved (sol, opus, grok).
    for (cols, start) in [(34, "\x1b[2;3H"), (40, "\x1b[2;3H"), (40, "\x1b[2;1HXY")] {
        let mut term = term(cols, 2, &format!("{start}{}\x1b[1;{cols}H{heart}\u{fe0f}", c.repeat(32)));
        assert!(full(&mut term), "{cols} {}", &start[..6]);
        assert_eq!((at(&term, 1, 0), term.screen.cursor.place()), (one(heart), (1, 1)));
        let next = if start.ends_with("XY") { "Y" } else { " " };
        assert_eq!(at(&term, 1, 1), one(next));
    }
    // Its old character put back where a resize left it wide in the last column, nothing is
    // as wide as another text (opus).
    let mut back = term(40, 2, &format!("a日{m}\x1b[1;2H{heart}{m}"));
    back.resize(2, 2, None);
    back.feed("\u{fe0f}".as_bytes());
    sound(&back, 0);
    assert_eq!(at(&back, 0, 1), one(&format!("{heart}{m}")));
    // A mark after a character cut by a resize stays on its own: the cut lost bytes, the tail
    // that became a blank gained one (sol).
    let mut joined = term(16, 4, &format!("{}{heart}\u{fe0f}x\x1b]133;A\x07y", c.repeat(32)));
    joined.take(0);
    joined.resize(34, 4, None);
    assert!(full(&mut joined));
    assert_eq!((at(&joined, 0, 32), at(&joined, 0, 33)), (one(heart), one(" ")));
    assert_eq!(joined.marks().first().map(|mark| mark.byte), Some(32 * 128 + 3 + 1 + 1));
    // So does one after a wide character that a screen one column wide makes a blank (grok).
    let mut narrow = term(4, 4, "日x\x1b]133;A\x07y");
    narrow.resize(1, 4, None);
    assert_eq!((narrow.plain(), narrow.marks().first().map(|mark| mark.byte)), (" \nx\ny\n\n".into(), Some(2)));
}

#[test]
fn a_cluster_and_the_clusters_of_a_row_are_bounded_and_what_is_written_over_frees_its_room() {
    // A row keeps 4 KiB of the text of its characters of more than one part: past that, what
    // would make one longer is dropped, and said so.
    let tenth = format!("e{}", "\u{1d167}".repeat(9));
    let mut full = term(200, 1, &tenth.repeat(200));
    let row = &full.screen.buffer().grid[0];
    let whole = row.cells().iter().filter(|cell| row.str(cell) == tenth).count();
    assert!(row.cells().iter().all(|cell| tenth.starts_with(row.str(cell))));
    assert_eq!(
        (whole, row.cells().iter().filter(|cell| row.str(cell) == "e").count()),
        (4096 / 37, 200 - 4096 / 37 - 1)
    );
    assert!(full.take(0).refused.iter().any(|why| why.contains("4 KiB")));
    // Written over again and again, a row has room for what it shows.
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let mut again = Term::new(20, 1);
    for _ in 0..200 {
        again.feed(format!("\r{}", family.repeat(10)).as_bytes());
    }
    assert_eq!(again.plain(), format!("{}\n", family.repeat(10)));
    assert!(again.take(0).refused.is_empty());
    // What a cluster grows to takes the room of what it was: no room is counted twice.
    let (m, heart) = ("\u{301}", "\u{2764}");
    let (b, c) = (format!("b{}", m.repeat(63)), format!("\u{e9}{}", m.repeat(63)));
    let text = |term: &Term, row: usize, col: usize| {
        term.shown().cell_at(row, col).map(|cell| (cell.text.to_string(), cell.width))
    };
    let mut grown = term(40, 2, &format!("a{m}\r{}c{}", b.repeat(32), m.repeat(15)));
    assert_eq!(text(&grown, 0, 32), Some((format!("c{}", m.repeat(15)), Width::One)));
    assert!(grown.take(0).refused.is_empty());
    // A character widened on a full row with no room for its text there stays as it was.
    let mut kept = term(40, 2, &format!("{}XZ\x1b[1;33H{heart}\u{fe0f}", c.repeat(32)));
    assert_eq!(
        (text(&kept, 0, 32), text(&kept, 0, 33)),
        (Some((heart.into(), Width::One)), Some(("Z".into(), Width::One)))
    );
    assert_eq!(kept.screen.cursor.col, 33);
    assert!(kept.take(0).refused.iter().any(|why| why.contains("4 KiB")));
    // One widened at a full row's end wraps, and what it was written over has its room again.
    let mut wraps = term(32, 2, &format!("{}\x1b[1;32H{heart}{m}\u{fe0f}", c.repeat(32)));
    assert_eq!(
        (text(&wraps, 0, 31), text(&wraps, 1, 0)),
        (Some((c.clone(), Width::One)), Some((format!("{heart}{m}\u{fe0f}"), Width::Two)))
    );
    assert_eq!(text(&wraps, 1, 1).map(|cell| cell.1), Some(Width::Tail));
    assert!(wraps.take(0).refused.is_empty());
    let e = format!("e{}", m.repeat(40));
    let wraps = term(20, 2, &format!("\x1b[20G{e}\r{}\x1b[20G{heart}\u{fe0f}", tenth.repeat(19)));
    assert_eq!(
        (text(&wraps, 0, 19), text(&wraps, 1, 0)),
        (Some((e, Width::One)), Some((format!("{heart}\u{fe0f}"), Width::Two)))
    );
}

#[test]
fn a_cluster_keeps_its_text_when_its_cell_moves_in_its_row_or_to_another() {
    let (family, long) = ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", format!("e{}", "\u{301}".repeat(40)));
    let line = format!("ab{family}cd{long}ef{family}");
    let mut term = term(13, 4, &line);
    let all = |term: &Term| (term.peek().history.clone() + &term.plain()).replace('\n', "");
    term.feed(b"\x1b[1;1H\x1b[2@");
    assert_eq!(all(&term), format!("  {line}"));
    term.feed(b"\x1b[2P");
    assert_eq!(all(&term), line);
    for cols in [3, 5, 2, 13] {
        term.resize(cols, 4, None);
        assert_eq!(all(&term), line, "{cols}");
    }
    // Rows that become one with more than a row's room keep what fits, say what was lost, and a
    // mark after it stays on its character.
    let c = format!("\u{e9}{}", "\u{301}".repeat(63));
    let mut joined = Term::new(16, 4);
    joined.feed(format!("{}x\x1b]133;A\x07y", c.repeat(33)).as_bytes());
    joined.take(0);
    joined.resize(33, 4, None);
    let row = &joined.screen.main.grid[0];
    let texts: Vec<&str> = row.cells().iter().map(|cell| row.str(cell)).collect();
    assert_eq!((texts[..32].iter().all(|text| *text == c), texts[32]), (true, "\u{e9}"));
    assert!(joined.take(0).refused.iter().any(|why| why.contains("4 KiB")));
    assert_eq!(joined.marks().first().map(|mark| mark.byte), Some(32 * 128 + 3));
}

#[test]
fn an_underlines_kind_and_a_blink_go_out_as_they_came_in() {
    for codes in ["1;4:3;5;7;8;2;3;9;58:2::1:2:3", "21;6", "6;5", "4:5;25", "4;4:0;5", "4:2;24;1", "4:9;58:5:7"] {
        let mut asked = term(4, 1, &format!("\x1b[{codes}m\x1bP$qm\x1b\\"));
        let style = asked.screen.cursor.style;
        let reply = String::from_utf8(asked.take(0).reply).unwrap();
        let body = reply.strip_prefix("\x1bP1$r").and_then(|body| body.strip_suffix("\x1b\\")).unwrap();
        // What DECRQSS answers, and the codes the style is written with, set the same style again.
        let mut written = String::new();
        style.sgr(&mut written);
        for again in [format!("\x1b[{body}"), written] {
            assert_eq!(term(4, 1, &again).screen.cursor.style, style, "{codes} {again:?}");
        }
    }
    let style = term(4, 1, "\x1b[4:3;6m").screen.cursor.style;
    assert_eq!((style.underline, style.blink), (Some(Underline::Curly), Some(Blink::Rapid)));
    // 5 and 6 replace each other; a cell keeps which through `screen.styled` and a replay.
    for (codes, blink) in [("6;5", Some(Blink::Slow)), ("5;6", Some(Blink::Rapid)), ("6;25", None)] {
        assert_eq!(term(4, 1, &format!("\x1b[{codes}m")).screen.cursor.style.blink, blink, "{codes}");
    }
    let first = term(4, 1, "\x1b[5ma\x1b[6mb\x1b[25mc");
    let read = Term { screen: files::read_screen(&first.styled(), 4), ..Term::new(4, 1) };
    let replayed = term(4, 1, &String::from_utf8(first.replay()).unwrap());
    for t in [&first, &read, &replayed] {
        let blinks: Vec<_> = (0..3).map(|x| t.screen.cell_at(0, x).unwrap().style.blink).collect();
        assert_eq!(blinks, [Some(Blink::Slow), Some(Blink::Rapid), None]);
    }
    let style = term(4, 1, "\x1b[21;5;4:0;25m").screen.cursor.style;
    assert_eq!((style.underline, style.blink), (None, None));
}

#[test]
fn a_run_of_ascii_comes_out_as_each_of_its_bytes_printed_alone() {
    let bits = [
        "a",
        "hello, world",
        "0123456789abcdefghijklmnopq",
        "x y 7",
        "\x1b[99G\x08\x08ab7",
        "\x1b[99G\x08\x1b[1m日\x1b[m\x1b[99G\x08\x08ab7",
        "~",
        "#",
        "\r\n",
        "\x08",
        "\t",
        "\x1b[3b",
    ];
    let more = ["日", "e\u{301}", "\u{301}", "\u{fe0f}", "\u{200d}", "\u{2764}", "\u{1f1e6}", "\u{600}", "\u{1100}"];
    let more =
        more.into_iter().chain(["\u{1161}", "\u{915}\u{94d}", "\u{e6}", "\u{1f468}\u{200d}", "\x1b[4h", "\x1b[4l"]);
    let more =
        more.chain(["\x1b[?7l", "\x1b[?7h", "\x1b(0", "\x1b(B", "\x1b)0", "\x0e", "\x0f", "\x1b[?6h", "\x1b[?6l"]);
    let more = more.chain(["\x1b[2;3r", "\x1b[r", "\x1b[2;5H", "\x1b[99G", "\x1b[2@", "\x1b[3P", "\x1b[2X", "\x1b[J"]);
    let more =
        more.chain(["\x1b]133;A\x07", "\x1b]133;B\x07", "\x1b[6n", "\x1b7", "\x1b8", "\x1b[?1049h", "\x1b[?1049l"]);
    let bits: Vec<&[u8]> =
        bits.into_iter().chain(more).chain(["\x1b[31;1m", "\x1b[m", "\x1bc"]).map(str::as_bytes).collect();
    let bits: Vec<&[u8]> = bits.into_iter().chain([&b"\xe6\x97"[..], b"\xff", b"\x1b[", b"\x1b]0;t"]).collect();
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let state = |term: &mut Term| {
        let grids = [&term.screen.main.grid, &term.screen.alt.grid];
        let rows = grids.iter().flat_map(|grid| grid.iter());
        let rows = format!(
            "{:?}",
            rows.map(|row| (row.iter().collect::<Vec<_>>(), row.continues(), row.gap())).collect::<Vec<_>>()
        );
        let cursors = [term.screen.cursor, term.screen.main.saved, term.screen.alt.saved];
        let cursors = cursors.map(|cursor| (cursor.row, cursor.col, cursor.wrap, cursor.style));
        let out = term.take(0);
        format!("{rows} {cursors:?} {:?} {} {:?} {:?}", out.reply, out.history, out.refused, term.marks())
    };
    // The reviewers' cases: FE0F widening a run's last byte over a styled cluster at the margin, a run over a
    // row near its 4 KiB of clusters, wrapping off, a run over half a wide character, REP, line drawing, insert.
    let cluster = format!("e{}", "\u{301}".repeat(51));
    let near_full = format!("{}\rabc{}", cluster.repeat(39), "\u{301}".repeat(51));
    let cases = [
        (3, 2, "\x1b[3G\x1b[1me\u{301}\x1b[m\rab#\u{fe0f}\x1b[6n"),
        (42, 2, near_full.as_str()),
        (9, 4, "\x1b[?7labcdefghijk\u{301}"),
        (9, 4, "\x1b[1;7H日\x1b[1;6Habcd"),
        (9, 4, "12345678#\u{fe0f}"),
        (9, 4, "ab\x1b[3b"),
        (9, 4, "\x1b(0qqqx\x1b(B"),
        (9, 4, "\x0e\x1b)0qq\x0fqq"),
        (9, 4, "\x1b[4habc\x1b[1Gxy"),
    ];
    for (cols, rows, input) in cases {
        let (mut runs, mut bytes) = (Term::new(cols, rows), Term::new(cols, rows));
        bytes.bytewise = true;
        runs.feed(input.as_bytes());
        bytes.feed(input.as_bytes());
        assert_eq!(state(&mut runs), state(&mut bytes), "{input:?}");
    }
    let (mut runs, mut bytes) = (Term::new(9, 4), Term::new(9, 4));
    bytes.bytewise = true;
    for step in 0..20_000 {
        let chunk: Vec<u8> = (0..1 + next(8)).flat_map(|_| bits[next(bits.len())]).copied().collect();
        runs.feed(&chunk);
        bytes.feed(&chunk);
        if next(25) == 0 {
            let (cols, rows) = (1 + next(12), 1 + next(5));
            runs.resize(cols, rows, None);
            bytes.resize(cols, rows, None);
        }
        assert_eq!(state(&mut runs), state(&mut bytes), "step {step}: {:?}", String::from_utf8_lossy(&chunk));
    }
}

#[test]
fn the_rows_kept_for_the_holder_have_the_text_history_has_and_the_looks_they_had_on_the_screen() {
    let owned = |cells: &mut dyn Iterator<Item = CellRef<'_>>| -> Vec<(String, Width, Style)> {
        cells.map(|cell| (cell.text.to_string(), cell.width, cell.style)).collect()
    };
    let (mut on, mut off) = (Term::new(10, 4), Term::new(10, 4));
    on.set_keep_rows(true);
    // Each step writes only below the rows it pushes to history (so those are as they were shown).
    let steps: &[(&str, Option<(usize, usize)>)] = &[
        ("\x1b[1;31;44mred\x1b[0m \u{4e2d}\u{6587}\r\n", None),
        ("e\u{301}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} x\r\n", None),
        ("\x1b[4mabcdefghijklmnopqrstuv\x1b[0m\r\n", None),
        ("123456789\u{4e2d}\r\n", None),
        ("\n\n", None),
        ("\x1b[2;4r\x1b[4H\n\nin\x1b[1;3r\x1b[3H\nzz\x1b[r\x1b[4H", None),
        ("", Some((10, 2))),
        ("\n", Some((10, 4))),
        ("\x1b[?1049h\n\n\n\n\n\x1b[?1049l\x1b[4H", None),
        ("ABCDEFGHIJKLMNO\r\n", None),
        ("\n\n", None),
        ("\x1b[1H\x1b[2K\x1b[4H", None),
        ("\n\n\n\n", None),
    ];
    let (mut history, mut rows): (String, Vec<(Row, bool)>) = Default::default();
    for (bytes, size) in steps {
        let shown: Vec<_> = (0..on.shown().rows()).map(|y| owned(&mut on.shown().row(y).unwrap())).collect();
        for term in [&mut on, &mut off] {
            term.feed(bytes.as_bytes());
            size.map(|(cols, rows)| term.resize(cols, rows, None));
        }
        let (now, other) = (on.take(0), off.take(0));
        assert!(other.rows.is_empty());
        assert_eq!(now.history, other.history, "{bytes:?}");
        for (y, (row, _)) in now.rows.iter().enumerate() {
            assert_eq!(owned(&mut row.iter()), shown[y], "{bytes:?}");
        }
        history += &now.history;
        rows.extend(now.rows);
    }
    let (mut text, mut open) = (String::new(), false);
    for (row, goes_on) in &rows {
        if open && !row.continues() {
            text.push('\n');
        }
        let mut cells: Vec<_> = row.iter().collect();
        if *goes_on && row.gap() {
            cells.pop();
        }
        while !goes_on && cells.last().is_some_and(|cell| cell.text.trim().is_empty()) {
            cells.pop();
        }
        text.extend(cells.iter().map(|cell| cell.text));
        if !goes_on {
            text.push('\n');
        }
        open = *goes_on;
    }
    assert_eq!(text, history);
    let has = |is: &dyn Fn(&CellRef<'_>) -> bool| rows.iter().any(|(row, _)| row.iter().any(|cell| is(&cell)));
    assert!(
        has(&|cell| cell.width == Width::Two)
            && has(&|cell| cell.text.len() > 4)
            && has(&|cell| cell.style.fg != Style::default().fg)
    );
    assert!(rows.iter().any(|(row, goes_on)| *goes_on && row.gap()) && rows.iter().any(|(row, _)| row.continues()));
}

#[test]
fn rows_kept_for_the_holder_are_bounded_and_one_refusal_says_so() {
    let mut term = Term::new(2, 1);
    term.set_keep_rows(true);
    term.feed("x\r\n".repeat(ROWS_MAX + 10).as_bytes());
    let out = term.take(0);
    assert_eq!((out.rows.len(), out.history.len()), (ROWS_MAX, 2 * (ROWS_MAX + 10)));
    assert_eq!(out.refused, [ROWS_FULL]);
    term.feed(b"y\n");
    let out = term.take(0);
    assert_eq!((out.rows.len(), out.refused.len()), (1, 0));
    // What the holder set is kept through a program's full reset (RIS).
    term.feed(b"\x1bcz\n");
    assert_eq!(term.take(0).rows.len(), 1);
}

/// The ASCII run test's bits, and the harness's chunks of state, each after a `|`.
const BITS: &str = "a|hello, world|0123456789abcdefghijklmnopq|\x1b[99G\x08\x08ab7|\r\n|\x08|\t|\x1b[3b|日|e\u{301}|\
        \u{301}|\u{fe0f}|#|\u{200d}|\u{2764}|\u{1f1e6}|\u{600}|\u{1100}|\u{1161}|\u{915}\u{94d}|\
        \u{1f468}\u{200d}|\x1b[4h|\x1b[4l|\x1b[?7l|\x1b[?7h|\x1b(0|\x1b(B|\x1b)0|\x1b)B|\x0e|\x0f|qx|\
        \x1b[?6h|\x1b[?6l|\x1b[?69h|\x1b[?69l|\x1b[2;3r|\x1b[2;4r|\x1b[r|\x1b[2;6s|\x1b[3;7s|\x1b[2;5H|\x1b[99G|\x1b[9;99H|\x1b[3e|\x1b[2@|\x1b[3P|\
        \x1b[2'}|\x1b[2'~|\x1b6|\x1b9|\x1b[2X|\x1b[J|\x1b[2K|\x1b[S|\x1b[T|\x1bM|\x1b[L|\x1b]133;A\x07|\x1b[6n|\x1b7|\x1b8|\x1b[s|\x1b[u|\
        \x1b[?1049h|\x1b[?1049l|\x1b[?47h|\x1b[?47l|\x1b[?1047h|\x1b[?1047l|\x1b[?1048h|\x1b[?1048l|\
        \x1b[>1u|\x1b[>5u|\x1b[<u|\x1b[=3u|\x1b[=4;2u|\x1b[=1;3u|\x1bH|\x1b[g|\x1b[3g|\x1b[4 q|\x1b[1 q|\
        \x1b]4;1;#aabbcc\x07|\x1b]10;#112233\x07|\x1b]11;#445566\x07|\x1b]104;1\x07|\x1b]110\x07|\
        \x1b]0;a title\x07|\x1b]2;t2\x1b\\|\x1b]1;i1\x07|\x1b[22t|\x1b[23t|\x1b[?1h|\x1b=|\x1b>|\x1b[?1002h|\
        \x1b[?1000h|\x1b[?9h|\x1b[?1003l|\x1b[?1006h|\x1b[?2004h|\x1b[?1004h|\x1b[?25l|\x1b[?25h|\x1b[?2026h|\
        \x1b[?2026l|\x1b[!p|\x1b[63;1\"p|\x1b[64;1\"p|\x1b#8|\x1b[31;1m|\x1b[4:3;58:2::1:2:3m|\x1b[44m|\x1b[m|\x1bc|\x1b]2;|\x1b]1;\x07|\x1b]2;cut|\x1b[|\x1b]8;;http://a\x1b\\|\x1b]8;id=x;file:///b\x07|\x1b]8;;\x1b\\|\
        \x1b[1\"q|\x1b[\"q|\x1bV|\x1bW|\x1b[?J|\x1b[?1K|\x1b[2*x|\x1b[1;2;2;4${|\x1b[88;2;2;3;5$x|\x1b[2;1;3;4;;1;3$v|\x1b[1;1;2;3;1;7$r|\x1b[1;2;2;5;0$t";

#[test]
fn a_terminal_fed_the_replay_of_another_is_in_its_state_whatever_it_was_in() {
    let bits: Vec<&[u8]> = BITS.split('|').map(str::as_bytes).chain([&b"\xe6\x97"[..]]).collect();
    let cursor = |c: Cursor| (c.row, c.col, c.wrap, c.style, c.origin, c.graphics, c.shift);
    // What a replay of `of` tells of `term`'s state. Not told, so not here: history and marks; the character
    // printed last (what joins it, what REP repeats); a sequence or character half read; the titles put aside.
    let state = |term: &Term, of: &Term| {
        let (screen, (top, bottom), (left, right)) = (&term.screen, term.margins(), term.h_margins());
        let (rows, cols, alt) = (screen.rows(), screen.cols(), of.screen.is_alt());
        // (Told otherwise: a saved cursor past the screen is where DECRC brings it back.)
        let saved = [screen.main.saved, screen.alt.saved].map(|c| Cursor {
            row: c.row.min(rows - 1),
            col: c.col.min(cols - 1),
            wrap: c.wrap && c.col < cols && (c.col + 1 == cols || (term.level4 && c.col > 0)),
            ..c
        });
        // (Told otherwise: a cursor in origin mode outside the scroll region is at its edge, but one below it
        // or outside horizontal margins on the saved cursor's row, which DECRC brings back.)
        let (mut live, restored) = (screen.cursor, saved[usize::from(alt)]);
        let raw_col = live.col.min(cols - 1);
        let can_reach = !(restored.col < raw_col && restored.col <= right && raw_col > right)
            && !(restored.col > raw_col && restored.col >= left && raw_col < left);
        let outside_h = !(left..=right).contains(&raw_col);
        let need_v = live.origin && restored.origin && live.row > bottom && restored.row == live.row;
        let need_h =
            live.origin && restored.origin && live.row >= top && outside_h && restored.row == live.row && can_reach;
        let edge = if raw_col <= right { right + 1 } else { cols };
        let off_edge = live.wrap && live.col < cols && raw_col > 0 && raw_col + 1 != edge;
        let need_wrap = term.has_lr()
            && term.level4
            && off_edge
            && (!live.origin || live.row >= top)
            && live.origin == restored.origin
            && (restored.row, restored.col, restored.wrap) == (live.row, raw_col, true);
        let restore = need_v || need_h || need_wrap;
        let reach = (need_v && can_reach) || need_h || need_wrap;
        if live.origin && !restore {
            live.row = live.row.clamp(top, bottom);
        }
        if live.origin && !reach {
            live.col = live.col.clamp(left, right);
        }
        if off_edge && term.has_lr() && !need_wrap {
            live.wrap = false;
        }
        let live_grid = if alt { &screen.alt.grid } else { &screen.main.grid };
        let live_wide = live_grid.get(live.row).and_then(|r| r.cells().get(live.col)).is_some_and(Cell::is_wide);
        let restored_waits = restored.wrap && restored.col == live.col && restore;
        if live_wide && !restored_waits {
            live.wrap = false;
        }
        let alt_grid = [(&screen.main, Which::Main), (&screen.alt, Which::Alt)];
        let grids = alt_grid.map(|(buffer, which)| {
            let grid = &buffer.grid;
            let shown = (which == screen.which).then_some(live);
            let saved = saved[usize::from(which == Which::Alt)];
            let waits = |y: usize| shown.is_some_and(|c| c.wrap && c.row == y && c.col + 1 == cols);
            let rows = with_next(grid).enumerate().map(|(y, (row, goes_on))| {
                let wide = grid.get(y + 1).is_some_and(|next| next.cells().first().is_some_and(Cell::is_wide));
                // (Not told: the first row going on from the one before; a gap but before a wide character
                // wrapped, and under a cursor that waits to wrap there, whose character is printed again.)
                // (Told otherwise: a cluster a terminal not joining it draws past the row's end, by its first; a cell
                // never drawn that begins a row wrapped into, ends one that goes on or a cursor waits on, as drawn.)
                let cols = row.cells().len();
                let cells = (0..cols).filter_map(|x| row.linked(x, Some(&screen.links))).enumerate();
                let tail = |x: usize| row.cells().get(x).is_some_and(Cell::is_tail);
                let on = |x: usize, c: Cursor| c.wrap && c.row == y && (c.col == x || (c.col == x + 1 && tail(c.col)));
                let cell = |(x, c): (usize, CellRef)| {
                    let (raw, waits) = (row.cells().get(x), shown.is_some_and(|c| on(x, c)));
                    let ends = (x == 0 && y > 0 && row.continues()) || (goes_on && x + 1 == cols) || waits;
                    let marks = (raw.is_some_and(Cell::is_protected), ends || raw.is_some_and(Cell::is_drawn));
                    (told(c.text, cols - x).into(), c.width, c.style, c.link.map(String::from), marks)
                };
                let cells: Vec<(String, _, _, _, _)> = cells.map(cell).collect();
                (cells, row.continues() && y > 0, row.gap() && goes_on && wide && !waits(y))
            });
            // (Not told: the alternate screen, with its saved cursor, while the main one is shown.)
            (which == Which::Main || alt).then(|| (rows.collect::<Vec<_>>(), cursor(saved)))
        });
        // (Not told: a colour the program did not set, nor the tab stops past the right edge.)
        let colours: Vec<_> = of.palette.0.keys().map(|slot| term.palette.0.get(slot).copied()).collect();
        let tabs = term.tabs[..cols].to_vec();
        let modes = (screen.is_alt(), screen.modes(), screen.autowrap, screen.cursor_shown, screen.cursor_shape);
        // (Not told: a title or icon name the program never set.)
        let named = |name: &Option<String>, of: &Option<String>| of.as_ref().and(name.clone());
        let titles = (named(&term.title, &of.title), named(&term.icon, &of.icon));
        // (Not told: the keyboard flags pushed beneath the program's, nor the alternate screen's with the main
        // one shown.)
        let keys = [(&screen.main, &of.screen.main), (&screen.alt, &of.screen.alt)].map(|(buffer, of)| {
            let (flags, kept) = &buffer.keys;
            (*flags, kept[kept.len().saturating_sub(of.keys.1.len())..].to_vec())
        });
        let keys = &keys[..1 + usize::from(alt)];
        let link = screen.links.get(screen.links.active).map(String::from);
        let more = (
            screen.sync,
            term.insert,
            term.level4,
            (top, bottom),
            (screen.declrmm, (left, right)),
            titles,
            keys.to_vec(),
            link,
            (term.guard, term.extent),
        );
        (grids, cursor(live), modes, more, tabs, colours)
    };
    // Eight seeds of 2 500 steps, a failure naming its seed; SEED=n runs seed n alone for 20 000 (to sweep many).
    let one = std::env::var("SEED").ok().and_then(|s| s.parse::<u64>().ok());
    let (seeds, steps) = one.map_or((1..=8, 2_500), |n| (n..=n, 20_000));
    let (seed, mut a, mut seen, mut skipped) = (std::cell::Cell::new(0), Term::new(9, 4), [0usize; 7], 0);
    let next = |n: usize| {
        let s = seed.get() ^ (seed.get() << 13);
        let s = s ^ (s >> 7);
        seed.set(s ^ (s << 17));
        (seed.get() % n as u64) as usize
    };
    for (n, step) in seeds.clone().flat_map(|n| (0..steps).map(move |step| (n, step))) {
        if step == 0 {
            seed.set(n.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
            a = Term::new(9, 4);
        }
        let at = format!("seed {n} step {step}");
        let chunk: Vec<u8> = (0..1 + next(6)).flat_map(|_| bits[next(bits.len())]).copied().collect();
        a.feed(&chunk);
        if next(25) == 0 {
            a.resize(1 + next(12), 1 + next(5), None);
        }
        // (Not told: a character whose parts are not one printed anew, as one between them was dropped
        // (it had no room); what follows it moves. Such a screen is not compared.)
        let anew = |text: &str| {
            let mut joiner = crate::width::Joiner::default();
            text.chars().enumerate().all(|(i, c)| joiner.joins(c) == (i > 0))
        };
        let grids = [&a.screen.main.grid, &a.screen.alt.grid];
        if !grids.iter().flat_map(|grid| grid.iter()).all(|row| row.iter().all(|cell| anew(cell.text))) {
            skipped += 1;
            continue;
        }
        // Into a terminal left in a state of its own by the same bits, and into a new one.
        let junk: Vec<u8> = (0..next(9)).flat_map(|_| bits[next(bits.len())]).copied().collect();
        let (replay, size) = (a.replay(), (a.screen.cols(), a.screen.rows()));
        let [mut b, mut c] = [Term::new(size.0, size.1), Term::new(size.0, size.1)];
        b.feed(&junk);
        // (At times a terminal whose table of links is full and that swept it just now.)
        if step % 16 == 0 {
            b.screen.links.uris = (0..4096).map(|n| (0, format!("http://{n}").into())).collect();
            b.screen.links.wait = usize::MAX;
        }
        let past = b.tabs[size.0..].to_vec();
        b.feed(&replay);
        assert!(b.tabs[size.0..] == past, "{at}: the tab stops past the edge are the terminal's");
        c.feed(&replay);
        let (what, junk) = (String::from_utf8_lossy(&chunk), String::from_utf8_lossy(&junk));
        let replayed = String::from_utf8_lossy(&replay);
        assert_eq!(state(&a, &a), state(&b, &a), "{at}: {what:?}, into {junk:?}, replay {replayed:?}");
        assert!(c.replay() == replay, "{at}: {what:?}");
        let (screen, grid) = (&a.screen, &a.screen.buffer().grid);
        for (n, seen) in [
            screen.is_alt(),
            screen.cursor.wrap,
            screen.cursor.origin && a.margins() != (0, screen.rows() - 1),
            grid.iter().skip(1).any(Row::continues),
            grid.iter().any(Row::gap),
            !screen.buffer().keys.1.is_empty(),
            a.tabs.iter().take(screen.cols()).enumerate().any(|(col, stop)| *stop != col.is_multiple_of(8)),
        ]
        .into_iter()
        .zip(&mut seen)
        {
            *seen += usize::from(n);
        }
    }
    eprintln!(
        "alt, waits, origin in a region, wrapped rows, gaps, keys pushed aside, tab stops moved: {seen:?} of {}, \
        {skipped} not compared",
        seeds.count() * steps
    );
    assert!(seen.iter().all(|n| *n > 100) && skipped < 20, "{seen:?} {skipped}");
}

/// Whether `frame` says only what `Term::frame` may: text, CUP, CHA, SGR, EL, ECH, a link (OSC 8), the input
/// modes and their keypad's, synchronized output, the cursor's look, the kitty flags assigned: never autowrap.
fn only_frames_say(frame: &str) -> bool {
    let mut rest = frame;
    while let Some(c) = rest.chars().next() {
        let said = match rest.strip_prefix("\x1b") {
            None if c.is_control() => return false,
            None => c.len_utf8(),
            Some(esc) if esc.starts_with('=') || esc.starts_with('>') => 2,
            Some(esc) if esc.starts_with("]8;;") => match esc.find("\x1b\\") {
                Some(end) if !esc[4..end].contains(|c: char| c.is_control()) => end + 3,
                _ => return false,
            },
            Some(esc) => {
                let Some(csi) = esc.strip_prefix('[') else { return false };
                let Some(end) = csi.find(|c: char| ('@'..='~').contains(&c)) else { return false };
                let (params, last) = (&csi[..end], &csi[end..=end]);
                let digits = |text: &str, with: &str| text.chars().all(|c| c.is_ascii_digit() || with.contains(c));
                let modes = ["1", "9", "25", "1000", "1002", "1003", "1004", "1006", "2004", "2026"];
                let ok = match last {
                    "H" => digits(params, ";"),
                    "G" | "K" | "X" => digits(params, ""),
                    "m" => digits(params, ";:"),
                    "h" | "l" => params.strip_prefix('?').is_some_and(|n| modes.contains(&n)),
                    "q" => params.strip_suffix(' ').is_some_and(|n| n.len() == 1 && digits(n, "")),
                    "u" => params.strip_prefix('=').and_then(|n| n.strip_suffix(";1")).is_some_and(|n| digits(n, "")),
                    _ => false,
                };
                if !ok {
                    return false;
                }
                end + 3
            }
        };
        rest = &rest[said..];
    }
    true
}

#[test]
fn a_terminal_fed_frames_shows_the_screen_however_many_were_skipped() {
    let bits: Vec<&[u8]> = BITS.split('|').map(str::as_bytes).chain([&b"\xe6\x97"[..]]).collect();
    let mut next = numbers(9);
    // What a frame tells a terminal of `size`: the part of the shown screen's cells it has room for (a cluster
    // a terminal not joining it draws past the edge, by its first; a wide character the edge cuts, as a blank),
    // blanks outside the screen, the cursor's place on it and its looks, the input modes with the keyboard flags.
    let blank = Term::new(1, 1).screen.cell_at(0, 0).map(|c| (c.text.to_string(), c.width, c.style, None)).unwrap();
    let state = |term: &Term, (cols, rows): (usize, usize)| {
        let screen = &term.screen;
        let edge = cols.min(screen.cols());
        let cells: Vec<Vec<_>> = (0..rows)
            .map(|y| {
                let cell = |x: usize| match screen.cell_at(y, x) {
                    Some(c) if x < edge && (c.width != Width::Two || x + 1 < edge) => {
                        (told(c.text, edge - x).to_string(), c.width, c.style, c.link.map(String::from))
                    }
                    _ => blank.clone(),
                };
                (0..cols).map(cell).collect()
            })
            .collect();
        let last = |n: usize| n.saturating_sub(1);
        let cursor = (screen.cursor.row.min(last(rows.min(screen.rows()))), screen.cursor.col.min(last(edge)));
        (cells, cursor, screen.modes(), screen.cursor_shown, screen.cursor_shape)
    };
    // (Not compared: a screen with a character whose parts are not one printed anew, as one between them was
    // dropped; a frame prints it anew, as a replay does, whose test has such screens.)
    let anew = |term: &Term| {
        let grid = &term.screen.buffer().grid;
        grid.iter().flat_map(|row| row.iter()).all(|cell| {
            let mut joiner = crate::width::Joiner::default();
            cell.text.chars().enumerate().all(|(i, c)| joiner.joins(c) == (i > 0))
        })
    };
    let (mut compared, mut skipped, mut quiet, mut apart, mut narrow) = (0, 0, 0, 0, 0);
    for round in 0..100 {
        let (cols, rows) = (1 + next(12), 1 + next(5));
        // `a` twice, for the same frames in the same run; `b` is the terminal they are sent to: of `a`'s size,
        // or, one round in two, of its own, which changes apart from `a`'s.
        let own = round % 2 == 1;
        let mut size = if own { (1 + next(12), 1 + next(5)) } else { (cols, rows) };
        let [mut a, mut again] = [0; 2].map(|_| Term::new(cols, rows));
        let mut b = Term::new(size.0, size.1);
        let (mut sent, mut sent_again, mut unknown) = (Frame::default(), Frame::default(), true);
        for step in 0..200 {
            let chunk: Vec<u8> = (0..1 + next(6)).flat_map(|_| bits[next(bits.len())]).copied().collect();
            let height = a.screen.rows();
            a.feed(&chunk);
            again.feed(&chunk);
            if next(25) == 0 {
                let (cols, rows) = (1 + next(12), 1 + next(5));
                for term in [&mut a, &mut again] {
                    term.resize(cols, rows, None);
                }
                size = if own { size } else { (cols, rows) };
            }
            if own && next(25) == 0 {
                size = (1 + next(12), 1 + next(5));
            }
            if (b.screen.cols(), b.screen.rows()) != size {
                b.resize(size.0, size.1, None);
                unknown = true;
            }
            unknown |= a.screen.rows() != height;
            // (Frames skipped, as for a terminal that takes them slower than they come.)
            if next(3) == 0 {
                skipped += 1;
                continue;
            }
            let frame = a.frame(&mut sent, size);
            assert!(frame == again.frame(&mut sent_again, size), "round {round} step {step}");
            let said = String::from_utf8(frame).unwrap();
            assert!(only_frames_say(&said), "round {round} step {step}: {said:?}");
            // (`b`'s autowrap is on, and frames never turn it off: a row clipped to its width scrolls nothing,
            // the first frame to a terminal narrower than the screen too.)
            narrow += usize::from(std::mem::take(&mut unknown) && size.0 < a.screen.cols() && said.contains('H'));
            quiet += usize::from(said.is_empty());
            // (Cut anywhere, a frame is what it is whole.)
            let cut = said.len().min(next(said.len() + 1));
            b.feed(&said.as_bytes()[..cut]);
            b.feed(&said.as_bytes()[cut..]);
            if !anew(&a) {
                continue;
            }
            compared += 1;
            apart += usize::from(size != (a.screen.cols(), a.screen.rows()));
            let what = String::from_utf8_lossy(&chunk);
            assert!(b.screen.autowrap, "round {round} step {step}");
            assert_eq!(state(&a, size), state(&b, size), "round {round} step {step}: {what:?}, frame {said:?}");
        }
    }
    eprintln!(
        "compared {compared} ({apart} of another size), skipped {skipped}, nothing to say {quiet}, \
        {narrow} first frames narrower"
    );
    assert!(
        compared > 10_000 && apart > 3_000 && skipped > 5_000 && quiet > 100 && narrow > 100,
        "{compared} {apart} {skipped} {quiet} {narrow}"
    );
}

#[test]
fn a_replay_into_a_terminal_in_a_state_of_its_own_holds_for_the_reviewers_cases() {
    let dirty = "\x1b]0;mine\x07\x1b[22t\x1b[?1049h\x1b[>31u\x1b[?1049l\x1b[=5u\x1b[>7u\x1b[4h\x1b[3g\x1b[5G\x1bH\
        \x1b(0\x0e\x1b[2;3r\x1b[?6h\x1b]4;2;#010203\x07\x1b[?1000h\x1b[?2026h\x1b[44m";
    // A terminal fed `dirty`, then the replay of one fed `fed`, and the replay.
    let replayed = |cols, rows, fed: &str| {
        let (mut a, mut b) = (Term::new(cols, rows), Term::new(cols, rows));
        a.feed(fed.as_bytes());
        let replay = a.replay();
        b.feed(dirty.as_bytes());
        b.feed(&replay);
        (a, b, String::from_utf8(replay).unwrap())
    };
    let texts = |term: &Term| -> Vec<Vec<String>> {
        let rows = term.screen.buffer().grid.iter();
        rows.map(|row| row.iter().map(|cell| cell.text.to_string()).collect()).collect()
    };
    let at = |term: &Term| (term.screen.cursor.row, term.screen.cursor.col, term.screen.cursor.wrap);
    // A cursor waiting to wrap: its character printed again with no U+200B, which a copy would hold (opus).
    let (a, b, replay) = replayed(4, 2, "abcd");
    assert!(!replay.contains('\u{200b}') && texts(&a) == texts(&b) && at(&b) == (0, 3, true), "{replay:?}");
    // Two halves of a flag printed apart: kept apart by U+200B, the second put by its column (sol, opus).
    let (a, b, replay) = replayed(6, 2, "\u{1f1e6}x\x1b[2G\u{1f1e6}");
    assert!(replay.contains("\x1b[2G\u{200b}\u{1f1e6}") && texts(&a) == texts(&b), "{replay:?}");
    // What follows a ZWJ sequence, which xterm measures otherwise, is put by its column (sol).
    let (a, b, replay) = replayed(8, 1, "\u{1f468}\u{200d}\u{1f469}X");
    assert!(replay.contains("\x1b[3GX") && texts(&a) == texts(&b), "{replay:?}");
    // A cursor in origin mode below the region: brought back by DECRC, as VPR stops at the margin (sol, opus);
    // moved off the saved cursor's row, it is at the region's bottom. From the saved column it is moved by CUF
    // or CUB, never CHA, which Alacritty takes to put it into the region (e2e).
    let (a, b, replay) = replayed(9, 5, "\x1b[?6h\x1b[5;2H\x1b7\x1b[2;3r\x1b8");
    let after = replay.rsplit("\x1b8").next().unwrap_or_default();
    assert!(!after.contains('G') && !replay.contains('e') && at(&a) == at(&b) && b.screen.cursor.origin, "{replay:?}");
    for (moved, by, col) in [("\x1b[3C", "\x1b8\x1b[3C", 4), ("\x1b[D", "\x1b8\x1b[1D", 0)] {
        let (a, b, replay) = replayed(9, 5, &format!("\x1b[?6h\x1b[5;2H\x1b7\x1b[2;3r\x1b8{moved}"));
        assert!(replay.contains(by) && at(&a) == at(&b) && at(&b) == (4, col, false), "{replay:?}");
    }
    // A saved cursor that waits to wrap where the cursor does: the wait is DECRC's, nothing printed again.
    let (a, b, replay) = replayed(9, 5, "\x1b[?6h\x1b[5;9Hz\x1b7\x1b[2;3r\x1b8");
    assert!(!replay.contains("\x1b8\x1b[D") && at(&a) == at(&b) && texts(&a) == texts(&b), "{replay:?}");
    let (_, b, _) = replayed(9, 5, "\x1b[?6h\x1b[5;9Hz\x1b7\x1b[2;3r\x1b8\x1b[A");
    assert_eq!(at(&b), (2, 8, false));
    let (_, b, _) = replayed(9, 5, "\x1b[?6h\x1b[5;9Hz\x1b7\x1b[2;3r\x1b8");
    assert_eq!(at(&b), (4, 8, true));
    // With the alternate screen shown, the tab stops are set on the main one too, as kitty keeps each screen's
    // own (e2e); the main screen's cursor is as it saved it.
    let (_, mut b, replay) = replayed(9, 3, "\x1b[3g\x1b[1;5H\x1bH\x1b[2;3H\x1b7\x1b[?1049h");
    let main = &replay[..replay.rfind("\x1b[?1049h").unwrap_or_default()];
    assert!(main.contains("\x1b[4G\x1b[g\x1b[5G\x1bH") && main.ends_with("\x1b[9G\x1b[g\x1b8"), "{replay:?}");
    b.feed(b"\x1b[?1049l\x1b8");
    assert!(b.screen.main.saved.row == 1 && at(&b) == (1, 2, false), "{replay:?}");
    // The hidden alternate screen's flags on top are none: the next program there finds none of the flags one
    // before it left, and none is popped (kitty, foot; e2e).
    let (_, mut b, _) = replayed(9, 2, "x");
    b.feed(b"\x1b[?1049h");
    assert_eq!(b.screen.alt.keys, (0, vec![0]));
    // Kitty's flags on a terminal with one stack, from its own: those of the screen shown (grok).
    let kitty = |replay: &str| {
        let (mut word, mut stack) = (31u8, vec![1u8, 3]);
        for part in replay.split("\x1b[").skip(1) {
            let Some(how) = part.chars().next().filter(|c| "=<>".contains(*c)) else { continue };
            let body: String = part[1..].chars().take_while(|c| c.is_ascii_digit() || *c == ';').collect();
            if !part[1 + body.len()..].starts_with('u') {
                continue;
            }
            let mut numbers = body.split(';').map(|n| n.parse::<u8>().ok());
            let (n, mode) = (numbers.next().flatten(), numbers.next().flatten().unwrap_or(1));
            match how {
                '=' => word = [n.unwrap_or(0), word | n.unwrap_or(0), word & !n.unwrap_or(0)][usize::from(mode) - 1],
                '>' => stack.push(std::mem::replace(&mut word, n.unwrap_or(0))),
                _ => (0..n.unwrap_or(1)).for_each(|_| word = stack.pop().unwrap_or(0)),
            }
        }
        word
    };
    assert_eq!(kitty(&replayed(9, 4, "\x1b[?1049h\x1b[=31u\x1b[?1049l\x1b[=1u").2), 1);
    assert_eq!(kitty(&replayed(9, 4, "\x1b[?1049h\x1b[=31u\x1b[?1049l").2), 0);
    assert_eq!(kitty(&replayed(9, 4, "\x1b[=2u\x1b[>5u\x1b[?1049h").2), 0);
    assert_eq!(kitty(&replayed(9, 4, "\x1b[=2u\x1b[>5u").2), 5);
    // Tab stops a program cleared on a wide screen stay cleared as it grows again (astra).
    let mut a = Term::new(40, 2);
    a.feed(b"\x1b[3g");
    a.resize(12, 2, None);
    let mut b = Term::new(12, 2);
    b.feed(dirty.as_bytes());
    b.feed(&a.replay());
    for term in [&mut a, &mut b] {
        term.resize(40, 2, None);
        term.feed(b"\x1b[1;12H\t");
    }
    assert_eq!(at(&a), at(&b));
    // The title and the icon's name apart (astra); none sent if none was set (opus).
    let (_, b, _) = replayed(9, 2, "\x1b]0;both\x07\x1b[22t\x1b]2;window\x07");
    assert_eq!((b.icon.as_deref(), b.title()), (Some("both"), "window"));
    let (_, b, replay) = replayed(9, 2, "x");
    assert!(!replay.contains("\x1b]0;") && !replay.contains("\x1b]2;") && b.title() == "mine");
    // A title and an icon's name set empty are sent empty, which clears the terminal's (astra, sol).
    let (_, b, replay) = replayed(9, 2, "\x1b]2;temp\x07\x1b]2;\x07\x1b]1;\x1b\\");
    assert!(replay.contains("\x1b]0;\x1b\\") && b.title.as_deref() == Some("") && b.icon == b.title);
    // Tab stops past the edge are the terminal's: a client widened later has its own there (opus).
    let (mut a, mut b) = (Term::new(20, 2), Term::new(20, 2));
    b.feed(&a.replay());
    for term in [&mut a, &mut b] {
        term.resize(40, 2, None);
        term.feed(b"\x1b[1;30H\t");
    }
    assert!(at(&a) == at(&b) && at(&b).1 == 32);
    // Under an entry of a holder's own (as koh pushes), the flags beneath are kept: the holder pops what was
    // pushed above it (sol, astra); none is popped of the terminal's (the client's own `>2u`) nor its palette.
    for (fed, pushed) in [("", 0), ("\x1b[=1u", 0), ("\x1b[=1u\x1b[>5u", 1), ("\x1b[?1049h\x1b[>3u", 0)] {
        let (mut a, mut b) = (Term::new(9, 2), Term::new(9, 2));
        a.feed(fed.as_bytes());
        b.feed(b"\x1b]4;3;#010203\x07\x1b[>2u\x1b[>0u");
        b.feed(&a.replay());
        assert_eq!(b.screen.buffer().keys.0, a.screen.buffer().keys.0, "{fed:?}");
        b.feed(format!("\x1b[?1049l\x1b[<{}u", pushed + 1).as_bytes());
        assert!(b.screen.main.keys.0 == 2 && b.palette(3) == Some([1, 2, 3]), "{fed:?}");
    }
    // A cut string ends on a terminal that keeps CAN in it (grok, opus); a cluster a terminal draws wider at
    // a row's end leaves nothing past where it ends here: one that does not join U+200D draws two (sol).
    let (_, _, replay) = replayed(8, 1, "\u{1f468}\u{200d}\u{1f469}");
    assert!(replay.starts_with("\x18\x1b\\"));
    // Such a cluster that the terminal would draw past the row's end is told by its first character, as the
    // rest would wrap there, at the bottom scrolling the screen (sol, e2e on xterm and Alacritty).
    for (cols, rows, fed, want) in [
        (3, 1, "\u{1f468}\u{200d}\u{1f469}", ["\u{1f468}", "", " "]),
        (4, 2, "\x1b[2;2H\u{1f468}\u{200d}\u{1f469}\x1b[1;1Htop", ["t", "o", "p"]),
        (4, 2, "abcdef\u{1f468}\u{200d}\u{1f469}", ["a", "b", "c"]),
        (4, 2, "ab\u{1f468}\u{200d}\u{1f469}c", ["a", "b", "\u{1f468}"]),
    ] {
        let (a, _, replay) = replayed(cols, rows, fed);
        let mut b = Term::new(cols, rows);
        b.feed(replay.replace('\u{200d}', "").as_bytes());
        let texts = texts(&b);
        assert!(texts[0][..3] == want && at(&a) == at(&b), "{fed:?}: {texts:?} {replay:?}");
    }
    let mut b = Term::new(8, 1);
    b.feed(replay.replace('\u{200d}', "").as_bytes());
    assert_eq!(texts(&b)[0][2..], [" "; 6], "{replay:?}");
}

/// Each non-blank cell of the screen shown, in reading order, with its link's target.
fn linked(term: &Term) -> Vec<(String, Option<String>)> {
    let rows = (0..term.screen.rows()).flat_map(|y| term.screen.row(y).into_iter().flatten());
    rows.filter(|c| c.text.trim() != "" || c.link.is_some())
        .map(|c| (c.text.into(), c.link.map(String::from)))
        .collect()
}

#[test]
fn a_link_goes_with_its_cells_through_every_edit_and_only_its_end_or_a_reset_ends_it() {
    let (a, b) = (Some("http://a".to_string()), Some("https://b".to_string()));
    // SGR 0, DECSC/DECRC and a soft reset end no link; the empty URI does. A wide character's both cells have it.
    let mut t = term(12, 3, "x\x1b]8;id=1;http://a\x1b\\a\x1b7\x1b8\x1b[1m日\x1b[m\x1b[!pe\u{301}\x1b]8;;\x1b\\y");
    let row = |t: &Term, y: usize| -> Vec<_> { t.screen.row(y).unwrap().map(|c| c.link.map(String::from)).collect() };
    assert_eq!(row(&t, 0)[..6], [None, a.clone(), a.clone(), a.clone(), a.clone(), None]);
    assert!(t.screen.cell_at(0, 3).unwrap().width == Width::Tail);
    // Shifted by ICH and DCH, erased (ECH, EL), wrapped anew at another width and back, scrolled.
    t.feed(b"\x1b[1;1H\x1b[2@");
    assert_eq!(row(&t, 0)[..8], [None, None, None, a.clone(), a.clone(), a.clone(), a.clone(), None]);
    t.feed(b"\x1b[1;1H\x1b[3P\x1b[1;2H\x1b[X");
    assert_eq!(row(&t, 0)[..5], [a.clone(), None, None, a.clone(), None]);
    t.feed(b"\x1b[2;1H\x1b]8;;https://b\x1b\\0123456789AB\x1b]8;;\x1b\\");
    let before = linked(&t);
    for (cols, rows) in [(5, 6), (3, 9), (12, 3)] {
        t.resize(cols, rows, None);
        assert_eq!(linked(&t), before, "{cols}x{rows}");
    }
    t.feed(b"\x1b[3;1H\n");
    assert_eq!(linked(&t).iter().filter(|cell| cell.1 == b).count(), 12);
    // A mark joins its letter's cell and its link; text printed after the link ended has none.
    t.feed("\x1b[3;1H\x1b]8;;http://a\x1b\\e\x1b]8;;\x1b\\\u{301}z".as_bytes());
    assert_eq!(
        linked(&t).iter().rev().take(2).cloned().collect::<Vec<_>>(),
        [("z".into(), None), ("e\u{301}".into(), a)]
    );
    // An erase of the screen takes every link; a full reset ends the one open and empties the table.
    t.feed(b"\x1b]8;;http://c\x1b\\\x1b[2J\x1b[Hq");
    assert_eq!(linked(&t), [("q".to_string(), Some("http://c".to_string()))]);
    t.feed(b"\x1bcq");
    assert!(linked(&t) == [("q".to_string(), None)] && t.screen.links.uris.is_empty());
}

#[test]
fn a_link_refused_or_with_no_room_is_printed_as_none_and_every_bound_holds() {
    let long = |n: usize| format!("http://{}", "a".repeat(n - 7));
    for (uri, kept) in [
        ("http://ok\x01", false),
        ("https://\u{e9}", false),
        ("javascript:alert(1)", false),
        ("ftp://x", false),
        ("http://a b", false),
        (&long(2084), false),
        (&long(2083), true),
        ("HTTPS://x", true),
        ("file:///etc/hosts", true),
    ] {
        let mut t = term(4, 1, &format!("\x1b]8;;http://was\x1b\\\x1b]8;;{uri}\x1b\\z"));
        assert_eq!(t.screen.cell_at(0, 0).unwrap().link.is_some(), kept, "{uri:?}");
        assert_eq!(t.take(0).refused == [crate::LINK_REFUSED], !kept, "{uri:?}");
    }
    // 4096 targets at most; one more is refused, the same again is the one kept. The screens are looked
    // through for those no cell has once, and again only after as many bytes as that looked at.
    let mut t = Term::new(100, 50);
    (0..4096).for_each(|n| t.feed(format!("\x1b]8;;http://{n}\x1b\\x").as_bytes()));
    t.feed(b"\x1b]8;;http://new\x1b\\y\x1b]8;;http://7\x1b\\z");
    let cell = |t: &Term, y, x| t.screen.cell_at(y, x).unwrap().link.map(String::from);
    assert_eq!((cell(&t, 40, 96), cell(&t, 40, 97)), (None, Some("http://7".into())));
    assert!(t.take(0).refused == [crate::LINKS_FULL] && t.screen.links.uris.len() == 4096);
    t.feed(b"\x1b[41;1H\x1b[2K\x1b]8;;http://new\x1b\\y");
    assert_eq!(cell(&t, 40, 0), None);
    // Both screens erased whole have their links back at once (as a replay into a terminal wants).
    t.feed(b"\x1b[?1049h\x1b[2J\x1b[?1049l\x1b[2J\x1b[H\x1b]8;;http://new\x1b\\y");
    assert_eq!((cell(&t, 0, 0), t.screen.links.uris.len()), (Some("http://new".into()), 4096));
    // A row's links in `screen.styled` are 8 KiB at most, ended within it; past that a link is told as none,
    // on each of its cells: a run is never cut.
    let mut t = Term::new(8, 1);
    (0..6)
        .for_each(|n| t.feed(format!("\x1b]8;;{}{n}\x1b\\{}", long(2000), if n == 3 { "xy" } else { "x" }).as_bytes()));
    let styled = t.styled();
    let read = Term { screen: files::read_screen(&styled, 8), ..Term::new(8, 1) };
    let kept: Vec<bool> = (0..7).map(|x| read.screen.cell_at(0, x).unwrap().link.is_some()).collect();
    assert!(kept == [true, true, true, true, true, false, false] && styled.len() < 8300, "{kept:?}");
    // A link broken off (CAN, SUB, an ESC) or past the bound of a string ends the one open and is refused.
    let over = format!("\x1b]8;;http://b{}\x1b\\", "a".repeat(crate::STRING_MAX));
    for cut in ["\x1b]8;;http://b\x18", "\x1b]8;;http://b\x1a", "\x1b]8;;http://b\x1b[m", "\x1b]8\x18", &over] {
        let mut t = term(4, 1, &format!("\x1b]8;;http://a\x1b\\{cut}x"));
        assert_eq!(t.screen.cell_at(0, 0).unwrap().link, None, "{:?}", &cut[..cut.len().min(16)]);
        assert_eq!(t.take(0).refused, [crate::LINK_REFUSED], "{:?}", &cut[..cut.len().min(16)]);
    }
}

#[test]
fn sweeping_the_links_costs_a_bounded_share_of_the_bytes_wherever_a_feed_ends() {
    // 4096 links that cells hold, one let go, then new targets printed nowhere: each would want a sweep.
    let mut t = Term::new(100, 50);
    (0..4096).for_each(|n| t.feed(format!("\x1b]8;;http://{n}\x1b\\x").as_bytes()));
    t.feed(b"\x1b]8;;\x1b\\\x1b[1;1H\x1b[X");
    let fresh: String = (0..2000).map(|n| format!("\x1b]8;;http://f{n}\x1b\\")).collect();
    t.feed(fresh.as_bytes());
    let most = 1 + fresh.len() / (2 * 100 * 50);
    assert!(t.screen.links.sweeps <= most, "{} sweeps, {most} at most", t.screen.links.sweeps);
    // Erasing one screen ends no wait: a sweep looks through both.
    let mut t = Term::new(100, 50);
    (0..4096).for_each(|n| t.feed(format!("\x1b]8;;http://{n}\x1b\\x").as_bytes()));
    t.feed(b"\x1b]8;;\x1b\\\x1b[?1049h");
    (0..100).for_each(|_| t.feed(b"\x1b[2J\x1b]8;;http://absent\x1b\\"));
    assert!(t.screen.links.sweeps <= 1, "{} sweeps", t.screen.links.sweeps);
    // The same stream fed whole, and a byte at a time, links the same cells: bytes pay as they come.
    let stream = format!(
        "{}\x1b[H\x1b]8;;http://full\x1b\\{}\x1b[H\x1b]8;;http://after\x1b\\z",
        (0..4096).map(|n| format!("\x1b]8;;http://{n}\x1b\\x")).collect::<String>(),
        " ".repeat(15_000)
    );
    let mut whole = Term::new(100, 50);
    whole.feed(stream.as_bytes());
    let mut split = Term::new(100, 50);
    stream.bytes().for_each(|byte| split.feed(&[byte]));
    assert_eq!(whole.screen.cell_at(0, 0).unwrap().link, Some("http://after"));
    assert_eq!(linked(&whole), linked(&split));
}

#[test]
fn every_cells_link_reads_back_from_the_styled_screen_and_each_row_ends_its_links() {
    let bits = [
        "a",
        "日",
        "e\u{301}",
        "\u{1f468}\u{200d}\u{1f469}",
        " ",
        "\r\n",
        "\x1b[3D",
        "\x1b[2@",
        "\x1b[P",
        "\x1b[X",
        "\x1b[K",
        "\x1b[1;31m",
        "\x1b[m",
        "\x1b[44m",
        "\x1b]8;;http://a\x1b\\",
        "\x1b]8;x=y;https://b/c?d=1\x1b\\",
        "\x1b]8;;file:///tmp/x\x1b\\",
        "\x1b]8;;\x1b\\",
        "\x1b]8;;bad:x\x1b\\",
        "\x1b[H",
        "\x1b[2;5H",
        "\x1b[J",
    ];
    let mut next = numbers(12);
    for round in 0..300 {
        let (cols, rows) = (1 + next(14), 1 + next(5));
        let mut t = Term::new(cols, rows);
        let fed: String = (0..next(60)).map(|_| bits[next(bits.len())]).collect();
        t.feed(fed.as_bytes());
        let styled = t.styled();
        let read = Term { screen: files::read_screen(&styled, cols), ..Term::new(cols, rows) };
        for y in 0..rows {
            let cells = |t: &Term| -> Vec<_> {
                t.screen.row(y).unwrap().map(|c| (c.text.to_string(), c.link.map(String::from))).collect()
            };
            assert!(cells(&t) == cells(&read), "{round}: {fed:?} {styled:?}");
        }
        for line in styled.lines() {
            assert!(line.split("\x1b]8;;").skip(1).last().is_none_or(|last| last.starts_with('\x1b')), "{line:?}");
        }
    }
    // A run ends before the next opens.
    let t = term(4, 1, "\x1b]8;;http://a\x1b\\x\x1b]8;;http://b\x1b\\y");
    assert_eq!(t.styled(), "\x1b]8;;http://a\x1b\\x\x1b]8;;\x1b\\\x1b]8;;http://b\x1b\\y\x1b]8;;\x1b\\\n");
    // A pane file of someone's own making: a row whose link does not end in it, whose links are over the
    // bound, that opens one with one open or ends one with none, has none; one that is not a link's form is
    // `?` as any other control.
    let (a, end) = ("\x1b]8;;http://a\x1b\\", "\x1b]8;;\x1b\\");
    let rows = format!(
        "{a}open\nz{}{end}\n\x1b]8;;http://a b\x1b\\c\n{a}x\x1b]8;;http://b\x1b\\y{end}\n{end}{a}x{end}\n",
        format!("{a}x{end}").repeat(450)
    );
    let read = Term { screen: files::read_screen(&rows, 8), ..Term::new(8, 5) };
    assert!((0..5).all(|y| read.screen.row(y).unwrap().all(|c| c.link.is_none())));
    assert_eq!(read.plain(), "open\nzxxxxxxx\n?]8;;htt\nxy\nx\n");
}

#[test]
fn a_ctl_line_reads_back_as_it_is_written_and_no_other_is_read() {
    use files::Ctl;
    let colours = Colours { background: Some([1, 2, 3]), ..Colours::default() };
    for ctl in [
        Ctl::Kill(None),
        Ctl::Kill(Some(9)),
        Ctl::Resize { cols: 80, rows: 24, cell: None },
        Ctl::Resize { cols: 500, rows: 1, cell: Some(CellPx { w: 9, h: u16::MAX }) },
        Ctl::Colours(colours),
        Ctl::Notify("a b".into()),
    ] {
        assert_eq!(ctl.to_string().parse(), Ok(ctl));
    }
    // (Text of more than one line is written as one: it cannot end the line early.)
    assert_eq!(Ctl::Notify("a\nb\r\nc\rd".into()).to_string(), "notify a b c d");
    assert_eq!(Ctl::Notify("a\n".into()).to_string(), "notify a ");
    let wrong = ["resize 501 2", "resize 08 2", "resize +8 2", "resize 8 2 0 9", "resize 8 2 9", "resize 8 2 9 9 9"];
    for wrong in wrong.into_iter().chain(["colours -", &format!("colours{}", " -".repeat(19)), "kill 0"]) {
        assert!(wrong.parse::<Ctl>().is_err(), "{wrong}");
    }
}

#[test]
fn a_frame_cut_to_a_smaller_terminal_leaves_it_with_the_cells_it_has_room_for() {
    // Styled blanks, a wide character cut at the edge or not, a link, and text only past the edge.
    let mut src = Term::new(16, 6);
    src.feed(
        b"\x1b[1;10Hfar\x1b[2;1H\x1b[41m   \x1b[m\x1b[2;10Hfar\x1b[3;6H\xe6\x97\xa5x\x1b[4;5H\xe6\x97\xa5x\
          \x1b[5;1H\x1b]8;;http://a.example/1\x1b\\e\xcc\x81\x1b]8;;\x1b\\\x1b[5;10Hfar\
          \x1b[6;1H\x1b]8;;http://a.example/old\x1b\\L\x1b]8;;\x1b\\",
    );
    // Glyphs, looks and link targets: a wide character's first half with its second cut off is a blank.
    let check = |src: &Term, client: &Term| {
        for (y, x) in (0..6).flat_map(|y| (0..6).map(move |x| (y, x))) {
            let mut want = src.shown().cell_at(y, x).unwrap();
            if x == 5 && src.shown().cell_at(y, 6).is_some_and(|n| n.width == Width::Tail) {
                want = CellRef { text: " ", width: Width::One, style: Style::default(), link: None };
            }
            assert_eq!(client.shown().cell_at(y, x), Some(want), "row {y} col {x}");
        }
    };
    let (mut client, mut sent) = (Term::new(6, 6), Frame::default());
    client.feed(&src.frame(&mut sent, (6, 6)));
    check(&src, &client);
    // Another link where one was (its number given again once the old is gone).
    src.feed(b"\x1b[6;1H \x1b[6;1H\x1b]8;;http://a.example/new\x1b\\L\x1b]8;;\x1b\\");
    src.sweep();
    src.feed(b"\x1b[6;1H\x1b]8;;http://a.example/reused\x1b\\L\x1b]8;;\x1b\\");
    client.feed(&src.frame(&mut sent, (6, 6)));
    check(&src, &client);
    // A row with text only past the edge is printed as the blanks it shows, as a receiver's own text would be:
    // in the link it has open (as `frame` leaves alone what belongs to its user).
    let mut src = Term::new(8, 1);
    src.feed(b"\x1b[1;5HX");
    let (mut client, mut printed) = (Term::new(4, 1), Term::new(4, 1));
    client.feed(b"\x1b]8;;https://example.com/\x1b\\");
    client.feed(&src.frame(&mut Frame::default(), (4, 1)));
    printed.feed(b"\x1b]8;;https://example.com/\x1b\\\x1b[m\x1b[1;1H    ");
    assert!((0..4).all(|x| client.shown().cell_at(0, x) == printed.shown().cell_at(0, x)));
    assert_eq!(client.shown().cell_at(0, 0).unwrap().link, Some("https://example.com/"));
}

#[test]
fn left_and_right_margins_require_declrmm_and_reset_on_disable_soft_reset_and_resize() {
    // With DECLRMM reset, CSI s saves the cursor; set, DECSLRM sets valid margins and homes obeying DECOM.
    let mut t = term(10, 4, "\x1b[2;3H\x1b[s\x1b[1;1H\x1b[uX");
    assert_eq!(t.shown().cell_at(1, 2).unwrap().text, "X");
    t.feed(b"\x1b[?69h\x1b[4;4s\x1b[6;3s\x1b[99;100s");
    assert_eq!((t.h_margins(), t.shown().cursor().row(), t.shown().cursor().col()), ((0, 9), 1, 3));
    t.feed(b"\x1b[2;3r\x1b[?6h\x1b[3;8s");
    assert_eq!((t.h_margins(), t.shown().cursor().row(), t.shown().cursor().col()), ((2, 7), 1, 2));
    // Resetting DECLRMM resets margins without moving cursor; DECSTR resets both; DECALN keeps DECLRMM.
    t.feed(b"\x1b[?69l");
    assert_eq!((t.h_margins(), t.shown().cursor().row(), t.shown().cursor().col()), ((0, 9), 1, 2));
    t.feed(b"\x1b[?69h\x1b[3;8s\x1b#8\x1b[3;7s");
    assert_eq!(t.h_margins(), (2, 6));
    t.feed(b"\x1b[!p\x1b[?69$p");
    assert_eq!((t.h_margins(), String::from_utf8(t.take(0).reply).unwrap()), ((0, 9), "\x1b[?69;2$y".into()));
    // Resize resets margins before/around reflow and keeps wide characters intact.
    t.feed(b"\x1b[?69h\x1b[2;6s\x1b[1;2H\xe6\x97\xa5ab");
    t.resize(8, 4, None);
    assert_eq!(t.h_margins(), (0, 7));
    assert!(t.lines().2, "every wide character has both halves after resize");
    // Pending wrap at a former interior right margin is kept across ?69l and DECSTR (level 4),
    // but dropped on DECSCL below level 4 (departure from xterm ReallyReset) and on resize.
    let w = term(10, 4, "\x1b[?69h\x1b[3;7s\x1b[1;7HA\x1b[?69lX");
    assert_eq!((w.shown().cell_at(0, 6).unwrap().text, w.shown().cell_at(1, 0).unwrap().text), ("A", "X"));
    let d = term(10, 4, "\x1b[?69h\x1b[3;7s\x1b[1;7HA\x1b[!pY");
    assert_eq!((d.shown().cell_at(0, 6).unwrap().text, d.shown().cell_at(1, 0).unwrap().text), ("A", "Y"));
    let l3 = term(10, 4, "\x1b[?69h\x1b[3;7s\x1b[1;7HA\x1b[63\"pX");
    assert_eq!((l3.shown().cell_at(0, 6).unwrap().text, l3.shown().cell_at(1, 0).unwrap().text), ("X", " "));
    let l3e = term(10, 4, "\x1b[1;10HA\x1b[63\"pX");
    assert_eq!((l3e.shown().cell_at(0, 9).unwrap().text, l3e.shown().cell_at(1, 0).unwrap().text), ("A", "X"));
    for (cols, rows) in [(10, 5), (12, 4)] {
        let mut r = term(10, 4, "\x1b[?69h\x1b[3;7s\x1b[1;3Habcde\x1b7");
        r.resize(cols, rows, None);
        assert!(!r.shown().cursor().waits_to_wrap() && !r.saved(false).waits_to_wrap());
        r.feed(b"Z");
        assert_eq!((r.shown().cell_at(0, 6).unwrap().text, r.shown().cell_at(1, 0).unwrap().text), ("Z", " "));
    }
    let mut edge = term(6, 3, "\x1b[?69h\x1b[2;6s\x1b[1;2Habcde\x1b[?69l");
    assert!(edge.shown().cursor().waits_to_wrap());
    edge.feed(b"W");
    assert_eq!(edge.shown().cell_at(1, 0).unwrap().text, "W");
    // With DECAWM off at a former interior edge, dotext does not wrap and writes across cols 7..=10.
    let mut no_wrap = term(10, 4, "\x1b[?69h\x1b[3;7s\x1b[1;7HA\x1b[?69l\x1b[?7l");
    no_wrap.print_run_as::<false>(b"BCDE");
    let row0: String = (6..10).map(|c| no_wrap.shown().cell_at(0, c).unwrap().text).collect();
    assert_eq!(row0, "BCDE");
}

#[test]
fn scrolling_and_column_edits_within_margins_repair_wide_characters_and_clusters() {
    // Wide chars straddling left/right margins lose both halves on scroll and shift; clusters survive scroll.
    let mut t = term(12, 4, "\x1b[1;2H\u{65e5}e\u{301}\x1b[1;7H\u{65e5}\x1b[2;2H\u{65e5}e\u{301}\x1b[2;7H\u{65e5}abc");
    t.feed(b"\x1b[2;4H\x1b]133;A\x07\x1b[?69h\x1b[3;7s\x1b[1;2r\x1b[S");
    assert!(t.lines().2, "no orphan wide halves after SU in margins");
    assert_eq!(t.shown().cell_at(0, 3).unwrap().text, "e\u{301}");
    assert_eq!(t.shown().cell_at(1, 8).unwrap().text, "a");
    assert!(matches!(t.marks.as_slice(), [(crate::At::Screen(0, 3), MarkKind::Prompt, None)]));
    // SU inside margins keeps the cluster join for a cell outside the margin rectangle.
    let outside = term(10, 4, "\x1b[?69h\x1b[1;4s\x1b[1;8He\x1b[S\u{0301}");
    assert_eq!(outside.shown().cell_at(0, 7).unwrap().text, "e\u{0301}");
    // SU with left margin 0 leaves `continues` intact on the row below the vertical region.
    let cont = term(10, 5, &format!("{}\x1b[1;4r\x1b[?69h\x1b[1;6s\x1b[S", "a".repeat(41)));
    assert!(cont.shown().row_wraps(4), "row below vertical region keeps continues");
    // A mark scrolled off the bottom inside margins is parked past the last column, as full width does.
    let parked = term(10, 4, "\x1b[3;2H\x1b]133;A\x07\x1b[?69h\x1b[1;4s\x1b[1;3r\x1b[T");
    assert!(matches!(parked.marks.as_slice(), [(crate::At::Screen(2, 10), MarkKind::Prompt, None)]));
    // Full-height scrolling with narrowed left/right margins sends nothing to history.
    let mut h = term(8, 3, "\x1b[?69h\x1b[2;5s\x1b[1;2Ha\r\nb\r\nc\r\nd\r\ne");
    assert!(h.take(0).history.is_empty());
    // ICH and DCH repair a wide character straddling the right margin without touching cells past it.
    let w = term(
        12,
        2,
        "\x1b[1;2H\u{65e5}\x1b[1;7H\u{65e5}\x1b[2;7H\u{65e5}abc\x1b[?69h\x1b[3;7s\x1b[1;4H\x1b[@\x1b[2;4H\x1b[P",
    );
    assert!(w.lines().2);
    assert_eq!(w.shown().cell_at(0, 1).unwrap().text, "\u{65e5}");
    assert_eq!(w.shown().cell_at(1, 8).unwrap().text, "a");
}

#[test]
fn replay_preserves_declrmm_and_horizontal_margins_into_any_terminal_state() {
    let mut src = Term::new(10, 4);
    src.feed(b"\x1b[?69h\x1b[3;7s\x1b[2;3r\x1b[?6h\x1b[1;1Habcde");
    assert!(src.shown().cursor().waits_to_wrap());
    let mut dst = Term::new(10, 4);
    dst.feed(b"\x1b[?69h\x1b[1;4s\x1b[1;1HZZZZ");
    dst.feed(&src.replay());
    assert_eq!((dst.screen.declrmm, dst.h_margins(), dst.margins()), (true, (2, 6), (1, 2)));
    assert_eq!(
        (dst.shown().cursor().row(), dst.shown().cursor().col(), dst.shown().cursor().waits_to_wrap()),
        (1, 6, true)
    );
    // Replay from a terminal without DECLRMM clears a dirty receiver's DECLRMM and margins.
    let plain = Term::new(10, 4);
    dst.feed(&plain.replay());
    assert_eq!((dst.screen.declrmm, dst.h_margins()), (false, (0, 9)));
    // Live cursor saved below the vertical scroll region with narrowed left/right margins: next print lands identically.
    let mut below = term(12, 5, "\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[5;2H\x1b7\x1b[2;3r\x1b8");
    let mut below_replayed = Term::new(12, 5);
    below_replayed.feed(&below.replay());
    below.feed(b"Z");
    below_replayed.feed(b"Z");
    assert_eq!(below.shown().cell_at(4, 3).unwrap().text, "Z");
    assert_eq!(below_replayed.shown().cell_at(4, 3).unwrap().text, "Z");
    // Pending wrap saved at an interior right margin survives replay and wraps on DECRC + next print.
    let mut sw = term(10, 4, "\x1b[?69h\x1b[3;7s\x1b[1;3Habcde\x1b7\x1b[2;1H");
    let mut sw_replayed = Term::new(10, 4);
    sw_replayed.feed(&sw.replay());
    sw.feed(b"\x1b8X");
    sw_replayed.feed(b"\x1b8X");
    assert_eq!((sw.shown().cell_at(0, 6).unwrap().text, sw.shown().cell_at(1, 2).unwrap().text), ("e", "X"));
    assert_eq!(
        (sw_replayed.shown().cell_at(0, 6).unwrap().text, sw_replayed.shown().cell_at(1, 2).unwrap().text),
        ("e", "X")
    );
    // Off-edge interior pending wrap left by ?69l survives replay: next print wraps identically.
    let mut off = term(10, 4, "\x1b[?69h\x1b[3;7s\x1b[1;7HA\x1b[?69l");
    let mut off_replayed = Term::new(10, 4);
    off_replayed.feed(&off.replay());
    off.feed(b"X");
    off_replayed.feed(b"X");
    assert_eq!((off.shown().cell_at(0, 6).unwrap().text, off.shown().cell_at(1, 0).unwrap().text), ("A", "X"));
    assert_eq!(
        (off_replayed.shown().cell_at(0, 6).unwrap().text, off_replayed.shown().cell_at(1, 0).unwrap().text),
        ("A", "X")
    );
    // Conformance level survives replay in both directions: level 4 into level 3, and level 3 into level 4.
    let mut l4 = term(10, 4, "\x1b[?69h\x1b[3;7s\x1b[1;7HA");
    let mut l3_dst = term(10, 4, "\x1b[63;1\"p");
    l3_dst.feed(&l4.replay());
    l4.feed(b"X");
    l3_dst.feed(b"X");
    assert_eq!((l4.shown().cell_at(1, 2).unwrap().text, l3_dst.shown().cell_at(1, 2).unwrap().text), ("X", "X"));
    let mut l3 = term(10, 4, "\x1b[63\"p");
    let mut l4_dst = Term::new(10, 4);
    l4_dst.feed(&l3.replay());
    l3.feed(b"\x1b[?69h\x1b[3;7s\x1b[?6hX");
    l4_dst.feed(b"\x1b[?69h\x1b[3;7s\x1b[?6hX");
    assert_eq!((l3.shown().cell_at(0, 0).unwrap().text, l4_dst.shown().cell_at(0, 0).unwrap().text), ("X", "X"));
    // DECSCL < 4 and resize drop interior wrap: alt-screen ?1049h/?1049l + CSI 6n, wide DECRC, and resize(6,4) agree across replay.
    let (mut alt, mut alt_dst) = (term(10, 4, "\x1b[?69h\x1b[3;7s\x1b[1;7HA\x1b[63\"p\x1b[?1049h"), Term::new(10, 4));
    alt_dst.feed(&alt.replay());
    for t in [&mut alt, &mut alt_dst] {
        t.feed(b"X");
        assert_eq!((t.shown().cell_at(0, 6).unwrap().text, t.shown().cell_at(1, 0).unwrap().text), ("X", " "));
        t.feed(b"\x1b[?1049l\x1b[6n");
    }
    assert_eq!((alt.take(0).reply, alt_dst.take(0).reply), (b"\x1b[1;7R".to_vec(), b"\x1b[1;7R".to_vec()));
    let (mut wide, mut wide_dst) =
        (term(10, 4, "\x1b[?69h\x1b[3;7s\x1b[1;7HA\x1b[63\"p\x1b7\x1b[1;7H\u{754c}\x1b8"), Term::new(10, 4));
    wide_dst.feed(&wide.replay());
    for t in [&mut wide, &mut wide_dst] {
        t.feed(b"X");
        assert_eq!((t.shown().cell_at(0, 6).unwrap().text, t.shown().cell_at(1, 0).unwrap().text), ("X", " "));
    }
    let (mut nrw, mut nrw_dst) = (term(10, 4, "\x1b[?69h\x1b[1;7s\x1b[1;1Habcdefg"), Term::new(6, 4));
    nrw.resize(6, 4, None);
    nrw_dst.feed(&nrw.replay());
    for t in [&mut nrw, &mut nrw_dst] {
        t.feed(b"Z");
        assert_eq!((t.shown().cell_at(1, 0).unwrap().text, t.shown().cell_at(2, 0).unwrap().text), ("Z", " "));
    }
    // Cursor saved in origin mode before margins were set and restored outside them is not clamped by replay.
    let mut pre = term(10, 4, "\x1b[?6h\x1b[1;2H\x1b7\x1b[?69h\x1b[4;8s\x1b8");
    let mut pre_replayed = Term::new(10, 4);
    pre_replayed.feed(&pre.replay());
    pre.feed(b"X");
    pre_replayed.feed(b"X");
    assert_eq!((pre.shown().cell_at(0, 1).unwrap().text, pre_replayed.shown().cell_at(0, 1).unwrap().text), ("X", "X"));
}

#[test]
fn forward_tab_right_margin_bound_applies_only_inside_vertical_scroll_region() {
    let mut t = term(12, 5, "\x1b[?69h\x1b[3;6s\x1b[2;4r\x1b[1;3H\t");
    assert_eq!((t.shown().cursor().row(), t.shown().cursor().col()), (0, 8));
    t.feed(b"\x1b[2;3H\t");
    assert_eq!((t.shown().cursor().row(), t.shown().cursor().col()), (1, 5));
    t.feed(b"\x1b[5;3H\t");
    assert_eq!((t.shown().cursor().row(), t.shown().cursor().col()), (4, 8));
}

#[test]
fn decbi_decfi_decic_decdc_respect_scroll_region_and_margins() {
    let mut t = term(8, 4, "12345678\r\nabcdefgh\r\nijklmnop\r\nABCDEFGH\x1b[?69h\x1b[2;6s\x1b[2;3r");
    // DECIC/DECDC outside vertical or horizontal margins do nothing.
    t.feed(b"\x1b[1;3H\x1b[2'}\x1b[2;1H\x1b[2'~");
    assert_eq!(t.plain(), "12345678\nabcdefgh\nijklmnop\nABCDEFGH\n");
    // DECIC inside both margins shifts only rows 2..=3, cols 3..=6.
    t.feed(b"\x1b[2;3H\x1b[2'}");
    assert_eq!(t.plain(), "12345678\nab  cdgh\nij  klop\nABCDEFGH\n");
    // DECBI at left margin inside scroll region shifts right; DECFI at right margin shifts left.
    t.feed(b"\x1b[2;2H\x1b6");
    assert_eq!(t.plain(), "12345678\na b  cgh\ni j  kop\nABCDEFGH\n");
    t.feed(b"\x1b[2;6H\x1b9");
    assert_eq!(t.plain(), "12345678\nab  c gh\nij  k op\nABCDEFGH\n");
    // Outside top/bottom margins at screen edges, DECBI/DECFI do not scroll.
    t.feed(b"\x1b[1;1H\x1b6\x1b[1;8H\x1b9");
    assert_eq!(t.plain(), "12345678\nab  c gh\nij  k op\nABCDEFGH\n");
}

#[test]
fn decxcpr_and_cpr_report_origin_relative_coordinates_with_margins() {
    let mut t = term(10, 5, "\x1b[2;4r\x1b[?69h\x1b[3;8s\x1b[?6h\x1b[2;3H\x1b[6n\x1b[?6n\x1bP$qs\x1b\\");
    assert_eq!(String::from_utf8(t.take(0).reply).unwrap(), "\x1b[2;3R\x1b[?2;3;1R\x1bP1$r3;8s\x1b\\");
    t.feed(b"\x1b[?6l\x1b[3;5H\x1b[6n\x1b[?6n");
    assert_eq!(String::from_utf8(t.take(0).reply).unwrap(), "\x1b[3;5R\x1b[?3;5;1R");
}

#[test]
fn protection_is_kept_by_the_erases_its_kind_names_and_is_never_shown() {
    // DEC's (DECSCA 1) outlives SGR 0 and DECSC/DECRC and is kept by DECSED, DECSEL and DECSERA; ED, EL and ECH
    // erase it (xterm's do_erase_display lifts DEC's for them). After DECSTR none is asked for: DECSEL takes all.
    let mut t = term(
        6,
        2,
        "\x1b[1\"qa\x1b[mb\x1b[0\"qc\x1b[?2J\x1b[1;1;1;6${\x1b[1\"q\x1b7\x1b[0\"q\x1b8\x1b[2;1He\x1b[2;2H\x1b[?J",
    );
    assert_eq!(t.plain(), "ab\ne\n");
    t.feed(b"\x1b[2J\x1b[1;1H\x1b[1\"qab\x1b[!p\x1b[?2K");
    assert_eq!(t.plain(), "\n\n");
    // So after an erase of the whole screen that kept nothing (util.c:2478), till DECSCA or SPA asks again.
    t.feed(b"\x1b[1\"q\x1b[?2Jx\x1b[?2K\x1b[1\"qy\x1b[?2K");
    assert_eq!(t.plain(), "   y\n\n");
    t.feed(b"\x1b[0\"q\x1b[2J");
    // ISO's (SPA, EPA) is kept by ED, EL and ECH (ECMA-48, ERM reset) and DECSED (xterm's known bug), not DECSERA.
    t.feed(b"\x1b[1;1H\x1bVx\x1bWy\x1b[1;1H\x1b[K\x1b[2X\x1b[J\x1b[?J\x1bV\x1bP$q\"q\x1b\\\x1bW");
    assert_eq!((t.plain(), &t.take(0).reply[..]), ("x\n\n".into(), &b"\x1bP1$r0\"q\x1b\\"[..]));
    t.feed(b"\x1b[1;1;1;1${");
    assert_eq!(t.plain(), "\n\n");
    // An erase of the whole screen that kept a linked cell leaves its link kept (`Links::clean`).
    t.feed(b"\x1b]8;;http://a\x1b\\\x1b[1\"qx\x1b]8;;\x1b\\\x1b[?2J");
    assert_eq!((t.shown().cell_at(0, 0).unwrap().link, t.screen.links.clean), (Some("http://a"), 0));
    // It is no look: neither a cell's looks nor the pane's files tell it.
    let shown = term(4, 1, "\x1b[1\"q\x1b[1mx");
    assert_eq!(shown.shown().cell_at(0, 0).unwrap().style, Style { flags: BOLD, ..Style::default() });
    assert_eq!(shown.styled(), term(4, 1, "\x1b[1mx").styled());
}

#[test]
fn a_rectangle_cutting_a_wide_character_leaves_no_half_and_a_copy_carries_text_looks_and_protection() {
    // DECERA over the second half of 日 erases it whole (xterm's ScrnFillRectangle); DECCRA copies a cluster and a
    // protected x, onto itself too (read before written), and a half cut at the source's edge lands as a blank.
    let mut t = term(8, 3, "日本e\u{301}\x1b[1\"qx\x1b[0\"q\x1b[1;2;1;2$z");
    t.feed(b"\x1b[1;3;1;6;1;2;1$v\x1b[1;4;1;6;;3;1$v\x1b[1;3;1;6;;1;4$v");
    assert_eq!((t.plain(), t.lines().2), ("   本e\u{301}x\n本e\u{301}x\n e\u{301}x\n".into(), true));
    t.feed(b"\x1b[?2J");
    assert_eq!(t.plain(), "      x\n   x\n  x\n");
    // DECERA and DECFRA write in the pen's looks, the cell's colours kept unless the pen has one (ScrnFillRectangle).
    let erased =
        |pen: &str| term(2, 1, &format!("\x1b[41mab\x1b[m{pen}\x1b[1;1;1;1$z")).shown().cell_at(0, 0).unwrap().style;
    assert_eq!(erased("\x1b[1m"), Style { bg: crate::Color::Indexed(1), flags: BOLD, ..Style::default() });
    assert_eq!(erased("\x1b[32m"), Style { fg: crate::Color::Indexed(2), ..Style::default() });
    // A copied half joins no other glyph's; DECFRA draws lines through GL; below level 4 none is known.
    assert_eq!(term(4, 1, "界日\x1b[1;2;1;2;1;1;4;1$v").plain(), "界\n");
    assert_eq!(term(4, 1, "abcd\x1b(0\x1b[113;1;1;1;2$x").plain(), "──cd\n");
    assert_eq!(term(4, 1, "abcd\x1b[63\"p\x1b[88;1;1;1;4$x\x1b[1;1;1;4$z").plain(), "abcd\n");
}

#[test]
fn deccara_and_decrara_change_a_stream_or_a_rectangle_as_decsace_says() {
    let bold = |t: &Term| {
        let row = |y| (0..4).map(move |x| if t.shown().cell_at(y, x).unwrap().style.is_bold() { 'B' } else { '.' });
        (0..3).map(|y| row(y).collect::<String>()).collect::<Vec<_>>().join("/")
    };
    // A stream (DECSACE 0) runs from the first corner to the second across rows' ends, past a cell with nothing in it;
    // a rectangle (DECSACE 2) is its corners' columns, every cell in it.
    let mut t = term(4, 3, "abcd\r\nefgh\r\nij\x1b[1;2;3;3;1$r");
    assert_eq!(bold(&t), ".BBB/BBBB/BB..");
    // A cell nothing was drawn in is passed over, a space printed is not, nor the blank of an erase short of the row's
    // end (xterm 411: screen.c:2995-3001, util.c:2253): so too after a replay, a resize, and of DECCRA's copy (drawn).
    assert_eq!(bold(&term(4, 3, "a b\x1b[1;1;1;4;1$r")), "BBB./..../....");
    for (fed, then, bolds) in [
        ("a ", "", "BB../..../...."),
        ("abc\x1b[2G\x1b[X", "", "BBB./..../...."),
        ("abcd\x1b[2G\x1b[K", "", "B.../..../...."),
        ("A\x1b[3GB", "", "B.B./..../...."),
        ("a\x1b[1;1;1;4;1;2;1;1$v", "", "B.../BBBB/...."),
        ("a\r\nb", "\x1b[S", "B.../..../...."),
        // The other half of a wide character written over is a drawn blank, but where that reaches the row's end
        // (xterm's ClearInLine, util.c:1571).
        ("界\x1b[2GX", "", "BB../..../...."),
        ("a界\x1b[2Gé", "", "BBB./..../...."),
        ("ab界\x1b[3GX", "", "BBB./..../...."),
    ] {
        let mut t = term(4, 3, fed);
        let mut r = Term::new(4, 3);
        r.feed(&t.replay());
        let mut wide = term(4, 3, fed);
        wide.resize(5, 3, None);
        for t in [&mut t, &mut r, &mut wide] {
            t.feed(format!("{then}\x1b[1;1;2;4;1$r").as_bytes());
            assert_eq!(bold(t), bolds, "{fed:?}");
        }
    }
    // In a rectangle such a cell is drawn first. DECSACE keeps any Ps and tells it (charproc.c:5697, misc.c:4979).
    assert_eq!(bold(&term(4, 3, "a\x1b[2*x\x1b[1;1;1;4;1$r")), "BBBB/..../....");
    let mut three = term(4, 3, "abcd\r\nefgh\r\nij\x1b[2*x\x1b[3*x\x1b[1;2;3;3;1$r\x1bP$q*x\x1b\\");
    assert_eq!((bold(&three), &three.take(0).reply[..]), (".BBB/BBBB/BB..".into(), &b"\x1bP1$r3*x\x1b\\"[..]));
    // The text is as it was: a wrap's gap stays.
    let mut gap = term(3, 2, "ab界");
    let text = gap.plain();
    gap.feed(b"\x1b[2*x\x1b[1;3;1;3;99$r");
    assert_eq!(gap.plain(), text);
    t.feed(b"\x1b[2*x\x1b[1;2;3;3;1$t");
    assert_eq!(bold(&t), "...B/B..B/B.B.");
    // Either half of a wide character restyles both.
    let wide = term(4, 1, "日x\x1b[1;2;1;2;7$r");
    assert!((0..2).all(|x| wide.shown().cell_at(0, x).unwrap().style.is_reverse()));
}

#[test]
fn a_replay_is_followed_by_the_cells_printed_and_erased_after_its_source() {
    // Into a new terminal and one with ISO-protected junk, DECSACE 1 and level 3.
    let junk = "\x1bVZZZZZZ\r\nZZZZZZ\x1bW\x1b[1*x\x1b[63\"p";
    for (source, then) in [
        // No protection asked for since a reset (DECSTR): DECSEL takes a protected cell, on either screen.
        ("\x1b[1\"qA\x1b[!p\x1b[1;4H\x1b7\x1b[2;5Hxy", "\x1b[1;1H\x1b[?2K\x1b8B\x1b[?K"),
        ("\x1b[?1049h\x1b[1\"qA\x1b[!p", "\x1b[?2K"),
        // DEC's, a saved pen protected and DECSACE 2, at level 3; ISO's.
        ("\x1b[63\"p\x1b[1\"qA\x1b[0\"qB\x1b[1;5H\x1b[1\"q\x1b7\x1b[0\"q\x1b[2*x", "\x1b8C\x1b[?2J\x1b[1;1;2;6;1$r"),
        ("\x1bVA\x1bWB\x1bV", "C\x1b[1;1H\x1b[2K\x1b[64\"p\x1b[1;1;2;2;1$r"),
        // None asked for since an erase of the whole screen kept nothing: the pen, a saved one and the cell a cursor
        // waits on still protect, on either screen.
        ("\x1b[1\"q\x1b[?2J", "A\x1b[0\"q\x1b[?2K"),
        ("\x1b[?1049h\x1b[1\"q\x1b[?2J", "A\x1b[0\"q\x1b[?2K"),
        ("\x1b[1\"q\x1b7\x1b[0\"q\x1b[?2J", "\x1b8A\x1b[0\"q\x1b[?2K"),
        ("\x1b[1\"qABCDEF\x1b[!p", "G\x1b[0\"q\x1b[1;1H\x1b[?2K"),
        // A wait the saved cursor has is brought back, its cell not printed again.
        ("abcdef\x1b7\x1b[2J\x1b8", "\x1b[1;6;1;6;7$rX"),
        ("\x1b[?1049h\x1b[1\"q\x1b[?2JABCDEF\x1b7\x1bW\x1b[1;6Hx\x1b8", "Y\x1b[0\"q\x1b[1;1H\x1b[?2K"),
        ("\x1b[?1049hABCDEF\x1b[1\"q\x1b7\x1b[?47l\x1b[?2J\x1b[?47h\x1b8", "\x1b[0\"q\x1b[?2K"),
        // The erase that kept nothing was of the main screen, the alternate one shown: no saved pen protected.
        ("\x1b[?47hA\x1b[?47l\x1b[1\"q\x1b[?2J\x1b[?47h\x1b[1;2H", "B\x1b[0\"q\x1b[?2K"),
        ("\x1b[?1049habcde\x1b[1\"qF\x1b[!p", "G\x1b[0\"q\x1b[1;1H\x1b[?2K"),
        // A saved wait whose pen is not the pen's; text DECALN and DECCARA made under a protected pen; a wait carried
        // from the main screen (mode 47); one SD leaves over a blank, one over a blank with others like it.
        ("\x1b[?47habcdef\x1b7\x1b[?47l\x1b[1\"q\x1b[?2J\x1b[?47h\x1b[1;6HF", "X\x1b[0\"q\x1b[?2K"),
        ("\x1b[?47h\x1b#8\x1b[?47l\x1b[1\"q\x1b[?2J\x1b#8\x1b[?47h", "\x1b[1;1HX\x1b[0\"q\x1b[?2K"),
        ("A\x1b[?47h\x1b[2*x\x1b[1\"q\x1b[?2J\x1b[1;1;1;3;7$r\x1b[2;1H", "X\x1b[0\"q\x1b[?2K"),
        ("\x1b[?47h\x1b[1;6Hx\x1b[?47l\x1b[1;1H\x1b[1\"q\x1b[?2JABCDEF\x1b[?47h", "Y\x1b[0\"q\x1b[1;1H\x1b[?2K"),
        ("\x1b[63\"p\x1b[?1049h\x1bV\x1b[?Jabcdef\x1b[T", "X\x1b[64\"p\x1b[2*x\x1b[;;;;7$r\x1b[0\"q\x1b[?2J"),
        ("\x1b[?1049h\x1b[1\"q\x1b[?2J\x1b[2;1H\x1b[X\x1b[Habcdef\x1b[S", "X\x1b[2*x\x1b[;;;;7$r\x1b[0\"q\x1b[?2J"),
    ] {
        for into in ["", junk] {
            let (mut a, mut b) = (term(6, 2, source), term(6, 2, into));
            b.feed(&a.replay());
            for t in [&mut a, &mut b] {
                t.feed(format!("{then}\x1bP$q\"q\x1b\\\x1bP$q*x\x1b\\").as_bytes());
            }
            assert_eq!((a.styled(), a.take(0).reply), (b.styled(), b.take(0).reply), "{source:?} into {into:?}");
        }
    }
}
