//! Keys: the bytes a terminal sends, cut into keys with names, and the
//! default key scripts. A key's name is the name of the file that is run for
//! it: `C-b`, `v`, `up`, `S-h`, `M-left`, `f5`. The default `C-b` runs the
//! picker (`keys/.picker`): the tabs, and the keys of the folder `C-b.d/` on the one chosen.
//! And what else a terminal sends where a key could be: its reports, and its answers to the viewer's questions.

use crate::term::{CellPx, Slot, colour};

/// The scripts written to the keys directory when it does not exist yet.
macro_rules! scripts {
    ($($name:literal)*) => { &[$(($name, include_str!(concat!("../keys/", $name)))),*] };
}
pub const DEFAULT: &[(&str, &str)] = scripts!(
    ".new-shell" ".shell" ".empty" ".edit" ".go" ".picker" ".picker.awk" "C-b" "C-b.d/[" "C-b.d/c" "C-b.d/C-b"
    "C-b.d/d" "C-b.d/l" "C-b.d/n" "C-b.d/o" "C-b.d/p" "C-b.d/1" "C-b.d/2" "C-b.d/3" "C-b.d/4" "C-b.d/5" "C-b.d/6"
    "C-b.d/7" "C-b.d/8" "C-b.d/9" "C-b.d/x/.about" "C-b.d/x/k" "C-b.d/x/y"
);

/// How the viewer classifies the start of what its terminal sent, in rule order:
/// 1. answers to its questions (OSC 10/11/4 colours, CSI 16 t cell);
/// 2. cut reports (`CSI ?` / `CSI <`, dropped at a breaking byte or deadline);
/// 3. `ESC ESC`: Escape alone before the terminal's own words, waiting with a begun cell answer (`ESC ESC [ 6 ~` is
///    Alt-PgDn, dropped after `esc` at its deadline), else Alt with the key that follows;
/// 4. keys (empty name for an unknown sequence, passed on as it is; ordinary CSI stops before a byte outside
///    `0x20..0x7f`) and complete reports.
#[derive(Debug, PartialEq)]
pub enum Read {
    Wait,
    Drop(usize),
    Answer(usize, Answer),
    Key(usize, String, Option<Event>),
    Report(usize, Report),
}

impl Read {
    /// Bytes consumed by this classification (`0` for `Wait`).
    pub fn length(&self) -> usize {
        match self {
            Read::Wait => 0,
            Read::Drop(n) | Read::Answer(n, _) | Read::Key(n, _, _) | Read::Report(n, _) => *n,
        }
    }
}

/// The terminal's own words: its device attributes (`CSI ? … c`, the answer the viewer asks for last); whether the
/// kitty protocol's flag 1 is in force (`CSI ? FLAGS u`: the one flag the viewer puts in force or takes away); its window gained (true) or lost the keys (`CSI I`, `CSI O`,
/// mode 1004); its theme turned dark or light (`CSI ? 997 ; 1 n`, `2 n`, mode 2031); whether a mode is set
/// (`CSI ? MODE ; STATE $ y`); the mouse (`CSI < BUTTON ; X ; Y M`, `m` a release); or any other `CSI ?` or `CSI <`.
#[derive(Debug, PartialEq)]
pub enum Report {
    Attributes,
    Keys(bool),
    Focus(bool),
    Theme,
    Mode(u16, u8),
    Mouse { button: usize, x: usize, y: usize, release: bool },
    Other,
}

/// The viewer's single classifier for bytes from the outer terminal. With `whole`, no more are coming for a moment;
/// with `late`, the bytes are held past their deadline (`PROBE_WAIT`) and judged as they stand (implied whole).
pub fn read(bytes: &[u8], whole: bool, late: bool) -> Read {
    classify(bytes, whole || late, late, true)
}

/// The key or terminal report at the start of `bytes`, without viewer reply rules (`Wait` when more bytes are needed).
pub fn next(bytes: &[u8], whole: bool) -> Read {
    classify(bytes, whole, false, false)
}

