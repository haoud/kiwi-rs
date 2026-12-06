//! Bitmap fonts in the PC Screen Font format (PSF), version 1 and 2. This is
//! the format used by the Linux console, which makes a lot of fonts available.
use alloc::vec::Vec;

/// The regular font embedded into the kernel: Terminus, with 8x16 pixels
/// glyphs covering Latin-1, box drawing characters and some symbols.
static REGULAR_FONT: &[u8] = include_bytes!("../../assets/fonts/terminus16.psf");

/// The bold variant of the embedded font.
static BOLD_FONT: &[u8] = include_bytes!("../../assets/fonts/terminus16-bold.psf");

/// The constants of the PSF1 format.
mod psf1 {
    use bitflags::bitflags;

    /// The magic number at the start of a PSF1 font.
    pub const MAGIC: [u8; 2] = [0x36, 0x04];

    /// Ends the list of characters of a glyph in the Unicode table.
    pub const SEPARATOR: u16 = 0xFFFF;

    /// Starts a sequence of characters in the Unicode table.
    pub const START_SEQUENCE: u16 = 0xFFFE;

    bitflags! {
        /// The mode byte of the header of a PSF1 font.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct Mode: u8 {
            /// The font has 512 glyphs instead of 256.
            const GLYPHS_512 = 1 << 0;

            /// The font has a Unicode table after its glyphs.
            const HAS_TABLE = 1 << 1;

            /// The Unicode table may contain sequences of characters (this
            /// also implies that the font has a Unicode table).
            const HAS_SEQUENCES = 1 << 2;
        }
    }
}

/// The constants of the PSF2 format.
mod psf2 {
    use bitflags::bitflags;

    /// The magic number at the start of a PSF2 font.
    pub const MAGIC: [u8; 4] = [0x72, 0xB5, 0x4A, 0x86];

    /// The size of the header of a PSF2 font: the glyphs cannot start before
    /// its end.
    pub const HEADER_SIZE: usize = 32;

    /// Ends the list of characters of a glyph in the Unicode table.
    pub const SEPARATOR: u8 = 0xFF;

    /// Starts a sequence of characters in the Unicode table.
    pub const START_SEQUENCE: u8 = 0xFE;

    bitflags! {
        /// The flags of the header of a PSF2 font.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct Flags: u32 {
            /// The font has a Unicode table after its glyphs.
            const HAS_UNICODE_TABLE = 1 << 0;
        }
    }
}

bitflags::bitflags! {
    /// The quadrants of a character cell, used to synthesize the quadrant
    /// block elements (U+2596 to U+259F).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    struct Quadrants: u8 {
        const UPPER_LEFT = 1 << 0;
        const UPPER_RIGHT = 1 << 1;
        const LOWER_LEFT = 1 << 2;
        const LOWER_RIGHT = 1 << 3;
    }
}

/// The reasons why a font cannot be parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Error {
    /// The data does not start with the magic number of a PSF font.
    BadMagic,

    /// The data is shorter than what the header announces.
    Truncated,

    /// The header contains invalid values (e.g. a glyph of zero pixels).
    InvalidHeader,
}

/// A glyph: a bitmap of `width` x `height` pixels, stored line by line with
/// each line padded to a whole number of bytes, most significant bit first.
#[derive(Debug, Clone, Copy)]
pub struct Glyph<'a> {
    /// The rows of the glyph, from top to bottom.
    bitmap: &'a [u8],

    /// The size of the glyph, in pixels.
    width: usize,
    height: usize,

    /// The number of bytes of a row: the width rounded up to a multiple of 8,
    /// divided by 8.
    bytes_per_row: usize,
}

impl Glyph<'_> {
    /// Returns the width of the glyph, in pixels.
    #[must_use]
    pub fn width(&self) -> usize {
        self.width
    }

    /// Returns the height of the glyph, in pixels.
    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }

    /// Returns the bytes of a row of the glyph, most significant bit first.
    ///
    /// # Panics
    /// Panics if the row is out of the bounds of the glyph.
    #[must_use]
    pub fn row(&self, y: usize) -> &[u8] {
        &self.bitmap[y * self.bytes_per_row..(y + 1) * self.bytes_per_row]
    }

    /// Returns true if the pixel at the given position is set.
    #[must_use]
    pub fn is_set(&self, x: usize, y: usize) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let byte = self.bitmap[y * self.bytes_per_row + x / 8];
        byte & (0x80 >> (x % 8)) != 0
    }
}

/// A bitmap font where all the glyphs have the same size.
#[derive(Debug, Clone)]
pub struct Font {
    /// The bitmaps of the glyphs of the font, one after the other.
    glyphs: &'static [u8],

    /// The number of glyphs in the font, not counting the synthesized ones.
    count: usize,

    /// The size of the glyphs, in pixels.
    width: usize,
    height: usize,

    /// The size of the bitmap of a glyph, in bytes.
    bytes_per_glyph: usize,

    /// The index of the glyph of each character from U+0000 to U+00FF, or
    /// `u16::MAX` if the font has no glyph for it. This avoids a search for
    /// the most common characters.
    latin1: [u16; 256],

    /// The index of the glyph of the other characters, sorted by character.
    others: Vec<(char, u16)>,

    /// The glyphs synthesized by [`Font::synthesize_missing`], whose indexes
    /// follow the indexes of the glyphs of the font.
    synthetic: Vec<u8>,
}

impl Font {
    /// Parses the regular font embedded into the kernel, completed with the
    /// synthesized block elements and Braille patterns.
    ///
    /// # Panics
    /// Never panics in practice: the embedded font is known to be valid.
    #[must_use]
    pub fn regular() -> Self {
        let mut font = Self::parse(REGULAR_FONT).expect("The embedded font is invalid");
        font.synthesize_missing();
        font
    }

    /// Parses the bold font embedded into the kernel, completed with the
    /// synthesized block elements and Braille patterns.
    ///
    /// # Panics
    /// Never panics in practice: the embedded font is known to be valid.
    #[must_use]
    pub fn bold() -> Self {
        let mut font = Self::parse(BOLD_FONT).expect("The embedded font is invalid");
        font.synthesize_missing();
        font
    }

