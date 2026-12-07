//! Cuts a part out of a sixel picture: the picture is read into the pixels of one rectangle of
//! it, and those are written as a sixel picture again. It knows nothing of terminals, of files
//! or of the rest of fux, and every step of it has a bound.

use alloc::{format, string::String, vec, vec::Vec};
use core::fmt::Write as _;

/// The most pixels a part may have: a screen of 3840 by 2160 has fewer.
pub const PIXELS_MAX: usize = 1 << 23;
/// The most colours a part may have, and the highest colour register but one.
pub const COLOURS_MAX: usize = 256;
/// How many times over a part's pixels may be painted, on average.
const PAINTED_MAX: usize = 16;

/// What a pixel was painted with: red, green and blue in hundredths, as sixel says them, or a
/// register the picture never gave a colour (the terminal's own colour for it).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Colour {
    Rgb([u8; 3]),
    Register(u8),
}

/// A rectangle of a picture's pixels, row after row: 0 for a pixel never painted, else one more
/// than its colour's place in `colours`. A row is `stride` long, of which `w` are the picture's.
pub struct Part {
    pub w: usize,
    pub h: usize,
    pub stride: usize,
    pub colours: Vec<Colour>,
    pub pixels: Vec<u16>,
}

/// The part of a sixel picture (what is between `ESC P` and `ESC \`) that lies in the rectangle
/// `left top width height` of its pixels, as a sixel picture of its own, of at most `max` bytes
/// (nothing, if no pixel of it is there). Or why not, in a few words.
pub fn cut(data: &[u8], rectangle: [usize; 4], max: usize) -> Result<String, &'static str> {
    read(data, rectangle)?.write(max)
}

/// Reads the pixels of one rectangle of a picture. The rest of the picture is only measured:
/// what it paints and the colours it paints with are no part of the rectangle's bounds, and
/// reading it is one step for each byte.
pub fn read(data: &[u8], rectangle: [usize; 4]) -> Result<Part, &'static str> {
    scan(data, rectangle).map(|(part, _)| part)
}

/// The size of a picture in pixels: the larger of what its raster attributes say and what its
/// data paints. And whether its pixels are square: whether its raster attributes, if it has
/// any, give a pixel's height and width as the same number.
pub fn size(data: &[u8]) -> (usize, usize, bool) {
    // (A part of no pixels is refused nothing.)
    scan(data, [0; 4]).map_or((0, 0, true), |(_, size)| size)
}

/// One pass over a picture: the pixels of one rectangle of it, and its size and squareness. Or
/// why the pixels are not read: the pass ends there, and nobody asks how large the picture is.
fn scan(data: &[u8], [left, top, width, height]: [usize; 4]) -> Result<(Part, (usize, usize, bool)), &'static str> {
    let area = width.checked_mul(height).filter(|area| *area <= PIXELS_MAX);
    let area = area.ok_or("its part in the tile is over 8 million pixels")?;
    let (right, bottom) = (left.saturating_add(width), top.saturating_add(height));
    let mut pixels = vec![0u16; area];
    let mut paints = area.saturating_mul(PAINTED_MAX);
    // The colour each register has now, and the pen it paints with (0: not looked up since).
    let mut registers = [(None::<[u8; 3]>, 0u16); COLOURS_MAX];
    let mut colours: Vec<Colour> = Vec::new();
    let (mut register, mut x, mut band, mut size) = (0usize, 0usize, 0usize, (0usize, 0usize));
    // (A repeat count is the next command's, whatever that is.)
    let (mut repeat, mut square) = (1, true);
    let body = data.iter().position(|&b| b == b'q').and_then(|q| data.get(q + 1..)).unwrap_or_default();
    // Each command with the numbers after it: `!` a repeat count, `#` a colour, `"` the raster attributes.
    for command in body.chunk_by(|_, next| next.is_ascii_digit() || *next == b';') {
        let Some((&byte, numbers)) = command.split_first() else { continue };
        let digit = |n: usize, digit: &u8| n.saturating_mul(10).saturating_add(usize::from(digit - b'0')).min(1 << 20);
        let mut fields = numbers.splitn(6, |&b| b == b';');
        let mut next = || fields.next().map(|field| field.iter().fold(0, digit));
        let [n0, n1, n2, n3] = core::array::from_fn(|_| next().unwrap_or(0));
        let repeat = core::mem::replace(&mut repeat, if byte == b'!' { n0.max(1) } else { 1 });
        match byte {
            b'"' => (size, square) = ((size.0.max(n2), size.1.max(n3)), square && n0 == n1),
            b'#' => {
                register = n0;
                // A colour given in hue, lightness and saturation (1) or in red, green and blue (2).
                let last = next().filter(|_| fields.next().is_none());
                if let (Some(slot), 1 | 2, Some(n4)) = (registers.get_mut(register), n1, last) {
                    let rgb = if n1 == 1 {
                        hls([n2, n3, n4])
                    } else {
                        [n2, n3, n4].map(|n| u8::try_from(n.min(100)).unwrap_or(100))
                    };
                    *slot = (Some(rgb), 0);
                }
            }
            b'?'..=b'~' => {
                let (bits, from, to) = (byte - b'?', x.max(left), x.saturating_add(repeat).min(right));
                x = x.saturating_add(repeat);
                // (As wide as its rows are long, and as high as its lowest painted pixel.)
                let low = band.saturating_mul(6).saturating_add(8 - usize::try_from(bits.leading_zeros()).unwrap_or(8));
                size = (size.0.max(x), if bits == 0 { size.1 } else { size.1.max(low) });
                let rows = (0..6).filter(|k| bits >> k & 1 == 1).map(|k| band.saturating_mul(6).saturating_add(k));
                let rows = rows.filter(|row| (top..bottom).contains(row));
                let painted = (to.saturating_sub(from)).saturating_mul(rows.clone().count());
                if painted == 0 {
                    continue;
                }
                let (colour, pen) = registers.get_mut(register).ok_or("it names a colour register over 255")?;
                paints = paints.checked_sub(painted).ok_or("it paints its part in the tile over too many times")?;
                if *pen == 0 {
                    let reg = u8::try_from(register).map_err(|_| "it names a colour register over 255")?;
                    let colour = colour.map_or(Colour::Register(reg), Colour::Rgb);
                    let known = colours.iter().position(|c| *c == colour);
                    let place = known.unwrap_or_else(|| {
                        colours.push(colour);
                        colours.len() - 1
                    });
                    if place >= COLOURS_MAX {
                        return Err("its part in the tile has more than 256 colours");
                    }
                    *pen = u16::try_from(place + 1).map_err(|_| "its part in the tile has more than 256 colours")?;
                }
                for start in rows.map(|row| (row - top) * width) {
                    let cells = pixels.get_mut(start + (from - left)..start + (to - left));
                    cells.into_iter().for_each(|cells| cells.fill(*pen));
                }
            }
            b'$' => x = 0,
            b'-' => (x, band) = (0, band.saturating_add(1)),
            _ => {}
        }
    }
    // The picture is as large as the larger of what it says and what it paints.
    let (w, h) = (size.0.min(right).saturating_sub(left), size.1.min(bottom).saturating_sub(top));
    Ok((Part { w, h, stride: width, colours, pixels }, (size.0, size.1, square)))
}

