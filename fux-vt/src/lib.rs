//! The terminal emulator: bytes in, a grid of cells out. It answers the
//! queries programs wait on, keeps the lines that scroll off the top, and
//! takes sixel pictures whole.
//! It knows nothing of files or processes: it is `no_std`, so it cannot name a clock, a file or a thread.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod base64;
pub mod files;
mod frame;
mod grid;
pub mod sixel;
#[cfg(test)]
mod tests;
pub mod width;

pub use crate::base64::encode_base64 as base64_encode;
pub use crate::frame::Frame;
use crate::grid::{CLUSTER_MAX, Cell, Grid, Margins, append_char};
pub use crate::grid::{CellRef, Row, Width};
use crate::width::{Joiner, width};
use alloc::borrow::ToOwned as _;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString as _};
use alloc::{boxed::Box, format, vec, vec::Vec};
use core::fmt::{self, Write as _};
use core::num::NonZeroU16;

/// The most bytes one control string (or sixel picture) may have; a longer one is dropped and noted.
pub const STRING_MAX: usize = 4 << 20;
/// The most bytes one sixel picture may have.
pub const PICTURE_MAX: usize = STRING_MAX;
/// The most pictures a screen keeps; a new one past it drops the oldest.
const PICTURES_MAX: usize = 8;
/// The most columns and the most rows a screen may have.
pub const SIZE_MAX: usize = 500;
/// The most history kept between two looks by the holder; lines past it are dropped and noted.
const HISTORY_PENDING_MAX: usize = 4 << 20;
const HISTORY_FULL: &str = "lines were not kept in history: 4 MiB of it were waiting to be written";
/// (Room for an answer to every question about a colour that a viewer asks at its start.)
const REPLY_MAX: usize = 16 << 10;
const DROPPED: &str = "an answer to the program was dropped: 16 KiB of answers were waiting";
/// The most rows kept for the holder (`Term::set_keep_rows`) between two takes: at 500 columns and
/// 4 KiB of clusters a row, about 66 MB at worst.
const ROWS_MAX: usize = 4096;
const ROWS_FULL: &str = "rows were not kept: 4096 were waiting to be taken";
const ROW_FULL: &str = "a character lost its end: its row had 4 KiB of characters of more than one part";
/// The most links (OSC 8) a terminal keeps at once, and the most bytes a link's target may have (VTE's bound).
const LINKS_MAX: usize = 4096;
pub(crate) const URI_MAX: usize = 2083;
const LINK_REFUSED: &str = "a link (OSC 8) was printed as none: not http(s) or file, or not 2083 bytes of ASCII";
const LINKS_FULL: &str = "a link (OSC 8) was printed as none: 4096 links were on the screens";
/// The keyboard flags fux passes on (all of the kitty protocol's: escape codes told apart,
/// presses and releases, alternate keys, every key as an escape code, the text a key gives),
/// and how many sets of flags a program can push aside on a screen.
pub const KEYS: u8 = 31;
const KEYS_KEPT: usize = 16;
pub const TERM: &str = "xterm-256color"; // The terminal a pane claims to be (the README says why).
/// The primary device attributes (DA), the answer to `CSI c` and to DECID (`ESC Z`), with and without sixel (`4`).
const DA: &str = "\x1b[?62;22c";
const DA_SIXEL: &str = "\x1b[?62;4;22c";
/// What a program is told when it asks for a capability by its terminfo name (XTGETTCAP): what
/// this emulator does, and no more. A name that is not here is answered "not valid", each by
/// itself. (The README has the same table; a test holds the two together.)
pub const CAPS: &[(&str, &str)] = &[
    ("TN", TERM),
    ("name", TERM),
    ("Co", "256"),
    ("colors", "256"),
    ("RGB", "8/8/8"),
    ("Tc", ""),
    ("setrgbf", "\x1b[38;2;%p1%d;%p2%d;%p3%dm"),
    ("setrgbb", "\x1b[48;2;%p1%d;%p2%d;%p3%dm"),
    ("Smulx", "\x1b[4:%p1%dm"),
    ("Setulc", "\x1b[58:2::%p1%{65536}%/%d:%p1%{256}%/%{255}%&%d:%p1%{255}%&%dm"),
    ("Ss", "\x1b[%p1%d q"),
    ("Se", "\x1b[0 q"),
];

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

pub const BOLD: u8 = 1;
pub const DIM: u8 = 2;
pub const ITALIC: u8 = 4;
pub const REVERSE: u8 = 8;
pub const HIDDEN: u8 = 16;
pub const STRIKE: u8 = 32;
/// A cell's protection (DECSCA 1, or SPA): no look, and never told to a reader (`CellRef`, the pane's files).
const PROTECTED: u8 = 64;
/// A cell nothing was drawn in since it was cleared (xterm's CHARDRAWN unset): no look either, and in no pen.
pub(crate) const UNDRAWN: u8 = 128;

/// The underline style of a cell, when underlined: SGR `4:N` numbers them 1 to 5.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Underline {
    Single = 1,
    Double,
    Curly,
    Dotted,
    Dashed,
}

/// How a cell blinks, when it blinks: SGR 5 and 6.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Blink {
    Slow = 5,
    Rapid,
}

/// The looks that are one bit each: the SGR code that sets it, the bit, the code that takes it away.
/// (In the order a style's codes are written in, which is xterm's: 1, 4, 5, 7, 8, 2, 3, 9, with
/// the underline and the blink after the first.)
const LOOKS: [(u16, u8, u16); 6] =
    [(1, BOLD, 22), (7, REVERSE, 27), (8, HIDDEN, 28), (2, DIM, 22), (3, ITALIC, 23), (9, STRIKE, 29)];
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    /// The underline's colour, if it has one of its own.
    pub ul: Color,
    pub underline: Option<Underline>,
    pub blink: Option<Blink>,
    pub flags: u8,
}

impl Style {
    pub(crate) const DEFAULT: Style =
        Style { fg: Color::Default, bg: Color::Default, ul: Color::Default, underline: None, blink: None, flags: 0 };

    pub fn is_bold(self) -> bool {
        self.flags & BOLD != 0
    }
    pub fn is_dim(self) -> bool {
        self.flags & DIM != 0
    }
    pub fn is_italic(self) -> bool {
        self.flags & ITALIC != 0
    }
    pub fn is_reverse(self) -> bool {
        self.flags & REVERSE != 0
    }
    pub fn is_hidden(self) -> bool {
        self.flags & HIDDEN != 0
    }
    pub fn is_strike(self) -> bool {
        self.flags & STRIKE != 0
    }

    /// It protects what it writes (`PROTECTED`).
    pub(crate) fn protects(self) -> bool {
        self.flags & PROTECTED != 0
    }

    /// Its looks alone, all a reader is told (`CellRef`, `Cursor::style`, the pane's files): no protection, no UNDRAWN.
    pub(crate) fn visual(self) -> Style {
        Style { flags: self.flags & !(PROTECTED | UNDRAWN), ..self }
    }

    /// Which of the kinds of underline that are not one plain line it has: 2 to 5, as SGR `4:N` counts them.
    fn kind(self) -> Option<u8> {
        self.underline.filter(|kind| *kind != Underline::Single).map(|kind| kind as u8)
    }

    /// The SGR codes of a colour, each after a `;`: `base` is 30 for the text's, 40 for the
    /// background's, 50 for the underline's (which has the long form only).
    fn colour(out: &mut String, base: u8, color: Color, colons: bool) {
        let sep = if colons { ':' } else { ';' };
        match color {
            Color::Default => {}
            Color::Indexed(n @ 0..8) if base != 50 => push_semi_u8(out, base + n),
            Color::Indexed(n @ 8..16) if base != 50 => push_semi_u8(out, base + 52 + n),
            Color::Indexed(n) => {
                push_semi_u8(out, base + 8);
                out.push(sep);
                out.push('5');
                out.push(sep);
                push_u8(out, n);
            }
            Color::Rgb(r, g, b) => {
                push_semi_u8(out, base + 8);
                out.push(sep);
                out.push('2');
                if colons {
                    out.push(':');
                }
                for c in [r, g, b] {
                    out.push(sep);
                    push_u8(out, c);
                }
            }
        }
    }

    /// The SGR codes of its looks and of its two colours, each after a `;`: with `colons`, an underline with its kind.
    fn codes(self, out: &mut String, colons: bool) {
        let mut looks = LOOKS.iter().filter(|look| self.flags & look.1 != 0).map(|look| look.0).peekable();
        if looks.next_if_eq(&1).is_some() {
            out.push_str(";1");
        }
        match (self.underline, self.kind().filter(|_| colons)) {
            (_, Some(kind)) => {
                out.push_str(";4:");
                push_u8(out, kind);
            }
            (Some(_), None) => out.push_str(";4"),
            (None, None) => {}
        }
        if let Some(blink) = self.blink {
            push_semi_u8(out, blink as u8);
        }
        looks.for_each(|code| push_semi_u8(out, byte(code)));
        Style::colour(out, 30, self.fg, colons);
        Style::colour(out, 40, self.bg, colons);
    }

    /// The escape code that sets exactly this style.
    pub fn sgr(self, out: &mut String) {
        out.push_str("\x1b[0");
        self.codes(out, false);
        out.push('m');
        // An underline's kind and colour come in a code of their own, in the form with colons:
        // a terminal that does not know that form passes the whole code over, and has the
        // plain underline and the colours from the one before.
        if self.kind().is_some() || self.ul != Color::Default {
            let start = out.len();
            out.push_str("\x1b[");
            if let Some(kind) = self.kind() {
                out.push_str(";4:");
                push_u8(out, kind);
            }
            Style::colour(out, 50, self.ul, true);
            out.remove(start + 2);
            out.push('m');
        }
    }
}

/// Appends decimal `n` without `core::fmt` overhead.
fn push_u8(out: &mut String, n: u8) {
    if n >= 100 {
        out.push(char::from(b'0' + n / 100));
    }
    if n >= 10 {
        out.push(char::from(b'0' + (n / 10) % 10));
    }
    out.push(char::from(b'0' + n % 10));
}

fn push_semi_u8(out: &mut String, n: u8) {
    out.push(';');
    push_u8(out, n);
}

/// A colour as a program or a terminal gives one, its first eight bits of each part: `#` and
/// 3, 6, 9 or 12 hex digits (the high bits, as X reads them), or `rgb:R/G/B` with one to four
/// hex digits each (a part of the whole). No other form is one: no name, no `rgbi:`.
pub fn colour(text: &str) -> Option<[u8; 3]> {
    let ([r, g, b], scaled) = match (text.strip_prefix("rgb:"), text.strip_prefix('#')) {
        // (A fourth part stays in the third, which is then no number.)
        (Some(parts), _) => {
            let mut parts = parts.splitn(3, '/');
            ([parts.next()?, parts.next()?, parts.next()?], true)
        }
        (_, Some(hex)) if hex.is_ascii() && hex.len().is_multiple_of(3) => {
            let each = hex.len() / 3;
            ([hex.get(..each)?, hex.get(each..2 * each)?, hex.get(2 * each..)?], false)
        }
        _ => return None,
    };
    let value = |part: &str| {
        let hex = (1..=4).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_hexdigit());
        let n = u32::from_str_radix(part, 16).ok().filter(|_| hex)?;
        let bits = bits(part.len())?;
        u8::try_from(if scaled { n * 0xffff / ((1 << bits) - 1) } else { n << (16 - bits) } >> 8).ok()
    };
    Some([value(r)?, value(g)?, value(b)?])
}

/// The bits a colour's part of `len` hex digits holds: one to four of them, or it is none.
fn bits(len: usize) -> Option<u32> {
    u32::try_from(len).ok().filter(|n| (1..=4).contains(n)).map(|n| 4 * n)
}

/// A colour a program can set for its pane, or a terminal answers about: a palette number's (OSC 4), or one of the
/// two it draws with by default (OSC 10, 11).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Slot {
    Indexed(u8),
    Foreground,
    Background,
}

/// The colours a pane's program set, and one set for both screens. They are the pane's: its
/// cells are shown in them and a question is answered with them, until the program gives them
/// back (OSC 104, 110, 111, a full reset). The cells stay as they were written.
#[derive(Default)]
struct Palette(BTreeMap<Slot, [u8; 3]>);

impl fmt::Display for Slot {
    /// The OSC that sets or asks for it, with its number.
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Slot::Foreground => out.write_str("10"),
            Slot::Background => out.write_str("11"),
            Slot::Indexed(n) => write!(out, "4;{n}"),
        }
    }
}

impl Palette {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn get(&self, slot: Slot) -> Option<[u8; 3]> {
        self.0.get(&slot).copied()
    }

    /// Sets the colour for `slot`, or (none) gives it back.
    fn set(&mut self, slot: Slot, rgb: Option<[u8; 3]>) {
        _ = match rgb {
            Some(rgb) => self.0.insert(slot, rgb),
            None => self.0.remove(&slot),
        };
    }

    /// Gives back every palette number's colour (OSC 104 naming none).
    fn reset_indexed(&mut self) {
        self.0.retain(|slot, _| !matches!(slot, Slot::Indexed(_)));
    }
}

/// The targets of the links (OSC 8) on both screens, each kept once (empty: a free place), and the link
/// of what is printed next (`active`, 0: none). Those no cell has are taken back when room is wanted
/// (`Term::link`), and the next time not before as many bytes came as that sweep looked at cells and
/// places (`wait`), unless both screens were erased whole with no link open since (`clean`, a bit each).
#[derive(Default)]
pub(crate) struct Links {
    uris: Vec<(u64, Box<str>)>,
    active: u16,
    wait: usize,
    clean: u8,
    #[cfg(test)]
    sweeps: usize,
}

impl Links {
    /// The target of link `id`, if it is one.
    pub(crate) fn get(&self, id: u16) -> Option<&str> {
        let (_, uri) = self.uris.get(usize::from(id).checked_sub(1)?)?;
        Some(&**uri).filter(|uri| !uri.is_empty())
    }

    fn valid(uri: &str) -> bool {
        uri.len() <= URI_MAX
            && uri.bytes().all(|b| matches!(b, 0x21..=0x7e))
            && uri
                .split_once(':')
                .is_some_and(|(scheme, _)| ["http", "https", "file"].iter().any(|s| scheme.eq_ignore_ascii_case(s)))
    }

    /// The link of `uri`: the one kept, else a new one in a free place, if one is left.
    pub(crate) fn find(&mut self, uri: &str) -> Option<u16> {
        // FNV-1a: it only spares comparing most kept targets, so its quality bounds nothing.
        let hash =
            uri.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        let at = match self.uris.iter().position(|(h, kept)| *h == hash && **kept == *uri) {
            Some(at) => at,
            None => {
                let at = self.uris.iter().position(|(_, kept)| kept.is_empty()).unwrap_or(self.uris.len());
                match self.uris.get_mut(at) {
                    Some(free) => *free = (hash, uri.into()),
                    None if at < LINKS_MAX => self.uris.push((hash, uri.into())),
                    None => return None,
                }
                at
            }
        };
        u16::try_from(at + 1).ok()
    }

    /// Writes the OSC 8 that opens link `id`, or (none) ends one.
    pub(crate) fn tell(&self, id: u16, out: &mut String) {
        let _ = write!(out, "\x1b]8;;{}\x1b\\", self.get(id).unwrap_or_default());
    }
}

/// Whose protection was asked for last, as xterm keeps it (`protected_mode`, charproc.c:5135-5376): none since a
/// reset, or since an erase of the whole screen that kept none (util.c:2478); DEC's (DECSCA), which DECSED, DECSEL
/// and DECSERA keep; ISO's (SPA), which ED, EL and ECH keep (ECMA-48 8.3.129, ERM reset), and DECSED and DECSEL too
/// (xterm's known bug), not DECSERA. Protected cells stay protected whatever it is.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Guard {
    #[default]
    Off,
    Dec,
    Iso,
}

/// What DECRQM answers about a mode: DECRPM's second parameter (DEC STD 070 5-195).
#[derive(Clone, Copy)]
enum ModeReport {
    NotRecognized = 0,
    Set = 1,
    Reset = 2,
    PermanentlySet = 3,
    PermanentlyReset = 4,
}

impl ModeReport {
    /// A mode fux-vt keeps, as it is now.
    fn kept(on: bool) -> Self {
        if on { Self::Set } else { Self::Reset }
    }
}

/// The kind of an OSC 133 shell prompt mark.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MarkKind {
    Prompt,
    Command,
    Output,
    End(Option<u8>),
}

/// One OSC 133 shell mark, in the pane text's line/byte numbering.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mark {
    pub line: usize,
    pub byte: usize,
    pub kind: MarkKind,
}

/// Where a mark is: on the main screen, a row and a column, for as long as its row is there
/// (what is done to the screen's rows is done to it); a line of the pane's text and how many
/// bytes into it, once the row has gone into history.
#[derive(Clone, Copy, PartialEq)]
enum At {
    Screen(usize, usize),
    Text(usize, usize),
}

/// Where history's text ends: how many whole lines it has (the number of the line the screen's
/// first row is of); if its last row was not ended (its line goes on in the screen's first row),
/// how many bytes of that line it has.
#[derive(Clone, Copy, Default)]
struct Tail {
    lines: usize,
    open: Option<usize>,
}

impl Tail {
    /// Ends the line.
    fn end(&mut self, out: &mut String) {
        out.push('\n');
        *self = Tail { lines: self.lines + 1, ..Tail::default() };
    }
}

/// What the emulator produces besides the screen, for the holder to take: history when enough waits, or all at once.
#[derive(Default)]
#[must_use = "it has the program's answers, which are lost when it is dropped"]
pub struct Out {
    /// Answers to the program's queries, to be written to it.
    pub reply: Vec<u8>,
    /// Lines that scrolled off the top of the main screen, as plain text. History only grows.
    pub history: String,
    /// The rows that went to history (whether or not it kept their text), oldest first, each with
    /// whether its line goes on in the next (a line ends too where the next does not go on from
    /// it, `Row::continues`). Empty unless `Term::set_keep_rows`. A resize hands over the rows it
    /// pushes up as they are wrapped to the new width. `take` hands them over whatever `over` is;
    /// past `ROWS_MAX` waiting, the newer rows are dropped (and refused once) until it does.
    pub rows: Vec<(Row, bool)>,
    /// What was dropped for being over a bound, or refused, for the log (each kind once).
    pub refused: Vec<&'static str>,
    /// What the program put on the clipboard last.
    pub clipboard: Option<Vec<u8>>,
    /// The directory the program said it is in last (OSC 7): the host it named, and the path.
    pub cwd: Option<(String, String)>,
    /// What the program wanted noticed last (empty for the bell).
    pub notice: Option<String>,
    /// Whether the program rang the bell, whatever it wanted noticed after.
    pub bell: bool,
}

/// The character printed last, until its cell is moved or written: where the cursor was left, and
/// the character's place and what was in that cell before (no place, if it found no room).
/// (What was in that cell reads its cluster's text from `Term::under`.)
#[derive(Clone, Copy)]
struct Last {
    at: Option<(usize, usize, Cell)>,
    cursor: (usize, usize, bool),
    joiner: Joiner,
}

/// The cursor: where it is, and what a program saves and brings back with it (DECSC, DECRC).
#[derive(Clone, Copy, Default)]
pub struct Cursor {
    row: usize,
    col: usize,
    style: Style,
    origin: bool,
    graphics: [bool; 2],
    shift: bool,
    /// It waits at the row's end to wrap.
    wrap: bool,
}

impl Cursor {
    pub fn row(&self) -> usize {
        self.row
    }

    pub fn col(&self) -> usize {
        self.col
    }

    /// The look of what is written next: the pen (SGR), or for a saved cursor the one it brings back.
    pub fn style(&self) -> Style {
        self.style.visual()
    }

