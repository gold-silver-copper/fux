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

/// What a terminal sends where a key could be: a key, with its name (empty for a sequence that is no key we know:
/// it is passed on as it is) and what more it says; or the terminal's own words, which are no key.
#[derive(Debug, PartialEq)]
pub enum Input {
    Key(String, Option<Event>),
    Report(Report),
}

impl Input {
    /// A key's name; a report's none.
    pub(crate) fn name(self) -> String {
        match self {
            Input::Key(name, _) => name,
            Input::Report(_) => String::new(),
        }
    }
}

/// The terminal's own words: its device attributes (`CSI ? … c`, the answer the viewer asks for last; whether it
/// advertises sixel `4`); whether the kitty protocol's flag 1 is in force (`CSI ? FLAGS u`: the one flag the viewer
/// puts in force or takes away); its window gained (true) or lost the keys (`CSI I`, `CSI O`, mode 1004); its theme
/// turned dark or light (`CSI ? 997 ; 1 n`, `2 n`, mode 2031); whether a mode is set (`CSI ? MODE ; STATE $ y`);
/// the mouse (`CSI < BUTTON ; X ; Y M`, `m` a release); or any other `CSI ?` or `CSI <`.
#[derive(Debug, PartialEq)]
pub enum Report {
    Attributes(bool),
    Keys(bool),
    Focus(bool),
    Theme,
    Mode(u16, u8),
    Mouse { button: usize, x: usize, y: usize, release: bool },
    Other,
}

/// The key at the start of `bytes`, or the terminal's report: how many bytes it is, and what. `None` when more bytes
/// are needed to tell; with `whole`, no more are coming, and what is there is taken as it stands, but for a character
/// not all of whose bytes have come: it waits for the next, which is its own or shows that it is none. With `breaks`
/// (the viewer's reading) a control byte breaks off a key's sequence (ECMA-48): what came is a sequence that is no
/// key, and that byte begins what follows.
pub fn next(bytes: &[u8], whole: bool, breaks: bool) -> Option<(usize, Input)> {
    let key = |length: usize, name: &str| Some((length, Input::Key(name.into(), None)));
    let first = *bytes.first()?;
    if first == 0x1b {
        return match bytes.get(1) {
            None if whole => key(1, "esc"),
            None => None,
            Some(b'[') => {
                // A sequence not yet whole waits for its end, however long that takes to come.
                let end = bytes.iter().skip(2).position(|b| (0x40..=0x7e).contains(b) || (breaks && *b < 0x20));
                let Some(end) = end else {
                    // Alt-[ alone, with nothing after it for a moment, is that key; more than that waits, until it
                    // is too long to be a key (the kitty protocol's text of a key can be many numbers long).
                    return match bytes.len() {
                        2 if whole => key(2, "M-["),
                        1025.. => key(bytes.len(), ""),
                        _ => None,
                    };
                };
                match *bytes.get(end + 2)? {
                    last @ 0x40.. => Some((end + 3, sequence(&String::from_utf8_lossy(bytes.get(2..end + 2)?), last))),
                    _ => key(end + 2, ""),
                }
            }
            // The short forms of the arrows, Home, End and F1 to F4. Others (the keypad's) are not keys of ours.
            Some(b'O') => match bytes.get(2) {
                None if whole => key(2, "M-S-o"),
                None => None,
                Some(last @ (b'A'..=b'D' | b'H' | b'F' | b'P'..=b'S')) => key(3, &sequence("", *last).name()),
                Some(_) => key(3, ""),
            },
            // (Of three ESC the first is Escape by itself: a run of them is never one key of a long name.)
            Some(0x1b) if bytes.get(2) == Some(&0x1b) => key(1, "esc"),
            // (With Alt a key is in the old form, of which no more than its name is told.)
            Some(_) => {
                // (The terminal's words after an ESC are no words of its: a sequence that is no key.)
                let (length, name) =
                    next(bytes.get(1..)?, whole, breaks).map(|(length, input)| (length, input.name()))?;
                // (Held keys are named in one order, Ctrl, Alt, Shift, whatever form a key came in.)
                let named = match name.strip_prefix("C-") {
                    _ if name.is_empty() => name,
                    Some(rest) => format!("C-M-{rest}"),
                    None => format!("M-{name}"),
                };
                key(length + 1, &named)
            }
        };
    }
    let text = std::str::from_utf8(bytes.get(..(first.leading_ones() as usize).clamp(1, 4)).unwrap_or(bytes));
    let length = text.map_or_else(|none| none.error_len(), |text| Some(text.len()))?;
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
    let press = |c| Event { key: (u32::from(small(c)), b'u'), shifted: None, phase: Phase::Press, alone: false };
    let event = character.filter(|c| !c.is_control()).map(press);
    Some((length, Input::Key(name, event)))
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

/// What a key's sequence says beyond its name, in the kitty protocol's forms: which key it is (its number and the
/// sequence's last byte), the same for the sign it gives with Shift if that is told, its phase, and whether it is a
/// modifier key by itself (Shift, Ctrl and their like, and the locks). A character by itself is a press of its key (a
/// terminal may send a letter's press so and its release as a sequence: a sign is then known by its own number first
/// and by its key's after). None for other bytes: a key in the old form, of which no more is told.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    pub key: Key,
    pub shifted: Option<Key>,
    pub phase: Phase,
    pub alone: bool,
}

