//! Where one character ends and the next begins, and how many columns it
//! takes. A character here is what a reader calls one: a grapheme cluster,
//! cut exactly as Unicode's UAX #29 says (`Joiner`). Its width is one rule
//! (`width`): the columns of its characters added up, two at most. A
//! character adds two if it is East Asian wide or fullwidth or has emoji
//! presentation (but half a flag adds one), none if it is a mark, a joiner or the vowel or final
//! consonant of a Hangul syllable, one otherwise, "ambiguous" ones too; and
//! U+FE0F after an emoji makes the cluster two. What cannot start a
//! character on a screen (a control, a mark or a joiner with nothing before
//! it) has no width.
//!
//! The table is Unicode's, written out by `tools/unicode.py`: no data is read
//! when fux is built or run.

// What a table entry says of a character: its kind for cutting (the low four
// bits, in UAX #29's names), its part in an Indic conjunct, two flags, and
// above them the columns it adds to a cluster (in `COLUMN`s: none, one or two).
const KIND: u16 = 0xf;
const CR: u16 = 1;
const LF: u16 = 2;
const CONTROL: u16 = 3;
const EXTEND: u16 = 4;
const JOINER: u16 = 5;
const REGIONAL: u16 = 6;
const PREPEND: u16 = 7;
const SPACING: u16 = 8;
const L: u16 = 9;
const V: u16 = 10;
const T: u16 = 11;
const LV: u16 = 12;
const LVT: u16 = 13;
// The two bits of a conjunct's parts; both set is a mark inside one.
const CONJUNCT: u16 = 0x30;
const CONSONANT: u16 = 0x10;
const LINKER: u16 = 0x20;
const PICTURE: u16 = 0x40;
const EMOJI: u16 = 0x80;
const COLUMN: u16 = 0x100;

fn class(c: char) -> u16 {
    match c as u32 {
        0x0d => CR,
        0x0a => LF,
        0x00..0x20 | 0x7f => CONTROL,
        // The table starts after ASCII, whose only emoji are the keycaps' bases.
        0x23 | 0x2a | 0x30..0x3a => EMOJI | COLUMN,
        0x20..0x7f => COLUMN,
        // Hangul syllables: every twenty-eighth has no final consonant.
        c @ 0xac00..0xd7a4 => (2 * COLUMN) | if (c - 0xac00) % 28 == 0 { LV } else { LVT },
        c => RUNS.get(RUNS.partition_point(|&(start, _)| start <= c).wrapping_sub(1)).map_or(0, |&(_, class)| class),
    }
}

/// The multi-character grapheme cluster chain in progress (UAX #29 GB9c, GB11, GB12/13).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Chain {
    #[default]
    None,
    Picture,
    PictureJoined,
    Regional,
    Consonant,
    Linked,
}

/// What must be known of the characters so far to tell whether the next one
/// goes on with the same cluster.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Joiner {
    /// The class of the character before, and that there was one.
    before: Option<u16>,
    chain: Chain,
}

impl Joiner {
    /// Whether `c` belongs to the cluster of the characters given before it.
    pub fn joins(&mut self, c: char) -> bool {
        self.step(c).0
    }

    /// Advances the grapheme cluster state by `c`, returning `(joins_previous, single_char_width)`
    /// from one Unicode table lookup.
    pub(crate) fn step(&mut self, c: char) -> (bool, usize) {
        let class = class(c);
        let (kind, conjunct) = (class & KIND, class & CONJUNCT);
        let joins = self.before.is_some_and(|before| match (before & KIND, kind) {
            (CR, LF) => true,
            (CR | LF | CONTROL, _) | (_, CR | LF | CONTROL) => false,
            (L, L | V | LV | LVT) | (LV | V, V | T) | (LVT | T, T) => true,
            (_, EXTEND | JOINER | SPACING) | (PREPEND, _) => true,
            _ => match self.chain {
                Chain::Linked => conjunct == CONSONANT,
                Chain::PictureJoined => class & PICTURE != 0,
                Chain::Regional => kind == REGIONAL,
                Chain::None | Chain::Picture | Chain::Consonant => false,
            },
        });
        // First matching arm wins: PICTURE, REGIONAL, and CONSONANT starters are disjoint in `RUNS` and reset the chain.
        self.chain = match self.chain {
            _ if class & PICTURE != 0 => Chain::Picture,
            Chain::Regional if kind == REGIONAL => Chain::None,
            _ if kind == REGIONAL => Chain::Regional,
            _ if conjunct == CONSONANT => Chain::Consonant,
            Chain::Picture if kind == JOINER => Chain::PictureJoined,
            Chain::Picture if kind == EXTEND => Chain::Picture,
            Chain::Consonant if conjunct == LINKER => Chain::Linked,
            Chain::Consonant | Chain::Linked if conjunct != 0 => self.chain,
            _ => Chain::None,
        };
        self.before = Some(class);
        (joins, single_width(class))
    }

    /// Whether a printable ASCII byte (`0x20..=0x7e`) could join the previous character (only `PREPEND` does).
    pub(crate) fn joins_ascii(self) -> bool {
        self.before.is_some_and(|before| before & KIND == PREPEND)
    }

    /// Takes in the character `text`, printed after those given before: whether it would join them, and so is to be
    /// kept apart from them (it then begins anew).
    pub fn apart(&mut self, text: &str) -> bool {
        let apart = text.chars().next().is_some_and(|first| self.joins(first));
        let mut chars = text.chars();
        if apart {
            *self = Joiner::default();
        } else {
            chars.next();
        }
        chars.for_each(|c| _ = self.joins(c));
        apart
    }
}

/// The columns a character of this class adds to its cluster: `tools/unicode.py` has the rule.
fn columns(class: u16) -> usize {
    usize::from(class / COLUMN)
}