    /// Parses a PSF1 or PSF2 font.
    ///
    /// # Errors
    /// Returns an error if the data is not a valid PSF font.
    pub fn parse(data: &'static [u8]) -> Result<Self, Error> {
        if data.starts_with(&psf2::MAGIC) {
            Self::parse_psf2(data)
        } else if data.starts_with(&psf1::MAGIC) {
            Self::parse_psf1(data)
        } else {
            Err(Error::BadMagic)
        }
    }

    /// Parses a PSF1 font: a 4 bytes header (magic number, mode and height),
    /// followed by 256 or 512 glyphs 8 pixels wide, and by an optional
    /// Unicode table listing the characters of each glyph as UTF-16 code
    /// units.
    fn parse_psf1(data: &'static [u8]) -> Result<Self, Error> {
        let mode = psf1::Mode::from_bits_retain(*data.get(2).ok_or(Error::Truncated)?);
        let height = usize::from(*data.get(3).ok_or(Error::Truncated)?);
        let count = if mode.contains(psf1::Mode::GLYPHS_512) {
            512
        } else {
            256
        };

        let mut font = Self::new(data, 4, count, 8, height)?;
        if mode.intersects(psf1::Mode::HAS_TABLE | psf1::Mode::HAS_SEQUENCES) {
            let table = &data[4 + count * font.bytes_per_glyph..];
            let mut entries = table
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]));

            // Each glyph has a list of characters, followed by an optional
            // list of sequences of characters (e.g. a letter followed by a
            // combining accent), and ends with a separator. Sequences are
            // ignored, since the console only displays single characters.
            for glyph in 0..count {
                let mut in_sequence = false;
                for entry in entries.by_ref() {
                    match entry {
                        psf1::SEPARATOR => break,
                        psf1::START_SEQUENCE => in_sequence = true,
                        _ if in_sequence => {}
                        code => {
                            if let Some(ch) = char::from_u32(u32::from(code)) {
                                font.map(ch, glyph);
                            }
                        }
                    }
                }
            }
            font.sort_others();
        } else {
            font.map_identity();
        }
        Ok(font)
    }

    /// Parses a PSF2 font: a header of 8 little-endian 32 bits fields (magic
    /// number, version, header size, flags, number of glyphs, size of a glyph,
    /// height and width), followed by the glyphs and by an optional Unicode
    /// table listing the characters of each glyph in UTF-8.
    fn parse_psf2(data: &'static [u8]) -> Result<Self, Error> {
        let field = |index: usize| -> Result<u32, Error> {
            let bytes = data.get(index * 4..index * 4 + 4).ok_or(Error::Truncated)?;
            Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        };
        let to_usize = |value: u32| usize::try_from(value).map_err(|_| Error::InvalidHeader);
        let header_size = to_usize(field(2)?)?;
        if header_size < psf2::HEADER_SIZE {
            return Err(Error::InvalidHeader);
        }
        let flags = psf2::Flags::from_bits_retain(field(3)?);
        let count = to_usize(field(4)?)?;
        let bytes_per_glyph = to_usize(field(5)?)?;
        let height = to_usize(field(6)?)?;
        let width = to_usize(field(7)?)?;

        let mut font = Self::new(data, header_size, count, width, height)?;
        if font.bytes_per_glyph != bytes_per_glyph {
            return Err(Error::InvalidHeader);
        }

        if flags.contains(psf2::Flags::HAS_UNICODE_TABLE) {
            let mut table = &data[header_size + count * bytes_per_glyph..];
            for glyph in 0..count {
                // Each glyph has a list of UTF-8 characters, followed by an
                // optional list of sequences, and ends with a separator.
                let end = table
                    .iter()
                    .position(|&b| b == psf2::SEPARATOR)
                    .unwrap_or(table.len());
                let entry = &table[..end];
                let singles = entry
                    .iter()
                    .position(|&b| b == psf2::START_SEQUENCE)
                    .map_or(entry, |start| &entry[..start]);

                if let Ok(chars) = core::str::from_utf8(singles) {
                    chars.chars().for_each(|ch| font.map(ch, glyph));
                }
                table = table.get(end + 1..).unwrap_or_default();
            }
            font.sort_others();
        } else {
            font.map_identity();
        }
        Ok(font)
    }

    /// Creates a font without any character mapped, after checking that the
    /// data contains all the glyphs.
    fn new(
        data: &'static [u8],
        offset: usize,
        count: usize,
        width: usize,
        height: usize,
    ) -> Result<Self, Error> {
        // Keep some room in the glyph indexes for the synthesized glyphs.
        if width == 0 || height == 0 || count == 0 || count > usize::from(u16::MAX / 2) {
            return Err(Error::InvalidHeader);
        }
        let bytes_per_glyph = width
            .div_ceil(8)
            .checked_mul(height)
            .ok_or(Error::InvalidHeader)?;
        let end = count
            .checked_mul(bytes_per_glyph)
            .and_then(|size| size.checked_add(offset))
            .ok_or(Error::InvalidHeader)?;
        let glyphs = data.get(offset..end).ok_or(Error::Truncated)?;

        Ok(Self {
            glyphs,
            count,
            width,
            height,
            bytes_per_glyph,
            latin1: [u16::MAX; 256],
            others: Vec::new(),
            synthetic: Vec::new(),
        })
    }

    /// Sorts the characters outside of Latin-1 so that they can be found with a
    /// binary search. A character listed several times keeps its first glyph,
    /// like the characters of Latin-1 (see [`Font::map`]).
    fn sort_others(&mut self) {
        // The sort is stable: the first glyph of a character stays first.
        self.others.sort_by_key(|&(ch, _)| ch);
        self.others.dedup_by_key(|&mut (ch, _)| ch);
    }

    /// Maps a character to a glyph, unless the character is already mapped.
    fn map(&mut self, ch: char, glyph: usize) {
        // The number of glyphs was checked to fit in an `u16`.
        #[allow(clippy::cast_possible_truncation)]
        let glyph = glyph as u16;
        match usize::try_from(u32::from(ch)) {
            Ok(code) if code < self.latin1.len() => {
                if self.latin1[code] == u16::MAX {
                    self.latin1[code] = glyph;
                }
            }
            _ => self.others.push((ch, glyph)),
        }
    }

    /// Maps the characters from U+0000 to U+00FF to the glyph with the same
    /// index, for fonts without a Unicode table.
    fn map_identity(&mut self) {
        for code in 0..self.latin1.len().min(self.count) {
            // The index is lower than 256.
            #[allow(clippy::cast_possible_truncation)]
            {
                self.latin1[code] = code as u16;
            }
        }
    }

    /// Returns the width of the glyphs, in pixels.
    #[must_use]
    pub fn width(&self) -> usize {
        self.width
    }

    /// Returns the height of the glyphs, in pixels.
    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }

    /// Returns the glyph of a character, or `None` if the font does not have
    /// a glyph for this character.
    #[must_use]
    pub fn glyph(&self, ch: char) -> Option<Glyph<'_>> {
        let index = match usize::try_from(u32::from(ch)) {
            Ok(code) if code < self.latin1.len() => {
                Some(self.latin1[code]).filter(|&index| index != u16::MAX)
            }
            _ => self
                .others
                .binary_search_by_key(&ch, |&(c, _)| c)
                .ok()
                .map(|i| self.others[i].1),
        }?;

        Some(self.glyph_at(usize::from(index)))
    }

    /// Returns the glyph at the given index, which may be a synthesized glyph.
    fn glyph_at(&self, index: usize) -> Glyph<'_> {
        let bitmap = if index < self.count {
            let start = index * self.bytes_per_glyph;
            &self.glyphs[start..start + self.bytes_per_glyph]
        } else {
            let start = (index - self.count) * self.bytes_per_glyph;
            &self.synthetic[start..start + self.bytes_per_glyph]
        };
        Glyph {
            bitmap,
            width: self.width,
            height: self.height,
            bytes_per_row: self.width.div_ceil(8),
        }
    }

    /// Adds the block elements (U+2580 to U+259F) and the Braille patterns
    /// (U+2800 to U+28FF) that are missing from the font, by drawing them
    /// geometrically. Text user interfaces use them a lot (gauges, sparklines,
    /// charts), and they are missing from most console fonts.
    ///
    /// The heavy horizontal and vertical lines (`━` and `┃`) are also drawn if
    /// the font approximates them with the light lines, as most console fonts
    /// with a limited number of glyphs do.
    pub fn synthesize_missing(&mut self) {
        // Each heavy line is paired with its light counterpart, to detect if
        // the font approximates the first with the second.
        let (width, height) = (self.width, self.height);
        let heavy = [('\u{2501}', '\u{2500}'), ('\u{2503}', '\u{2502}')];
        let characters = ('\u{2580}'..='\u{259F}')
            .chain('\u{2800}'..='\u{28FF}')
            .chain(heavy.iter().map(|&(heavy, _)| heavy));
        for ch in characters {
            // Keep the glyphs of the font, unless they are approximations
            // that must be replaced by a synthesized glyph.
            if let Some(glyph) = self.glyph(ch) {
                let approximated = heavy.iter().any(|&(heavy, light)| {
                    heavy == ch && self.glyph(light).is_some_and(|l| l.bitmap == glyph.bitmap)
                });
                if !approximated {
                    continue;
                }
                self.others.retain(|&(c, _)| c != ch);
            }
            let Some(pixel) = synthetic_pixel(ch, width, height) else {
                continue;
            };

            // Draw the glyph pixel by pixel into the synthetic glyphs, with the
            // same layout as the glyphs of the font, and map the character to
            // its index (which follows the indexes of the font glyphs).
            let index = self.count + self.synthetic.len() / self.bytes_per_glyph;
            let bytes_per_row = width.div_ceil(8);
            for y in 0..height {
                for byte in 0..bytes_per_row {
                    let bits = (0..8)
                        .filter(|bit| {
                            let x = byte * 8 + bit;
                            x < width && pixel(x, y)
                        })
                        .fold(0u8, |acc, bit| acc | (0x80 >> bit));
                    self.synthetic.push(bits);
                }
            }
            self.others
                .push((ch, u16::try_from(index).unwrap_or(u16::MAX)));
        }
        self.others.sort_unstable_by_key(|&(ch, _)| ch);
    }

    /// Returns the glyph of a character, or the glyph of the replacement
    /// character (or of `?`, or the first glyph) if the font does not have a
    /// glyph for this character.
    #[must_use]
    pub fn glyph_or_replacement(&self, ch: char) -> Glyph<'_> {
        self.glyph(ch)
            .or_else(|| self.glyph(char::REPLACEMENT_CHARACTER))
            .or_else(|| self.glyph('?'))
            .unwrap_or_else(|| self.glyph_at(0))
    }
}

