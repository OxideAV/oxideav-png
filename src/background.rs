//! The `bKGD` chunk as the container's `background_color` metadata.
//!
//! The demuxer reports a file's `bKGD` (W3C PNG3 §11.3.4.1) as the
//! `("background_color", value)` pair and the muxer writes the pair it
//! is handed back as a `bKGD` chunk. The value is the one
//! `oxideav-image` defines for the key (`BACKGROUND_COLOR_KEY`,
//! `parse_background` / `format_background` in its `src/layer.rs`):
//! straight RGBA in hexadecimal, `#rrggbbaa` at 8 bits a channel or
//! `#rrrrggggbbbbaaaa` at 16; `#rrggbb` is read as opaque, the `#` is
//! optional and either case is read.
//!
//! Reading: the chunk's samples are scaled to 16 bits (`v × 65535 /
//! (2^depth − 1)`, exact for every PNG depth), a grey level becomes
//! `r = g = b`, a palette index its `PLTE` entry; `bKGD` has no alpha,
//! so the colour is opaque. The short form is written when every
//! channel is an 8-bit value widened.
//!
//! Writing, into the file's own colour type and depth:
//!
//! | file | `bKGD` |
//! |---|---|
//! | truecolour (types 2, 6) | the three channels scaled to the bit depth, rounded to nearest |
//! | greyscale (types 0, 4) | the channel when `r = g = b`, else the luma `(299 r + 587 g + 114 b) / 1000`, scaled to the bit depth |
//! | indexed (type 3) | the index of the nearest `PLTE` entry (squared distance at 8 bits; the first of equals) |
//!
//! The alpha of the value is not stored: a fully transparent value
//! (alpha 0) means "no background" and writes no chunk (a `bKGD` the
//! packets carry is removed), any other alpha writes the colour as
//! opaque.
//!
//! `bKGD` is the colour a viewer may show the image against. It is not
//! the APNG output buffer's start state, nor what
//! `APNG_DISPOSE_OP_BACKGROUND` restores: both are fully transparent
//! black whatever the chunk says (§11.3.6.2).

use crate::chunk::{ChunkRef, PNG_MAGIC, write_chunk};
use crate::decoder::{Ihdr, parse_all_chunks};
use crate::error::{PngError, Result};
use crate::metadata::Bkgd;

/// The container metadata key.
pub(crate) const KEY: &str = "background_color";

/// A `background_color` value as straight 16-bit RGBA.
pub(crate) fn parse(value: &str) -> Result<[u16; 4]> {
    let bad = || {
        PngError::invalid(format!(
            "PNG muxer: background_color got {value:?}; expected #rrggbb, #rrggbbaa \
             or #rrrrggggbbbbaaaa"
        ))
    };
    let hex = value.trim();
    let hex = hex.strip_prefix('#').unwrap_or(hex);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let channel = |i: usize, digits: usize| {
        u16::from_str_radix(&hex[i * digits..(i + 1) * digits], 16).map_err(|_| bad())
    };
    match hex.len() {
        6 | 8 => {
            let mut out = [u16::MAX; 4];
            for (i, o) in out.iter_mut().enumerate().take(hex.len() / 2) {
                *o = channel(i, 2)? * 257;
            }
            Ok(out)
        }
        16 => {
            let mut out = [0u16; 4];
            for (i, o) in out.iter_mut().enumerate() {
                *o = channel(i, 4)?;
            }
            Ok(out)
        }
        _ => Err(bad()),
    }
}

/// The value of `rgba`: `#rrggbbaa` when every channel is an 8-bit
/// value widened, else `#rrrrggggbbbbaaaa`.
pub(crate) fn format(rgba: [u16; 4]) -> String {
    if rgba.iter().all(|c| c % 257 == 0) {
        let [r, g, b, a] = rgba.map(|c| c / 257);
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    } else {
        let [r, g, b, a] = rgba;
        format!("#{r:04x}{g:04x}{b:04x}{a:04x}")
    }
}

/// Largest sample of an image of `ihdr`'s bit depth.
fn max_sample(ihdr: &Ihdr) -> u32 {
    (1u32 << ihdr.bit_depth.min(16)) - 1
}

