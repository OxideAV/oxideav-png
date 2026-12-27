//! PNG + APNG encoder.
//!
//! The standalone API ([`encode`]) takes a single [`PngImage`] and
//! emits a full standalone PNG file. The `crate::registry`-gated
//! `Encoder` trait impl wraps these
//! free-standing functions: it accepts a single video frame per
//! `send_frame` and emits a full PNG on the first `receive_packet`. If
//! multiple frames are submitted (`frame_rate` set, or multiple
//! `send_frame` calls before the first drain), an APNG is produced on
//! `flush`. Each frame is compressed in its `send_frame`, read in place
//! from the caller's frame, so the encoder never buffers a frame's
//! pixels.
//!
//! The IDAT / fdAT pixel stream is zlib-compressed at the level set by
//! [`EncodeOptions::compression_level`] (`1..=9`); `None` selects
//! [`DEFAULT_COMPRESSION_LEVEL`] (2 — chosen by measurement in round
//! 464, see the field docs). All rows use
//! the PNG §12.8 "minimum sum of absolute differences" heuristic by
//! default (i.e. try all 5 filters, pick the one with the smallest
//! absolute byte sum) unless [`EncodeOptions::filter_strategy`]
//! pins a fixed filter.

use crate::error::{PngError as Error, Result};
use crate::image::{ImageRef, PngImage, PngPixelFormat};
use crate::metadata::{Chrm, Cicp, Gama, PngMetadata, Srgb, Trns};
use crate::order::ChunkOrder;

// Backward-compat re-export: existing callers reach for
// `oxideav_png::encoder::make_encoder` to construct a framework-side
// encoder. Keep that path live by re-exporting the registry-side
// factory.
#[cfg(feature = "registry")]
pub use crate::registry::make_encoder;

use crate::apng::{Blend, Disposal};
use crate::chunk::{ChunkWriter, PNG_MAGIC, write_chunk};
use crate::decoder::{ADAM7, Ihdr, adam7_pass_dims};
use crate::filter::{FilterStrategy, FilterType, choose_filter_heuristic, filter_row};
use crate::zstream::{
    SEGMENT_TARGET_BYTES, SegmentSource, compress_bytes_to_vec, compress_zlib, rows_per_segment,
};

/// PNG encoder tuning knobs, attached via
/// `CodecParameters::options` (when the `registry` feature is on) or
/// passed directly to [`crate::encode`].
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct EncodeOptions {
    /// Adam7 seven-pass interlaced encode. Sets `IHDR.interlace = 1`.
    /// Compressed payload gets ~5–15% larger but the image is
    /// progressively renderable.
    pub interlace: bool,
    /// Optional `sBIT` / `pHYs` / `tIME` / `bKGD` / `hIST` / `tRNS` /
    /// `eXIf` / `sRGB` / `cICP` / `iCCP` / `gAMA` / `cHRM` / `mDCV` /
    /// `cLLI` / `sPLT` / `tEXt` / `zTXt` / `iTXt` ancillary metadata
    /// to embed.
    /// Each `Some(_)` field (and each `sPLT` / `tEXt` / `zTXt` /
    /// `itxt` in its `Vec`) is written; chunk ordering follows
    /// RFC 2083 §4.3 / W3C PNG3 §5.6 Table 7:
    ///
    /// * `cICP` / `iCCP` / `sBIT` / `sRGB` / `gAMA` / `cHRM` / `mDCV` /
    ///   `cLLI` — before `PLTE` and `IDAT`. The colour chunks follow
    ///   §4.3 Table 1's "Color Chunk Priority" order (`cICP` `1` >
    ///   `iCCP` `2` > `sRGB` `3` > `cHRM`/`gAMA` `4`); `mDCV` and
    ///   `cLLI` are HDR-side supplemental colour-volume metadata that
    ///   the §4.3 table does not enumerate, emitted after the ranked
    ///   chunks so the basic colour-space signal leads the file
    ///   (§11.3.2.7 / §11.3.2.8).
    /// * `bKGD` / `hIST` — after `PLTE`, before `IDAT`. `tRNS` (the
    ///   ct=0/ct=2 keyed-sample form, or the ct=3 alpha table when the
    ///   caller routes it through `metadata.trns` instead of the legacy
    ///   palette alpha tail) also rides in this bucket per RFC 2083
    ///   §4.2.9 "must precede the first IDAT chunk, and must follow the
    ///   PLTE chunk, if any."
    /// * `pHYs` — before `IDAT`.
    /// * `tIME` — unconstrained; we emit it before `IDAT` for
    ///   determinism.
    /// * `eXIf` — before `IDAT` (§5.6 Table 7).
    /// * `sPLT` — before `IDAT` (§5.6 Table 7). Multiple instances are
    ///   permitted; emitted in `Vec` order. An invalid palette name /
    ///   sample depth (or an 8-bit sample > 255) is an encode error.
    /// * `tEXt` — before `IDAT`; emitted after `sPLT` in `Vec` order.
    ///   Multiple instances with identical keywords are permitted
    ///   (§4.2.7 ¶3).
    /// * `zTXt` — before `IDAT`; emitted after `tEXt` so plain text
    ///   precedes compressed text in the chunk stream. Multiple
    ///   instances with identical keywords are permitted (§4.2.10 ¶6).
    ///   Body is zlib-compressed at a fixed level 6 (metadata chunks
    ///   are small and their byte layout is pinned by tests).
    /// * `iTXt` — before `IDAT`; emitted after `zTXt` so the
    ///   non-international text chunks lead the textual stream.
    ///   Multiple instances with identical keywords are permitted
    ///   (§11.3.3.4). Each entry's text is zlib-compressed when its
    ///   `compressed` flag is set, otherwise written verbatim.
    ///
    /// `None` (or an empty `splt` / `texts` / `ztxts` / `itxts` `Vec`)
    /// skips the chunk entirely.
    ///
    /// That is the default order; [`Self::chunk_order`] rearranges it.
    pub metadata: Option<PngMetadata>,
    /// Sub-byte bit depth for the on-wire IHDR. Only valid for
    /// `Gray8` (colour type 0) and `Pal8` (colour type 3) sources;
    /// any other source pixel format is an encode error.
    ///
    /// Permitted values are `1`, `2`, and `4`. The caller's
    /// `PngImage::data` continues to hold one byte per pixel: for
    /// grayscale, the byte is treated as the *unscaled* sample in
    /// `0..=(1 << bit_depth) - 1`; for indexed, the byte is the
    /// palette index in the same range. Anything outside the range
    /// is rejected so a malformed payload cannot reach the wire.
    ///
    /// Packing order matches the decode side and the PNG spec
    /// (RFC 2083 §2.3 / W3C PNG3 §11.1.2): "the leftmost pixel in
    /// the high-order bits of a byte, the rightmost in the low-order
    /// bits." Sub-byte rows whose pixel count does not divide
    /// `8 / bit_depth` are padded with zero bits in the trailing
    /// byte's low-order positions ("the contents of these wasted
    /// bits are unspecified" per §2.3).
    ///
    /// `None` (the default) emits the 8-bit-per-sample IHDR the
    /// matching `PngPixelFormat` implies. `Some(8)` is also accepted
    /// as a no-op equivalent to `None` for `Gray8` / `Pal8`. `16`
    /// is rejected — the 16-bit forms are reached via
    /// `Gray16Le` / `Rgb48Le` / `Rgba64Le` source formats instead.
    pub bit_depth: Option<u8>,
    /// Filter-selection policy applied to every row (and every Adam7
    /// pass row when `interlace = true`).
    ///
    /// Default is [`FilterStrategy::Adaptive`] — the per-row §12.8
    /// min-sum-abs-delta heuristic that picks the best of all five
    /// filter types for each row. W3C PNG3 §12.7 calls this out as
    /// the appropriate path "if compression efficiency is valued
    /// over speed of compression."
    ///
    /// [`FilterStrategy::Fixed`] pins one filter type for every row,
    /// skipping the heuristic's five-filter trial and emitting the
    /// chosen filter directly. §12.7 maps:
    ///
    /// * Truecolour / grayscale and a fixed filter is desired —
    ///   `Fixed(FilterType::Paeth)` is most likely the best choice.
    /// * Indexed-colour (colour type 3) — `Fixed(FilterType::None)`
    ///   is usually the most effective.
    /// * Bit depths less than 8 — `Fixed(FilterType::None)` is also
    ///   recommended.
    ///
    /// The encoder applies whatever strategy the caller supplies as
    /// is; the spec mapping is left for the caller so a benchmarking
    /// or worst-case-compression study can pin any combination.
    pub filter_strategy: FilterStrategy,
    /// DEFLATE compression level for the IDAT / fdAT pixel stream,
    /// `1..=9`. PNG carries its pixel data in a zlib (RFC 1950) stream;
    /// RFC 2083 §5 fixes only the compression *method* ("compression
    /// method 0 (deflate/inflate)") and says nothing about the DEFLATE
    /// effort level, so every value here produces a conformant stream.
    /// `1` is fastest / largest, `9` is slowest / smallest.
    ///
    /// `None` (the default) uses [`DEFAULT_COMPRESSION_LEVEL`] = `2`.
    /// The default was chosen by measurement (round 464) on a 12 MP
    /// RGB24 photograph with the `Adaptive` filter, single thread:
    ///
    /// | level | encode | size vs level 6 |
    /// |---:|---:|---:|
    /// | 1 | 0.35 s | +10.0 % |
    /// | 2 | 0.41 s | +8.1 % |
    /// | 4 | 0.59 s | +5.0 % |
    /// | 6 | 3.30 s | — |
    /// | 9 | 19.4 s | −3.9 % |
    ///
    /// Level 2 is the knee that keeps a production-scale frame under
    /// half a second on one thread (65 ms at 16) within ~10 % of the
    /// level-6 size; `Some(6)` restores the pre-round-464 output
    /// byte-for-byte on single-segment (small) images. Any value
    /// outside `1..=9` is an encode error ahead of the wire.
    ///
    /// The level applies to the pixel stream only; the compressed
    /// metadata chunks (`zTXt` / `iTXt` / `iCCP`) keep their own fixed
    /// level since their payloads are small and their byte layout is
    /// pinned by round-trip tests.
    pub compression_level: Option<u8>,
    /// Worker threads for the IDAT / fdAT DEFLATE pass (`0` or `1` =
    /// serial). The emitted bytes never depend on this value.
    pub threads: usize,
    /// APNG loop count written to `acTL.num_plays` by
    /// [`crate::encode_all`]: `0` (the default) plays forever. Ignored
    /// by the single-image encoders.
    pub num_plays: u32,
    /// Where the ancillary chunks go (#28). `None` (the default) writes
    /// them in the order listed under [`Self::metadata`]; a
    /// [`ChunkOrder`] places them, and `PLTE` / `tRNS` / `IDAT`, in the
    /// order it lists, e.g. to match another encoder's file byte for
    /// byte or to keep a decoded file's layout
    /// ([`crate::parse_chunk_order`]). Unlisted chunks keep a default
    /// place; text chunks and `tIME` may go after `IDAT`. An order that
    /// breaks W3C PNG3 §5.6 Table 7 is an encode error. Applies to the
    /// still and APNG encoders alike.
    pub chunk_order: Option<ChunkOrder>,
    /// One speed / size dial, `1` (fastest) to `9` (smallest), that
    /// sets the row-filter policy and the DEFLATE level together:
    ///
    /// | effort | row filter | DEFLATE level |
    /// |---:|---|---:|
    /// | 1 | `Sub` on every row | 1 |
    /// | 2 | §12.8 heuristic ([`FilterStrategy::Adaptive`]) | 1 |
    /// | 3 | §12.8 heuristic | 2 |
    /// | 4 | entropy ([`FilterStrategy::Entropy`]) | 3 |
    /// | 5 | entropy | 5 |
    /// | 6 | entropy | 6 |
    /// | 7 | entropy | 7 |
    /// | 8 | entropy | 9 |
    /// | 9 | [`FilterStrategy::Brute`]: seven whole-image trials | 9 |
    ///
    /// An indexed-colour image, or one written at a bit depth below 8,
    /// gets filter `None` on every row at efforts 1 to 8: its bytes are
    /// indices or packed samples, which the filters do not predict
    /// (W3C PNG3 §12.7 recommends exactly that), and `None` is both the
    /// fastest and, short of the effort-9 search, the smallest there.
    ///
    /// `None` (the default) leaves the two settings to
    /// [`Self::filter_strategy`] and [`Self::compression_level`]
    /// (`Adaptive`, level [`DEFAULT_COMPRESSION_LEVEL`]: effort 3's
    /// bytes for a truecolour or greyscale image). With an effort set,
    /// an explicit `compression_level` still decides the level and a
    /// `filter_strategy` other than the default `Adaptive` still
    /// decides the filter. A value outside `1..=9` is an encode error.
    /// The emitted bytes never depend on the thread budget.
    pub effort: Option<u8>,
}

/// The pre-contract name of [`EncodeOptions`].
#[deprecated(note = "use oxideav_png::EncodeOptions (IMAGE_CRATE_API)")]
pub type PngEncoderOptions = EncodeOptions;

impl EncodeOptions {
    /// The defaults: no interlace, no metadata, natural bit depth,
    /// heuristic filter, compression level [`DEFAULT_COMPRESSION_LEVEL`],
    /// serial.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the DEFLATE level (`1..=9`) — the contract spelling of
    /// [`Self::with_compression_level`].
    pub fn with_level(mut self, level: u8) -> Self {
        self.compression_level = Some(level);
        self
    }

    /// Set the DEFLATE worker-thread budget.
    pub fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }

    /// Adam7 interlaced output (`IHDR.interlace = 1`).
    pub fn with_interlace(mut self, interlace: bool) -> Self {
        self.interlace = interlace;
        self
    }

    /// Ancillary metadata to embed; `None` emits none.
    pub fn with_metadata(mut self, metadata: impl Into<Option<PngMetadata>>) -> Self {
        self.metadata = metadata.into();
        self
    }

    /// Sub-byte wire depth (1 / 2 / 4) for `Gray8` / `Pal8` sources; `None` keeps the native depth.
    pub fn with_bit_depth(mut self, bit_depth: impl Into<Option<u8>>) -> Self {
        self.bit_depth = bit_depth.into();
        self
    }

    /// Filter-selection policy (W3C PNG3 §12.7).
    pub fn with_filter_strategy(mut self, filter_strategy: FilterStrategy) -> Self {
        self.filter_strategy = filter_strategy;
        self
    }

    /// DEFLATE level `1..=9` for the pixel stream; `None` selects [`DEFAULT_COMPRESSION_LEVEL`].
    pub fn with_compression_level(mut self, compression_level: impl Into<Option<u8>>) -> Self {
        self.compression_level = compression_level.into();
        self
    }

    /// APNG loop count for [`crate::encode_all`] (`0` = forever).
    pub fn with_num_plays(mut self, num_plays: u32) -> Self {
        self.num_plays = num_plays;
        self
    }

    /// Set (or clear with `None`) the chunk order, see
    /// [`Self::chunk_order`].
    pub fn with_chunk_order(mut self, chunk_order: impl Into<Option<ChunkOrder>>) -> Self {
        self.chunk_order = chunk_order.into();
        self
    }

    /// Set (or clear with `None`) the speed / size dial `1..=9`, see
    /// [`Self::effort`].
    pub fn with_effort(mut self, effort: impl Into<Option<u8>>) -> Self {
        self.effort = effort.into();
        self
    }
}

