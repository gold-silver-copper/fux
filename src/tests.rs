//! Properties of the key names beside the emulator they agree with.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing, clippy::string_slice, clippy::panic)]

use crate::keys::{Answer, Event, Input, Phase, Read, Report, read};
use crate::term::{CellPx, Slot, Term, Which, files};

/// The key at the start of the bytes, as the one parser tells it: how long it is and its name (a report's none).
fn next(bytes: &[u8], whole: bool) -> Option<(usize, String)> {
    crate::keys::next(bytes, whole, false).map(|(length, input)| (length, input.name()))
}

/// A key as the viewer reads it: so many bytes, its name, and what more it says.
fn key(length: usize, name: &str, event: Option<Event>) -> Read {
    Read::Input(length, Input::Key(name.into(), event))
}

#[test]
fn what_a_terminal_sends_is_read_in_one_order() {
    use crate::keys::Edge;
    let up = Some(Event { key: (1, b'A'), shifted: None, phase: Phase::Press, alone: false });
    for (bytes, edge, is) in [
        // The terminal's answer first, whenever it comes; then a report cut short: dropped at a key, else it waits.
        (&b"\x1b]11;rgb:0/0/0\x07x"[..], Edge::More, Read::Answer(15, Answer::Colour(Slot::Background, [0; 3]))),
        (b"\x1b[?62;\r", Edge::More, Read::Drop(6)),
        (b"\x1b[?62;", Edge::Pause, Read::Wait),
        (b"\x1b[?62;", Edge::Late, Read::Drop(6)),
        // An ESC before the terminal's words is the Escape key; before `ESC [ 6` it waits for the last byte.
        (b"\x1b\x1b]11;rgb:0/0/0\x07", Edge::More, key(1, "esc", None)),
        (b"\x1b\x1b[?62", Edge::More, key(1, "esc", None)),
        (b"\x1b\x1b[?62c", Edge::More, key(1, "esc", None)),
        (b"\x1b\x1b[6", Edge::Pause, Read::Wait),
        (b"\x1b\x1b[6", Edge::Late, key(1, "esc", None)),
        (b"\x1b\x1b[6~", Edge::More, key(5, "M-pgdn", None)),
        (b"\x1b\x1b[6;20;9t", Edge::More, key(1, "esc", None)),
        // Else a key; a control byte breaks off a key's sequence, and is a key of its own.
        (b"\x1b[1;5", Edge::Pause, Read::Wait),
        (b"\x1b[1;5\x03A", Edge::More, key(5, "", None)),
        (b"\x03A", Edge::More, key(1, "C-c", None)),
        (b"\x1b\x1b[1;5\x03A", Edge::More, key(6, "", None)),
        // No other byte does: DEL waits, and what is no part of a sequence (UTF-8, 0x80) is read into it.
        (b"\x1b[1\x7f", Edge::Pause, Read::Wait),
        (b"\x1b[1;5\xc3\xa9A", Edge::More, key(8, "up", up)),
        (b"\x1b[1\x80A", Edge::More, key(5, "up", up)),
    ] {
        assert_eq!(read(bytes, edge), is, "{:?}", String::from_utf8_lossy(bytes));
    }
    // Every control byte breaks off a key's sequence, and is not read into it.
    for c0 in 0..0x20 {
        assert_eq!(read(&[0x1b, b'[', b'1', b';', b'5', c0, b'A'], Edge::More), key(5, "", None), "{c0:#04x}");
    }
}

#[test]
fn terminal_mode_and_focus_reports_are_not_keys() {
    let report = |bytes: &[u8]| crate::keys::next(bytes, false, false);
    assert_eq!(next(b"\x1b]x\x07", false), Some((2, "M-]".into())));
    // The viewer reads its terminal's answer about a mode as an answer.
    assert_eq!(report(b"\x1b[?2027;2$y"), Some((11, Input::Report(Report::Mode(2027, 2)))));
    // And its window's gain and loss of the keys as that, not as a key.
    assert_eq!(report(b"\x1b[Ox"), Some((3, Input::Report(Report::Focus(false)))));
    // And its answer about the kitty protocol's flags in force (flag 1 among them, or not), and the mouse.
    assert_eq!(report(b"\x1b[?3u"), Some((5, Input::Report(Report::Keys(true)))));
    assert_eq!(report(b"\x1b[?4u"), Some((5, Input::Report(Report::Keys(false)))));
    let mouse = Report::Mouse { button: 0, x: 3, y: 4, release: true };
    assert_eq!(report(b"\x1b[<0;3;4m"), Some((9, Input::Report(mouse))));
}

#[test]
fn a_viewer_asks_its_terminals_colours_one_set_at_a_time_and_tells_their_answers_from_keys() {
    use crate::sys::Winsize;
    use crate::term::{Colours, colour};
    use crate::view::Probe;
    use std::time::{Duration, Instant};
    let (t0, s) = (Instant::now(), Duration::from_secs);
    let ([dark, light], p1) = ([[0x10; 3], [0xf0; 3]], [0xcc, 4, 4]);
    let told = |background: Option<[u8; 3]>, palette1: Option<[u8; 3]>| {
        let mut colours = Colours { background, ..Colours::default() };
        colours.palette[1] = palette1;
        colours
    };
    let (background, cell) = (|rgb| Answer::Colour(Slot::Background, rgb), CellPx::new(9, 20).unwrap());
    let ws = |cols| Winsize { cols, rows: 24, xpixel: 0, ypixel: 0 };
    let got = |p: &Probe| (p.colours(), p.cell());
    let (a, b) = (ws(80), ws(81));
    // One set out at most: fifty turns (or changes of the terminal's size) while it is out ask once more, at its
    // device attributes' answer, which publishes what it heard (the colours, the cell); the set asked then hears only
    // its own, and a cell it was not told is none. A device attributes' answer with none out ends nothing, and an
    // answer then is no set's.
    let mut probe = Probe::new(a);
    assert_eq!(got(&probe), (None, None));
    assert!(probe.ask(t0));
    probe.hear(background(dark));
    probe.hear(Answer::Colour(Slot::Indexed(1), p1));
    probe.hear(Answer::Cell(cell));
    assert_eq!((0..50).filter(|_| probe.ask(t0)).count(), 0);
    assert!(!probe.over(false, t0 + s(9)) && got(&probe) == (None, None));
    assert!(probe.over(true, t0 + s(9)) && got(&probe) == (Some(told(Some(dark), Some(p1))), Some(cell)));
    probe.hear(background(light));
    assert!(!probe.over(true, t0 + s(10)) && got(&probe) == (Some(told(Some(light), None)), None));
    assert!(!probe.over(true, t0 + s(10)));
    probe.hear(background(dark));
    probe.hear(Answer::Cell(cell));
    assert!(probe.ask(t0 + s(11)));
    assert!(!probe.over(true, t0 + s(11)) && got(&probe) == (Some(Colours::default()), None));
    // A→B→A while a set is out clears the cell at once, discards the stale answer, and asks once more.
    assert!(probe.ask(t0 + s(12)));
    probe.hear(Answer::Cell(cell));
    assert!(!probe.over(true, t0 + s(12)) && probe.cell() == Some(cell));
    assert!(probe.ask(t0 + s(13)));
    probe.hear(Answer::Cell(cell));
    assert!(!probe.seen(b, t0 + s(13)) && probe.cell().is_none() && !probe.seen(a, t0 + s(13)));
    assert!(probe.over(true, t0 + s(13)) && probe.cell().is_none());
    probe.hear(Answer::Cell(cell));
    assert!(!probe.over(true, t0 + s(14)) && probe.cell() == Some(cell));
    assert!(!probe.seen(a, t0 + s(15)) && probe.cell() == Some(cell));
    assert!(probe.seen(b, t0 + s(15)) && probe.cell().is_none());
    // Past its deadline a set is published as far as it was answered, and the questions are asked no more: not the
    // turn that waited, nor a later one; a later resize still clears the cell.
    let mut probe = Probe::new(a);
    probe.ask(t0);
    probe.hear(background(dark));
    probe.hear(Answer::Cell(cell));
    assert!(!probe.ask(t0 + s(1)) && !probe.over(false, t0 + s(10)) && probe.stopped());
    assert_eq!(got(&probe), (Some(told(Some(dark), None)), Some(cell)));
    probe.hear(background(light));
    assert!(!probe.over(true, t0 + s(11)) && !probe.ask(t0 + s(12)));
    assert!(!probe.seen(b, t0 + s(12)) && got(&probe) == (Some(told(Some(dark), None)), None));
    // The deadline wins: a device attributes' answer read after it (before the turn that would see it) ends the set
    // as missed, and the set that waited is not asked.
    let mut probe = Probe::new(a);
    assert!(probe.ask(t0) && !probe.ask(t0 + s(1)) && !probe.over(true, t0 + s(10)) && probe.stopped());
    assert_eq!(got(&probe), (Some(Colours::default()), None));
    assert!(!probe.ask(t0 + s(11)) && !probe.over(true, t0 + s(11)));
    // An answer is begun by its head, and is then a colour's value, `rgb:` (three parts of 1 to 4 hex digits),
    // `rgba:` (four) or `#` (3, 6, 9 or 12), then BEL or ST.
    use crate::keys::Edge;
    let answer = b"\x1b]11;rgb:ffff/ffff/ffff";
    let with = |more: &[u8]| [&answer[..], more].concat();
    let rgba = b"\x1b]11;rgba:0000/0000/0000/dddd\x1b\\";
    let taken = |bytes: &[u8], slot, value| {
        (bytes.to_vec(), Edge::More, Read::Answer(bytes.len(), Answer::Colour(slot, colour(value).unwrap())))
    };
    let white = Answer::Colour(Slot::Background, [255; 3]);
    for (bytes, edge, is) in [
        taken(b"\x1b]11;rgb:ffff/ffff/ffff\x07", Slot::Background, "rgb:ffff/ffff/ffff"),
        taken(b"\x1b]10;rgb:f/0f/abc\x1b\\", Slot::Foreground, "rgb:f/0f/abc"),
        taken(b"\x1b]10;#fff\x07", Slot::Foreground, "#fff"),
        taken(b"\x1b]10;#ffffff000000\x07", Slot::Foreground, "#ffffff000000"),
        taken(b"\x1b]4;255;rgb:0/0/0\x07", Slot::Indexed(255), "rgb:0/0/0"),
        taken(rgba, Slot::Background, "rgb:0000/0000/0000"),
        (with(b"\x1b\\q"), Edge::More, Read::Answer(25, white)),
        // Begun, it waits for its end whatever the time between its bytes, to its deadline.
        (b"\x1b]11;".to_vec(), Edge::Pause, Read::Wait),
        (with(b"\x1b"), Edge::Pause, Read::Wait),
        (with(b"\x1b"), Edge::Late, Read::Drop(23)),
        (with(b""), Edge::Late, Read::Drop(23)),
        // It is read to its end, then judged: a value that is none is dropped whole (a 5th digit; a 4th part; a bad
        // alpha; a value not whole; another form), and a lone ESC ends it as ST does (its value judged, the ESC next).
        // A key typed after a reply cut short is its value, and waits with it.
        (with(b"q"), Edge::Pause, Read::Wait),
        (b"\x1b]11;rgb:ffff/ff\x1b[A".to_vec(), Edge::Pause, Read::Drop(16)),
        (with(b"\x1b[A"), Edge::Pause, Read::Answer(23, white)),
        (b"\x1b]11;rgb:fffff/0/0\x07q".to_vec(), Edge::More, Read::Drop(19)),
        (b"\x1b]11;rgb:0/0/0/0\x07".to_vec(), Edge::More, Read::Drop(17)),
        (b"\x1b]11;rgba:ffff/ffff/ffff/junk\x07".to_vec(), Edge::More, Read::Drop(30)),
        (b"\x1b]11;rgba:ffff/ffff/ffff\x07".to_vec(), Edge::More, Read::Drop(25)),
        (b"\x1b]11;#ffff\x07".to_vec(), Edge::More, Read::Drop(11)),
        (b"\x1b]11;red\x1b\\".to_vec(), Edge::More, Read::Drop(10)),
        (b"\x1b]11;rgbx".to_vec(), Edge::More, Read::Wait),
        // Another control byte breaks it off: it and those after it are keys (Enter, Ctrl-A, CAN); so do 64 bytes
        // of value with no end, at the 64th.
        (with(b"q\r"), Edge::More, Read::Drop(24)),
        (with(b"\x01\x07"), Edge::More, Read::Drop(23)),
        (with(b"\x18"), Edge::More, Read::Drop(23)),
        ([&b"\x1b]11;"[..], &[b'f'; 64]].concat(), Edge::More, Read::Wait),
        ([&b"\x1b]11;"[..], &[b'f'; 65]].concat(), Edge::More, Read::Drop(69)),
        // Before it is begun, what may become one waits only for more at once; else it is keys (Alt-]).
        (b"\x1b]4;25".to_vec(), Edge::More, Read::Wait),
        (b"\x1b]4;25".to_vec(), Edge::Pause, key(2, "M-]", None)),
        (b"\x1b]4;256;rgb:0/0/0\x07".to_vec(), Edge::More, key(2, "M-]", None)),
        (b"\x1b]12;rgb:0/0/0\x07".to_vec(), Edge::More, key(2, "M-]", None)),
        (b"\x1b]xy".to_vec(), Edge::More, key(2, "M-]", None)),
        (b"\x1b".to_vec(), Edge::More, Read::Wait),
        (b"\x1b".to_vec(), Edge::Pause, key(1, "esc", None)),
    ] {
        assert_eq!(read(&bytes, edge), is, "{:?}", String::from_utf8_lossy(&bytes));
    }
    // Cut anywhere after its head, a whole one waits for the rest (the kitty protocol's keys: no quiet ends it).
    for cut in 5..rgba.len() {
        assert_eq!(read(&rgba[..cut], Edge::Pause), Read::Wait, "{cut}");
    }
    // The answer about the cell (`CSI 6 ; H ; W t`) is a control sequence, read to its last byte as fux-vt reads one: one
    // whose first number is 6 and last byte `t` is `6 ; H ; W`, H and W 1 to 65535, or dropped whole; one of another
    // last byte is a key (Ctrl-PgDn). Its first number is as fux-vt parts it from the rest (at `;`, `:` or an
    // intermediate byte). Cut after its first byte it waits for the rest, whatever came before (no key reader's limit);
    // before, it is Alt-[ when no more comes at once.
    let whole = b"\x1b[6;20;9t";
    for cut in 2..whole.len() {
        let quiet = if cut < 3 { key(2, "M-[", None) } else { Read::Wait };
        assert_eq!((read(&whole[..cut], Edge::More), read(&whole[..cut], Edge::Pause)), (Read::Wait, quiet), "{cut}");
    }
    let press = |code, last| Some(Event { key: (code, last), shifted: None, phase: Phase::Press, alone: false });
    let (sized, dropped) = (
        |length, w, h| Read::Answer(length, Answer::Cell(CellPx::new(w, h).unwrap())),
        |bytes: &'static [u8]| (bytes, Edge::More, Read::Drop(bytes.len())),
    );
    for (bytes, edge, is) in [
        (&whole[..], Edge::More, Read::Answer(9, Answer::Cell(cell))),
        (b"\x1b[6;65535;1tq", Edge::More, sized(12, 1, 65535)),
        (b"\x1b[6;020;09t", Edge::More, Read::Answer(11, Answer::Cell(cell))),
        // Broken off by a byte that cannot be in it (it and those after it are keys), or its deadline.
        (b"\x1b[6;20;\r", Edge::More, Read::Drop(7)),
        (b"\x1b[6;20;9", Edge::Late, Read::Drop(8)),
        // Junk, dropped whole: a number past 65535, a 0, a fourth number, a sign, none.
        dropped(b"\x1b[6;20;65536t"),
        dropped(b"\x1b[6;0;9t"),
        dropped(b"\x1b[6;20;9;1t"),
        dropped(b"\x1b[6;+2;9t"),
        dropped(b"\x1b[6t"),
        // (Read as fux-vt parts them: an intermediate byte, a part after a colon.)
        dropped(b"\x1b[6$t"),
        dropped(b"\x1b[6:0;20;9t"),
        (b"\x1b[6$tq", Edge::More, Read::Drop(5)),
        (b"\x1b[006;20;9t", Edge::More, Read::Answer(11, Answer::Cell(cell))),
        (b"\x1b[00", Edge::More, Read::Wait),
        // Keys (Ctrl-PgDn, PgDn, Up, a sequence of another last byte), and another first number.
        (b"\x1b[6;5~", Edge::More, key(6, "C-pgdn", press(6, b'~'))),
        (b"\x1b[6~", Edge::More, key(4, "pgdn", press(6, b'~'))),
        (b"\x1b[A", Edge::More, key(3, "up", press(1, b'A'))),
        (b"\x1b[6;20;9q", Edge::More, key(9, "", None)),
        (b"\x1b[4;20;9t", Edge::More, key(9, "", None)),
    ] {
        assert_eq!(read(bytes, edge), is, "{:?}", String::from_utf8_lossy(bytes));
    }
}