/// Whether a key is pressed (1, or none told), held and repeating (2), let go (3), or another number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Press,
    Repeat,
    Release,
    Other,
}

/// The key of an escape sequence with these parameters and last byte, or the terminal's report.
fn sequence(parameters: &str, last: u8) -> Input {
    // (The terminal's words, which are no key: any other `CSI ?` or `CSI <` is no key either.)
    if let Some(words) = parameters.strip_prefix('?') {
        let mode = || {
            let (mode, state) = words.strip_suffix('$')?.split_once(';')?;
            Some(Report::Mode(mode.parse().ok()?, state.parse().ok()?))
        };
        return Input::Report(match (last, words) {
            (b'c', _) => Report::Attributes(words.split([';', ':']).any(|n| n == "4")),
            (b'u', _) => Report::Keys(words.parse().is_ok_and(|flags: u8| flags & 1 != 0)),
            (b'n', "997;1" | "997;2") => Report::Theme,
            (b'y', _) => mode().unwrap_or(Report::Other),
            _ => Report::Other,
        });
    }
    if let Some(words) = parameters.strip_prefix('<') {
        // (A mouse report, always asked for in this form.)
        let mut numbers = words.split(';').filter_map(|n| n.parse().ok());
        return Input::Report(match (last, numbers.next(), numbers.next(), numbers.next()) {
            (b'M' | b'm', Some(button), Some(x), Some(y)) => Report::Mouse { button, x, y, release: last == b'm' },
            _ => Report::Other,
        });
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
        (b'I' | b'O', _) if parameters.is_empty() => return Input::Report(Report::Focus(last == b'I')),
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
                _ => return Input::Key(String::new(), event),
            }
        }
        (b'A'..=b'D', _) => {
            ["up", "down", "right", "left"].get(usize::from(last - b'A')).copied().unwrap_or_default().into()
        }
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
        (b'~', Some(200)) => return Input::Key("paste-start".into(), None),
        (b'~', Some(201)) => return Input::Key("paste-end".into(), None),
        _ => return Input::Key(String::new(), event),
    };
    // With Super, Hyper or Meta held it is no key of ours.
    if held & 0x38 != 0 {
        return Input::Key(String::new(), event);
    }
    let held = [(4, "C-"), (2, "M-"), (1, "S-")].iter().filter(|(bit, _)| modifier & bit != 0).map(|(_, name)| *name);
    Input::Key(held.chain([key.as_str()]).collect(), event)
}

