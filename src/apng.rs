//! APNG (Animated PNG) support — `acTL`, `fcTL`, `fdAT` chunks.
//!
//! Spec: <https://wiki.mozilla.org/APNG_Specification>.
//!
//! Layout (simplified): after `IHDR`, an `acTL` chunk announces the animation
//! (`num_frames` + `num_plays` = loop count, 0 = infinite). Each subsequent
//! animation frame is bracketed by an `fcTL` chunk (frame position + delay +
//! disposal/blend modes) and one or more data chunks (`IDAT` for the first
//! frame if it's also the default image, otherwise `fdAT`). Every `fcTL` and
//! `fdAT` starts with a 4-byte sequence number that monotonically increases
//! across the file.

use crate::error::{PngError as Error, Result};

/// `acTL` — animation control chunk (8 bytes total).
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Actl {
    pub num_frames: u32,
    /// 0 → loop forever.
    pub num_plays: u32,
}

impl Actl {
    /// Build an `acTL` record from its two wire fields (`num_frames`, `num_plays`; `0` plays = loop forever).
    pub fn new(num_frames: u32, num_plays: u32) -> Self {
        Self {
            num_frames,
            num_plays,
        }
    }

    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() != 8 {
            return Err(Error::invalid(format!(
                "PNG acTL: expected 8 bytes, got {}",
                data.len()
            )));
        }
        Ok(Self {
            num_frames: u32::from_be_bytes([data[0], data[1], data[2], data[3]]),
            num_plays: u32::from_be_bytes([data[4], data[5], data[6], data[7]]),
        })
    }

    pub fn to_bytes(&self) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[0..4].copy_from_slice(&self.num_frames.to_be_bytes());
        out[4..8].copy_from_slice(&self.num_plays.to_be_bytes());
        out
    }
}

/// Disposal method after a frame is displayed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposal {
    /// No disposal — next frame drawn on top of this one.
    None = 0,
    /// Clear the frame region to fully transparent black before the next frame.
    Background = 1,
    /// Restore the frame region to its state before this frame was drawn.
    Previous = 2,
}

/// Blend mode for this frame over the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    /// Overwrite (all pixels including alpha replace the canvas).
    Source = 0,
    /// Standard "over" alpha blending.
    Over = 1,
}

/// `fcTL` — frame control chunk (26 bytes payload).
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Fctl {
    pub sequence_number: u32,
    pub width: u32,
    pub height: u32,
    pub x_offset: u32,
    pub y_offset: u32,
    pub delay_num: u16,
    pub delay_den: u16,
    pub dispose_op: Disposal,
    pub blend_op: Blend,
}

impl Fctl {
    /// Build an `fcTL` record for a `width × height` frame at offset
    /// (0, 0) with a zero delay (`delay_num = 0`, `delay_den = 100`),
    /// `Disposal::None` and `Blend::Source`; chain the `with_*` setters
    /// for the remaining wire fields (W3C PNG3 §11.3.6.1).
    pub fn new(sequence_number: u32, width: u32, height: u32) -> Self {
        Self {
            sequence_number,
            width,
            height,
            x_offset: 0,
            y_offset: 0,
            delay_num: 0,
            delay_den: 100,
            dispose_op: Disposal::None,
            blend_op: Blend::Source,
        }
    }

    /// Place the frame region at (`x_offset`, `y_offset`) on the canvas.
    pub fn with_offset(mut self, x_offset: u32, y_offset: u32) -> Self {
        self.x_offset = x_offset;
        self.y_offset = y_offset;
        self
    }

    /// Set the frame duration as the rational `delay_num / delay_den`
    /// seconds (`delay_den = 0` means 100 per the spec).
    pub fn with_delay(mut self, delay_num: u16, delay_den: u16) -> Self {
        self.delay_num = delay_num;
        self.delay_den = delay_den;
        self
    }

    /// Set the disposal applied after the frame is shown.
    pub fn with_dispose_op(mut self, dispose_op: Disposal) -> Self {
        self.dispose_op = dispose_op;
        self
    }