    /// Whether it waits at the row's end to wrap: the next character goes on the next row.
    pub fn waits_to_wrap(&self) -> bool {
        self.wrap
    }

    /// Its row and column, one that waits to wrap being one column past its row's end.
    fn place(self) -> (usize, usize) {
        (self.row, self.col + usize::from(self.wrap))
    }
}

/// The mouse reports a program asked for, by the DEC private mode that asks for them.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum MouseMode {
    #[default]
    Off = 0,
    X10 = 9,
    Normal = 1000,
    Button = 1002,
    Any = 1003,
}

impl MouseMode {
    /// Those that are on, by their numbers.
    pub(crate) const ALL: [MouseMode; 4] = [MouseMode::X10, MouseMode::Normal, MouseMode::Button, MouseMode::Any];

    /// The DEC private mode that asks for it (none: off).
    pub fn number(self) -> Option<u16> {
        (self != MouseMode::Off).then_some(self as u16)
    }

    /// The reports a DEC private mode asks for, if it is one of theirs.
    pub fn of(mode: usize) -> Option<MouseMode> {
        MouseMode::ALL.into_iter().find(|kind| *kind as usize == mode)
    }
}

/// The cursor's shape, as DECSCUSR numbers it (0: the terminal's own).
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum CursorShape {
    #[default]
    Default = 0,
    BlinkingBlock = 1,
    SteadyBlock = 2,
    BlinkingUnderline = 3,
    SteadyUnderline = 4,
    BlinkingBar = 5,
    SteadyBar = 6,
}

impl CursorShape {
    pub fn number(self) -> u8 {
        self as u8
    }

    /// The shape DECSCUSR's number says, if it is one.
    pub fn of(number: usize) -> Option<CursorShape> {
        use CursorShape::*;
        [Default, BlinkingBlock, SteadyBlock, BlinkingUnderline, SteadyUnderline, BlinkingBar, SteadyBar]
            .get(number)
            .copied()
    }
}

/// How input is to be sent to a program: what a pane's `modes` file says.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Modes {
    pub app_cursor: bool,
    pub app_keypad: bool,
    pub paste: bool,
    /// The program asked to be told when its pane gains and loses the keys (mode 1004).
    pub focus: bool,
    /// The mouse reports the program asked for, and whether as SGR (1006).
    pub mouse: MouseMode,
    pub mouse_sgr: bool,
    /// The keyboard flags in force (the kitty protocol): what the program on the screen shown asked for.
    pub keys: u8,
}

impl Modes {
    /// The modes that are one switch: the DEC mode that sets it and answers for it (the keypad's,
    /// DECNKM, is set by `ESC =` and `ESC >` too), its word in the `modes` file (in the order they
    /// are written), and where it is kept.
    pub(crate) fn switches(&mut self) -> [(usize, &'static str, &mut bool); 5] {
        [
            (1, "appcursor", &mut self.app_cursor),
            (66, "keypad", &mut self.app_keypad),
            (2004, "paste", &mut self.paste),
            (1004, "focus", &mut self.focus),
            // (Which reports, `mouse1002`, and in what form are two things a program sets apart.)
            (1006, "mousesgr", &mut self.mouse_sgr),
        ]
    }
}

/// A control sequence (CSI) as far as it has been read: each one starts as a new one of these.
#[derive(Default)]
struct Csi {
    /// Its numbers, each with whether a `:` came before it; the number being read, and whether a `:` came before that.
    params: [(u16, bool); 32],
    len: u8,
    param: Option<u16>,
    sub: bool,
    private: u8,
    inter: u8,
    /// The sequence's first number was left out.
    bare: bool,
    /// One of the sequence's numbers was too large to keep.
    huge: bool,
    /// It is malformed or has more parameters than are kept: it will be ignored.
    too_long: bool,
}

impl Csi {
    fn params(&self) -> &[(u16, bool)] {
        self.params.get(..usize::from(self.len)).unwrap_or(&self.params)
    }

    /// Resets scalar fields without zeroing the 128-byte `params` array (only `0..len` is ever read).
    fn reset(&mut self) {
        (self.len, self.param, self.sub, self.private, self.inter, self.bare, self.huge, self.too_long) =
            Default::default();
    }
}

#[derive(Default)]
enum State {
    #[default]
    Ground,
    Escape,
    /// With the byte that came after ESC.
    EscapeInter(u8),
    Csi,
    /// A string (OSC, DCS, APC, SOS, PM), kept in `bytes` up to its ST (or, for OSC alone, a BEL):
    /// `holed` if a control byte was dropped inside it; `esc` after an ESC seen inside it.
    Str {
        bytes: Vec<u8>,
        holed: bool,
        esc: bool,
    },
}

/// What is shown: the grid, the cursor and the modes. Whoever keeps a terminal reads its own
/// by reference; a reader of a pane's files has what they say (`files::Shown`).
pub struct Screen {
    main: Buffer,
    alt: Buffer,
    which: Which,
    cursor: Cursor,
    cursor_shown: bool,
    cursor_shape: CursorShape,
    sync: bool,
    /// The program is told the size each time it changes (mode 2048).
    report_size: bool,
    /// The program is told when the background turns from dark to light or back (mode 2031).
    report_theme: bool,
    /// How input is to be sent, but for the keyboard flags (each buffer has its own).
    modes: Modes,
    autowrap: bool,
    /// Left and right margin mode (DECLRMM, mode 69): DECSLRM is recognized while set.
    declrmm: bool,
    /// The whole screen in reverse video (DECSCNM, mode 5): kept and told by DECRQM, not shown (neither
    /// `Term::frame` nor the pane's files say it).
    reverse: bool,
    links: Links,
}

/// A picture the program drew: where what the screen has of it is, in cells, and how many of
/// its rows have gone off the screen's top (`row` is 0 then); the size in pixels of the cells it
/// was laid out in; and its bytes, until they are taken.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Picture {
    pub id: u32,
    pub row: usize,
    pub col: usize,
    pub cols: usize,
    pub rows: usize,
    pub off: usize,
    pub cell: (usize, usize),
    bytes: Option<Vec<u8>>,
}

/// What each screen has of its own: its rows, its pictures, the cursor saved on it (DECSC, or mode 1049 set
/// there), and the kitty keyboard protocol's flags its program asked for, with those pushed aside.
#[derive(Clone, Default)]
struct Buffer {
    grid: Grid,
    pictures: Vec<Picture>,
    saved: Cursor,
    keys: (u8, Vec<u8>),
}

/// Which screen: the main one, or the alternate one a program may have.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Which {
    Main,
    Alt,
}

/// What whoever keeps a terminal tells it of the world outside it, and sets for it: all of it is kept through a
/// program's full reset (RIS).
pub struct Told {
    /// What this terminal is called and its version, for a program that asks (XTVERSION).
    pub name: String,
    /// The size of a cell in pixels of the terminal the screen is shown on, as last told to `Term::resize`: a program
    /// is told pixels only from it (none while `None`).
    cell: Option<CellPx>,
    /// Whether DA1 advertises sixel graphics (`4`).
    pub sixel: bool,
    /// The outer terminal's colours, as last told (`Term::tell_colours`).
    colours: Colours,
    /// Whether the background was dark or light when last known, kept while none is.
    theme: Option<Theme>,
    /// The most pending history bytes buffered in `Out` (0 disables string history buffering).
    history_max: usize,
    keep_rows: bool,
}

impl Default for Told {
    fn default() -> Self {
        let (name, cell, colours, theme) = Default::default();
        Told { name, cell, sixel: true, colours, theme, history_max: HISTORY_PENDING_MAX, keep_rows: false }
    }
}

/// The size of a terminal's cell in pixels: its width and its height (both non-zero).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CellPx {
    pub w: NonZeroU16,
    pub h: NonZeroU16,
}

impl CellPx {
    pub fn new(w: u16, h: u16) -> Option<Self> {
        Some(CellPx { w: NonZeroU16::new(w)?, h: NonZeroU16::new(h)? })
    }

    pub(crate) fn px(self) -> (usize, usize) {
        (usize::from(self.w.get()), usize::from(self.h.get()))
    }
}

/// A terminal's own colours, each as far as it said: its default foreground and background (OSC
/// 10, 11) and its palette's first sixteen (OSC 4).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Colours {
    pub foreground: Option<[u8; 3]>,
    pub background: Option<[u8; 3]>,
    pub palette: [Option<[u8; 3]>; 16],
}

/// Whether a background is dark or light, as mode 2031 numbers them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Theme {
    Dark = 1,
    Light = 2,
}

/// Whether a background is dark or light: dark when its luminance, 0.2126 R + 0.7152 G + 0.0722 B of the parts as
/// sent (not made linear), is under half of the most.
fn theme(background: [u8; 3]) -> Theme {
    let [r, g, b] = background.map(u32::from);
    if 2126 * r + 7152 * g + 722 * b < 1_275_000 { Theme::Dark } else { Theme::Light }
}

/// Palette 16 to 255 as xterm has them, fixed: a 6x6x6 cube, then 24 greys.
fn xterm(index: u8) -> Option<[u8; 3]> {
    let level = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
    match index {
        16..=231 => Some([(index - 16) / 36, (index - 16) / 6 % 6, (index - 16) % 6].map(level)),
        232..=255 => Some([8 + 10 * (index - 232); 3]),
        _ => None,
    }
}

pub struct Term {
    screen: Screen,
    told: Told,
    margins: Margins,
    insert: bool,
    /// Conformance level (DECSCL, 1 to 5): from 4, DECLRMM/DECSLRM and the rectangular area operations are recognized.
    level: u8,
    /// The boolean DEC modes put aside as set by XTSAVE (`saved_mode`), and the saved mouse modes (places 9 and 1000).
    saved_flags: BTreeSet<usize>,
    saved_mouse: (MouseMode, MouseMode),
    /// Whose protection was asked for last: what the erases keep (`Guard`).
    guard: Guard,
    /// DECSACE's Ps: 2, DECCARA and DECRARA change a rectangle; any other, a stream of cells.
    extent: u16,
    tabs: Vec<bool>,
    last: char,
    /// The character printed last, and what the next one needs to know to join it; and the text
    /// of the cluster that was in its cell, if one was.
    cluster: Option<Last>,
    under: String,
    /// The marks a shell put at its prompts (OSC 133): where, kind (with exit code on `End`). The last thousand.
    marks: Vec<(At, MarkKind)>,
    /// How many marks were before those: the oldest, dropped as more than a thousand came.
    dropped: u64,
    /// Where history ends.
    tail: Tail,
    state: State,
    csi: Csi,
    /// The bytes read so far of a character of more than one.
    utf8: ([u8; 4], u8),
    out: Out,
    next_picture: u32,
    /// The title now, and the titles a program put aside to bring back (`CSI 22 t`, `CSI 23 t`), at most 8
    /// (OSC 0 and 2 set it; OSC 1, the icon's name, is not kept).
    title: String,
    titles: Vec<String>,
    palette: Palette,
    /// Narrowed left and right margins (DECSLRM); `None` means full width (`0..cols`).
    h_margins: Option<Margins>,
    /// (Tests: every byte is printed alone, as runs of ASCII are to come out.)
    #[cfg(test)]
    pub(crate) bytewise: bool,
}

impl Screen {
    fn buffer(&self) -> &Buffer {
        if self.which == Which::Alt { &self.alt } else { &self.main }
    }

    fn buffer_mut(&mut self) -> &mut Buffer {
        if self.which == Which::Alt { &mut self.alt } else { &mut self.main }
    }

    pub fn cols(&self) -> usize {
        self.buffer().grid.cols()
    }

    pub fn rows(&self) -> usize {
        self.buffer().grid.len()
    }

    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    pub fn cursor_shown(&self) -> bool {
        self.cursor_shown
    }

    pub fn cursor_shape(&self) -> CursorShape {
        self.cursor_shape
    }

    /// The program is in the middle of drawing (mode 2026): what it has drawn so far is not to be shown yet.
    pub fn sync(&self) -> bool {
        self.sync
    }

    pub fn is_alt(&self) -> bool {
        self.which == Which::Alt
    }

    /// Which screen is shown.
    pub fn which(&self) -> Which {
        self.which
    }

    pub fn row(&self, row: usize) -> Option<impl Iterator<Item = CellRef<'_>>> {
        let row = self.buffer().grid.get(row)?;
        Some((0..row.len()).filter_map(move |col| row.linked(col, Some(&self.links))))
    }

    /// Whether `row` continues from the row above it (soft-wrapped).
    pub fn row_wraps(&self, row: usize) -> bool {
        self.buffer().grid.get(row).is_some_and(Row::continues)
    }

    pub fn cell_at(&self, row: usize, col: usize) -> Option<CellRef<'_>> {
        self.buffer().grid.get(row)?.linked(col, Some(&self.links))
    }

    fn cell(&self, row: usize, col: usize) -> Option<&Cell> {
        self.buffer().grid.get(row)?.cells().get(col)
    }

    /// The modes that are one switch (`Modes::switches`, and these), by the DEC mode that sets it.
    fn switches(&mut self) -> impl Iterator<Item = (usize, &mut bool)> {
        let more = [
            (5, &mut self.reverse),
            (6, &mut self.cursor.origin),
            (7, &mut self.autowrap),
            (25, &mut self.cursor_shown),
            (69, &mut self.declrmm),
            (2026, &mut self.sync),
            (2031, &mut self.report_theme),
            (2048, &mut self.report_size),
        ];
        self.modes.switches().into_iter().map(|(mode, _, on)| (mode, on)).chain(more)
    }

    /// How input is to be sent to the program (what the `modes` file says).
    pub fn modes(&self) -> Modes {
        // (The keyboard flags in force are those the program on the screen shown asked for.)
        Modes { keys: self.buffer().keys.0, ..self.modes }
    }

    /// Whether a character written at the row's end wraps to the next row (mode 7).
    pub fn autowrap(&self) -> bool {
        self.autowrap
    }

    /// The sixel pictures on the screen shown.
    pub fn pictures(&self) -> &[Picture] {
        &self.buffer().pictures
    }

    #[cfg(test)]
    pub(crate) fn from_rows(rows: Vec<Row>, cols: usize, links: Links) -> Screen {
        let mut screen = Term::new(cols, rows.len()).screen;
        screen.main.grid = Grid::new(cols.clamp(1, SIZE_MAX), rows, screen.rows(), Cell::DEFAULT);
        screen.links = links;
        screen
    }
}

impl Term {
    pub fn new(cols: usize, rows: usize) -> Term {
        let (cols, rows) = (cols.clamp(1, SIZE_MAX), rows.clamp(1, SIZE_MAX));
        let buffer = || Buffer { grid: Grid::new(cols, Vec::new(), rows, Cell::DEFAULT), ..Buffer::default() };
        Term {
            screen: Screen {
                main: buffer(),
                alt: buffer(),
                which: Which::Main,
                cursor: Cursor::default(),
                cursor_shown: true,
                cursor_shape: CursorShape::Default,
                sync: false,
                report_size: false,
                report_theme: false,
                modes: Modes::default(),
                autowrap: true,
                declrmm: false,
                reverse: false,
                links: Links::default(),
            },
            told: Told::default(),
            margins: Margins::full(rows),
            insert: false,
            level: 4,
            saved_flags: BTreeSet::new(),
            saved_mouse: (MouseMode::Off, MouseMode::Off),
            guard: Guard::Off,
            extent: 0,
            tabs: (0..SIZE_MAX).map(|c| c % 8 == 0).collect(),
            last: '\0',
            cluster: None,
            under: String::new(),
            marks: Vec::new(),
            dropped: 0,
            tail: Tail::default(),
            state: State::Ground,
            csi: Csi::default(),
            utf8: ([0; 4], 0),
            out: Out::default(),
            next_picture: 1,
            title: String::new(),
            titles: Vec::new(),
            palette: Palette::default(),
            h_margins: None,
            #[cfg(test)]
            bytewise: false,
        }
    }

    /// The rows of the screen shown, to be written.
    fn grid(&mut self) -> &mut Grid {
        &mut self.screen.buffer_mut().grid
    }

    /// The screen currently shown (main or alternate).
    pub fn shown(&self) -> &Screen {
        &self.screen
    }

    /// The cursor saved on a screen (DECSC; on the main one also mode 1049, which brings it back
    /// as it leaves the alternate one).
    pub fn saved(&self, which: Which) -> Cursor {
        if which == Which::Alt { self.screen.alt.saved } else { self.screen.main.saved }
    }

    /// The scroll region: its first and last rows, from 0 (DECSTBM).
    pub fn margins(&self) -> (usize, usize) {
        self.margins.get()
    }

    /// The left and right margins: first and last columns, from 0 (DECSLRM).
    fn h_margins(&self) -> (usize, usize) {
        self.h_margins.map_or((0, self.screen.cols() - 1), Margins::get)
    }

    fn in_lr(&self, col: usize) -> bool {
        self.h_margins.is_none_or(|m| (m.get().0..=m.get().1).contains(&col))
    }

    /// Exclusive right column limit for printing from `col`: right margin + 1 unless already past it.
    fn print_limit(&self, col: usize) -> usize {
        self.h_margins.map(|m| m.get().1).filter(|&right| col <= right).map_or(self.screen.cols(), |right| right + 1)
    }

    /// The program-set colour for palette entry `index` (OSC 4), if set.
    pub fn palette(&self, index: u8) -> Option<[u8; 3]> {
        self.palette.get(Slot::Indexed(index))
    }

    /// The program-set default foreground colour (OSC 10), if set.
    pub fn foreground(&self) -> Option<[u8; 3]> {
        self.palette.get(Slot::Foreground)
    }

    /// The program-set default background colour (OSC 11), if set.
    pub fn background(&self) -> Option<[u8; 3]> {
        self.palette.get(Slot::Background)
    }

    /// Bounds the pending history bytes kept in `Out` (0 disables string history buffering).
    pub fn set_history_max(&mut self, bytes: usize) {
        self.told.history_max = bytes;
    }

    /// Keeps each row of the main screen that goes to history, with its cells, in `Out::rows`.
    /// Turned off, it keeps no more; the rows already waiting are still handed over by `take`.
    pub fn set_keep_rows(&mut self, on: bool) {
        self.told.keep_rows = on;
    }

    /// What the terminal is told of the world outside it: to be read, and to be said anew.
    pub fn told(&mut self) -> &mut Told {
        &mut self.told
    }

    /// The pictures on either screen whose bytes were not taken yet: the number of each and its bytes.
    pub fn new_pictures(&mut self) -> Vec<(u32, Vec<u8>)> {
        let pictures = self.screen.main.pictures.iter_mut().chain(&mut self.screen.alt.pictures);
        pictures.filter_map(|p| Some((p.id, p.bytes.take()?))).collect()
    }

    /// Whether either screen has the picture of this number.
    pub fn has_picture(&self, id: u32) -> bool {
        self.screen.main.pictures.iter().chain(&self.screen.alt.pictures).any(|p| p.id == id)
    }

    /// Of the pictures on both screens, those whose number `keep` says to keep stay.
    pub fn keep_pictures(&mut self, keep: impl Fn(u32) -> bool) {
        self.screen.main.pictures.retain(|p| keep(p.id));
        self.screen.alt.pictures.retain(|p| keep(p.id));
    }

    /// Whether `data` (what is between `ESC P` and `ESC \`) is a sixel picture: optional parameter
    /// numbers, `q`, printable bytes.
    pub fn is_sixel(data: &[u8]) -> bool {
        let numbers = data.iter().take_while(|b| b.is_ascii_digit() || **b == b';').count();
        matches!(data.get(numbers..), Some([b'q', rest @ ..]) if rest.iter().all(|b| (0x20..=0x7e).contains(b)))
    }

