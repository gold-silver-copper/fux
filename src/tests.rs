//! Properties of the key names beside the emulator they agree with.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use crate::keys::{Answer, Input, Reply, Report, reply};
use crate::term::{CellPx, Slot, Term, files};

/// The key at the start of the bytes, as the one parser tells it: how long it is and its name (a report's none).
fn next(bytes: &[u8], whole: bool) -> Option<(usize, String)> {
    crate::keys::next(bytes, whole).map(|(length, input)| (length, input.name()))
}

#[test]
fn terminal_mode_and_focus_reports_are_not_keys() {
    let report = |bytes: &[u8]| crate::keys::next(bytes, false);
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
    let (background, cell) = (|rgb| Answer::Colour(Slot::Background, rgb), CellPx { w: 9, h: 20 });
    // One set out at most: fifty turns (or changes of the terminal's size) while it is out ask once more, at its
    // device attributes' answer, which tells what it heard (the colours, the cell); the set asked then hears only
    // its own, and a cell it was not told is none. A device attributes' answer with none out ends nothing, and an
    // answer then is no set's.
    let mut probe = Probe::default();
    assert!(probe.ask(t0));
    probe.hear(background(dark));
    probe.hear(Answer::Colour(Slot::Indexed(1), p1));
    probe.hear(Answer::Cell(cell));
    assert_eq!((0..50).filter(|_| probe.ask(t0)).count(), 0);
    assert!(probe.over(false, t0 + s(9)).is_none());
    assert_eq!(probe.over(true, t0 + s(9)), Some((told(Some(dark), Some(p1)), Some(cell), true)));
    probe.hear(background(light));
    assert_eq!(probe.over(true, t0 + s(10)), Some((told(Some(light), None), None, false)));
    assert!(probe.over(true, t0 + s(10)).is_none());
    probe.hear(background(dark));
    probe.hear(Answer::Cell(cell));
    assert!(probe.ask(t0 + s(11)));
    assert_eq!(probe.over(true, t0 + s(11)), Some((Colours::default(), None, false)));
    // A set out while the terminal's size changed hears no cell (the size may come back; its font may not).
    assert!(probe.ask(t0 + s(12)));
    probe.hear(Answer::Cell(cell));
    probe.resized();
    assert_eq!(probe.over(true, t0 + s(12)), Some((Colours::default(), None, false)));
    // Past its deadline a set is told as far as it was answered, and the questions are asked no more: not the
    // turn that waited, nor a later one; its late answers and device attributes' answer are no set's.
    let mut probe = Probe::default();
    probe.ask(t0);
    probe.hear(background(dark));
    assert!(!probe.ask(t0 + s(1)));
    assert_eq!(probe.over(false, t0 + s(10)), Some((told(Some(dark), None), None, false)));
    probe.hear(background(light));
    assert!(probe.over(true, t0 + s(11)).is_none());
    assert!(!probe.ask(t0 + s(12)));
    assert!(probe.over(true, t0 + s(30)).is_none() && probe.over(false, t0 + s(30)).is_none());
    // The deadline wins: a device attributes' answer read after it (before the turn that would see it) ends the set
    // as missed, and the set that waited is not asked.
    let mut probe = Probe::default();
    assert!(probe.ask(t0) && !probe.ask(t0 + s(1)));
    assert_eq!(probe.over(true, t0 + s(10)), Some((Colours::default(), None, false)));
    assert!(!probe.ask(t0 + s(11)) && probe.over(true, t0 + s(11)).is_none());
    // An answer is begun by its head, and is then a colour's value, `rgb:` (three parts of 1 to 4 hex digits),
    // `rgba:` (four) or `#` (3, 6, 9 or 12), then BEL or ST.
    let answer = b"\x1b]11;rgb:ffff/ffff/ffff";
    let with = |more: &[u8]| [&answer[..], more].concat();
    let rgba = b"\x1b]11;rgba:0000/0000/0000/dddd\x1b\\";
    let taken = |bytes: &[u8], slot, value| {
        (bytes.to_vec(), false, false, Reply::Taken(bytes.len(), Some(Answer::Colour(slot, colour(value).unwrap()))))
    };
    let white = Some(Answer::Colour(Slot::Background, [255; 3]));
    for (bytes, whole, late, is) in [
        taken(b"\x1b]11;rgb:ffff/ffff/ffff\x07", Slot::Background, "rgb:ffff/ffff/ffff"),
        taken(b"\x1b]10;rgb:f/0f/abc\x1b\\", Slot::Foreground, "rgb:f/0f/abc"),
        taken(b"\x1b]10;#fff\x07", Slot::Foreground, "#fff"),
        taken(b"\x1b]10;#ffffff000000\x07", Slot::Foreground, "#ffffff000000"),
        taken(b"\x1b]4;255;rgb:0/0/0\x07", Slot::Indexed(255), "rgb:0/0/0"),
        taken(rgba, Slot::Background, "rgb:0000/0000/0000"),
        (with(b"\x1b\\q"), false, false, Reply::Taken(25, white)),
        // Begun, it waits for its end whatever the time between its bytes, to its deadline.
        (b"\x1b]11;".to_vec(), true, false, Reply::Begun),
        (with(b"\x1b"), true, false, Reply::Begun),
        (with(b"\x1b"), true, true, Reply::Taken(23, None)),
        (with(b""), true, true, Reply::Taken(23, None)),
        // It is read to its end, then judged: a value that is none is dropped whole (a 5th digit; a 4th part; a bad
        // alpha; a value not whole; another form), and a lone ESC ends it as ST does (its value judged, the ESC next).
        // A key typed after a reply cut short is its value, and waits with it.
        (with(b"q"), true, false, Reply::Begun),
        (b"\x1b]11;rgb:ffff/ff\x1b[A".to_vec(), true, false, Reply::Taken(16, None)),
        (with(b"\x1b[A"), true, false, Reply::Taken(23, white)),
        (b"\x1b]11;rgb:fffff/0/0\x07q".to_vec(), false, false, Reply::Taken(19, None)),
        (b"\x1b]11;rgb:0/0/0/0\x07".to_vec(), false, false, Reply::Taken(17, None)),
        (b"\x1b]11;rgba:ffff/ffff/ffff/junk\x07".to_vec(), false, false, Reply::Taken(30, None)),
        (b"\x1b]11;rgba:ffff/ffff/ffff\x07".to_vec(), false, false, Reply::Taken(25, None)),
        (b"\x1b]11;#ffff\x07".to_vec(), false, false, Reply::Taken(11, None)),
        (b"\x1b]11;red\x1b\\".to_vec(), false, false, Reply::Taken(10, None)),
        (b"\x1b]11;rgbx".to_vec(), false, false, Reply::Begun),
        // Another control byte breaks it off: it and those after it are keys (Enter, Ctrl-A, CAN); so do 64 bytes
        // of value with no end, at the 64th.
        (with(b"q\r"), false, false, Reply::Taken(24, None)),
        (with(b"\x01\x07"), false, false, Reply::Taken(23, None)),
        (with(b"\x18"), false, false, Reply::Taken(23, None)),
        ([&b"\x1b]11;"[..], &[b'f'; 64]].concat(), false, false, Reply::Begun),
        ([&b"\x1b]11;"[..], &[b'f'; 65]].concat(), false, false, Reply::Taken(69, None)),
        // Before it is begun, what may become one waits only for more at once; else it is keys (Alt-]).
        (b"\x1b]4;25".to_vec(), false, false, Reply::Maybe),
        (b"\x1b]4;25".to_vec(), true, false, Reply::Key),
        (b"\x1b]4;256;rgb:0/0/0\x07".to_vec(), false, false, Reply::Key),
        (b"\x1b]12;rgb:0/0/0\x07".to_vec(), false, false, Reply::Key),
        (b"\x1b]xy".to_vec(), false, false, Reply::Key),
        (b"\x1b".to_vec(), false, false, Reply::Key),
    ] {
        assert_eq!(reply(&bytes, whole, late), is, "{:?}", String::from_utf8_lossy(&bytes));
    }
    // Cut anywhere after its head, a whole one waits for the rest (the kitty protocol's keys: no quiet ends it).
    for cut in 5..rgba.len() {
        assert_eq!(reply(&rgba[..cut], true, false), Reply::Begun, "{cut}");
    }
    // The answer about the cell (`CSI 16 t`) is a control sequence, read to its last byte as fux-vt reads one: one
    // whose first number is 6 and last byte `t` is `6 ; H ; W`, H and W 1 to 65535, or dropped whole; one of another
    // last byte is a key (Ctrl-PgDn). Its first number is as fux-vt parts it from the rest (at `;`, `:` or an
    // intermediate byte). Cut after its first byte it waits for the rest, whatever came before (no key reader's limit).
    let whole = b"\x1b[6;20;9t";
    for cut in 2..whole.len() {
        let is = if cut < 3 { Reply::Key } else { Reply::Begun };
        assert_eq!((reply(&whole[..cut], false, false), reply(&whole[..cut], true, false)), (is, is), "{cut}");
    }
    let (sized, dropped) = (
        |w, h| Some(Answer::Cell(CellPx { w, h })),
        |bytes: &'static [u8]| (bytes, false, Reply::Taken(bytes.len(), None)),
    );
    for (bytes, late, is) in [
        (&whole[..], false, Reply::Taken(9, Some(Answer::Cell(cell)))),
        (b"\x1b[6;65535;1tq", false, Reply::Taken(12, sized(1, 65535))),
        (b"\x1b[6;020;09t", false, Reply::Taken(11, Some(Answer::Cell(cell)))),
        // Broken off by a byte that cannot be in it (it and those after it are keys), or its deadline.
        (b"\x1b[6;20;\r", false, Reply::Taken(7, None)),
        (b"\x1b[6;20;9", true, Reply::Taken(8, None)),
        // Junk, dropped whole: a number past 65535, a 0, a fourth number, a sign, none.
        dropped(b"\x1b[6;20;65536t"),
        dropped(b"\x1b[6;0;9t"),
        dropped(b"\x1b[6;20;9;1t"),
        dropped(b"\x1b[6;+2;9t"),
        dropped(b"\x1b[6t"),
        // (Read as fux-vt parts them: an intermediate byte, a part after a colon.)
        dropped(b"\x1b[6$t"),
        dropped(b"\x1b[6:0;20;9t"),
        (b"\x1b[6$tq", false, Reply::Taken(5, None)),
        (b"\x1b[006;20;9t", false, Reply::Taken(11, Some(Answer::Cell(cell)))),
        (b"\x1b[00", false, Reply::Begun),
        // Keys (Ctrl-PgDn, PgDn, Up, a sequence of another last byte), and another first number.
        (b"\x1b[6;5~", false, Reply::Key),
        (b"\x1b[6~", false, Reply::Key),
        (b"\x1b[A", false, Reply::Key),
        (b"\x1b[6;20;9q", false, Reply::Key),
        (b"\x1b[4;20;9t", false, Reply::Key),
    ] {
        assert_eq!(reply(bytes, false, late), is, "{:?}", String::from_utf8_lossy(bytes));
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
    let event = |raw: &[u8]| match crate::keys::next(raw, true) {
        Some((_, Input::Key(_, event))) => event,
        _ => None,
    };
    assert_eq!(event(b"\x1b[97;1:3u"), Some(((97, b'u'), None, 3, false)));
    assert_eq!(event(b"\x1b[98;5u"), Some(((98, b'u'), None, 1, false)));
    assert_eq!(event(b"\x1b[97:65;2:2;65u"), Some(((97, b'u'), Some((65, b'u')), 2, false)));
    // (A sign let go is told by its key's number and its own: pressed, it was told by its own alone.)
    assert_eq!(event(b"\x1b[49:33;2:3u").map(|key| (key.0, key.1)), event(b"!").map(|key| ((49, b'u'), Some(key.0))));
    assert_eq!(event(b"\x1b[57358u"), Some(((57358, b'u'), None, 1, true)));
    // A key with much text is one key, also when it comes in two pieces.
    let long = format!("\x1b[97;;{}", "97:".repeat(24));
    assert_eq!(next(long.as_bytes(), false), None);
    assert_eq!(next(format!("{long}97u").as_bytes(), false), Some((long.len() + 3, "a".into())));
    assert_eq!(event(b"\x1b[57441;2u"), Some(((57441, b'u'), None, 1, true)));
    assert_eq!(event(b"\x1b[1;5:3A"), Some(((1, b'A'), None, 3, false)));
    assert_eq!(
        (event(b"A"), event(b"\x1b[<0;1;1M"), event(b"\x1ba")),
        (Some(((97, b'u'), None, 1, false)), None, None)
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
        (b".", "dot", true),
        (b"\x1b[46u", "dot", true),
        (b"\x1b[46;1:3u", "dot", false),
        (b"\x1b[57442;5u", "", false),
        (b"\x1b[200~", "paste-start", true),
    ] {
        assert_eq!(crate::key(bytes, false), Some((bytes.len(), name.to_string(), down)), "{bytes:?}");
    }
    // It is the first key of what was sent; half a key is none yet, and an Escape is one when no more comes.
    assert_eq!(crate::key(b"\x1d.", false), Some((1, "C-]".into(), true)));
    assert_eq!((crate::key(b"\x1b[93;", false), crate::key(b"\x1b", false)), (None, None));
    assert_eq!(crate::key(b"\x1b", true), Some((1, "esc".into(), true)));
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
    assert_eq!(crate::keys::next(b"\x1b[?62;4c", true), Some((8, Input::Report(Report::Attributes))));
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
    use crate::holder::round_due;
    use std::time::{Duration, Instant};
    let (t, ms) = (Instant::now(), Duration::from_millis);
    let at = |n: u64| t + Duration::from_micros(n * 100);
    // The last round was at `t`; what is not written began at 0.1 ms. Nothing unwritten, no round.
    assert_eq!(round_due(at(100), None, t, t, 1, false), None);
    // A budget spent: 25 ms after the last round, whenever it was heard. Output still coming: it is
    // waited for to go quiet a millisecond, but not past those 25 ms.
    assert_eq!(round_due(at(100), Some(at(1)), t, at(2), 0, false), Some(ms(15)));
    assert_eq!(round_due(at(100), Some(at(1)), t, at(100), 1, false), Some(ms(1)));
    assert_eq!(round_due(at(245), Some(at(1)), t, at(245), 1, false), Some(Duration::from_micros(500)));
    // Gone quiet: 8 ms after the last round at the soonest, and at once from then.
    assert_eq!(round_due(at(30), Some(at(1)), t, at(1), 1, false), Some(ms(5)));
    assert_eq!(round_due(at(85), Some(at(1)), t, at(75), 1, false), Some(Duration::ZERO));
    // Drawing: half a second after what is not written began, however it was heard or written,
    // also when the read budget between screens is spent.
    assert_eq!(round_due(at(1000), Some(at(10)), at(900), at(1000), 1, true), Some(ms(401)));
    assert_eq!(round_due(at(1000), Some(at(100)), at(900), at(1000), 0, true), Some(ms(410)));
    assert_eq!(round_due(at(5010), Some(at(10)), at(900), at(5010), 0, true), Some(Duration::ZERO));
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
    let third = [lines[2], files::render(&term, false).unwrap().screen.replace('\n', "").as_bytes()].concat();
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