/// The keypad's keys in the kitty protocol's numbers (57399 on), by the keys they double.
const KEYPAD: [&str; 28] = [
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "dot", "slash", "*", "-", "+", "enter", "=", ",", "left",
    "right", "up", "down", "pgup", "pgdn", "home", "end", "insert", "delete",
];

/// What the start of the terminal's bytes is to the viewer: so many bytes of a key or a report, of an answer to its
/// questions and what it says, or dropped (an answer that says nothing asked, one or a report cut short); or none yet.
#[derive(Debug, PartialEq)]
pub enum Read {
    Wait,
    Drop(usize),
    Answer(usize, Answer),
    Input(usize, Input),
}

/// What the terminal answered: a colour (OSC 10, 11, 4), or its cell in pixels (`CSI 6 ; H ; W t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    Colour(Slot, [u8; 3]),
    Cell(CellPx),
}

/// Whether more bytes may still arrive (`More`), a pause ended (`Pause`, so a lone ESC is Escape,
/// while an in-flight answer still waits), or the deadline elapsed (`Late`, nothing waits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    More,
    Pause,
    Late,
}

/// What the start of `bytes` is, in this order: first the terminal's own words (`words`), then a key (`next`).
/// An ESC just before the terminal's words is the Escape key by itself; before what may be the cell's answer
/// (`ESC [ 6`) it waits with it for its last byte (`ESC ESC [ 6 ~` being Alt-PgDn), and at `Edge::Late` it is
/// the Escape key and the answer begun is dropped.
pub fn read(bytes: &[u8], edge: Edge) -> Read {
    if let Some(read) = words(bytes, edge) {
        return read;
    }
    let after = bytes.get(1..).filter(|_| bytes.starts_with(b"\x1b\x1b")).unwrap_or_default();
    let said = words(after, edge);
    if edge != Edge::Late && matches!(after, [0x1b, b'[', b'0'..=b'9', ..]) && said == Some(Read::Wait) {
        return Read::Wait;
    }
    let whole = edge != Edge::More;
    let alone = said.is_some() || matches!(next(after, whole, true), Some((_, Input::Report(_))));
    next(if alone { b"\x1b" } else { bytes }, whole || alone, true)
        .map_or(Read::Wait, |(length, input)| Read::Input(length, input))
}