    /// Primary device attributes answer (advertising sixel `4` when `told.sixel` is set).
    fn da(&self) -> &'static str {
        if self.told.sixel { DA_SIXEL } else { DA }
    }

    /// Tells the terminal the outer terminal's colours, each kept until told again: a question
    /// about a colour the program did not set is answered with them. A program that asked to
    /// hear of it (mode 2031) is told when the background it would be answered with turns dark
    /// from light or back: from the one last known to another, however long none was known
    /// between (the first known it is told only when it asks, `CSI ? 996 n`).
    pub fn tell_colours(&mut self, colours: Colours) {
        let was = self.answer(Slot::Background).map(theme).or(self.told.theme);
        self.told.colours = colours;
        let now = self.answer(Slot::Background).map(theme);
        if self.screen.report_theme && was.is_some() && now.is_some() && now != was {
            self.report_theme();
        }
        self.told.theme = now.or(was);
    }

    /// The colour a question about `slot` is answered with: the program's, else the outer
    /// terminal's as told, else (palette 16 to 255) xterm's.
    fn answer(&self, slot: Slot) -> Option<[u8; 3]> {
        let told = &self.told.colours;
        self.palette.get(slot).or(match slot {
            Slot::Foreground => told.foreground,
            Slot::Background => told.background,
            Slot::Indexed(n) => told.palette.get(usize::from(n)).copied().flatten().or_else(|| xterm(n)),
        })
    }

    /// Whether the background is dark or light (2031's report), if one is known.
    fn report_theme(&mut self) {
        if let Some(theme) = self.answer(Slot::Background).map(theme) {
            self.respond(&format!("\x1b[?997;{}n", theme as u8));
        }
    }

    /// The window title the program set last, without control characters (empty: none).
    pub fn title(&self) -> &str {
        &self.title
    }

    /// How much history waits to be taken, in bytes.
    pub fn waits(&self) -> usize {
        self.out.history.len()
    }

    /// What was produced since the last time this was asked: the answers, refusals and rows; the history
    /// once `over` bytes of it wait; and the rest (what the program said once) when `over` is 0.
    pub fn take(&mut self, over: usize) -> Out {
        if over == 0 {
            return core::mem::take(&mut self.out);
        }
        let (reply, refused, rows) = (
            core::mem::take(&mut self.out.reply),
            core::mem::take(&mut self.out.refused),
            core::mem::take(&mut self.out.rows),
        );
        let history = if self.waits() >= over { core::mem::take(&mut self.out.history) } else { String::new() };
        Out { reply, refused, rows, history, ..Out::default() }
    }

    // ---- history ---------------------------------------------------------

    /// Appends `row`'s text to history (keeping wrapped lines whole, ending an open line if the row
    /// does not continue it or the pending buffer is full) and to `Out::rows` if requested.
    fn push_history(told: &Told, tail: &mut Tail, out: &mut Out, row: &Row, goes_on: bool) {
        let kept = out.history.len() < told.history_max;
        if tail.open.is_some() && !(kept && row.continues()) {
            tail.end(&mut out.history);
        }
        if kept {
            let start = out.history.len();
            files::row_text(row, goes_on, &mut out.history);
            tail.open = goes_on.then(|| tail.open.unwrap_or(0) + out.history.len() - start);
            if !goes_on {
                tail.end(&mut out.history);
            }
        } else if told.history_max > 0 {
            refuse(out, HISTORY_FULL);
        }
        if told.keep_rows {
            if out.rows.len() < ROWS_MAX {
                out.rows.push((row.clone(), goes_on));
            } else {
                refuse(out, ROWS_FULL);
            }
        }
    }

    /// How many bytes history has of the line it ends in, if that goes on in the screen's first row
    /// and all of history was taken.
    pub fn open_line(&self) -> Option<usize> {
        self.tail.open.filter(|_| self.waits() == 0)
    }

    /// Ends that line `back` bytes before history's end (some, and fewer than the line has): a line break
    /// the program did not print, which whoever keeps history writes there (it cuts a line that never
    /// ends). What follows is the next line, and a mark there is on it. False, and nothing ended, if
    /// history has no such line, or was not given all of it.
    pub fn end_line(&mut self, back: usize) -> bool {
        let line = self.tail.lines;
        let Some(cut) = self.open_line().and_then(|open| open.checked_sub(back)).filter(|cut| *cut > 0 && back > 0)
        else {
            return false;
        };
        for mark in &mut self.marks {
            if let At::Text(at, bytes) = &mut mark.0
                && *at == line
                && *bytes >= cut
            {
                (*at, *bytes) = (line + 1, *bytes - cut);
            }
        }
        self.tail = Tail { lines: line + 1, open: Some(back) };
        true
    }

    /// The place on the main screen of a line of the pane's text and so many bytes into it, if
    /// that is on the screen (and not in history, or nowhere).
    fn screen_place(&self, line: usize, bytes: usize) -> Option<(usize, usize)> {
        let main = &self.screen.main.grid;
        let goes_on = |y: usize| main.get(y).is_some_and(Row::continues);
        let mut number = self.tail.lines;
        let first = (0..main.len()).find(|&y| {
            number += usize::from(y > 0 && !goes_on(y));
            number == line && (y > 0 || !goes_on(0) || self.tail.open.is_some())
        })?;
        let before = if first == 0 && goes_on(0) { self.tail.open.unwrap_or(0) } else { 0 };
        let mut left = bytes.checked_sub(before)?;
        for (y, (row, goes_on)) in with_next(main.iter()).enumerate().skip(first) {
            for x in 0..row.len() - usize::from(goes_on && row.gap()) {
                let len = row.cells().get(x).map_or(1, |cell| row.str(cell).len());
                let Some(rest) = left.checked_sub(len) else { return Some((y, x)) };
                left = rest;
            }
            // (At a row's end rather than at the start of the row the line goes on in: where
            // the cursor waits to wrap, which is where a mark is put.)
            if left == 0 || !goes_on {
                return Some((y, row.len()));
            }
        }
        None
    }

    /// Where each mark is, those on rows `rows` of the main screen told as places in the pane's
    /// text: the line's number, and how many bytes of the line's text are before the mark (those
    /// history has of it among them). Each row's line and the bytes of the line before the row
    /// are counted once, and only as far down as a mark is: a thousand marks cost one walk over
    /// the screen, and a scroll with no mark on its rows costs none.
    fn texts(&self, rows: core::ops::Range<usize>) -> Vec<At> {
        let main = &self.screen.main.grid;
        let last = main.len().saturating_sub(1);
        let on = |at: At| match at {
            At::Screen(row, col) if rows.contains(&row) => Some((row.min(last), col)),
            _ => None,
        };
        let down = self.marks.iter().filter_map(|mark| on(mark.0)).map(|(row, _)| row + 1).max().unwrap_or(0);
        let (mut line, mut bytes, mut starts) = (self.tail.lines, 0, Vec::with_capacity(down));
        for (y, row) in main.iter().enumerate().take(down) {
            match (y, row.continues()) {
                (0, true) => bytes = self.tail.open.unwrap_or(0),
                (0, false) | (_, true) => {}
                (_, false) => (line, bytes) = (line + 1, 0),
            }
            starts.push((line, bytes));
            bytes += row.text_bytes(usize::MAX);
        }
        let place = |(row, col): (usize, usize)| {
            let (line, before) = starts.get(row).copied().unwrap_or((self.tail.lines, 0));
            At::Text(line, before + main.get(row).map_or(0, |cells| cells.text_bytes(col)))
        };
        self.marks.iter().map(|mark| on(mark.0).map_or(mark.0, place)).collect()
    }

    /// The marks on rows `rows` of the main screen become places in the text.
    fn mark_texts(&mut self, rows: core::ops::Range<usize>) {
        let texts = self.texts(rows);
        self.marks.iter_mut().zip(texts).for_each(|(mark, at)| mark.0 = at);
    }

    /// The shell's OSC 133 marks, in the pane text's line/byte numbering.
    pub fn marks(&self) -> Vec<Mark> {
        self.marks
            .iter()
            .zip(self.texts(0..usize::MAX))
            .filter_map(|(&(_, kind), at)| match at {
                At::Text(line, byte) => Some(Mark { line, byte, kind }),
                At::Screen(..) => None,
            })
            .collect()
    }

    /// How many marks were dropped from the front of `marks`, which are the last thousand: the
    /// n-th of them (from 1) is mark number this + n for as long as it is kept. It never goes back.
    pub fn marks_dropped(&self) -> u64 {
        self.dropped
    }

    /// What is done to the main screen's rows is done to the marks on them: `to` says where a
    /// mark at a row and column goes.
    fn move_marks(&mut self, to: impl Fn(usize, usize) -> (usize, usize)) {
        for mark in self.marks.iter_mut().filter(|_| !self.screen.is_alt()) {
            if let At::Screen(row, col) = &mut mark.0 {
                (*row, *col) = to(*row, *col);
            }
        }
    }

    /// When a line that history has the start of no longer goes on in the screen's first row
    /// (that row was erased), history's line is ended there.
    fn settle(&mut self) {
        if self.tail.open.is_some() && !self.screen.main.grid.first().is_some_and(Row::continues) {
            self.tail.end(&mut self.out.history);
        }
    }

    // ---- the grid --------------------------------------------------------

    fn blank(&self) -> Cell {
        Cell::blank(self.screen.cursor.style)
    }

    /// Blanks a wide character that a boundary before column `at` would cut in two.
    fn split(&mut self, row: usize, at: usize) {
        let blank = self.blank();
        if self.screen.cell(row, at).is_some_and(Cell::is_tail) {
            self.forget((row, at.saturating_sub(1))..(row, at + 1));
            self.grid().fill(row, at.saturating_sub(1)..at + 1, blank);
        }
    }

    /// The cells of a row in `col..end` go `n` columns on, blanks coming in at `col` (`on`), or back
    /// over the `n` at `col`, blanks coming in at `end`. The marks in `marks..end` go with their cells
    /// (one on a cell taken out, to where that part begins), half a wide character becomes a blank,
    /// and the row's first cell, whichever that is now, says if the row goes on. Those coming in at `col` are drawn
    /// (xterm's ICH, screen.c:1382).
    fn shift(&mut self, row: usize, col: usize, end: usize, n: usize, on: bool, marks: usize) {
        let blank = if on { self.blank().drawn() } else { self.blank() };
        let goes_on = col == 0 && end == self.screen.cols() && self.screen.row_wraps(row);
        self.split(row, col);
        if !on {
            self.split(row, col.saturating_add(n).min(end));
        }
        self.split(row, end);
        self.forget((row, col)..(row, end));
        let to = |c: usize| if on { (c + n).min(end) } else { c.saturating_sub(n).max(col) };
        let bound = end + usize::from(end == self.screen.cols());
        self.move_marks(|r, c| (r, if r == row && (marks..bound).contains(&c) { to(c) } else { c }));
        self.grid().shift(row, col..end, n, on, blank);
        self.uncover(row..row + 1, col, if end == self.screen.cols() { usize::MAX } else { end });
        if col == 0 {
            self.grid().set_continues(row, goes_on);
        }
    }

    /// The pictures that lie on cells `from` to `to` of the rows `rows` are written over: they go. (A row erased to its
    /// end is erased past it, and the display erased to its end below it too. Asked first, as in `scroll_pictures`: a flood prints over none.)
    fn uncover(&mut self, rows: core::ops::Range<usize>, from: usize, to: usize) {
        let pictures = &mut self.screen.buffer_mut().pictures;
        let on = |p: &Picture| p.row < rows.end && rows.start < p.row + p.rows && p.col < to && from < p.col + p.cols;
        if pictures.iter().any(on) {
            pictures.retain(|p| !on(p));
        }
    }

    /// Pictures move with rows `from..=bottom` when those scroll by `n`; one
    /// that would leave those rows, or lies across their edge, goes. Off the
    /// screen's top a picture goes row by row: it stays while it has one left.
    /// Past the screen's last row it is only not shown.
    fn scroll_pictures(&mut self, from: usize, n: usize, up: bool) {
        let bottom = self.margins().1;
        let low = if bottom + 1 == self.screen.rows() { usize::MAX } else { bottom + 1 };
        let pictures = &mut self.screen.buffer_mut().pictures;
        if pictures.is_empty() {
            return;
        }
        pictures.retain_mut(|p| {
            let end = p.row + p.rows;
            if end <= from || p.row > bottom {
                return true;
            }
            let inside = p.row >= from && end <= low;
            if up {
                let gone = if from == 0 { (n - n.min(p.row)).min(p.rows) } else { 0 };
                let stays = inside && p.row + gone >= from + n && gone < p.rows;
                (p.row, p.rows, p.off) = (p.row.saturating_sub(n), p.rows - gone, p.off + gone);
                stays
            } else {
                p.row += n;
                inside && p.off == 0 && end.saturating_add(n) <= low && p.row <= bottom
            }
        });
    }

    /// Row `row` no longer goes on from the one above it: its neighbour is another now.
    fn parts(&mut self, row: usize) {
        self.grid().set_continues(row, false);
    }

    /// Blanks the cells from `from` up to `to`, each a row and a column: the rows between whole. A protected cell
    /// stays under ISO's protection, or any with `selective` (DECSED, DECSEL: `Guard`); whether one may have. As
    /// xterm's ClearInLine (util.c:2253), a blank before a row's end or a cell kept is drawn (not `UNDRAWN`).
    fn erase(&mut self, mut from: (usize, usize), mut to: (usize, usize), selective: bool) -> bool {
        let guard = self.guard == Guard::Iso || (selective && self.guard == Guard::Dec);
        let (blank, cols) = (self.blank(), self.screen.cols());
        // (Half a wide character erased is the character erased: its other cell is of the erased part.)
        let half = |(row, at)| usize::from(self.screen.cell(row, at).is_some_and(Cell::is_tail));
        (from.1, to.1) = (from.1.saturating_sub(half(from)), to.1 + half(to));
        self.forget(from..to);
        for row in from.0..=to.0 {
            let (start, end) = (if row == from.0 { from.1 } else { 0 }, if row == to.0 { to.1 } else { cols });
            if start == 0 && end == cols {
                // A row erased whole is an empty line: the next row does not go on from it.
                self.parts(row + 1);
            }
            if guard {
                let kept = (start..end).rev().find(|&x| self.screen.cell(row, x).is_some_and(Cell::is_protected));
                let (split, mut x) = (if end < cols { end } else { kept.unwrap_or(start) }, start..end);
                self.grid().each(row, start..end, |cell| {
                    let blank = if x.next().is_some_and(|x| x < split) { blank.drawn() } else { blank };
                    *cell = if cell.is_protected() { *cell } else { blank };
                });
                if start == 0 {
                    self.grid().set_continues(row, false);
                }
            } else {
                self.grid().fill(row, start..end, if end < cols { blank.drawn() } else { blank });
            }
            self.uncover(row..row + 1, start, if end == cols { usize::MAX } else { end });
        }
        self.screen.cursor.wrap = false;
        // (The marks on what is erased are, in their order, where the erased part begins: what
        // they marked is gone, and they mark nothing of what is written there next. The place
        // right after it is its end too.)
        self.move_marks(|r, c| if (from..=to).contains(&(r, c)) { from } else { (r, c) });
        guard
    }

    /// Moves marks inside `from..=bottom` and `cols` when those rows scroll up (`up`) or down by `n`.
    fn scroll_marks(&mut self, from: usize, bottom: usize, cols: core::ops::Range<usize>, n: usize, up: bool) {
        let width = self.screen.cols();
        self.move_marks(|row, col| match row {
            row if row < from || row > bottom || !cols.contains(&col) => (row, col),
            row if up && row >= from + n => (row - n, col),
            _ if up => (from, cols.start),
            row if row + n > bottom => (bottom, width),
            row => (row + n, col),
        });
    }

    /// Moves rows `from..=bottom` up (`up`) or down by `n`, blank rows coming in at the vacated end (full-width path).
    fn scroll_full(&mut self, from: usize, n: usize, up: bool, wrapping: bool) {
        let (bottom, cols) = (self.margins().1, self.screen.cols());
        let n = n.min(bottom + 1 - from.min(bottom));
        let blank = self.blank();
        let kept = up && from == 0 && !self.screen.is_alt();
        self.forget((from, 0)..(bottom + 1, 0));
        // A mark on a row that goes into history is from then on a place in the text; on a row
        // that is dropped, it is where the rows that stay begin; on a row that moves, it moves.
        if kept {
            self.settle();
        }
        if !self.marks.is_empty() {
            if kept {
                self.mark_texts(0..n);
            }
            self.scroll_marks(from, bottom, 0..usize::MAX, n, up);
        }
        if from > bottom || bottom >= self.screen.rows() {
            return;
        }
        if up {
            for y in from..from + n {
                let grid = &self.screen.buffer().grid;
                // (The row the text is just wrapping out of, which `wrapping` says, has no next row yet.)
                let goes_on = if y < bottom { grid.get(y + 1).is_some_and(Row::continues) } else { wrapping };
                if let Some(row) = grid.get(y).filter(|_| kept) {
                    Term::push_history(&self.told, &mut self.tail, &mut self.out, row, goes_on);
                }
                self.grid().fill(y, 0..cols, blank);
            }
        }
        self.grid().rotate(from..=bottom, n, up);
        if !up {
            (from..from + n).for_each(|row| self.grid().fill(row, 0..cols, blank));
        }
        if !self.screen.buffer().pictures.is_empty() {
            self.scroll_pictures(from, n, up);
        }
        // Rows have new neighbours at both ends of what moved.
        if !kept {
            self.parts(if up { from } else { from + n });
        }
        if bottom + 1 < self.screen.rows() {
            self.parts(bottom + 1);
        }
    }

    /// Scrolls columns `left..=right` of rows `from..=bottom` up (`up`) or down by `n`,
    /// repairing wide characters straddling either margin; nothing goes to history.
    fn scroll_lr(&mut self, from: usize, n: usize, up: bool) {
        let (bottom, (left, right)) = (self.margins().1, self.h_margins());
        if from > bottom {
            return;
        }
        let (end, n, blank) = (right + 1, n.min(bottom + 1 - from), self.blank());
        self.cluster.take_if(|last| {
            last.at.is_some_and(|(row, col, _)| (from..=bottom).contains(&row) && (left..end).contains(&col))
        });
        for row in from..=bottom {
            self.split(row, left);
            self.split(row, end);
        }
        self.scroll_marks(from, bottom, left..end, n, up);
        self.grid().scroll_cols(from..=bottom, left..end, n, up, blank);
        self.uncover(from..bottom + 1, left, end);
    }

    /// Scrolls `from..=bottom` up (`up`) or down by `n`, narrowed to `h_margins` when set.
    fn scroll(&mut self, from: usize, n: usize, up: bool, wrapping: bool) {
        if self.h_margins.is_some() {
            self.scroll_lr(from, n, up);
        } else {
            self.scroll_full(from, n, up, wrapping);
        }
    }

    /// IND/LF (`down`) and RI (`!down`): move one row, scrolling the region when at its edge inside horizontal margins.
    fn index_row(&mut self, down: bool, wrapping: bool) {
        self.screen.cursor.wrap = false;
        let (top, bottom) = self.margins();
        let row = self.screen.cursor.row;
        if row == if down { bottom } else { top } {
            if self.in_lr(self.screen.cursor.col) {
                self.scroll(top, 1, down, down && wrapping);
            }
        } else {
            self.screen.cursor.row = if down { (row + 1).min(self.screen.rows() - 1) } else { row.saturating_sub(1) };
        }
    }

    /// The active row and column bounds: the margins in origin mode, else the whole screen.
    fn bounds(&self) -> ((usize, usize), (usize, usize)) {
        if self.screen.cursor.origin {
            (self.margins(), self.h_margins())
        } else {
            ((0, self.screen.rows() - 1), (0, self.screen.cols() - 1))
        }
    }

    fn move_to(&mut self, row: usize, col: usize) {
        let ((top, bottom), (left, right)) = self.bounds();
        (self.screen.cursor.row, self.screen.cursor.col, self.screen.cursor.wrap) =
            ((top + row).min(bottom), (left + col).min(right), false);
    }

    fn carriage_return(&mut self) {
        if let Some(m) = self.h_margins {
            let left = m.get().0;
            self.move_to_col(if self.screen.cursor.origin || self.screen.cursor.col >= left { left } else { 0 });
        } else {
            (self.screen.cursor.col, self.screen.cursor.wrap) = (0, false);
        }
    }

    /// Forgets the character printed last if its cell is one of `cells`, in reading order.
    fn forget(&mut self, cells: core::ops::Range<(usize, usize)>) {
        self.cluster.take_if(|last| last.at.is_some_and(|(row, col, _)| cells.contains(&(row, col))));
    }

    /// The character printed last, while text goes on from it: the cursor is where that left it (a
    /// change of style, a title or a move away and back between a letter and its accent moves nothing).
    fn going_on(&self) -> Option<&Last> {
        let here = (self.screen.cursor.row, self.screen.cursor.col, self.screen.cursor.wrap);
        self.cluster.as_ref().filter(|last| last.cursor == here)
    }

    fn print(&mut self, mut c: char) {
        if self.screen.cursor.graphics.get(usize::from(self.screen.cursor.shift)) == Some(&true) {
            c = line_drawing(c);
        }
        let here = (self.screen.cursor.row, self.screen.cursor.col, self.screen.cursor.wrap);
        let mut joiner = self.going_on().map_or(Joiner::default(), |last| last.joiner);
        let (joins, columns) = joiner.step(c);
        if joins {
            self.join(c);
        } else if columns == 0 {
            // A mark or a joiner with nothing to go on: it has no place on a screen.
            self.cluster = None;
        } else {
            // Until it is placed it has no cell: what joins a character that found no room goes with it.
            let mut bytes = [0; 4];
            (self.last, self.cluster) = (c, Some(Last { at: None, cursor: here, joiner }));
            self.place(c.encode_utf8(&mut bytes), self.pen(), columns == 2, 0);
        }
        // What the next character must find to go on from this one.
        let here = (self.screen.cursor.row, self.screen.cursor.col, self.screen.cursor.wrap);
        self.cluster = self.cluster.map(|last| Last { cursor: here, joiner, ..last });
    }

    /// Adds `c` to the character printed last: it is the same cluster (UAX #29).
    fn join(&mut self, c: char) {
        let Some((row, col, under)) = self.cluster.and_then(|last| last.at) else { return };
        let (limit, autowrap) = (self.print_limit(col), self.screen.autowrap);
        let Some((cells, cell)) = self.screen.buffer().grid.get(row).and_then(|row| Some((row, row.raw(col)?))) else {
            return;
        };
        // (The character grown by `c`, built where it costs no allocation.)
        let mut bytes = [0; CLUSTER_MAX + 4];
        let Some(grown) = append_char(&mut bytes, cells.str(&cell), c) else {
            return self.refuse("a character lost its end: it was over 128 bytes");
        };
        // (A cell joined is drawn, as any written.)
        let (wide, pen, was_wide) = (width(grown) == 2, (cell.drawn().style, cell.link), cell.is_wide());
        // U+FE0F asked an emoji for its picture, which takes a second column: the character is
        // put again, in a place of its own (if it has room for its text there), and at a row's end
        // it wraps whole.
        let widens = wide && !was_wide;
        if widens
            && col + 2 <= limit
            && self.kept(row, col, grown, true, self.insert.then_some(1)).0.len() < grown.len()
        {
            return;
        }
        if widens {
            if self.screen.cols() < 2 || (col + 2 > limit && !autowrap) {
                return;
            }
            if col + 2 > limit {
                // It leaves the row's last cell as it found it (if that has room there still).
                let text = under.str(&self.under).to_owned();
                let (text, wide) = self.kept(row, col, &text, under.is_wide(), None);
                self.grid().put(row, col, text, wide, (under.style, under.link));
            }
            (self.screen.cursor.col, self.screen.cursor.wrap) = (col, false);
            self.cluster = self.cluster.map(|last| Last { at: None, ..last });
            self.place(grown, pen, true, 1);
        } else if !self.grid().put(row, col, grown, wide, pen) {
            self.refuse(ROW_FULL);
        }
    }

    /// What row `row` keeps of the character `text`, `wide` or not, put at `col` (in insert mode,
    /// `has` of its columns being there already): `Row::kept`, the cells gone being those it is
    /// put over and half of a wide character there, or in insert mode those pushed off the row's
    /// end (and the first half of a wide character cut there). Its text cut, the log says so.
    /// (Only a character of more than one part can lose any, and few are: one printed alone is
    /// not asked about.)
    fn kept<'t>(&mut self, row: usize, col: usize, text: &'t str, wide: bool, has: Option<usize>) -> (&'t str, bool) {
        let (limit, in_lr) = (self.h_margins().1 + 1, self.in_lr(col));
        let grid = &self.screen.buffer().grid;
        let Some(cells) = grid.get(row) else { return (text, wide) };
        let tail = |x: usize| usize::from(cells.cells().get(x).is_some_and(Cell::is_tail));
        let has = has.filter(|_| in_lr);
        let (at, end) = match has {
            Some(has) => (col + has, limit.saturating_sub((1 + usize::from(wide)).saturating_sub(has))),
            None => (col, usize::MAX),
        };
        let over = col.min(at.saturating_sub(tail(at)))..has.map_or(col + 1 + usize::from(wide), |_| at);
        let end = end.saturating_sub(tail(end)).max(at);
        let kept = cells.kept(text, wide, |x| over.contains(&x) || (x >= end && x < limit));
        if kept.0.len() < text.len() {
            self.refuse(ROW_FULL);
        }
        kept
    }

    /// Puts a character at the cursor, on the next row if this one has no room, and moves on. In insert
    /// mode it puts in the columns it takes but the `has` it has there already (none, where it wraps).
    fn place(&mut self, text: &str, pen: (Style, u16), wide: bool, mut has: usize) {
        let mut wrapped = false;
        let cols = self.screen.cols();
        if wide && cols < 2 {
            return;
        }
        let lr = self.h_margins.is_some();
        let (left, right) = self.h_margins();
        let mut edge = self.print_limit(self.screen.cursor.col);
        if self.screen.cursor.wrap || (wide && self.screen.cursor.col + 2 > edge) {
            if self.screen.autowrap {
                // The text goes on in the next row, whose first cell will say so. A wide
                // character that had no room in this row's last cell leaves it as no text, if
                // nothing is in it.
                // (On the last row below the scroll region nothing scrolls and the cursor stays, as in
                // xterm: that row is the line it was, and goes on from no other.)
                let (waiting, row) = (self.screen.cursor.wrap, self.screen.cursor.row);
                if !lr {
                    let last = self.screen.buffer().grid.get(row).and_then(|row| row.raw(cols - 1));
                    if !waiting && last.is_some_and(|last| last.drawn() == Cell::blank(last.style).drawn()) {
                        self.grid().set_gap(row);
                    }
                    (self.screen.cursor.col, has) = (0, 0);
                    self.index_row(true, true);
                    wrapped = row == self.margins().1 || row + 1 < self.screen.rows();
                } else {
                    self.index_row(true, false);
                    (self.screen.cursor.col, has) = (left, 0);
                    edge = self.print_limit(left);
                }
            } else if wide && self.screen.cursor.col + 2 > edge {
                return; // No room and no wrapping: it is dropped, as xterm drops it.
            }
            self.screen.cursor.wrap = false;
        }
        let (row, col) = (self.screen.cursor.row, self.screen.cursor.col);
        let (text, wide) = match text.chars().nth(1) {
            Some(_) => self.kept(row, col, text, wide, self.insert.then_some(has)),
            None => (text, wide),
        };
        let cells = 1 + usize::from(wide);
        let blank = self.blank();
        let mut under = blank;
        if self.insert && (!lr || (left..=right).contains(&col)) {
            // (The marks after it go with their cells, as when CSI @ makes the room.)
            self.shift(row, col + has, if lr { right + 1 } else { cols }, cells.saturating_sub(has), true, col + 1);
        }
        if row < self.screen.rows() {
            // Written over, a row's first cell still says that the row goes on from the one above (a line
            // editor draws a long line again row by row), and so does one put before it. Erased, it does not.
            let goes_on = wrapped || (col == 0 && self.screen.row_wraps(row));
            let was = self.screen.buffer().grid.get(row).and_then(|cells| cells.take(col, &mut self.under));
            under = was.filter(|was| !was.is_tail() && !self.insert).unwrap_or(under);
            self.damage_wide(row, col, col + cells, blank);
            self.grid().put(row, col, text, wide, pen);
            self.uncover(row..row + 1, col, col + cells);
            if col == 0 {
                self.grid().set_continues(row, goes_on);
            }
        }
        if let Some(last) = &mut self.cluster {
            last.at = Some((row, col, under));
        }
        self.screen.cursor.col += cells;
        if self.screen.cursor.col >= edge {
            self.screen.cursor.col = edge - 1;
            // The wrap waits even while wrapping is off, as in xterm: turned on again, it is done.
            self.screen.cursor.wrap = true;
        }
    }

    /// Blanks a wide character's other half parted on either side of `col..end` (util.c:1571, 2255).
    fn damage_wide(&mut self, row: usize, col: usize, end: usize, blank: Cell) {
        let cols = self.screen.cols();
        let half = |screen: &Screen, c: usize| screen.cell(row, c).is_some_and(Cell::is_tail);
        let right = half(&self.screen, end);
        let fill = if end + usize::from(right) < cols { blank.drawn() } else { blank };
        if col > 0 && half(&self.screen, col) {
            self.grid().fill(row, col - 1..col, fill);
        }
        if right {
            self.grid().fill(row, end..end + 1, fill);
        }
    }

    /// The looks of what is printed next: the pen, and the link (which no SGR, DECRC or soft reset ends).
    fn pen(&self) -> (Style, u16) {
        (self.screen.cursor.style, self.screen.links.active)
    }

    /// A link (OSC 8; an empty `uri` ends one): what is printed next is part of it, if its target is
    /// `http`, `https` or `file` and printable ASCII of at most `URI_MAX` bytes, sent whole (no control
    /// byte was dropped from it), and a link is left for it (`Links`). Else it is printed as no link.
    fn link(&mut self, uri: &str, holed: bool) {
        self.screen.links.active = 0;
        if uri.is_empty() {
            return;
        }
        if holed || !Links::valid(uri) {
            return self.refuse(LINK_REFUSED);
        }
        let mut id = self.screen.links.find(uri);
        if id.is_none() && (self.screen.links.wait == 0 || self.screen.links.clean == 3) {
            self.sweep();
            id = self.screen.links.find(uri);
            self.screen.links.wait = 2 * self.screen.cols() * self.screen.rows() + LINKS_MAX;
        }
        self.screen.links.clean = 0;
        let Some(id) = id else { return self.refuse(LINKS_FULL) };
        self.screen.links.active = id;
    }

    /// Takes back the links that no cell has (nor the one the character printed last would give back).
    fn sweep(&mut self) {
        let mut used = vec![false; LINKS_MAX + 1];
        let under = self.cluster.and_then(|last| last.at).map(|(.., cell)| cell);
        let grids = [&self.screen.main.grid, &self.screen.alt.grid].into_iter().flat_map(|grid| grid.iter());
        for cell in grids.flat_map(Row::cells).chain(under.as_ref()) {
            used.get_mut(usize::from(cell.link)).into_iter().for_each(|used| *used = true);
        }
        for (link, _) in self.screen.links.uris.iter_mut().zip(used.iter().skip(1)).filter(|(_, used)| !**used) {
            *link = (0, "".into());
        }
        #[cfg(test)]
        {
            self.screen.links.sweeps += 1;
        }
    }

    fn save_cursor(&mut self) {
        self.screen.buffer_mut().saved = self.screen.cursor;
    }

    fn restore_cursor(&mut self) {
        let saved = self.screen.buffer().saved;
        let cols = self.screen.cols();
        let (row, col) = (saved.row.min(self.screen.rows() - 1), saved.col.min(cols - 1));
        self.screen.cursor =
            Cursor { row, col, wrap: saved.wrap && saved.col < cols && (saved.col > 0 || cols == 1), ..saved };
    }

    fn set_alt(&mut self, alt: bool, clear: bool) {
        let which = if alt { Which::Alt } else { Which::Main };
        if which != self.screen.which {
            // (A character still being joined is of the screen it was printed on.)
            self.cluster = None;
            self.screen.which = which;
        }
        if alt && clear {
            self.fill(Cell::blank(Style::default()));
        }
    }

    fn fill(&mut self, cell: Cell) {
        let cols = self.screen.cols();
        self.forget((0, 0)..(self.screen.rows(), 0));
        (0..self.screen.rows()).for_each(|row| self.grid().fill(row, 0..cols, cell));
        self.uncover(0..usize::MAX, 0, usize::MAX);
    }

    /// Takes a new size (the nearest a terminal may have, as `new`) and its cell in pixels if known (`None` clears
    /// it). The main screen's text is wrapped anew: a line that was wrapped is one line again, and rows that no
    /// longer fit go to history from the top. The alternate screen is cut or padded where it is, and none of it goes
    /// to history.
    pub fn resize(&mut self, cols: usize, rows: usize, cell: Option<CellPx>) {
        let (cols, rows) = (cols.clamp(1, SIZE_MAX), rows.clamp(1, SIZE_MAX));
        let was = self.screen.cols();
        // (Another cell at the same size is another size in pixels: told in-band, and pictures laid out in the old cell size go.)
        let px = |c: Option<CellPx>| c.map_or((10, 20), CellPx::px);
        let old_cell = core::mem::replace(&mut self.told.cell, cell);
        let new_cell = old_cell != cell;
        if px(old_cell) != px(cell) {
            self.keep_pictures(|_| false);
        }
        if (cols, rows) == (was, self.screen.rows()) {
            if new_cell && self.screen.report_size {
                self.report_size();
            }
            return;
        }
        // A command is being typed if the shell's last two marks are a prompt and where its
        // command begins, in that order and still on the screen (where each is, noted before
        // the marks become places in the text).
        let pending = match self.marks.as_slice() {
            [.., (At::Screen(ar, ac), MarkKind::Prompt), (At::Screen(br, bc), MarkKind::Command)]
                if (br, bc) > (ar, ac) =>
            {
                Some(((*ar, *ac), (*br, *bc)))
            }
            _ => None,
        };
        // (The marks on the screen are places in the text while it is wrapped anew.)
        let before: Vec<At> = self.marks.iter().map(|mark| mark.0).collect();
        self.mark_texts(0..usize::MAX);
        let blank = Cell::blank(Style::default());
        let alt = self.screen.is_alt();
        let last = self.going_on().and_then(|last| last.at).filter(|_| !alt);
        // Drop interior pending wraps on resize (fux-vt reflows and resets margins; xterm does not reflow).
        self.screen.cursor.wrap &= self.screen.cursor.col + 1 == was;
        self.screen.main.saved.wrap &= self.screen.main.saved.col + 1 == was;
        let alt_saved = &mut self.screen.alt.saved;
        alt_saved.wrap &= cols == was && alt_saved.col + 1 == was && alt_saved.row < rows;
        let (main, main_pictures, cut) =
            (&mut self.screen.main.grid, &mut self.screen.main.pictures, &mut self.screen.alt.grid);
        // Places on the main screen that stay on their character, each with whether it waits to
        // wrap at its row's end. First the cursor, whose line is taken to reach as far as it
        // stands (behind the alternate screen, the saved cursor is the one that will come back);
        // then the saved cursor, the character printed last, and two corners of each picture.
        let waits = |cursor: Cursor| (cursor.place().0, cursor.place().1, cursor.wrap);
        let (saved, cursor) = (waits(self.screen.main.saved), waits(self.screen.cursor));
        let mut places =
            vec![if alt { saved } else { cursor }, saved, last.map_or(cursor, |(row, col, ..)| (row, col, false))];
        // (A picture's rows below the screen's last are counted on from the last.)
        let low = |p: &Picture| (p.row + p.rows - 1).min(main.len().saturating_sub(1));
        places.extend(main_pictures.iter().flat_map(|p| [(p.row, p.col, false), (low(p), p.col, false)]));
        let old = main.iter();
        // While a shell reads a command, the line being typed is cut or padded at a new width,
        // not wrapped anew: the shell draws it again counting rows as it left them. Only where
        // that is sure to be the shell's own line: the cursor is at or after where the command
        // begins and on its line, and the prompt began that line or an earlier one (so nothing
        // before it on the line is finished output). Anything else is wrapped anew, whole.
        let typed = pending.filter(|_| !alt && cols != was).and_then(|(prompt, command)| {
            let goes_on = |y: usize| main.get(y).is_some_and(Row::continues);
            let first = (1..=command.0).rev().find(|&y| !goes_on(y)).unwrap_or(0);
            let end = (command.0 + 1..main.len()).find(|&y| !goes_on(y)).unwrap_or(main.len());
            let ours = prompt.0 < first || prompt == (first, 0);
            let here = self.screen.cursor.place();
            (ours && here >= command && here.0 < end).then_some(first..end)
        });
        // (Its rows are one line still when each has been cut.)
        let (mut wrapped, grew, shortened) = reflow(old, cols, &mut places, typed.unwrap_or(0..0));
        // (What a character's text lost, or gained, in its new row is before a mark after it on its line.)
        let line = |y: usize, to: usize| (y + 1..=to).all(|y| main.get(y).is_some_and(Row::continues));
        for (mark, at) in self.marks.iter_mut().zip(before) {
            if let (At::Text(_, bytes), At::Screen(row, col)) = (&mut mark.0, at) {
                let grew = grew.iter().filter(|&&(y, x, _)| (y, x) < (row, col) && line(y, row));
                *bytes = bytes.saturating_add_signed(grew.map(|grew| grew.2).sum());
            }
        }
        // (A cursor beside its line's text is kept inside the row; a picture keeps its column.)
        let place = |i: usize| places.get(i).copied().unwrap_or_default();
        let at = |i: usize| (place(i).0, if place(i).2 { place(i).1.min(cols - 1) } else { place(i).1 });
        let [cursor_at, saved_at, last_at] = [at(0), at(1), at(2)];
        // Blank rows below the cursor go first; a row with something on it is never dropped:
        // rows go to history from the top, and the cursor with them if text below it needs the room.
        let blank_row =
            |row: &Row| row.cells().iter().all(|c| c.drawn() == blank.drawn()) && !row.continues() && !row.gap();
        while wrapped.len() > rows.max(cursor_at.0 + 1) && wrapped.last().is_some_and(blank_row) {
            wrapped.pop();
        }
        let up = wrapped.len().saturating_sub(rows);
        // The rows above the screen go to history, which never gives them back.
        for (row, goes_on) in with_next(wrapped.iter()).take(up) {
            Term::push_history(&self.told, &mut self.tail, &mut self.out, row, goes_on);
        }
        wrapped.drain(..up);
        // A picture stays with the cells it was over, if they are still one under the other and
        // one of its rows is on the screen: the rows above the screen are off it. Past the right
        // edge and the last row it is only not shown.
        *main_pictures = main_pictures
            .drain(..)
            .enumerate()
            .filter_map(|(i, picture)| {
                let ((row, col, _), (below, under, _)) = (place(3 + 2 * i), place(4 + 2 * i));
                let below = below + picture.row + picture.rows - 1 - low(&picture);
                let gone = up.saturating_sub(row);
                let stacked = under == col && below == row + picture.rows - 1;
                // (One that has lost rows for good has its next row on the screen's first.)
                (stacked && below >= up && row < up + rows && (picture.off == 0 || row <= up)).then(|| {
                    let rows = below + 1 - row - gone;
                    Picture { row: row.saturating_sub(up), col, rows, off: picture.off + gone, ..picture }
                })
            })
            .collect();
        // The other screen keeps its rows: one that loses half a wide character loses it whole.
        cut.resize(cols, rows, blank);
        *main = Grid::new(cols, wrapped, rows, blank);
        let fit = |(row, col): (usize, usize)| (row.saturating_sub(up).min(rows - 1), col);
        let ((row, col), saved_at) = (fit(cursor_at), fit(saved_at));
        let main = &mut self.screen.main.saved;
        (main.row, main.col, main.wrap) = (saved_at.0, saved_at.1.min(cols - 1), saved_at.1 >= cols);
        self.interrupt();
        if alt {
            self.cluster = None;
            // (Right-edge pending wrap stays only if width is unchanged and its row was not cut.)
            self.screen.cursor.wrap &= cols == was && self.screen.cursor.row < rows;
            (self.screen.cursor.row, self.screen.cursor.col) =
                (self.screen.cursor.row.min(rows - 1), self.screen.cursor.col.min(cols - 1));
        } else {
            // A cursor past its row's last column is the one that waits to wrap there.
            let here = (row, col.min(cols - 1), col >= cols);
            (self.screen.cursor.row, self.screen.cursor.col, self.screen.cursor.wrap) = here;
            // The character printed last is where it was in the text: what comes next may join it.
            let (at_row, at_col) = fit(last_at);
            let place = last.filter(|_| last_at.0 >= up).map(|(.., under)| (at_row, at_col, under));
            self.cluster =
                self.cluster.filter(|_| place.is_some()).map(|last| Last { at: place, cursor: here, ..last });
        }
        if shortened {
            self.refuse(ROW_FULL);
        }
        (self.margins, self.h_margins) = (Margins::full(rows), None);
        self.settle();
        let screen = |at: At| match at {
            At::Text(line, bytes) => self.screen_place(line, bytes).map_or(at, |(row, col)| At::Screen(row, col)),
            screen @ At::Screen(..) => screen,
        };
        let screens: Vec<At> = self.marks.iter().map(|mark| screen(mark.0)).collect();
        self.marks.iter_mut().zip(screens).for_each(|(mark, at)| mark.0 = at);
        if self.screen.report_size {
            self.report_size();
        }
    }

    /// The size in-band (mode 2048), in pixels with the cell `CSI 14 t` counts (0 and 0 when no cell is known).
    fn report_size(&mut self) {
        let ((rows, cols), (height, width)) =
            ((self.screen.rows(), self.screen.cols()), self.pixels().unwrap_or_default());
        self.respond(&format!("\x1b[48;{rows};{cols};{height};{width}t"));
    }

    /// The screen's size in pixels, height and width, by the cell the holder told, if one is known.
    fn pixels(&self) -> Option<(usize, usize)> {
        let (w, h) = self.told.cell?.px();
        Some((self.screen.rows() * h, self.screen.cols() * w))
    }

    /// Notes a refusal for the log, once until the holder has taken it.
    fn refuse(&mut self, why: &'static str) {
        refuse(&mut self.out, why);
    }

    fn respond(&mut self, text: &str) {
        if self.out.reply.len() + text.len() > REPLY_MAX {
            self.refuse(DROPPED);
        } else {
            self.out.reply.extend_from_slice(text.as_bytes());
        }
    }

    // ---- the parser ------------------------------------------------------

    pub fn feed(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        #[cfg(test)]
        let fast = !self.bytewise;
        #[cfg(not(test))]
        let fast = true;
        while let Some((&byte, tail)) = rest.split_first() {
            if fast && matches!(self.state, State::Ground) && self.utf8.1 == 0 {
                if matches!(byte, b' '..=b'~')
                    && !self.cluster.as_ref().is_some_and(|last| {
                        last.joiner.joins_ascii()
                            && last.cursor == (self.screen.cursor.row, self.screen.cursor.col, self.screen.cursor.wrap)
                    })
                {
                    let run = ascii_run(rest);
                    let (run, tail) = rest.split_at_checked(run).unwrap_or_default();
                    self.screen.links.wait = self.screen.links.wait.saturating_sub(run.len());
                    self.print_run(run);
                    rest = tail;
                    continue;
                }
                if byte == b'\r' {
                    self.screen.links.wait = self.screen.links.wait.saturating_sub(1);
                    self.interrupt();
                    self.carriage_return();
                    rest = tail;
                    continue;
                }
                if byte == b'\n' {
                    self.interrupt();
                    let (top, bottom) = self.margins();
                    if self.screen.cursor.row == bottom && self.h_margins.is_none() {
                        let count = 1 + tail.iter().take_while(|&&b| b == b'\n').count();
                        self.screen.links.wait = self.screen.links.wait.saturating_sub(count);
                        self.screen.cursor.wrap = false;
                        let height = bottom + 1 - top;
                        let mut left = count;
                        while left > 0 {
                            let step = left.min(height);
                            self.scroll_full(top, step, true, false);
                            left -= step;
                        }
                        rest = tail.get(count - 1..).unwrap_or_default();
                    } else {
                        self.screen.links.wait = self.screen.links.wait.saturating_sub(1);
                        self.index_row(true, false);
                        rest = tail;
                    }
                    continue;
                }
                if byte == 0x1b
                    && let Some((&b'[', body)) = tail.split_first()
                    && let Some(used) = self.feed_csi(body)
                {
                    rest = body.get(used..).unwrap_or_default();
                    continue;
                }
                if matches!(byte, 0xc2..=0xf4)
                    && let Some(used) = self.print_utf8_run(rest)
                {
                    rest = rest.get(used..).unwrap_or_default();
                    continue;
                }
            }
            // (Each byte pays for sweeps as it comes, wherever a feed ends: `Links`.)
            self.screen.links.wait = self.screen.links.wait.saturating_sub(1);
            self.byte(byte);
            rest = tail;
        }
        self.settle();
    }

    /// Parses and dispatches a complete CSI sequence from `body` (bytes after `ESC [`), returning
    /// bytes consumed from `body`, or `None` if incomplete or interrupted by a control byte.
    fn feed_csi(&mut self, body: &[u8]) -> Option<usize> {
        let (mut len, mut val, mut has, mut sub) = (0usize, 0u32, false, false);
        let (mut private, mut inter, mut bare, mut huge, mut too_long) = (0u8, 0u8, false, false, false);
        for (i, &b) in body.iter().enumerate() {
            match b {
                b'0'..=b'9' if inter == 0 => {
                    val = val.saturating_mul(10).saturating_add(u32::from(b - b'0'));
                    huge |= val > u32::from(u16::MAX);
                    val = val.min(u32::from(u16::MAX));
                    has = true;
                }
                b';' | b':' => {
                    too_long |= inter != 0 || len >= 32;
                    if !too_long {
                        if len == 0 {
                            bare = !has;
                        }
                        if let Some(slot) = self.csi.params.get_mut(len) {
                            *slot = (if has { u16::try_from(val).unwrap_or(u16::MAX) } else { 0 }, sub);
                            len += 1;
                        }
                    }
                    (val, has, sub) = (0, false, b == b':');
                }
                0x40..=0x7e => {
                    self.screen.links.wait = self.screen.links.wait.saturating_sub(i + 3);
                    too_long |= len >= 32;
                    if !too_long {
                        if len == 0 {
                            bare = !has;
                        }
                        if let Some(slot) = self.csi.params.get_mut(len) {
                            *slot = (if has { u16::try_from(val).unwrap_or(u16::MAX) } else { 0 }, sub);
                            len += 1;
                        }
                    }
                    if too_long {
                        self.refuse("a control sequence that was malformed or had more than 32 parameters was ignored");
                    } else if private == 0 && inter == 0 && b == b'm' {
                        self.interrupt();
                        apply_sgr(&mut self.screen.cursor.style, self.csi.params.get(..len).unwrap_or_default());
                    } else {
                        (self.csi.len, self.csi.private, self.csi.inter, self.csi.bare, self.csi.huge) =
                            (byte(len), private, inter, bare, huge);
                        self.dispatch(b);
                    }
                    return Some(i + 1);
                }
                b'<'..=b'?' if inter == 0 && len == 0 && !has && private == 0 => private = b,
                b'<'..=b'?' | b'0'..=b'9' => too_long = true,
                0x20..=0x2f => (inter, too_long) = (b, too_long || inter != 0),
                _ => return None,
            }
        }
        None
    }

    /// Prints a run of valid UTF-8 and printable ASCII characters directly into the current row,
    /// handling grapheme cluster joins inline without bouncing back through `feed`.
    fn print_utf8_run(&mut self, bytes: &[u8]) -> Option<usize> {
        let cursor = self.screen.cursor;
        if cursor.wrap
            || self.insert
            || self.h_margins.is_some()
            || cursor.graphics.get(usize::from(cursor.shift)) == Some(&true)
        {
            return None;
        }
        let (row_idx, mut col, cols, pen, blank) =
            (cursor.row, cursor.col, self.screen.cols(), self.pen(), self.blank());
        let mut joiner = self.going_on().map_or(Joiner::default(), |last| last.joiner);
        let (start_col, mut used) = (col, 0usize);
        let (mut last_c, mut last_col, mut last_wide, mut last_under) = ('\0', None::<usize>, false, Cell::DEFAULT);
        let (under, screen) = (&mut self.under, &mut self.screen);
        let row = screen.buffer_mut().grid.get_mut(row_idx)?;
        let stored = row.cells().len();
        while let Some(&b0) = bytes.get(used) {
            if b0 < 0x80 {
                if !matches!(b0, b' '..=b'~') || joiner.joins_ascii() || col >= cols {
                    break;
                }
                let run = ascii_run(bytes.get(used..).unwrap_or_default()).min(cols - col);
                let chunk = bytes.get(used..used + run).unwrap_or_default();
                let Some(&last_b) = chunk.last() else { break };
                let end = col + run;
                last_under = overwrite_row(row, under, col..end, end - 1, stored, blank);
                row.put_ascii(col, chunk, pen);
                (joiner, last_c, last_col, last_wide, col, used) =
                    (Joiner::of_ascii(last_b), char::from(last_b), Some(end - 1), false, end, used + run);
                continue;
            }
            let Some((c, clen)) = decode_utf8(bytes.get(used..).unwrap_or_default()) else { break };
            if ('\u{80}'..'\u{a0}').contains(&c) {
                used += clen;
                continue;
            }
            let mut next_joiner = joiner;
            let (joins, columns) = next_joiner.step(c);
            if joins {
                let Some(lc) = last_col else { break };
                let Some(cell) = row.raw(lc) else { break };
                let mut buf = [0u8; CLUSTER_MAX + 4];
                let Some(grown) = append_char(&mut buf, row.str(&cell), c) else { break };
                let wide = if last_wide {
                    true
                } else if c != '\u{fe0f}' && columns == 0 {
                    false
                } else {
                    let w = width(grown) == 2;
                    if w && (lc + 2 > cols || lc + 1 < stored) {
                        break;
                    }
                    w
                };
                if !row.put(lc, grown, wide, (cell.drawn().style, cell.link)) {
                    break;
                }
                if wide && !last_wide {
                    (col, last_wide) = (lc + 2, true);
                }
                (joiner, used) = (next_joiner, used + clen);
                continue;
            }
            if columns == 0 || col + columns > cols {
                break;
            }
            let mut buf = [0u8; 4];
            if let Some(dst) = buf.get_mut(..clen) {
                dst.copy_from_slice(bytes.get(used..used + clen).unwrap_or_default());
            }
            let end = col + columns;
            last_under = overwrite_row(row, under, col..end, col, stored, blank);
            row.put_char(col, buf, columns == 2, pen);
            (joiner, last_c, last_col, last_wide, col, used) =
                (next_joiner, c, Some(col), columns == 2, end, used + clen);
        }
        if used == 0 {
            return None;
        }
        self.screen.links.wait = self.screen.links.wait.saturating_sub(used);
        if let Some(lc) = last_col
            && col > start_col
        {
            if !self.screen.buffer().pictures.is_empty() {
                self.uncover(row_idx..row_idx + 1, start_col, col);
            }
            (self.screen.cursor.col, self.screen.cursor.wrap) = (col.min(cols - 1), col >= cols);
            let here = (row_idx, self.screen.cursor.col, self.screen.cursor.wrap);
            (self.last, self.cluster) =
                (last_c, Some(Last { at: Some((row_idx, lc, last_under)), cursor: here, joiner }));
        }
        Some(used)
    }

    /// Prints `run` (printable ASCII that cannot join the previous cell) row-at-a-time.
    fn print_run(&mut self, mut run: &[u8]) {
        while !run.is_empty() {
            let (cursor, cols) = (self.screen.cursor, self.screen.cols());
            let graphics = cursor.graphics.get(usize::from(cursor.shift)) == Some(&true);
            if cursor.wrap && self.screen.autowrap && !self.insert && !graphics && self.h_margins.is_none() {
                let row = cursor.row;
                (self.screen.cursor.col, self.screen.cursor.wrap) = (0, false);
                self.index_row(true, true);
                if row == self.margins().1 || row + 1 < self.screen.rows() {
                    let next = self.screen.cursor.row;
                    self.grid().set_continues(next, true);
                }
                continue;
            }
            let limit = self.h_margins.map_or(cols, |m| if cursor.col <= m.get().1 { m.get().1 + 1 } else { cols });
            if cursor.wrap || self.insert || graphics {
                if cursor.wrap && !self.screen.autowrap && !self.insert && cursor.col + 1 == limit {
                    // Each but the last two would be written over in the row's last cell.
                    run = run.get(run.len().saturating_sub(2)..).unwrap_or(run);
                }
                let Some((&first, rest)) = run.split_first() else { return };
                self.print(char::from(first));
                run = rest;
                continue;
            }
            let (row, col) = (cursor.row, cursor.col);
            let (now, later) = run.split_at_checked(limit.saturating_sub(col).min(run.len())).unwrap_or_default();
            let Some(&last) = now.last() else { return };
            let end = col + now.len();
            let (pen, blank) = (self.pen(), self.blank());
            let (under, screen) = (&mut self.under, &mut self.screen);
            let under = if let Some(r) = screen.buffer_mut().grid.get_mut(row) {
                let stored = r.cells().len();
                let was = overwrite_row(r, under, col..end, end - 1, stored, blank);
                r.put_ascii(col, now, pen);
                was
            } else {
                Cell::DEFAULT
            };
            if !self.screen.buffer().pictures.is_empty() {
                self.uncover(row..row + 1, col, end);
            }
            // (A character of ASCII is told by itself what joins it: whatever came before.)
            let joiner = Joiner::of_ascii(last);
            (self.screen.cursor.col, self.screen.cursor.wrap) = (end.min(limit - 1), end >= limit);
            let here = (row, self.screen.cursor.col, self.screen.cursor.wrap);
            (self.last, self.cluster) =
                (char::from(last), Some(Last { at: Some((row, end - 1, under)), cursor: here, joiner }));
            run = later;
        }
    }

    /// Decodes a complete UTF-8 byte sequence, dropping C1 controls and replacing invalid sequences with U+FFFD.
    fn print_utf8(&mut self, seq: &[u8]) {
        let whole = core::str::from_utf8(seq).ok().and_then(|text| text.chars().next());
        if !matches!(whole, Some('\u{80}'..'\u{a0}')) {
            self.print(whole.unwrap_or('\u{fffd}'));
        }
    }

    fn byte(&mut self, byte: u8) {
        if matches!(self.state, State::Ground) {
            return self.ground(byte);
        }
        if matches!(self.state, State::Str { .. }) {
            let State::Str { mut bytes, mut holed, esc } = core::mem::replace(&mut self.state, State::Ground) else {
                return;
            };
            match (esc, byte) {
                (true, b'\\') => self.end_string(&bytes, holed, Some("\x1b\\")),
                (true, _) => {
                    self.end_string(&bytes, holed, None);
                    self.state = State::Escape;
                    self.byte(byte);
                }
                (false, 0x1b) => self.state = State::Str { bytes, holed, esc: true },
                (false, 0x07) if bytes.first() == Some(&b']') => self.end_string(&bytes, holed, Some("\x07")),
                (false, 0x18 | 0x1a) => self.end_string(&bytes, holed, None),
                (false, byte) => {
                    match byte {
                        0x00..=0x1f | 0x7f => holed = true,
                        _ if bytes.len() <= STRING_MAX => bytes.push(byte),
                        // Past its bound a string is dropped, and said so at once: it may never end.
                        // (The one byte too many is kept: the string's length says that it is dropped.)
                        _ if bytes.len() == STRING_MAX + 1 => {
                            bytes.push(byte);
                            let link = bytes.starts_with(b"]8;");
                            self.refuse(if link {
                                LINK_REFUSED
                            } else {
                                "a control string over 4 MiB (a picture, a clipboard, a title) was dropped"
                            });
                        }
                        _ => {}
                    }
                    self.state = State::Str { bytes, holed, esc: false };
                }
            }
            return;
        }
        match byte {
            0x1b => self.state = State::Escape,
            0x18 | 0x1a => {
                self.state = State::Ground;
                self.interrupt();
            }
            0x00..=0x1f => self.control(byte),
            0x7f => {}
            _ => match self.state {
                State::Escape => self.escape(byte),
                State::EscapeInter(first) => self.escape_inter(first, byte),
                State::Csi => self.csi(byte),
                State::Ground | State::Str { .. } => {}
            },
        }
    }

    fn ground(&mut self, byte: u8) {
        if self.utf8.1 > 0 {
            let first = self.utf8.0[0];
            if byte & 0xc0 == 0x80 {
                let len = usize::from(self.utf8.1);
                if let Some(slot) = self.utf8.0.get_mut(len) {
                    *slot = byte;
                    self.utf8.1 += 1;
                }
                if usize::from(self.utf8.1) == first.leading_ones() as usize {
                    let (buf, len) = core::mem::take(&mut self.utf8);
                    self.print_utf8(buf.get(..usize::from(len)).unwrap_or_default());
                }
                return;
            }
            self.utf8.1 = 0;
            self.print('\u{fffd}');
        }
        match byte {
            0x1b => self.state = State::Escape,
            0x00..=0x1f => self.control(byte),
            0x20..=0x7e => self.print(char::from(byte)),
            0xc2..=0xf4 => self.utf8 = ([byte, 0, 0, 0], 1),
            0x7f => {}
            _ => self.print('\u{fffd}'),
        }
    }

    /// Something other than text came: REP has nothing to repeat.
    fn interrupt(&mut self) -> char {
        core::mem::take(&mut self.last)
    }

    fn control(&mut self, byte: u8) {
        self.interrupt();
        match byte {
            0x07 => {
                self.out.bell = true;
                self.notice("");
            }
            0x08 => self.move_cols(1, false),
            0x09 => self.tab(1, false),
            0x0a..=0x0c => self.index_row(true, false),
            0x0d => self.carriage_return(),
            0x0e => self.screen.cursor.shift = true,
            0x0f => self.screen.cursor.shift = false,
            _ => {}
        }
    }

    /// To the `n`th tab stop after the cursor, or before it (`back`): to the row's edge, if it has not as many.
    /// Forward stops at the right margin when at or left of it on a row inside the scrolling region (DEC STD 070, HT).
    fn tab(&mut self, n: usize, back: bool) {
        let (row, col) = (self.screen.cursor.row, self.screen.cursor.col);
        let ((top, bottom), (left, right)) = (self.margins(), self.h_margins());
        let stop = |c: &usize| self.tabs.get(*c) == Some(&true);
        let low = if self.screen.cursor.origin { left } else { 0 };
        let high = if col <= right && (top..=bottom).contains(&row) { right } else { self.screen.cols() - 1 };
        let to = match back {
            true => (low..col).rev().filter(stop).nth(n - 1).unwrap_or(low.min(col)),
            false => (col + 1..=high).filter(stop).nth(n - 1).unwrap_or(high.max(col)),
        };
        self.screen.cursor.col = to;
        // A forward tab that does not move keeps a pending wrap on purpose, matching xterm.
        self.screen.cursor.wrap &= !back && to == col;
    }

    /// DECBI (`ESC 6`) and DECFI (`ESC 9`): move a column back or forward, or shift the columns
    /// between the margins across the scrolling region when at the margin it would cross.
    fn index_column(&mut self, forward: bool) {
        self.screen.cursor.wrap = false;
        let (row, col) = (self.screen.cursor.row, self.screen.cursor.col);
        let ((top, bottom), (left, right)) = (self.margins(), self.h_margins());
        let margin = if forward { right } else { left };
        if (top..=bottom).contains(&row) && col == margin {
            self.shift_columns(left, 1, !forward);
        } else {
            self.move_to_col(if forward { col + 1 } else { col.saturating_sub(1) });
        }
    }

    /// Shifts columns `from..=right` of every row in the scrolling region `n` columns right (`on`) or left.
    fn shift_columns(&mut self, from: usize, n: usize, on: bool) {
        let ((top, bottom), end) = (self.margins(), self.h_margins().1 + 1);
        for y in top..=bottom {
            self.shift(y, from, end, n, on, from);
        }
    }

    fn escape(&mut self, byte: u8) {
        self.state = State::Ground;
        if byte != b'[' {
            self.interrupt();
        }
        match byte {
            b'[' => {
                self.csi.reset();
                self.state = State::Csi;
            }
            b']' | b'P' | b'X' | b'^' | b'_' => self.state = State::Str { bytes: vec![byte], holed: false, esc: false },
            0x20..=0x2f => self.state = State::EscapeInter(byte),
            b'6' | b'9' => self.index_column(byte == b'9'),
            b'7' => self.save_cursor(),
            b'8' => self.restore_cursor(),
            b'D' | b'M' => self.index_row(byte == b'D', false),
            b'E' => {
                self.index_row(true, false);
                self.carriage_return();
            }
            // SPA and EPA (ECMA-48 8.3.129, 8.3.46): what is printed between is guarded, the protection ISO's.
            b'V' => {
                (self.guard, self.screen.cursor.style.flags) = (Guard::Iso, self.screen.cursor.style.flags | PROTECTED)
            }
            b'W' => self.screen.cursor.style.flags &= !PROTECTED,
            b'H' => {
                if let Some(stop) = self.tabs.get_mut(self.screen.cursor.col) {
                    *stop = true;
                }
            }
            // DECID, a primary DA's older form: answered as one, as xterm does (charproc.c:4068-4098).
            b'Z' => self.respond(self.da()),
            b'=' => self.screen.modes.app_keypad = true,
            b'>' => self.screen.modes.app_keypad = false,
            b'c' => {
                // A full reset. What was produced stays to be taken, and picture
                // numbers go on, so no file's name is used twice.
                let (told, out, title) =
                    (core::mem::take(&mut self.told), core::mem::take(&mut self.out), core::mem::take(&mut self.title));
                *self = Term {
                    told,
                    out,
                    next_picture: self.next_picture,
                    title,
                    titles: core::mem::take(&mut self.titles),
                    tail: self.tail,
                    marks: core::mem::take(&mut self.marks),
                    dropped: self.dropped,
                    #[cfg(test)]
                    bytewise: self.bytewise,
                    ..Term::new(self.screen.cols(), self.screen.rows())
                };
                self.move_marks(|_, _| (0, 0));
            }
            _ => {}
        }
    }

    fn escape_inter(&mut self, first: u8, byte: u8) {
        if (0x20..=0x2f).contains(&byte) {
            // (A second one: of `ESC #` nothing is known with two, as in xterm. A set of characters may have two.)
            return self.state = State::EscapeInter(if first == b'#' { 0 } else { first });
        }
        self.state = State::Ground;
        match (first, byte) {
            (b'(' | b')', _) => {
                if let Some(set) = self.screen.cursor.graphics.get_mut(usize::from(first == b')')) {
                    *set = byte == b'0';
                }
            }
            (b'#', b'8') => {
                // (A screen erased whole, as by every other erase of it, then written over.)
                let rows = self.screen.rows();
                self.erase((0, 0), (rows - 1, self.screen.cols()), false);
                self.fill(Cell::narrow('E', (Style::DEFAULT, 0)));
                // And, as in xterm, the whole screen scrolls again and the cursor goes home.
                (self.margins, self.h_margins, self.screen.cursor.origin) = (Margins::full(rows), None, false);
                self.move_to(0, 0);
            }
            _ => {}
        }
    }

    /// The end of a string: the BEL or ST it reached (an answer to it ends the same way), or none: it was broken off.
    fn end_string(&mut self, string: &[u8], holed: bool, end: Option<&str>) {
        let over = string.len() > STRING_MAX + 1;
        let Some(end) = end.filter(|_| !over) else {
            // A link broken off or past its bound (refused as it passed it) ends the one open, its target unread.
            if string == b"]8" || string.starts_with(b"]8;") {
                self.screen.links.active = 0;
                if !over {
                    self.refuse(LINK_REFUSED);
                }
            }
            return;
        };
        match string {
            [b'P', b'$', b'q', data @ ..] if !holed => self.report_setting(data),
            [b'P', b'+', b'q', data @ ..] if !holed => self.report_caps(data),
            [b'P', data @ ..] if Term::is_sixel(data) => self.picture(data),
            [b']', data @ ..] => self.command(&String::from_utf8_lossy(data), holed, end),
            _ => {}
        }
    }

    /// Places a sixel picture at the cursor and moves the cursor below it.
    fn picture(&mut self, data: &[u8]) {
        let cell = self.told.cell.map_or((10, 20), CellPx::px);
        let (width, height, _) = sixel::size(data);
        let cols = width.div_ceil(cell.0.max(1)).max(1);
        let rows = height.div_ceil(cell.1.max(1)).max(1);
        if cols > SIZE_MAX || rows > SIZE_MAX {
            return self.refuse("a picture over 500 cells wide or high was dropped");
        }
        if self.screen.buffer().pictures.len() >= PICTURES_MAX {
            self.screen.buffer_mut().pictures.remove(0);
            self.refuse("a screen keeps 8 pictures: the oldest was dropped for a new one");
        }
        let bytes = Some([b"\x1bP", data, b"\x1b\\"].concat());
        let Cursor { row, col, .. } = self.screen.cursor;
        let (top, bottom) = self.margins();
        // The picture scrolls with the text; of one taller than the screen the last rows stay. For one the
        // scroll region has room for, the room is made first: scrolled there, it lies across the region's end.
        let room = if (top..=bottom).contains(&row) && rows <= bottom - top { rows } else { 0 };
        (0..room).for_each(|_| self.index_row(true, false));
        let row = self.screen.cursor.row.saturating_sub(room);
        let id = self.next_picture;
        self.screen.buffer_mut().pictures.push(Picture { id, row, col, cols, rows, off: 0, cell, bytes });
        self.next_picture = self.next_picture.wrapping_add(1);
        (room..rows).for_each(|_| self.index_row(true, false));
        self.move_to_col(0);
    }

    /// Report the selector's *current* setting. DECRPSS carries one CSI body.
    fn report_setting(&mut self, selector: &[u8]) {
        let body = match selector {
            b"m" => {
                let (style, mut body) = (self.screen.cursor.style, String::from("0"));
                style.codes(&mut body, true);
                Style::colour(&mut body, 50, style.ul, true);
                body + "m"
            }
            b"r" => format!("{};{}r", self.margins().0 + 1, self.margins().1 + 1),
            b"s" => format!("{};{}s", self.h_margins().0 + 1, self.h_margins().1 + 1),
            b" q" => format!("{} q", self.screen.cursor_shape.number()),
            // (As xterm, misc.c:4903: 1 only while DEC's protection is asked for.)
            b"\"q" => format!("{}\"q", u8::from(self.guard == Guard::Dec && self.screen.cursor.style.protects())),
            b"*x" => format!("{}*x", self.extent),
            _ => return self.respond("\x1bP0$r\x1b\\"),
        };
        self.respond(&format!("\x1bP1$r{body}\x1b\\"));
    }

    /// One reply per name, including an unknown name in the middle of a list.
    fn report_caps(&mut self, request: &[u8]) {
        for name in request.split(|&b| b == b';') {
            let hex = (1..=64).contains(&name.len()) && name.len().is_multiple_of(2);
            let name =
                core::str::from_utf8(name).ok().filter(|name| hex && name.bytes().all(|b| b.is_ascii_hexdigit()));
            let name = name.unwrap_or_default();
            let pair = |at: usize| u8::from_str_radix(name.get(at..at + 2)?, 16).ok();
            let asked: Vec<u8> = (0..name.len()).step_by(2).filter_map(pair).collect();
            // (A name that is no name is "not valid" with nothing after; a capability that is
            // a yes has no value.)
            let known = CAPS.iter().find(|(cap, _)| cap.as_bytes() == asked);
            let value: String = known.iter().flat_map(|(_, value)| value.bytes()).map(|b| format!("{b:02X}")).collect();
            let (valid, is) = (u8::from(known.is_some()), if value.is_empty() { "" } else { "=" });
            self.respond(&format!("\x1bP{valid}+r{name}{is}{value}\x1b\\"));
        }
    }

    /// Something the program wants noticed: text without control characters, a kibibyte at most.
    pub fn notice(&mut self, text: &str) {
        let mut text: String = text.chars().filter(|c| !c.is_control()).collect();
        text.truncate(text.floor_char_boundary(1024));
        self.out.notice = Some(text);
    }

    /// An operating system command: a title or the icon's name (0, 1, 2), the clipboard (52), or a question
    /// about a colour (4, 10, 11 with `?`, answered as `Term::answer` says, each in xterm's form and with the
    /// question's end) or a colour set for this pane (the same with a value).
    fn command(&mut self, text: &str, holed: bool, end: &str) {
        let (number, rest) = text.split_once(';').unwrap_or((text, ""));
        match number {
            "0" | "1" | "2" => {
                let mut chars = rest.chars().filter(|c| !c.is_control());
                let title: String = chars.by_ref().take(256).collect();
                if chars.next().is_some() {
                    self.refuse("a title over 256 characters was cut");
                }
                if number != "1" {
                    self.title = title;
                }
            }
            "4" | "10" | "11" => {
                // `4` takes pairs of a palette number and what to do with it; `10` and `11`
                // take one part each for the colours from theirs on (`10;?;?` asks for the
                // foreground and the background). A part that is `?` asks; any other sets the
                // colour for this pane, if it is one.
                let mut parts = rest.split(';');
                let mut defaults = [Slot::Foreground, Slot::Background].into_iter().skip(usize::from(number == "11"));
                loop {
                    let slot = match number {
                        "4" => parts.next().map(|index| index.parse::<u8>().ok().map(Slot::Indexed)),
                        _ => defaults.next().map(Some),
                    };
                    let (Some(slot), Some(part)) = (slot, parts.next()) else { break };
                    match (slot, part) {
                        // (No answer is looked for that has no room, 28 bytes being the longest:
                        // what the string sets after it is set all the same.)
                        (Some(_), "?") if self.out.reply.len() + 28 > REPLY_MAX => self.refuse(DROPPED),
                        (Some(slot), "?") => {
                            if let Some([r, g, b]) = self.answer(slot) {
                                let answer = format!("rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}");
                                self.respond(&format!("\x1b]{slot};{answer}{end}"));
                            }
                        }
                        (Some(slot), set) => match colour(set) {
                            Some(rgb) => self.palette.set(slot, Some(rgb)),
                            None => self.refuse("a colour was not set: it was not `#` with hex digits or `rgb:R/G/B`"),
                        },
                        (None, "?") => {}
                        (None, _) => self.refuse("a colour was not set: its number was not 0 to 255"),
                    }
                }
            }
            // The colours are given back: every palette number or those named (104), the
            // foreground (110), the background (111).
            "104" if rest.is_empty() => self.palette.reset_indexed(),
            "104" => {
                rest.split(';').filter_map(|n| n.parse().ok()).for_each(|n| self.palette.set(Slot::Indexed(n), None))
            }
            // A link (OSC 8): `8;PARAMS;URI`, the parameters (an `id=` too) passed over; with no URI it ends.
            "8" => self.link(rest.split_once(';').map_or("", |(_, uri)| uri), holed),
            "110" => self.palette.set(Slot::Foreground, None),
            "111" => self.palette.set(Slot::Background, None),
            // The directory the program is in: `file://HOST/PATH`, the path's odd bytes as `%XX`.
            "7" => {
                let Some(uri) = rest.strip_prefix("file://") else { return };
                let Some((host, path)) = uri.find('/').and_then(|at| uri.split_at_checked(at)) else { return };
                let mut bytes = Vec::new();
                let mut rest = path.bytes();
                while let Some(byte) = rest.next() {
                    let hex = |rest: &mut core::str::Bytes| char::from(rest.next()?).to_digit(16);
                    let pair = |rest: &mut core::str::Bytes| u8::try_from(hex(rest)? * 16 + hex(rest)?).ok();
                    bytes.push(if byte == b'%' { pair(&mut rest).unwrap_or(0) } else { byte });
                }
                // (A path that is no text, has a control character in it or is longer than a path
                // can be is not told: only that the program is on the machine it named.)
                let path = String::from_utf8(bytes)
                    .ok()
                    .filter(|path| path.len() <= 4096 && !path.chars().any(|c| c.is_control() || c == '\u{fffd}'));
                if path.is_some() || !host.is_empty() {
                    self.out.cwd = Some((host.to_string(), path.unwrap_or_default()));
                }
            }
            // A notice: `9;TEXT` (but `9;4;…` is a progress bar's).
            "9" if !rest
                .split_once(';')
                .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) =>
            {
                self.notice(rest)
            }
            // A shell marks its prompts: `133;A` where a prompt starts, `B` where the command
            // typed begins, `C` where its output begins, `D[;CODE]` where it ended. Each is kept
            // as the place the cursor is at.
            "133" if !self.screen.is_alt() => {
                let mut parts = rest.split(';');
                let kind = match parts.next() {
                    Some("A") => MarkKind::Prompt,
                    Some("B") => MarkKind::Command,
                    Some("C") => MarkKind::Output,
                    Some("D") => MarkKind::End(parts.next().and_then(|c| c.parse().ok())),
                    _ => return,
                };
                let (row, col) = self.screen.cursor.place();
                let here = At::Screen(row, col);
                // A prompt before a mark says that mark's text is there no more (the prompt was
                // drawn again higher up): the mark is kept, at the prompt's place, so that what
                // was marked before is still in its order, with nothing between. Only a prompt
                // says so: a program that moved up and ended has erased nothing.
                if kind == MarkKind::Prompt {
                    self.move_marks(|r, c| (r, c).min((row, col)));
                    // (A prompt drawn again in its place is one prompt.)
                    while self
                        .marks
                        .last()
                        .is_some_and(|last| last.0 == here && matches!(last.1, MarkKind::Prompt | MarkKind::Command))
                    {
                        self.marks.pop();
                    }
                }
                self.dropped += u64::from(push_cap(&mut self.marks, 1000, (here, kind)));
            }
            "52" => match rest.split_once(';').map(|(_, what)| what) {
                // Setting only: a program is never told what is on the clipboard.
                Some("?") => self.refuse("a program asked to read the clipboard: that is refused"),
                // (A string is 4 MiB at most, so what it says in base64 is under that too.)
                what => match what.and_then(|text| base64::decode_base64(text.as_bytes(), STRING_MAX).ok()) {
                    Some(bytes) if bytes.len() <= 1 << 20 => self.out.clipboard = Some(bytes),
                    Some(_) => self.refuse("a clipboard over 1 MiB was dropped"),
                    None => self.refuse("a clipboard that was not base64 was dropped"),
                },
            },
            _ => {}
        }
    }

    fn csi(&mut self, byte: u8) {
        match byte {
            // After an intermediate byte only the last byte may come: anything else spoils the sequence.
            b'0'..=b'?' if self.csi.inter != 0 => self.csi.too_long = true,
            b'0'..=b'9' => {
                // (A number past what is kept is the largest kept, and remembered as too large.)
                let more = u32::from(self.csi.param.unwrap_or(0)) * 10 + u32::from(byte - b'0');
                self.csi.huge |= more > u32::from(u16::MAX);
                self.csi.param = Some(u16::try_from(more).unwrap_or(u16::MAX));
            }
            b';' | b':' | 0x40..=0x7e => {
                // More parameters than are kept: the whole sequence is ignored, and said so.
                self.csi.too_long |= self.csi.len >= 32;
                if !self.csi.too_long {
                    // (A first number that was not given is 0 here; one sequence tells them apart.)
                    self.csi.bare = if self.csi.len == 0 { self.csi.param.is_none() } else { self.csi.bare };
                    if let Some(slot) = self.csi.params.get_mut(usize::from(self.csi.len)) {
                        *slot = (self.csi.param.unwrap_or(0), self.csi.sub);
                        self.csi.len += 1;
                    }
                }
                self.csi.param = None;
                self.csi.sub = byte == b':';
                if byte >= 0x40 {
                    self.state = State::Ground;
                    if self.csi.too_long {
                        self.refuse("a control sequence that was malformed or had more than 32 parameters was ignored");
                    } else {
                        self.dispatch(byte);
                    }
                }
            }
            // `?` and its like count only before the parameters; elsewhere the sequence means nothing.
            b'<'..=b'?' if self.csi.len == 0 && self.csi.param.is_none() && self.csi.private == 0 => {
                self.csi.private = byte
            }
            b'<'..=b'?' => self.csi.too_long = true,
            // (Two intermediate bytes are no sequence that is known: it is ignored, as in xterm.)
            0x20..=0x2f => (self.csi.inter, self.csi.too_long) = (byte, self.csi.too_long || self.csi.inter != 0),
            _ => self.state = State::Ground,
        }
    }

    /// Parameter `i`, or `default` when it is missing or zero.
    fn arg(&self, i: usize, default: usize) -> usize {
        self.csi.params().get(i).filter(|p| p.0 != 0).map_or(default, |p| usize::from(p.0))
    }

    fn dispatch(&mut self, last: u8) {
        let n = self.arg(0, 1);
        let (row, col) = (self.screen.cursor.row, self.screen.cursor.col);
        // What REP repeats: the character printed just before it, with nothing between (as xterm).
        let printed = self.interrupt();
        match (self.csi.private, self.csi.inter, last) {
            (0, 0, b'A' | b'B') => self.move_rows(n, last == b'B'),
            (0, 0, b'e') => self.move_to_row(row.saturating_add(n).min(self.bounds().0.1)),
            (0, 0, b'C' | b'D') => self.move_cols(n, last == b'C'),
            (0, 0, b'a') => self.move_to_col(col.saturating_add(n).min(self.bounds().1.1)),
            (0, 0, b'E' | b'F') => {
                self.move_rows(n, last == b'E');
                self.carriage_return();
            }
            (0, 0, b'G' | b'`') => {
                let (left, right) = self.bounds().1;
                self.move_to_col((left + n - 1).min(right));
            }
            (0, 0, b'H' | b'f') => self.move_to(n - 1, self.arg(1, 1) - 1),
            (0, 0, b'd') => {
                let (low, high) = self.bounds().0;
                self.move_to_row((low + n - 1).min(high));
            }
            (0, 0, b'I' | b'Z') => self.tab(n, last == b'Z'),
            (0 | b'?', 0, b'J' | b'K') => {
                // (CSI J is the screen's rows, CSI K the cursor's: from the cursor on, up to it, or all.)
                let (first, end) = if last == b'J' { (0, self.screen.rows() - 1) } else { (row, row) };
                let (first, end) = ((first, 0), (end, self.screen.cols()));
                let (from, to) = match self.arg(0, 0) {
                    0 => ((row, col), end),
                    1 => (first, (row, col + 1)),
                    2 => (first, end),
                    _ => return,
                };
                let checked_protection = self.erase(from, to, self.csi.private == b'?');
                if last == b'J' && to == end {
                    self.uncover(self.screen.rows()..usize::MAX, 0, usize::MAX);
                }
                let whole = last == b'J' && from == first && to == end;
                let kept = || self.screen.buffer().grid.iter().any(|row| row.cells().iter().any(Cell::is_protected));
                // (Both screens erased whole, nothing kept, with no link open: `Links::clean`;
                // and none of a protection kept, none asked for: `Guard`.)
                if whole && !(checked_protection && kept()) {
                    self.screen.links.clean |=
                        u8::from(self.screen.links.active == 0) << u8::from(self.screen.is_alt());
                    if checked_protection {
                        self.guard = Guard::Off;
                    }
                }
            }
            (0, 0, b'X') => _ = self.erase((row, col), (row, col.saturating_add(n).min(self.screen.cols())), false),
            // DECSCA (DEC STD 070 5-166): 1 protects what is printed next, 0 and 2 do not; as xterm (charproc.c:5135),
            // any Ps makes the protection DEC's.
            (0, b'"', b'q') => {
                let (ps, flags) = (self.arg(0, 0), &mut self.screen.cursor.style.flags);
                self.guard = Guard::Dec;
                match ps {
                    0 | 2 => *flags &= !PROTECTED,
                    1 => *flags |= PROTECTED,
                    _ => {}
                }
            }
            (0, b'$', b'v' | b'x' | b'z' | b'{' | b'r' | b't') if self.level >= 4 => self.area(last),
            // DECSACE: any Ps kept and told (xterm, charproc.c:5697, misc.c:4979); 2 alone is a rectangle.
            (0, b'*', b'x') => self.extent = self.csi.params().first().map_or(0, |p| p.0),
            (0, 0, b'@' | b'P') if self.in_lr(col) => {
                self.shift(row, col, self.h_margins().1 + 1, n, last == b'@', col);
                self.screen.cursor.wrap = false;
            }
            (0, b'\'', b'}' | b'~') if (self.margins().0..=self.margins().1).contains(&row) && self.in_lr(col) => {
                self.shift_columns(col, n, last == b'}');
                self.screen.cursor.wrap = false;
            }
            (0, 0, b'L' | b'M') if (self.margins().0..=self.margins().1).contains(&row) && self.in_lr(col) => {
                self.scroll(row, n, last == b'M', false);
                self.move_to_col(self.h_margins().0);
            }
            (0, 0, b'S' | b'T') => self.scroll(self.margins().0, n, last == b'S', false),
            (0, 0, b'b') => {
                for _ in 0..n * usize::from(printed != '\0') {
                    // Each one a character of its own, whatever would join it to the one before.
                    self.cluster = None;
                    self.print(printed);
                }
                self.interrupt();
            }
            // DECRQCRA (DEC STD 070 5-179): the checksum of a rectangle, told in a DECCKSR (5-181).
            (0, b'*', b'y') => {
                // Pp is not read. DEC STD 070 makes a Pp of 0 or none mean all page memory, the rectangle
                // ignored; xterm sums the rectangle whatever Pp is (esctest, written against it, always sends
                // 0), and that is followed. (There is one page: any other Pp is this one, as DEC's "the
                // highest page".)
                // In origin mode rows count from the scroll region's top; past the screen is its edge.
                let (rows, cols) = (self.screen.rows(), self.screen.cols());
                let ((off_y, _), (off_x, _)) = self.bounds();
                let Some(((top, bottom), (left, right))) = self.rect(2, (off_y, rows - 1), (off_x, cols - 1)) else {
                    return; // (DEC STD 070: the sequence is ignored)
                };
                // DEC STD 070 does not say how the sum is made. As esctest expects of xterm by default (its
                // --xterm-checksum 0): the characters' codes added in 16 bits and negated, the style left out.
                // A blank counts as the space it shows, a wide character's second half as nothing.
                let screen = &self.screen;
                let sum = (top..=bottom)
                    .flat_map(|y| (left..=right).filter_map(move |x| screen.cell_at(y, x)))
                    .flat_map(|cell| cell.text.chars())
                    .fold(0u32, |sum, c| sum.wrapping_add(u32::from(c)));
                self.respond(&format!("\x1bP{}!~{:04X}\x1b\\", self.arg(0, 0), sum.wrapping_neg() & 0xffff));
            }
            (0, 0, b'c') => self.respond(self.da()),
            (b'>', 0, b'q') if self.csi.len == 1 && self.arg(0, 0) == 0 => {
                self.respond(&format!("\x1bP>|{}\x1b\\", self.told.name));
            }
            (b'>', 0, b'c') if self.csi.len == 1 && self.arg(0, 0) == 0 => self.respond("\x1b[>70;0;0c"),
            (0, 0, b'g') => match self.arg(0, 0) {
                0 => self.tabs.get_mut(col).into_iter().for_each(|stop| *stop = false),
                3 => self.tabs.fill(false),
                _ => {}
            },
            (0, 0, b'h' | b'l') if self.csi.params().iter().any(|p| p.0 == 4) => self.insert = last == b'h',
            (b'?', 0, b'h' | b'l' | b's' | b'r') => {
                for i in 0..usize::from(self.csi.len) {
                    let (mode, set) = (self.arg(i, 0), matches!(last, b'h' | b'l'));
                    let on = if set { Some(last == b'h') } else { self.saved_mode(mode, last == b'r') };
                    on.into_iter().for_each(|on| self.private_mode(mode, on));
                }
            }
            (0, 0, b'm') => self.sgr(),
            (0, 0, b'n') => match self.arg(0, 0) {
                5 => self.respond("\x1b[0n"),
                6 => self.report_cursor(false),
                _ => {}
            },
            (b'?', 0, b'n') => self.report_status(),
            (p @ (0 | b'?'), b'$', b'p') => {
                let mode = self.arg(0, 0);
                let (prefix, answer) = if p == b'?' { ("?", self.dec_mode(mode)) } else { ("", self.ansi_mode(mode)) };
                self.respond(&format!("\x1b[{prefix}{mode};{}$y", answer as u8));
            }
            (0, b'!', b'p') => self.soft_reset(),
            (0, b'"', b'p') if (61..=65).contains(&n) => {
                self.level = byte(n - 60);
                self.soft_reset();
            }
            (0, b' ', b'q') => {
                if let Some(shape) = CursorShape::of(self.arg(0, 0)) {
                    self.screen.cursor_shape = shape;
                }
            }
            (0, 0, b'r' | b's') if last == b'r' || self.screen.declrmm => {
                let limit = if last == b'r' { self.screen.rows() } else { self.screen.cols() };
                if let Some(margins) = Margins::new(n - 1, self.arg(1, limit).min(limit) - 1, limit) {
                    if last == b'r' {
                        self.margins = margins;
                    } else {
                        self.h_margins = (margins != Margins::full(limit)).then_some(margins);
                    }
                    self.move_to(0, 0);
                }
            }
            (0, 0, b's') => self.save_cursor(),
            (0, 0, b'u') => self.restore_cursor(),
            // The kitty keyboard protocol: a program says how it wants keys told (`=` sets, `>`
            // sets and keeps the old flags to come back to, `<` comes back) and asks what is in
            // force (`?`). Each screen has its own; a bit past the protocol's flags (`KEYS`) is none.
            (b'=' | b'>' | b'<' | b'?', 0, b'u') => {
                // (A number too large to be flags is no flags, not the largest number kept.)
                let given = if self.csi.huge { 0 } else { self.arg(0, 0) };
                let (asked, how) = (byte(given & usize::from(KEYS)), self.arg(1, 1));
                // (Going back takes a count: one if none is given, none if it is 0.)
                let (back, which) = (if self.csi.bare { 1 } else { self.arg(0, 0) }, self.csi.private);
                let (flags, kept) = &mut self.screen.buffer_mut().keys;
                match which {
                    b'=' => {
                        *flags =
                            [asked, *flags | asked, *flags & !asked].get(how.wrapping_sub(1)).copied().unwrap_or(*flags)
                    }
                    b'>' => {
                        // The stack is bounded: the oldest entry makes room.
                        let old = core::mem::replace(flags, asked);
                        push_cap(kept, KEYS_KEPT, old);
                    }
                    b'<' => (0..back.min(KEYS_KEPT + 1)).for_each(|_| *flags = kept.pop().unwrap_or(0)),
                    _ => {
                        let answer = format!("\x1b[?{}u", *flags);
                        self.respond(&answer);
                    }
                }
            }
            (0, 0, b't') => {
                let (cols, rows) = (self.screen.cols(), self.screen.rows());
                // (Pixels not known are not answered, as xterm answers none it does not allow.)
                let reply = match self.arg(0, 0) {
                    14 => self.pixels().map(|(h, w)| format!("\x1b[4;{h};{w}t")),
                    16 => self.told.cell.map(|CellPx { w, h }| format!("\x1b[6;{h};{w}t")),
                    18 => Some(format!("\x1b[8;{rows};{cols}t")),
                    // The title put aside (the oldest is forgotten past 8), and brought back.
                    // (`22;1` and `23;1` are the icon's name, which is not kept.)
                    22 if self.arg(1, 0) != 1 => {
                        if push_cap(&mut self.titles, 8, self.title.clone()) {
                            self.refuse("more than 8 titles were put aside: the oldest was forgotten");
                        }
                        None
                    }
                    23 if self.arg(1, 0) != 1 => {
                        self.titles.pop().into_iter().for_each(|title| self.title = title);
                        None
                    }
                    _ => None,
                };
                if let Some(reply) = reply {
                    self.respond(&reply);
                }
            }
            _ => {}
        }
    }

    /// Parameter `i` as a row or column from 1 counted from `low` and within `high` (0 or none: `default`), as
    /// xterm reads a rectangle's (`limitedParseRow`, screen.c:2589).
    fn corner(&self, i: usize, (low, high): (usize, usize), default: usize) -> usize {
        if self.arg(i, 0) == 0 { default } else { (low + self.arg(i, 0) - 1).min(high) }
    }

    /// Four CSI parameters from `at` as a non-empty `(top..=bottom, left..=right)` rectangle within `rows`/`cols`.
    fn rect(&self, at: usize, rows: (usize, usize), cols: (usize, usize)) -> Option<((usize, usize), (usize, usize))> {
        let (t, l) = (self.corner(at, rows, rows.0), self.corner(at + 1, cols, cols.0));
        let (b, r) = (self.corner(at + 2, rows, rows.1), self.corner(at + 3, cols, cols.1));
        (t <= b && l <= r).then_some(((t, b), (l, r)))
    }

    /// DEC STD 070's rectangular area operations (5.12.1), by final byte: DECCRA (`v`), DECFRA (`x`), DECERA (`z`),
    /// DECSERA (`{`), DECCARA (`r`) and DECRARA (`t`). The rectangle is its first four parameters (DECFRA's after its
    /// character), as xterm's `xtermParseRect` reads them (screen.c:2633): 0 or none is the first or last row or
    /// column; in origin mode counted from the margins' corner and within them, else within the screen; empty, the
    /// function is ignored. The cursor stays, and every row goes on from the one above as it did.
    fn area(&mut self, last: u8) {
        let ((top, bottom), (left, right)) = self.bounds();
        let Some(((t, b), (l, r))) = self.rect(usize::from(last == b'x'), (top, bottom), (left, right)) else {
            return;
        };
        self.cluster = None;
        // DECCRA: to Ptd ; Pld, read as the rectangle's corner, as far as the screen or the margins (the page
        // parameters are not read: there is one page, DEC's "last page" for any other).
        if last == b'v' {
            let to = (self.corner(5, (top, bottom), top), self.corner(6, (left, right), left));
            self.grid().copy(t..=b, l..=r, to, (bottom, right));
            let (dy, dx) = ((b - t + 1).min(bottom + 1 - to.0), (r - l + 1).min(right + 1 - to.1));
            self.uncover(to.0..to.0 + dy, to.1, to.1 + dx);
            return;
        }
        // DECCARA and DECRARA (ctlseqs): the looks each parameter from the fifth names (as many as are kept), not the
        // text. In a stream (DECSACE but 2) across rows' ends, a cell never drawn as it was; in a rectangle such a cell
        // is first a drawn blank (xterm's ScrnMarkRectangle, screen.c:2995-3001).
        if matches!(last, b'r' | b't') {
            let (params, len) = (self.csi.params, usize::from(self.csi.len));
            let ops = params.get(4..len).unwrap_or_default();
            let (cols, stream) = (self.screen.cols(), self.extent != 2);
            let mut mark = |style: &mut Style| {
                if style.flags & UNDRAWN == 0 || !stream {
                    style.flags &= !UNDRAWN;
                    ops.iter().for_each(|(op, _)| *style = change(*style, *op, last == b't'));
                }
            };
            for y in t..=b {
                let (from, to) = match stream {
                    true => (if y == t { l } else { 0 }, if y == b { r + 1 } else { cols }),
                    false => (l, r + 1),
                };
                // (A wide character's looks are one: either half restyled restyles both.)
                let half = |x| usize::from(self.screen.cell(y, x).is_some_and(Cell::is_tail));
                let cells = from.saturating_sub(half(from))..to + half(to);
                self.grid().restyle(y, cells, &mut mark);
            }
            return;
        }
        // DECFRA: Pch 32 to 126 (through the character set in GL), or from 160 on one a column wide (xterm takes past
        // DEC's 255, charproc.c:5666; a wide one, which no cell holds, is ignored too); DECERA a space.
        let narrow = |c: &char| width(c.encode_utf8(&mut [0; 4])) == 1;
        let Some(c) = (match (last, self.arg(0, 0)) {
            (b'x', n @ (32..=126 | 160..)) => u32::try_from(n).ok().and_then(char::from_u32).filter(narrow),
            (b'x', _) => None,
            _ => Some(' '),
        }) else {
            return;
        };
        let gl = self.screen.cursor.graphics.get(usize::from(self.screen.cursor.shift)) == Some(&true);
        let (c, pen, dec) = (if gl { line_drawing(c) } else { c }, self.pen(), self.guard == Guard::Dec);
        let coloured = pen.0.fg != Color::Default || pen.0.bg != Color::Default;
        let mut each = |cell: &mut Cell| match last {
            // As xterm's ScrnFillRectangle (screen.c:2678): in the pen's looks and protection, the colours the cell's
            // unless the pen has one.
            b'x' | b'z' => {
                let (fg, bg) = if coloured { (pen.0.fg, pen.0.bg) } else { (cell.style.fg, cell.style.bg) };
                *cell = Cell::narrow(c, (Style { fg, bg, ..pen.0 }, pen.1));
            }
            // DECSERA: under DEC's protection a protected cell stays, the others are spaces in their own looks and
            // protection (xterm's ScrnWipeRectangle, screen.c:3092).
            _ if !(dec && cell.is_protected()) => *cell = Cell::space(cell.style).drawn(),
            _ => {}
        };
        (t..=b).for_each(|y| self.grid().each(y, l..r + 1, &mut each));
        self.uncover(t..b + 1, l, r + 1);
    }

    fn report_cursor(&mut self, extended: bool) {
        let ((off_y, _), (off_x, _)) = self.bounds();
        let (r, c) = (self.screen.cursor.row.saturating_sub(off_y), self.screen.cursor.col.saturating_sub(off_x));
        let (p, s) = if extended { ("?", ";1") } else { ("", "") };
        self.respond(&format!("\x1b[{p}{};{}{s}R", r + 1, c + 1));
    }

    /// DEC's device status reports, `CSI ? Ps n`. Those of a terminal with no printer, user-defined keys,
    /// locator, macros or other sessions are answered as xterm 411 answers them, each from the level xterm
    /// does (charproc.c:4645-4736): no printer (15), keys unlocked (25), a North American keyboard, ready, an
    /// LK201 (26), no locator and its type unknown (55, 56), no room for macros (DECMSR, 62) and their
    /// checksum (DECCKSR, 63), no errors on the line (75), no sessions (85).
    fn report_status(&mut self) {
        let level = self.level;
        let answer = match self.arg(0, 0) {
            6 => return self.report_cursor(true),
            996 => return self.report_theme(),
            15 if level >= 2 => "\x1b[?13n",
            25 if level >= 2 => "\x1b[?20n",
            26 if level >= 2 => match level {
                2 => "\x1b[?27;1n",
                3 => "\x1b[?27;1;0n",
                _ => "\x1b[?27;1;0;0n",
            },
            55 if level >= 3 => "\x1b[?53n",
            56 if level >= 3 => "\x1b[?57;0n",
            62 if level >= 4 => "\x1b[0000*{",
            63 if level >= 4 => return self.respond(&format!("\x1bP{}!~0000\x1b\\", self.arg(1, 0))),
            75 if level >= 4 => "\x1b[?70n",
            85 if level >= 4 => "\x1b[?83n",
            _ => return,
        };
        self.respond(answer);
    }

    /// XTSAVE and XTRESTORE (`CSI ? Pm s`, `CSI ? Pm r`) of one DEC mode: one that is kept is put aside, or set as
    /// it was put aside, as xterm's savemodes and restoremodes do (charproc.c:8053, 8406). As there, the three
    /// screen modes share one place, and so do 1000 to 1003; a mouse mode's place keeps which reports were asked
    /// for; a screen comes back neither cleared nor with the cursor moved; 1048 saves or restores the cursor; and a
    /// kept mode never put aside comes back reset (xterm's save_modes start zeroed and keep no "was saved" bit).
    /// What DECSET or DECRST is to set it to, if anything (so `private_mode` has one caller, inlined in `csi`).
    fn saved_mode(&mut self, mode: usize, restore: bool) -> Option<bool> {
        let place = match mode {
            1047 | 1049 => 47,
            1001..=1003 => 1000,
            _ => mode,
        };
        if mode == 1048 {
            return Some(!restore);
        }
        if let Some(slot) = match place {
            9 => Some(&mut self.saved_mouse.0),
            1000 => Some(&mut self.saved_mouse.1),
            _ => None,
        } {
            if restore {
                self.screen.modes.mouse = *slot;
            } else {
                *slot = self.screen.modes.mouse;
            }
            return None;
        }
        let on = match self.dec_mode(mode) {
            ModeReport::Set => true,
            ModeReport::Reset => false,
            _ => return None,
        };
        if !restore {
            let _ = if on { self.saved_flags.insert(place) } else { self.saved_flags.remove(&place) };
            return None;
        }
        let on = self.saved_flags.contains(&place);
        if place == 47 {
            self.set_alt(on, false);
            None
        } else {
            Some(on)
        }
    }

    /// A soft reset (DECSTR / DECSCL): modes, DECLRMM and the margins back to how they start.
    fn soft_reset(&mut self) {
        (self.insert, self.screen.autowrap, self.screen.cursor_shown, self.screen.declrmm) = (false, true, true, false);
        // (DECSACE stays, as in xterm, which resets it with RIS alone: charproc.c:14521.)
        self.guard = Guard::Off;
        let Modes { paste, focus, .. } = self.screen.modes;
        self.screen.modes = Modes { paste, focus, ..Modes::default() };
        (self.margins, self.h_margins) = (Margins::full(self.screen.rows()), None);
        // (Cursor stays put; below level 4, drop interior wrap: departure from xterm's ReallyReset.)
        let Cursor { row, col, wrap, .. } = self.screen.cursor;
        let wrap = wrap && (self.level >= 4 || col + 1 == self.screen.cols());
        self.screen.cursor = Cursor { row, col, wrap, ..Cursor::default() };
        // (The saved cursor of the screen shown alone, as xterm's DECSTR: charproc.c:14558.)
        self.screen.buffer_mut().saved = Cursor::default();
    }

    fn move_rows(&mut self, n: usize, down: bool) {
        self.move_to_row(clamp_step(self.screen.cursor.row, n, down, self.margins(), self.screen.rows()));
    }

    fn move_to_row(&mut self, row: usize) {
        (self.screen.cursor.row, self.screen.cursor.wrap) = (row, false);
    }

    fn move_cols(&mut self, n: usize, right: bool) {
        self.move_to_col(clamp_step(self.screen.cursor.col, n, right, self.h_margins(), self.screen.cols()));
    }

    fn move_to_col(&mut self, col: usize) {
        self.screen.cursor.col = col.min(self.screen.cols() - 1);
        self.screen.cursor.wrap = false;
    }

    /// What DECRQM answers for an ANSI mode (`CSI n $ p`).
    fn ansi_mode(&self, mode: usize) -> ModeReport {
        match mode {
            4 => ModeReport::kept(self.insert),
            // ECMA-48 7.1: "some or all of the modes may have one state only", and the reset one is
            // recommended; DEC STD 070 5-193: every X3.64 mode reports set or reset. Reset for good:
            // GATM 1, KAM 2 (the keyboard is never locked), CRM 3, SRTM 5, ERM 6 (an erase keeps
            // what is guarded), VEM 7, BDSM 8, DCSM 9, HEM 10, PUM 11, FEAM 13, FETM 14, MATM 15, TTM 16,
            // SATM 17, TSM 18; EBM 19 (DEC STD 070 5-194: the VT420 reports it reset); LNM 20 (a
            // line feed never returns the carriage: a departure, DEC STD 070 5-57).
            1..=3 | 5..=11 | 13..=20 => ModeReport::PermanentlyReset,
            // Set for good: SRM 12 (ECMA-48 7.2.15 SIMULTANEOUS, DEC STD 070 5-135 "local echo
            // off": nothing typed is shown), GRCM 21 (7.2.8 CUMULATIVE: an SGR changes only what it
            // names), ZDM 22 (F.4.2 DEFAULT: a parameter of 0 is its default).
            12 | 21 | 22 => ModeReport::PermanentlySet,
            _ => ModeReport::NotRecognized,
        }
    }

    /// What DECRQM answers for a DEC private mode (`CSI ? n $ p`): the modes fux-vt keeps report
    /// their state. DEC STD 070 5-193: a DEC private mode the host cannot set is not recognized
    /// (that rule is for DEC's modes; 2027 is a later extension, reported set for good).
    fn dec_mode(&mut self, mode: usize) -> ModeReport {
        match mode {
            47 | 1047 | 1049 => ModeReport::kept(self.screen.is_alt()),
            9 | 1000 | 1002 | 1003 => ModeReport::kept(self.screen.modes.mouse as usize == mode),
            // Text is always cut into grapheme clusters (2027, as in kitty and Ghostty).
            2027 => ModeReport::PermanentlySet,
            _ => self
                .screen
                .switches()
                .find(|s| s.0 == mode)
                .map_or(ModeReport::NotRecognized, |s| ModeReport::kept(*s.1)),
        }
    }

    fn private_mode(&mut self, mode: usize, on: bool) {
        if mode == 69 && self.level < 4 {
            return;
        }
        self.screen.switches().filter(|s| s.0 == mode).for_each(|s| *s.1 = on);
        match mode {
            6 => self.move_to(0, 0),
            69 if !on => self.h_margins = None,
            47 => self.set_alt(on, false),
            1047 => {
                if !on && self.screen.is_alt() {
                    self.fill(Cell::blank(Style::default()));
                }
                // Asked for while already there, it is left as it is (as in xterm).
                self.set_alt(on, on && !self.screen.is_alt());
            }
            1048 if on => self.save_cursor(),
            1048 => self.restore_cursor(),
            1049 if on => {
                self.save_cursor();
                self.set_alt(true, true);
            }
            1049 => {
                self.set_alt(false, false);
                self.restore_cursor();
            }
            2048 if on => self.report_size(),
            9 | 1000 | 1002 | 1003 => self.screen.modes.mouse = MouseMode::of(mode).filter(|_| on).unwrap_or_default(),
            _ => {}
        }
    }

    fn sgr(&mut self) {
        apply_sgr(&mut self.screen.cursor.style, self.csi.params());
    }
}