fn classify(bytes: &[u8], whole: bool, late: bool, replies: bool) -> Read {
    let key = |length: usize, name: &str| Read::Key(length, name.into(), None);
    let Some(&first) = bytes.first() else { return Read::Wait };
    if first == 0x1b {
        return match bytes.get(1) {
            None if whole => key(1, "esc"),
            None => Read::Wait,
            Some(b']') if replies => {
                osc_reply(bytes.get(2..).unwrap_or(&[]), whole, late).unwrap_or_else(|| key(2, "M-]"))
            }
            Some(b'[') => csi(bytes, whole, late, replies),
            // The short forms of the arrows, Home, End and F1 to F4. Others (the keypad's) are not keys of ours.
            Some(b'O') => match bytes.get(2) {
                None if whole => key(2, "M-S-o"),
                None => Read::Wait,
                Some(last @ (b'A'..=b'D' | b'H' | b'F' | b'P'..=b'S')) => match sequence("", *last, 3) {
                    Read::Key(_, name, _) => Read::Key(3, name, None),
                    Read::Wait | Read::Drop(_) | Read::Answer(_, _) | Read::Report(_, _) => key(3, ""),
                },
                Some(_) => key(3, ""),
            },
            // (Of three ESC the first is Escape by itself: a run of them is never one key of a long name.)
            Some(0x1b) if bytes.get(2) == Some(&0x1b) => key(1, "esc"),
            // (With Alt a key is in the old form, of which no more than its name is told.)
            Some(&second) => {
                let after = bytes.get(1..).unwrap_or(&[]);
                let esc = replies && second == 0x1b;
                // Before an OSC reply or a `?`/`<` report, ESC is Escape at once; before a begun CSI cell answer
                // (`ESC [ 6`), it waits with it for its last byte so `ESC ESC [ 6 ~` stays Alt-PgDn.
                let term = after.starts_with(b"\x1b]") || after.starts_with(b"\x1b[?") || after.starts_with(b"\x1b[<");
                match classify(after, whole, late, replies) {
                    Read::Wait if !(esc && term) => Read::Wait,
                    Read::Wait | Read::Answer(..) | Read::Drop(..) => key(1, "esc"),
                    Read::Report(..) if esc => key(1, "esc"),
                    Read::Report(length, _) => key(length + 1, ""),
                    Read::Key(length, name, _) => {
                        // (Held keys are named in one order, Ctrl, Alt, Shift, whatever form a key came in.)
                        let named = match name.strip_prefix("C-") {
                            _ if name.is_empty() => name,
                            Some(rest) => format!("C-M-{rest}"),
                            None => format!("M-{name}"),
                        };
                        Read::Key(length + 1, named, None)
                    }
                }
            }
        };
    }
    let text = std::str::from_utf8(bytes.get(..(first.leading_ones() as usize).clamp(1, 4)).unwrap_or(bytes));
    let Some(length) = text.map_or_else(|none| none.error_len(), |text| Some(text.len())) else {
        return Read::Wait;
    };
    let character = text.ok().and_then(|text| text.chars().next());
    let name = match (first, character.and_then(special)) {
        (_, Some(name)) => name.into(),
        (0x00, _) => "C-space".into(),
        (0x01..=0x1a, _) => format!("C-{}", char::from(first + 0x60)),
        (0x1c..=0x1f, _) => format!("C-{}", char::from(first + 0x40)),
        // (A capital is Shift and the small letter, of any alphabet, as in the kitty protocol's form.)
        _ => character.map(|c| format!("{}{}", if c.is_uppercase() { "S-" } else { "" }, small(c))).unwrap_or_default(),
    };
    // A character by itself is a press of its key.
    let event = character.filter(|c| !c.is_control()).map(|c| Event {
        key: (u32::from(small(c)), b'u'),
        shifted: None,
        phase: Phase::Press,
        alone: false,
    });
    Read::Key(length, name, event)
}

/// The name of a key that is not named by its character: Enter, Tab, Escape, Backspace, and three signs a file's name cannot be.
fn special(c: char) -> Option<&'static str> {
    Some(match c {
        '\r' => "enter",
        '\t' => "tab",
        '\u{1b}' => "esc",
        '\u{7f}' => "backspace",
        ' ' => "space",
        '/' => "slash",
        '.' => "dot",
        _ => return None,
    })
}

/// The small letter of a capital (of any alphabet); any other character itself.
fn small(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// A key as the kitty protocol tells of it: its number and its sequence's last byte.
pub type Key = (u32, u8);

/// A key event's phase in the kitty protocol: pressed (1, or none given), repeating (2), let go (3), or another.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Press,
    Repeat,
    Release,
    Other,
}