/// The terminal's words at the start of `bytes` (an answer to the viewer's questions, or a report cut short), or none.
/// A colour's is begun by `ESC ] 10;`, `11;` or `4;N;` (N 0 to 255); before that, what may still become one waits for
/// more only while the terminal sends more at once (`Edge::More`), else it is keys (`ESC ]`: Alt-]). Begun, it waits
/// for its end however its bytes come, to its deadline (`Edge::Late`: past it, it is dropped, and an ESC after it is a
/// key), read as the control string it is (ECMA-48): to BEL or ST (`ESC \`; a lone ESC ends it too, and begins what
/// follows), then judged: `rgb:` and three parts of 1 to 4 hex digits parted by `/`, `rgba:` and four, or `#` and 3, 6,
/// 9 or 12 hex digits is the colour, anything else is dropped whole. Another control byte (Enter, Ctrl-C, CAN, SUB)
/// breaks it off: what came is dropped, and that byte and those after it are keys; so is a value past `OSC_MAX` bytes,
/// at that many. The cell's (`CSI 6 ; H ; W t`) is read as the control sequence it is (ECMA-48), to its last byte, as fux-vt
/// reads one (a 0 before a number allowed; the first ends at `;`, `:` or an intermediate byte), and then judged: one
/// whose first number is 6 and last byte `t` is `6 ; H ; W`, H and W 1 to 65535, or it is dropped whole; one of another
/// last byte is a key (Ctrl-PgDn is `ESC [ 6 ; 5 ~`). Begun by `ESC [ 6` (or 0s, which a 6 may follow), it waits as a
/// colour's does, however long, and a byte that can be in no control sequence (a control) breaks it off as it does a
/// colour's. So does a report that has not ended (`ESC [ ?` or `ESC [ <`, then parameters): no byte of it is a key, and
/// no key waits behind it.
fn words(bytes: &[u8], edge: Edge) -> Option<Read> {
    let (at, waits) = if let Some(text) = bytes.strip_prefix(b"\x1b]") {
        let (start, slot) = match head(text) {
            Ok(head) => head,
            Err(maybe) => return (maybe && edge == Edge::More).then_some(Read::Wait),
        };
        // (Its value: what comes before BEL, ESC or another control, `OSC_MAX` bytes at most.)
        let body = text.get(start..).unwrap_or_default();
        let fits = body.iter().take(OSC_MAX + 1).take_while(|b| **b >= 0x20).count();
        let at = 2 + start + fits.min(OSC_MAX);
        let value = |length| {
            let rgb = body.get(..fits).and_then(|value| std::str::from_utf8(value).ok()).and_then(rgb);
            Some(rgb.map_or(Read::Drop(length), |rgb| Read::Answer(length, Answer::Colour(slot, rgb))))
        };
        match body.get(fits..).unwrap_or_default() {
            _ if fits > OSC_MAX => return Some(Read::Drop(at)),
            [0x07, ..] => return value(at + 1),
            [0x1b, b'\\', ..] => return value(at + 2),
            // (A lone ESC ends it, and begins what comes next.)
            [0x1b, _, ..] => return value(at),
            rest => (at, matches!(rest, [] | [0x1b])),
        }
    } else {
        let text = bytes.strip_prefix(b"\x1b[")?;
        let length = text.iter().take_while(|b| (0x20..0x40).contains(*b)).count();
        let (body, last) = (text.get(..length).unwrap_or_default(), text.get(length).copied());
        // (Its first number ends at a `;`, a `:` (a part of it) or an intermediate byte, as fux-vt reads it.)
        let first = body.split(|b| matches!(b, b';' | b':' | 0x20..0x30)).next().unwrap_or_default();
        let six = number(first) == Some(6);
        let at = 2 + body.len();
        match last {
            Some(b't') if six => {
                let mut fields = body.split(|b| *b == b';').map(number);
                return Some(match [(); 4].map(|()| fields.next()) {
                    [Some(Some(6)), Some(Some(h)), Some(Some(w)), None] if let Some(cell) = CellPx::new(w, h) => {
                        Read::Answer(at + 1, Answer::Cell(cell))
                    }
                    _ => Read::Drop(at + 1),
                });
            }
            Some(0x40..0x7f) => return None,
            // (Begun: a report, or its first number 6, or so far no more than 0s, which a 6 may follow.)
            _ if matches!(body, [b'?' | b'<', ..]) || six || (!body.is_empty() && number(body) == Some(0)) => {
                (at, last.is_none())
            }
            _ => return None,
        }
    };
    Some(if waits && edge != Edge::Late { Read::Wait } else { Read::Drop(at) })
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

/// The length of what begins an answer about a colour at the start of `text`, and which colour; else whether it may yet.
fn head(text: &[u8]) -> Result<(usize, Slot), bool> {
    const HEADS: [(&[u8], Slot); 2] = [(b"10;", Slot::Foreground), (b"11;", Slot::Background)];
    let Some(rest) = text.strip_prefix(b"4;") else {
        let head = HEADS.iter().find(|(head, _)| text.starts_with(head));
        return head
            .map(|(head, slot)| (head.len(), *slot))
            .ok_or_else(|| [&b"4;"[..], b"10;", b"11;"].iter().any(|head| head.starts_with(text)));
    };
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    let number = std::str::from_utf8(rest.get(..digits).unwrap_or_default()).ok().and_then(|n| n.parse::<u8>().ok());
    match (number.filter(|_| digits <= 3), rest.get(digits)) {
        (Some(n), Some(b';')) => Ok((2 + digits + 1, Slot::Indexed(n))),
        (number, None) => Err(digits == 0 || number.is_some()),
        _ => Err(false),
    }
}