/// The `(row filter, DEFLATE level)` an effort stands for on a
/// truecolour or greyscale image at 8 or 16 bits (see
/// [`EncodeOptions::effort`] for the table and the indexed / sub-byte
/// rule).
fn effort_preset(effort: u8) -> Result<(FilterStrategy, u8)> {
    use crate::filter::FilterType;
    Ok(match effort {
        1 => (FilterStrategy::Fixed(FilterType::Sub), 1),
        2 => (FilterStrategy::Adaptive, 1),
        3 => (FilterStrategy::Adaptive, 2),
        4 => (FilterStrategy::Entropy, 3),
        5 => (FilterStrategy::Entropy, 5),
        6 => (FilterStrategy::Entropy, 6),
        7 => (FilterStrategy::Entropy, 7),
        8 => (FilterStrategy::Entropy, 9),
        9 => (FilterStrategy::Brute, 9),
        other => {
            return Err(Error::invalid(format!(
                "PNG encoder: effort {other} out of range — efforts are 1..=9 \
                 (1 fastest, 9 smallest); None leaves the filter and level settings alone"
            )));
        }
    })
}

/// The row-filter policy for a pixel stream under `ihdr`:
/// [`EncodeOptions::filter_strategy`] when it is not the default or no
/// effort is set, else the effort's (see [`EncodeOptions::effort`]).
fn resolve_filter_strategy(opts: &EncodeOptions, ihdr: &Ihdr) -> Result<FilterStrategy> {
    use crate::filter::FilterType;
    let Some(effort) = opts.effort else {
        return Ok(opts.filter_strategy);
    };
    let (strategy, _) = effort_preset(effort)?;
    if opts.filter_strategy != FilterStrategy::Adaptive {
        return Ok(opts.filter_strategy);
    }
    let unpredictable = ihdr.colour_type == 3 || ihdr.bit_depth < 8;
    Ok(if unpredictable && strategy != FilterStrategy::Brute {
        FilterStrategy::Fixed(FilterType::None)
    } else {
        strategy
    })
}

/// DEFLATE level the pixel stream uses when
/// [`EncodeOptions::compression_level`] is `None`. See the field
/// docs for the measurement behind the value.
pub const DEFAULT_COMPRESSION_LEVEL: u8 = 2;

/// Resolve and validate the DEFLATE level for the pixel stream:
/// `Some(n)` must be `1..=9`; `None` → the level of
/// [`EncodeOptions::effort`] when one is set, else
/// [`DEFAULT_COMPRESSION_LEVEL`].
fn resolve_compression_level(opts: &EncodeOptions) -> Result<u8> {
    // An effort is checked even when an explicit level overrides it.
    let effort_level = match opts.effort {
        Some(effort) => Some(effort_preset(effort)?.1),
        None => None,
    };
    match opts.compression_level {
        None => Ok(effort_level.unwrap_or(DEFAULT_COMPRESSION_LEVEL)),
        Some(level @ 1..=9) => Ok(level),
        Some(other) => Err(Error::invalid(format!(
            "PNG encoder: compression_level {other} out of range — \
             DEFLATE levels are 1..=9 (RFC 1951); None selects the default \
             ({DEFAULT_COMPRESSION_LEVEL})"
        ))),
    }
}

// ---- Single-image encode -----------------------------------------------

/// The pre-contract name of [`encode`] with default options.
#[deprecated(note = "use oxideav_png::encode (IMAGE_CRATE_API)")]
pub fn encode_png_image(image: &PngImage) -> Result<Vec<u8>> {
    encode(image, &EncodeOptions::default())
}

/// The pre-contract name of [`encode`].
#[deprecated(note = "use oxideav_png::encode (IMAGE_CRATE_API)")]
pub fn encode_png_image_with_options(image: &PngImage, opts: &EncodeOptions) -> Result<Vec<u8>> {
    encode(image, opts)
}

/// Encode `image` as a PNG file under `opts` (`opts.threads` sets the
/// DEFLATE worker budget; the bytes never depend on it).
///
/// The image is written as given — its native layout becomes the IHDR
/// colour type / bit depth, never a silent conversion — plus the
/// chunks its side fields imply: `PLTE` / `tRNS` from `palette` and
/// `transparency`, `gAMA` / `iCCP` / `eXIf` / XMP `iTXt` from
/// `metadata`, `sRGB` or `cICP` from `color` (see [`crate`] docs for
/// the exact mapping). A chunk given explicitly in
/// [`EncodeOptions::metadata`] takes precedence over the image-derived
/// one. A `transparency` / `palette` alpha pair that would put two
/// `tRNS` chunks on the wire is [`crate::PngError::InvalidData`].
pub fn encode(image: &PngImage, opts: &EncodeOptions) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    encode_into(image, opts, &mut out)?;
    Ok(out)
}

/// [`encode`] appended to `out`; see [`crate::encode_into`].
pub(crate) fn encode_into(image: &PngImage, opts: &EncodeOptions, out: &mut Vec<u8>) -> Result<()> {
    encode_view_into(&image.view(), opts, opts.threads.max(1), out)
}

/// The pre-contract spelling of [`encode`] with
/// [`EncodeOptions::with_threads`].
#[deprecated(note = "use oxideav_png::encode with EncodeOptions::with_threads (IMAGE_CRATE_API)")]
pub fn encode_png_image_threaded(
    image: &PngImage,
    opts: &EncodeOptions,
    threads: usize,
) -> Result<Vec<u8>> {
    encode_threaded(image, opts, threads)
}

/// [`encode`] with an explicit thread budget: the IDAT pixel stream is
/// cut into independent DEFLATE segments (about 1 MiB of filtered rows
/// each) that up to `threads` workers compress concurrently. The
/// emitted bytes are identical for every budget — the segment grid
/// depends only on the image — so `threads` is purely a wall-clock
/// knob. `threads ≤ 1` runs serially on the calling thread.
///
/// The framework-side encoder maps `ExecutionContext::threads` onto
/// this parameter; standalone callers set [`EncodeOptions::threads`].
pub(crate) fn encode_threaded(
    image: &PngImage,
    opts: &EncodeOptions,
    threads: usize,
) -> Result<Vec<u8>> {
    encode_view(&image.view(), opts, threads)
}

/// [`encode_threaded`] for a borrowed image (a [`PngImage`], a caller's
/// plane, a framework frame): the pixels and the side fields are read
/// where they lie.
pub(crate) fn encode_view(
    image: &ImageRef<'_>,
    opts: &EncodeOptions,
    threads: usize,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    encode_view_into(image, opts, threads, &mut out)?;
    Ok(out)
}

/// [`encode_view`] appended to `out`. On error `out` is truncated back
/// to its original length, so a failed encode leaves no partial file.
pub(crate) fn encode_view_into(
    image: &ImageRef<'_>,
    opts: &EncodeOptions,
    threads: usize,
    out: &mut Vec<u8>,
) -> Result<()> {
    let start = out.len();
    let written = write_png(image, opts, threads, out, &mut |_, _| Ok(()));
    if written.is_err() {
        out.truncate(start);
    }
    written
}

/// A point where [`write_png`] can hand `out` to its caller without
/// splitting a chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cut {
    /// After the signature and the `IHDR` chunk.
    AfterIhdr,
    /// After the last chunk before the pixel data; `out` ends where the
    /// `IDAT` chunk will start.
    BeforeIdat,
    /// After the `IDAT` chunk.
    AfterIdat,
    /// After `IEND`: the file is complete.
    End,
}

/// Write `image` as a PNG file at the end of `out`, calling `cut` with
/// `out` at each [`Cut`] in turn (a caller may record where the parts
/// of the file lie). A buffering caller passes a no-op; a streaming
/// caller drains `out` to its writer there, so `out` holds one run at a
/// time. The `IDAT` chunk is one run, held whole, because a chunk's
/// length field precedes its data (RFC 2083 §3.2).
///
/// The options are checked before the first cut. The metadata chunks
/// are written between [`Cut::AfterIhdr`] and [`Cut::BeforeIdat`] and
/// can fail there, so a streaming caller that must not write a partial
/// file on a metadata error does not drain at `AfterIhdr`. On error
/// `out` may hold a partial file; the caller discards it.
pub(crate) fn write_png(
    image: &ImageRef<'_>,
    opts: &EncodeOptions,
    threads: usize,
    out: &mut Vec<u8>,
    cut: &mut dyn FnMut(Cut, &mut Vec<u8>) -> Result<()>,
) -> Result<()> {
    let (mut ihdr, row_bytes, plte_bytes, trns_bytes) = ihdr_and_row_bytes(image, opts)?;
    if opts.interlace {
        ihdr.interlace = 1;
    }
    // Resolve the on-wire tRNS payload. Two sources can supply it: the
    // palette tail (`Pal8` only — `ihdr_and_row_bytes` splits
    // palette's alpha tail), and `metadata.trns` (the
    // ct=0 / ct=2 path; opt-in for ct=3 too). The two are mutually
    // exclusive — emitting both would put two `tRNS` chunks on the
    // wire, violating §5.6 Table 1 "Multiple OK? No" — so the resolver
    // errors if both are populated and otherwise picks whichever is
    // present.
    let chunks = chunk_set(image, opts)?;
    let trns_bytes = resolve_trns_bytes(&ihdr, trns_bytes.as_deref(), chunks.trns)?;
    let level = resolve_compression_level(opts)?;
    let (plte, trns) = (plte_bytes.as_deref(), trns_bytes.as_deref());
    let layout = Layout::new(&chunks, plte, trns, opts)?;

    // Reserve for the headers plus a typical photographic IDAT (about a
    // third of the raw plane); the reservation is virtual until touched,
    // so highly compressible content does not pay for it. A caller that
    // left at least that much spare room keeps its own buffer.
    let raw_len = row_bytes.saturating_mul(image.height as usize);
    let estimate = 1024 + raw_len / 3;
    if out.capacity() - out.len() < estimate {
        out.reserve(estimate);
    }
    out.extend_from_slice(&PNG_MAGIC);
    write_chunk(out, b"IHDR", &ihdr.to_bytes());
    cut(Cut::AfterIhdr, out)?;
    // The ancillary chunks and PLTE / tRNS before the pixel stream, in
    // the default or the caller's order (W3C PNG3 §5.6 Table 7); the
    // ones after it are rendered now so a payload error surfaces before
    // the pixel stream is written.
    write_items(out, &chunks, &layout.pre, plte, trns)?;
    let post = layout.render_post(&chunks, plte, trns)?;
    cut(Cut::BeforeIdat, out)?;
    // The pixel stream is filtered row by row and deflated straight
    // into the IDAT chunk — no filtered-image intermediate, no
    // compressed-stream intermediate.
    write_pixel_stream(
        out,
        b"IDAT",
        &[],
        image,
        &ihdr,
        row_bytes,
        opts,
        level,
        threads,
    )?;
    cut(Cut::AfterIdat, out)?;
    out.extend_from_slice(&post);
    write_chunk(out, b"IEND", &[]);
    cut(Cut::End, out)
}

/// The ancillary chunks one encode writes: [`EncodeOptions::metadata`]
/// as given, with the image's own `metadata` / `color` /
/// `transparency` filling every record the options leave unset (see
/// [`chunk_set`]). Every variable-length payload is borrowed from the
/// options or the image, so building the set copies nothing: an ICC
/// profile, Exif block or XMP packet is read once, by the chunk writer.
struct ChunkSet<'a> {
    /// The options' records (empty when the options carry none). The
    /// fields below override the records the image can also supply;
    /// every other chunk comes from here.
    meta: &'a PngMetadata,
    gama: Option<Gama>,
    /// `(profile name, profile)`.
    iccp: Option<(&'a str, &'a [u8])>,
    exif: Option<&'a [u8]>,
    srgb: Option<Srgb>,
    cicp: Option<Cicp>,
    trns: Option<&'a Trns>,
    /// The image's XMP packet, written as an uncompressed `iTXt` after
    /// the options' `iTXt` chunks.
    xmp: Option<&'a str>,
}

