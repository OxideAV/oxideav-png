//! The `image-layer` frame record: an animation frame as a layer of
//! its canvas.
//!
//! The record is the one `oxideav-image` defines (`LayerRecord` in its
//! `src/layer.rs`, described under *Layers* → *Through the registry* in
//! its `ENGINEERING.md`); this crate reads and writes the same bytes
//! without depending on the gateway. It travels as a per-frame metadata
//! blob of kind [`LAYER_KIND`]:
//!
//! * the registry decoder attaches it under the `layers` option
//!   ([`crate::registry::DecoderOptions`]): each frame is then the
//!   file's own `fcTL` rectangle instead of the composited canvas;
//! * the registry encoder reads it from the frames it is sent and
//!   writes each as an `fcTL` rectangle with its offset, `dispose_op`
//!   and `blend_op`.
//!
//! Wire form, 28 bytes, little-endian:
//!
//! | bytes | field |
//! |---|---|
//! | 0 | version, `1` |
//! | 1 | disposal: `0` unspecified, `1` none, `2` background, `3` previous |
//! | 2 | blending: `0` over, `1` source |
//! | 3 | reserved, `0` |
//! | 4..8, 8..12 | canvas width, height (`u32`; `0` = the stream's) |
//! | 12..16, 16..20 | offset x, y (`i32`) |
//! | 20..24, 24..28 | picture width, height (`u32`) |
//!
//! The canvas is the stream's `width × height` (the file's `IHDR`); the
//! records this crate writes leave the canvas words at `0`. A frame's
//! plane holds the record's `width × height`, not the stream's.
//!
//! APNG stores every field of the record (W3C PNG3 §11.3.6.2 `fcTL`):
//!
//! | record | `fcTL` |
//! |---|---|
//! | offset x, y | `x_offset`, `y_offset` |
//! | picture width, height | `width`, `height` |
//! | disposal none / background / previous | `dispose_op` 0 / 1 / 2 |
//! | disposal unspecified | `APNG_DISPOSE_OP_NONE` (the format has no fourth value; it reads back as *none*) |
//! | blending source / over | `blend_op` 0 / 1 |
//!
//! `APNG_DISPOSE_OP_BACKGROUND` clears the rectangle to fully
//! transparent black, whatever a `bKGD` chunk says. The region of an
//! `fcTL` "may not fall outside of the default image": a record with a
//! negative offset, or one reaching past the canvas, cannot be written
//! and is an encode error (clip the layer to the canvas first).

use crate::apng::{Blend, Disposal, Fctl};
use crate::error::{PngError, Result};

/// The metadata-blob kind of the record.
pub const LAYER_KIND: &str = "image-layer";

/// Length of the record's wire form.
pub const LAYER_RECORD_LEN: usize = 28;

/// The record of the frame `fctl` describes: its offset, own size,
/// disposal and blending, canvas words `0` (the stream's canvas).
pub fn record_from_fctl(fctl: &Fctl) -> [u8; LAYER_RECORD_LEN] {
    let mut out = [0u8; LAYER_RECORD_LEN];
    out[0] = 1;
    out[1] = match fctl.dispose_op {
        Disposal::None => 1,
        Disposal::Background => 2,
        Disposal::Previous => 3,
    };
    out[2] = u8::from(fctl.blend_op == Blend::Source);
    // Canvas words stay 0. The offsets are `u32` in the file and `i32`
    // in the record: `Fctl::validate_within_canvas` holds them inside a
    // canvas whose sides are below 2^31 (W3C PNG3 §11.2.1).
    out[12..16].copy_from_slice(&fctl.x_offset.to_le_bytes());
    out[16..20].copy_from_slice(&fctl.y_offset.to_le_bytes());
    out[20..24].copy_from_slice(&fctl.width.to_le_bytes());
    out[24..28].copy_from_slice(&fctl.height.to_le_bytes());
    out
}