#[test]
fn a_program_says_how_it_wants_keys_told() {
    let asked = |bytes: &str| {
        let mut term = Term::new(9, 2);
        term.feed(bytes.as_bytes());
        (String::from_utf8(term.take(0).reply).unwrap(), files::modes(&term))
    };
    // The protocol's own examples: flags are set, set aside and come back; setting adds or
    // takes bits; going back past the first is no flags; the two screens have their own.
    assert_eq!(asked("\x1b[?u\x1b[>1u\x1b[?u\x1b[<u\x1b[?u").0, "\x1b[?0u\x1b[?1u\x1b[?0u");
    assert_eq!(asked("\x1b[=1u\x1b[>5u\x1b[?u\x1b[<1u\x1b[?u\x1b[<9u\x1b[?u").0, "\x1b[?5u\x1b[?1u\x1b[?0u");
    assert_eq!(asked("\x1b[=1;1u\x1b[=4;2u\x1b[?u\x1b[=1;3u\x1b[?u\x1b[=0u\x1b[?u").0, "\x1b[?5u\x1b[?4u\x1b[?0u");
    assert_eq!(asked("\x1b[>1u\x1b[?1049h\x1b[?u\x1b[>4u\x1b[?u\x1b[?1049l\x1b[?u").0, "\x1b[?0u\x1b[?4u\x1b[?1u");
    // All five of the protocol's flags can be in force, and no number past them.
    assert_eq!(asked("\x1b[>31u\x1b[?u\x1b[=256u\x1b[?u\x1b[=127u\x1b[?u").0, "\x1b[?31u\x1b[?0u\x1b[?31u");
    // What a key's sequence says beyond its name: which key, pressed, held or let go, and
    // whether it is a modifier by itself. Bytes in the old form say none of it.
    let event = |raw: &[u8]| match crate::keys::next(raw, true, false) {
        Some((_, Input::Key(_, event))) => event,
        _ => None,
    };
    let is = |key, shifted, phase, alone| Some(Event { key, shifted, phase, alone });
    assert_eq!(event(b"\x1b[97;1:3u"), is((97, b'u'), None, Phase::Release, false));
    assert_eq!(event(b"\x1b[98;5u"), is((98, b'u'), None, Phase::Press, false));
    assert_eq!(event(b"\x1b[97:65;2:2;65u"), is((97, b'u'), Some((65, b'u')), Phase::Repeat, false));
    // (A phase that is no number is a press; a number not 1 to 3 is another phase.)
    let phase = |raw: &[u8]| event(raw).map(|event| event.phase);
    assert_eq!((phase(b"\x1b[97;1:999u"), phase(b"\x1b[97;1:4u")), (Some(Phase::Press), Some(Phase::Other)));
    // (A sign let go is told by its key's number and its own: pressed, it was told by its own alone.)
    let sign = |event: Event| (event.key, event.shifted);
    assert_eq!(event(b"\x1b[49:33;2:3u").map(sign), event(b"!").map(|event| ((49, b'u'), Some(event.key))));
    assert_eq!(event(b"\x1b[57358u"), is((57358, b'u'), None, Phase::Press, true));
    // A key with much text is one key, also when it comes in two pieces.
    let long = format!("\x1b[97;;{}", "97:".repeat(24));
    assert_eq!(next(long.as_bytes(), false), None);
    assert_eq!(next(format!("{long}97u").as_bytes(), false), Some((long.len() + 3, "a".into())));
    assert_eq!(event(b"\x1b[57441;2u"), is((57441, b'u'), None, Phase::Press, true));
    assert_eq!(event(b"\x1b[1;5:3A"), is((1, b'A'), None, Phase::Release, false));
    assert_eq!(
        (event(b"A"), event(b"\x1b[<0;1;1M"), event(b"\x1ba")),
        (is((97, b'u'), None, Phase::Press, false), None, None)
    );
    // Text with no key (number 0, the text after it) is no key: nothing is down, nothing to let go.
    assert_eq!((event(b"\x1b[0;;229u"), next(b"\x1b[0;;229u", true)), (None, Some((9, String::new()))));
    // Going back takes a count: none given is one, 0 is none.
    assert_eq!(asked("\x1b[=4u\x1b[>1u\x1b[<0u\x1b[?u\x1b[<u\x1b[?u").0, "\x1b[?1u\x1b[?4u");
    // What is kept aside is bounded at 16: of 17, the oldest (4) is gone, and the 16 come back in turn.
    let deep = format!("\x1b[=4u{}{}\x1b[?u\x1b[<u\x1b[?u", "\x1b[>1u".repeat(17), "\x1b[<u".repeat(16));
    assert_eq!(asked(&deep).0, "\x1b[?1u\x1b[?0u");
    // A cursor saved and put back the old way (`CSI s`, `CSI u`) is another matter and stays one.
    assert_eq!(asked("\x1b[>1u\x1b[s\x1b[u\x1b[?u").0, "\x1b[?1u");
    // The flags in force are a word among the modes, and a reader of those words has them.
    for screen in ["", "\x1b[?1049h"] {
        let words = asked(&format!("{screen}\x1b[>5u")).1;
        let reader = crate::term::Modes::parse(&words);
        assert!(words.ends_with("keys5") && reader.keys == 5, "{words}");
    }
    assert!(!asked("x").1.contains("keys"));
    // The viewer still finds its keys in that protocol's forms, and tells apart what the old forms cannot.
    let name = |bytes: &str| next(bytes.as_bytes(), true).map(|(length, name)| (length == bytes.len(), name));
    for (bytes, key) in [
        ("\x1b[98;5u", "C-b"),
        ("\x1b[105;5u", "C-i"),
        ("\t", "tab"),
        ("\x1b[13;2u", "S-enter"),
        ("\r", "enter"),
        ("\x1b[27u", "esc"),
        ("\x1b[97;3u", "M-a"),
        ("\x1b[97:65;6u", "C-S-a"),
        ("\x1b[65;6u", "C-S-a"),
        ("\x1b[118;1:1u", "v"),
        ("\x1b[1;5:1A", "C-up"),
        ("\x1b[3;133~", "C-delete"),
        ("\x1b[97;9u", ""),
        ("\x1b[57441u", ""),
        // A key has one name, in the old form and in the new: held keys in one order, a sign
        // that needs Shift by the sign, a letter of another alphabet by the key it shares with
        // ours, the keypad's keys as the keys they double.
        ("\x1b\x02", "C-M-b"),
        ("\x1b[98;7u", "C-M-b"),
        ("\x1b#", "M-#"),
        ("\x1b[51:35;4u", "M-#"),
        ("\x1bA", "M-S-a"),
        ("\x1b[97:65;4u", "M-S-a"),
        ("\x1b[1080::98;5u", "C-b"),
        // (And by itself where that key is no letter of ours: é on the key that is our `2`.)
        ("\u{e9}", "\u{e9}"),
        ("\x1b[233::50u", "\u{e9}"),
        ("\u{c9}", "S-\u{e9}"),
        ("\x1b[233:201:50;2u", "S-\u{e9}"),
        ("\x1b[5~", "pgup"),
        ("\x1b[57421u", "pgup"),
        ("\x1b[57399u", "0"),
        ("\x1b[57414u", "enter"),
    ] {
        assert_eq!(name(bytes), Some((true, key.to_string())), "{bytes:?}");
    }
}