/// The metadata chunk set `encode` writes for `image` under `opts`:
/// [`EncodeOptions::metadata`] as given, with the image's own
/// `metadata` / `color` / `transparency` filling every record the
/// options leave unset:
///
/// * `metadata.gamma` → `gAMA` (`round(gamma × 100 000)`);
/// * `metadata.icc` → `iCCP` named `"ICC Profile"`;
/// * `metadata.exif` → `eXIf`;
/// * `metadata.xmp` → an uncompressed `iTXt` keyed
///   [`crate::XMP_KEYWORD`] (the packet must be UTF-8);
/// * `color`, unless the options carry `sRGB`, `cICP`, `cHRM` or
///   `iCCP` — exactly [`ColorInfo::srgb`](crate::ColorInfo::srgb) →
///   `sRGB` (perceptual intent) unless an ICC profile is present
///   (W3C PNG3 §11.3.2.3: at most one profile); otherwise, whenever a
///   code point is specified or the range is limited → `cICP` with
///   `matrix` 0, which requires `color.matrix ∈ {0, 2}` for colour
///   layouts (`PngError::Unsupported` otherwise — PNG is RGB-only,
///   §11.3.2.6); gray / gray+alpha layouts accept any matrix, since
///   luma alone reconstructs identically under every matrix;
/// * `transparency` → `tRNS` (resolved against the palette tail by
///   [`resolve_trns_bytes`]).
///
/// With no options metadata and nothing on the image the set is empty
/// and no ancillary chunk is written.
fn chunk_set<'a>(image: &ImageRef<'a>, opts: &'a EncodeOptions) -> Result<ChunkSet<'a>> {
    static NO_METADATA: std::sync::OnceLock<PngMetadata> = std::sync::OnceLock::new();
    let meta = match &opts.metadata {
        Some(m) => m,
        None => NO_METADATA.get_or_init(PngMetadata::default),
    };
    let image_meta = image.metadata;

    let mut gama = meta.gama;
    if gama.is_none()
        && let Some(g) = image_meta.and_then(|m| m.gamma)
        && g.is_finite()
        && g >= 0.0
    {
        gama = Some(Gama::new((g * 100_000.0).round() as u32));
    }
    let iccp = match &meta.iccp {
        Some(i) => Some((i.name.as_str(), i.profile.as_slice())),
        None => image_meta
            .and_then(|m| m.icc.as_deref())
            .map(|icc| ("ICC Profile", icc)),
    };
    let exif = match &meta.exif {
        Some(e) => Some(e.data.as_slice()),
        None => image_meta.and_then(|m| m.exif.as_deref()),
    };
    let mut xmp = None;
    if let Some(packet) = image_meta.and_then(|m| m.xmp.as_deref())
        && !meta
            .itxts
            .iter()
            .any(|t| t.keyword == crate::sideinfo::XMP_KEYWORD)
    {
        xmp = Some(std::str::from_utf8(packet).map_err(|_| {
            Error::invalid("PNG encoder: metadata.xmp is not UTF-8 (W3C PNG3 §11.3.3.4)")
        })?);
    }
    let (mut srgb, mut cicp) = (meta.srgb, meta.cicp);
    // Options metadata that already describes the colour space (a cHRM
    // or an ICC profile, e.g. the records of a decoded file whose
    // `color` was derived from them) is not overridden by a chunk
    // synthesised from `color` (#28).
    if srgb.is_none() && cicp.is_none() && meta.chrm.is_none() && meta.iccp.is_none() {
        (srgb, cicp) = color_chunks(image, iccp.is_some())?;
    }
    let trns = meta.trns.as_ref().or(image.transparency);

    Ok(ChunkSet {
        meta,
        gama,
        iccp,
        exif,
        srgb,
        cicp,
        trns,
        xmp,
    })
}

/// The colour chunk `image.color` gives when nothing else describes
/// the colour space: `sRGB` (perceptual intent) for exactly
/// [`ColorInfo::srgb`](crate::ColorInfo::srgb) unless an ICC profile is
/// written (`has_icc`), else `cICP` whenever a code point is specified
/// or the range is limited, else neither. A colour layout whose matrix
/// is neither identity nor unspecified is `Unsupported` (PNG is
/// RGB-only, W3C PNG3 §11.3.2.6).
pub(crate) fn color_chunks(
    image: &ImageRef<'_>,
    has_icc: bool,
) -> Result<(Option<Srgb>, Option<Cicp>)> {
    use crate::image::{ColorInfo, ColorRange};
    use crate::metadata::RenderingIntent;

    let c = image.color;
    if c == ColorInfo::srgb() {
        let srgb = (!has_icc).then(|| Srgb::new(RenderingIntent::Perceptual));
        return Ok((srgb, None));
    }
    if c.primaries == ColorInfo::UNSPECIFIED
        && c.transfer == ColorInfo::UNSPECIFIED
        && c.range != ColorRange::Limited
    {
        return Ok((None, None));
    }
    // A luma-only image (gray / gray+alpha) is matrix-invariant: with
    // neutral chroma every H.273 matrix reconstructs R = G = B = Y, so
    // a source matrix (e.g. a monochrome HEVC still tagged BT.601)
    // carries no information PNG could lose and is written as the RGB
    // identity matrix 0.
    let luma_only = matches!(
        image.format,
        PngPixelFormat::Gray8
            | PngPixelFormat::Gray16Le
            | PngPixelFormat::Ya8
            | PngPixelFormat::Ya16Le
    );
    if !luma_only && c.matrix != ColorInfo::MATRIX_IDENTITY && c.matrix != ColorInfo::UNSPECIFIED {
        return Err(Error::unsupported(format!(
            "PNG encoder: color.matrix {} cannot be carried — PNG is RGB-only, \
             cICP matrix_coefficients shall be 0 (W3C PNG3 §11.3.2.6)",
            c.matrix
        )));
    }
    let full = u8::from(c.range != ColorRange::Limited);
    Ok((None, Some(Cicp::new(c.primaries, c.transfer, 0, full))))
}

/// Write one chunk whose data `payload` hands over in pieces, straight
/// into `out` through the incremental chunk emitter: the data is copied
/// into the file once, with no chunk-data buffer in between, and a
/// chunk over the `2^31 - 1`-byte limit is an error. On error the chunk
/// is left unfinished; the caller truncates or discards `out`.
fn write_chunk_streamed(
    out: &mut Vec<u8>,
    chunk_type: &[u8; 4],
    payload: impl FnOnce(&mut dyn FnMut(&[u8])) -> Result<()>,
) -> Result<()> {
    let mut chunk = ChunkWriter::begin(out, chunk_type);
    payload(&mut |bytes| chunk.write(bytes))?;
    chunk.finish()
}

/// Compress `image`'s pixels under `ihdr` (whose `width` / `height`
/// describe `image` — a frame sub-region for APNG) into a freshly
/// opened `chunk_type` chunk on `out`, after `prefix` (the `fdAT`
/// sequence number; empty for `IDAT`). Dispatches on the four filter
/// sites: the non-interlaced path streams rows directly from the
/// source plane; the Adam7 paths build their pass-concatenated stream
/// first (the passes are strided gathers, not rows of the source).
#[allow(clippy::too_many_arguments)]
fn write_pixel_stream(
    out: &mut Vec<u8>,
    chunk_type: &[u8; 4],
    prefix: &[u8],
    image: &ImageRef<'_>,
    ihdr: &Ihdr,
    row_bytes: usize,
    opts: &EncodeOptions,
    level: u8,
    threads: usize,
) -> Result<()> {
    let strategy = resolve_filter_strategy(opts, ihdr)?;
    let mut chunk = ChunkWriter::begin(out, chunk_type);
    chunk.write(prefix);
    if opts.interlace {
        let compressed = if ihdr.bit_depth < 8 {
            // Sub-byte (ct=0 / ct=3, depth 1/2/4) Adam7: each pass is
            // laid out as an independent sub-image (RFC 2083 §A.8 /
            // §2.6 "The data within each pass is laid out as though it
            // were a complete image of the appropriate dimensions …
            // each such scanline is padded as needed to fill an
            // integral number of bytes"), so we gather each pass from
            // the source `Gray8` / `Pal8` plane, pack its rows MSB-first
            // into the pass's own wire row_bytes, then filter +
            // concatenate exactly like the ≥8-bit Adam7 path.
            deflate_encode_pixels_adam7_subbyte(image, ihdr, strategy, level, threads)?
        } else {
            let raw_pixels = flatten_and_normalise_pixels(image, ihdr, row_bytes)?;
            deflate_encode_pixels_adam7(
                &raw_pixels,
                image.width as usize,
                image.height as usize,
                ihdr,
                strategy,
                level,
                threads,
            )?
        };
        chunk.write(&compressed);
    } else {
        let plane = RowPlane::new(image, ihdr, row_bytes)?;
        let bpp = ihdr.bpp_for_filter()?;
        deflate_encode_rows(&plane, bpp, strategy, level, threads, &mut |b| {
            chunk.write(b)
        })?;
    }
    chunk.finish()
}

/// W3C PNG3 §11.3.2.5 Table 17: an encoder writing the sRGB chunk that
/// also writes gAMA / cHRM companion chunks (recommended "for
/// compatibility with decoders that do not use the sRGB chunk") may use
/// ONLY the sRGB-equivalent values — "Only the following values shall be
/// used": gAMA 45455, cHRM = sRGB primaries + D65 white point. Emitting
/// an sRGB chunk alongside a *contradicting* gAMA / cHRM would hand
/// sRGB-unaware decoders a different colour space than sRGB-aware ones,
/// so a mismatch is an encode error ahead of the wire rather than a
/// silently nonconformant stream.
fn check_srgb_companions(chunks: &ChunkSet<'_>) -> Result<()> {
    if chunks.srgb.is_some() {
        if let Some(gama) = &chunks.gama
            && *gama != Gama::SRGB
        {
            return Err(Error::invalid(format!(
                "PNG encoder: gAMA {} alongside sRGB — W3C PNG3 §11.3.2.5 Table 17 \
                     permits only 45455 (Gama::SRGB) next to an sRGB chunk",
                gama.gamma_times_100000
            )));
        }
        if let Some(chrm) = &chunks.meta.chrm
            && *chrm != Chrm::SRGB
        {
            return Err(Error::invalid(
                "PNG encoder: cHRM alongside sRGB does not match the sRGB \
                     primaries / D65 white point — W3C PNG3 §11.3.2.5 Table 17 \
                     permits only those values (Chrm::SRGB) next to an sRGB chunk",
            ));
        }
    }
    Ok(())
}

/// One chunk an encode writes around the pixel stream (or the stream
/// itself, [`Item::Idat`]). The index fields address the `Vec`s of
/// [`ChunkSet::meta`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    Cicp,
    Iccp,
    Sbit,
    Srgb,
    Gama,
    Chrm,
    Mdcv,
    Clli,
    Plte,
    Trns,
    Bkgd,
    Hist,
    Phys,
    Time,
    Exif,
    Splt(usize),
    Text(usize),
    Ztxt(usize),
    Itxt(usize),
    /// The image's XMP packet, as an uncompressed `iTXt`.
    Xmp,
    Unknown(usize),
    Idat,
}

/// The chunks one encode writes, split at the pixel stream: `pre` before
/// it, `post` between it and `IEND`.
struct Layout {
    pre: Vec<Item>,
    post: Vec<Item>,
}

/// The chunk layout of an encode: every chunk `chunks` (plus the
/// `PLTE` / `tRNS` pair when present) implies, in the default order
/// below or arranged by `order` (see [`ChunkOrder`]), checked against
/// W3C PNG3 §5.6 Table 7.
///
/// The default order: the colour chunks "before PLTE and IDAT" in §4.3
/// "Color Chunk Priority" order (`cICP` `1` > `iCCP` `2` > `sRGB` `3` >
/// `cHRM`/`gAMA` `4`) with `sBIT` after the highest-precedence pair,
/// `gAMA` before `cHRM`, then the HDR supplemental colour-volume pair
/// `mDCV` (§11.3.2.7) / `cLLI` (§11.3.2.8), which describe the
/// mastering display rather than the colour space; `PLTE`, `tRNS`;
/// `bKGD` and `hIST` ("After PLTE; before IDAT"); `pHYs`, `tIME`,
/// `eXIf`, the `sPLT`s; the text chunks — `tEXt`, `zTXt`, `iTXt`, then
/// the image's XMP `iTXt`, so plain text precedes compressed and
/// international text; the unrecognised chunks captured before `IDAT`,
/// in file order; `IDAT`; and the unrecognised chunks captured after it
/// (§14.2 keeps each on its side).
fn chunk_layout(
    chunks: &ChunkSet<'_>,
    has_plte: bool,
    has_trns: bool,
    order: Option<&ChunkOrder>,
) -> Result<Layout> {
    use crate::order::{Entry, Placement};

    check_srgb_companions(chunks)?;
    let meta = chunks.meta;
    let mut entries: Vec<Entry<Item>> = Vec::new();
    let mut add = |key: Item, chunk_type: &[u8; 4], instance: usize, placement: Placement| {
        entries.push(Entry {
            key,
            chunk_type: *chunk_type,
            instance,
            placement,
        })
    };
    use Placement::{AfterPlte, Anywhere, BeforeIdat, BeforePlte};
    if chunks.cicp.is_some() {
        add(Item::Cicp, b"cICP", 0, BeforePlte);
    }
    if chunks.iccp.is_some() {
        add(Item::Iccp, b"iCCP", 0, BeforePlte);
    }
    if meta.sbit.is_some() {
        add(Item::Sbit, b"sBIT", 0, BeforePlte);
    }
    if chunks.srgb.is_some() {
        add(Item::Srgb, b"sRGB", 0, BeforePlte);
    }
    if chunks.gama.is_some() {
        add(Item::Gama, b"gAMA", 0, BeforePlte);
    }
    if meta.chrm.is_some() {
        add(Item::Chrm, b"cHRM", 0, BeforePlte);
    }
    if meta.mdcv.is_some() {
        add(Item::Mdcv, b"mDCV", 0, BeforePlte);
    }
    if meta.clli.is_some() {
        add(Item::Clli, b"cLLI", 0, BeforePlte);
    }
    if has_plte {
        add(Item::Plte, b"PLTE", 0, Placement::Plte);
    }
    if has_trns {
        add(Item::Trns, b"tRNS", 0, AfterPlte);
    }
    if meta.bkgd.is_some() {
        add(Item::Bkgd, b"bKGD", 0, AfterPlte);
    }
    if meta.hist.is_some() {
        add(Item::Hist, b"hIST", 0, AfterPlte);
    }
    if meta.phys.is_some() {
        add(Item::Phys, b"pHYs", 0, BeforeIdat);
    }
    if meta.time.is_some() {
        add(Item::Time, b"tIME", 0, Anywhere);
    }
    if chunks.exif.is_some() {
        add(Item::Exif, b"eXIf", 0, BeforeIdat);
    }
    for i in 0..meta.splt.len() {
        add(Item::Splt(i), b"sPLT", i, BeforeIdat);
    }
    for i in 0..meta.texts.len() {
        add(Item::Text(i), b"tEXt", i, Anywhere);
    }
    for i in 0..meta.ztxts.len() {
        add(Item::Ztxt(i), b"zTXt", i, Anywhere);
    }
    for i in 0..meta.itxts.len() {
        add(Item::Itxt(i), b"iTXt", i, Anywhere);
    }
    if chunks.xmp.is_some() {
        add(Item::Xmp, b"iTXt", meta.itxts.len(), Anywhere);
    }
    // Unknown chunks: before-IDAT ones here, after-IDAT ones after the
    // IDAT entry; each counted among the unknowns of its own type.
    let rank = |i: usize| {
        let t = meta.unknowns[i].chunk_type;
        meta.unknowns[..i]
            .iter()
            .filter(|u| u.chunk_type == t)
            .count()
    };
    for (i, u) in meta.unknowns.iter().enumerate() {
        if !u.after_idat {
            add(
                Item::Unknown(i),
                &u.chunk_type,
                rank(i),
                Placement::Side(false),
            );
        }
    }
    add(Item::Idat, b"IDAT", 0, Placement::Idat);
    for (i, u) in meta.unknowns.iter().enumerate() {
        if u.after_idat {
            add(
                Item::Unknown(i),
                &u.chunk_type,
                rank(i),
                Placement::Side(true),
            );
        }
    }

    let arranged = match order {
        Some(order) if !order.is_empty() => crate::order::arrange(&entries, order)?,
        _ => entries,
    };
    let split = arranged
        .iter()
        .position(|e| e.key == Item::Idat)
        .expect("the layout always holds IDAT");
    Ok(Layout {
        pre: arranged[..split].iter().map(|e| e.key).collect(),
        post: arranged[split + 1..].iter().map(|e| e.key).collect(),
    })
}