    /// Set how the frame blends onto the canvas.
    pub fn with_blend_op(mut self, blend_op: Blend) -> Self {
        self.blend_op = blend_op;
        self
    }

    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() != 26 {
            return Err(Error::invalid(format!(
                "PNG fcTL: expected 26 bytes, got {}",
                data.len()
            )));
        }
        let sequence_number = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        let width = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
        let height = u32::from_be_bytes([data[8], data[9], data[10], data[11]]);
        let x_offset = u32::from_be_bytes([data[12], data[13], data[14], data[15]]);
        let y_offset = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
        let delay_num = u16::from_be_bytes([data[20], data[21]]);
        let delay_den = u16::from_be_bytes([data[22], data[23]]);
        let dispose_op = match data[24] {
            0 => Disposal::None,
            1 => Disposal::Background,
            2 => Disposal::Previous,
            o => return Err(Error::invalid(format!("PNG fcTL: bad dispose_op {o}"))),
        };
        let blend_op = match data[25] {
            0 => Blend::Source,
            1 => Blend::Over,
            o => return Err(Error::invalid(format!("PNG fcTL: bad blend_op {o}"))),
        };
        // delay_den == 0 means 100 per the spec.
        let delay_den = if delay_den == 0 { 100 } else { delay_den };
        Ok(Self {
            sequence_number,
            width,
            height,
            x_offset,
            y_offset,
            delay_num,
            delay_den,
            dispose_op,
            blend_op,
        })
    }

    pub fn to_bytes(&self) -> [u8; 26] {
        let mut out = [0u8; 26];
        out[0..4].copy_from_slice(&self.sequence_number.to_be_bytes());
        out[4..8].copy_from_slice(&self.width.to_be_bytes());
        out[8..12].copy_from_slice(&self.height.to_be_bytes());
        out[12..16].copy_from_slice(&self.x_offset.to_be_bytes());
        out[16..20].copy_from_slice(&self.y_offset.to_be_bytes());
        out[20..22].copy_from_slice(&self.delay_num.to_be_bytes());
        out[22..24].copy_from_slice(&self.delay_den.to_be_bytes());
        out[24] = self.dispose_op as u8;
        out[25] = self.blend_op as u8;
        out
    }

    /// Enforce the W3C PNG 3rd Edition §11.3.6.1 frame-region constraints
    /// against the canvas (IHDR) dimensions.
    ///
    /// Two rules from the `fcTL` description apply:
    ///
    /// * "`width` and `height` … must be greater than zero." A zero-extent
    ///   frame names no pixels and cannot be rendered.
    /// * "This region may not fall outside of the default image; thus
    ///   `x_offset` plus `width` must not be greater than the IHDR `width`;
    ///   similarly `y_offset` plus `height` must not be greater than the
    ///   IHDR `height`."
    ///
    /// The two sums are computed in `u64` so the `u32 + u32` addition cannot
    /// wrap a frame whose offset/extent are individually in range but whose
    /// sum exceeds `u32::MAX` past the canvas bound.
    pub fn validate_within_canvas(&self, canvas_width: u32, canvas_height: u32) -> Result<()> {
        if self.width == 0 || self.height == 0 {
            return Err(Error::invalid(format!(
                "PNG fcTL: frame width/height must be greater than zero (got {}x{})",
                self.width, self.height
            )));
        }
        let right = self.x_offset as u64 + self.width as u64;
        if right > canvas_width as u64 {
            return Err(Error::invalid(format!(
                "PNG fcTL: x_offset ({}) + width ({}) = {} exceeds canvas width {}",
                self.x_offset, self.width, right, canvas_width
            )));
        }
        let bottom = self.y_offset as u64 + self.height as u64;
        if bottom > canvas_height as u64 {
            return Err(Error::invalid(format!(
                "PNG fcTL: y_offset ({}) + height ({}) = {} exceeds canvas height {}",
                self.y_offset, self.height, bottom, canvas_height
            )));
        }
        Ok(())
    }

    /// Delay converted to centiseconds (1/100s), matching our APNG time base.
    pub fn delay_centiseconds(&self) -> u32 {
        // delay_num / delay_den seconds → * 100.
        let num = self.delay_num as u64 * 100;
        (num / self.delay_den.max(1) as u64) as u32
    }

    /// The exact delay, `delay_num / delay_den` seconds (a zero
    /// denominator — never produced by [`Self::parse`], which already
    /// substitutes 100 per §11.3.6.2 — is treated as 100 here too).
    pub fn delay_duration(&self) -> std::time::Duration {
        let den = if self.delay_den == 0 {
            100
        } else {
            u64::from(self.delay_den)
        };
        let micros = u64::from(self.delay_num) * 1_000_000 / den;
        std::time::Duration::from_micros(micros)
    }
}