/// Display width of a standalone character of `class` (0 for controls and zero-width extenders/joiners).
fn single_width(class: u16) -> usize {
    if matches!(class & KIND, CR | LF | CONTROL) || (matches!(class & KIND, EXTEND | JOINER) && columns(class) == 0) {
        0
    } else {
        columns(class).clamp(1, 2)
    }
}

/// The columns of a cluster: those of its characters added up, two at most, and two if U+FE0F
/// asks an emoji for its picture. None if it starts with what cannot start one on a screen.
pub fn width(cluster: &str) -> usize {
    // (One ASCII character that is no control is one column, as the table says: asked for every
    // character printed, it is not looked up.)
    if let [b' '..=b'~'] = cluster.as_bytes() {
        return 1;
    }
    let mut rest = cluster.chars();
    let Some(first) = rest.next().map(class) else { return 0 };
    if single_width(first) == 0 {
        0
    } else if first & EMOJI != 0 && rest.clone().any(|c| c == '\u{fe0f}') {
        2
    } else {
        rest.fold(columns(first), |sum, c| sum + columns(class(c))).clamp(1, 2)
    }
}

/// Whether every terminal gives the cluster the same columns: one character, and no emoji
/// (new ones are wide here before they are wide in the terminal outside).
pub fn plain(cluster: &str) -> bool {
    let mut chars = cluster.chars();
    chars.next().is_none_or(|first| class(first) & (EMOJI | PICTURE) == 0) && chars.next().is_none()
}

/// The most columns the same characters take in a terminal that does not
/// join what is joined here: all of them added up, half a flag as the two
/// that some give it.
pub fn spread(cluster: &str) -> usize {
    let most = |class: u16| if class & KIND == REGIONAL { 2 } else { columns(class) };
    cluster.chars().map(|c| most(class(c))).sum()
}