impl Layout {
    /// The layout of an encode whose `PLTE` / `tRNS` payloads are
    /// `plte` / `trns`, under `opts.chunk_order`.
    fn new(
        chunks: &ChunkSet<'_>,
        plte: Option<&[u8]>,
        trns: Option<&[u8]>,
        opts: &EncodeOptions,
    ) -> Result<Self> {
        chunk_layout(
            chunks,
            plte.is_some(),
            trns.is_some(),
            opts.chunk_order.as_ref(),
        )
    }

    /// The chunks after the pixel stream, written into a buffer of their
    /// own so a payload error surfaces before the pixel stream is
    /// written.
    fn render_post(
        &self,
        chunks: &ChunkSet<'_>,
        plte: Option<&[u8]>,
        trns: Option<&[u8]>,
    ) -> Result<Vec<u8>> {
        let mut post = Vec::new();
        write_items(&mut post, chunks, &self.post, plte, trns)?;
        Ok(post)
    }
}

/// Write `items` (none of them [`Item::Idat`]) in order. Returns an error
/// if a payload is invalid (a bad keyword or text string, an `sPLT` with
/// a bad name / sample depth or an 8-bit sample > 255, a non-UTF-8 XMP
/// packet, an oversized chunk).
fn write_items(
    out: &mut Vec<u8>,
    chunks: &ChunkSet<'_>,
    items: &[Item],
    plte: Option<&[u8]>,
    trns: Option<&[u8]>,
) -> Result<()> {
    let meta = chunks.meta;
    for item in items {
        match *item {
            Item::Cicp => {
                if let Some(cicp) = &chunks.cicp {
                    write_chunk(out, b"cICP", &cicp.to_bytes());
                }
            }
            Item::Iccp => {
                if let Some((name, profile)) = chunks.iccp {
                    write_chunk_streamed(out, b"iCCP", |sink| {
                        crate::metadata::write_iccp_payload(name, profile, sink)
                    })?;
                }
            }
            Item::Sbit => {
                if let Some(sbit) = &meta.sbit {
                    write_chunk(out, b"sBIT", &sbit.to_bytes());
                }
            }
            Item::Srgb => {
                if let Some(srgb) = &chunks.srgb {
                    write_chunk(out, b"sRGB", &srgb.to_bytes());
                }
            }
            Item::Gama => {
                if let Some(gama) = &chunks.gama {
                    write_chunk(out, b"gAMA", &gama.to_bytes());
                }
            }
            Item::Chrm => {
                if let Some(chrm) = &meta.chrm {
                    write_chunk(out, b"cHRM", &chrm.to_bytes());
                }
            }
            Item::Mdcv => {
                if let Some(mdcv) = &meta.mdcv {
                    write_chunk(out, b"mDCV", &mdcv.to_bytes());
                }
            }
            Item::Clli => {
                if let Some(clli) = &meta.clli {
                    write_chunk(out, b"cLLI", &clli.to_bytes());
                }
            }
            Item::Plte => {
                if let Some(p) = plte {
                    write_chunk(out, b"PLTE", p);
                }
            }
            Item::Trns => {
                if let Some(t) = trns {
                    write_chunk(out, b"tRNS", t);
                }
            }
            Item::Bkgd => {
                if let Some(bkgd) = &meta.bkgd {
                    write_chunk(out, b"bKGD", &bkgd.to_bytes());
                }
            }
            Item::Hist => {
                if let Some(hist) = &meta.hist {
                    write_chunk(out, b"hIST", &hist.to_bytes());
                }
            }
            Item::Phys => {
                if let Some(phys) = &meta.phys {
                    write_chunk(out, b"pHYs", &phys.to_bytes());
                }
            }
            Item::Time => {
                if let Some(time) = &meta.time {
                    write_chunk(out, b"tIME", &time.to_bytes());
                }
            }
            Item::Exif => {
                if let Some(exif) = chunks.exif {
                    write_chunk_streamed(out, b"eXIf", |sink| {
                        sink(exif);
                        Ok(())
                    })?;
                }
            }
            Item::Splt(i) => write_chunk(out, b"sPLT", &meta.splt[i].to_bytes()?),
            Item::Text(i) => {
                write_chunk_streamed(out, b"tEXt", |sink| meta.texts[i].write_payload(sink))?
            }
            Item::Ztxt(i) => {
                write_chunk_streamed(out, b"zTXt", |sink| meta.ztxts[i].write_payload(sink))?
            }
            Item::Itxt(i) => {
                write_chunk_streamed(out, b"iTXt", |sink| meta.itxts[i].write_payload(sink))?
            }
            Item::Xmp => {
                if let Some(xmp) = chunks.xmp {
                    write_chunk_streamed(out, b"iTXt", |sink| {
                        crate::metadata::write_itxt_payload(
                            crate::sideinfo::XMP_KEYWORD,
                            false,
                            "",
                            "",
                            xmp,
                            sink,
                        )
                    })?;
                }
            }
            Item::Unknown(i) => {
                let u = &meta.unknowns[i];
                write_chunk(out, &u.chunk_type, &u.data);
            }
            Item::Idat => {}
        }
    }
    Ok(())
}

/// Pick the on-wire `tRNS` payload bytes given the IHDR + the two
/// possible sources: the palette tail (`Pal8` only — derived from
/// `image.palette`'s alpha entries in [`ihdr_and_row_bytes`]) and
/// the optional `metadata.trns` field. The PNG spec allows at most one
/// `tRNS` chunk per file (W3C PNG3 §5.6 Table 1 "Multiple OK? No"),
/// so:
///
/// * Both sources `None` → no chunk on the wire.
/// * Exactly one source `Some` → that source's bytes.
/// * Both sources `Some` with the same payload → that payload, once.
/// * Both sources `Some` with different payloads → encode error (the
///   caller asked for two `tRNS` chunks on the same file).
///
/// When `metadata.trns` is used, the variant must match the IHDR colour
/// type — a `Trns::Rgb` paired with a grayscale IHDR would put a
/// 6-byte payload on the wire that a strict decoder would reject.
fn resolve_trns_bytes(
    ihdr: &Ihdr,
    palette_trns: Option<&[u8]>,
    meta_trns: Option<&Trns>,
) -> Result<Option<Vec<u8>>> {
    match (palette_trns, meta_trns) {
        (None, None) => Ok(None),
        (Some(p), None) => Ok(Some(p.to_vec())),
        (None, Some(t)) => {
            if !t.matches_colour_type(ihdr.colour_type) {
                return Err(Error::invalid(format!(
                    "PNG encoder: metadata.trns variant does not match \
                     IHDR colour type {} (RFC 2083 §4.2.9)",
                    ihdr.colour_type
                )));
            }
            // For ct=0 / ct=2 the keyed sample must fit in `bit_depth`
            // bits — same range check the parse path enforces (Trns::parse).
            match t {
                Trns::Grayscale(v) => {
                    let max = (1u32 << ihdr.bit_depth) - 1;
                    if (*v as u32) > max {
                        return Err(Error::invalid(format!(
                            "PNG encoder: tRNS gray value {v} exceeds 2^{} - 1 ({max})",
                            ihdr.bit_depth
                        )));
                    }
                }
                Trns::Rgb(r, g, b) => {
                    let max = (1u32 << ihdr.bit_depth) - 1;
                    for (name, v) in [("R", *r), ("G", *g), ("B", *b)] {
                        if (v as u32) > max {
                            return Err(Error::invalid(format!(
                                "PNG encoder: tRNS {name} value {v} \
                                 exceeds 2^{} - 1 ({max})",
                                ihdr.bit_depth
                            )));
                        }
                    }
                }
                Trns::Palette(_) => {
                    // No bit-depth bound on indexed alpha tables — the
                    // chunk's length-vs-PLTE-entry-count constraint is
                    // enforced when the encoder reads image.palette,
                    // not here (since we landed in the "no palette tail"
                    // branch).
                }
            }
            Ok(Some(t.to_bytes()))
        }
        // The same payload from both sources (a decoded palette image
        // re-encoded with its parsed metadata) is one chunk.
        (Some(p), Some(t)) if t.to_bytes() == p => Ok(Some(p.to_vec())),
        (Some(_), Some(_)) => Err(Error::invalid(
            "PNG encoder: both image.palette tail and metadata.trns supply a tRNS \
             chunk — only one source is allowed per file (W3C PNG3 §5.6 Table 1 \
             \"Multiple OK? No\")",
        )),
    }
}

/// IHDR + row byte count + optional PLTE / tRNS chunk payloads.
type IhdrAndRowInfo = (Ihdr, usize, Option<Vec<u8>>, Option<Vec<u8>>);

/// Validate and resolve the wire `bit_depth` from the source pixel
/// format's natural depth plus the optional `opts.bit_depth` override.
///
/// `Some(1 | 2 | 4)` requires `colour_type ∈ {0, 3}` (the only colour
/// types PNG allows sub-byte depths for — RFC 2083 §11.2.2 / Table 11.1
/// rejects RGB / Ya / RGBA sub-byte combinations). `Some(8)` is a
/// no-op for `Gray8` / `Pal8`. Anything else is an encode error.
fn resolve_bit_depth(base: u8, colour_type: u8, opts: &EncodeOptions) -> Result<u8> {
    let Some(requested) = opts.bit_depth else {
        return Ok(base);
    };
    match requested {
        // No-op overrides for the 8-bit Gray / indexed source formats.
        8 if base == 8 => Ok(8),
        1 | 2 | 4 if base == 8 && (colour_type == 0 || colour_type == 3) => Ok(requested),
        1 | 2 | 4 => Err(Error::invalid(format!(
            "PNG encoder: bit_depth {requested} requires a Gray8 or Pal8 \
             source (got colour type {colour_type} at native {base}-bit) — \
             the PNG allowed-combinations table (RFC 2083 §11.2.2 \
             Color/Bit-Depths) forbids sub-byte depths on colour types \
             2 / 4 / 6"
        ))),
        16 => Err(Error::invalid(
            "PNG encoder: bit_depth = Some(16) is unsupported — reach the \
             16-bit forms via Gray16Le / Rgb48Le / Rgba64Le source formats",
        )),
        other => Err(Error::invalid(format!(
            "PNG encoder: bit_depth = Some({other}) is not a permitted PNG \
             sample depth (allowed: 1, 2, 4 for Gray / indexed; 8 as no-op)"
        ))),
    }
}

/// Given a [`PngImage`] (and the encoder options), produce an IHDR +
/// row byte count + optional PLTE / tRNS chunk payloads.
///
/// `opts.bit_depth = Some(1 | 2 | 4)` is honoured only when the source
/// `pixel_format` is `Gray8` (colour type 0) or `Pal8` (colour type 3);
/// any other combination is an encode error. The resulting `row_bytes`
/// is the *packed* on-wire row length (`(width * bit_depth + 7) / 8`)
/// rather than the source `image.data` row stride. The packing itself
/// happens in [`flatten_and_normalise_pixels`].
pub(crate) fn ihdr_and_row_bytes(
    image: &ImageRef<'_>,
    opts: &EncodeOptions,
) -> Result<IhdrAndRowInfo> {
    let (base_bit_depth, colour_type, channels): (u8, u8, usize) = match image.format {
        PngPixelFormat::Gray8 => (8, 0, 1),
        PngPixelFormat::Gray16Le => (16, 0, 1),
        PngPixelFormat::Rgb24 => (8, 2, 3),
        PngPixelFormat::Rgb48Le => (16, 2, 3),
        PngPixelFormat::Pal8 => (8, 3, 1),
        PngPixelFormat::Ya8 => (8, 4, 2),
        PngPixelFormat::Rgba => (8, 6, 4),
        PngPixelFormat::Rgba64Le => (16, 6, 4),
        PngPixelFormat::Ya16Le => (16, 4, 2),
    };
    let bit_depth = resolve_bit_depth(base_bit_depth, colour_type, opts)?;
    // For sub-byte (bit_depth < 8) Gray / indexed, the row's wire bytes
    // are `ceil(width * bit_depth / 8)` — pixels are packed MSB-first
    // per PNG §2.3. For 8-bit and 16-bit, the channels-and-byte-width
    // formula reduces to the historical `channels * (bit_depth / 8) *
    // width`.
    let row_bytes = if bit_depth < 8 {
        ((image.width as usize) * (bit_depth as usize)).div_ceil(8)
    } else {
        channels * (bit_depth as usize / 8) * image.width as usize
    };
    let ihdr = Ihdr {
        width: image.width,
        height: image.height,
        bit_depth,
        colour_type,
        compression: 0,
        filter: 0,
        interlace: 0,
    };

    // `PLTE` carries every palette entry; `tRNS` the alpha tail up to
    // the last non-opaque entry (W3C PNG3 §11.3.1.1 — entries past the
    // tail are opaque, so a longer table would say the same thing).
    let (plte, trns) = if colour_type == 3 {
        match image.palette.filter(|p| !p.is_empty()) {
            None => {
                // Default: 1-entry black palette — useful fallback, but
                // callers normally supply one.
                (Some(vec![0u8, 0, 0]), None)
            }
            Some(p) => {
                if p.len() > 256 {
                    return Err(Error::invalid(format!(
                        "PNG encoder: palette has {} entries, PLTE allows at most 256 \
                         (W3C PNG3 §11.2.2)",
                        p.len()
                    )));
                }
                (Some(p.to_rgb()), p.alpha_tail())
            }
        }
    } else {
        (None, None)
    };

    Ok((ihdr, row_bytes, plte, trns))
}