/// What a key's sequence says beyond its name, in the kitty protocol's forms: which key it is, the sign it gives with
/// Shift if told, its phase, and whether it is a modifier key by itself (Shift, Ctrl, locks). A character by itself is
/// a press of its key; none for other bytes in the old form.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    pub key: Key,
    pub shifted: Option<Key>,
    pub phase: Phase,
    pub alone: bool,
}

/// The key of an escape sequence with these parameters and last byte, or the terminal's report.
fn sequence(parameters: &str, last: u8, length: usize) -> Read {
    // (The terminal's words, which are no key: any other `CSI ?` or `CSI <` is no key either.)
    if let Some(words) = parameters.strip_prefix('?') {
        let mode = || {
            let (mode, state) = words.strip_suffix('$')?.split_once(';')?;
            Some(Report::Mode(mode.parse().ok()?, state.parse().ok()?))
        };
        return Read::Report(
            length,
            match (last, words) {
                (b'c', _) => Report::Attributes,
                (b'u', _) => Report::Keys(words.parse().is_ok_and(|flags: u8| flags & 1 != 0)),
                (b'n', "997;1" | "997;2") => Report::Theme,
                (b'y', _) => mode().unwrap_or(Report::Other),
                _ => Report::Other,
            },
        );
    }
    if let Some(words) = parameters.strip_prefix('<') {
        // (A mouse report, always asked for in this form.)
        let mut numbers = words.split(';').filter_map(|n| n.parse().ok());
        return Read::Report(
            length,
            match (last, numbers.next(), numbers.next(), numbers.next()) {
                (b'M' | b'm', Some(button), Some(x), Some(y)) => Report::Mouse { button, x, y, release: last == b'm' },
                _ => Report::Other,
            },
        );
    }
    let mut numbers = parameters.split(';');
    let first = numbers.next().unwrap_or_default();
    // (In the kitty protocol's forms a part may go on after a colon: the key's other faces, the
    // kind of event. The key and what is held come first.)
    let mut faces = first.split(':').map(|n| n.parse::<u32>().ok());
    let (code, sign, standard) = (faces.next().flatten(), faces.next().flatten(), faces.next().flatten());
    let mut second = numbers.next().unwrap_or_default().split(':');
    let held = second.next().and_then(|n| n.parse::<u16>().ok()).unwrap_or(1).saturating_sub(1);
    let phase = match second.next().and_then(|n| n.parse::<u8>().ok()) {
        None | Some(1) => Phase::Press,
        Some(2) => Phase::Repeat,
        Some(3) => Phase::Release,
        Some(_) => Phase::Other,
    };
    let alone = last == b'u' && matches!(code, Some(57358..=57360 | 57441..=57454));
    let event = Event { key: (code.unwrap_or(1), last), shifted: sign.map(|sign| (sign, last)), phase, alone };
    // (Number 0 is text with no key: nothing that is pressed, held or let go.)
    let event = (code != Some(0) && matches!(last, b'u' | b'~' | b'A'..=b'H' | b'P'..=b'S')).then_some(event);
    // Caps Lock and Num Lock (64, 128) are no part of a key's name.
    let mut modifier = (held & 7) as u8;
    let f = |n: u8| format!("f{n}");
    let key = match (last, first.parse::<u8>().ok()) {
        (b'I' | b'O', _) if parameters.is_empty() => return Read::Report(length, Report::Focus(last == b'I')),
        // A key in that protocol's form: its number is the character it gives with nothing
        // held; after colons may come the character it gives with Shift, and the key of the
        // standard layout in its place.
        (b'u', _) => {
            let [plain, shifted, standard] = [code, sign, standard].map(|n| n.and_then(char::from_u32));
            // A key is named as it is in the old form: a sign that needs Shift by the sign and not by Shift
            // (`M-#`), a letter of another alphabet by the letter of ours it shares a key with (Ctrl with it
            // is the same Ctrl-b) and by itself where that key is no letter, a capital as Shift and the small letter.
            let sign = shifted.filter(|c| modifier & 1 != 0 && !c.is_alphabetic());
            modifier &= if sign.is_some() { !1 } else { !0 };
            let ours = |c: &char| c.is_alphabetic() && plain.is_some_and(|c| !c.is_ascii() && c.is_alphabetic());
            let key = sign.or(standard.filter(ours)).or(plain);
            modifier |= u8::from(key.is_some_and(|c| c.is_uppercase()));
            match key.map(small) {
                Some(c) if let Some(name) = special(c) => name.into(),
                // The keypad's keys have numbers of their own (57399 to 57426): they are named as
                // the keys they double, as they are in the old form.
                Some(c @ '\u{e037}'..='\u{e052}') => {
                    KEYPAD.get((u32::from(c) - 0xe037) as usize).copied().unwrap_or_default().into()
                }
                // (The other keys with no character, the modifiers themselves among them, are numbered from U+E000.)
                Some(c) if !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(&c) => c.to_string(),
                _ => return Read::Key(length, String::new(), event),
            }
        }
        (b'A', _) => "up".into(),
        (b'B', _) => "down".into(),
        (b'C', _) => "right".into(),
        (b'D', _) => "left".into(),
        (b'H', _) | (b'~', Some(1 | 7)) => "home".into(),
        (b'F', _) | (b'~', Some(4 | 8)) => "end".into(),
        (b'Z', _) => {
            modifier |= 1;
            "tab".into()
        }
        (b'P'..=b'S', _) => f(last - b'O'),
        (b'~', Some(2)) => "insert".into(),
        (b'~', Some(3)) => "delete".into(),
        (b'~', Some(5)) => "pgup".into(),
        (b'~', Some(6)) => "pgdn".into(),
        (b'~', Some(n @ 11..=15)) => f(n - 10),
        (b'~', Some(n @ 17..=21)) => f(n - 11),
        (b'~', Some(n @ 23..=24)) => f(n - 12),
        (b'~', Some(200)) => return Read::Key(length, "paste-start".into(), None),
        (b'~', Some(201)) => return Read::Key(length, "paste-end".into(), None),
        _ => return Read::Key(length, String::new(), event),
    };
    // With Super, Hyper or Meta held it is no key of ours.
    if held & 0x38 != 0 {
        return Read::Key(length, String::new(), event);
    }
    let held = [(4, "C-"), (2, "M-"), (1, "S-")].iter().filter(|(bit, _)| modifier & bit != 0).map(|(_, name)| *name);
    Read::Key(length, held.chain([key.as_str()]).collect(), event)
}