/// Returns a function telling whether a pixel of a synthesized glyph is set,
/// for the block elements and the Braille patterns, or `None` for the other
/// characters.
fn synthetic_pixel(ch: char, width: usize, height: usize) -> Option<impl Fn(usize, usize) -> bool> {
    let code = u32::from(ch);
    let (w, h) = (width, height);

    // The pixel is set if it is inside the given rectangle, expressed in
    // eighths of the cell.
    let rect = move |x: usize, y: usize, (x0, y0, x1, y1): (usize, usize, usize, usize)| {
        x * 8 >= x0 * w && x * 8 < x1 * w && y * 8 >= y0 * h && y * 8 < y1 * h
    };
    // The pixel is set if it is inside one of the given quadrants.
    let quadrants = |set: Quadrants| {
        move |x: usize, y: usize| {
            let quadrant = match (y * 2 >= h, x * 2 >= w) {
                (false, false) => Quadrants::UPPER_LEFT,
                (false, true) => Quadrants::UPPER_RIGHT,
                (true, false) => Quadrants::LOWER_LEFT,
                (true, true) => Quadrants::LOWER_RIGHT,
            };
            set.contains(quadrant)
        }
    };

    let pixel: alloc::boxed::Box<dyn Fn(usize, usize) -> bool> = match code {
        // Heavy horizontal and vertical lines, 3 pixels thick for a 16 pixels
        // high glyph, centered on the light lines.
        0x2501 => {
            alloc::boxed::Box::new(move |_, y| y + 1 >= h / 2 - h / 16 && y <= h / 2 - 1 + h / 16)
        }
        0x2503 => {
            alloc::boxed::Box::new(move |x, _| x + 1 >= w / 2 - w / 8 && x <= w / 2 - 1 + w / 8)
        }
        // Upper half, and lower one to eight eighths.
        0x2580 => alloc::boxed::Box::new(move |x, y| rect(x, y, (0, 0, 8, 4))),
        0x2581..=0x2588 => {
            let eighths = (code - 0x2580) as usize;
            alloc::boxed::Box::new(move |x, y| rect(x, y, (0, 8 - eighths, 8, 8)))
        }
        // Left seven to one eighths.
        0x2589..=0x258F => {
            let eighths = (0x2590 - code) as usize;
            alloc::boxed::Box::new(move |x, y| rect(x, y, (0, 0, eighths, 8)))
        }
        0x2590 => alloc::boxed::Box::new(move |x, y| rect(x, y, (4, 0, 8, 8))),
        // Light, medium and dark shades.
        0x2591 => alloc::boxed::Box::new(|x, y| x % 2 == 0 && y % 2 == 0),
        0x2592 => alloc::boxed::Box::new(|x, y| (x + y) % 2 == 0),
        0x2593 => alloc::boxed::Box::new(|x, y| !(x % 2 == 0 && y % 2 == 0)),
        0x2594 => alloc::boxed::Box::new(move |x, y| rect(x, y, (0, 0, 8, 1))),
        0x2595 => alloc::boxed::Box::new(move |x, y| rect(x, y, (7, 0, 8, 8))),
        0x2596..=0x259F => {
            // The quadrants set for each character, from U+2596 to U+259F.
            const UL: Quadrants = Quadrants::UPPER_LEFT;
            const UR: Quadrants = Quadrants::UPPER_RIGHT;
            const LL: Quadrants = Quadrants::LOWER_LEFT;
            const LR: Quadrants = Quadrants::LOWER_RIGHT;
            const CHARACTERS: [Quadrants; 10] = [
                LL,
                LR,
                UL,
                UL.union(LL).union(LR),
                UL.union(LR),
                UL.union(UR).union(LL),
                UL.union(UR).union(LR),
                UR,
                UR.union(LL),
                UR.union(LL).union(LR),
            ];
            alloc::boxed::Box::new(quadrants(CHARACTERS[(code - 0x2596) as usize]))
        }
        // Braille patterns: 2 columns of 4 dots, numbered from top to bottom
        // in the left column (1, 2, 3, 7) then in the right one (4, 5, 6, 8).
        0x2800..=0x28FF => {
            let dots = u8::try_from(code - 0x2800).unwrap_or(0);
            alloc::boxed::Box::new(move |x, y| {
                let column = x * 2 / w;
                let row = y * 4 / h;
                let bit = match (column, row) {
                    (0, 3) => 6,
                    (1, 3) => 7,
                    (0, row) => row,
                    (_, row) => row + 3,
                };
                // Draw each dot as a square in the middle of its sub-cell.
                let (sub_w, sub_h) = (w / 2, h / 4);
                let (dx, dy) = (x % sub_w.max(1), y % sub_h.max(1));
                let inside = dx >= sub_w / 4
                    && dx < sub_w - sub_w / 4
                    && dy >= sub_h / 4
                    && dy < sub_h - sub_h / 4;
                inside && dots & (1 << bit) != 0
            })
        }
        _ => return None,
    };
    Some(pixel)
}