/// Applies parsed SGR parameters (with `:` sub-parameter flags) to `style`.
pub(crate) fn apply_sgr(style: &mut Style, params: &[(u16, bool)]) {
    let mut i = 0;
    while let Some(&(code, _)) = params.get(i) {
        i += 1;
        match code {
            // (The protection is no look: DECSCA, SPA and EPA set it.)
            0 => *style = Style { flags: style.flags & PROTECTED, ..Style::default() },
            4 | 21 => {
                // `4:0` is "no underline"; `4:2` to `4:5` (and 21) are double, curly, dotted, dashed; any
                // other is one plain line.
                use Underline::*;
                let kind = params.get(i).filter(|p| p.1).map_or(if code == 21 { 2 } else { 1 }, |p| p.0);
                let kinds = [None, Some(Single), Some(Double), Some(Curly), Some(Dotted), Some(Dashed)];
                style.underline = kinds.get(usize::from(kind)).copied().unwrap_or(Some(Single));
            }
            24 => style.underline = None,
            5 => style.blink = Some(Blink::Slow),
            6 => style.blink = Some(Blink::Rapid),
            25 => style.blink = None,
            1..=9 | 22..=29 => {
                for (set, bit, reset) in LOOKS {
                    let on = style.flags & bit != 0 || code == set;
                    style.flags = if on && code != reset { style.flags | bit } else { style.flags & !bit };
                }
            }
            30..=37 | 40..=47 | 90..=97 | 100..=107 => {
                let target = if matches!(code, 30..=37 | 90..=97) { &mut style.fg } else { &mut style.bg };
                *target = Color::Indexed(byte(code % 10 + 8 * u16::from(code >= 90)));
            }
            39 => style.fg = Color::Default,
            49 => style.bg = Color::Default,
            59 => style.ul = Color::Default,
            38 | 48 | 58 => {
                let (color, used) = long_color(params.get(i..).unwrap_or_default());
                i += used;
                if let Some(color) = color {
                    *match code {
                        38 => &mut style.fg,
                        48 => &mut style.bg,
                        _ => &mut style.ul,
                    } = color;
                }
            }
            _ => {}
        }
        // Skip what is left of this code's own `:` parameters.
        while matches!(params.get(i), Some(&(_, true))) {
            i += 1;
        }
    }
}