/// Whether playing `frames` (the `fcTL` records of an animation, in
/// order) on a `canvas_width × canvas_height` output buffer ever shows
/// a pixel no frame has drawn — a pixel still in the buffer's cleared
/// state, "fully transparent black" (W3C PNG3 §4.9.3, §11.3.6.2).
///
/// The answer is for frames whose own pixels cannot be fully
/// transparent (a colour type without alpha and no `tRNS` entry or key
/// that could stand for the cleared state): for those, a frame hides
/// everything under its region whatever its `blend_op`, so the only
/// transparency a viewer can see is the cleared buffer itself. It is
/// what decides whether the composited pictures of such an animation
/// need an alpha channel the file's colour type does not have.
///
/// The buffer is cleared before the first frame, so the walk keeps one
/// rectangle — the part of the buffer that may still be cleared when
/// the next frame is drawn:
///
/// * before the first frame it is the whole canvas;
/// * a frame whose region does not contain that rectangle is shown
///   with cleared pixels around or beside it: the answer is `true`;
/// * otherwise the frame covers it, and its `dispose_op` gives the
///   rectangle for the next frame: none for `APNG_DISPOSE_OP_NONE`,
///   the frame's own region for `APNG_DISPOSE_OP_BACKGROUND`, and the
///   rectangle as it was for `APNG_DISPOSE_OP_PREVIOUS` (the region
///   goes back to what it held, cleared part included; on the first
///   frame that is the cleared canvas, the §11.3.6.2 rule that reads
///   it as `APNG_DISPOSE_OP_BACKGROUND`).
///
/// So an animation shows the cleared buffer when its first frame is
/// smaller than the canvas, or when a frame disposed of to background
/// (or a first frame disposed of to previous) is followed by a frame
/// that does not cover its region. Every play starts from a cleared
/// buffer and walks the same frames, so one walk answers for all of
/// them; the last frame's disposal is never seen. The walk is exact
/// and costs one comparison per frame.
pub fn shows_cleared_canvas(
    canvas_width: u32,
    canvas_height: u32,
    frames: impl IntoIterator<Item = Fctl>,
) -> bool {
    // (left, top, right, bottom), exclusive ends, in u64 so a hostile
    // offset + extent cannot wrap.
    type Rect = (u64, u64, u64, u64);
    let region = |f: &Fctl| -> Rect {
        let (x, y) = (u64::from(f.x_offset), u64::from(f.y_offset));
        (x, y, x + u64::from(f.width), y + u64::from(f.height))
    };
    let mut cleared: Option<Rect> = Some((0, 0, u64::from(canvas_width), u64::from(canvas_height)));
    for (i, f) in frames.into_iter().enumerate() {
        let r = region(&f);
        if let Some(c) = cleared {
            let empty = c.0 >= c.2 || c.1 >= c.3;
            if !empty && !(r.0 <= c.0 && r.1 <= c.1 && r.2 >= c.2 && r.3 >= c.3) {
                return true;
            }
        }
        cleared = match f.dispose_op {
            Disposal::None => None,
            Disposal::Background => Some(r),
            Disposal::Previous if i == 0 => Some(r),
            Disposal::Previous => cleared,
        };
    }
    false
}

/// Which APNG-sequenced chunk a [`SeqChunk`] entry came from. Both `fcTL` and
/// `fdAT` draw from the single shared sequence per W3C PNG 3rd Edition §4.9.2
/// ("Both chunk types share the sequence.").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeqKind {
    /// An `fcTL` chunk.
    Fctl,
    /// An `fdAT` chunk.
    Fdat,
}

/// One entry in the APNG sequence stream: which chunk it was and the 4-byte
/// sequence number it carried, presented in file order.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SeqChunk {
    pub(crate) kind: SeqKind,
    pub(crate) sequence_number: u32,
}