#[test]
fn a_carrier_is_told_a_keys_name_and_whether_it_goes_down() {
    // A key in the old form and in the kitty protocol's has one name, whatever locks are on. A key let
    // go, and Ctrl or Shift by itself, are no key going down.
    for (bytes, name, down) in [
        (&b"\x1d"[..], "C-]", true),
        (b"\x1b[93;5u", "C-]", true),
        (b"\x1b[93;69u", "C-]", true),
        (b"\x1b[93;5:2u", "C-]", true),
        (b"\x1b[93;5:3u", "C-]", false),
        (b"\x1b[93;5:4u", "C-]", true),
        (b".", "dot", true),
        (b"\x1b[46u", "dot", true),
        (b"\x1b[46;1:3u", "dot", false),
        (b"\x1b[57442;5u", "", false),
        (b"\x1b[200~", "paste-start", true),
        // No byte breaks off what it reads to the sequence's last byte: a report (the mouse no key going down), or a
        // key with what is no part of one in it.
        (b"\x1b[?1\x03c", "", true),
        (b"\x1b[<0;1;1;\x03M", "", false),
        (b"\x1b[1;5\xc3\xa9A", "up", true),
        (b"\x1b[1\x80A", "up", true),
    ] {
        assert_eq!(crate::key(bytes, false), Some((bytes.len(), name.to_string(), down)), "{bytes:?}");
    }
    // It is the first key of what was sent; half a key is none yet, and an Escape is one when no more comes.
    assert_eq!(crate::key(b"\x1d.", false), Some((1, "C-]".into(), true)));
    assert_eq!((crate::key(b"\x1b[93;", false), crate::key(b"\x1b", false)), (None, None));
    assert_eq!(crate::key(b"\x1b", true), Some((1, "esc".into(), true)));
    assert_eq!(crate::key(b"\x1b[1\x7f", true), None);
}

#[test]
fn keys_have_the_names_of_their_files() {
    let name = |bytes: &[u8]| next(bytes, true);
    for (bytes, expected) in [
        (&b"\x02"[..], "C-b"),
        (b"v", "v"),
        (b"H", "S-h"),
        (b"\x1b[A", "up"),
        (b"\x1bOA", "up"),
        (b"\x1b[1;5D", "C-left"),
        (b"\x1b[15~", "f5"),
        (b"\x1b[15;2~", "S-f5"),
        (b"\x1b[1;2P", "S-f1"),
        (b"\x1bOP", "f1"),
        // The keypad's 0 in application mode is the program's, not F1.
        (b"\x1bOp", ""),
        (b"\x1b[", "M-["),
        (b"\x1bx", "M-x"),
        (b"\x1b", "esc"),
        (b"/", "slash"),
        ("é".as_bytes(), "é"),
        // A capital is Shift and the small letter in the old form and in the new, whatever the alphabet.
        ("É".as_bytes(), "S-é"),
        (b"\x1b[233;2u", "S-é"),
        ("\x1bÉ".as_bytes(), "M-S-é"),
        (b"\x1b[233;4u", "M-S-é"),
        // A letter of another alphabet is named by the key it shares with ours, if the terminal tells
        // it; a sign outside ASCII is no letter, and is itself in the new form as in the old.
        (b"\x1b[1092::97u", "a"),
        ("§".as_bytes(), "§"),
        (b"\x1b[167::96u", "§"),
        (b"\x1b[200~", "paste-start"),
    ] {
        assert_eq!(name(bytes), Some((bytes.len(), expected.to_string())));
    }
    assert_eq!(crate::keys::next(b"\x1b[?62;4c", true, false), Some((8, Input::Report(Report::Attributes(true)))));
    assert_eq!(crate::keys::next(b"\x1b[?62;22c", true, false), Some((9, Input::Report(Report::Attributes(false)))));
    assert_eq!(next(b"\x1b[20", true), None, "half a sequence waits for the rest, however long");
    // Alt with a character of several bytes, of which not all have come yet, waits for the rest
    // as the character by itself does.
    assert_eq!(next(b"\x1b\xc3", false), None);
    assert_eq!(next("\x1bé".as_bytes(), false), Some((3, "M-é".to_string())));
    // And so when nothing more came for a moment: half a character is no key, however late its rest
    // is. A byte that is none of its ends the wait, and is a key of its own.
    for half in [&b"\xc3"[..], b"\xe2\x82", b"\xf0\x9f\x98", b"\x1b\xc3"] {
        assert_eq!(next(half, true), None, "{half:?}");
    }
    assert_eq!((next(b"\xe2a", true), next(b"\xff", true)), (Some((1, String::new())), Some((1, String::new()))));
}

#[test]
fn a_run_of_esc_bytes_is_the_escape_key_again_and_again_and_no_key_of_a_long_name() {
    // Many ESC at once (a paste on a terminal that does not mark pastes): each is the key `esc`,
    // told at once, until two are left, which are Alt with Escape if nothing more comes.
    let run = [0x1b; 2000];
    for whole in [true, false] {
        assert_eq!(next(&run, whole), Some((1, "esc".to_string())));
    }
    let (mut at, mut longest) = (0, 0);
    while let Some((length, name)) = next(&run[at..], true) {
        (at, longest) = (at + length, longest.max(name.len()));
    }
    assert_eq!((at, longest), (run.len(), "M-esc".len()));
    assert_eq!((next(b"\x1b\x1b", true), next(b"\x1b\x1b", false)), (Some((2, "M-esc".into())), None));
    // Alt with a key that is a sequence is still that.
    assert_eq!(next(b"\x1b\x1b[A", false), Some((4, "M-up".into())));
    assert_eq!(next(b"\x1b\x1b\x1b[A", false), Some((1, "esc".into())));
}