/// Pack `image` into a flat BE-oriented row-major byte buffer that matches
/// the PNG wire format (before filtering / DEFLATE). `row_bytes` is the
/// expected byte count per row of the *wire* layout, which equals
/// `ceil(width * bit_depth / 8)` for the sub-byte Gray / indexed cases
/// and the source layout otherwise.
fn flatten_and_normalise_pixels(
    image: &ImageRef<'_>,
    ihdr: &Ihdr,
    row_bytes: usize,
) -> Result<Vec<u8>> {
    let h = image.height as usize;
    let stride = image.stride();

    // Sub-byte: source is Gray8 / Pal8 (one byte per pixel in
    // image.data); pack into MSB-first sub-byte cells per PNG §2.3.
    if ihdr.bit_depth < 8 {
        return pack_subbyte_rows(image, ihdr.bit_depth, row_bytes);
    }

    let mut out = vec![0u8; row_bytes * h];

    match image.format {
        PngPixelFormat::Gray8
        | PngPixelFormat::Rgb24
        | PngPixelFormat::Rgba
        | PngPixelFormat::Pal8
        | PngPixelFormat::Ya8 => {
            if stride == row_bytes {
                // Tightly-packed source: one whole-plane memcpy.
                out.copy_from_slice(&image.data()[..row_bytes * h]);
            } else {
                // Row-by-row copy; honour source stride.
                for y in 0..h {
                    let sstart = y * stride;
                    let dstart = y * row_bytes;
                    out[dstart..dstart + row_bytes]
                        .copy_from_slice(&image.data()[sstart..sstart + row_bytes]);
                }
            }
        }
        // 16-bit formats: source is LE per sample; PNG needs BE
        // (RFC 2083 §2.1). Paired-byte lockstep walk per row — no
        // per-sample index arithmetic.
        PngPixelFormat::Gray16Le
        | PngPixelFormat::Rgb48Le
        | PngPixelFormat::Rgba64Le
        | PngPixelFormat::Ya16Le => {
            for y in 0..h {
                let src = &image.data()[y * stride..y * stride + row_bytes];
                let dst = &mut out[y * row_bytes..(y + 1) * row_bytes];
                for (s, d) in src
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<2>().0)
                {
                    d[0] = s[1];
                    d[1] = s[0];
                }
            }
        }
    }
    Ok(out)
}

/// Pack a `Gray8` / `Pal8` source buffer into sub-byte rows for
/// PNG bit depths `1`, `2`, or `4`.
///
/// Each source byte (in `image.data`) is treated as the unscaled
/// sample value or palette index in `0..=(1 << bit_depth) - 1`. Pixels
/// are packed left-to-right with the leftmost pixel landing in the
/// high-order bits of each output byte (PNG §2.3 / W3C PNG3 §11.1.2:
/// "leftmost pixel in the high-order bits of a byte, the rightmost in
/// the low-order bits"). The last byte of each row is padded with
/// zero bits in its low-order positions when `width * bit_depth` is
/// not a multiple of 8 (the spec marks these bits unspecified; we
/// emit zeros for determinism).
///
/// A sample whose top bits exceed the `bit_depth` cap is rejected so
/// a malformed payload cannot reach the wire.
fn pack_subbyte_rows(image: &ImageRef<'_>, bit_depth: u8, row_bytes: usize) -> Result<Vec<u8>> {
    match bit_depth {
        1 => pack_subbyte_rows_const::<1>(image, row_bytes),
        2 => pack_subbyte_rows_const::<2>(image, row_bytes),
        4 => pack_subbyte_rows_const::<4>(image, row_bytes),
        other => Err(Error::invalid(format!(
            "PNG encoder: pack_subbyte_rows: unexpected sub-byte depth {other}"
        ))),
    }
}

/// [`pack_subbyte_rows`] at a compile-time bit depth: each group of
/// `8 / BD` source samples folds into one output byte with constant
/// shifts (no per-pixel division), the row's trailing partial group
/// padding the low-order bits with zeros. Sample range validation is
/// unchanged — the first out-of-range sample in row-major order errors
/// with its pixel coordinates.
fn pack_subbyte_rows_const<const BD: usize>(
    image: &ImageRef<'_>,
    row_bytes: usize,
) -> Result<Vec<u8>> {
    let h = image.height as usize;
    let w = image.width as usize;
    let stride = image.stride();
    let max: u8 = ((1u16 << BD) - 1) as u8;
    let ppb = 8 / BD; // pixels per packed byte

    let mut out = vec![0u8; row_bytes * h];
    for y in 0..h {
        let src_row = &image.data()[y * stride..y * stride + w];
        let dst_row = &mut out[y * row_bytes..(y + 1) * row_bytes];
        let mut groups = src_row.chunks_exact(ppb);
        let mut dst = dst_row.iter_mut();
        let mut x_base = 0usize;
        for (g, slot) in (&mut groups).zip(&mut dst) {
            let mut byte = 0u8;
            for (k, &v) in g.iter().enumerate() {
                if v > max {
                    return Err(subbyte_range_error::<BD>(v, x_base + k, y, max));
                }
                byte |= v << (8 - BD * (k + 1));
            }
            *slot = byte;
            x_base += ppb;
        }
        let rem = groups.remainder();
        if !rem.is_empty() {
            let slot = dst.next().expect("wire row shorter than pixel count");
            let mut byte = 0u8;
            for (k, &v) in rem.iter().enumerate() {
                if v > max {
                    return Err(subbyte_range_error::<BD>(v, x_base + k, y, max));
                }
                byte |= v << (8 - BD * (k + 1));
            }
            *slot = byte;
        }
    }
    Ok(out)
}

/// The out-of-range-sample encode error shared by the packed-group and
/// remainder halves of [`pack_subbyte_rows_const`]; same wording (and
/// same first-offending-pixel-in-row-major-order trigger) as always.
fn subbyte_range_error<const BD: usize>(v: u8, x: usize, y: usize, max: u8) -> Error {
    Error::invalid(format!(
        "PNG encoder: sub-byte sample {v} at pixel ({x},{y}) exceeds \
         2^{BD} - 1 ({max}) — callers supplying sub-byte input \
         must pre-quantize source samples to the target bit depth"
    ))
}

/// The source rows of a non-interlaced encode, in wire row order and
/// — bar the 16-bit byte order — wire byte layout. For 8-bit layouts
/// it borrows the caller's plane as is (honouring `stride`); for 16-bit
/// layouts it borrows the little-endian plane and the row streamer
/// swaps each row into big-endian on its way out (RFC 2083 §2.1); for
/// sub-byte depths it owns the MSB-packed rows [`pack_subbyte_rows`]
/// produces. Nothing larger than this is ever materialised on the
/// non-interlaced path.
pub(crate) struct RowPlane<'a> {
    data: std::borrow::Cow<'a, [u8]>,
    stride: usize,
    row_bytes: usize,
    height: usize,
    swap16: bool,
}

impl<'a> RowPlane<'a> {
    pub(crate) fn new(image: &ImageRef<'a>, ihdr: &Ihdr, row_bytes: usize) -> Result<Self> {
        let height = image.height as usize;
        if ihdr.bit_depth < 8 {
            let packed = pack_subbyte_rows(image, ihdr.bit_depth, row_bytes)?;
            return Ok(Self {
                data: std::borrow::Cow::Owned(packed),
                stride: row_bytes,
                row_bytes,
                height,
                swap16: false,
            });
        }
        let stride = image.stride();
        if stride < row_bytes {
            return Err(Error::invalid(format!(
                "PNG encoder: stride {stride} is shorter than the {row_bytes}-byte row"
            )));
        }
        let needed = if height == 0 {
            0
        } else {
            (height - 1)
                .checked_mul(stride)
                .and_then(|v| v.checked_add(row_bytes))
                .ok_or_else(|| Error::invalid("PNG encoder: plane size overflows usize"))?
        };
        if image.data().len() < needed {
            return Err(Error::invalid(format!(
                "PNG encoder: pixel buffer holds {} bytes but {height} rows at stride \
                 {stride} need {needed}",
                image.data().len()
            )));
        }
        Ok(Self {
            data: std::borrow::Cow::Borrowed(image.data()),
            stride,
            row_bytes,
            height,
            swap16: ihdr.bit_depth == 16,
        })
    }

    #[inline]
    fn row(&self, y: usize) -> &[u8] {
        &self.data[y * self.stride..y * self.stride + self.row_bytes]
    }
}

/// Resolve the filter type for one row and write the filter-type byte
/// plus the filtered bytes into `wire` (`1 + row_bytes` long).
///
/// `Adaptive` short-circuits a row identical to the previous one: the
/// §12.8 sums are then `Up = 0`, and `None` / `Sub` are also zero only
/// when the row is all zeros, so the heuristic's own answer is `Up`
/// (or `None` for an all-zero row) with every data byte zero — written
/// here as a fill without evaluating the five sums. Every other row
/// goes through the unchanged read-only heuristic, so the emitted
/// stream is byte-identical to the full §12.8 trial.
#[inline]
fn filter_row_wire(strategy: FilterStrategy, row: &[u8], prev: &[u8], bpp: usize, wire: &mut [u8]) {
    let (ft, zero) = match strategy {
        FilterStrategy::Fixed(f) => (f, false),
        FilterStrategy::Adaptive | FilterStrategy::Brute => {
            if row == prev {
                if row.iter().all(|&b| b == 0) {
                    (FilterType::None, true)
                } else {
                    (FilterType::Up, true)
                }
            } else {
                (choose_filter_heuristic(row, prev, bpp, &mut []), false)
            }
        }
        FilterStrategy::Entropy => {
            if row == prev {
                // Every data byte filters to zero: one symbol, no bits.
                if row.iter().all(|&b| b == 0) {
                    (FilterType::None, true)
                } else {
                    (FilterType::Up, true)
                }
            } else {
                // The output slot doubles as the trial buffer.
                let ft = crate::filter::choose_filter_entropy(row, prev, bpp, &mut wire[1..]);
                (ft, false)
            }
        }
    };
    wire[0] = ft as u8;
    if zero {
        wire[1..].fill(0);
    } else {
        filter_row(ft, row, prev, bpp, &mut wire[1..]);
    }
}

/// [`SegmentSource`] over a [`RowPlane`]: segment `i` is rows
/// `[i × rows_per_segment, (i + 1) × rows_per_segment)`, each delivered
/// as its filter-type byte plus filtered bytes. Workers on different
/// segments share the plane read-only; the previous row a segment
/// starts from is re-read from the plane, so segments never depend on
/// each other.
struct RowSource<'p, 'a> {
    plane: &'p RowPlane<'a>,
    bpp: usize,
    strategy: FilterStrategy,
    rows_per_segment: usize,
}

impl SegmentSource for RowSource<'_, '_> {
    fn segment_count(&self) -> usize {
        self.plane.height.div_ceil(self.rows_per_segment).max(1)
    }

    fn feed(&self, index: usize, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let plane = self.plane;
        let rb = plane.row_bytes;
        let y0 = index * self.rows_per_segment;
        let y1 = (y0 + self.rows_per_segment).min(plane.height);
        if y0 >= y1 {
            return Ok(());
        }
        let mut wire = vec![0u8; 1 + rb];
        if !plane.swap16 {
            let zero_row = vec![0u8; rb];
            for y in y0..y1 {
                let row = plane.row(y);
                let prev = if y == 0 {
                    &zero_row[..]
                } else {
                    plane.row(y - 1)
                };
                filter_row_wire(self.strategy, row, prev, self.bpp, &mut wire);
                sink(&wire)?;
            }
        } else {
            // 16-bit: the filter operates on wire (big-endian) bytes, so
            // keep the previous row's swapped form in a second buffer
            // and swap the current row in (RFC 2083 §2.1). Paired-byte
            // lockstep walk — no per-sample index arithmetic.
            let swap_into = |src: &[u8], dst: &mut [u8]| {
                for (s, d) in src
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<2>().0)
                {
                    d[0] = s[1];
                    d[1] = s[0];
                }
            };
            let mut prev = vec![0u8; rb];
            let mut cur = vec![0u8; rb];
            if y0 > 0 {
                swap_into(plane.row(y0 - 1), &mut prev);
            }
            for y in y0..y1 {
                swap_into(plane.row(y), &mut cur);
                filter_row_wire(self.strategy, &cur, &prev, self.bpp, &mut wire);
                sink(&wire)?;
                std::mem::swap(&mut prev, &mut cur);
            }
        }
        Ok(())
    }
}

/// Filter every row of `plane` under `strategy` (W3C PNG3 §12.7) and
/// deflate the `(1 + row_bytes) × height` stream into `out`, one row at
/// a time, using up to `threads` workers for the independent segments.
///
/// [`FilterStrategy::Brute`] builds and compresses the stream once per
/// candidate row-strategy (W3C PNG3 §12.7 "try every combination …
/// find what compresses best", reduced to the tractable
/// per-image-fixed search) and emits the smallest.
pub(crate) fn deflate_encode_rows(
    plane: &RowPlane<'_>,
    bpp: usize,
    strategy: FilterStrategy,
    level: u8,
    threads: usize,
    out: &mut dyn FnMut(&[u8]),
) -> Result<()> {
    let rows_per_segment = rows_per_segment(1 + plane.row_bytes);
    if strategy == FilterStrategy::Brute {
        let best = brute_compress(|cand| {
            let src = RowSource {
                plane,
                bpp,
                strategy: cand,
                rows_per_segment,
            };
            let mut v = Vec::new();
            compress_zlib(&src, level, threads, &mut |b| v.extend_from_slice(b))?;
            Ok(v)
        })?;
        out(&best);
        return Ok(());
    }
    let src = RowSource {
        plane,
        bpp,
        strategy,
        rows_per_segment,
    };
    compress_zlib(&src, level, threads, out)
}

/// Run the [`FilterStrategy::Brute`] search: `compress(cand)` yields the
/// finished zlib stream for every `cand` in
/// the brute search list (the six classic row-strategies and
/// `Entropy`); the smallest wins. The closure
/// owns the filtering + compression so the row-streaming, interlaced
/// and sub-byte paths each plug in their own stream builder.
fn brute_compress(mut compress: impl FnMut(FilterStrategy) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    let mut best: Option<Vec<u8>> = None;
    for &cand in FilterStrategy::BRUTE_SEARCH.iter() {
        let compressed = compress(cand)?;
        let smaller = best.as_ref().is_none_or(|b| compressed.len() < b.len());
        if smaller {
            best = Some(compressed);
        }
    }
    // The candidate list is non-empty, so `best` is always populated.
    best.ok_or_else(|| Error::other("PNG encoder: brute filter search produced no candidate"))
}