/// The colour after a 38, 48 or 58 SGR parameter: `5;N`, `2;R;G;B`, or the `:` form (with optional colour space).
fn long_color(parts: &[(u16, bool)]) -> (Option<Color>, usize) {
    if parts.first().is_some_and(|p| !p.1) {
        return match parts {
            [(5, false), (n, false), ..] => (u8::try_from(*n).ok().map(Color::Indexed), 2),
            [(2, false), (r, false), (g, false), (b, false), ..] => {
                let rgb = u8::try_from(*r).ok().zip(u8::try_from(*g).ok()).zip(u8::try_from(*b).ok());
                (rgb.map(|((r, g), b)| Color::Rgb(r, g, b)), 4)
            }
            [(5, false), ..] => (None, 2.min(parts.len())),
            [(2, false), ..] => (None, 4.min(parts.len())),
            _ => (None, 0),
        };
    }
    let subs = parts.iter().take_while(|p| p.1).count();
    let parts = parts.split_at(subs).0;
    let value = |k: usize| u8::try_from(parts.get(k)?.0).ok();
    let rgb = |k: usize| Some(Color::Rgb(value(k)?, value(k + 1)?, value(k + 2)?));
    // A colour with a part missing or over 255 sets nothing.
    let color = match parts.first().map(|p| p.0) {
        Some(5) => value(1).map(Color::Indexed),
        Some(2) => rgb(1 + usize::from(subs >= 5)),
        _ => None,
    };
    (color, subs)
}