/// The keypad's keys in the kitty protocol's numbers (57399 on), by the keys they double.
const KEYPAD: [&str; 28] = [
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "dot", "slash", "*", "-", "+", "enter", "=", ",", "left",
    "right", "up", "down", "pgup", "pgdn", "home", "end", "insert", "delete",
];

/// What the terminal answered: a colour (OSC 10, 11, 4), or its cell in pixels (`CSI 16 t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    Colour(Slot, [u8; 3]),
    Cell(CellPx),
}

/// Colour answer (`ESC ] 10;`, `11;`, `4;N;` to BEL/ST or a breaking byte); `None` when it is not one.
fn osc_reply(text: &[u8], whole: bool, late: bool) -> Option<Read> {
    let (start, slot) = match head(text) {
        Head::At(start, slot) => (start, slot),
        Head::Open if !whole => return Some(Read::Wait),
        Head::Open | Head::No => return None,
    };
    let body = text.get(start..).unwrap_or(&[]);
    let fits = body.iter().take(OSC_MAX + 1).take_while(|b| **b >= 0x20).count();
    let at = 2 + start + fits.min(OSC_MAX);
    let take = |length| match body.get(..fits).and_then(|s| std::str::from_utf8(s).ok()).and_then(rgb) {
        Some(rgb) => Read::Answer(length, Answer::Colour(slot, rgb)),
        None => Read::Drop(length),
    };
    Some(match body.get(fits..).unwrap_or(&[]) {
        _ if fits > OSC_MAX => Read::Drop(at),
        [0x07, ..] => take(at + 1),
        [0x1b, b'\\', ..] => take(at + 2),
        // (A lone ESC ends it, and begins what comes next.)
        [0x1b, _, ..] => take(at),
        _ if late => Read::Drop(at),
        [] | [0x1b] => Read::Wait,
        _ => Read::Drop(at),
    })
}