/// Validate the shared `fcTL` / `fdAT` sequence-number stream against the
/// W3C PNG 3rd Edition §4.9.2 ("Sequence numbers") `shall` requirements.
///
/// `entries` is the ordered list of every `fcTL` and `fdAT` chunk in the file
/// (in file order), each paired with the 4-byte sequence number it carried.
/// Three rules are enforced:
///
/// * "The first `fcTL` chunk shall contain sequence number 0" — the very first
///   sequenced chunk in the stream must be an `fcTL` *and* carry sequence
///   number 0. (An `fdAT` cannot precede the first `fcTL`: §4.9.1 requires each
///   frame to open with an `fcTL`, and the static-image `IDAT` is not part of
///   the shared sequence.)
/// * "the sequence numbers in the remaining `fcTL` and `fdAT` chunks shall be
///   in ascending order, with no gaps or duplicates." Because the numbering is
///   zero-based and contiguous, each successive entry must be exactly one
///   greater than its predecessor — a gap, a duplicate, or any descending step
///   is "out-of-order" and "Decoders shall treat out-of-order APNG chunks as
///   an error" (§13.2-adjacent normative text in §4.9.1).
///
/// An empty stream (no `fcTL` at all) is *not* an APNG by this function's
/// contract and is accepted here — the caller has already established animation
/// via the presence of `acTL`, and the no-frame case is rejected upstream.
pub(crate) fn validate_apng_sequence(entries: &[SeqChunk]) -> Result<()> {
    let Some(first) = entries.first() else {
        return Ok(());
    };
    if first.kind != SeqKind::Fctl {
        return Err(Error::invalid(
            "APNG sequence: the first sequenced chunk must be an fcTL \
             (W3C PNG3 §4.9.2: \"The first fcTL chunk shall contain \
             sequence number 0\")",
        ));
    }
    if first.sequence_number != 0 {
        return Err(Error::invalid(format!(
            "APNG sequence: the first fcTL must carry sequence number 0, \
             got {} (W3C PNG3 §4.9.2)",
            first.sequence_number
        )));
    }
    let mut expected: u32 = 1;
    for e in &entries[1..] {
        if e.sequence_number != expected {
            return Err(Error::invalid(format!(
                "APNG sequence: out-of-order chunk — expected sequence \
                 number {expected}, got {} (W3C PNG3 §4.9.2: ascending order, \
                 no gaps or duplicates)",
                e.sequence_number
            )));
        }
        // Contiguous numbering caps the stream at u32::MAX entries; the
        // increment cannot overflow within a 2^31-1-byte file, but saturate
        // defensively so a hostile count can't wrap `expected` back to a
        // value that would re-accept a duplicate.
        expected = expected.saturating_add(1);
    }
    Ok(())
}

/// Parse a single `fdAT` chunk. Returns `(sequence_number, compressed_bytes)`.
/// The first 4 bytes are a sequence number; the rest is raw IDAT-equivalent
/// compressed data.
pub(crate) fn parse_fdat(data: &[u8]) -> Result<(u32, &[u8])> {
    if data.len() < 4 {
        return Err(Error::invalid("PNG fdAT: too short for sequence number"));
    }
    let seq = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    Ok((seq, &data[4..]))
}