/// Appends `item` to `list`, dropping the oldest entry if already at `cap`; returns whether one was dropped.
fn push_cap<T>(list: &mut Vec<T>, cap: usize, item: T) -> bool {
    let dropped = list.len() >= cap;
    if dropped {
        list.remove(0);
    }
    list.push(item);
    dropped
}

/// Each row of a screen, with whether the next goes on from it.
fn with_next<'a>(rows: impl Iterator<Item = &'a Row> + Clone) -> impl Iterator<Item = (&'a Row, bool)> {
    let next = rows.clone().skip(1).map(Row::continues).chain([false]);
    rows.zip(next)
}

/// The rows of a screen wrapped anew for `cols` columns: a row and those that
/// go on from it are one line, cut again where the new width ends, never
/// inside a character. `places` are rows and columns of the old rows, each
/// with whether it waits to wrap at its row's end, and come back as rows and
/// columns of the new; the first is the cursor, whose line is taken to reach
/// as far as it stands.
fn reflow<'a>(
    old: impl Iterator<Item = &'a Row>,
    cols: usize,
    places: &mut [(usize, usize, bool)],
    keep: core::ops::Range<usize>,
) -> (Vec<Row>, Vec<(usize, usize, isize)>, bool) {
    let blank = Cell::blank(Style::default());
    // The lines, what fills the rest of each one's last row (the colour of the blanks it ended
    // in), and whether its first row goes on from the row before still (history's last, or a row
    // that is kept as it is), and the blanks cut off its end that were drawn, kept where its last row has room; and
    // for each old row the line it is part of and where in it the row starts.
    // (Each cell of a line with the row it is of, which has its text, and its place there.)
    type Line<'a> = (Vec<(&'a Row, Cell, (usize, usize))>, Cell, bool, &'a [Cell]);
    let mut lines: Vec<Line> = Vec::new();
    let mut origin: Vec<(usize, usize)> = Vec::new();
    let mut old = old.enumerate().peekable();
    while let Some((y, row)) = old.next() {
        if lines.is_empty() || !row.continues() || keep.contains(&y) {
            lines.push((Vec::new(), blank, row.continues(), &[]));
        }
        let goes_on = old.peek().is_some_and(|(_, next)| next.continues()) && !keep.contains(&y);
        let (text, cells, width) = (row.len() - usize::from(row.gap()), row.cells(), row.len());
        // (What is cut off a line's end is what is the same as the fill, and nothing else.)
        let end = row.raw(width.wrapping_sub(1)).map_or(blank, |last| Cell::blank(last.style));
        let last = |same: fn(&Cell, &Cell) -> bool| {
            if !same(&blank, &end) && cells.len() < width {
                return Some(width - 1);
            }
            cells.iter().rposition(|cell| !same(cell, &end))
        };
        let [mut used, drawn] = match goes_on {
            true => [text, text],
            false => [last(|a, b| a.drawn() == b.drawn()), last(Cell::eq)].map(|last| last.map_or(0, |last| last + 1)),
        };
        if places.first().is_some_and(|cursor| cursor.0 == y) && !goes_on {
            used = used.max(places.first().map_or(0, |cursor| cursor.1).min(width));
        }
        if keep.contains(&y) {
            // Cut, never inside a wide character.
            used = used.min(cols - usize::from(cells.get(cols).is_some_and(Cell::is_tail)));
        }
        let number = lines.len().saturating_sub(1);
        let Some((line, fill, _, tail)) = lines.last_mut() else { continue };
        origin.push((number, line.len()));
        line.extend((0..used).map(|x| (row, cells.get(x).copied().unwrap_or(blank), (y, x))));
        *fill = if used < width { end } else { blank };
        *tail = cells.get(used..drawn.min(cells.len())).filter(|_| !keep.contains(&y)).unwrap_or_default();
    }
    // The new rows, and for each the line it is part of and where in it the row starts; and
    // the places of the cells whose text grew or shrank in its new row, and by how many bytes;
    // and whether a new row's room cut one.
    let (mut rows, mut starts): (Vec<Row>, Vec<(usize, usize)>) = (Vec::new(), Vec::new());
    let (mut grew, mut cut) = (Vec::new(), false);
    for (number, (line, fill, on, tail)) in lines.iter().enumerate() {
        let (mut row, mut continues) = (Row::default(), *on);
        starts.push((number, 0));
        let mut i = 0;
        while let Some(&(from, cell, (y, x))) = line.get(i) {
            let unit = 1 + usize::from(line.get(i + 1).is_some_and(|half| half.1.is_tail() && !cell.is_tail()));
            // A wide character on a screen one column wide: a blank stands where it was.
            let room = unit.min(cols);
            if row.cells().len() + room > cols {
                // The row is full, or a wide character leaves a gap at its end; the next goes on from it.
                let gap = row.cells().len() < cols;
                rows.push(core::mem::take(&mut row).end(cols, blank, continues, gap));
                starts.push((number, i));
                continues = true;
            }
            match line.get(i..i + unit).filter(|_| room == unit) {
                Some(cells) => cells.iter().for_each(|(from, cell, (y, x))| match row.push(cell, from) {
                    0 => {}
                    bytes => {
                        cut |= bytes < 0;
                        grew.push((*y, *x, bytes));
                    }
                }),
                None => {
                    row.push(&Cell::blank(cell.style), from);
                    grew.push((y, x, 1 - from.str(&cell).len().cast_signed()));
                }
            }
            i += unit;
        }
        for cell in tail.iter().take(cols.saturating_sub(row.cells().len())) {
            row.push(cell, &Row::default());
        }
        rows.push(row.end(cols, *fill, continues, false));
    }
    for place in places.iter_mut() {
        let (line, offset) = origin.get(place.0).map_or((usize::MAX, 0), |&(line, start)| (line, start + place.1));
        // The last new row of that line that starts at or before the place; for one that waits
        // at a row's end, before it: where one row ends and the next starts is two places.
        let last =
            |strict: bool| starts.iter().rposition(|&(of, start)| of == line && start + usize::from(strict) <= offset);
        let row = last(place.2).or_else(|| last(false));
        let column = row.map_or(0, |row| offset - starts.get(row).map_or(0, |start| start.1));
        // Past its line's text a place is beside the text, as many columns on as it was (which
        // is said of it); right after the text of a full row it is the place that waits to wrap
        // (one past the last column).
        let beside = lines.get(line).is_some_and(|(text, ..)| offset > text.len());
        *place = (row.unwrap_or(0), column, beside);
    }
    (rows, grew, cut)
}