/// A CSI sequence (`ESC [`): cut `?`/`<` reports, `CSI 16 t` cell answers, complete reports, and ordinary keys.
fn csi(bytes: &[u8], whole: bool, late: bool, replies: bool) -> Read {
    let text = bytes.get(2..).unwrap_or(&[]);
    let length = text.iter().take_while(|b| (0x20..0x40).contains(*b)).count();
    let (body, tail) = text.split_at_checked(length).unwrap_or((&[], text));
    let final_byte = tail.first().copied().filter(|b| (0x40..0x7f).contains(b));
    if replies {
        let first = body.split(|b| matches!(b, b';' | b':' | 0x20..0x30)).next().unwrap_or(&[]);
        let six = number(first) == Some(6);
        if final_byte == Some(b't') && six {
            let mut fields = body.split(|b| *b == b';').map(number);
            return match [(); 4].map(|()| fields.next()) {
                [Some(Some(6)), Some(Some(h @ 1..)), Some(Some(w @ 1..)), None] => {
                    Read::Answer(2 + length + 1, Answer::Cell(CellPx { w, h }))
                }
                _ => Read::Drop(2 + length + 1),
            };
        }
        // Cut `?`/`<` report or begun cell answer: dropped at a breaking byte or its deadline.
        let begun = matches!(body.first(), Some(b'?' | b'<'))
            || six
            || (first.len() == body.len() && !first.is_empty() && number(first) == Some(0));
        if final_byte.is_none() && begun {
            return if !tail.is_empty() || late { Read::Drop(2 + length) } else { Read::Wait };
        }
    }
    // Complete CSI; else a byte outside `0x20..0x7f` breaks off an ordinary CSI before it (its own key).
    match (final_byte, tail.is_empty(), bytes.len()) {
        (Some(last), _, _) => sequence(std::str::from_utf8(body).unwrap_or(""), last, 2 + length + 1),
        (None, false, _) => Read::Key(2 + length, String::new(), None),
        (None, true, 2) if whole => Read::Key(2, "M-[".into(), None),
        (None, true, 1025..) => Read::Key(bytes.len(), String::new(), None),
        (None, true, _) => Read::Wait,
    }
}

/// A colour's value: `colour`'s, or `rgba:` and four parts of 1 to 4 hex digits, the alpha passed over.
fn rgb(value: &str) -> Option<[u8; 3]> {
    let Some(parts) = value.strip_prefix("rgba:") else { return colour(value) };
    let (parts, alpha) = parts.rsplit_once('/')?;
    let alpha = (1..=4).contains(&alpha.len()) && alpha.bytes().all(|b| b.is_ascii_hexdigit());
    colour(&format!("rgb:{parts}")).filter(|_| alpha)
}

/// How many bytes of a colour's answer after its head are read for its value at most: past them it is dropped.
const OSC_MAX: usize = 64;

/// A number of a control sequence's, as fux-vt reads it: its digits (none is 0), a 0 before them allowed; none if
/// it is past 65535, or has anything but digits.
fn number(digits: &[u8]) -> Option<u16> {
    let value =
        digits.iter().try_fold(0u32, |n, b| b.is_ascii_digit().then(|| (n * 10 + u32::from(b - b'0')).min(1 << 16)));
    u16::try_from(value?).ok()
}

/// Whether `text` (after `ESC ]`) begins a colour answer: its head's length and slot, still open, or none.
enum Head {
    At(usize, Slot),
    Open,
    No,
}

fn head(text: &[u8]) -> Head {
    const HEADS: [(&[u8], Slot); 2] = [(b"10;", Slot::Foreground), (b"11;", Slot::Background)];
    let Some(rest) = text.strip_prefix(b"4;") else {
        if let Some((h, slot)) = HEADS.iter().find(|(h, _)| text.starts_with(h)) {
            return Head::At(h.len(), *slot);
        }
        return if [&b"4;"[..], b"10;", b"11;"].iter().any(|h| h.starts_with(text)) { Head::Open } else { Head::No };
    };
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    let number = rest.get(..digits).and_then(|d| std::str::from_utf8(d).ok()).and_then(|n| n.parse::<u8>().ok());
    match (number.filter(|_| digits <= 3), rest.get(digits)) {
        (Some(n), Some(b';')) => Head::At(2 + digits + 1, Slot::Indexed(n)),
        (number, None) if digits == 0 || number.is_some() => Head::Open,
        _ => Head::No,
    }
}