/// Tests of the PC Screen Fonts (PSF 1 and 2, the console fonts of Linux,
/// documented in `Documentation/admin-guide/unicode.rst` and by the `kbd`
/// project) and the glyphs synthesized for text user interfaces.
///
/// The fonts used by most tests are built here from the specification of the
/// format. The synthesized glyphs are checked against the definitions of the
/// Unicode "Block Elements" (U+2580-U+259F) and "Braille Patterns"
/// (U+2800-U+28FF) blocks.
#[cfg(test)]
mod tests {
    use alloc::{boxed::Box, collections::BTreeSet, vec, vec::Vec};

    use super::{Error, Font, Glyph};
    use crate::test::ktest;

    const PSF1_MAGIC: [u8; 2] = [0x36, 0x04];
    const PSF2_MAGIC: [u8; 4] = [0x72, 0xB5, 0x4A, 0x86];

    fn leak(bytes: Vec<u8>) -> &'static [u8] {
        Box::leak(bytes.into_boxed_slice())
    }

    /// The bitmap of the glyph `index` in the test fonts: each row contains the
    /// index and the row number, so that every glyph is distinct.
    #[allow(clippy::cast_possible_truncation)]
    fn test_bitmap(index: usize, bytes_per_row: usize, height: usize) -> Vec<u8> {
        // Only the low bits matter: truncating is intended.
        (0..height)
            .flat_map(|row| {
                (0..bytes_per_row).map(move |b| (index as u8) ^ (row as u8) << 4 ^ b as u8)
            })
            .collect()
    }

    /// Builds a PSF2 font. `table` gives, for each glyph, its UTF-8 Unicode
    /// table entry (without the terminating 0xFF).
    fn psf2(width: u32, height: u32, count: u32, table: Option<&[&[u8]]>) -> &'static [u8] {
        let bytes_per_row = width.div_ceil(8);
        let mut data = Vec::new();
        for field in [
            0,
            32,
            u32::from(table.is_some()),
            count,
            bytes_per_row * height,
            height,
            width,
        ] {
            data.extend_from_slice(&field.to_le_bytes());
        }
        data.splice(0..0, PSF2_MAGIC);
        let (bytes_per_row, height) = (bytes_per_row as usize, height as usize);
        for index in 0..count as usize {
            data.extend(test_bitmap(index, bytes_per_row, height));
        }
        for entry in table.unwrap_or_default() {
            data.extend_from_slice(entry);
            data.push(0xFF);
        }
        leak(data)
    }

    /// Builds a PSF1 font (8 pixels wide). `table` gives, for each glyph, its
    /// UTF-16 Unicode table entry (without the terminating 0xFFFF).
    fn psf1(height: u8, glyphs_512: bool, table: Option<&[&[u16]]>) -> &'static [u8] {
        let count = if glyphs_512 { 512 } else { 256 };
        let mode = u8::from(glyphs_512) | if table.is_some() { 0x02 } else { 0 };
        let mut data = vec![PSF1_MAGIC[0], PSF1_MAGIC[1], mode, height];
        for index in 0..count {
            data.extend(test_bitmap(index, 1, usize::from(height)));
        }
        for entry in table.unwrap_or_default() {
            for unit in entry.iter().chain(&[0xFFFF]) {
                data.extend_from_slice(&unit.to_le_bytes());
            }
        }
        leak(data)
    }

    fn rows(glyph: &Glyph<'_>) -> Vec<Vec<u8>> {
        (0..glyph.height()).map(|y| glyph.row(y).to_vec()).collect()
    }

    fn pixels(glyph: &Glyph<'_>) -> Vec<(usize, usize)> {
        (0..glyph.height())
            .flat_map(|y| (0..glyph.width()).map(move |x| (x, y)))
            .filter(|&(x, y)| glyph.is_set(x, y))
            .collect()
    }

    // ---------------------------------------------------------------------------
    // Parsing

    #[ktest]
    fn psf2_header_gives_the_glyph_size() {
        let font = Font::parse(psf2(10, 20, 4, None)).unwrap();
        assert_eq!((font.width(), font.height()), (10, 20));
        let glyph = font.glyph('\u{0}').unwrap();
        assert_eq!((glyph.width(), glyph.height()), (10, 20));
        assert_eq!(glyph.row(0).len(), 2, "A row of 10 pixels takes 2 bytes");
    }

    #[ktest]
    fn psf1_glyphs_are_8_pixels_wide() {
        let font = Font::parse(psf1(14, false, None)).unwrap();
        assert_eq!((font.width(), font.height()), (8, 14));
    }

    #[ktest]
    fn font_without_table_maps_the_first_characters_to_the_glyphs_in_order() {
        for font in [psf1(16, false, None), psf2(8, 16, 256, None)] {
            let font = Font::parse(font).unwrap();
            for (index, ch) in [(0x41, 'A'), (0x7E, '~'), (0xE9, 'é'), (0xFF, 'ÿ')] {
                let expected = test_bitmap(index, 1, 16);
                assert_eq!(
                    rows(&font.glyph(ch).unwrap()).concat(),
                    expected,
                    "Glyph of {ch:?}"
                );
            }
            assert!(
                font.glyph('€').is_none(),
                "A font without table has no glyph above U+00FF"
            );
        }
    }

    #[ktest]
    fn psf2_font_with_less_than_256_glyphs_maps_only_its_glyphs() {
        let font = Font::parse(psf2(8, 8, 128, None)).unwrap();
        assert!(font.glyph('\u{7F}').is_some());
        assert!(font.glyph('\u{80}').is_none());
    }

    #[ktest]
    fn psf1_512_glyphs_mode() {
        let mut table: Vec<&[u16]> = vec![&[]; 512];
        table[511] = &[0x20AC]; // €
        let font = Font::parse(psf1(8, true, Some(&table))).unwrap();
        assert_eq!(
            rows(&font.glyph('€').unwrap()).concat(),
            test_bitmap(511, 1, 8)
        );
    }

    #[ktest]
    fn psf2_unicode_table_maps_characters_to_glyphs() {
        let table: [&[u8]; 3] = ["Aa".as_bytes(), "€".as_bytes(), "✓é".as_bytes()];
        let font = Font::parse(psf2(8, 8, 3, Some(&table))).unwrap();
        let glyph_of = |ch| rows(&font.glyph(ch).unwrap()).concat();
        assert_eq!(glyph_of('A'), test_bitmap(0, 1, 8));
        assert_eq!(glyph_of('a'), test_bitmap(0, 1, 8));
        assert_eq!(glyph_of('€'), test_bitmap(1, 1, 8));
        assert_eq!(glyph_of('✓'), test_bitmap(2, 1, 8));
        assert_eq!(glyph_of('é'), test_bitmap(2, 1, 8));
        assert!(font.glyph('B').is_none(), "Unmapped character has a glyph");
    }

    #[ktest]
    fn psf1_unicode_table_maps_characters_to_glyphs() {
        let mut table: Vec<&[u16]> = vec![&[]; 256];
        table[3] = &[0x0041, 0x00C0]; // A, À
        table[4] = &[0x2500]; // ─
        let font = Font::parse(psf1(8, false, Some(&table))).unwrap();
        assert_eq!(
            rows(&font.glyph('A').unwrap()).concat(),
            test_bitmap(3, 1, 8)
        );
        assert_eq!(
            rows(&font.glyph('À').unwrap()).concat(),
            test_bitmap(3, 1, 8)
        );
        assert_eq!(
            rows(&font.glyph('─').unwrap()).concat(),
            test_bitmap(4, 1, 8)
        );
        assert!(font.glyph('B').is_none());
    }

    #[ktest]
    fn sequences_of_the_unicode_table_are_ignored() {
        // Glyph 0 is "e", and also the sequence "e" + combining acute accent.
        // Glyph 1 is "x". In PSF2, a sequence starts with 0xFE.
        let entry0 = [b"e".as_slice(), &[0xFE], "e\u{301}".as_bytes()].concat();
        let table: [&[u8]; 2] = [&entry0, b"x"];
        let font = Font::parse(psf2(8, 8, 2, Some(&table))).unwrap();
        assert_eq!(
            rows(&font.glyph('e').unwrap()).concat(),
            test_bitmap(0, 1, 8)
        );
        assert!(
            font.glyph('\u{301}').is_none(),
            "A character of a sequence was mapped"
        );
        assert_eq!(
            rows(&font.glyph('x').unwrap()).concat(),
            test_bitmap(1, 1, 8)
        );

        // Same in PSF1, where a sequence starts with 0xFFFE.
        let mut table: Vec<&[u16]> = vec![&[]; 256];
        table[0] = &[0x65, 0xFFFE, 0x65, 0x301];
        table[1] = &[0x78];
        let font = Font::parse(psf1(8, false, Some(&table))).unwrap();
        assert!(
            font.glyph('\u{301}').is_none(),
            "A character of a sequence was mapped"
        );
        assert_eq!(
            rows(&font.glyph('x').unwrap()).concat(),
            test_bitmap(1, 1, 8)
        );
    }

    #[ktest]
    fn first_glyph_of_a_character_wins() {
        let table: [&[u8]; 2] = [b"Q\xE2\x82\xAC", b"Q\xE2\x82\xAC"]; // "Q€" twice
        let font = Font::parse(psf2(8, 8, 2, Some(&table))).unwrap();
        assert_eq!(
            rows(&font.glyph('Q').unwrap()).concat(),
            test_bitmap(0, 1, 8)
        );
        assert_eq!(
            rows(&font.glyph('€').unwrap()).concat(),
            test_bitmap(0, 1, 8)
        );
    }

    #[ktest]
    fn pixels_are_stored_most_significant_bit_first() {
        let mut data = psf2(10, 2, 1, None).to_vec();
        let bitmap = data.len() - 4;
        // Row 0: pixel 0 and pixel 8. Row 1: pixel 7 and pixel 9.
        data[bitmap..].copy_from_slice(&[0x80, 0x80, 0x01, 0x40]);
        let font = Font::parse(leak(data)).unwrap();
        let glyph = font.glyph('\u{0}').unwrap();
        assert_eq!(pixels(&glyph), [(0, 0), (8, 0), (7, 1), (9, 1)]);
        // Pixels outside of the glyph are never set.
        assert!(!glyph.is_set(10, 0) && !glyph.is_set(0, 2) && !glyph.is_set(usize::MAX, 0));
    }

    #[ktest]
    fn data_without_magic_number_is_rejected() {
        for data in [
            &b""[..],
            b"\x00\x00\x00\x00",
            b"PSF2 font",
            &PSF2_MAGIC[..3],
        ] {
            assert_eq!(Font::parse(data).err(), Some(Error::BadMagic), "{data:?}");
        }
    }

    #[ktest]
    fn truncated_fonts_are_rejected() {
        let psf2 = psf2(8, 16, 4, None);
        for length in [4, 20, 32, psf2.len() - 1] {
            assert_eq!(
                Font::parse(&psf2[..length]).err(),
                Some(Error::Truncated),
                "{length} bytes"
            );
        }
        let psf1 = psf1(16, false, None);
        for length in [2, 3, 4, psf1.len() - 1] {
            assert_eq!(
                Font::parse(&psf1[..length]).err(),
                Some(Error::Truncated),
                "{length} bytes"
            );
        }
    }

    /// Returns a PSF2 font whose header field `index` has been replaced.
    fn psf2_with_field(index: usize, value: u32) -> &'static [u8] {
        let mut data = psf2(8, 8, 4, None).to_vec();
        data[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        leak(data)
    }

    #[ktest]
    fn empty_glyphs_are_rejected() {
        // Header fields: 4 = number of glyphs, 6 = height, 7 = width.
        for field in [4, 6, 7] {
            assert_eq!(
                Font::parse(psf2_with_field(field, 0)).err(),
                Some(Error::InvalidHeader)
            );
        }
        assert!(Font::parse(leak(vec![PSF1_MAGIC[0], PSF1_MAGIC[1], 0, 0])).is_err());
    }

    #[ktest]
    fn inconsistent_glyph_size_is_rejected() {
        // Field 5: bytes per glyph, which must be `height * ceil(width / 8)`.
        assert_eq!(
            Font::parse(psf2_with_field(5, 9)).err(),
            Some(Error::InvalidHeader)
        );
    }

    #[ktest]
    fn header_size_smaller_than_the_header_is_rejected() {
        // Field 2: size of the header, i.e. offset of the glyphs, which cannot be
        // inside the 32 bytes header.
        assert!(Font::parse(psf2_with_field(2, 4)).is_err());
    }

    #[ktest]
    fn absurd_headers_are_rejected_without_panicking() {
        // Glyph sizes whose products overflow: parsing an invalid font must fail
        // gracefully instead of panicking or wrapping around.
        let header = |width: u32, height: u32, count: u32| {
            let mut data = PSF2_MAGIC.to_vec();
            let size = width.div_ceil(8).wrapping_mul(height);
            for field in [0, 32, 0, count, size, height, width] {
                data.extend_from_slice(&field.to_le_bytes());
            }
            leak(data)
        };
        for (width, height, count) in [
            (u32::MAX, u32::MAX, 1000),
            (u32::MAX, 8, 30_000),
            (8, u32::MAX, 30_000),
        ] {
            assert!(
                Font::parse(header(width, height, count)).is_err(),
                "Font {width}x{height}x{count} not rejected"
            );
        }
    }

    // ---------------------------------------------------------------------------
    // Replacement glyph

    #[ktest]
    fn missing_characters_are_replaced() {
        let table: [&[u8]; 3] = [b"A", "\u{FFFD}".as_bytes(), b"?"];
        let font = Font::parse(psf2(8, 8, 3, Some(&table))).unwrap();
        assert_eq!(
            rows(&font.glyph_or_replacement('A')).concat(),
            test_bitmap(0, 1, 8)
        );
        assert_eq!(
            rows(&font.glyph_or_replacement('Z')).concat(),
            test_bitmap(1, 1, 8)
        );

        let table: [&[u8]; 2] = [b"A", b"?"];
        let font = Font::parse(psf2(8, 8, 2, Some(&table))).unwrap();
        assert_eq!(
            rows(&font.glyph_or_replacement('Z')).concat(),
            test_bitmap(1, 1, 8)
        );

        let table: [&[u8]; 2] = [b"", b"A"];
        let font = Font::parse(psf2(8, 8, 2, Some(&table))).unwrap();
        assert_eq!(
            rows(&font.glyph_or_replacement('Z')).concat(),
            test_bitmap(0, 1, 8)
        );
    }

    // ---------------------------------------------------------------------------
    // Synthesized glyphs

    /// A 8x16 font with a blank glyph for the ASCII characters only, completed
    /// with the synthesized glyphs.
    fn synthesized(width: u32, height: u32) -> Font {
        let mut font = Font::parse(psf2(width, height, 1, Some(&[b" "]))).unwrap();
        font.synthesize_missing();
        font
    }

    /// Asserts that exactly the pixels inside the given rectangle (in pixels,
    /// end excluded) are set.
    fn assert_rectangle(font: &Font, ch: char, (x0, y0, x1, y1): (usize, usize, usize, usize)) {
        let glyph = font
            .glyph(ch)
            .unwrap_or_else(|| panic!("No glyph for {ch:?}"));
        for y in 0..font.height() {
            for x in 0..font.width() {
                let inside = (x0..x1).contains(&x) && (y0..y1).contains(&y);
                assert_eq!(
                    glyph.is_set(x, y),
                    inside,
                    "Pixel ({x}, {y}) of {ch:?} (U+{:04X})",
                    ch as u32
                );
            }
        }
    }

    #[ktest]
    fn block_elements_fill_their_fraction_of_the_cell() {
        let font = synthesized(8, 16);
        assert_rectangle(&font, '▀', (0, 0, 8, 8)); // upper half
        assert_rectangle(&font, '█', (0, 0, 8, 16)); // full block
        assert_rectangle(&font, '▌', (0, 0, 4, 16)); // left half
        assert_rectangle(&font, '▐', (4, 0, 8, 16)); // right half
        assert_rectangle(&font, '▔', (0, 0, 8, 2)); // upper one eighth
        assert_rectangle(&font, '▕', (7, 0, 8, 16)); // right one eighth
        // Lower one to eight eighths (U+2581 to U+2588).
        for (i, ch) in ('▁'..='█').enumerate() {
            let eighths = i + 1;
            assert_rectangle(&font, ch, (0, 16 - 2 * eighths, 8, 16));
        }
        // Left seven to one eighths (U+2589 to U+258F).
        for (i, ch) in ('▉'..='▏').enumerate() {
            let eighths = 7 - i;
            assert_rectangle(&font, ch, (0, 0, eighths, 16));
        }
    }

    #[ktest]
    fn quadrants_fill_their_quarters_of_the_cell() {
        let font = synthesized(8, 16);
        // The quarters of each character from U+2596 to U+259F, in the order
        // upper left, upper right, lower left, lower right (Unicode names).
        let quadrants = [
            ('▖', [false, false, true, false]),
            ('▗', [false, false, false, true]),
            ('▘', [true, false, false, false]),
            ('▙', [true, false, true, true]),
            ('▚', [true, false, false, true]),
            ('▛', [true, true, true, false]),
            ('▜', [true, true, false, true]),
            ('▝', [false, true, false, false]),
            ('▞', [false, true, true, false]),
            ('▟', [false, true, true, true]),
        ];
        for (ch, quarters) in quadrants {
            let glyph = font.glyph(ch).unwrap();
            for y in 0..16 {
                for x in 0..8 {
                    let quarter = usize::from(y >= 8) * 2 + usize::from(x >= 4);
                    assert_eq!(
                        glyph.is_set(x, y),
                        quarters[quarter],
                        "Pixel ({x}, {y}) of {ch:?}"
                    );
                }
            }
        }
    }

    #[ktest]
    fn shades_have_the_expected_density() {
        let font = synthesized(8, 16);
        for (ch, quarters) in [('░', 1), ('▒', 2), ('▓', 3)] {
            let set = pixels(&font.glyph(ch).unwrap()).len();
            assert_eq!(set, 8 * 16 * quarters / 4, "Density of {ch:?}");
        }
    }

    #[ktest]
    fn braille_dots_are_in_their_cells() {
        let font = synthesized(8, 16);
        // The cell (column, row) of each dot, from dot 1 to dot 8 (bit 0 to 7 of
        // the offset from U+2800).
        let cells = [
            (0, 0),
            (0, 1),
            (0, 2),
            (1, 0),
            (1, 1),
            (1, 2),
            (0, 3),
            (1, 3),
        ];
        assert!(
            pixels(&font.glyph('\u{2800}').unwrap()).is_empty(),
            "The blank pattern is not blank"
        );
        for (dot, &(column, row)) in cells.iter().enumerate() {
            let ch = char::from_u32(0x2800 + (1 << dot)).unwrap();
            let set = pixels(&font.glyph(ch).unwrap());
            assert!(!set.is_empty(), "Dot {} is not drawn", dot + 1);
            assert!(
                set.iter().all(|&(x, y)| x / 4 == column && y / 4 == row),
                "Dot {} drawn outside of its cell",
                dot + 1
            );
        }
        // Each dot is a square in the middle of its 4x4 cell.
        for (dot, &(column, row)) in cells.iter().enumerate() {
            let ch = char::from_u32(0x2800 + (1 << dot)).unwrap();
            let (x, y) = (column * 4, row * 4);
            assert_rectangle(&font, ch, (x + 1, y + 1, x + 3, y + 3));
        }
        let all = pixels(&font.glyph('\u{28FF}').unwrap());
        let cells_drawn: BTreeSet<_> = all.iter().map(|&(x, y)| (x / 4, y / 4)).collect();
        assert_eq!(cells_drawn.len(), 8);
    }

    #[ktest]
    fn heavy_lines_are_thicker_than_light_lines() {
        // A font approximating the heavy lines with the light ones, as many
        // console fonts do.
        let mut data = psf2(8, 16, 2, Some(&["─━".as_bytes(), "│┃".as_bytes()])).to_vec();
        let glyphs = 32; // The glyphs follow the header.
        let mut bitmap = vec![0u8; 32];
        bitmap[7] = 0xFF; // horizontal line
        for row in &mut bitmap[16..] {
            *row = 0x10; // vertical line
        }
        data[glyphs..glyphs + 32].copy_from_slice(&bitmap);
        let mut font = Font::parse(leak(data)).unwrap();
        font.synthesize_missing();

        let count = |ch| pixels(&font.glyph(ch).unwrap()).len();
        assert!(
            count('━') > count('─'),
            "The heavy horizontal line is not thicker"
        );
        assert!(
            count('┃') > count('│'),
            "The heavy vertical line is not thicker"
        );
        let heavy = font.glyph('━').unwrap();
        assert!(
            (0..8).all(|x| heavy.is_set(x, 7)),
            "The heavy line does not cover the light one"
        );
        let heavy = font.glyph('┃').unwrap();
        assert!(
            (0..16).all(|y| heavy.is_set(3, y)),
            "The heavy line does not cover the light one"
        );

        // 3 pixels thick, centered on the light lines of a 8x16 cell (row 7
        // and column 3, where the console fonts draw them).
        assert_rectangle(&font, '━', (0, 6, 8, 9));
        assert_rectangle(&font, '┃', (2, 0, 5, 16));
    }

    #[ktest]
    fn heavy_lines_of_the_font_are_kept() {
        // The font has its own heavy lines, different from the light ones:
        // they are not approximations and must not be replaced.
        let table: [&[u8]; 4] = [
            "─".as_bytes(),
            "━".as_bytes(),
            "│".as_bytes(),
            "┃".as_bytes(),
        ];
        let mut font = Font::parse(psf2(8, 16, 4, Some(&table))).unwrap();
        font.synthesize_missing();
        assert_eq!(
            rows(&font.glyph('━').unwrap()).concat(),
            test_bitmap(1, 1, 16)
        );
        assert_eq!(
            rows(&font.glyph('┃').unwrap()).concat(),
            test_bitmap(3, 1, 16)
        );
    }

    #[ktest]
    fn synthesized_glyphs_leave_the_padding_bits_clear() {
        // The rows of a 6 pixels wide glyph are padded to a byte: the 2 bits
        // after the last pixel must stay clear, like in the glyphs of a font,
        // even for the patterns that would continue past the last pixel.
        let font = synthesized(6, 12);
        for ch in ('\u{2580}'..='\u{259F}').chain('\u{2800}'..='\u{28FF}') {
            let glyph = font.glyph(ch).unwrap();
            for y in 0..12 {
                assert_eq!(glyph.row(y)[0] & 0b11, 0, "Padding of {ch:?}, row {y}");
            }
        }
        for y in 0..12 {
            assert_eq!(font.glyph('█').unwrap().row(y), [0b1111_1100]);
        }
    }

    #[ktest]
    fn rows_of_wide_glyphs_have_several_bytes() {
        let font = Font::parse(psf2(16, 4, 2, None)).unwrap();
        let glyph = font.glyph('\u{1}').unwrap();
        let bitmap = test_bitmap(1, 2, 4);
        for y in 0..4 {
            assert_eq!(glyph.row(y), &bitmap[y * 2..y * 2 + 2], "Row {y}");
        }
    }

    #[ktest]
    fn first_character_after_latin_1_has_its_glyph() {
        // U+0100 is the first character that is not in the Latin-1 table of
        // the font, but in the list of the other characters.
        let table: [&[u8]; 2] = ["A".as_bytes(), "\u{100}".as_bytes()];
        let font = Font::parse(psf2(8, 8, 2, Some(&table))).unwrap();
        assert_eq!(
            rows(&font.glyph('\u{100}').unwrap()).concat(),
            test_bitmap(1, 1, 8)
        );
        assert!(font.glyph('\u{101}').is_none());
    }

    #[ktest]
    fn glyphs_of_the_font_are_kept() {
        // The font has its own full block: it must not be replaced.
        let mut data = psf2(8, 8, 1, Some(&["█".as_bytes()])).to_vec();
        let glyph = 32; // The glyph follows the header.
        data[glyph..glyph + 8].copy_from_slice(&[0x55; 8]);
        let mut font = Font::parse(leak(data)).unwrap();
        font.synthesize_missing();
        assert_eq!(rows(&font.glyph('█').unwrap()).concat(), [0x55; 8]);
    }

    #[ktest]
    fn synthesized_glyphs_scale_with_the_cell() {
        let font = synthesized(16, 32);
        assert_rectangle(&font, '▀', (0, 0, 16, 16));
        assert_rectangle(&font, '▐', (8, 0, 16, 32));
        assert_rectangle(&font, '▂', (0, 24, 16, 32));
    }

    // ---------------------------------------------------------------------------
    // Embedded fonts

    #[ktest]
    fn embedded_fonts_are_8x16() {
        for font in [Font::regular(), Font::bold()] {
            assert_eq!((font.width(), font.height()), (8, 16));
        }
    }

    #[ktest]
    fn embedded_fonts_cover_latin_1() {
        for font in [Font::regular(), Font::bold()] {
            for ch in (' '..='~').chain('\u{A0}'..='ÿ') {
                assert!(font.glyph(ch).is_some(), "No glyph for {ch:?}");
            }
            assert!(pixels(&font.glyph(' ').unwrap()).is_empty());
            assert!(!pixels(&font.glyph('A').unwrap()).is_empty());
        }
    }

    #[ktest]
    fn embedded_fonts_cover_the_characters_used_by_the_console() {
        for font in [Font::regular(), Font::bold()] {
            for ch in "─│┌┐└┘├┤┬┴┼━┃▁▂▃▄▅▆▇█⣿⠁".chars()
            {
                assert!(font.glyph(ch).is_some(), "No glyph for {ch:?}");
            }
        }
    }

    #[ktest]
    fn bold_font_differs_from_the_regular_font() {
        let (regular, bold) = (Font::regular(), Font::bold());
        let a = |font: &Font| pixels(&font.glyph('A').unwrap()).len();
        assert!(a(&bold) > a(&regular), "The bold 'A' is not bolder");
    }
}