/// Build an `fdAT` chunk payload (sequence_number + compressed data).
pub(crate) fn build_fdat(seq: u32, compressed: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + compressed.len());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(compressed);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fctl_roundtrip() {
        let f = Fctl {
            sequence_number: 5,
            width: 16,
            height: 8,
            x_offset: 0,
            y_offset: 0,
            delay_num: 25,
            delay_den: 100,
            dispose_op: Disposal::Background,
            blend_op: Blend::Over,
        };
        let bytes = f.to_bytes();
        let back = Fctl::parse(&bytes).unwrap();
        assert_eq!(back.sequence_number, 5);
        assert_eq!(back.delay_num, 25);
        assert_eq!(back.delay_den, 100);
        assert_eq!(back.dispose_op, Disposal::Background);
        assert_eq!(back.blend_op, Blend::Over);
        assert_eq!(f.delay_centiseconds(), 25);
    }

    /// Build an `fcTL` with the given region and an otherwise inert body so
    /// the region-bounds tests below read at a glance.
    fn region_fctl(x: u32, y: u32, w: u32, h: u32) -> Fctl {
        Fctl {
            sequence_number: 0,
            width: w,
            height: h,
            x_offset: x,
            y_offset: y,
            delay_num: 1,
            delay_den: 100,
            dispose_op: Disposal::None,
            blend_op: Blend::Source,
        }
    }

    #[test]
    fn validate_accepts_frame_flush_with_canvas() {
        // A frame whose region exactly fills the canvas is in bounds:
        // x_offset + width == IHDR width, y_offset + height == IHDR height.
        assert!(
            region_fctl(0, 0, 100, 60)
                .validate_within_canvas(100, 60)
                .is_ok()
        );
        // A strictly-inside sub-region with non-zero offsets is fine too.
        assert!(
            region_fctl(10, 20, 80, 30)
                .validate_within_canvas(100, 60)
                .is_ok()
        );
    }

    #[test]
    fn validate_rejects_zero_extent() {
        // §11.3.6.1: "width and height … must be greater than zero."
        assert!(
            region_fctl(0, 0, 0, 10)
                .validate_within_canvas(100, 60)
                .is_err()
        );
        assert!(
            region_fctl(0, 0, 10, 0)
                .validate_within_canvas(100, 60)
                .is_err()
        );
    }

    #[test]
    fn validate_rejects_region_outside_canvas() {
        // x_offset + width must not exceed IHDR width.
        assert!(
            region_fctl(50, 0, 60, 10)
                .validate_within_canvas(100, 60)
                .is_err()
        );
        // y_offset + height must not exceed IHDR height.
        assert!(
            region_fctl(0, 40, 10, 30)
                .validate_within_canvas(100, 60)
                .is_err()
        );
        // Off-by-one over the right edge is rejected (101 > 100).
        assert!(
            region_fctl(1, 0, 100, 10)
                .validate_within_canvas(100, 60)
                .is_err()
        );
    }

    #[test]
    fn validate_offset_plus_extent_cannot_wrap() {
        // u32 addition would wrap to a tiny value; the u64 sum keeps the
        // out-of-bounds region rejected rather than slipping past the gate.
        assert!(
            region_fctl(u32::MAX, 0, 2, 1)
                .validate_within_canvas(u32::MAX, 1)
                .is_err()
        );
    }

    fn placed(x: u32, y: u32, w: u32, h: u32, dispose_op: Disposal) -> Fctl {
        Fctl::new(0, w, h)
            .with_offset(x, y)
            .with_dispose_op(dispose_op)
    }

    #[test]
    fn full_frames_never_show_the_cleared_canvas() {
        use Disposal::*;
        for ops in [[None, None, None], [Background, Previous, Background]] {
            let frames: Vec<Fctl> = ops.iter().map(|&d| placed(0, 0, 8, 6, d)).collect();
            assert!(!shows_cleared_canvas(8, 6, frames), "{ops:?}");
        }
        assert!(!shows_cleared_canvas(8, 6, []));
    }

    #[test]
    fn a_small_first_frame_shows_the_cleared_canvas() {
        assert!(shows_cleared_canvas(
            8,
            6,
            [placed(1, 0, 7, 6, Disposal::None)]
        ));
    }

    #[test]
    fn regions_over_a_kept_canvas_do_not() {
        use Disposal::*;
        // Sprites over a full first frame, left in place or put back.
        let frames = [
            placed(0, 0, 8, 6, None),
            placed(2, 1, 3, 3, None),
            placed(4, 2, 2, 2, Previous),
            placed(0, 0, 1, 1, None),
        ];
        assert!(!shows_cleared_canvas(8, 6, frames));
    }

    #[test]
    fn a_region_cleared_to_background_shows_unless_the_next_frame_covers_it() {
        use Disposal::*;
        let shown = [
            placed(0, 0, 8, 6, None),
            placed(2, 1, 3, 3, Background),
            placed(4, 2, 2, 2, None),
        ];
        assert!(shows_cleared_canvas(8, 6, shown));
        // The next frame covers the cleared region exactly, or more.
        for next in [placed(2, 1, 3, 3, None), placed(1, 0, 6, 5, None)] {
            let covered = [
                placed(0, 0, 8, 6, None),
                placed(2, 1, 3, 3, Background),
                next,
            ];
            assert!(!shows_cleared_canvas(8, 6, covered));
        }
        // Disposed of last: nothing is drawn after it in the play, and
        // the next play starts from a cleared canvas anyway.
        let last = [placed(0, 0, 8, 6, None), placed(2, 1, 3, 3, Background)];
        assert!(!shows_cleared_canvas(8, 6, last));
    }

    #[test]
    fn previous_puts_a_cleared_region_back() {
        use Disposal::*;
        // Frame 1 clears its region, frame 2 covers it and is disposed
        // of to previous: the region is cleared again under frame 3.
        let frames = [
            placed(0, 0, 8, 6, None),
            placed(2, 1, 3, 3, Background),
            placed(2, 1, 3, 3, Previous),
            placed(7, 5, 1, 1, None),
        ];
        assert!(shows_cleared_canvas(8, 6, frames));
        // A first frame disposed of to previous leaves a cleared canvas.
        let first = [placed(0, 0, 8, 6, Previous), placed(1, 1, 2, 2, None)];
        assert!(shows_cleared_canvas(8, 6, first));
        let first_covered = [placed(0, 0, 8, 6, Previous), placed(0, 0, 8, 6, None)];
        assert!(!shows_cleared_canvas(8, 6, first_covered));
    }

    fn fc(seq: u32) -> SeqChunk {
        SeqChunk {
            kind: SeqKind::Fctl,
            sequence_number: seq,
        }
    }
    fn fd(seq: u32) -> SeqChunk {
        SeqChunk {
            kind: SeqKind::Fdat,
            sequence_number: seq,
        }
    }

    #[test]
    fn sequence_accepts_contiguous_stream() {
        // §4.9.2 Table 4: fcTL(0) fdAT(1) fdAT(2) fcTL(3) fdAT(4) …
        assert!(validate_apng_sequence(&[fc(0), fd(1), fd(2), fc(3), fd(4)]).is_ok());
        // Single-frame default-image animation: just fcTL(0), the IDAT is the
        // frame data and is NOT part of the shared sequence.
        assert!(validate_apng_sequence(&[fc(0)]).is_ok());
        // Two frames where the first is the default image: fcTL(0) (claims
        // IDAT) then fcTL(1) fdAT(2).
        assert!(validate_apng_sequence(&[fc(0), fc(1), fd(2)]).is_ok());
        // Empty stream is accepted here (the acTL-presence / frame-count gate
        // lives upstream).
        assert!(validate_apng_sequence(&[]).is_ok());
    }

    #[test]
    fn sequence_rejects_nonzero_first() {
        // "The first fcTL chunk shall contain sequence number 0."
        assert!(validate_apng_sequence(&[fc(1), fd(2)]).is_err());
        assert!(validate_apng_sequence(&[fc(7)]).is_err());
    }

    #[test]
    fn sequence_rejects_fdat_before_first_fctl() {
        // The first sequenced chunk must be an fcTL; an fdAT cannot lead.
        assert!(validate_apng_sequence(&[fd(0), fc(1)]).is_err());
    }

    #[test]
    fn sequence_rejects_gap() {
        // "no gaps": fcTL(0) fdAT(1) fdAT(3) skips 2.
        assert!(validate_apng_sequence(&[fc(0), fd(1), fd(3)]).is_err());
    }

    #[test]
    fn sequence_rejects_duplicate() {
        // "no duplicates": fcTL(0) fdAT(1) fdAT(1).
        assert!(validate_apng_sequence(&[fc(0), fd(1), fd(1)]).is_err());
    }

    #[test]
    fn sequence_rejects_descending() {
        // Out-of-order (descending) step is rejected.
        assert!(validate_apng_sequence(&[fc(0), fd(2), fd(1)]).is_err());
    }

    #[test]
    fn actl_roundtrip() {
        let a = Actl {
            num_frames: 7,
            num_plays: 0,
        };
        let bytes = a.to_bytes();
        let back = Actl::parse(&bytes).unwrap();
        assert_eq!(back.num_frames, 7);
        assert_eq!(back.num_plays, 0);
    }
}