/// Adam7 counterpart to [`deflate_encode_rows`]: gather each of the
/// seven passes into its own sub-image, filter its rows (per-pass
/// heuristic), and concatenate `(1 + pass_row_bytes) * pass_height`
/// filtered bytes from each pass. The full concatenation is zlib-
/// compressed into one IDAT/fdAT payload.
pub(crate) fn deflate_encode_pixels_adam7(
    raw: &[u8],
    width: usize,
    height: usize,
    ihdr: &Ihdr,
    strategy: FilterStrategy,
    level: u8,
    threads: usize,
) -> Result<Vec<u8>> {
    let bpp = ihdr.bpp_for_filter()?;
    let bytes_per_pixel = ihdr.decoded_bytes_per_pixel()?;
    if strategy == FilterStrategy::Brute {
        return brute_compress(|cand| {
            let filtered =
                filter_image_stream_adam7(raw, width, height, bpp, bytes_per_pixel, cand);
            compress_bytes_to_vec(&filtered, SEGMENT_TARGET_BYTES, level, threads)
        });
    }
    let filtered_all =
        filter_image_stream_adam7(raw, width, height, bpp, bytes_per_pixel, strategy);
    compress_bytes_to_vec(&filtered_all, SEGMENT_TARGET_BYTES, level, threads)
}

/// Build the concatenated Adam7 filtered byte stream for the ≥8-bit
/// path: gather each non-empty pass into its own sub-image, filter its
/// rows under `strategy` (each pass treated as a standalone image with a
/// zero prior row at its top per §6.3), and append the
/// `(1 + pass_row_bytes) * ph` filtered bytes. Factored out of
/// [`deflate_encode_pixels_adam7`] so the [`FilterStrategy::Brute`]
/// search can rebuild the stream under each candidate row-strategy.
fn filter_image_stream_adam7(
    raw: &[u8],
    width: usize,
    height: usize,
    bpp: usize,
    bytes_per_pixel: usize,
    strategy: FilterStrategy,
) -> Vec<u8> {
    let full_row_bytes = width * bytes_per_pixel;
    let mut filtered_all = Vec::new();
    for (pass, &(sr, sc, rs, cs)) in ADAM7.iter().enumerate() {
        let (pw, ph) = adam7_pass_dims(width, height, pass);
        if pw == 0 || ph == 0 {
            continue;
        }

        // Gather the pass sub-image into a contiguous buffer at the
        // pass's own row_bytes (= pw * bytes_per_pixel, since we never
        // emit sub-byte encodes).
        let pass_row_bytes = pw * bytes_per_pixel;
        let mut pass_raw = vec![0u8; pass_row_bytes * ph];
        for py in 0..ph {
            let src_y = sr + py * rs;
            for px in 0..pw {
                let src_x = sc + px * cs;
                let src_off = src_y * full_row_bytes + src_x * bytes_per_pixel;
                let dst_off = py * pass_row_bytes + px * bytes_per_pixel;
                pass_raw[dst_off..dst_off + bytes_per_pixel]
                    .copy_from_slice(&raw[src_off..src_off + bytes_per_pixel]);
            }
        }

        // Filter this pass's rows independently, exactly like the
        // non-interlaced path.
        let prev_start = filtered_all.len();
        filtered_all.resize(prev_start + (1 + pass_row_bytes) * ph, 0);
        let mut scratch = vec![0u8; pass_row_bytes];
        let zero_row = vec![0u8; pass_row_bytes];
        for y in 0..ph {
            let row = &pass_raw[y * pass_row_bytes..(y + 1) * pass_row_bytes];
            let prev: &[u8] = if y == 0 {
                &zero_row
            } else {
                &pass_raw[(y - 1) * pass_row_bytes..y * pass_row_bytes]
            };
            let ft = strategy.pick(row, prev, bpp, &mut scratch);
            let dst_off = prev_start + y * (1 + pass_row_bytes);
            filtered_all[dst_off] = ft as u8;
            let data_slot = &mut filtered_all[dst_off + 1..dst_off + 1 + pass_row_bytes];
            filter_row(ft, row, prev, bpp, data_slot);
        }
    }
    filtered_all
}

/// Sub-byte (ct=0 / ct=3, depth 1/2/4) counterpart to
/// [`deflate_encode_pixels_adam7`].
///
/// The non-interlaced sub-byte encoder ([`pack_subbyte_rows`]) packs the
/// whole image's rows in one shot because the wire layout is contiguous.
/// Adam7 interlaced sub-byte needs a per-pass pack because each pass is
/// laid out as a standalone image: RFC 2083 §2.6 ("The data within each
/// pass is laid out as though it were a complete image of the
/// appropriate dimensions … when pixels have fewer than 8 bits, each
/// such scanline is padded as needed to fill an integral number of
/// bytes"), reinforced by §A.8 / Section 13.7 of W3C PNG3. Each pass's
/// row therefore packs `pw` pixels at `bit_depth` bits/pixel into
/// `ceil(pw * bit_depth / 8)` wire bytes, with the trailing-byte
/// low-order bits zero-padded for determinism (§2.3).
///
/// The source `image.data` is the same one-byte-per-pixel `Gray8` /
/// `Pal8` plane the non-interlaced sub-byte path consumes; samples are
/// range-checked against `(1 << bit_depth) - 1` before they reach the
/// wire so a malformed payload cannot survive an encode.
///
/// Filtering uses `bpp_for_filter` (= 1 for sub-byte per
/// [`Ihdr::bpp_for_filter`]) and `strategy` (W3C PNG3 §12.7) to pick the
/// filter for each pass row.
fn deflate_encode_pixels_adam7_subbyte(
    image: &ImageRef<'_>,
    ihdr: &Ihdr,
    strategy: FilterStrategy,
    level: u8,
    threads: usize,
) -> Result<Vec<u8>> {
    debug_assert!(ihdr.bit_depth == 1 || ihdr.bit_depth == 2 || ihdr.bit_depth == 4);
    debug_assert!(ihdr.colour_type == 0 || ihdr.colour_type == 3);
    let bpp = ihdr.bpp_for_filter()?; // = 1 for sub-byte
    // Gather + MSB-pack every non-empty Adam7 pass once (this is where
    // the per-sample bit-depth validation lives, so it must run exactly
    // once regardless of how many filter candidates we later try).
    let packed_passes = pack_subbyte_adam7_passes(image, ihdr)?;
    if strategy == FilterStrategy::Brute {
        return brute_compress(|cand| {
            let filtered = filter_subbyte_adam7_stream(&packed_passes, bpp, cand);
            compress_bytes_to_vec(&filtered, SEGMENT_TARGET_BYTES, level, threads)
        });
    }
    let filtered_all = filter_subbyte_adam7_stream(&packed_passes, bpp, strategy);
    compress_bytes_to_vec(&filtered_all, SEGMENT_TARGET_BYTES, level, threads)
}

/// One Adam7 pass after MSB-packing: `(pass_row_bytes, ph, pass_raw)`.
struct PackedPass {
    pass_row_bytes: usize,
    ph: usize,
    pass_raw: Vec<u8>,
}

/// Gather + MSB-pack every non-empty Adam7 pass of a sub-byte
/// (ct=0 / ct=3, depth 1/2/4) source into its own wire-row buffer,
/// validating each source sample against `(1 << bit_depth) - 1`. The
/// pack is strategy-independent, so it runs once even under the
/// [`FilterStrategy::Brute`] multi-candidate search.
fn pack_subbyte_adam7_passes(image: &ImageRef<'_>, ihdr: &Ihdr) -> Result<Vec<PackedPass>> {
    let bd = ihdr.bit_depth as usize;
    let max: u8 = ((1u16 << bd) - 1) as u8;
    let pixels_per_byte = 8 / bd;
    let img_w = image.width as usize;
    let img_h = image.height as usize;
    let src_stride = image.stride();

    let mut passes = Vec::new();
    for (pass, &(sr, sc, rs, cs)) in ADAM7.iter().enumerate() {
        let (pw, ph) = adam7_pass_dims(img_w, img_h, pass);
        if pw == 0 || ph == 0 {
            // §A.8 / RFC 2083 §2.6 "Caution: …some passes will be
            // entirely empty … no filter type bytes are present in an
            // empty pass."
            continue;
        }

        // Gather + pack each pass row in one go: read pw source samples
        // for this pass row at the gather stride (sr + py*rs, sc + px*cs),
        // validate the bit-depth cap, then MSB-pack into the pass's wire
        // row bytes (the same packing rule [`pack_subbyte_rows`] uses).
        let pass_row_bytes = (pw * bd).div_ceil(8);
        let mut pass_raw = vec![0u8; pass_row_bytes * ph];
        for py in 0..ph {
            let src_y = sr + py * rs;
            let dst_row = &mut pass_raw[py * pass_row_bytes..(py + 1) * pass_row_bytes];
            for px in 0..pw {
                let src_x = sc + px * cs;
                let v = image.data()[src_y * src_stride + src_x];
                if v > max {
                    return Err(Error::invalid(format!(
                        "PNG encoder: sub-byte sample {v} at pixel ({src_x},{src_y}) \
                         (Adam7 pass {p} cell ({px},{py})) exceeds \
                         2^{bd} - 1 ({max}) — callers supplying sub-byte input \
                         must pre-quantize source samples to the target bit depth",
                        p = pass + 1,
                    )));
                }
                let byte_idx = px / pixels_per_byte;
                let shift_in_byte = (pixels_per_byte - 1 - (px % pixels_per_byte)) * bd;
                dst_row[byte_idx] |= v << shift_in_byte;
            }
        }
        passes.push(PackedPass {
            pass_row_bytes,
            ph,
            pass_raw,
        });
    }
    Ok(passes)
}

/// Filter every row of every packed Adam7 pass under `strategy` and
/// concatenate the `(1 + pass_row_bytes) * ph` filtered bytes — each
/// pass filtered independently with a zero prior row at its top
/// (RFC 2083 §6.3). The strategy-dependent half of the sub-byte Adam7
/// encode, rebuilt per candidate by the [`FilterStrategy::Brute`] search.
fn filter_subbyte_adam7_stream(
    passes: &[PackedPass],
    bpp: usize,
    strategy: FilterStrategy,
) -> Vec<u8> {
    let mut filtered_all = Vec::new();
    for p in passes {
        let pass_row_bytes = p.pass_row_bytes;
        let prev_start = filtered_all.len();
        filtered_all.resize(prev_start + (1 + pass_row_bytes) * p.ph, 0);
        let mut scratch = vec![0u8; pass_row_bytes];
        let zero_row = vec![0u8; pass_row_bytes];
        for y in 0..p.ph {
            let row = &p.pass_raw[y * pass_row_bytes..(y + 1) * pass_row_bytes];
            let prev: &[u8] = if y == 0 {
                &zero_row
            } else {
                &p.pass_raw[(y - 1) * pass_row_bytes..y * pass_row_bytes]
            };
            let ft = strategy.pick(row, prev, bpp, &mut scratch);
            let dst_off = prev_start + y * (1 + pass_row_bytes);
            filtered_all[dst_off] = ft as u8;
            let data_slot = &mut filtered_all[dst_off + 1..dst_off + 1 + pass_row_bytes];
            filter_row(ft, row, prev, bpp, data_slot);
        }
    }
    filtered_all
}

// ---- APNG encode --------------------------------------------------------

/// Build an APNG file from the supplied sequence of [`PngImage`]s.
/// Standalone (no `oxideav-core`) entry point. `delay_centiseconds` is
/// applied uniformly to every frame.
///
/// All frames must share the same `width`, `height`, and `pixel_format`
/// — APNG's IHDR is fixed across the whole file. The first frame's
/// palette (for `Pal8`) is used for the file's PLTE / tRNS chunks.
pub fn encode_apng(
    frames: &[PngImage],
    delay_centiseconds: u16,
    num_plays: u32,
) -> Result<Vec<u8>> {
    encode_apng_with_options(
        frames,
        delay_centiseconds,
        num_plays,
        &EncodeOptions::default(),
    )
}

/// Same as [`encode_apng`] but honours [`EncodeOptions`]
/// (e.g. `interlace: true` for Adam7).
pub fn encode_apng_with_options(
    frames: &[PngImage],
    delay_centiseconds: u16,
    num_plays: u32,
    opts: &EncodeOptions,
) -> Result<Vec<u8>> {
    encode_apng_threaded(frames, delay_centiseconds, num_plays, opts, 1)
}