/// The colour of the file's `bKGD` chunk as straight 16-bit RGBA
/// (opaque). `None` without a chunk, and for one that does not parse
/// or names a palette entry the file does not have.
pub(crate) fn rgba_of(chunks: &[ChunkRef<'_>], ihdr: &Ihdr) -> Option<[u16; 4]> {
    let body = chunks.iter().find(|c| c.is_type(b"bKGD"))?.data;
    let max = max_sample(ihdr);
    let wide = |v: u16| ((u32::from(v) * 65_535 + max / 2) / max) as u16;
    let [r, g, b] = match Bkgd::parse(body, ihdr.colour_type, ihdr.bit_depth).ok()? {
        Bkgd::Grayscale(v) => [wide(v); 3],
        Bkgd::Rgb(r, g, b) => [wide(r), wide(g), wide(b)],
        Bkgd::Palette(index) => {
            let plte = chunks.iter().find(|c| c.is_type(b"PLTE"))?.data;
            let entry = plte.get(usize::from(index) * 3..usize::from(index) * 3 + 3)?;
            [entry[0], entry[1], entry[2]].map(|v| u16::from(v) * 257)
        }
    };
    Some([r, g, b, u16::MAX])
}

/// The `bKGD` body that stores `rgba` in a file of `ihdr`'s colour type
/// and depth (see the module table); `None` when the file cannot hold
/// one (an indexed file without a usable `PLTE`).
fn body_of(rgba: [u16; 4], ihdr: &Ihdr, plte: Option<&[u8]>) -> Option<Vec<u8>> {
    let max = max_sample(ihdr);
    let narrow = |v: u32| ((v * max + 32_767) / 65_535) as u16;
    let [r, g, b] = [rgba[0], rgba[1], rgba[2]].map(u32::from);
    let bkgd = match ihdr.colour_type {
        0 | 4 => {
            let grey = if r == g && g == b {
                r
            } else {
                (299 * r + 587 * g + 114 * b + 500) / 1000
            };
            Bkgd::Grayscale(narrow(grey))
        }
        2 | 6 => Bkgd::Rgb(narrow(r), narrow(g), narrow(b)),
        3 => {
            let want = [r, g, b].map(|v| ((v + 128) / 257) as i32);
            let index = plte?
                .as_chunks::<3>()
                .0
                .iter()
                .take(1 << ihdr.bit_depth.min(8))
                .enumerate()
                .min_by_key(|(_, e)| {
                    (0..3)
                        .map(|c| (i32::from(e[c]) - want[c]).pow(2))
                        .sum::<i32>()
                })?
                .0;
            Bkgd::Palette(index as u8)
        }
        _ => return None,
    };
    Some(bkgd.to_bytes())
}

/// `file` with its background set to `rgba`: a `bKGD` chunk storing the
/// colour ahead of the image data, in place of any the file has; no
/// `bKGD` at all for a fully transparent `rgba`. A file whose `bKGD`
/// already reads as `rgba` comes back byte for byte, so handing the
/// muxer the pair the demuxer reported changes nothing.
pub(crate) fn apply(file: &[u8], rgba: [u16; 4]) -> Result<Vec<u8>> {
    let chunks = parse_all_chunks(file)?;
    let ihdr = Ihdr::parse(
        chunks
            .iter()
            .find(|c| c.is_type(b"IHDR"))
            .ok_or_else(|| PngError::invalid("PNG muxer: packet missing IHDR"))?
            .data,
    )?;
    let transparent = rgba[3] == 0;
    let current = rgba_of(&chunks, &ihdr);
    let opaque = [rgba[0], rgba[1], rgba[2], u16::MAX];
    if (transparent && !chunks.iter().any(|c| c.is_type(b"bKGD")))
        || (!transparent && current == Some(opaque))
    {
        return Ok(file.to_vec());
    }
    let plte = chunks.iter().find(|c| c.is_type(b"PLTE")).map(|c| c.data);
    let body = if transparent {
        None
    } else {
        body_of(rgba, &ihdr, plte)
    };
    // "After PLTE; before IDAT" (§5.6 Table 7): ahead of the first
    // IDAT, and of the fcTL that claims it when one stands right
    // before it.
    let mut at = chunks
        .iter()
        .position(|c| c.is_type(b"IDAT"))
        .unwrap_or(chunks.len());
    if at > 0 && chunks[at - 1].is_type(b"fcTL") {
        at -= 1;
    }
    let mut out = Vec::with_capacity(file.len() + 18);
    out.extend_from_slice(&PNG_MAGIC);
    for (i, c) in chunks.iter().enumerate() {
        if i == at
            && let Some(body) = &body
        {
            write_chunk(&mut out, b"bKGD", body);
        }
        if !c.is_type(b"bKGD") {
            write_chunk(&mut out, &c.chunk_type, c.data);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ihdr(colour_type: u8, bit_depth: u8) -> Ihdr {
        let mut raw = [0u8; 13];
        raw[3] = 1;
        raw[7] = 1;
        raw[8] = bit_depth;
        raw[9] = colour_type;
        Ihdr::parse(&raw).unwrap()
    }

    #[test]
    fn values_parse_and_format() {
        assert_eq!(parse("#102030").unwrap(), [0x1010, 0x2020, 0x3030, 0xFFFF]);
        assert_eq!(parse("10203040").unwrap(), [0x1010, 0x2020, 0x3030, 0x4040]);
        assert_eq!(
            parse(" #0001000200030004 ").unwrap(),
            [1, 2, 3, 4],
            "16-bit form"
        );
        assert_eq!(parse("#AbCdEf").unwrap(), parse("#abcdef").unwrap());
        for bad in ["", "#", "#12345", "#1234567", "red", "#gg0000", "#+1+2+3"] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(format([0x1010, 0x2020, 0x3030, 0xFFFF]), "#102030ff");
        assert_eq!(format([1, 2, 3, 0xFFFF]), "#000100020003ffff");
        for v in ["#102030ff", "#000100020003ffff"] {
            assert_eq!(format(parse(v).unwrap()), v);
        }
    }

    #[test]
    fn bodies_follow_the_colour_type_and_depth() {
        let c = [0x8080, 0x4040, 0xFFFF, 0xFFFF];
        assert_eq!(
            body_of(c, &ihdr(2, 8), None).unwrap(),
            [0, 0x80, 0, 0x40, 0, 0xFF]
        );
        assert_eq!(
            body_of(c, &ihdr(6, 16), None).unwrap(),
            [0x80, 0x80, 0x40, 0x40, 0xFF, 0xFF]
        );
        // Grey: the channel when r = g = b, at the file's depth.
        let grey = [0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF];
        assert_eq!(body_of(grey, &ihdr(0, 1), None).unwrap(), [0, 1]);
        assert_eq!(body_of(grey, &ihdr(0, 4), None).unwrap(), [0, 15]);
        assert_eq!(body_of(grey, &ihdr(4, 16), None).unwrap(), [0xFF, 0xFF]);
        // Else the luma: pure green is 587 / 1000 of full scale.
        let green = [0, 0xFFFF, 0, 0xFFFF];
        assert_eq!(body_of(green, &ihdr(0, 8), None).unwrap(), [0, 150]);
        // Indexed: the nearest entry, the first of equals.
        let plte = [0, 0, 0, 250, 0, 0, 255, 0, 0, 250, 0, 0];
        let red = [0xFAFA, 0, 0, 0xFFFF];
        assert_eq!(body_of(red, &ihdr(3, 8), Some(&plte)).unwrap(), [1]);
        assert_eq!(body_of(red, &ihdr(3, 8), None), None);
        // A 1-bit indexed file can name its first two entries only.
        assert_eq!(body_of(red, &ihdr(3, 1), Some(&plte)).unwrap(), [1]);
        let bright = [0xFFFF, 0, 0, 0xFFFF];
        assert_eq!(body_of(bright, &ihdr(3, 1), Some(&plte)).unwrap(), [1]);
    }
}