/// Decodes one valid non-ASCII UTF-8 scalar value from the start of `bytes` (RFC 3629).
fn decode_utf8(bytes: &[u8]) -> Option<(char, usize)> {
    match bytes {
        [b0 @ 0xc2..=0xdf, b1, ..] if b1 & 0xc0 == 0x80 => {
            char::from_u32((u32::from(b0 & 0x1f) << 6) | u32::from(b1 & 0x3f)).map(|c| (c, 2))
        }
        [b0 @ 0xe0..=0xef, b1, b2, ..] if (b1 & 0xc0 == 0x80) && (b2 & 0xc0 == 0x80) => {
            let cp = (u32::from(b0 & 0x0f) << 12) | (u32::from(b1 & 0x3f) << 6) | u32::from(b2 & 0x3f);
            (cp >= 0x800).then(|| char::from_u32(cp)).flatten().map(|c| (c, 3))
        }
        [b0 @ 0xf0..=0xf4, b1, b2, b3, ..] if (b1 & 0xc0 == 0x80) && (b2 & 0xc0 == 0x80) && (b3 & 0xc0 == 0x80) => {
            let cp = (u32::from(b0 & 0x07) << 18)
                | (u32::from(b1 & 0x3f) << 12)
                | (u32::from(b2 & 0x3f) << 6)
                | u32::from(b3 & 0x3f);
            (cp >= 0x10000).then(|| char::from_u32(cp)).flatten().map(|c| (c, 4))
        }
        _ => None,
    }
}