/// [`encode_apng_with_options`] with a thread budget for each frame's
/// pixel stream — see [`EncodeOptions::threads`] for the contract
/// (`threads ≤ 1` is serial; the bytes do not depend on the budget).
pub fn encode_apng_threaded(
    frames: &[PngImage],
    delay_centiseconds: u16,
    num_plays: u32,
    opts: &EncodeOptions,
    threads: usize,
) -> Result<Vec<u8>> {
    use crate::apng::{Actl, Fctl};

    if frames.is_empty() {
        return Err(Error::invalid("PNG encoder: no frames for APNG"));
    }
    let pix = frames[0].format;
    let w = frames[0].width;
    let h = frames[0].height;
    for f in &frames[1..] {
        if f.width != w || f.height != h || f.format != pix {
            return Err(Error::invalid(
                "PNG encoder: APNG frames must share width / height / pixel_format",
            ));
        }
    }
    let (mut ihdr, row_bytes, plte, trns) = ihdr_and_row_bytes(&frames[0].view(), opts)?;
    if opts.interlace {
        ihdr.interlace = 1;
    }
    // APNG shares the standalone path's metadata + tRNS resolution: the
    // first frame's `color` / `metadata` / `transparency` become chunks
    // exactly as `encode` would write them. The IHDR is fixed across
    // the whole APNG so a single resolve on the first-frame palette +
    // metadata covers every frame.
    let chunks = chunk_set(&frames[0].view(), opts)?;
    let trns = resolve_trns_bytes(&ihdr, trns.as_deref(), chunks.trns)?;
    let level = resolve_compression_level(opts)?;

    let actl = Actl {
        num_frames: frames.len() as u32,
        num_plays,
    };

    let mut out = Vec::new();
    out.extend_from_slice(&PNG_MAGIC);
    write_chunk(&mut out, b"IHDR", &ihdr.to_bytes());
    write_chunk(&mut out, b"acTL", &actl.to_bytes());
    // The chunks before the animation's pixel stream (the first fcTL and
    // IDAT, then the fcTL / fdAT pairs) and after it.
    let (plte, trns) = (plte.as_deref(), trns.as_deref());
    let layout = Layout::new(&chunks, plte, trns, opts)?;
    write_items(&mut out, &chunks, &layout.pre, plte, trns)?;
    let post = layout.render_post(&chunks, plte, trns)?;

    // Same four filter sites as the standalone encoder (RFC 2083
    // §A.8 sub-image-per-pass rule for the interlaced forms),
    // streamed straight into the IDAT / fdAT chunk. The first frame is
    // the default image: its fcTL (sequence 0) precedes the IDAT.
    let fctl = Fctl::new(0, ihdr.width, ihdr.height).with_delay(delay_centiseconds, 100);
    write_chunk(&mut out, b"fcTL", &fctl.to_bytes());
    write_pixel_stream(
        &mut out,
        b"IDAT",
        &[],
        &frames[0].view(),
        &ihdr,
        row_bytes,
        opts,
        level,
        threads,
    )?;
    let stream = FrameStream {
        ihdr,
        row_bytes,
        level,
    };
    let mut seq: u32 = 1;
    for frame in &frames[1..] {
        stream.write_frame(
            &mut out,
            &frame.view(),
            opts,
            threads,
            seq,
            delay_centiseconds,
            100,
        )?;
        seq += 2;
    }

    out.extend_from_slice(&post);
    write_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// How every frame of a full-canvas APNG is compressed: the canvas
/// IHDR (interlace included), its wire row length and the DEFLATE
/// level. [`encode_apng_threaded`] and the framework encoder write the
/// frames after the first through [`Self::write_frame`], so both put
/// the same bytes on the wire.
pub(crate) struct FrameStream {
    ihdr: Ihdr,
    row_bytes: usize,
    level: u8,
}

impl FrameStream {
    /// The stream for the frames of an animation whose first frame is
    /// `image`, under `opts`: the IHDR, row length and level
    /// [`encode_apng_threaded`] derives from its first frame. Reads the
    /// geometry, layout and palette, never the pixels.
    pub(crate) fn new(image: &ImageRef<'_>, opts: &EncodeOptions) -> Result<Self> {
        let (mut ihdr, row_bytes, _, _) = ihdr_and_row_bytes(image, opts)?;
        if opts.interlace {
            ihdr.interlace = 1;
        }
        Ok(Self {
            ihdr,
            row_bytes,
            level: resolve_compression_level(opts)?,
        })
    }

    /// Append one full-canvas frame after the first: its `fcTL`
    /// numbered `sequence`, then its pixels in an `fdAT` numbered
    /// `sequence + 1` (W3C PNG3 §4.9.2: one sequence shared by `fcTL`
    /// and `fdAT`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write_frame(
        &self,
        out: &mut Vec<u8>,
        image: &ImageRef<'_>,
        opts: &EncodeOptions,
        threads: usize,
        sequence: u32,
        delay_num: u16,
        delay_den: u16,
    ) -> Result<()> {
        let fctl = crate::apng::Fctl::new(sequence, self.ihdr.width, self.ihdr.height)
            .with_delay(delay_num, delay_den);
        write_chunk(out, b"fcTL", &fctl.to_bytes());
        write_pixel_stream(
            out,
            b"fdAT",
            &(sequence + 1).to_be_bytes(),
            image,
            &self.ihdr,
            self.row_bytes,
            opts,
            self.level,
            threads,
        )
    }

    /// Append one frame after the first as the region `fctl` names:
    /// `fctl` as given (its sequence number included), then `image` —
    /// `fctl.width × fctl.height` pixels in the stream's layout — in an
    /// `fdAT` numbered `fctl.sequence_number + 1`. Every IHDR property
    /// but the size is the stream's (W3C PNG3 §11.3.6.3).
    pub(crate) fn write_region(
        &self,
        out: &mut Vec<u8>,
        image: &ImageRef<'_>,
        opts: &EncodeOptions,
        threads: usize,
        fctl: &crate::apng::Fctl,
    ) -> Result<()> {
        let sub_ihdr = Ihdr {
            width: image.width,
            height: image.height,
            ..self.ihdr
        };
        write_chunk(out, b"fcTL", &fctl.to_bytes());
        write_pixel_stream(
            out,
            b"fdAT",
            &(fctl.sequence_number + 1).to_be_bytes(),
            image,
            &sub_ihdr,
            region_row_bytes(&sub_ihdr, image.width),
            opts,
            self.level,
            threads,
        )
    }
}

/// Where the parts of a still PNG lie in the buffer it was written to,
/// recorded at [`write_png`]'s cut points.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StillLayout {
    /// End of the `IHDR` chunk.
    ihdr_end: usize,
    /// Start of the `IDAT` chunk.
    idat_start: usize,
    /// End of the `IDAT` chunk.
    idat_end: usize,
}

/// [`write_png`] for `image` into a fresh buffer, returning the file
/// and the [`StillLayout`] its cut points recorded.
pub(crate) fn encode_still(
    image: &ImageRef<'_>,
    opts: &EncodeOptions,
    threads: usize,
) -> Result<(Vec<u8>, StillLayout)> {
    let mut layout = StillLayout {
        ihdr_end: 0,
        idat_start: 0,
        idat_end: 0,
    };
    let mut still = Vec::new();
    write_png(image, opts, threads, &mut still, &mut |cut, out| {
        match cut {
            Cut::AfterIhdr => layout.ihdr_end = out.len(),
            Cut::BeforeIdat => layout.idat_start = out.len(),
            Cut::AfterIdat => layout.idat_end = out.len(),
            Cut::End => {}
        }
        Ok(())
    })?;
    Ok((still, layout))
}

/// Turn a still from [`encode_still`] into the APNG of `num_frames`
/// frames whose first frame is that image, covering the canvas: `acTL`
/// after the `IHDR`, `first` (the first frame's `fcTL`: sequence 0,
/// its delay, `dispose_op` and `blend_op`) before the `IDAT`, and
/// `later_frames` (the `fcTL` / `fdAT` pairs of the other frames, as
/// [`FrameStream::write_frame`] / [`FrameStream::write_region`] write
/// them) after it. For full-canvas frames the result is the file
/// [`encode_apng_threaded`] writes for the same frames, so a caller can
/// compress each frame as it arrives and choose between a still and an
/// animation afterwards. The still and the later frames are copied once
/// into the new file.
pub(crate) fn still_to_apng(
    still: &[u8],
    layout: &StillLayout,
    later_frames: &[u8],
    num_frames: u32,
    num_plays: u32,
    first: &crate::apng::Fctl,
) -> Vec<u8> {
    let actl = crate::apng::Actl::new(num_frames, num_plays);
    // acTL and fcTL chunks: 12 bytes of framing plus 8 and 26 of data.
    let mut out = Vec::with_capacity(still.len() + 20 + 38 + later_frames.len());
    out.extend_from_slice(&still[..layout.ihdr_end]);
    write_chunk(&mut out, b"acTL", &actl.to_bytes());
    out.extend_from_slice(&still[layout.ihdr_end..layout.idat_start]);
    write_chunk(&mut out, b"fcTL", &first.to_bytes());
    out.extend_from_slice(&still[layout.idat_start..layout.idat_end]);
    out.extend_from_slice(later_frames);
    out.extend_from_slice(&still[layout.idat_end..]);
    out
}

/// A still from [`encode_still`] as one animation frame on its own:
/// the still with `fctl` (the frame's region, delay and ops) as a chunk
/// after its `IHDR`, and no `acTL` — the packet the container's
/// demuxer cuts an animation into and its muxer assembles one from. A
/// PNG reader shows it as the still it is.
pub(crate) fn still_to_frame_packet(
    still: &[u8],
    layout: &StillLayout,
    fctl: &crate::apng::Fctl,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(still.len() + 38);
    out.extend_from_slice(&still[..layout.ihdr_end]);
    write_chunk(&mut out, b"fcTL", &fctl.to_bytes());
    out.extend_from_slice(&still[layout.ihdr_end..]);
    out
}

/// [`still_to_apng`] for a first frame that is a region of a
/// `canvas_width × canvas_height` canvas rather than the whole of it.
/// The `fcTL` of a default image must name the whole canvas (W3C PNG3
/// §11.3.6.2), so the file gets a default image that "is not part of
/// the animation" (§4.9.1) — blank, every sample zero — and the still's
/// pixel stream becomes the first frame's `fdAT`: `IHDR` (the canvas),
/// `acTL`, the still's leading chunks, the blank `IDAT`, `first`
/// (sequence 0), the `fdAT` (sequence 1), `later_frames` (numbered
/// from 2), the still's trailing chunks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn still_to_region_apng(
    still: &[u8],
    layout: &StillLayout,
    canvas_width: u32,
    canvas_height: u32,
    later_frames: &[u8],
    num_frames: u32,
    num_plays: u32,
    first: &crate::apng::Fctl,
) -> Result<Vec<u8>> {
    // The still's IHDR body: after the signature and the chunk's
    // length and type.
    let ihdr_body = PNG_MAGIC.len() + 8;
    let canvas = Ihdr {
        width: canvas_width,
        height: canvas_height,
        ..Ihdr::parse(&still[ihdr_body..layout.ihdr_end - 4])?
    };
    let actl = crate::apng::Actl::new(num_frames, num_plays);
    let blank = zero_image_idat(&canvas)?;
    let mut out = Vec::with_capacity(still.len() + blank.len() + 82 + later_frames.len());
    out.extend_from_slice(&PNG_MAGIC);
    write_chunk(&mut out, b"IHDR", &canvas.to_bytes());
    write_chunk(&mut out, b"acTL", &actl.to_bytes());
    out.extend_from_slice(&still[layout.ihdr_end..layout.idat_start]);
    write_chunk(&mut out, b"IDAT", &blank);
    write_chunk(&mut out, b"fcTL", &first.to_bytes());
    // The IDAT chunk's data, between its length + type and its CRC.
    let mut fdat = ChunkWriter::begin(&mut out, b"fdAT");
    fdat.write(&(first.sequence_number + 1).to_be_bytes());
    fdat.write(&still[layout.idat_start + 8..layout.idat_end - 4]);
    fdat.finish()?;
    out.extend_from_slice(later_frames);
    out.extend_from_slice(&still[layout.idat_end..]);
    Ok(out)
}

/// The zlib stream of a `canvas`-sized image whose samples are all zero
/// (fully transparent black for the alpha formats): the hidden default
/// image an APNG needs when its first frame does not cover the whole
/// canvas (the default image's `fcTL` must be the IHDR size at 0, 0,
/// W3C PNG3 §11.3.6.2, and a default image without an `fcTL` "is not
/// part of the animation", §4.9.1).
pub(crate) fn zero_image_idat(canvas: &Ihdr) -> Result<Vec<u8>> {
    /// `len` zero bytes (every filter byte 0 = None, every sample 0),
    /// handed to the compressor a piece at a time: the canvas size is
    /// the file's word, so the stream is never held uncompressed.
    struct Zeros(u64);
    impl SegmentSource for Zeros {
        fn segment_count(&self) -> usize {
            1
        }
        fn feed(&self, _index: usize, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
            static PIECE: [u8; 1 << 16] = [0u8; 1 << 16];
            let mut left = self.0;
            while left > 0 {
                let n = left.min(PIECE.len() as u64) as usize;
                sink(&PIECE[..n])?;
                left -= n as u64;
            }
            Ok(())
        }
    }
    // The filtered-stream size the header implies, both interlace
    // layouts: the size the decoder bounds its inflate by.
    let len = canvas.expected_filtered_len()?;
    let mut out = Vec::new();
    compress_zlib(&Zeros(len), 9, 1, &mut |b| out.extend_from_slice(b))?;
    Ok(out)
}

// ---- Region-aware APNG encode ------------------------------------------

/// One animation step for the region-aware APNG encoder
/// ([`encode_apng_frames`] / [`encode_apng_frames_with_options`]).
///
/// Unlike [`encode_apng`] — which paints every frame across the whole
/// canvas with `Disposal::None` / `Blend::Source` and one shared delay —
/// each [`ApngFrameSpec`] carries its own sub-region (`x_offset` /
/// `y_offset` plus the embedded `image`'s `width` / `height`), its own
/// `delay_num` / `delay_den` rational duration, and its own
/// `dispose_op` / `blend_op` so the emitted `fcTL` carries the full
/// W3C PNG 3rd Edition §11.3.6.1 frame-control surface the decoder
/// already composites.
///
/// The embedded `image` holds only the pixels of the sub-region — its
/// `width` / `height` are the `fcTL` frame dimensions, NOT the canvas
/// dimensions. `x_offset` / `y_offset` place that region on the canvas;
/// `x_offset + image.width` must not exceed the canvas width and
/// likewise for height (§11.3.6.1: the region "may not fall outside of
/// the default image"). Every frame's `image.pixel_format` must equal
/// the canvas pixel format because a PNG file carries one IHDR.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ApngFrameSpec {
    /// Sub-region pixels for this frame. `image.width` / `image.height`
    /// are the `fcTL` frame extent; `image.pixel_format` must match the
    /// canvas format; `image.palette` (for `Pal8`) is ignored here — the
    /// file's PLTE / tRNS come from the canvas-level palette.
    pub image: PngImage,
    /// Frame-region left edge on the canvas, in pixels.
    pub x_offset: u32,
    /// Frame-region top edge on the canvas, in pixels.
    pub y_offset: u32,
    /// `fcTL` `delay_num`: numerator of the frame-display rational
    /// duration (seconds).
    pub delay_num: u16,
    /// `fcTL` `delay_den`: denominator of the rational duration. `0` is
    /// interpreted as `100` by the spec; the encoder rewrites a supplied
    /// `0` to `100` so the on-wire value is unambiguous.
    pub delay_den: u16,
    /// Disposal applied to the frame region *after* this frame is shown.
    pub dispose_op: Disposal,
    /// How this frame's pixels combine with the canvas underneath.
    pub blend_op: Blend,
}

impl ApngFrameSpec {
    /// A frame at offset (0, 0) with a zero delay (`delay_num = 0`, `delay_den = 100`), `Disposal::None` and `Blend::Source`; chain `with_*` setters to adjust.
    pub fn new(image: PngImage) -> Self {
        Self {
            image,
            x_offset: 0,
            y_offset: 0,
            delay_num: 0,
            delay_den: 100,
            dispose_op: Disposal::None,
            blend_op: Blend::Source,
        }
    }

    /// Frame-region left edge on the canvas, in pixels.
    pub fn with_x_offset(mut self, x_offset: u32) -> Self {
        self.x_offset = x_offset;
        self
    }

    /// Frame-region top edge on the canvas, in pixels.
    pub fn with_y_offset(mut self, y_offset: u32) -> Self {
        self.y_offset = y_offset;
        self
    }

    /// `fcTL` `delay_num` (numerator of the frame duration in seconds).
    pub fn with_delay_num(mut self, delay_num: u16) -> Self {
        self.delay_num = delay_num;
        self
    }

    /// `fcTL` `delay_den` (denominator; `0` is written as `100`).
    pub fn with_delay_den(mut self, delay_den: u16) -> Self {
        self.delay_den = delay_den;
        self
    }

    /// Disposal applied to the frame region after this frame is shown.
    pub fn with_dispose_op(mut self, dispose_op: Disposal) -> Self {
        self.dispose_op = dispose_op;
        self
    }