// A table written by tools/unicode.py from Unicode 17.0.0: where a run of characters of one kind starts, and the kind.
#[rustfmt::skip]
const RUNS: [(u32, u16); 1535] = [
    (0x80, 3), (0xa0, 256), (0xa9, 448), (0xaa, 256), (0xad, 3), (0xae, 448), (0xaf, 256), (0x300, 52),
    (0x370, 256), (0x483, 52), (0x48a, 256), (0x591, 52), (0x5be, 256), (0x5bf, 52), (0x5c0, 256), (0x5c1, 52),
    (0x5c3, 256), (0x5c4, 52), (0x5c6, 256), (0x5c7, 52), (0x5c8, 256), (0x600, 263), (0x606, 256), (0x610, 52),
    (0x61b, 256), (0x61c, 3), (0x61d, 256), (0x64b, 52), (0x660, 256), (0x670, 52), (0x671, 256), (0x6d6, 52),
    (0x6dd, 263), (0x6de, 256), (0x6df, 52), (0x6e5, 256), (0x6e7, 52), (0x6e9, 256), (0x6ea, 52), (0x6ee, 256),
    (0x70f, 263), (0x710, 256), (0x711, 52), (0x712, 256), (0x730, 52), (0x74b, 256), (0x7a6, 52), (0x7b1, 256),
    (0x7eb, 52), (0x7f4, 256), (0x7fd, 52), (0x7fe, 256), (0x816, 52), (0x81a, 256), (0x81b, 52), (0x824, 256),
    (0x825, 52), (0x828, 256), (0x829, 52), (0x82e, 256), (0x859, 52), (0x85c, 256), (0x890, 263), (0x892, 256),
    (0x897, 52), (0x8a0, 256), (0x8ca, 52), (0x8e2, 263), (0x8e3, 52), (0x903, 264), (0x904, 256), (0x915, 272),
    (0x93a, 52), (0x93b, 264), (0x93c, 52), (0x93d, 256), (0x93e, 264), (0x941, 52), (0x949, 264), (0x94d, 36),
    (0x94e, 264), (0x950, 256), (0x951, 52), (0x958, 272), (0x960, 256), (0x962, 52), (0x964, 256), (0x978, 272),
    (0x980, 256), (0x981, 52), (0x982, 264), (0x984, 256), (0x995, 272), (0x9a9, 256), (0x9aa, 272), (0x9b1, 256),
    (0x9b2, 272), (0x9b3, 256), (0x9b6, 272), (0x9ba, 256), (0x9bc, 52), (0x9bd, 256), (0x9be, 308), (0x9bf, 264),
    (0x9c1, 52), (0x9c5, 256), (0x9c7, 264), (0x9c9, 256), (0x9cb, 264), (0x9cd, 36), (0x9ce, 256), (0x9d7, 308),
    (0x9d8, 256), (0x9dc, 272), (0x9de, 256), (0x9df, 272), (0x9e0, 256), (0x9e2, 52), (0x9e4, 256), (0x9f0, 272),
    (0x9f2, 256), (0x9fe, 52), (0x9ff, 256), (0xa01, 52), (0xa03, 264), (0xa04, 256), (0xa3c, 52), (0xa3d, 256),
    (0xa3e, 264), (0xa41, 52), (0xa43, 256), (0xa47, 52), (0xa49, 256), (0xa4b, 52), (0xa4e, 256), (0xa51, 52),
    (0xa52, 256), (0xa70, 52), (0xa72, 256), (0xa75, 52), (0xa76, 256), (0xa81, 52), (0xa83, 264), (0xa84, 256),
    (0xa95, 272), (0xaa9, 256), (0xaaa, 272), (0xab1, 256), (0xab2, 272), (0xab4, 256), (0xab5, 272), (0xaba, 256),
    (0xabc, 52), (0xabd, 256), (0xabe, 264), (0xac1, 52), (0xac6, 256), (0xac7, 52), (0xac9, 264), (0xaca, 256),
    (0xacb, 264), (0xacd, 36), (0xace, 256), (0xae2, 52), (0xae4, 256), (0xaf9, 272), (0xafa, 52), (0xb00, 256),
    (0xb01, 52), (0xb02, 264), (0xb04, 256), (0xb15, 272), (0xb29, 256), (0xb2a, 272), (0xb31, 256), (0xb32, 272),
    (0xb34, 256), (0xb35, 272), (0xb3a, 256), (0xb3c, 52), (0xb3d, 256), (0xb3e, 308), (0xb3f, 52), (0xb40, 264),
    (0xb41, 52), (0xb45, 256), (0xb47, 264), (0xb49, 256), (0xb4b, 264), (0xb4d, 36), (0xb4e, 256), (0xb55, 52),
    (0xb57, 308), (0xb58, 256), (0xb5c, 272), (0xb5e, 256), (0xb5f, 272), (0xb60, 256), (0xb62, 52), (0xb64, 256),
    (0xb71, 272), (0xb72, 256), (0xb82, 52), (0xb83, 256), (0xbbe, 308), (0xbbf, 264), (0xbc0, 52), (0xbc1, 264),
    (0xbc3, 256), (0xbc6, 264), (0xbc9, 256), (0xbca, 264), (0xbcd, 52), (0xbce, 256), (0xbd7, 308), (0xbd8, 256),
    (0xc00, 52), (0xc01, 264), (0xc04, 52), (0xc05, 256), (0xc15, 272), (0xc29, 256), (0xc2a, 272), (0xc3a, 256),
    (0xc3c, 52), (0xc3d, 256), (0xc3e, 52), (0xc41, 264), (0xc45, 256), (0xc46, 52), (0xc49, 256), (0xc4a, 52),
    (0xc4d, 36), (0xc4e, 256), (0xc55, 52), (0xc57, 256), (0xc58, 272), (0xc5b, 256), (0xc62, 52), (0xc64, 256),
    (0xc81, 52), (0xc82, 264), (0xc84, 256), (0xcbc, 52), (0xcbd, 256), (0xcbe, 264), (0xcbf, 52), (0xcc0, 308),
    (0xcc1, 264), (0xcc2, 308), (0xcc3, 264), (0xcc5, 256), (0xcc6, 52), (0xcc7, 308), (0xcc9, 256), (0xcca, 308),
    (0xccc, 52), (0xcce, 256), (0xcd5, 308), (0xcd7, 256), (0xce2, 52), (0xce4, 256), (0xcf3, 264), (0xcf4, 256),
    (0xd00, 52), (0xd02, 264), (0xd04, 256), (0xd15, 272), (0xd3b, 52), (0xd3d, 256), (0xd3e, 308), (0xd3f, 264),
    (0xd41, 52), (0xd45, 256), (0xd46, 264), (0xd49, 256), (0xd4a, 264), (0xd4d, 36), (0xd4e, 263), (0xd4f, 256),
    (0xd57, 308), (0xd58, 256), (0xd62, 52), (0xd64, 256), (0xd81, 52), (0xd82, 264), (0xd84, 256), (0xdca, 52),
    (0xdcb, 256), (0xdcf, 308), (0xdd0, 264), (0xdd2, 52), (0xdd5, 256), (0xdd6, 52), (0xdd7, 256), (0xdd8, 264),
    (0xddf, 308), (0xde0, 256), (0xdf2, 264), (0xdf4, 256), (0xe31, 52), (0xe32, 256), (0xe33, 264), (0xe34, 52),
    (0xe3b, 256), (0xe47, 52), (0xe4f, 256), (0xeb1, 52), (0xeb2, 256), (0xeb3, 264), (0xeb4, 52), (0xebd, 256),
    (0xec8, 52), (0xecf, 256), (0xf18, 52), (0xf1a, 256), (0xf35, 52), (0xf36, 256), (0xf37, 52), (0xf38, 256),
    (0xf39, 52), (0xf3a, 256), (0xf3e, 264), (0xf40, 256), (0xf71, 52), (0xf7f, 264), (0xf80, 52), (0xf85, 256),
    (0xf86, 52), (0xf88, 256), (0xf8d, 52), (0xf98, 256), (0xf99, 52), (0xfbd, 256), (0xfc6, 52), (0xfc7, 256),
    (0x1000, 272), (0x102b, 256), (0x102d, 52), (0x1031, 264), (0x1032, 52), (0x1038, 256), (0x1039, 36), (0x103a, 52),
    (0x103b, 264), (0x103d, 52), (0x103f, 272), (0x1040, 256), (0x1050, 272), (0x1056, 264), (0x1058, 52), (0x105a, 272),
    (0x105e, 52), (0x1061, 272), (0x1062, 256), (0x1065, 272), (0x1067, 256), (0x106e, 272), (0x1071, 52), (0x1075, 272),
    (0x1082, 52), (0x1083, 256), (0x1084, 264), (0x1085, 52), (0x1087, 256), (0x108d, 52), (0x108e, 272), (0x108f, 256),
    (0x109d, 52), (0x109e, 256), (0x1100, 521), (0x1160, 10), (0x11a8, 11), (0x1200, 256), (0x135d, 52), (0x1360, 256),
    (0x1712, 52), (0x1715, 308), (0x1716, 256), (0x1732, 52), (0x1734, 308), (0x1735, 256), (0x1752, 52), (0x1754, 256),
    (0x1772, 52), (0x1774, 256), (0x1780, 272), (0x17b4, 52), (0x17b6, 264), (0x17b7, 52), (0x17be, 264), (0x17c6, 52),
    (0x17c7, 264), (0x17c9, 52), (0x17d2, 36), (0x17d3, 52), (0x17d4, 256), (0x17dd, 52), (0x17de, 256), (0x180b, 52),
    (0x180e, 3), (0x180f, 52), (0x1810, 256), (0x1885, 52), (0x1887, 256), (0x18a9, 52), (0x18aa, 256), (0x1920, 52),
    (0x1923, 264), (0x1927, 52), (0x1929, 264), (0x192c, 256), (0x1930, 264), (0x1932, 52), (0x1933, 264), (0x1939, 52),
    (0x193c, 256), (0x1a17, 52), (0x1a19, 264), (0x1a1b, 52), (0x1a1c, 256), (0x1a20, 272), (0x1a55, 264), (0x1a56, 52),
    (0x1a57, 264), (0x1a58, 52), (0x1a5f, 256), (0x1a60, 36), (0x1a61, 256), (0x1a62, 52), (0x1a63, 256), (0x1a65, 52),
    (0x1a6d, 264), (0x1a73, 52), (0x1a7d, 256), (0x1a7f, 52), (0x1a80, 256), (0x1ab0, 52), (0x1ade, 256), (0x1ae0, 52),
    (0x1aec, 256), (0x1b00, 52), (0x1b04, 264), (0x1b05, 256), (0x1b0b, 272), (0x1b0d, 256), (0x1b13, 272), (0x1b34, 52),
    (0x1b35, 308), (0x1b36, 52), (0x1b3b, 308), (0x1b3c, 52), (0x1b3d, 308), (0x1b3e, 264), (0x1b42, 52), (0x1b43, 308),
    (0x1b44, 292), (0x1b45, 272), (0x1b4d, 256), (0x1b6b, 52), (0x1b74, 256), (0x1b80, 52), (0x1b82, 264), (0x1b83, 272),
    (0x1ba1, 264), (0x1ba2, 52), (0x1ba6, 264), (0x1ba8, 52), (0x1baa, 308), (0x1bab, 36), (0x1bac, 52), (0x1bae, 272),
    (0x1bb0, 256), (0x1bbb, 272), (0x1bbe, 256), (0x1be6, 52), (0x1be7, 264), (0x1be8, 52), (0x1bea, 264), (0x1bed, 52),
    (0x1bee, 264), (0x1bef, 52), (0x1bf2, 308), (0x1bf4, 256), (0x1c24, 264), (0x1c2c, 52), (0x1c34, 264), (0x1c36, 52),
    (0x1c38, 256), (0x1cd0, 52), (0x1cd3, 256), (0x1cd4, 52), (0x1ce1, 264), (0x1ce2, 52), (0x1ce9, 256), (0x1ced, 52),
    (0x1cee, 256), (0x1cf4, 52), (0x1cf5, 256), (0x1cf7, 264), (0x1cf8, 52), (0x1cfa, 256), (0x1dc0, 52), (0x1e00, 256),
    (0x200b, 3), (0x200c, 4), (0x200d, 53), (0x200e, 3), (0x2010, 256), (0x2028, 3), (0x202f, 256), (0x203c, 448),
    (0x203d, 256), (0x2049, 448), (0x204a, 256), (0x2060, 3), (0x2070, 256), (0x20d0, 52), (0x20f1, 256), (0x2122, 448),
    (0x2123, 256), (0x2139, 448), (0x213a, 256), (0x2194, 448), (0x219a, 256), (0x21a9, 448), (0x21ab, 256), (0x231a, 704),
    (0x231c, 256), (0x2328, 448), (0x2329, 512), (0x232b, 256), (0x23cf, 448), (0x23d0, 256), (0x23e9, 704), (0x23ed, 448),
    (0x23f0, 704), (0x23f1, 448), (0x23f3, 704), (0x23f4, 256), (0x23f8, 448), (0x23fb, 256), (0x24c2, 448), (0x24c3, 256),
    (0x25aa, 448), (0x25ac, 256), (0x25b6, 448), (0x25b7, 256), (0x25c0, 448), (0x25c1, 256), (0x25fb, 448), (0x25fd, 704),
    (0x25ff, 256), (0x2600, 448), (0x2605, 256), (0x260e, 448), (0x260f, 256), (0x2611, 448), (0x2612, 256), (0x2614, 704),
    (0x2616, 256), (0x2618, 448), (0x2619, 256), (0x261d, 448), (0x261e, 256), (0x2620, 448), (0x2621, 256), (0x2622, 448),
    (0x2624, 256), (0x2626, 448), (0x2627, 256), (0x262a, 448), (0x262b, 256), (0x262e, 448), (0x2630, 512), (0x2638, 448),
    (0x263b, 256), (0x2640, 448), (0x2641, 256), (0x2642, 448), (0x2643, 256), (0x2648, 704), (0x2654, 256), (0x265f, 448),
    (0x2661, 256), (0x2663, 448), (0x2664, 256), (0x2665, 448), (0x2667, 256), (0x2668, 448), (0x2669, 256), (0x267b, 448),
    (0x267c, 256), (0x267e, 448), (0x267f, 704), (0x2680, 256), (0x268a, 512), (0x2690, 256), (0x2692, 448), (0x2693, 704),
    (0x2694, 448), (0x2698, 256), (0x2699, 448), (0x269a, 256), (0x269b, 448), (0x269d, 256), (0x26a0, 448), (0x26a1, 704),
    (0x26a2, 256), (0x26a7, 448), (0x26a8, 256), (0x26aa, 704), (0x26ac, 256), (0x26b0, 448), (0x26b2, 256), (0x26bd, 704),
    (0x26bf, 256), (0x26c4, 704), (0x26c6, 256), (0x26c8, 448), (0x26c9, 256), (0x26ce, 704), (0x26cf, 448), (0x26d0, 256),
    (0x26d1, 448), (0x26d2, 256), (0x26d3, 448), (0x26d4, 704), (0x26d5, 256), (0x26e9, 448), (0x26ea, 704), (0x26eb, 256),
    (0x26f0, 448), (0x26f2, 704), (0x26f4, 448), (0x26f5, 704), (0x26f6, 256), (0x26f7, 448), (0x26fa, 704), (0x26fb, 256),
    (0x26fd, 704), (0x26fe, 256), (0x2702, 448), (0x2703, 256), (0x2705, 704), (0x2706, 256), (0x2708, 448), (0x270a, 704),
    (0x270c, 448), (0x270e, 256), (0x270f, 448), (0x2710, 256), (0x2712, 448), (0x2713, 256), (0x2714, 448), (0x2715, 256),
    (0x2716, 448), (0x2717, 256), (0x271d, 448), (0x271e, 256), (0x2721, 448), (0x2722, 256), (0x2728, 704), (0x2729, 256),
    (0x2733, 448), (0x2735, 256), (0x2744, 448), (0x2745, 256), (0x2747, 448), (0x2748, 256), (0x274c, 704), (0x274d, 256),
    (0x274e, 704), (0x274f, 256), (0x2753, 704), (0x2756, 256), (0x2757, 704), (0x2758, 256), (0x2763, 448), (0x2765, 256),
    (0x2795, 704), (0x2798, 256), (0x27a1, 448), (0x27a2, 256), (0x27b0, 704), (0x27b1, 256), (0x27bf, 704), (0x27c0, 256),
    (0x2934, 448), (0x2936, 256), (0x2b05, 448), (0x2b08, 256), (0x2b1b, 704), (0x2b1d, 256), (0x2b50, 704), (0x2b51, 256),
    (0x2b55, 704), (0x2b56, 256), (0x2cef, 52), (0x2cf2, 256), (0x2d7f, 52), (0x2d80, 256), (0x2de0, 52), (0x2e00, 256),
    (0x2e80, 512), (0x2e9a, 256), (0x2e9b, 512), (0x2ef4, 256), (0x2f00, 512), (0x2fd6, 256), (0x2ff0, 512), (0x302a, 52),
    (0x302e, 564), (0x3030, 704), (0x3031, 512), (0x303d, 704), (0x303e, 512), (0x303f, 256), (0x3041, 512), (0x3097, 256),
    (0x3099, 52), (0x309b, 512), (0x3100, 256), (0x3105, 512), (0x3130, 256), (0x3131, 512), (0x318f, 256), (0x3190, 512),
    (0x31e6, 256), (0x31ef, 512), (0x321f, 256), (0x3220, 512), (0x3248, 256), (0x3250, 512), (0x3297, 704), (0x3298, 512),
    (0x3299, 704), (0x329a, 512), (0xa48d, 256), (0xa490, 512), (0xa4c7, 256), (0xa66f, 52), (0xa673, 256), (0xa674, 52),
    (0xa67e, 256), (0xa69e, 52), (0xa6a0, 256), (0xa6f0, 52), (0xa6f2, 256), (0xa802, 52), (0xa803, 256), (0xa806, 52),
    (0xa807, 256), (0xa80b, 52), (0xa80c, 256), (0xa823, 264), (0xa825, 52), (0xa827, 264), (0xa828, 256), (0xa82c, 52),
    (0xa82d, 256), (0xa880, 264), (0xa882, 256), (0xa8b4, 264), (0xa8c4, 52), (0xa8c6, 256), (0xa8e0, 52), (0xa8f2, 256),
    (0xa8ff, 52), (0xa900, 256), (0xa926, 52), (0xa92e, 256), (0xa947, 52), (0xa952, 264), (0xa953, 308), (0xa954, 256),
    (0xa960, 521), (0xa97d, 256), (0xa980, 52), (0xa983, 264), (0xa984, 256), (0xa989, 272), (0xa98c, 256), (0xa98f, 272),
    (0xa9b3, 52), (0xa9b4, 264), (0xa9b6, 52), (0xa9ba, 264), (0xa9bc, 52), (0xa9be, 264), (0xa9c0, 292), (0xa9c1, 256),
    (0xa9e0, 272), (0xa9e5, 52), (0xa9e6, 256), (0xa9e7, 272), (0xa9f0, 256), (0xa9fa, 272), (0xa9ff, 256), (0xaa29, 52),
    (0xaa2f, 264), (0xaa31, 52), (0xaa33, 264), (0xaa35, 52), (0xaa37, 256), (0xaa43, 52), (0xaa44, 256), (0xaa4c, 52),
    (0xaa4d, 264), (0xaa4e, 256), (0xaa60, 272), (0xaa70, 256), (0xaa71, 272), (0xaa74, 256), (0xaa7a, 272), (0xaa7b, 256),
    (0xaa7c, 52), (0xaa7d, 256), (0xaa7e, 272), (0xaa80, 256), (0xaab0, 52), (0xaab1, 256), (0xaab2, 52), (0xaab5, 256),
    (0xaab7, 52), (0xaab9, 256), (0xaabe, 52), (0xaac0, 256), (0xaac1, 52), (0xaac2, 256), (0xaae0, 272), (0xaaeb, 264),
    (0xaaec, 52), (0xaaee, 264), (0xaaf0, 256), (0xaaf5, 264), (0xaaf6, 36), (0xaaf7, 256), (0xabc0, 272), (0xabdb, 256),
    (0xabe3, 264), (0xabe5, 52), (0xabe6, 264), (0xabe8, 52), (0xabe9, 264), (0xabeb, 256), (0xabec, 264), (0xabed, 52),
    (0xabee, 256), (0xd7b0, 10), (0xd7c7, 256), (0xd7cb, 11), (0xd7fc, 256), (0xf900, 512), (0xfb00, 256), (0xfb1e, 52),
    (0xfb1f, 256), (0xfe00, 52), (0xfe10, 512), (0xfe1a, 256), (0xfe20, 52), (0xfe30, 512), (0xfe53, 256), (0xfe54, 512),
    (0xfe67, 256), (0xfe68, 512), (0xfe6c, 256), (0xfeff, 3), (0xff00, 256), (0xff01, 512), (0xff61, 256), (0xff9e, 308),
    (0xffa0, 256), (0xffe0, 512), (0xffe7, 256), (0xfff0, 3), (0xfffc, 256), (0x101fd, 52), (0x101fe, 256), (0x102e0, 52),
    (0x102e1, 256), (0x10376, 52), (0x1037b, 256), (0x10a00, 272), (0x10a01, 52), (0x10a04, 256), (0x10a05, 52), (0x10a07, 256),
    (0x10a0c, 52), (0x10a10, 272), (0x10a14, 256), (0x10a15, 272), (0x10a18, 256), (0x10a19, 272), (0x10a36, 256), (0x10a38, 52),
    (0x10a3b, 256), (0x10a3f, 36), (0x10a40, 256), (0x10ae5, 52), (0x10ae7, 256), (0x10d24, 52), (0x10d28, 256), (0x10d69, 52),
    (0x10d6e, 256), (0x10eab, 52), (0x10ead, 256), (0x10efa, 52), (0x10f00, 256), (0x10f46, 52), (0x10f51, 256), (0x10f82, 52),
    (0x10f86, 256), (0x11000, 264), (0x11001, 52), (0x11002, 264), (0x11003, 256), (0x11038, 52), (0x11047, 256), (0x11070, 52),
    (0x11071, 256), (0x11073, 52), (0x11075, 256), (0x1107f, 52), (0x11082, 264), (0x11083, 256), (0x110b0, 264), (0x110b3, 52),
    (0x110b7, 264), (0x110b9, 52), (0x110bb, 256), (0x110bd, 263), (0x110be, 256), (0x110c2, 52), (0x110c3, 256), (0x110cd, 263),
    (0x110ce, 256), (0x11100, 52), (0x11103, 272), (0x11127, 52), (0x1112c, 264), (0x1112d, 52), (0x11133, 36), (0x11134, 52),
    (0x11135, 256), (0x11144, 272), (0x11145, 264), (0x11147, 272), (0x11148, 256), (0x11173, 52), (0x11174, 256), (0x11180, 52),
    (0x11182, 264), (0x11183, 256), (0x111b3, 264), (0x111b6, 52), (0x111bf, 264), (0x111c0, 308), (0x111c1, 256), (0x111c2, 263),
    (0x111c4, 256), (0x111c9, 52), (0x111cd, 256), (0x111ce, 264), (0x111cf, 52), (0x111d0, 256), (0x1122c, 264), (0x1122f, 52),
    (0x11232, 264), (0x11234, 52), (0x11235, 308), (0x11236, 52), (0x11238, 256), (0x1123e, 52), (0x1123f, 256), (0x11241, 52),
    (0x11242, 256), (0x112df, 52), (0x112e0, 264), (0x112e3, 52), (0x112eb, 256), (0x11300, 52), (0x11302, 264), (0x11304, 256),
    (0x1133b, 52), (0x1133d, 256), (0x1133e, 308), (0x1133f, 264), (0x11340, 52), (0x11341, 264), (0x11345, 256), (0x11347, 264),
    (0x11349, 256), (0x1134b, 264), (0x1134d, 308), (0x1134e, 256), (0x11357, 308), (0x11358, 256), (0x11362, 264), (0x11364, 256),
    (0x11366, 52), (0x1136d, 256), (0x11370, 52), (0x11375, 256), (0x11380, 272), (0x1138a, 256), (0x1138b, 272), (0x1138c, 256),
    (0x1138e, 272), (0x1138f, 256), (0x11390, 272), (0x113b6, 256), (0x113b8, 308), (0x113b9, 264), (0x113bb, 52), (0x113c1, 256),
    (0x113c2, 308), (0x113c3, 256), (0x113c5, 308), (0x113c6, 256), (0x113c7, 308), (0x113ca, 264), (0x113cb, 256), (0x113cc, 264),
    (0x113ce, 52), (0x113cf, 308), (0x113d0, 36), (0x113d1, 263), (0x113d2, 52), (0x113d3, 256), (0x113e1, 52), (0x113e3, 256),
    (0x11435, 264), (0x11438, 52), (0x11440, 264), (0x11442, 52), (0x11445, 264), (0x11446, 52), (0x11447, 256), (0x1145e, 52),
    (0x1145f, 256), (0x114b0, 308), (0x114b1, 264), (0x114b3, 52), (0x114b9, 264), (0x114ba, 52), (0x114bb, 264), (0x114bd, 308),
    (0x114be, 264), (0x114bf, 52), (0x114c1, 264), (0x114c2, 52), (0x114c4, 256), (0x115af, 308), (0x115b0, 264), (0x115b2, 52),
    (0x115b6, 256), (0x115b8, 264), (0x115bc, 52), (0x115be, 264), (0x115bf, 52), (0x115c1, 256), (0x115dc, 52), (0x115de, 256),
    (0x11630, 264), (0x11633, 52), (0x1163b, 264), (0x1163d, 52), (0x1163e, 264), (0x1163f, 52), (0x11641, 256), (0x116ab, 52),
    (0x116ac, 264), (0x116ad, 52), (0x116ae, 264), (0x116b0, 52), (0x116b6, 308), (0x116b7, 52), (0x116b8, 256), (0x1171d, 52),
    (0x1171e, 264), (0x1171f, 52), (0x11720, 256), (0x11722, 52), (0x11726, 264), (0x11727, 52), (0x1172c, 256), (0x1182c, 264),
    (0x1182f, 52), (0x11838, 264), (0x11839, 52), (0x1183b, 256), (0x11900, 272), (0x11907, 256), (0x11909, 272), (0x1190a, 256),
    (0x1190c, 272), (0x11914, 256), (0x11915, 272), (0x11917, 256), (0x11918, 272), (0x11930, 308), (0x11931, 264), (0x11936, 256),
    (0x11937, 264), (0x11939, 256), (0x1193b, 52), (0x1193d, 308), (0x1193e, 36), (0x1193f, 263), (0x11940, 264), (0x11941, 263),
    (0x11942, 264), (0x11943, 52), (0x11944, 256), (0x119d1, 264), (0x119d4, 52), (0x119d8, 256), (0x119da, 52), (0x119dc, 264),
    (0x119e0, 52), (0x119e1, 256), (0x119e4, 264), (0x119e5, 256), (0x11a00, 272), (0x11a01, 52), (0x11a0b, 272), (0x11a33, 52),
    (0x11a39, 264), (0x11a3a, 256), (0x11a3b, 52), (0x11a3f, 256), (0x11a47, 36), (0x11a48, 256), (0x11a50, 272), (0x11a51, 52),
    (0x11a57, 264), (0x11a59, 52), (0x11a5c, 272), (0x11a84, 263), (0x11a8a, 52), (0x11a97, 264), (0x11a98, 52), (0x11a99, 36),
    (0x11a9a, 256), (0x11b60, 52), (0x11b61, 264), (0x11b62, 52), (0x11b65, 264), (0x11b66, 52), (0x11b67, 264), (0x11b68, 256),
    (0x11c2f, 264), (0x11c30, 52), (0x11c37, 256), (0x11c38, 52), (0x11c3e, 264), (0x11c3f, 52), (0x11c40, 256), (0x11c92, 52),
    (0x11ca8, 256), (0x11ca9, 264), (0x11caa, 52), (0x11cb1, 264), (0x11cb2, 52), (0x11cb4, 264), (0x11cb5, 52), (0x11cb7, 256),
    (0x11d31, 52), (0x11d37, 256), (0x11d3a, 52), (0x11d3b, 256), (0x11d3c, 52), (0x11d3e, 256), (0x11d3f, 52), (0x11d46, 263),
    (0x11d47, 52), (0x11d48, 256), (0x11d8a, 264), (0x11d8f, 256), (0x11d90, 52), (0x11d92, 256), (0x11d93, 264), (0x11d95, 52),
    (0x11d96, 264), (0x11d97, 52), (0x11d98, 256), (0x11ef3, 52), (0x11ef5, 264), (0x11ef7, 256), (0x11f00, 52), (0x11f02, 263),
    (0x11f03, 264), (0x11f04, 272), (0x11f11, 256), (0x11f12, 272), (0x11f34, 264), (0x11f36, 52), (0x11f3b, 256), (0x11f3e, 264),
    (0x11f40, 52), (0x11f41, 308), (0x11f42, 36), (0x11f43, 256), (0x11f5a, 52), (0x11f5b, 256), (0x13430, 3), (0x13440, 52),
    (0x13441, 256), (0x13447, 52), (0x13456, 256), (0x1611e, 52), (0x1612a, 264), (0x1612d, 52), (0x16130, 256), (0x16af0, 52),
    (0x16af5, 256), (0x16b30, 52), (0x16b37, 256), (0x16d63, 10), (0x16d64, 256), (0x16d67, 10), (0x16d6b, 256), (0x16f4f, 52),
    (0x16f50, 256), (0x16f51, 264), (0x16f88, 256), (0x16f8f, 52), (0x16f93, 256), (0x16fe0, 512), (0x16fe4, 52), (0x16fe5, 256),
    (0x16ff0, 564), (0x16ff2, 512), (0x16ff7, 256), (0x17000, 512), (0x18cd6, 256), (0x18cff, 512), (0x18d1f, 256), (0x18d80, 512),
    (0x18df3, 256), (0x1aff0, 512), (0x1aff4, 256), (0x1aff5, 512), (0x1affc, 256), (0x1affd, 512), (0x1afff, 256), (0x1b000, 512),
    (0x1b123, 256), (0x1b132, 512), (0x1b133, 256), (0x1b150, 512), (0x1b153, 256), (0x1b155, 512), (0x1b156, 256), (0x1b164, 512),
    (0x1b168, 256), (0x1b170, 512), (0x1b2fc, 256), (0x1bc9d, 52), (0x1bc9f, 256), (0x1bca0, 3), (0x1bca4, 256), (0x1cf00, 52),
    (0x1cf2e, 256), (0x1cf30, 52), (0x1cf47, 256), (0x1d165, 308), (0x1d167, 52), (0x1d16a, 256), (0x1d16d, 308), (0x1d173, 3),
    (0x1d17b, 52), (0x1d183, 256), (0x1d185, 52), (0x1d18c, 256), (0x1d1aa, 52), (0x1d1ae, 256), (0x1d242, 52), (0x1d245, 256),
    (0x1d300, 512), (0x1d357, 256), (0x1d360, 512), (0x1d377, 256), (0x1da00, 52), (0x1da37, 256), (0x1da3b, 52), (0x1da6d, 256),
    (0x1da75, 52), (0x1da76, 256), (0x1da84, 52), (0x1da85, 256), (0x1da9b, 52), (0x1daa0, 256), (0x1daa1, 52), (0x1dab0, 256),
    (0x1e000, 52), (0x1e007, 256), (0x1e008, 52), (0x1e019, 256), (0x1e01b, 52), (0x1e022, 256), (0x1e023, 52), (0x1e025, 256),
    (0x1e026, 52), (0x1e02b, 256), (0x1e08f, 52), (0x1e090, 256), (0x1e130, 52), (0x1e137, 256), (0x1e2ae, 52), (0x1e2af, 256),
    (0x1e2ec, 52), (0x1e2f0, 256), (0x1e4ec, 52), (0x1e4f0, 256), (0x1e5ee, 52), (0x1e5f0, 256), (0x1e6e3, 52), (0x1e6e4, 256),
    (0x1e6e6, 52), (0x1e6e7, 256), (0x1e6ee, 52), (0x1e6f0, 256), (0x1e6f5, 52), (0x1e6f6, 256), (0x1e8d0, 52), (0x1e8d7, 256),
    (0x1e944, 52), (0x1e94b, 256), (0x1f004, 704), (0x1f005, 256), (0x1f02c, 320), (0x1f030, 256), (0x1f094, 320), (0x1f0a0, 256),
    (0x1f0af, 320), (0x1f0b1, 256), (0x1f0c0, 320), (0x1f0c1, 256), (0x1f0cf, 704), (0x1f0d0, 320), (0x1f0d1, 256), (0x1f0f6, 320),
    (0x1f100, 256), (0x1f170, 448), (0x1f172, 256), (0x1f17e, 448), (0x1f180, 256), (0x1f18e, 704), (0x1f18f, 256), (0x1f191, 704),
    (0x1f19b, 256), (0x1f1ae, 320), (0x1f1e6, 390), (0x1f200, 512), (0x1f201, 704), (0x1f203, 320), (0x1f210, 512), (0x1f21a, 704),
    (0x1f21b, 512), (0x1f22f, 704), (0x1f230, 512), (0x1f232, 704), (0x1f23b, 512), (0x1f23c, 320), (0x1f240, 512), (0x1f249, 320),
    (0x1f250, 704), (0x1f252, 320), (0x1f260, 512), (0x1f266, 320), (0x1f300, 704), (0x1f321, 448), (0x1f322, 256), (0x1f324, 448),
    (0x1f32d, 704), (0x1f336, 448), (0x1f337, 704), (0x1f37d, 448), (0x1f37e, 704), (0x1f394, 256), (0x1f396, 448), (0x1f398, 256),
    (0x1f399, 448), (0x1f39c, 256), (0x1f39e, 448), (0x1f3a0, 704), (0x1f3cb, 448), (0x1f3cf, 704), (0x1f3d4, 448), (0x1f3e0, 704),
    (0x1f3f1, 256), (0x1f3f3, 448), (0x1f3f4, 704), (0x1f3f5, 448), (0x1f3f6, 256), (0x1f3f7, 448), (0x1f3f8, 704), (0x1f3fb, 692),
    (0x1f400, 704), (0x1f43f, 448), (0x1f440, 704), (0x1f441, 448), (0x1f442, 704), (0x1f4fd, 448), (0x1f4fe, 256), (0x1f4ff, 704),
    (0x1f53e, 256), (0x1f549, 448), (0x1f54b, 704), (0x1f54f, 256), (0x1f550, 704), (0x1f568, 256), (0x1f56f, 448), (0x1f571, 256),
    (0x1f573, 448), (0x1f57a, 704), (0x1f57b, 256), (0x1f587, 448), (0x1f588, 256), (0x1f58a, 448), (0x1f58e, 256), (0x1f590, 448),
    (0x1f591, 256), (0x1f595, 704), (0x1f597, 256), (0x1f5a4, 704), (0x1f5a5, 448), (0x1f5a6, 256), (0x1f5a8, 448), (0x1f5a9, 256),
    (0x1f5b1, 448), (0x1f5b3, 256), (0x1f5bc, 448), (0x1f5bd, 256), (0x1f5c2, 448), (0x1f5c5, 256), (0x1f5d1, 448), (0x1f5d4, 256),
    (0x1f5dc, 448), (0x1f5df, 256), (0x1f5e1, 448), (0x1f5e2, 256), (0x1f5e3, 448), (0x1f5e4, 256), (0x1f5e8, 448), (0x1f5e9, 256),
    (0x1f5ef, 448), (0x1f5f0, 256), (0x1f5f3, 448), (0x1f5f4, 256), (0x1f5fa, 448), (0x1f5fb, 704), (0x1f650, 256), (0x1f680, 704),
    (0x1f6c6, 256), (0x1f6cb, 448), (0x1f6cc, 704), (0x1f6cd, 448), (0x1f6d0, 704), (0x1f6d3, 256), (0x1f6d5, 704), (0x1f6d9, 320),
    (0x1f6dc, 704), (0x1f6e0, 448), (0x1f6e6, 256), (0x1f6e9, 448), (0x1f6ea, 256), (0x1f6eb, 704), (0x1f6ed, 320), (0x1f6f0, 448),
    (0x1f6f1, 256), (0x1f6f3, 448), (0x1f6f4, 704), (0x1f6fd, 320), (0x1f700, 256), (0x1f7da, 320), (0x1f7e0, 704), (0x1f7ec, 320),
    (0x1f7f0, 704), (0x1f7f1, 320), (0x1f800, 256), (0x1f80c, 320), (0x1f810, 256), (0x1f848, 320), (0x1f850, 256), (0x1f85a, 320),
    (0x1f860, 256), (0x1f888, 320), (0x1f890, 256), (0x1f8ae, 320), (0x1f8b0, 256), (0x1f8bc, 320), (0x1f8c0, 256), (0x1f8c2, 320),
    (0x1f8d0, 256), (0x1f8d9, 320), (0x1f900, 256), (0x1f90c, 704), (0x1f93b, 256), (0x1f93c, 704), (0x1f946, 256), (0x1f947, 704),
    (0x1fa00, 256), (0x1fa58, 320), (0x1fa60, 256), (0x1fa6e, 320), (0x1fa70, 704), (0x1fa7d, 320), (0x1fa80, 704), (0x1fa8b, 320),
    (0x1fa8e, 704), (0x1fac7, 320), (0x1fac8, 704), (0x1fac9, 320), (0x1facd, 704), (0x1fadd, 320), (0x1fadf, 704), (0x1faeb, 320),
    (0x1faef, 704), (0x1faf9, 320), (0x1fb00, 256), (0x1fc00, 320), (0x1fffe, 256), (0x20000, 512), (0x2fffe, 256), (0x30000, 512),
    (0x3fffe, 256), (0xe0000, 3), (0xe0020, 52), (0xe0080, 3), (0xe0100, 52), (0xe01f0, 3), (0xe1000, 256),
];