/// Captures the overwritten cell at `take_col` and repairs any wide characters cut at `span`
/// directly on `row`, skipping both when writing past the row's stored prefix `stored`.
fn overwrite_row(
    row: &mut Row,
    under: &mut String,
    span: core::ops::Range<usize>,
    take_col: usize,
    stored: usize,
    blank: Cell,
) -> Cell {
    if span.start >= stored {
        return Cell::DEFAULT;
    }
    let was = row.take(take_col, under);
    let right = row.cells().get(span.end).is_some_and(Cell::is_tail);
    let fill = if span.end + usize::from(right) < row.len() { blank.drawn() } else { blank };
    if span.start > 0 && row.cells().get(span.start).is_some_and(Cell::is_tail) {
        row.fill(span.start - 1..span.start, fill);
    }
    if right {
        row.fill(span.end..span.end + 1, fill);
    }
    was.filter(|was| !was.is_tail()).unwrap_or(blank)
}

/// A number its caller has bounded to a byte, as one (one larger would be the largest byte: none is).
fn byte<N: TryInto<u8>>(n: N) -> u8 {
    n.try_into().unwrap_or(u8::MAX)
}

/// Length of the leading printable-ASCII prefix (`0x20..=0x7e`), scanning 8 bytes at a time.
pub(crate) fn ascii_run(bytes: &[u8]) -> usize {
    if !matches!(bytes.first(), Some(b' '..=b'~')) {
        return 0;
    }
    if !matches!(bytes.get(1), Some(b' '..=b'~')) {
        return 1;
    }
    const HI: u64 = 0x8080_8080_8080_8080;
    let mut n = 0;
    for &arr in bytes.as_chunks::<8>().0 {
        let w = u64::from_ne_bytes(arr);
        if (w | w.wrapping_sub(0x2020_2020_2020_2020) | w.wrapping_add(0x0101_0101_0101_0101)) & HI != 0 {
            break;
        }
        n += 8;
    }
    n + bytes.get(n..).map_or(0, |tail| tail.iter().position(|b| !matches!(b, b' '..=b'~')).unwrap_or(tail.len()))
}

/// Moves `pos` by `n` forward (`forward`) or back, stopping at the margin unless already past it.
fn clamp_step(pos: usize, n: usize, forward: bool, (low, high): (usize, usize), max: usize) -> usize {
    if forward {
        pos.saturating_add(n).min(if pos <= high { high } else { max - 1 })
    } else {
        pos.saturating_sub(n).max(if pos >= low { low } else { 0 })
    }
}

/// Notes a refusal in `out`, once until the holder has taken it.
fn refuse(out: &mut Out, why: &'static str) {
    if !out.refused.contains(&why) {
        out.refused.push(why);
    }
}

/// `style` with DECCARA's change `op` (or, `reverse`, DECRARA's) as xterm makes it (ScrnMarkRectangle,
/// screen.c:2959): 0 is bold, underline, blink and inverse; 1, 4, 5, 7 and 8 (hidden, xterm's) set one, 22, 24, 25,
/// 27 and 28 reset it (DECCARA alone). Another changes nothing.
fn change(mut style: Style, op: u16, reverse: bool) -> Style {
    if reverse && op > 8 {
        return style;
    }
    let apply = |was: bool| if reverse { !was } else { op < 22 && op != 0 };
    for (set, bit, reset) in [(1, BOLD, 22), (7, REVERSE, 27), (8, HIDDEN, 28)] {
        if (op == 0 && bit != HIDDEN) || op == set || op == reset {
            style.flags = if apply(style.flags & bit != 0) { style.flags | bit } else { style.flags & !bit };
        }
    }
    if matches!(op, 0 | 4 | 24) {
        style.underline = apply(style.underline.is_some()).then(|| style.underline.unwrap_or(Underline::Single));
    }
    if matches!(op, 0 | 5 | 25) {
        style.blink = apply(style.blink.is_some()).then(|| style.blink.unwrap_or(Blink::Slow));
    }
    style
}

/// The DEC line-drawing set, for programs that draw boxes with `ESC ( 0`.
fn line_drawing(c: char) -> char {
    const SET: &str = "◆▒␉␌␍␊°±␤␋┘┐┌└┼⎺⎻─⎼⎽├┤┴┬│≤≥π≠£·";
    match c {
        '`'..='~' => SET.chars().nth(c as usize - '`' as usize).unwrap_or(c),
        '_' => ' ',
        _ => c,
    }
}