    /// How this frame's pixels combine with the canvas underneath.
    pub fn with_blend_op(mut self, blend_op: Blend) -> Self {
        self.blend_op = blend_op;
        self
    }

    /// Convenience constructor for a full-canvas frame at the given
    /// integer-centisecond delay with `Disposal::None` / `Blend::Source`
    /// — the same defaults [`encode_apng`] applies, but reachable from a
    /// per-frame `Vec<ApngFrameSpec>`.
    pub fn full_canvas(image: PngImage, delay_centiseconds: u16) -> Self {
        Self {
            image,
            x_offset: 0,
            y_offset: 0,
            delay_num: delay_centiseconds,
            delay_den: 100,
            dispose_op: Disposal::None,
            blend_op: Blend::Source,
        }
    }
}

/// Encode a region-aware APNG from per-frame [`ApngFrameSpec`]s using
/// default encoder options.
///
/// `canvas_width` / `canvas_height` are the IHDR (default-image)
/// dimensions. `default_image`, when `Some`, is a still image painted
/// into the `IDAT` and shown by non-APNG-aware viewers; it is NOT part
/// of the animation (the first `fcTL` does not claim it), so `acTL`'s
/// `num_frames` equals `frames.len()`. When `default_image` is `None`,
/// the first frame's pixels become the `IDAT` default image *and* the
/// first animation frame (the `fcTL` precedes `IDAT`), matching the
/// `first_frame_is_default` path the decoder recognises.
///
/// See [`encode_apng_frames_with_options`] for the option-bearing form
/// and the full list of validation rules.
pub fn encode_apng_frames(
    canvas_width: u32,
    canvas_height: u32,
    default_image: Option<&PngImage>,
    frames: &[ApngFrameSpec],
    num_plays: u32,
) -> Result<Vec<u8>> {
    encode_apng_frames_with_options(
        canvas_width,
        canvas_height,
        default_image,
        frames,
        num_plays,
        &EncodeOptions::default(),
    )
}

/// Encode a region-aware APNG, honouring [`EncodeOptions`].
///
/// Layout produced (W3C PNG 3rd Edition §4.9 / §11.3.6):
///
/// * `IHDR` (canvas dimensions) → `acTL` → before-PLTE metadata →
///   optional `PLTE` / `tRNS` → before-IDAT metadata.
/// * When `default_image` is `Some`, its full-canvas pixels go in an
///   `IDAT` *before* the first `fcTL`; that still image is excluded from
///   the animation. When `default_image` is `None`, the first `fcTL`
///   precedes the `IDAT` so the first animation frame doubles as the
///   default image (`first_frame_is_default`).
/// * Each frame emits an `fcTL` carrying the frame's region, rational
///   delay, and dispose / blend ops. The very first `fcTL` carries
///   sequence number 0; every subsequent `fcTL` / `fdAT` sequence number
///   is contiguous-ascending (§4.9.2). Non-default frame pixels ride in
///   `fdAT`.
/// * `IEND`.
///
/// Validation (all errors before any wire bytes are committed):
///
/// * `frames` must be non-empty and the canvas dimensions non-zero.
/// * The canvas format / bit-depth is taken from `default_image` (if
///   present) else the first frame; every frame's `image.pixel_format`
///   must equal it.
/// * Each frame's region must satisfy §11.3.6.1: non-zero extent and
///   `x_offset + width ≤ canvas_width`, `y_offset + height ≤
///   canvas_height`.
/// * A `default_image`, when present, must span the full canvas. With no
///   separate default image the *first* frame must span the full canvas
///   (the IDAT is a complete default image).
pub fn encode_apng_frames_with_options(
    canvas_width: u32,
    canvas_height: u32,
    default_image: Option<&PngImage>,
    frames: &[ApngFrameSpec],
    num_plays: u32,
    opts: &EncodeOptions,
) -> Result<Vec<u8>> {
    encode_apng_frames_threaded(
        canvas_width,
        canvas_height,
        default_image,
        frames,
        num_plays,
        opts,
        1,
    )
}

/// [`encode_apng_frames_with_options`] with a thread budget for each
/// frame's pixel stream — see [`EncodeOptions::threads`] for the
/// contract (`threads ≤ 1` is serial; the bytes do not depend on the
/// budget).
#[allow(clippy::too_many_arguments)]
pub fn encode_apng_frames_threaded(
    canvas_width: u32,
    canvas_height: u32,
    default_image: Option<&PngImage>,
    frames: &[ApngFrameSpec],
    num_plays: u32,
    opts: &EncodeOptions,
    threads: usize,
) -> Result<Vec<u8>> {
    let regions: Vec<ApngRegion<'_>> = frames
        .iter()
        .map(|f| ApngRegion {
            image: &f.image,
            x_offset: f.x_offset,
            y_offset: f.y_offset,
            delay_num: f.delay_num,
            delay_den: f.delay_den,
            dispose_op: f.dispose_op,
            blend_op: f.blend_op,
        })
        .collect();
    encode_apng_regions(
        canvas_width,
        canvas_height,
        default_image,
        &regions,
        num_plays,
        opts,
        threads,
    )
}

/// One animation step by reference: [`ApngFrameSpec`] without owning
/// the image, so [`crate::encode_all`] can encode borrowed frames.
pub(crate) struct ApngRegion<'a> {
    pub(crate) image: &'a PngImage,
    pub(crate) x_offset: u32,
    pub(crate) y_offset: u32,
    pub(crate) delay_num: u16,
    pub(crate) delay_den: u16,
    pub(crate) dispose_op: Disposal,
    pub(crate) blend_op: Blend,
}

/// Full-canvas frames with a shared geometry and per-frame
/// `delay_num / delay_den`, written as `Disposal::None` /
/// `Blend::Source` — the [`crate::encode_all`] shape. The canvas is
/// the first frame's geometry.
pub(crate) fn encode_apng_full_canvas(
    frames: &[(&PngImage, u16, u16)],
    num_plays: u32,
    opts: &EncodeOptions,
) -> Result<Vec<u8>> {
    let Some((first, _, _)) = frames.first() else {
        return Err(Error::invalid("PNG encoder: no frames for APNG"));
    };
    for (i, (f, _, _)) in frames.iter().enumerate().skip(1) {
        if f.width != first.width || f.height != first.height || f.format != first.format {
            return Err(Error::invalid(format!(
                "PNG encoder: frame {i} is {}×{} {:?}, the canvas (frame 0) is {}×{} {:?} — \
                 encode_all frames share one geometry and layout",
                f.width, f.height, f.format, first.width, first.height, first.format
            )));
        }
    }
    let regions: Vec<ApngRegion<'_>> = frames
        .iter()
        .map(|&(image, delay_num, delay_den)| ApngRegion {
            image,
            x_offset: 0,
            y_offset: 0,
            delay_num,
            delay_den,
            dispose_op: Disposal::None,
            blend_op: Blend::Source,
        })
        .collect();
    encode_apng_regions(
        first.width,
        first.height,
        None,
        &regions,
        num_plays,
        opts,
        opts.threads.max(1),
    )
}

#[allow(clippy::too_many_arguments)]
fn encode_apng_regions(
    canvas_width: u32,
    canvas_height: u32,
    default_image: Option<&PngImage>,
    frames: &[ApngRegion<'_>],
    num_plays: u32,
    opts: &EncodeOptions,
    threads: usize,
) -> Result<Vec<u8>> {
    use crate::apng::{Actl, Fctl};

    if frames.is_empty() {
        return Err(Error::invalid("PNG encoder: no frames for APNG"));
    }
    if canvas_width == 0 || canvas_height == 0 {
        return Err(Error::invalid(
            "PNG encoder: APNG canvas width / height must be greater than zero",
        ));
    }

    // The canvas pixel format / palette come from the default image when
    // one is supplied (it fills the IDAT and fixes the IHDR), otherwise
    // from the first animation frame (which doubles as the default image).
    let canvas_fmt = match default_image {
        Some(d) => d.format,
        None => frames[0].image.format,
    };
    for (i, f) in frames.iter().enumerate() {
        if f.image.format != canvas_fmt {
            return Err(Error::invalid(format!(
                "PNG encoder: APNG frame {i} pixel_format differs from the canvas \
                 format — a PNG file carries a single IHDR"
            )));
        }
    }
    if let Some(d) = default_image
        && (d.width != canvas_width || d.height != canvas_height)
    {
        return Err(Error::invalid(format!(
            "PNG encoder: APNG default image {}x{} must span the full canvas {canvas_width}x{canvas_height}",
            d.width, d.height
        )));
    }
    if default_image.is_none() {
        let f0 = &frames[0];
        if f0.image.width != canvas_width || f0.image.height != canvas_height {
            return Err(Error::invalid(format!(
                "PNG encoder: with no separate default image the first APNG frame must \
                 span the full canvas (got {}x{} for a {canvas_width}x{canvas_height} canvas); \
                 supply a full-canvas default image to use a partial first frame",
                f0.image.width, f0.image.height
            )));
        }
        // W3C PNG3 §11.3.5.1: the default-image fcTL (the one preceding IDAT,
        // which here is the first frame's) must have x_offset = y_offset = 0.
        // Reject a non-zero offset explicitly rather than letting it surface
        // as an opaque region-bounds failure downstream.
        if f0.x_offset != 0 || f0.y_offset != 0 {
            return Err(Error::invalid(format!(
                "PNG encoder: with no separate default image the first APNG frame is the \
                 default-image fcTL and must sit at offset (0, 0) (W3C PNG3 §11.3.5.1); \
                 got ({}, {})",
                f0.x_offset, f0.y_offset
            )));
        }
    }

    // Validate every frame region against the canvas up front so a bad
    // offset is reported before any compression work happens.
    for (i, f) in frames.iter().enumerate() {
        let fctl = Fctl {
            sequence_number: 0,
            width: f.image.width,
            height: f.image.height,
            x_offset: f.x_offset,
            y_offset: f.y_offset,
            delay_num: f.delay_num,
            delay_den: f.delay_den,
            dispose_op: f.dispose_op,
            blend_op: f.blend_op,
        };
        fctl.validate_within_canvas(canvas_width, canvas_height)
            .map_err(|e| Error::invalid(format!("PNG encoder: APNG frame {i}: {e}")))?;
    }

    // Synthesise a full-canvas probe image (no pixel buffer — it only
    // carries geometry, layout and palette) so colour-type / bit-depth
    // / palette resolution reuse the standalone IHDR path.
    let palette_src = match default_image {
        Some(d) => d,
        None => frames[0].image,
    }
    .view();
    let canvas_probe = ImageRef {
        width: canvas_width,
        height: canvas_height,
        format: canvas_fmt,
        stride: canvas_width as usize * canvas_fmt.bytes_per_pixel(),
        data: &[],
        ..palette_src
    };
    let (mut ihdr, _canvas_row_bytes, plte, trns) = ihdr_and_row_bytes(&canvas_probe, opts)?;
    if opts.interlace {
        ihdr.interlace = 1;
    }
    // The canvas source's `color` / `metadata` / `transparency` become
    // chunks exactly as `encode` would write them for a still image.
    let chunks = chunk_set(&palette_src, opts)?;
    let trns = resolve_trns_bytes(&ihdr, trns.as_deref(), chunks.trns)?;
    let level = resolve_compression_level(opts)?;

    let actl = Actl {
        num_frames: frames.len() as u32,
        num_plays,
    };

    let mut out = Vec::new();
    out.extend_from_slice(&PNG_MAGIC);
    write_chunk(&mut out, b"IHDR", &ihdr.to_bytes());
    write_chunk(&mut out, b"acTL", &actl.to_bytes());
    let (plte, trns) = (plte.as_deref(), trns.as_deref());
    let layout = Layout::new(&chunks, plte, trns, opts)?;
    write_items(&mut out, &chunks, &layout.pre, plte, trns)?;
    let post = layout.render_post(&chunks, plte, trns)?;

    // Compress one frame's sub-region pixels straight into an IDAT /
    // fdAT chunk using the frame's own dimensions (the fcTL extent) as
    // a synthetic IHDR.
    let write_region =
        |out: &mut Vec<u8>, chunk_type: &[u8; 4], prefix: &[u8], img: &PngImage| -> Result<()> {
            let sub_ihdr = Ihdr {
                width: img.width,
                height: img.height,
                ..ihdr
            };
            let row_bytes = region_row_bytes(&sub_ihdr, img.width);
            write_pixel_stream(
                out,
                chunk_type,
                prefix,
                &img.view(),
                &sub_ihdr,
                row_bytes,
                opts,
                level,
                threads,
            )
        };

    // When a separate default image is supplied, its full-canvas pixels
    // fill the IDAT *before* the first fcTL — it is the still image
    // non-APNG viewers show and is not part of the animation.
    if let Some(d) = default_image {
        write_region(&mut out, b"IDAT", &[], d)?;
    }

    let mut seq: u32 = 0;
    for (idx, f) in frames.iter().enumerate() {
        let fctl = Fctl {
            sequence_number: seq,
            width: f.image.width,
            height: f.image.height,
            x_offset: f.x_offset,
            y_offset: f.y_offset,
            delay_num: f.delay_num,
            delay_den: if f.delay_den == 0 { 100 } else { f.delay_den },
            dispose_op: f.dispose_op,
            blend_op: f.blend_op,
        };
        write_chunk(&mut out, b"fcTL", &fctl.to_bytes());
        seq += 1;

        if idx == 0 && default_image.is_none() {
            // No separate default image: the first frame *is* the default
            // image, so its full-canvas pixels ride in IDAT (after its
            // fcTL → first_frame_is_default).
            write_region(&mut out, b"IDAT", &[], f.image)?;
        } else {
            write_region(&mut out, b"fdAT", &seq.to_be_bytes(), f.image)?;
            seq += 1;
        }
    }

    out.extend_from_slice(&post);
    write_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// Wire row-byte count for a frame sub-region: `ceil(width * bit_depth /
/// 8)` for sub-byte (ct=0 / ct=3 at depth 1/2/4), else
/// `channels * (bit_depth / 8) * width`. Mirrors the per-row layout
/// [`ihdr_and_row_bytes`] computes for a whole image but for an arbitrary
/// region width.
fn region_row_bytes(ihdr: &Ihdr, width: u32) -> usize {
    let channels = match ihdr.colour_type {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => 1,
    };
    if ihdr.bit_depth < 8 {
        ((width as usize) * (ihdr.bit_depth as usize)).div_ceil(8)
    } else {
        channels * (ihdr.bit_depth as usize / 8) * width as usize
    }
}