/// The `fcTL` a record asks for on a `canvas_width × canvas_height`
/// canvas: sequence number 0 and a zero delay (set them with
/// [`Fctl::with_delay`] and the `sequence_number` field), the record's
/// region and ops.
///
/// `InvalidData` for bytes that are not a record (another length or
/// version, an unknown disposal or blending code, a non-zero reserved
/// byte, a picture with a zero side), for canvas words that are neither
/// `0` nor the canvas, and for a region APNG cannot store: a negative
/// offset, or one reaching past the canvas.
pub fn fctl_from_record(record: &[u8], canvas_width: u32, canvas_height: u32) -> Result<Fctl> {
    let bytes: &[u8; LAYER_RECORD_LEN] = record.try_into().map_err(|_| {
        PngError::invalid(format!(
            "PNG: image-layer record is {} bytes, expected {LAYER_RECORD_LEN}",
            record.len()
        ))
    })?;
    if bytes[0] != 1 {
        return Err(PngError::invalid(format!(
            "PNG: image-layer record version {}, expected 1",
            bytes[0]
        )));
    }
    let dispose_op = match bytes[1] {
        // Unspecified acts as "leave in place".
        0 | 1 => Disposal::None,
        2 => Disposal::Background,
        3 => Disposal::Previous,
        other => {
            return Err(PngError::invalid(format!(
                "PNG: image-layer record disposal code {other}, expected 0..=3"
            )));
        }
    };
    let blend_op = match bytes[2] {
        0 => Blend::Over,
        1 => Blend::Source,
        other => {
            return Err(PngError::invalid(format!(
                "PNG: image-layer record blending code {other}, expected 0 or 1"
            )));
        }
    };
    if bytes[3] != 0 {
        return Err(PngError::invalid(
            "PNG: image-layer record reserved byte is not 0",
        ));
    }
    let word = |i: usize| [bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]];
    let (cw, ch) = (u32::from_le_bytes(word(4)), u32::from_le_bytes(word(8)));
    let (x, y) = (i32::from_le_bytes(word(12)), i32::from_le_bytes(word(16)));
    let (width, height) = (u32::from_le_bytes(word(20)), u32::from_le_bytes(word(24)));
    if width == 0 || height == 0 {
        return Err(PngError::invalid(format!(
            "PNG: image-layer record names a {width}x{height} picture"
        )));
    }
    if (cw != 0 && cw != canvas_width) || (ch != 0 && ch != canvas_height) {
        return Err(PngError::invalid(format!(
            "PNG: image-layer record is on a {cw}x{ch} canvas, the stream is \
             {canvas_width}x{canvas_height} (leave the canvas words 0 for the stream's)"
        )));
    }
    let inside = |offset: i32, side: u32, canvas: u32| {
        u32::try_from(offset).is_ok_and(|o| u64::from(o) + u64::from(side) <= u64::from(canvas))
    };
    if !inside(x, width, canvas_width) || !inside(y, height, canvas_height) {
        return Err(PngError::invalid(format!(
            "PNG: layer {width}x{height}{x:+}{y:+} falls outside the \
             {canvas_width}x{canvas_height} canvas; an fcTL region may not \
             (W3C PNG3 §11.3.6.2) — clip the layer to the canvas"
        )));
    }
    Ok(Fctl::new(0, width, height)
        .with_offset(x as u32, y as u32)
        .with_dispose_op(dispose_op)
        .with_blend_op(blend_op))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_bytes_are_the_documented_layout() {
        let fctl = Fctl::new(7, 0x0102, 3)
            .with_offset(5, 0x000A_0B0C)
            .with_dispose_op(Disposal::Previous)
            .with_blend_op(Blend::Over);
        #[rustfmt::skip]
        let expected: [u8; 28] = [
            1, 3, 0, 0,             // version, previous, over, reserved
            0, 0, 0, 0, 0, 0, 0, 0, // canvas: the stream's
            5, 0, 0, 0,             // x
            0x0C, 0x0B, 0x0A, 0,    // y
            0x02, 0x01, 0, 0,       // width
            3, 0, 0, 0,             // height
        ];
        assert_eq!(record_from_fctl(&fctl), expected);
        let back = fctl_from_record(&expected, 0x000A_0B0C + 3, 0x000A_0B0C + 3).unwrap();
        assert_eq!((back.x_offset, back.y_offset), (5, 0x000A_0B0C));
        assert_eq!((back.width, back.height), (0x0102, 3));
        assert_eq!(back.dispose_op, Disposal::Previous);
        assert_eq!(back.blend_op, Blend::Over);
        assert_eq!((back.sequence_number, back.delay_num), (0, 0));
    }

    #[test]
    fn every_op_maps_both_ways() {
        for (dispose, code) in [
            (Disposal::None, 1),
            (Disposal::Background, 2),
            (Disposal::Previous, 3),
        ] {
            for (blend, bcode) in [(Blend::Over, 0), (Blend::Source, 1)] {
                let f = Fctl::new(0, 2, 2)
                    .with_dispose_op(dispose)
                    .with_blend_op(blend);
                let r = record_from_fctl(&f);
                assert_eq!((r[1], r[2]), (code, bcode));
                let back = fctl_from_record(&r, 2, 2).unwrap();
                assert_eq!((back.dispose_op, back.blend_op), (dispose, blend));
            }
        }
        // Unspecified is written as "none".
        let mut r = record_from_fctl(&Fctl::new(0, 2, 2));
        r[1] = 0;
        assert_eq!(
            fctl_from_record(&r, 2, 2).unwrap().dispose_op,
            Disposal::None
        );
    }

    #[test]
    fn hostile_records_are_refused() {
        let good = record_from_fctl(&Fctl::new(0, 4, 4).with_offset(1, 1));
        assert!(fctl_from_record(&good, 5, 5).is_ok());
        // Canvas words naming the stream's canvas are the same record.
        let mut named = good;
        named[4..8].copy_from_slice(&5u32.to_le_bytes());
        named[8..12].copy_from_slice(&5u32.to_le_bytes());
        assert!(fctl_from_record(&named, 5, 5).is_ok());
        assert!(fctl_from_record(&named, 6, 5).is_err(), "another canvas");

        assert!(fctl_from_record(&good[..27], 5, 5).is_err(), "short");
        assert!(fctl_from_record(&[good.as_slice(), &[0]].concat(), 5, 5).is_err());
        assert!(fctl_from_record(&[], 5, 5).is_err());
        for (at, value) in [(0, 2u8), (0, 0), (1, 4), (2, 2), (3, 1)] {
            let mut r = good;
            r[at] = value;
            assert!(fctl_from_record(&r, 5, 5).is_err(), "byte {at} = {value}");
        }
        // Zero sides.
        for at in [20, 24] {
            let mut r = good;
            r[at..at + 4].copy_from_slice(&0u32.to_le_bytes());
            assert!(fctl_from_record(&r, 5, 5).is_err());
        }
        // Past the canvas, negative, and sums that would wrap.
        assert!(fctl_from_record(&good, 4, 5).is_err());
        assert!(fctl_from_record(&good, 5, 4).is_err());
        let mut r = good;
        r[12..16].copy_from_slice(&(-1i32).to_le_bytes());
        assert!(fctl_from_record(&r, 5, 5).is_err());
        let mut r = good;
        r[16..20].copy_from_slice(&i32::MAX.to_le_bytes());
        r[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(fctl_from_record(&r, u32::MAX, u32::MAX).is_err());
    }
}