#[test]
fn a_run_is_its_file_to_the_byte_or_none() {
    let dir = std::env::temp_dir().join(format!("fux-run-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (run, digits) = (dir.join("run"), "0123456789abcdef0123456789abcdef");
    assert_eq!(crate::run_of(&dir), None);
    std::fs::write(&run, format!("{digits}\n")).unwrap();
    assert_eq!(crate::run_of(&dir), Some(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef));
    // The same number written another way is no run: one digit, no line end or two, a digit more
    // or fewer, capitals, a sign or a blank where a digit is.
    let (upper, fewer) = (digits.to_uppercase(), &digits[1..]);
    let ends = ["1\n".into(), digits.into(), format!("{digits}\n\n"), format!("{digits}0\n"), format!("{fewer}\n")];
    for other in ends.into_iter().chain([format!("{upper}\n"), format!("+{fewer}\n"), format!(" {fewer}\n")]) {
        std::fs::write(&run, &other).unwrap();
        assert_eq!(crate::run_of(&dir), None, "{other:?}");
    }
    // Nor is what a link of the name leads to, nor a FIFO there (which holds no reader).
    std::fs::write(dir.join("other"), format!("{digits}\n")).unwrap();
    std::fs::remove_file(&run).unwrap();
    std::os::unix::fs::symlink("other", &run).unwrap();
    assert_eq!(crate::run_of(&dir), None);
    let _fifo = crate::sys::fifo(&run).unwrap();
    assert_eq!(crate::run_of(&dir), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_round_of_writing_comes_40_times_a_second_under_output_and_up_to_125_times_when_it_trickles() {
    use crate::holder::{Dirty, round_due};
    use std::time::{Duration, Instant};
    let (t, ms) = (Instant::now(), Duration::from_millis);
    let at = |n: u64| t + Duration::from_micros(n * 100);
    // Nothing unwritten, no round.
    assert_eq!(round_due(at(100), Dirty::Clean, t, 1, false), None);
    // Prompt interactive echo publishes immediately while budget remains, unless drawing (mode 2026).
    assert_eq!(round_due(at(10), Dirty::Prompt(at(10)), t, 1, false), Some(Duration::ZERO));
    assert_eq!(round_due(at(100), Dirty::Prompt(at(1)), t, 0, false), Some(ms(15)));
    assert_eq!(round_due(at(1000), Dirty::Prompt(at(10)), at(900), 1, true), Some(ms(401)));
    // A budget spent: 25 ms after the last round, whenever it was heard. Output still coming: it is
    // waited for to go quiet a millisecond, but not past those 25 ms.
    assert_eq!(round_due(at(100), Dirty::Active { first: at(1), heard: at(2) }, t, 0, false), Some(ms(15)));
    assert_eq!(round_due(at(100), Dirty::Active { first: at(1), heard: at(100) }, t, 1, false), Some(ms(1)));
    assert_eq!(
        round_due(at(245), Dirty::Active { first: at(1), heard: at(245) }, t, 1, false),
        Some(Duration::from_micros(500))
    );
    // Gone quiet: 8 ms after the last round at the soonest, and at once from then.
    assert_eq!(round_due(at(30), Dirty::Active { first: at(1), heard: at(1) }, t, 1, false), Some(ms(5)));
    assert_eq!(round_due(at(85), Dirty::Active { first: at(1), heard: at(75) }, t, 1, false), Some(Duration::ZERO));
    // Drawing: half a second after what is not written began, however it was heard or written,
    // also when the read budget between screens is spent.
    assert_eq!(round_due(at(1000), Dirty::Active { first: at(10), heard: at(1000) }, at(900), 1, true), Some(ms(401)));
    assert_eq!(round_due(at(1000), Dirty::Active { first: at(100), heard: at(1000) }, at(900), 0, true), Some(ms(410)));
    assert_eq!(
        round_due(at(5010), Dirty::Active { first: at(10), heard: at(5010) }, at(900), 0, true),
        Some(Duration::ZERO)
    );
}

#[test]
fn the_holders_loop_looks_every_2_s_refills_25_ms_after_the_last_fill_and_writes_rounds_when_due() {
    use crate::holder::{Dirty, Pace, Tick};
    use std::time::{Duration, Instant};
    let (t, ms) = (Instant::now(), Duration::from_millis);
    let (mut pace, at) = (Pace::new([t; 3]), |n: u64| t + ms(n));
    let whole = pace.budget;
    // Nothing to do: a wait for the look, 2 s on; then the look, and the next 2 s on.
    assert_eq!(pace.next(at(0), false), Tick::Wait(2000));
    assert_eq!((pace.next(at(2000), false), pace.next(at(2000), false)), (Tick::Look, Tick::Wait(2000)));
    // A budget read out is whole again 25 ms after the last time it was (at once, past that).
    pace.budget = 0;
    assert_eq!((pace.next(at(2000), false), pace.budget), (Tick::Wait(0), whole));
    pace.budget = 0;
    assert_eq!((pace.next(at(2010), false), pace.budget), (Tick::Wait(15), 0));
    assert_eq!((pace.next(at(2025), false), pace.budget), (Tick::Wait(0), whole));
    // A change is written 25 ms after the last round (at once, past that), or 8 ms once the program went quiet.
    pace.mark_dirty(at(2030));
    assert_eq!(pace.next(at(2030), false), Tick::Round);
    pace.published(at(2030));
    (pace.dirty, pace.budget) = (Dirty::Active { first: at(2031), heard: at(2031) }, 1);
    assert_eq!((pace.next(at(2031), false), pace.next(at(2038), false)), (Tick::Wait(7), Tick::Round));
    // Small interactive echo right after typing publishes immediately; follow-up output after that
    // publish (and pastes or large writes) coalesces normally.
    pace.published(at(2038));
    pace.on_input(at(2039), 1);
    pace.on_output(at(2039), 1);
    assert_eq!(pace.next(at(2039), false), Tick::Round);
    assert_eq!(pace.next(at(2039), true), Tick::Wait(500));
    pace.published(at(2039));
    pace.on_output(at(2040), 16);
    assert_eq!(pace.next(at(2040), false), Tick::Wait(7));
    pace.published(at(2040));
    pace.on_input(at(2041), 4096);
    pace.on_output(at(2041), 16);
    assert_eq!(pace.next(at(2041), false), Tick::Wait(7));
    // Written, nothing is due but the look; a program that draws is shown half a second after a change.
    pace.published(at(2041));
    assert_eq!((pace.next(at(2041), false), pace.budget), (Tick::Wait(1959), whole));
    pace.mark_dirty(at(2042));
    assert_eq!((pace.next(at(2042), true), pace.next(at(2542), true)), (Tick::Wait(500), Tick::Round));
}

/// A pane's directory as a map, where `fail` in 1000 writes fail (a history append or `alt` removal part way), and
/// `ops` has each, with whether it was done; `refuse` fails the next write of that name. Changes come while
/// `generation` is odd; `shown` turns to a whole alt.
pub(crate) struct Fake {
    files: std::collections::BTreeMap<String, Vec<u8>>,
    rng: input_prop::Rng,
    fail: usize,
    refuse: Option<&'static str>,
    ops: Vec<(String, bool)>,
}

impl Fake {
    fn new(seed: u64, fail: usize) -> Self {
        let files = ["main", "in", "ctl"].map(|name| (name.to_string(), Vec::new())).into();
        Fake { files, rng: input_prop::Rng(!seed), fail, refuse: None, ops: Vec::new() }
    }

    fn generation(&self) -> u64 {
        self.files.get("generation").map_or(0, |n| String::from_utf8_lossy(n).trim().parse().unwrap())
    }

    fn op(&mut self, name: &str) -> std::io::Result<()> {
        assert!(name == "generation" || self.generation() % 2 == 1, "{name} written while generation is even");
        let ok = self.refuse.take_if(|refused| *refused == name).is_none() && self.rng.pick(1000) >= self.fail;
        self.ops.push((name.into(), ok));
        if ok { Ok(()) } else { Err(std::io::Error::other("no room")) }
    }

    pub(crate) fn put(&mut self, name: &str, bytes: Option<&[u8]>) -> std::io::Result<()> {
        let done = self.op(name);
        let alt = |file: &String| file.starts_with("alt/");
        match (name, bytes) {
            ("alt", None) if done.is_err() => self.files.retain(|file, _| !alt(file) || self.rng.bool()),
            _ if done.is_err() => {}
            ("alt", None) => self.files.retain(|file, _| file != "alt" && !alt(file)),
            ("shown", Some(b"alt")) if !crate::holder::ALT.iter().all(|f| self.files.contains_key(*f)) => {
                panic!("shown turned to an alt not whole")
            }
            ("history" | "main" | "alt", Some(_)) => _ = self.files.entry(name.into()).or_default(),
            (_, Some(bytes)) => _ = self.files.insert(name.into(), bytes.to_vec()),
            (_, None) => _ = self.files.remove(name),
        }
        done
    }

    pub(crate) fn append(&mut self, text: &[u8]) -> (usize, std::io::Result<()>) {
        let done = self.op("history+");
        let n = if done.is_ok() { text.len() } else { self.rng.pick(text.len().max(1)) };
        self.files.entry("history".into()).or_default().extend_from_slice(&text[..n]);
        (n, done)
    }
}

#[test]
fn a_round_writes_history_first_fills_alt_before_shown_turns_to_it_and_state_and_generation_last() {
    let mut holder = crate::holder::Holder::new(Term::new(12, 3));
    holder.fake = Some(Fake::new(0, 0));
    let mut round = |bytes: &[u8], ended, names: &[&str]| {
        holder.term.feed(bytes);
        holder.fake.as_mut().unwrap().ops.clear();
        holder.publish(ended).unwrap();
        let ops: Vec<_> = holder.fake.as_ref().unwrap().ops.iter().map(|(op, _)| op.clone()).collect();
        assert_eq!(ops, names);
    };
    let pane = ["generation", "title", "marks", "marks.dropped", "size", "modes", "history"];
    let main = ["main/lines", "main/pictures", "main/screen", "main/screen.styled", "main/cursor"];
    let alt = [
        "alt",
        "alt/lines",
        "alt/pictures",
        "alt/screen",
        "alt/screen.styled",
        "alt/cursor",
        "shown",
        "clipboard",
        "state",
    ];
    let first = [&pane[..], &main, &alt, &["generation"]].concat();
    round(b"\x1b[?1049h\x1b[Hthere\x1b]52;c;aGk=\x07", None, &first);
    let last = ["shown", "alt", "cwd", "notice", "state", "in", "ctl", "generation"];
    let last = [&["generation", "history+"][..], &main[..1], &main[2..], &last].concat();
    round(b"\x1b[?1049l1\r\n2\r\n3\r\n4\r\n\x1b]7;file:///tmp\x07\x1b]9;hi\x07", Some("exited 3"), &last);
}

#[test]
fn a_round_whose_writes_fail_still_tries_state_keeps_the_fifos_and_leaves_generation_odd_on_every_seed() {
    // A holder fed output, whose writes fail at random, ended after 40 rounds: a round ends well (`generation`
    // even) when every write did, history's last try too; after a failed write only `state`, tried in every
    // round it changed; the FIFOs go after all else; `history` is a start of the emulator's, all of it when well.
    let pieces = concat!(
        "one line\r\n|two\r\nthree\r\n|\x1b[?1049h\x1b[Hthere|\x1b[?1049l|\x1b]0;a title\x07|\x1b]52;c;aGk=\x07|",
        "\x1b]7;file://localhost/tmp/x\x07|\x1b]7;file://elsewhere.invalid/y\x07|\x1b]9;hi\x07",
    );
    let pieces: Vec<&[u8]> = pieces.split('|').map(str::as_bytes).collect();
    // A title whose removal failed, gone meanwhile, is written again when the program sets it back.
    let mut holder = crate::holder::Holder::new(Term::new(12, 3));
    holder.fake = Some(Fake::new(0, 0));
    holder.term.feed(b"\x1b]0;A\x07");
    holder.publish(None).unwrap();
    holder.fake.as_mut().unwrap().refuse = Some("title");
    holder.term.feed(b"\x1b]0;\x07");
    assert!(holder.publish(None).is_err());
    holder.fake.as_mut().unwrap().files.remove("title");
    holder.term.feed(b"\x1b]0;A\x07");
    let (done, fake) = (holder.publish(None).is_ok(), holder.fake.as_ref().unwrap());
    assert!(done && fake.files.get("title").is_some_and(|title| title == b"A\n"), "{:?}", fake.ops);
    let mut tried = 0;
    for seed in 0..256 {
        println!("seed={seed}");
        let mut rng = input_prop::Rng(seed);
        let mut holder = crate::holder::Holder::new(Term::new(12, 3));
        // (Every seed's first `main/screen` fails: a round that ends well after it has the screen as it is.)
        let fake = Fake { refuse: Some("main/screen"), ..Fake::new(seed, [0, 50, 200, 500][rng.pick(4)]) };
        holder.fake = Some(fake);
        let (mut twin, mut history) = (Term::new(12, 3), Vec::new());
        for round in 0..60 {
            for piece in (0..rng.pick(4)).map(|_| *rng.choose(&pieces)).filter(|_| round < 40) {
                holder.term.feed(piece);
                twin.feed(piece);
                history.extend_from_slice(twin.take(0).history.as_bytes());
            }
            let ended = (round >= 40).then_some("exited 3");
            let fake = holder.fake.as_mut().unwrap();
            fake.fail = if round == 59 { 0 } else { fake.fail };
            let (was, state) = (fake.generation(), fake.files.get("state").cloned());
            fake.ops.clear();
            let result = holder.publish(ended);
            let (fake, done) = (holder.fake.as_ref().unwrap(), result.is_ok());
            let ops = &fake.ops;
            if was % 2 == 0 && !ops[0].1 {
                assert!(!done && fake.generation() == was && ops.len() == 1 && ops[0].0 == "generation", "{ops:?}");
                continue;
            }
            // (A history append that failed counts when no later one in the round wrote the rest.)
            let fine = |ops: &[(String, bool)]| {
                let last = ops.iter().rev().find(|(name, _)| name == "history+");
                ops.iter().all(|(name, ok)| *ok || name == "history+") && last.is_none_or(|(_, ok)| *ok)
            };
            assert_eq!((done, fake.generation() % 2 == 0), (fine(ops), fine(ops)), "{ops:?} {result:?}");
            if let Some(at) = ops.iter().position(|(name, ok)| !ok && name != "history+") {
                assert!(ops[at + 1..].iter().all(|(name, _)| name == "state"), "{ops:?}");
            }
            let stated = ops.iter().position(|(name, _)| name == "state");
            if state != Some(format!("{}\n", ended.unwrap_or("hungup")).into_bytes()) {
                tried += usize::from(!fine(&ops[..stated.expect("state is tried")]));
            }
            for (at, _) in ops.iter().enumerate().filter(|(_, (name, _))| name == "in" || name == "ctl") {
                assert!(ended.is_some() && fine(&ops[..at]), "the FIFOs went in {ops:?}");
            }
            let written = fake.files.get("history").cloned().unwrap_or_default();
            assert!(history.starts_with(&written) && (!done || written == history), "history: {written:?}");
            let screen = |alt| files::render(&holder.term, alt).map(|files| files.screen.into_bytes());
            let (main, alt, file) = (screen(Which::Main), screen(Which::Alt), |name: &str| fake.files.get(name));
            let shown = Some(if alt.is_some() { &b"alt"[..] } else { b"main" });
            let agree = file("main/screen") == main.as_ref() && file("alt/screen") == alt.as_ref();
            assert!(!done || (agree && file("shown").map(Vec::as_slice) == shown), "the screens: {ops:?}");
            if ended.is_some() && done {
                assert!(!fake.files.contains_key("in") && !fake.files.contains_key("ctl"));
                break;
            }
            assert!(round < 59, "the last round never ended well");
        }
    }
    // (The seeds reach rounds that try `state` after a write that failed.)
    assert!(tried > 20, "{tried}");
}

#[test]
fn a_line_that_never_ends_is_ended_at_8_mib_however_much_of_it_is_written_at_once() {
    // 17 MiB of one line, given to the holder whole: it is ended after 8 MiB of it, and after 8 MiB
    // of what follows, before a character rather than in it (`é` would straddle 16 MiB).
    let mut term = Term::new(80, 2);
    let line = format!("{}é{}\x1b]133;C\x07MARK\x1b]133;D\x07zz", "x".repeat((16 << 20) - 1), "y".repeat(1 << 20));
    let mut owed = Vec::new();
    for piece in line.as_bytes().chunks(1 << 20) {
        term.feed(piece);
        owed.extend_from_slice(term.take(0).history.as_bytes());
    }
    assert_eq!(crate::holder::end_lines(&mut term, &mut owed), 2);
    let lines: Vec<&[u8]> = owed.split(|byte| *byte == b'\n').collect();
    assert_eq!(lines.iter().map(|line| line.len()).collect::<Vec<_>>()[..2], [8 << 20, (8 << 20) - 1]);
    assert!(lines[2].starts_with("é".as_bytes()) && String::from_utf8(owed.clone()).is_ok());
    // The mark is where what it marked is in the third line: history's and then the screen's.
    let third = [lines[2], files::render(&term, Which::Main).unwrap().screen.replace('\n', "").as_bytes()].concat();
    let mark = term.marks().into_iter().find(|mark| matches!(mark.kind, crate::term::MarkKind::Output)).unwrap();
    assert_eq!((mark.line, &third[mark.byte..mark.byte + 4]), (2, &b"MARK"[..]));
}

#[test]
fn no_default_script_names_a_variable_right_before_a_character_that_is_not_ascii() {
    // macOS's sh is bash 3.2, which in a UTF-8 locale reads such a byte into the name: `"$cap…"` is
    // the unset `cap\342` and the rest of the `…`. A name followed by one of those is braced: `${cap}…`.
    for (name, script) in crate::keys::DEFAULT {
        let bytes = script.as_bytes();
        for (at, _) in bytes.iter().enumerate().filter(|(_, byte)| **byte == b'$') {
            let rest = &bytes[at + 1..];
            let word = rest.iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'_').count();
            let starts = rest.first().is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_');
            assert!(
                !(starts && rest.get(word).is_some_and(|b| !b.is_ascii())),
                "{name}: {}",
                &script[at..at + word + 1]
            );
        }
    }
}

#[test]
fn pure_notice_and_mouse_encoders_and_regular_file_edge_tracking() {
    use crate::term::{Modes, MouseMode};
    use crate::view::{Own, Seen, changed_file, mouse_escape, notice_escape};
    // Notice encoding: bell alone, OSC 9 with control stripping, and 200-char cap.
    assert_eq!(notice_escape("p", b"1\n"), "\x07");
    assert_eq!(notice_escape("p", b"2 hi\x07!\nignored"), "\x1b]9;p: hi!\x1b\\");
    let long = format!("3 {}\n", "a".repeat(250));
    assert_eq!(notice_escape("p", long.as_bytes()), format!("\x1b]9;p: {}\x1b\\", "a".repeat(200)));

    // Mouse encoding across Off, X10, SGR, and legacy X11 (release button 3 + coord > 223 => 0).
    let off = Modes::default();
    assert_eq!(mouse_escape(off, 0, 1, 1, false), None);
    let x10 = Modes { mouse: MouseMode::X10, ..off };
    assert_eq!(mouse_escape(x10, 0, 1, 1, false), Some(vec![0x1b, b'[', b'M', 32, 33, 33]));
    assert_eq!(mouse_escape(x10, 0, 1, 1, true), None);
    assert_eq!(mouse_escape(x10, 32, 1, 1, false), None);
    let sgr = Modes { mouse: MouseMode::Button, mouse_sgr: true, ..off };
    assert_eq!(mouse_escape(sgr, 0, 10, 20, true), Some(b"\x1b[<0;10;20m".to_vec()));
    let legacy = Modes { mouse: MouseMode::Button, ..off };
    assert_eq!(mouse_escape(legacy, 4, 224, 5, true), Some(vec![0x1b, b'[', b'M', (3 | 4) + 32, 0, 37]));

    // Edge-triggered regular file tracking: primes on Never, fires once on change, refuses symlinks.
    let base = crate::var("TMPDIR").or_else(|| Some(std::path::PathBuf::from(env!("OUT_DIR"))).filter(|p| p.is_dir()));
    let dir = Own(crate::unique(&base.unwrap_or_else(std::env::temp_dir), "fux-edge-").unwrap());
    let file = dir.0.join("clipboard");
    let secret = dir.0.join("secret");
    std::fs::write(&secret, "secret").unwrap();
    crate::replace(&file, b"first").unwrap();
    let stamp_of = |p: &std::path::Path| std::fs::symlink_metadata(p).ok().filter(|m| m.is_file()).map(crate::stamp);
    let mut seen = Seen::Never;
    assert_eq!(changed_file(&mut seen, &file, stamp_of(&file), 64), None);
    assert_eq!(changed_file(&mut seen, &file, stamp_of(&file), 64), None);
    crate::replace(&file, b"second").unwrap();
    assert_eq!(changed_file(&mut seen, &file, stamp_of(&file), 64), Some(b"second".to_vec()));
    assert_eq!(changed_file(&mut seen, &file, stamp_of(&file), 64), None);
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&secret, &file).unwrap();
    assert_eq!(changed_file(&mut seen, &file, stamp_of(&file), 64), None);
}

#[test]
fn replacing_a_pane_at_the_same_path_resets_clipboard_and_notice_without_replay() {
    use crate::sys::Winsize;
    use crate::view::{Own, View};
    use std::fs;
    use std::sync::mpsc;
    use std::time::Instant;

    let base = crate::var("TMPDIR").or_else(|| Some(std::path::PathBuf::from(env!("OUT_DIR"))).filter(|p| p.is_dir()));
    let root = Own(crate::unique(&base.unwrap_or_else(std::env::temp_dir), "fux-replace-").unwrap());
    let session = root.0.join("session");
    let pane = session.join("main/p");
    let make_pane = |run: &str, styled: &str, clip: &str, notice: &str| {
        let _ = fs::remove_dir_all(&pane);
        fs::create_dir_all(pane.join("shown")).unwrap();
        fs::write(pane.join("run"), format!("{run}\n")).unwrap();
        fs::write(pane.join("size"), "8 4\n").unwrap();
        fs::write(pane.join("shown/screen.styled"), styled).unwrap();
        crate::replace(pane.join("clipboard"), clip.as_bytes()).unwrap();
        crate::replace(pane.join("notice"), notice.as_bytes()).unwrap();
        crate::replace(pane.join("generation"), b"2\n").unwrap();
    };
    make_pane(
        "0123456789abcdef0123456789abcdef",
        "\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\\n",
        "old-clip",
        "1 old-note\n",
    );
    let size = Winsize { rows: 4, cols: 8, xpixel: 0, ypixel: 0 };
    let (master, slave) = crate::sys::pty(size).unwrap();
    let (tx, rx) = mpsc::channel();
    let mut view = View::new((session, "main".into(), root.0.join("keys"), Own(root.0.join("own"))), slave, tx, size);
    let drain = |v: &mut View| {
        v.unwritten = 0;
        rx.try_iter().collect::<String>()
    };
    let now = Instant::now();
    // Arrival on pane 1: primes clipboard & notice without forwarding them; draws the OSC 8 link.
    assert!(view.frame(|| now).unwrap());
    let f1 = drain(&mut view);
    assert!(f1.contains("\x1b]8;;https://example.com\x1b\\"), "{f1:?}");
    assert!(!f1.contains("\x1b]52;") && !f1.contains("\x1b]9;") && !f1.contains('\x07'), "{f1:?}");

    // Replace pane at the exact same path with a new run and pre-existing clipboard & notice.
    make_pane("fedcba9876543210fedcba9876543210", "fresh\n", "new-clip", "1 new-note\n");
    assert!(view.frame(|| now).unwrap());
    let f2 = drain(&mut view);
    assert!(f2.contains("fresh"), "{f2:?}");
    assert!(
        !f2.contains("\x1b]52;") && !f2.contains("\x1b]9;") && !f2.contains('\x07'),
        "replacement pane replayed pre-existing clipboard or notice: {f2:?}"
    );

    // Live updates on the replacement pane ARE forwarded once.
    crate::replace(pane.join("clipboard"), b"live").unwrap();
    crate::replace(pane.join("notice"), b"2 ping\n").unwrap();
    assert!(view.frame(|| now).unwrap());
    let f3 = drain(&mut view);
    assert!(f3.contains("\x1b]52;c;bGl2ZQ==\x07"), "{f3:?}");
    assert!(f3.contains("\x1b]9;p: ping\x1b\\"), "{f3:?}");
    drop(master);
}

/// Seeded property & metamorphic harness driving `View::keys`, `View::probed`, `View::ask`, and `View::frame` (resize)
/// without child shell processes or wall-clock sleeps.
/// Env knobs: `FUX_PROP_CASES=<N>` (per property; CI default keeps total < 1 s), `FUX_PROP_SEED=<u64>`.
mod input_prop {
    use crate::sys::Winsize;
    use crate::term::{CellPx, Colours, Slot};
    use crate::view::{ESCAPE_WAIT, Own, View};
    use std::fs::{self, File};
    use std::io::{self, Read};
    use std::{path::PathBuf, sync::atomic, sync::mpsc, time::Duration, time::Instant};

    pub(super) struct Rng(pub(super) u64);
    impl Rng {
        pub(super) fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }
        pub(super) fn pick(&mut self, n: usize) -> usize {
            // (Below n, so it fits; on 64 bits, the remainder of the whole number is as before.)
            usize::try_from(self.next() % n as u64).unwrap_or(0)
        }
        pub(super) fn bool(&mut self) -> bool {
            self.next() & 1 == 1
        }
        pub(super) fn choose<'a, T>(&mut self, items: &'a [T]) -> &'a T {
            &items[self.pick(items.len())]
        }
    }

    fn knob(name: &str, default: u64) -> u64 {
        match std::env::var(name) {
            Err(std::env::VarError::NotPresent) => default,
            Err(err) => panic!("{name}: {err}"),
            Ok(val) => val.parse().unwrap_or_else(|err| panic!("{name}={val:?}: {err}")),
        }
    }

    /// `Io(dt_ms, bytes, probe_first)`: advance simulated clock, optionally run `probed(false)`, append bytes, run `keys`.
    #[derive(Clone, Debug)]
    enum Step {
        Io(u64, Vec<u8>, bool),
        FinishScript,
        Resize,
    }
    fn feed(bytes: &[u8]) -> Step {
        Step::Io(0, bytes.to_vec(), true)
    }
    fn wait(ms: u64) -> Step {
        Step::Io(ms, Vec::new(), true)
    }
    fn da(ms: u64) -> Step {
        Step::Io(ms, b"\x1b[?62;22c".to_vec(), false)
    }

    #[derive(Debug, Default, PartialEq)]
    struct Out {
        pane: Vec<u8>,
        scripts: Vec<String>,
        asks: usize,
        colours: Option<Colours>,
        cell: Option<CellPx>,
        stopped: bool,
        carry: Vec<u8>,
    }
    struct Bench {
        root: PathBuf,
        fifo: File,
        pty: (File, File),
    }
    impl Drop for Bench {
        fn drop(&mut self) {
            if let Err(err) = fs::remove_dir_all(&self.root) {
                assert!(std::thread::panicking(), "cleanup {}: {err}", self.root.display());
                eprintln!("cleanup {}: {err}", self.root.display());
            }
        }
    }
    impl Bench {
        fn new(tag: &str) -> Self {
            static SEQ: atomic::AtomicUsize = atomic::AtomicUsize::new(0);
            let n = SEQ.fetch_add(1, atomic::Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("fux-prop-{}-{tag}-{n}", std::process::id()));
            let pane = root.join("session/main/p");
            fs::create_dir_all(&pane).unwrap();
            fs::write(pane.join("run"), "0123456789abcdef0123456789abcdef\n").unwrap();
            let fifo = crate::sys::fifo(pane.join("in")).unwrap();
            for (i, names) in [&[][..], &["esc"], &["M-pgdn"], &["esc", "M-pgdn", "C-b"]].iter().enumerate() {
                let dir = root.join(format!("k{i}"));
                fs::create_dir_all(&dir).unwrap();
                names.iter().for_each(|name| fs::write(dir.join(name), "").unwrap());
            }
            let pty = crate::sys::pty(Winsize { rows: 4, cols: 8, xpixel: 0, ypixel: 0 }).unwrap();
            Self { root, fifo, pty }
        }

        fn run(&mut self, modes: &str, key_set: usize, focus: bool, steps: &[Step]) -> Out {
            let p = |s: &str| self.root.join(s);
            let pane_dir = p("session/main/p");
            fs::write(pane_dir.join("modes"), modes).unwrap();
            let (mut size, (tx, rx)) = (Winsize { rows: 4, cols: 8, xpixel: 0, ypixel: 0 }, mpsc::channel());
            crate::sys::set_winsize(&self.pty.0, size).unwrap();
            let ids = (p("session"), "main".into(), p(&format!("k{key_set}")), Own(p("own")));
            let mut view = View::new(ids, self.pty.1.try_clone().unwrap(), tx, size);
            (view.hook, view.told_focus) = (Some(Vec::new()), focus.then_some(pane_dir));
            let (mut now, mut pane, mut scripts, mut buf) = (Instant::now(), Vec::new(), Vec::new(), [0u8; 8192]);
            let mut heard = now;
            view.ask(now);
            let mut pump = |v: &mut View, pane: &mut Vec<u8>, scripts: &mut Vec<String>, h, n: Instant, fin| {
                if fin && let Some(ran) = v.hook.as_mut() {
                    scripts.extend(ran.drain(..).map(|p| p.file_name().unwrap().to_string_lossy().into_owned()));
                }
                if !View::WAITING(v) && !v.carry.is_empty() {
                    v.keys(n.duration_since(h) >= ESCAPE_WAIT, || n);
                    loop {
                        match self.fifo.read(&mut buf) {
                            Ok(0) => panic!("unexpected EOF draining pane FIFO"),
                            Ok(k) => pane.extend_from_slice(&buf[..k]),
                            Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                            Err(err) => panic!("fifo drain failed: {err}"),
                        }
                    }
                }
            };
            for step in steps {
                match step {
                    Step::Io(ms, bytes, probe_first) => {
                        now += Duration::from_millis(*ms);
                        if *probe_first {
                            view.probed(false, now);
                        }
                        if !bytes.is_empty() {
                            view.carry.extend_from_slice(bytes);
                            heard = now;
                        }
                        pump(&mut view, &mut pane, &mut scripts, heard, now, false);
                    }
                    Step::FinishScript => {
                        view.probed(false, now);
                        pump(&mut view, &mut pane, &mut scripts, heard, now, true);
                    }
                    Step::Resize => {
                        size.cols = if size.cols == 8 { 9 } else { 8 };
                        crate::sys::set_winsize(&self.pty.0, size).unwrap();
                        view.unwritten = 0;
                        view.frame(|| now).unwrap();
                    }
                }
            }
            while View::WAITING(&view) {
                pump(&mut view, &mut pane, &mut scripts, heard, now, true);
            }
            let asks = rx.try_iter().collect::<String>().matches("\x1b[16t\x1b[c").count();
            let (colours, cell, stopped) = (view.asking.colours(), view.asking.cell(), view.asking.stopped());
            Out { pane, scripts, asks, colours, cell, stopped, carry: view.carry }
        }
    }

    fn bound(key_set: usize, name: &str) -> bool {
        matches!((key_set, name), (1 | 3.., "esc") | (2 | 3.., "M-pgdn") | (3.., "C-b"))
    }
    fn gen_key(rng: &mut Rng, kitty: bool, key_set: usize) -> (Vec<u8>, Option<&'static str>, usize) {
        let mk = |r: &[u8], n: Option<&'static str>, s| (r.to_vec(), n.filter(|k| bound(key_set, k)), s);
        let seq = words(
            "\x02 \x1b[A \x1bOA \x1b[6~ \x1b[6;5~ \x1b[15~ \x1b[97u \x1b[98;5u \x1b[27u \x1b[97:65;6u \x1ba \x1b\x1b[6~ \x1b\x1b[6;5~",
        );
        match rng.pick(if kitty { 5 } else { 6 }) {
            0 => mk(&[*rng.choose(b"aqxz09# m")], None, 0),
            1 => mk(rng.choose(&["é".as_bytes(), "€".as_bytes(), "😀".as_bytes()]), None, 0),
            2 => mk(&[*rng.choose(&[b'\r', 0x01, 0x03, 0x07, 0x18, 0x7f, b'\t'])], None, 0),
            3 => mk(format!("\x1b[97;;{}97u", "97:".repeat(20)).as_bytes(), None, 2),
            4 => {
                let i = rng.pick(if kitty { 10 } else { seq.len() });
                let n = match i {
                    0 | 7 => Some("C-b"),
                    8 => Some("esc"),
                    11 => Some("M-pgdn"),
                    1..=6 | 9 | 10 | 12.. => None,
                };
                mk(seq[i], n, [0, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 3, 3][i])
            }
            5.. => {
                let (r, n): (&[u8], _) =
                    if rng.bool() { (b"\x1b\x1b[6~", Some("M-pgdn")) } else { (b"\x1b\x1b[6;5~", None) };
                mk(r, n, 3)
            }
        }
    }

    fn gen_colour(rng: &mut Rng, out: Option<&mut Colours>) -> (Vec<u8>, usize) {
        let (head, slot) = match rng.pick(4) {
            0 => ("10;".into(), Slot::Foreground),
            1 => ("11;".into(), Slot::Background),
            k => {
                let n = (if k == 2 { rng.pick(16) } else { 16 + rng.pick(240) }).to_le_bytes()[0];
                (format!("4;{n};"), Slot::Indexed(n))
            }
        };
        let [r, g, b] = [(); 3].map(|()| rng.pick(256).to_le_bytes()[0]);
        if let Some(c) = out {
            match slot {
                Slot::Foreground => c.foreground = Some([r, g, b]),
                Slot::Background => c.background = Some([r, g, b]),
                Slot::Indexed(n @ 0..16) => c.palette[usize::from(n)] = Some([r, g, b]),
                Slot::Indexed(16..=u8::MAX) => {}
            }
        }
        let val = match rng.pick(4) {
            0 => format!("rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}"),
            1 => format!("rgb:{r:02x}/{g:02x}/{b:02x}"),
            2 => format!("rgba:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}/{:04x}", rng.pick(0x10000)),
            3.. => format!("#{r:02x}{g:02x}{b:02x}"),
        };
        let end = if rng.bool() { "\x07" } else { "\x1b\\" };
        (format!("\x1b]{head}{val}{end}").into_bytes(), 1 + head.len())
    }

    fn gen_cell(rng: &mut Rng) -> (Vec<u8>, CellPx, usize) {
        let (w, h) = (u16::from((1 + rng.pick(200)).to_le_bytes()[0]), u16::from((1 + rng.pick(200)).to_le_bytes()[0]));
        let raw = match rng.pick(5) {
            0 => format!("\x1b[006;{h:03};{w:02}t"),
            1 => format!("\x1b[6;{}{h};{w}t", "0".repeat(1021)),
            2 => format!("\x1b[{}6;{h};{w}t", "0".repeat(1025)),
            3.. => format!("\x1b[6;{h};{w}t"),
        };
        (raw.into_bytes(), CellPx::new(w, h).unwrap(), 2)
    }
    fn split_steps(rng: &mut Rng, wire: &[u8], sens: &[bool], kitty: bool, scripts: bool) -> Vec<Step> {
        let (mut steps, mut pos, mut elapsed) = (if kitty { vec![feed(b"\x1b[?1u")] } else { Vec::new() }, 0, 0u64);
        while pos < wire.len() {
            let rem = wire.len() - pos;
            let take = [1, 1 + rng.pick(4), 1 + rng.pick(24), 1025][rng.pick(4)].min(rem);
            steps.push(feed(&wire[pos..pos + take]));
            pos += take;
            if pos < wire.len() {
                let dt = if !kitty && sens[pos - 1] { rng.pick(3) as u64 } else { *rng.choose(&[0, 1, 5, 20, 100]) };
                if dt > 0 && elapsed + dt < 7_500 {
                    steps.push(wait(dt));
                    elapsed += dt;
                }
                steps.extend((scripts && rng.pick(3) == 0).then_some(Step::FinishScript));
            }
        }
        steps.extend([Step::FinishScript, wait(10)]);
        steps
    }
    fn words(s: &'static str) -> Vec<&'static [u8]> {
        s.split(' ').map(str::as_bytes).collect()
    }

    #[test]
    fn prop_clean_stream_split_invariance_and_oracle() {
        let mut bench = Bench::new("clean");
        let seed0 = knob("FUX_PROP_SEED", 0) ^ 0x51a7_c1ea_0000_0001;
        // Guaranteed seed-independent witnesses: non-$ CSI intermediate (0x20..0x2f), high-bit/UTF-8 & DEL OSC
        // whole and split followed by a fresh key, M6 Alt-PgDn cut after `6`, and quiet lone ESC + plain key.
        let parts: Vec<&[u8]> = b"\x1b[6|!t\x1b[6 |t\x1b[6/t\x1b]11;rgb:\xc3|\xa9/0/0\x07\x1b]11;rgb:\xc3\xa9/0|/0\x1b\\\x1b]11;\x7f|\x07\x1b]11;\x80ta|il\x07x\x1b[?62;22c"
            .split(|b| *b == b'|')
            .collect();
        let want_w = Out { pane: b"x".to_vec(), asks: 1, colours: Some(Colours::default()), ..Out::default() };
        assert_eq!(bench.run("", 0, false, &[feed(&parts.concat()), wait(10)]), want_w, "witness whole");
        let split_w: Vec<Step> = parts.iter().flat_map(|c| [feed(c), wait(10)]).collect();
        assert_eq!(bench.run("", 0, false, &split_w), want_w, "witness split");
        let m6 = bench.run("", 3, false, &[feed(b"\x1b\x1b[6"), wait(10), feed(b"~"), Step::FinishScript, wait(10)]);
        assert_eq!((m6.pane, m6.scripts, m6.carry), (Vec::new(), vec!["M-pgdn".into()], Vec::new()), "witness M6");
        let esc = bench.run("", 1, false, &[feed(b"\x1b"), wait(10), feed(b"x"), Step::FinishScript, wait(10)]);
        assert_eq!((esc.pane, esc.scripts, esc.carry), (b"x".to_vec(), vec!["esc".into()], Vec::new()), "witness esc");
        let mut bad_osc = words(
            "\x1b]11;rgb:fffff/0/0\x07 \x1b]10;rgb:0/0/0/0\x07 \x1b]11;rgba:ffff/ffff/ffff/junk\x07 \x1b]11;rgba:ffff/ffff/ffff\x07 \x1b]11;#ffff\x07 \x1b]11;red\x1b\\ \x1b]4;1;notacolour\x07 \x1b]11;rgb:é/0/0\x07 \x1b]11;rgb:é/0/0\x1b\\ \x1b]11;\x7f\x07 \x1b]11;\x7ftail\x07",
        );
        bad_osc.push(b"\x1b]11;\x80tail\x07");
        let bad_csi = words(
            "\x1b[6:0;20;9t \x1b[6;20:1;9t \x1b[6;20$;9t \x1b[6;20;65536t \x1b[6;0;9t \x1b[6;20;0t \x1b[6;20;9;1t \x1b[6;+2;9t \x1b[6t",
        );
        let reps = words("\x1b[?2027;1$y \x1b[?2027;2$y \x1b[?1004;2$y \x1b[?99x \x1b[<12z");
        let paste = words("hello \x1b]11;rgb:ffff/ffff/ffff\x07 \x1b[6;20;9t \x1b[?62;22c \x1b[201 a\rb\x02");
        for case in 0..knob("FUX_PROP_CASES", 400) {
            let seed = seed0.wrapping_add(case);
            let mut rng = Rng(seed);
            let (kitty, key_set, pm, fm, mm, rm) =
                (rng.bool(), rng.pick(4), rng.bool(), rng.bool(), rng.bool(), rng.bool());
            let f = |on, s| if on { s } else { "" };
            let modes = [f(pm, "paste"), f(fm, "focus"), f(mm, "mouse1000 mousesgr"), f(rm, "keys2")].join(" ");
            let (mut wire, mut sens, mut ep, mut es, mut ec, mut ex) =
                (Vec::new(), Vec::new(), Vec::new(), Vec::<String>::new(), Colours::default(), None);
            let push = |w: &mut Vec<u8>, s: &mut Vec<bool>, b: &[u8], sl: usize| {
                let at = w.len();
                w.extend_from_slice(b);
                s.resize(w.len(), false);
                s[at..(at + sl).min(w.len())].fill(true);
            };
            for _ in 0..(2 + rng.pick(14)) {
                match rng.pick(8) {
                    0 | 1 => {
                        let (r, sc, sl) = gen_key(&mut rng, kitty, key_set);
                        push(&mut wire, &mut sens, &r, sl);
                        if let Some(n) = sc { es.push(n.into()) } else { ep.extend_from_slice(&r) }
                    }
                    2 => {
                        let body: Vec<u8> = (0..(1 + rng.pick(4))).flat_map(|_| *rng.choose(&paste)).copied().collect();
                        push(&mut wire, &mut sens, &[b"\x1b[200~", &body[..], b"\x1b[201~"].concat(), 2);
                        let (a, b) = if pm { (&b"\x1b[200~"[..], &b"\x1b[201~"[..]) } else { (&[][..], &[][..]) };
                        ep.extend([a, &body, b].concat());
                    }
                    3 => match rng.pick(3) {
                        0 => {
                            let r: &[u8] = if rng.bool() { b"\x1b[I" } else { b"\x1b[O" };
                            push(&mut wire, &mut sens, r, 2);
                            ep.extend_from_slice(if fm { r } else { &[] });
                        }
                        1 => {
                            let end = if rng.bool() { 'M' } else { 'm' };
                            let r = format!("\x1b[<0;{};{}{end}", 1 + rng.pick(40), 1 + rng.pick(20));
                            push(&mut wire, &mut sens, r.as_bytes(), 2);
                            ep.extend_from_slice(if mm { r.as_bytes() } else { &[] });
                        }
                        2.. if kitty => {
                            push(&mut wire, &mut sens, b"\x1b[97u\x1b[97;1:2u\x1b[97;1:3u", 2);
                            ep.extend_from_slice(if rm { b"\x1b[97u\x1b[97;1:2u\x1b[97;1:3u" } else { b"\x1b[97u" });
                        }
                        2.. => {}
                    },
                    4.. => {
                        let esc = !kitty && rng.pick(4) == 0;
                        if esc {
                            push(&mut wire, &mut sens, b"\x1b", 1);
                            if bound(key_set, "esc") { es.push("esc".into()) } else { ep.push(0x1b) }
                        }
                        let r = match rng.pick(5) {
                            0 => gen_colour(&mut rng, Some(&mut ec)),
                            1 => {
                                let (r, cell, s) = gen_cell(&mut rng);
                                ex = Some(cell);
                                (r, s)
                            }
                            2 => {
                                let r = *rng.choose(&bad_osc);
                                (r.to_vec(), if r[2] == b'4' { 5 } else { 4 })
                            }
                            3 => {
                                let b = char::from(0x20 + rng.pick(16).to_le_bytes()[0]);
                                let dyn_c =
                                    [format!("\x1b[6{b}t"), format!("\x1b[006{b}t"), format!("\x1b[6{b};20;9t")];
                                let v = if rng.bool() { rng.choose(&dyn_c).as_bytes() } else { *rng.choose(&bad_csi) };
                                (v.to_vec(), 2)
                            }
                            4.. => ((*rng.choose(&reps)).to_vec(), 2),
                        };
                        push(&mut wire, &mut sens, &r.0, r.1 + usize::from(esc));
                    }
                }
            }
            push(&mut wire, &mut sens, b"\x1b[?62;22c", 2);
            let mut whole_s = if kitty { vec![feed(b"\x1b[?1u")] } else { Vec::new() };
            whole_s.extend([feed(&wire), wait(10)]);
            let whole = bench.run(&modes, key_set, true, &whole_s);
            let want = Out { pane: ep, scripts: es, asks: 1, colours: Some(ec), cell: ex, ..Out::default() };
            assert_eq!(whole, want, "seed={seed} kitty={kitty}");
            let split_s = split_steps(&mut rng, &wire, &sens, kitty, key_set != 0);
            assert_eq!(bench.run(&modes, key_set, true, &split_s), whole, "seed={seed} kitty={kitty} split");
        }
    }

    /// A control byte breaks off a key's sequence as it does an answer's (ECMA-48): in `ESC [ 1 ; 5`, Ctrl-C, `A`
    /// Ctrl-C is a key of its own, which a binding sees, in one read, two or three (`A` after its script); the bytes
    /// around it go on as typed. No other byte breaks it: `é` in it is no key of its own.
    #[test]
    fn a_control_byte_breaks_off_a_keys_sequence() {
        let mut bench = Bench::new("break");
        fs::create_dir_all(bench.root.join("k4")).unwrap();
        ["C-c", "\u{e9}"].iter().for_each(|name| fs::write(bench.root.join("k4").join(name), "").unwrap());
        for kitty in [&b""[..], b"\x1b[?1u"] {
            for steps in [
                vec![feed(b"\x1b[1;5\x03A"), Step::FinishScript],
                vec![feed(b"\x1b[1;5"), wait(10), feed(b"\x03A"), Step::FinishScript, wait(10)],
                vec![feed(b"\x1b[1;5"), wait(10), feed(b"\x03"), Step::FinishScript, wait(10), feed(b"A"), wait(10)],
            ] {
                let out = bench.run("", 4, false, &[vec![feed(kitty)], steps].concat());
                let want = (b"\x1b[1;5A".to_vec(), vec!["C-c".to_string()], Vec::new());
                assert_eq!((out.pane, out.scripts, out.carry), want, "kitty={kitty:?}");
            }
            let out = bench.run("", 4, false, &[feed(kitty), feed("\x1b[1;5\u{e9}A".as_bytes()), wait(10)]);
            assert_eq!((out.pane, out.scripts), ("\x1b[1;5\u{e9}A".into(), Vec::<String>::new()), "kitty={kitty:?}");
        }
        // A phase that is no press, repeat or release lets the key go: neither it nor a release after it is the pane's.
        let other = bench.run("keys2", 0, false, &[feed(b"\x1b[97u\x1b[97;1:4u\x1b[97;1:3u"), wait(10)]);
        assert_eq!((other.pane, other.carry), (b"\x1b[97u".to_vec(), Vec::new()));
    }

    #[test]
    fn prop_broken_sequences_deadline_and_script_pauses() {
        let mut bench = Bench::new("broken");
        let seed0 = knob("FUX_PROP_SEED", 0) ^ 0xdead_11be_0000_0002;
        let b_osc = words(
            "\x1b]11; \x1b]10;rgb:ffff/ff \x1b]4;2;rgb:ffff/ffff/ffff\x1b \x1b]11;rgb:1234/5678/9abc \x1b]11;junk \x1b]11;rgb:é/0 \x1b]11;\x7f",
        );
        let b_csi = words("\x1b[6 \x1b[6;20 \x1b[6;20; \x1b[00");
        let b_rep = words("\x1b[?62;22 \x1b[<0;3;4");
        let fresh_pool = words("q\x07 q x \\ ~ c u az");
        for case in 0..knob("FUX_PROP_CASES", 400) {
            let seed = seed0.wrapping_add(case);
            let mut rng = Rng(seed);
            let (kitty, key_set) = (rng.bool(), if rng.bool() { 3 } else { rng.pick(4) });
            let mut steps = if kitty { vec![feed(b"\x1b[?1u")] } else { Vec::new() };
            let (mut ep, mut es) = (Vec::new(), Vec::<String>::new());
            let esc = |p: &mut Vec<u8>, s: &mut Vec<String>| {
                if bound(key_set, "esc") { s.push("esc".into()) } else { p.push(0x1b) }
            };
            if key_set == 3 && rng.pick(3) == 0 {
                steps.push(feed(b"\x02"));
                es.push("C-b".into());
            }
            let sc = rng.pick(4);
            match sc {
                0 | 1 => {
                    let kind = rng.pick(if sc == 0 { 3 } else { 2 });
                    let broken = *rng.choose([&b_osc, &b_csi, &b_rep][kind]);
                    let mut held = Vec::new();
                    if !kitty && rng.bool() {
                        held.push(0x1b);
                        esc(&mut ep, &mut es);
                    }
                    if sc == 0 {
                        held.extend_from_slice(broken);
                        if kind == 0 && broken.ends_with(b"\x1b") {
                            esc(&mut ep, &mut es);
                        }
                        if rng.bool() && held.len() > 2 {
                            let cut = 1 + rng.pick(held.len() - 1);
                            steps.extend([feed(&held[..cut]), wait(1), feed(&held[cut..])]);
                        } else {
                            steps.push(feed(&held));
                        }
                        let (fresh, past) = (*rng.choose(&fresh_pool), 10_001 + rng.pick(1500) as u64);
                        ep.extend_from_slice(fresh);
                        steps.extend([Step::FinishScript, Step::FinishScript]);
                        if rng.bool() {
                            steps.push(Step::Io(past, fresh.to_vec(), false));
                        } else {
                            steps.extend([wait(past), feed(fresh)]);
                        }
                    } else {
                        held.extend_from_slice(broken.strip_suffix(b"\x1b").unwrap_or(broken));
                        let (ctrl, tail) = (*rng.choose(&[b'\r', 0x01, 0x03, 0x18]), *rng.choose(b"qz"));
                        let s = [feed(&held), Step::FinishScript, Step::FinishScript, wait(50), feed(&[ctrl, tail])];
                        steps.extend(s);
                        ep.extend_from_slice(&[ctrl, tail]);
                    }
                }
                2 => {
                    let (raw, cut) = (b"\x1b]11;rgb:ffff/ffff/ff\x1b[A", 5 + rng.pick(19));
                    steps.extend([feed(&raw[..cut]), wait(20), feed(&raw[cut..]), feed(b"\x1b[?62;22c")]);
                    ep.extend_from_slice(b"\x1b[A");
                }
                3.. => {
                    let (raw, cut) = ([b"\x1b]11;".as_slice(), &[b'f'; 64], b"z\r"].concat(), 5 + rng.pick(60));
                    steps.extend([feed(&raw[..cut]), wait(20), feed(&raw[cut..])]);
                    ep.extend_from_slice(b"z\r");
                }
            }
            steps.extend([Step::FinishScript, wait(10)]);
            let out = bench.run("", key_set, false, &steps);
            assert_eq!((&out.pane, &out.scripts, &out.carry), (&ep, &es, &Vec::new()), "seed={seed} sc={sc}");
            if sc == 2 {
                assert_eq!(out.colours.and_then(|c| c.background), Some([0xff; 3]), "seed={seed} cut OSC");
            }
        }
    }

    #[derive(Default)]
    struct Round {
        steps: Vec<Step>,
        spent: u64,
        pane: Vec<u8>,
        colours: Colours,
        cell: Option<CellPx>,
        resized: bool,
        reask: bool,
    }
    fn theme(rng: &mut Rng) -> Step {
        feed(if rng.bool() { b"\x1b[?997;1n" } else { b"\x1b[?997;2n" })
    }
    fn gen_round(rng: &mut Rng, mode: usize) -> Round {
        let mut r = Round::default();
        for _ in 0..(2 + rng.pick(5)) {
            match rng.pick(if mode == 2 { 3 } else { 5 }) {
                0 => r.steps.push(feed(&gen_colour(rng, Some(&mut r.colours)).0)),
                1 => {
                    let (raw, cell, _) = gen_cell(rng);
                    (r.cell, _) = (Some(cell), r.steps.push(feed(&raw)));
                }
                2 => {
                    let (b, dt) = (*rng.choose(b"abcdef"), rng.pick(200) as u64);
                    (r.spent, _) = (r.spent + dt, r.pane.push(b));
                    r.steps.extend([feed(&[b]), wait(dt)]);
                }
                3 => (r.reask, _) = (true, r.steps.push(theme(rng))),
                4.. => (r.resized, r.reask, _) = (true, true, r.steps.push(Step::Resize)),
            }
        }
        if mode <= 1 {
            let (raw, cell, _) = gen_cell(rng);
            (r.cell, r.reask, r.resized) = (Some(cell), true, r.resized || mode == 0);
            match mode {
                0 => r.steps.extend(if rng.bool() { [feed(&raw), Step::Resize] } else { [Step::Resize, feed(&raw)] }),
                1.. => {
                    r.steps.push(feed(&raw));
                    (0..(2 + rng.pick(2))).for_each(|_| r.steps.push(theme(rng)));
                }
            }
        }
        r
    }

    #[test]
    fn prop_probe_lifecycle_and_deadline_vs_late_da() {
        let mut bench = Bench::new("probe");
        let seed0 = knob("FUX_PROP_SEED", 0) ^ 0x90be_11fe_0000_0003;
        for case in 0..knob("FUX_PROP_CASES", 400) {
            let seed = seed0.wrapping_add(case);
            let mut rng = Rng(seed);
            let (mut prefix, mut ep, mut asks, mut open, prev) = (Vec::new(), Vec::new(), 1usize, true, rng.pick(3));
            for idx in 0..=prev {
                if !open {
                    if idx < prev && rng.bool() {
                        prefix.extend([feed(&gen_colour(&mut rng, None).0), feed(&gen_cell(&mut rng).0), da(0)]);
                    }
                    prefix.push(if rng.bool() { theme(&mut rng) } else { Step::Resize });
                    asks += 1;
                }
                if idx == prev {
                    break;
                }
                let r = gen_round(&mut rng, 3);
                prefix.extend(r.steps);
                prefix.push(da((*rng.choose(&[50, 500, 3_000, 9_999])).max(r.spent) - r.spent));
                ep.extend_from_slice(&r.pane);
                (asks, open) = (asks + usize::from(r.reask), r.reask);
            }
            // Paired final round checked directly against README rules (i)-(iv), driving real `View::frame()`.
            let r = gen_round(&mut rng, (case % 4) as usize);
            prefix.extend(r.steps);
            ep.extend_from_slice(&r.pane);
            let check = |b: &mut Bench, steps: &[Step], pane: &[u8], asks, c, cell, stopped, tag| {
                let want = Out { pane: pane.to_vec(), asks, colours: Some(c), cell, stopped, ..Out::default() };
                assert_eq!(b.run("", 0, false, steps), want, "seed={seed} {tag}");
            };
            // (ii, iii, iv) On-time DA (< 10 s): colours/cell from this round, resize clears cell, >=1 trigger -> +1 ask.
            let mut ontime = prefix.clone();
            ontime.push(da((*rng.choose(&[50, 500, 9_999])).max(r.spent) - r.spent));
            let (asks_on, cell_on) = (asks + usize::from(r.reask), r.cell.filter(|_| !r.resized));
            check(&mut bench, &ontime, &ep, asks_on, r.colours, cell_on, false, "on");
            if r.resized {
                let mut fresh_c = Colours::default();
                let (c_raw, _) = gen_colour(&mut rng, Some(&mut fresh_c));
                let (x_raw, fresh_cell, _) = gen_cell(&mut rng);
                ontime.extend([feed(&c_raw), feed(&x_raw), da(100)]);
                check(&mut bench, &ontime, &ep, asks + 1, fresh_c, Some(fresh_cell), false, "post-resize");
            }
            // (i) Same prefix with no DA before 10 s (exact 10 000 ms late-DA or timeout): Stopped, no further ask.
            let mut dead = prefix;
            let dt = if rng.bool() { 10_000 } else { 10_000 + rng.pick(500) as u64 } - r.spent;
            let (end, post_rz) = (if rng.bool() || case % 2 == 0 { da(dt) } else { wait(dt) }, rng.bool());
            let (c, x) = (gen_colour(&mut rng, None).0, gen_cell(&mut rng).0);
            dead.extend([end, theme(&mut rng), feed(&c), feed(&x), da(0), feed(b"z")]);
            dead.extend(post_rz.then_some(Step::Resize));
            ep.push(b'z');
            check(&mut bench, &dead, &ep, asks, r.colours, r.cell.filter(|_| !r.resized && !post_rz), true, "dead");
        }
    }
}