/// Sixel's hue, lightness and saturation as red, green and blue: its hue starts at blue, and red
/// is at 120 degrees.
fn hls([h, l, s]: [usize; 3]) -> [u8; 3] {
    let l = i32::try_from(l.min(100)).unwrap_or(100);
    let s = i32::try_from(s.min(100)).unwrap_or(100);
    let reach = s * l.min(100 - l);
    let hue = i32::try_from((h % 360 + 240) % 360).unwrap_or(0);
    [0, 240, 120].map(|shift| {
        let k = (shift + hue) % 360;
        let f = (k - 90).min(270 - k).clamp(-30, 30);
        let pct = (l * 3000 - reach * f + 1500) / 3000;
        u8::try_from(pct.clamp(0, 100)).unwrap_or(0)
    })
}

/// One colour's row of a band while it is written: its text, how many columns that and the run
/// not yet written cover, and that run (its six pixels, how many columns).
#[derive(Default)]
struct Row {
    text: String,
    end: usize,
    bits: u8,
    count: usize,
}

impl Row {
    fn run(&mut self, bits: u8, columns: usize) {
        if bits != self.bits {
            self.flush();
            self.bits = bits;
        }
        (self.count, self.end) = (self.count + columns, self.end + columns);
    }

    fn flush(&mut self) {
        let sixel = char::from(b'?' + (self.bits & 63));
        match core::mem::take(&mut self.count) {
            count @ 0..=3 => self.text.extend(core::iter::repeat_n(sixel, count)),
            count => _ = write!(self.text, "!{count}{sixel}"),
        }
    }
}

impl Part {
    /// The part as a sixel picture of exactly its size, with square pixels. A pixel never
    /// painted is left unpainted, and the picture says that such a pixel keeps what is under it.
    pub fn write(&self, max: usize) -> Result<String, &'static str> {
        if self.w == 0 || self.h == 0 {
            return Ok(String::new());
        }
        let mut out = format!("0;1q\"1;1;{};{}", self.w, self.h);
        // A register the picture gave no colour keeps its number; the colours take the other numbers.
        let mut free = (0..=u8::MAX).filter(|n| !self.colours.contains(&Colour::Register(*n)));
        let mut names = Vec::new();
        for colour in &self.colours {
            names.push(match colour {
                Colour::Register(n) => *n,
                Colour::Rgb([r, g, b]) => {
                    let n = free.next().ok_or("its part in the tile has more than 256 colours")?;
                    let _ = write!(out, "#{n};2;{r};{g};{b}");
                    n
                }
            });
        }
        let mut rows: Vec<Row> = self.colours.iter().map(|_| Row::default()).collect();
        // The rows, each from its first pixel on (nothing, if it is not there): a band takes the next six.
        let mut line = (0..self.h).map(|y| self.pixels.get(y.saturating_mul(self.stride)..).unwrap_or_default());
        for band in 0..self.h.div_ceil(6) {
            let lines: [&[u16]; 6] = core::array::from_fn(|_| line.next().unwrap_or_default());
            for x in 0..self.w {
                let column = lines.map(|line| line.get(x).copied().unwrap_or(0));
                for (k, pen) in column.iter().enumerate() {
                    // Each colour of the column once, with all its pixels there.
                    if *pen == 0 || column.iter().take(k).any(|above| above == pen) {
                        continue;
                    }
                    let bits = (0..6).zip(&column).filter(|(_, p)| *p == pen).fold(0, |bits, (k, _)| bits | 1 << k);
                    if let Some(row) = rows.get_mut(usize::from(*pen) - 1) {
                        if x > row.end {
                            row.run(0, x - row.end);
                        }
                        row.run(bits, 1);
                    }
                }
            }
            if band > 0 {
                out.push('-');
            }
            for (row, name) in rows.iter_mut().zip(&names).filter(|(row, _)| row.end > 0) {
                row.flush();
                let _ = write!(out, "#{name}{}$", row.text);
                row.text.clear();
                (row.end, row.bits) = (0, 0);
            }
            if out.len() > max {
                return Err("its part in the tile is over 4 MiB of sixel");
            }
        }
        Ok(out)
    }
}
