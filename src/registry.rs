//! `oxideav-core` integration layer for `oxideav-png`.
//!
//! Gated behind the default-on `registry` feature so image-library
//! consumers can depend on `oxideav-png` with `default-features = false`
//! and skip the `oxideav-core` dependency entirely.
//!
//! The module exposes:
//! * [`register`] / [`register_codecs`] / [`register_containers`] — the
//!   `CodecRegistry` / `ContainerRegistry` entry points the umbrella
//!   `oxideav` crate calls during framework initialisation.
//! * [`PngDecoder`] / [`PngEncoder`] — the trait-side surface that
//!   wraps the framework-free [`crate::decode`] / [`crate::encode`]
//!   entry points.
//! * `From<PngImage> for VideoFrame` and [`PngImage::from_video_frame`]
//!   — the plane plus the palette / colour-signal side-channels.
//! * The `From<PngError> for oxideav_core::Error` conversion + the
//!   `CodecOptionsStruct` impl for [`EncodeOptions`].
//! * [`decode_png_to_frame`] / [`encode_single`] /
//!   [`encode_single_with_options`] — `VideoFrame`-flavoured wrappers
//!   preserved for existing callers that pre-date the `PngImage` API.

use std::collections::VecDeque;

use oxideav_core::Decoder;
use oxideav_core::Encoder;
use oxideav_core::RuntimeContext;
use oxideav_core::{
    BlobKind, CodecCapabilities, CodecId, CodecInfo, CodecOptionsStruct, CodecParameters,
    CodecRegistry, ColorPrimaries, ColorSignal, ContainerRegistry, ExecutionContext, Frame,
    MatrixCoefficients, MediaType, MetadataBlob, OptionField, OptionKind, OptionValue, Packet,
    PixelFormat, Rational, TimeBase, TransferCharacteristics, VideoFrame, VideoPlane,
    parse_options,
};

use crate::decoder::CODEC_ID_STR;
use crate::encoder::{
    EncodeOptions, FrameStream, StillLayout, encode_still, encode_view, still_to_apng,
    still_to_frame_packet, still_to_region_apng,
};
use crate::error::PngError;
use crate::image::{ColorInfo, ColorRange, ImageRef, Metadata, Palette, PngImage, PngPixelFormat};
use crate::layer::{LAYER_KIND, fctl_from_record, record_from_fctl};
use crate::options::DecodeOptions;

/// The blob kind of the `image-layer` frame record ([`crate::layer`]).
const LAYER: BlobKind = BlobKind::from_static(LAYER_KIND);

/// Convert a [`PngError`] into the framework-shared
/// `oxideav_core::Error` so trait impls in this crate can use `?` on
/// errors returned by the framework-free decode/encode functions.
impl From<PngError> for oxideav_core::Error {
    fn from(e: PngError) -> Self {
        match e {
            PngError::InvalidData(s) => oxideav_core::Error::InvalidData(s),
            PngError::Unsupported(s) => oxideav_core::Error::Unsupported(s),
            PngError::LimitExceeded(s) => oxideav_core::Error::ResourceExhausted(s),
            PngError::Io(e) => oxideav_core::Error::Io(e),
            PngError::Eof => oxideav_core::Error::Eof,
            PngError::NeedMore => oxideav_core::Error::NeedMore,
            PngError::Other(s) => oxideav_core::Error::other(s),
        }
    }
}

/// Map a framework pixel format to [`PngPixelFormat`]. Returns `Err` for
/// pixel formats the PNG codec can't represent.
fn from_core_pixel_format(pf: PixelFormat) -> oxideav_core::Result<PngPixelFormat> {
    Ok(png_pixel_format(pf)?)
}

/// [`from_core_pixel_format`] with the crate's own error type.
fn png_pixel_format(pf: PixelFormat) -> Result<PngPixelFormat, PngError> {
    Ok(match pf {
        PixelFormat::Gray8 => PngPixelFormat::Gray8,
        PixelFormat::Gray16Le => PngPixelFormat::Gray16Le,
        PixelFormat::Rgb24 => PngPixelFormat::Rgb24,
        PixelFormat::Rgb48Le => PngPixelFormat::Rgb48Le,
        PixelFormat::Pal8 => PngPixelFormat::Pal8,
        PixelFormat::Ya8 => PngPixelFormat::Ya8,
        PixelFormat::Rgba => PngPixelFormat::Rgba,
        PixelFormat::Rgba64Le => PngPixelFormat::Rgba64Le,
        PixelFormat::Ya16Le => PngPixelFormat::Ya16Le,
        other => {
            return Err(PngError::unsupported(format!(
                "PNG: pixel format {other:?} not supported"
            )));
        }
    })
}

/// The 1:1 name mapping from [`PngPixelFormat`] to the framework enum.
pub fn to_core_pixel_format(pf: PngPixelFormat) -> PixelFormat {
    match pf {
        PngPixelFormat::Gray8 => PixelFormat::Gray8,
        PngPixelFormat::Gray16Le => PixelFormat::Gray16Le,
        PngPixelFormat::Rgb24 => PixelFormat::Rgb24,
        PngPixelFormat::Rgb48Le => PixelFormat::Rgb48Le,
        PngPixelFormat::Pal8 => PixelFormat::Pal8,
        PngPixelFormat::Ya8 => PixelFormat::Ya8,
        PngPixelFormat::Rgba => PixelFormat::Rgba,
        PngPixelFormat::Rgba64Le => PixelFormat::Rgba64Le,
        PngPixelFormat::Ya16Le => PixelFormat::Ya16Le,
    }
}

impl From<PngPixelFormat> for PixelFormat {
    fn from(pf: PngPixelFormat) -> Self {
        to_core_pixel_format(pf)
    }
}

impl TryFrom<PixelFormat> for PngPixelFormat {
    type Error = oxideav_core::Error;
    fn try_from(pf: PixelFormat) -> oxideav_core::Result<Self> {
        from_core_pixel_format(pf)
    }
}

/// [`ColorInfo`] as the framework's [`ColorSignal`] (code points map
/// 1:1; `Unspecified` range stays unspecified).
pub fn to_color_signal(c: &ColorInfo) -> ColorSignal {
    let range = match c.range {
        ColorRange::Unspecified => oxideav_core::ColorRange::Unspecified,
        ColorRange::Limited => oxideav_core::ColorRange::Limited,
        ColorRange::Full => oxideav_core::ColorRange::Full,
    };
    ColorSignal::new(
        range,
        ColorPrimaries(c.primaries),
        TransferCharacteristics(c.transfer),
        MatrixCoefficients(c.matrix),
    )
}

/// The inverse of [`to_color_signal`].
pub fn from_color_signal(s: &ColorSignal) -> ColorInfo {
    let range = match s.range {
        oxideav_core::ColorRange::Limited => ColorRange::Limited,
        oxideav_core::ColorRange::Full => ColorRange::Full,
        _ => ColorRange::Unspecified,
    };
    ColorInfo::new(range, s.primaries.0, s.transfer.0, s.matrix.0)
}

/// Legacy palette convention of [`encode_single`] and the encoder's
/// `CodecParameters::extradata`: one `PLTE || tRNS` byte blob with no
/// recorded split point. The `PLTE` entry count is taken as the
/// highest index the pixels use plus one (so the table is as long as
/// the image needs) and whatever follows is the alpha tail.
fn palette_from_legacy_blob(blob: &[u8], indices: &[u8]) -> Option<Palette> {
    if blob.is_empty() {
        return None;
    }
    let n = usize::from(indices.iter().copied().max().unwrap_or(0)) + 1;
    let plte_len = (n * 3).min(blob.len());
    let (plte, trns) = blob.split_at(plte_len);
    Some(Palette::from_rgb(
        plte,
        if trns.is_empty() { None } else { Some(trns) },
    ))
}

/// Convert a framework `VideoFrame` (single packed plane) into a
/// [`PngImage`]. The palette, for `Pal8`, comes from the frame's
/// palette (+ palette-alpha) side-channels when attached, else from the
/// legacy `PLTE || tRNS` `palette` blob; the frame's colour-signal
/// side-channel, when attached, becomes `color`; its `icc` / `exif` /
/// `xmp` blob records (else `stream_blobs` of the same kind) become
/// `metadata`.
fn video_frame_to_png_image(
    frame: &VideoFrame,
    width: u32,
    height: u32,
    pix: PngPixelFormat,
    palette: &[u8],
    stream_blobs: &[MetadataBlob],
) -> Result<PngImage, PngError> {
    let plane = frame
        .image_planes()
        .first()
        .ok_or_else(|| PngError::invalid("PNG encoder: frame has no planes"))?;
    let mut img = PngImage::packed(width, height, pix, plane.stride, plane.data.clone())?;
    stamp_side_channels(&mut img, frame, palette);
    let frame_blobs = frame.blobs();
    if let Some(meta) = metadata_from_blobs(&frame_blobs, stream_blobs, true) {
        img.metadata = meta;
    }
    let (colour_type, bit_depth) = colour_type_and_depth(pix);
    img.transparency = crate::native::trns_of(&frame_blobs, stream_blobs, colour_type, bit_depth);
    Ok(img)
}

/// The IHDR colour type and natural bit depth of a layout.
fn colour_type_and_depth(pix: PngPixelFormat) -> (u8, u8) {
    match pix {
        PngPixelFormat::Gray8 => (0, 8),
        PngPixelFormat::Gray16Le => (0, 16),
        PngPixelFormat::Rgb24 => (2, 8),
        PngPixelFormat::Rgb48Le => (2, 16),
        PngPixelFormat::Pal8 => (3, 8),
        PngPixelFormat::Ya8 => (4, 8),
        PngPixelFormat::Ya16Le => (4, 16),
        PngPixelFormat::Rgba => (6, 8),
        PngPixelFormat::Rgba64Le => (6, 16),
    }
}

/// [`video_frame_to_png_image`] without the copy: the frame's first
/// plane as the encoder reads it, borrowed, with the palette, colour
/// and `icc` / `exif` / `xmp` side fields (the format-native records
/// are read by [`options_with_blob_chunks`]). The palette a `Pal8`
/// frame gets is built into `palette`, and the metadata its blob
/// records `frame_blobs` (or `stream_blobs`) give into `metadata`; the
/// view borrows both.
#[allow(clippy::too_many_arguments)]
fn video_frame_view<'a>(
    frame: &'a VideoFrame,
    width: u32,
    height: u32,
    pix: PngPixelFormat,
    legacy_palette: &[u8],
    frame_blobs: &[MetadataBlob],
    stream_blobs: &[MetadataBlob],
    palette: &'a mut Option<Palette>,
    metadata: &'a mut Option<Metadata>,
) -> Result<ImageRef<'a>, PngError> {
    let plane = frame
        .image_planes()
        .first()
        .ok_or_else(|| PngError::invalid("PNG encoder: frame has no planes"))?;
    let mut image = ImageRef::plane(width, height, pix, plane.stride, &plane.data)?;
    let (frame_palette, color) = frame_side_fields(frame, pix, legacy_palette, &plane.data);
    *palette = frame_palette;
    let palette: &'a Option<Palette> = palette;
    image.palette = palette.as_ref();
    if let Some(color) = color {
        image.color = color;
    }
    // The `gAMA` record is reconciled with the colour signal by
    // `options_with_blob_chunks`, not read as the image's gamma here.
    *metadata = metadata_from_blobs(frame_blobs, stream_blobs, false);
    let metadata: &'a Option<Metadata> = metadata;
    image.metadata = metadata.as_ref();
    Ok(image)
}

/// The image metadata a frame's blob records give: [`BlobKind::ICC`] →
/// `icc` (`iCCP`), [`BlobKind::EXIF`] → `exif` (`eXIf`) and
/// [`BlobKind::XMP`] → `xmp` (the `XML:com.adobe.xmp` `iTXt`), each
/// from the frame's first record of that kind, else from the stream's
/// (`CodecParameters::blobs`), plus, under `with_gamma`, `gamma` from a
/// `png-gama` record. `None` when neither supplies any of them.
fn metadata_from_blobs(
    frame_blobs: &[MetadataBlob],
    stream_blobs: &[MetadataBlob],
    with_gamma: bool,
) -> Option<Metadata> {
    let pick = |kind: &BlobKind| {
        frame_blobs
            .iter()
            .chain(stream_blobs)
            .find(|b| b.is(kind))
            .map(|b| b.data.clone())
    };
    let (icc, exif, xmp) = (
        pick(&BlobKind::ICC),
        pick(&BlobKind::EXIF),
        pick(&BlobKind::XMP),
    );
    let gamma = if with_gamma {
        crate::native::gamma_of(frame_blobs, stream_blobs)
    } else {
        None
    };
    if icc.is_none() && exif.is_none() && xmp.is_none() && gamma.is_none() {
        return None;
    }
    let mut meta = Metadata::new();
    meta.icc = icc;
    meta.exif = exif;
    meta.xmp = xmp;
    meta.gamma = gamma;
    Some(meta)
}

/// `opts` with the chunks the frame's (else the stream's) format-native
/// blob records give `image`, see [`crate::native`]; `None` when they
/// give none, so the caller's options are used as they are.
///
/// The frame's colour signal stays the authority on the colour space:
/// an `sRGB` record supplies only the rendering intent of the `sRGB`
/// chunk an sRGB signal writes, and next to that chunk `gAMA` / `cHRM`
/// records are kept only when they hold the values W3C PNG3 §11.3.2.5
/// Table 17 allows there. A signal that only repeats what a `cHRM`
/// record says (its primaries, no transfer) writes no `cICP`: the
/// `gAMA` / `cHRM` pair stays the file's description. Options metadata that names a colour chunk
/// itself is left alone, and no colour record is added to it.
fn options_with_blob_chunks(
    image: &ImageRef<'_>,
    frame_blobs: &[MetadataBlob],
    stream_blobs: &[MetadataBlob],
    opts: &EncodeOptions,
) -> Result<Option<EncodeOptions>, PngError> {
    use crate::metadata::{Chrm, Gama};

    let (ihdr, _, plte, _) = crate::encoder::ihdr_and_row_bytes(image, opts)?;
    let plte_entries = plte.as_ref().map(|p| p.len() / 3);
    let mut derived =
        crate::native::metadata_from_blobs(frame_blobs, stream_blobs, &ihdr, plte_entries);
    let explicit_colour = opts.metadata.as_ref().is_some_and(|m| {
        m.srgb.is_some() || m.cicp.is_some() || m.chrm.is_some() || m.iccp.is_some()
    });
    if explicit_colour {
        (derived.srgb, derived.gama, derived.chrm) = (None, None, None);
    } else {
        let has_icc = image.metadata.is_some_and(|m| m.icc.is_some());
        let (srgb, cicp) = crate::encoder::color_chunks(image, has_icc)?;
        match srgb {
            Some(default_intent) => {
                derived.srgb = Some(derived.srgb.unwrap_or(default_intent));
                derived.gama = derived.gama.filter(|g| *g == Gama::SRGB);
                derived.chrm = derived.chrm.filter(|c| *c == Chrm::SRGB);
            }
            None => {
                derived.srgb = None;
                // A signal that says no more than the `cHRM` record
                // itself (those primaries, nothing about the transfer,
                // full range) came from that record: writing a `cICP`
                // for it would outrank the `gAMA` / `cHRM` pair the
                // file is described by (W3C PNG3 §4.3 Table 1).
                let from_chrm = derived.chrm.as_ref().is_some_and(|chrm| {
                    let c = image.color;
                    c.transfer == ColorInfo::UNSPECIFIED
                        && c.range != ColorRange::Limited
                        && c.primaries == crate::sideinfo::chrm_primaries(chrm)
                });
                derived.cicp = if from_chrm { None } else { cicp };
            }
        }
    }
    if derived.is_empty() {
        return Ok(None);
    }
    let merged = match &opts.metadata {
        Some(explicit) => crate::native::fill_unset(explicit, derived),
        None => derived,
    };
    let mut with = opts.clone();
    with.metadata = Some(merged);
    Ok(Some(with))
}

/// The format-native blob records of `meta` (`png-phys`, `png-time`,
/// `png-text`, …; see the crate README's *Framework use*): what to
/// attach to a frame, or to `CodecParameters::blobs`, so that the PNG
/// encoder writes those chunks. `cICP`, `iCCP`, `eXIf`, an XMP `iTXt`
/// and a palette `tRNS` are not listed — they travel as the colour
/// signal, the `icc` / `exif` / `xmp` blobs and the palette-alpha
/// record. A record that cannot be serialised is the error.
pub fn metadata_blobs(meta: &crate::PngMetadata) -> Result<Vec<MetadataBlob>, PngError> {
    crate::native::blobs_from_metadata(meta)
}

/// The blob records an image's metadata gives, in `icc`, `exif`, `xmp`
/// order: the inverse of [`metadata_from_blobs`].
pub(crate) fn blobs_from_metadata(meta: &Metadata) -> Vec<MetadataBlob> {
    [
        (BlobKind::ICC, &meta.icc),
        (BlobKind::EXIF, &meta.exif),
        (BlobKind::XMP, &meta.xmp),
    ]
    .into_iter()
    .filter_map(|(kind, data)| data.as_ref().map(|d| MetadataBlob::new(kind, d.clone())))
    .collect()
}

/// The side fields a frame's side-channels give an image of layout
/// `pix` whose plane is `indices`: for `Pal8`, the palette side-channel
/// when attached, else the legacy palette blob sized to the highest
/// index used; and the colour-signal side-channel, when attached.
fn frame_side_fields(
    frame: &VideoFrame,
    pix: PngPixelFormat,
    legacy_palette: &[u8],
    indices: &[u8],
) -> (Option<Palette>, Option<ColorInfo>) {
    let palette = if pix == PngPixelFormat::Pal8 {
        match frame.palette() {
            Some(rgb) => Some(Palette::from_rgb(rgb, frame.palette_alpha())),
            None => palette_from_legacy_blob(legacy_palette, indices),
        }
    } else {
        None
    };
    let color = frame.color_signal().map(|sig| from_color_signal(&sig));
    (palette, color)
}

/// Fill `palette` / `color` of `img` from the frame's side-channels
/// (falling back to the legacy palette blob).
fn stamp_side_channels(img: &mut PngImage, frame: &VideoFrame, legacy_palette: &[u8]) {
    let (palette, color) = frame_side_fields(frame, img.format, legacy_palette, img.data());
    if img.format == PngPixelFormat::Pal8 {
        img.palette = palette;
    }
    if let Some(color) = color {
        img.color = color;
    }
}

/// Convert a [`PngImage`] into a framework `VideoFrame`: the pixel
/// plane, plus the palette side-channel for `Pal8` and the
/// colour-signal side-channel whenever the image signals more than
/// PNG's default (a specified primaries / transfer, or limited range).
fn png_image_to_video_frame(image: &PngImage, pts: Option<i64>) -> VideoFrame {
    let mut frame = VideoFrame {
        pts,
        planes: vec![VideoPlane {
            stride: image.stride(),
            data: image.data().to_vec(),
        }],
    };
    stamp_frame_side_channels(&mut frame, image, None);
    frame
}

/// [`png_image_to_video_frame`] moving the plane out of `image`.
fn png_image_into_video_frame(
    mut image: PngImage,
    pts: Option<i64>,
    native: Option<Vec<MetadataBlob>>,
) -> VideoFrame {
    let stride = image.stride();
    let data = if image.planes.is_empty() {
        Vec::new()
    } else {
        std::mem::take(&mut image.planes[0].data)
    };
    let mut frame = VideoFrame {
        pts,
        planes: vec![VideoPlane { stride, data }],
    };
    stamp_frame_side_channels(&mut frame, &image, native);
    frame
}

/// Attach `image`'s side fields to `frame`: the palette records, the
/// colour signal and the blob records — `icc` / `exif` / `xmp`, then
/// the format-native ones. `native` is the file's own chunk records
/// when the caller has its chunk list ([`crate::native`]); without one
/// the image gives what it holds, its `gAMA` value and keyed
/// transparency.
fn stamp_frame_side_channels(
    frame: &mut VideoFrame,
    image: &PngImage,
    native: Option<Vec<MetadataBlob>>,
) {
    if let (PngPixelFormat::Pal8, Some(p)) = (image.format, &image.palette) {
        frame.set_palette(p.to_rgb());
        if let Some(alpha) = p.alpha_tail() {
            frame.set_palette_alpha(alpha);
        }
    }
    let mut blobs = blobs_from_metadata(&image.metadata);
    match native {
        Some(native) => blobs.extend(native),
        None => {
            blobs.extend(image.metadata.gamma.and_then(crate::native::gama_blob));
            blobs.extend(
                image
                    .transparency
                    .as_ref()
                    .and_then(crate::native::trns_blob),
            );
        }
    }
    frame.set_blobs(blobs);
    let c = image.color;
    if c.primaries != ColorInfo::UNSPECIFIED
        || c.transfer != ColorInfo::UNSPECIFIED
        || c.range == ColorRange::Limited
    {
        frame.set_color_signal(to_color_signal(&c));
    }
}

impl From<PngImage> for VideoFrame {
    /// The pixel plane (`pts` `None`), plus the palette side-channel
    /// for `Pal8` and the colour-signal side-channel when the image
    /// signals a colour space.
    fn from(image: PngImage) -> Self {
        png_image_into_video_frame(image, None, None)
    }
}

impl From<&PngImage> for VideoFrame {
    fn from(image: &PngImage) -> Self {
        png_image_to_video_frame(image, None)
    }
}

impl PngImage {
    /// Rebuild an image from a framework frame and the stream
    /// parameters that describe it (`width`, `height`, `pixel_format`
    /// are required; `extradata` is read as the legacy `PLTE || tRNS`
    /// blob when the frame carries no palette side-channel).
    ///
    /// Errors are the crate's own [`PngError`] (`Unsupported` for a
    /// layout PNG has no name for, `InvalidData` for missing
    /// parameters or a plane that does not match the geometry); the
    /// registry adapter maps them to `oxideav_core::Error`.
    pub fn from_video_frame(
        frame: &VideoFrame,
        params: &CodecParameters,
    ) -> Result<Self, PngError> {
        let width = params
            .width
            .ok_or_else(|| PngError::invalid("PNG: missing width"))?;
        let height = params
            .height
            .ok_or_else(|| PngError::invalid("PNG: missing height"))?;
        let pix = png_pixel_format(params.pixel_format.unwrap_or(PixelFormat::Rgba))?;
        video_frame_to_png_image(frame, width, height, pix, &params.extradata, params.blobs())
    }
}

impl TryFrom<(&VideoFrame, &CodecParameters)> for PngImage {
    type Error = PngError;
    fn try_from((frame, params): (&VideoFrame, &CodecParameters)) -> Result<Self, PngError> {
        PngImage::from_video_frame(frame, params)
    }
}

// ---- CodecOptionsStruct (registry-only schema for EncodeOptions) ----

impl CodecOptionsStruct for EncodeOptions {
    const SCHEMA: &'static [OptionField] = &[
        OptionField {
            name: "interlace",
            kind: OptionKind::Bool,
            default: OptionValue::Bool(false),
            help: "Emit an Adam7 seven-pass interlaced PNG stream (IHDR.interlace = 1)",
        },
        OptionField {
            name: "bit_depth",
            kind: OptionKind::U32,
            default: OptionValue::U32(0),
            help: "Sub-byte IHDR bit depth (1, 2, or 4). \
                   Only valid for Gray8 / Pal8 sources. \
                   8 is a no-op for those sources. \
                   0 (the default) keeps the source format's native depth.",
        },
        OptionField {
            name: "filter",
            kind: OptionKind::String,
            default: OptionValue::String(String::new()),
            help: "Filter-selection policy (W3C PNG3 §12.7). \
                   `adaptive` (the default) applies the §12.8 per-row \
                   min-sum-abs-delta heuristic across all five filter types. \
                   `none` / `sub` / `up` / `average` / `paeth` pin a single \
                   filter type for every row, skipping the per-row trial. \
                   `brute` filters the whole image under each of those six \
                   policies, deflates every candidate, and keeps the \
                   smallest — the §12.7 \"find what compresses best\" search \
                   (slowest; best compression). \
                   `entropy` picks each row's filter by the entropy of its \
                   filtered bytes (smaller than `adaptive` on most content). \
                   An empty value is treated as `adaptive`.",
        },
        OptionField {
            name: "compression_level",
            kind: OptionKind::U32,
            default: OptionValue::U32(0),
            help: "DEFLATE level for the IDAT / fdAT pixel stream (1..=9). \
                   1 is fastest / largest, 9 is slowest / smallest. \
                   0 (the default) selects the encoder default level 2 — \
                   12 MP RGB24 in ~0.4 s on one thread within ~8 % of the \
                   level-6 size; 4 trades +45 % time for −3 %, 6 is 8× \
                   slower for −8 % (see EncodeOptions::compression_level).",
        },
        OptionField {
            name: "level",
            kind: OptionKind::U32,
            default: OptionValue::U32(0),
            help: "Alias of `compression_level` (the framework-wide \
                   speed / size dial name): DEFLATE level 1..=9, \
                   0 = encoder default.",
        },
        OptionField {
            name: "compression",
            kind: OptionKind::U32,
            default: OptionValue::U32(0),
            help: "Alias of `compression_level`: DEFLATE level 1..=9, \
                   0 = encoder default.",
        },
        OptionField {
            name: "loop_count",
            kind: OptionKind::U32,
            default: OptionValue::U32(0),
            help: "APNG `acTL` num_plays: how many times the animation \
                   plays, 0 (the default) = indefinitely (W3C PNG3 \
                   §11.3.6.1). Ignored for a still.",
        },
        OptionField {
            name: "chunk_order",
            kind: OptionKind::String,
            default: OptionValue::String(String::new()),
            help: "Ancillary chunk order (#28): comma-separated chunk \
                   types, `#n` for the n-th instance of a multi-instance \
                   type, `PLTE` / `tRNS` / `IDAT` as markers, e.g. \
                   `iCCP,cHRM,bKGD,pHYs,tIME,zTXt,tEXt,IDAT`. Unlisted \
                   chunks keep a default place; an order breaking W3C PNG3 \
                   §5.6 Table 7 is an encode error. Empty (the default) = \
                   the encoder's own order.",
        },
        OptionField {
            name: "effort",
            kind: OptionKind::U32,
            default: OptionValue::U32(0),
            help: "Speed / size dial 1..=9 that sets the row filter and the \
                   DEFLATE level together: 1 = `Sub` + level 1 (fastest), \
                   3 = the default bytes, 4..=8 = entropy-chosen filters at \
                   levels 3 / 5 / 6 / 7 / 9, 9 = the whole-image `brute` \
                   search at level 9 (smallest). Indexed and sub-8-bit \
                   images use filter `none` below 9. An explicit `level` or \
                   `filter` still wins. 0 (the default) = not set.",
        },
    ];
    fn apply(&mut self, key: &str, v: &OptionValue) -> oxideav_core::Result<()> {
        use crate::filter::{FilterStrategy, FilterType};
        match key {
            "interlace" => self.interlace = v.as_bool()?,
            "chunk_order" => {
                let raw = v.as_str()?;
                self.chunk_order = if raw.trim().is_empty() {
                    None
                } else {
                    Some(
                        raw.parse::<crate::ChunkOrder>()
                            .map_err(oxideav_core::Error::from)?,
                    )
                };
            }
            "bit_depth" => {
                let raw = v.as_u32()?;
                // `0` is the sentinel for "leave it at the source's native
                // depth" — matches `bit_depth: None`. The actual range
                // validation happens at encode time in `resolve_bit_depth`,
                // so a bogus value here surfaces as a clear encode error
                // rather than getting silently rewritten.
                self.bit_depth = if raw == 0 { None } else { Some(raw as u8) };
            }
            "compression_level" | "level" | "compression" => {
                let raw = v.as_u32()?;
                // `0` is the sentinel for "use the encoder default" —
                // matches `compression_level: None`. Range validation
                // (1..=9) happens at encode time in
                // `resolve_compression_level`, so a bogus value surfaces
                // as a clear encode error rather than getting silently
                // clamped here.
                self.compression_level = if raw == 0 { None } else { Some(raw as u8) };
            }
            "filter" => {
                let raw = v.as_str()?;
                // Case-insensitive so "Paeth" / "PAETH" / "paeth" all
                // map to the same strategy — matches W3C PNG3 §12.7's
                // mixed-case prose.
                self.filter_strategy = match raw.to_ascii_lowercase().as_str() {
                    "" | "adaptive" => FilterStrategy::Adaptive,
                    "entropy" => FilterStrategy::Entropy,
                    "none" => FilterStrategy::Fixed(FilterType::None),
                    "sub" => FilterStrategy::Fixed(FilterType::Sub),
                    "up" => FilterStrategy::Fixed(FilterType::Up),
                    "average" => FilterStrategy::Fixed(FilterType::Average),
                    "paeth" => FilterStrategy::Fixed(FilterType::Paeth),
                    "brute" => FilterStrategy::Brute,
                    other => {
                        return Err(oxideav_core::Error::invalid(format!(
                            "PNG encoder: option `filter` got {other:?}; \
                             expected one of adaptive / entropy / none / sub / up / average / \
                             paeth / brute"
                        )));
                    }
                };
            }
            "loop_count" => self.num_plays = v.as_u32()?,
            "effort" => {
                let raw = v.as_u32()?;
                // `0` = not set; the range is checked at encode time.
                self.effort = if raw == 0 {
                    None
                } else {
                    Some(u8::try_from(raw).unwrap_or(u8::MAX))
                };
            }
            _ => unreachable!("guarded by SCHEMA"),
        }
        Ok(())
    }
}

// ---- Decoder options ----

/// Options of the registry decoder, read from
/// `CodecParameters::options`.
///
/// | option | value | default |
/// |---|---|---|
/// | `layers` | `true`: an animation frame comes out as the file's own `fcTL` rectangle with its `image-layer` record ([`crate::layer`]) instead of the composited canvas | `false` |
///
/// Other keys of `CodecParameters::options` are not the decoder's and
/// are left unread, as before the decoder had options.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DecoderOptions {
    /// Hand out each animation frame as a layer of the canvas: the
    /// pixels of its `fcTL` region, uncomposited, with the region's
    /// offset, size, `dispose_op` and `blend_op` as the frame's
    /// `image-layer` blob. The stream's `width × height` stays the
    /// canvas; a frame's plane holds the record's size. A still, and
    /// the default image of a packet that is a whole file, come out as
    /// they do without the option, with no record.
    ///
    /// Layers are in the layout the file stores them in (its `IHDR`),
    /// also where the stream's `pixel_format` names the alpha form the
    /// composited frames would have (see [`PngDecoder`]): the decoder's
    /// `output_params()` states the layout of the frames it returns.
    pub layers: bool,
}

impl DecoderOptions {
    /// The defaults: composited frames.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set [`Self::layers`].
    pub fn with_layers(mut self, layers: bool) -> Self {
        self.layers = layers;
        self
    }
}

impl CodecOptionsStruct for DecoderOptions {
    const SCHEMA: &'static [OptionField] = &[OptionField {
        name: "layers",
        kind: OptionKind::Bool,
        default: OptionValue::Bool(false),
        help: "Hand out each animation frame as the file's own fcTL \
               rectangle, uncomposited, with its offset, size, dispose_op \
               and blend_op as the frame's `image-layer` metadata blob \
               (the stream's width × height is the canvas). false (the \
               default) = every frame is the whole canvas as displayed.",
    }];
    fn apply(&mut self, key: &str, v: &OptionValue) -> oxideav_core::Result<()> {
        match key {
            "layers" => self.layers = v.as_bool()?,
            _ => unreachable!("guarded by SCHEMA"),
        }
        Ok(())
    }
}

// ---- Decoder trait impl + factory ----

/// Factory for the `Decoder` trait impl — registered in the codec
/// registry and called by the framework when a `png` packet stream
/// needs decoding.
pub fn make_decoder(params: &CodecParameters) -> oxideav_core::Result<Box<dyn Decoder>> {
    // The animation canvas: the IHDR the container put first in the
    // extradata (its width × height is the canvas, §11.3.6.2), else the
    // stream geometry.
    let stream_ihdr = params
        .extradata
        .get(..13)
        .and_then(|b| crate::decoder::Ihdr::parse(b).ok());
    let canvas_size = stream_ihdr
        .map(|h| (h.width, h.height))
        .or(params.width.zip(params.height));
    // Only the decoder's own keys are read: the stream's options may
    // carry others (the container's, a caller's for another decoder).
    let layers = match params.options.get("layers") {
        Some(v) => {
            parse_options::<DecoderOptions>(&oxideav_core::CodecOptions::new().set("layers", v))?
                .layers
        }
        None => false,
    };
    let stream_format = params.pixel_format.and_then(|pf| png_pixel_format(pf).ok());
    let mut decoder = PngDecoder {
        layers,
        codec_id: params.codec_id.clone(),
        pending: None,
        eof: false,
        canvas_size,
        stream_format,
        output_format: None,
        returned: false,
        generation: 0,
        canvas: None,
        animation_side: None,
        // The caller's resource caps (`CodecParameters::limits`), on
        // top of the crate's own defaults: checked against a header
        // before anything its size is allocated.
        opts: DecodeOptions::default()
            .with_max_pixels(params.limits.max_pixels_per_frame)
            .with_max_bytes(params.limits.max_alloc_bytes_per_frame),
    };
    // What the frames will be laid out in, when the stream's header is
    // at hand: stated before the first frame.
    decoder.output_format = stream_ihdr
        .and_then(|h| h.output_pixel_format().ok())
        .map(|stored| {
            if layers {
                stored
            } else {
                decoder.canvas_format(stored)
            }
        });
    Ok(Box::new(decoder))
}

/// PNG `Decoder` trait impl: each `send_packet` carries one full PNG
/// file (or APNG animation frame) and the matching `receive_frame`
/// returns the decoded `VideoFrame`.
///
/// An animation frame packet (the container's: a still of the frame's
/// own size carrying its `fcTL`) is rendered onto the animation canvas
/// by the frame's region, `blend_op` and the previous frame's
/// `dispose_op` (W3C PNG3 §11.3.6.2), so every frame comes out as the
/// whole canvas as displayed — the pictures [`crate::decode_apng`]
/// returns. The canvas starts cleared at the frame whose `fcTL` carries
/// sequence number 0 (the first frame of a file, §4.9.2) and after
/// `flush`.
///
/// Under the `layers` option ([`DecoderOptions`]) nothing is rendered:
/// each frame packet comes out as its own `fcTL` rectangle carrying
/// the `image-layer` record ([`crate::layer`]), and no canvas is kept.
///
/// # Pixel format of an animation
///
/// One layout for the whole stream, fixed when the decoder is built:
///
/// * The canvas is in the layout the frames are stored in (the `IHDR`
///   colour type and bit depth) — unless the stream's
///   `CodecParameters::pixel_format` names that layout's alpha form
///   (`Gray8` → `Ya8`, `Gray16Le` → `Ya16Le`, `Rgb24` / `Pal8` →
///   `Rgba`, `Rgb48Le` → `Rgba64Le`). Then the canvas has the alpha
///   channel: frame pixels are drawn opaque (palette entries at their
///   own alpha) and whatever the animation leaves cleared — around a
///   first frame smaller than the canvas, in a region disposed of to
///   background — is transparent black, as §11.3.6.2 has it.
/// * The container's demuxer names the alpha form exactly when the
///   file needs it: it has every `fcTL` at open time and applies
///   [`crate::ApngInfo::composited_pixel_format`]. An animation that
///   never shows the cleared canvas, and every still, keeps the stored
///   layout and is decoded exactly as before.
/// * A decoder built without that word (stream parameters carrying the
///   stored layout or none) cannot know what later frames will do and
///   keeps the stored layout for the whole animation: a cleared region
///   of a layout with no alpha and no `tRNS` key then reads as black.
/// * Under `layers` the frames are the stored rectangles in the stored
///   layout, whatever the stream's `pixel_format` says.
///
/// [`Decoder::output_params`] states the layout of the frames — before
/// the first one when the stream's `IHDR` heads the extradata — and is
/// the word to go by where it differs from the stream's (`layers` on a
/// stream labelled with the alpha form). An animation never changes it.
/// Stills of different layouts sent to one decoder do: the answer then
/// follows the frame just returned and
/// [`Decoder::output_params_generation`] moves with it.
pub struct PngDecoder {
    codec_id: CodecId,
    /// [`DecoderOptions::layers`].
    layers: bool,
    pending: Option<Packet>,
    eof: bool,
    /// Canvas `width × height` from the stream parameters.
    canvas_size: Option<(u32, u32)>,
    /// `CodecParameters::pixel_format` of the stream, when it is a PNG
    /// layout: what selects the alpha form of the animation canvas.
    stream_format: Option<PngPixelFormat>,
    /// Layout of the frames: of the last one returned, or, before any,
    /// what the stream's header promises.
    output_format: Option<PngPixelFormat>,
    /// A frame has been returned.
    returned: bool,
    /// Bumped when a returned frame's layout differs from the previous
    /// one's ([`Decoder::output_params_generation`]).
    generation: u64,
    /// The output buffer of the animation being decoded.
    canvas: Option<crate::decoder::ApngCanvas>,
    /// What the first frame packet of the animation says about the
    /// whole file — its colour, metadata and format-native records —
    /// stamped on every later frame (the container puts the file's
    /// ancillary chunks in the first frame packet only).
    animation_side: Option<(ColorInfo, Metadata, Vec<MetadataBlob>)>,
    /// Decode limits: the defaults tightened by the stream's
    /// `CodecParameters::limits`.
    opts: DecodeOptions,
}

impl PngDecoder {
    /// The layout of the animation canvas for frames stored as
    /// `stored`: its alpha form when the stream's pixel format names
    /// it, else `stored`.
    fn canvas_format(&self, stored: PngPixelFormat) -> PngPixelFormat {
        match (self.stream_format, crate::decoder::alpha_form(stored)) {
            (Some(asked), Some(with_alpha)) if asked == with_alpha => with_alpha,
            _ => stored,
        }
    }

    /// Record the layout of the frame about to be returned.
    fn returning(&mut self, format: PngPixelFormat) {
        if self.output_format != Some(format) {
            if self.returned {
                self.generation = self.generation.wrapping_add(1);
            }
            self.output_format = Some(format);
        }
        self.returned = true;
    }

    /// Decode one packet: a still, or an animation frame rendered onto
    /// the canvas.
    fn decode_packet(&mut self, pkt: &Packet) -> Result<VideoFrame, PngError> {
        let chunks = crate::decoder::parse_all_chunks(&pkt.data)?;
        let fctl = match chunks.iter().find(|c| c.is_type(b"fcTL")) {
            Some(c) if !chunks.iter().any(|c| c.is_type(b"acTL")) => {
                Some(crate::apng::Fctl::parse(c.data)?)
            }
            _ => None,
        };
        let image = crate::decoder::decode_png_chunks(&chunks, &self.opts)?;
        let ihdr = crate::decoder::Ihdr::parse(
            chunks
                .iter()
                .find(|c| c.is_type(b"IHDR"))
                .ok_or_else(|| PngError::invalid("PNG: missing IHDR"))?
                .data,
        )?;
        let native = crate::native::blobs_from_chunks(&chunks, &ihdr);
        let Some(fctl) = fctl else {
            self.returning(image.format);
            return Ok(png_image_into_video_frame(image, pkt.pts, Some(native)));
        };
        if self.layers {
            return self.layer_frame(&fctl, image, native, pkt.pts);
        }
        let (width, height) = self.canvas_size.unwrap_or((
            fctl.x_offset.saturating_add(fctl.width),
            fctl.y_offset.saturating_add(fctl.height),
        ));
        if fctl.sequence_number == 0 || self.canvas.is_none() {
            let canvas_ihdr = crate::decoder::Ihdr {
                width,
                height,
                ..ihdr
            };
            // The canvas size is the stream's word (the file's IHDR),
            // not this packet's: hold it to the limits before the
            // canvas is allocated.
            let format = self.canvas_format(canvas_ihdr.output_pixel_format()?);
            let bytes = u64::from(width) * u64::from(height) * format.bytes_per_pixel() as u64;
            self.opts.check(width, height, bytes)?;
            let plte = chunks.iter().find(|c| c.is_type(b"PLTE")).map(|c| c.data);
            let trns = chunks.iter().find(|c| c.is_type(b"tRNS")).map(|c| c.data);
            self.canvas = Some(crate::decoder::ApngCanvas::with_format(
                &canvas_ihdr,
                plte,
                trns,
                format,
            )?);
        }
        let canvas = self.canvas.as_mut().expect("canvas built above");
        let shown = canvas.render(&fctl, &image)?;
        let (format, stored) = (canvas.format(), canvas.is_stored_format());
        let stride = shown.len() / height.max(1) as usize;
        let mut whole = PngImage::packed(width, height, format, stride, shown)?;
        if fctl.sequence_number == 0 {
            self.animation_side = Some((image.color, image.metadata.clone(), native.clone()));
        }
        let (color, metadata, native) = match &self.animation_side {
            Some(side) if fctl.sequence_number != 0 => side.clone(),
            _ => (image.color, image.metadata, native),
        };
        whole.color = color;
        whole.metadata = metadata;
        // The palette and the `tRNS` key describe the stored layout.
        if stored {
            whole.palette = image.palette;
            whole.transparency = image.transparency;
        }
        self.returning(format);
        Ok(png_image_into_video_frame(whole, pkt.pts, Some(native)))
    }

    /// An animation frame as a layer: `image` (the packet's still, the
    /// frame's own rectangle) with the `image-layer` record of `fctl`,
    /// and the file-level side information of the animation's first
    /// frame packet.
    fn layer_frame(
        &mut self,
        fctl: &crate::apng::Fctl,
        mut image: PngImage,
        mut native: Vec<MetadataBlob>,
        pts: Option<i64>,
    ) -> Result<VideoFrame, PngError> {
        // "This region may not fall outside of the default image"
        // (W3C PNG3 §11.3.6.2): refused, as the composited path does.
        match self.canvas_size {
            Some((w, h)) => fctl.validate_within_canvas(w, h)?,
            // No canvas to hold the region to: the record's offsets
            // are signed.
            None => fctl.validate_within_canvas(i32::MAX as u32, i32::MAX as u32)?,
        }
        if image.width() != fctl.width || image.height() != fctl.height {
            return Err(PngError::invalid(format!(
                "APNG: frame is {}x{}, its fcTL region is {}x{}",
                image.width(),
                image.height(),
                fctl.width,
                fctl.height
            )));
        }
        if fctl.sequence_number == 0 {
            self.animation_side = Some((image.color, image.metadata.clone(), native.clone()));
        } else if let Some((color, metadata, side_native)) = &self.animation_side {
            image.color = *color;
            image.metadata = metadata.clone();
            native = side_native.clone();
        }
        native.push(MetadataBlob::new(LAYER, record_from_fctl(fctl).to_vec()));
        self.returning(image.format);
        Ok(png_image_into_video_frame(image, pts, Some(native)))
    }
}

impl Decoder for PngDecoder {
    fn codec_id(&self) -> &CodecId {
        &self.codec_id
    }

    fn send_packet(&mut self, packet: &Packet) -> oxideav_core::Result<()> {
        if self.pending.is_some() {
            return Err(oxideav_core::Error::other(
                "PNG decoder: receive_frame must be called before sending another packet",
            ));
        }
        self.pending = Some(packet.clone());
        Ok(())
    }

    fn receive_frame(&mut self) -> oxideav_core::Result<Frame> {
        let Some(pkt) = self.pending.take() else {
            return if self.eof {
                Err(oxideav_core::Error::Eof)
            } else {
                Err(oxideav_core::Error::NeedMore)
            };
        };
        Ok(Frame::Video(self.decode_packet(&pkt)?))
    }

    fn flush(&mut self) -> oxideav_core::Result<()> {
        self.eof = true;
        self.canvas = None;
        self.animation_side = None;
        Ok(())
    }

    fn output_pixel_format(&self) -> Option<PixelFormat> {
        self.output_format.map(to_core_pixel_format)
    }

    fn output_params_generation(&self) -> u64 {
        self.generation
    }
}

/// `VideoFrame`-flavoured wrapper around [`crate::decode`]. Preserved
/// for existing callers (and the container layer) that build frames
/// directly: the standalone decode, then [`From<PngImage>`] for
/// `VideoFrame` with `pts` stamped.
pub fn decode_png_to_frame(buf: &[u8], pts: Option<i64>) -> oxideav_core::Result<VideoFrame> {
    let chunks = crate::decoder::parse_all_chunks(buf)?;
    let img = crate::decoder::decode_png_chunks(&chunks, &DecodeOptions::default())?;
    let native = chunks
        .iter()
        .find(|c| c.is_type(b"IHDR"))
        .and_then(|c| crate::decoder::Ihdr::parse(c.data).ok())
        .map(|ihdr| crate::native::blobs_from_chunks(&chunks, &ihdr));
    Ok(png_image_into_video_frame(img, pts, native))
}

// ---- Encoder trait impl + factory ----

/// Factory for the `Encoder` trait impl — registered in the codec
/// registry and called by the framework when a `png` encode is
/// requested.
pub fn make_encoder(params: &CodecParameters) -> oxideav_core::Result<Box<dyn Encoder>> {
    let opts = parse_options::<EncodeOptions>(&params.options)?;
    let width = params
        .width
        .ok_or_else(|| oxideav_core::Error::invalid("PNG encoder: missing width"))?;
    let height = params
        .height
        .ok_or_else(|| oxideav_core::Error::invalid("PNG encoder: missing height"))?;
    let pix_core = params.pixel_format.unwrap_or(PixelFormat::Rgba);
    let pix = from_core_pixel_format(pix_core)?;

    let mut output_params = params.clone();
    output_params.media_type = MediaType::Video;
    output_params.codec_id = CodecId::new(CODEC_ID_STR);
    output_params.width = Some(width);
    output_params.height = Some(height);
    output_params.pixel_format = Some(pix_core);

    // APNG's on-wire delay is num/den seconds, so everything the encoder
    // emits is expressed in centiseconds regardless of the caller's
    // frame_rate — converting happens in the fcTL delay_num/delay_den fields.
    let time_base = TimeBase::new(1, 100);

    let animated_hint = params.frame_rate.is_some();

    Ok(Box::new(PngEncoder {
        output_params,
        width,
        height,
        pix,
        time_base,
        pending: None,
        failed: None,
        pending_out: VecDeque::new(),
        frame_rate: params.frame_rate,
        palette: params.extradata.clone(),
        animated_hint,
        eof: false,
        opts,
        threads: 1,
    }))
}

/// PNG `Encoder` trait impl. Emits a single PNG (one frame) or an APNG
/// (more frames, or a frame rate set) on flush.
///
/// A frame carrying an `image-layer` record ([`crate::layer`]) is a
/// layer of the stream's `width × height` canvas: its plane holds the
/// record's `width × height` and it is written as that `fcTL` region
/// with the record's offset, `dispose_op` and `blend_op`. The first
/// frame of a file decides: when it carries the record, every frame of
/// the file is read for one (a frame without it is the whole canvas,
/// `APNG_DISPOSE_OP_NONE` / `APNG_BLEND_OP_SOURCE`); when it does not,
/// the file is written from full canvases as before and no later frame
/// is looked at for a record. What comes out of a layered file:
///
/// * one frame, no frame rate on the stream: a *frame packet* — the
///   still of the frame's own size carrying its `fcTL` and no `acTL`,
///   the packet the container's demuxer produces and its muxer
///   assembles animations from (with each packet's own `duration`);
/// * otherwise an APNG. A first frame covering the canvas at `0, 0` is
///   the default image (`fcTL` before `IDAT`). Any other first frame
///   cannot be (the `fcTL` of a default image must be the whole canvas,
///   W3C PNG3 §11.3.6.2): the file then gets a blank default image
///   outside the animation and every frame is an `fdAT` frame.
///
/// Each frame is compressed in `send_frame`, read in place from the
/// caller's frame, so the encoder holds compressed frames, never a copy
/// of a frame's pixels. A frame that cannot be encoded fails the whole
/// file: its `send_frame` returns the error, later frames of the file
/// are dropped, `flush` returns the same error and no packet is
/// emitted. Frames sent after that `flush` start a new file.
pub struct PngEncoder {
    output_params: CodecParameters,
    width: u32,
    height: u32,
    pix: PngPixelFormat,
    time_base: TimeBase,
    /// The frames sent since the last packet, compressed.
    pending: Option<PendingFile>,
    /// The error that failed the file being built; `flush` (or, after
    /// one, `receive_packet`) returns it and starts a new file.
    failed: Option<HeldError>,
    pending_out: VecDeque<Packet>,
    frame_rate: Option<Rational>,
    /// Raw palette + optional trns carried on `extradata`. Only used when
    /// encoding Pal8: layout is `PLTE_bytes || tRNS_bytes` per the container.
    palette: Vec<u8>,
    animated_hint: bool,
    eof: bool,
    opts: EncodeOptions,
    /// Thread budget granted through `set_execution_context`; `1`
    /// (serial) until the executor says otherwise.
    threads: usize,
}

impl Encoder for PngEncoder {
    fn codec_id(&self) -> &CodecId {
        &self.output_params.codec_id
    }

    fn output_params(&self) -> &CodecParameters {
        &self.output_params
    }

    fn send_frame(&mut self, frame: &Frame) -> oxideav_core::Result<()> {
        match frame {
            Frame::Video(v) => {
                if self.failed.is_some() {
                    // The file this frame belongs to has already failed;
                    // `flush` reports why.
                    return Ok(());
                }
                self.compress_frame(v).map_err(|e| {
                    self.pending = None;
                    self.failed = Some(HeldError::of(&e));
                    e.into()
                })
            }
            _ => Err(oxideav_core::Error::invalid(
                "PNG encoder: video frames only",
            )),
        }
    }

    fn receive_packet(&mut self) -> oxideav_core::Result<Packet> {
        if let Some(p) = self.pending_out.pop_front() {
            return Ok(p);
        }
        if self.eof {
            if let Some(e) = self.failed.take() {
                return Err(e.into_error().into());
            }
            // Produce output now if we haven't already.
            self.finalize()?;
            if let Some(p) = self.pending_out.pop_front() {
                return Ok(p);
            }
            return Err(oxideav_core::Error::Eof);
        }
        Err(oxideav_core::Error::NeedMore)
    }

    fn flush(&mut self) -> oxideav_core::Result<()> {
        self.eof = true;
        if let Some(e) = self.failed.take() {
            return Err(e.into_error().into());
        }
        if self.pending_out.is_empty() {
            self.finalize()?;
        }
        Ok(())
    }

    /// The IDAT / fdAT DEFLATE pass is cut into independent segments
    /// that `ctx.threads` workers compress concurrently (the emitted
    /// bytes do not depend on the budget). Serial until granted.
    fn set_execution_context(&mut self, ctx: &ExecutionContext) {
        self.threads = ctx.threads.max(1);
    }
}

/// The frames of the next packet, compressed as they were sent.
struct PendingFile {
    /// Frame 0 as a complete still PNG: the packet itself when it stays
    /// a still, else the source of the APNG's header chunks, default
    /// image and trailer (see [`still_to_apng`]).
    still: Vec<u8>,
    /// Where the parts of `still` lie.
    layout: StillLayout,
    /// How frames 1 and up are compressed, derived from frame 0.
    stream: FrameStream,
    /// The `fcTL` / `fdAT` pairs of frames 1 and up, in order.
    later_frames: Vec<u8>,
    /// Frames compressed so far.
    frames: u32,
    /// Frame 0's timestamp: the packet's.
    pts: Option<i64>,
    /// Frame 0's `fcTL` (sequence 0) when the frame carries an
    /// `image-layer` record: the file is written as layers.
    first_layer: Option<crate::apng::Fctl>,
}

impl PendingFile {
    /// `true` when frame 0 is a layer that cannot be the default image
    /// (it does not cover the canvas at `0, 0`), so that its pixels go
    /// in an `fdAT` behind a blank default image.
    fn first_in_fdat(&self, canvas_width: u32, canvas_height: u32) -> bool {
        self.first_layer.as_ref().is_some_and(|f| {
            (f.x_offset, f.y_offset, f.width, f.height) != (0, 0, canvas_width, canvas_height)
        })
    }
}

/// Per-frame `fcTL` delay in centiseconds: from the stream's frame
/// rate, else 10 cs (10 Hz).
fn delay_cs(frame_rate: Option<Rational>) -> u16 {
    match frame_rate {
        Some(r) if r.num > 0 && r.den > 0 => (100 * r.den as u32 / r.num as u32) as u16,
        _ => 10,
    }
}

/// A [`PngError`] the encoder holds to report it a second time (from
/// `send_frame`, then from `flush`), kept as plain data: an I/O error
/// is held as its kind and message, because `std::io::Error` is neither
/// `UnwindSafe` nor `RefUnwindSafe` and [`PngEncoder`] is both. The
/// encoder writes to memory, so it raises no I/O error itself.
#[derive(Debug)]
enum HeldError {
    InvalidData(String),
    Unsupported(String),
    LimitExceeded(String),
    Io(std::io::ErrorKind, String),
    Eof,
    NeedMore,
    Other(String),
}

impl HeldError {
    fn of(e: &PngError) -> Self {
        match e {
            PngError::InvalidData(s) => Self::InvalidData(s.clone()),
            PngError::Unsupported(s) => Self::Unsupported(s.clone()),
            PngError::LimitExceeded(s) => Self::LimitExceeded(s.clone()),
            PngError::Io(io) => Self::Io(io.kind(), io.to_string()),
            PngError::Eof => Self::Eof,
            PngError::NeedMore => Self::NeedMore,
            PngError::Other(s) => Self::Other(s.clone()),
        }
    }

    /// The held error again, equal to the one first reported.
    fn into_error(self) -> PngError {
        match self {
            Self::InvalidData(s) => PngError::InvalidData(s),
            Self::Unsupported(s) => PngError::Unsupported(s),
            Self::LimitExceeded(s) => PngError::LimitExceeded(s),
            Self::Io(kind, msg) => PngError::Io(std::io::Error::new(kind, msg)),
            Self::Eof => PngError::Eof,
            Self::NeedMore => PngError::NeedMore,
            Self::Other(s) => PngError::Other(s),
        }
    }
}

impl PngEncoder {
    /// Compress `frame` into the pending file, reading its plane in
    /// place. Frame 0 becomes a complete still PNG; every later frame is
    /// appended as the `fcTL` / `fdAT` pair an APNG carries it in (its
    /// palette, colour and blob records are not read: the APNG takes them from frame
    /// 0, as [`crate::encode_apng`] does).
    fn compress_frame(&mut self, frame: &VideoFrame) -> Result<(), PngError> {
        let Some(file) = self.pending.as_mut() else {
            let (mut palette, mut metadata) = (None, None);
            let frame_blobs = frame.blobs();
            let stream_blobs = self.output_params.blobs();
            // A layer record makes the frame a region of the canvas:
            // its plane is the record's size.
            let first_layer = match frame_blobs.iter().find(|b| b.is(&LAYER)) {
                Some(b) => Some(
                    fctl_from_record(&b.data, self.width, self.height)?
                        .with_delay(delay_cs(self.frame_rate), 100),
                ),
                None => None,
            };
            let (width, height) = first_layer
                .as_ref()
                .map_or((self.width, self.height), |f| (f.width, f.height));
            let image = video_frame_view(
                frame,
                width,
                height,
                self.pix,
                &self.palette,
                &frame_blobs,
                stream_blobs,
                &mut palette,
                &mut metadata,
            )?;
            let with_chunks =
                options_with_blob_chunks(&image, &frame_blobs, stream_blobs, &self.opts)?;
            let opts = with_chunks.as_ref().unwrap_or(&self.opts);
            let (still, layout) = encode_still(&image, opts, self.threads)?;
            // Derived once, from frame 0 with its palette, as
            // `encode_apng_threaded` derives it from its first frame; the
            // still above already passed the same checks.
            let stream = FrameStream::new(&image, opts)?;
            self.pending = Some(PendingFile {
                still,
                layout,
                stream,
                later_frames: Vec::new(),
                frames: 1,
                pts: frame.pts,
                first_layer,
            });
            return Ok(());
        };
        let plane = frame
            .image_planes()
            .first()
            .ok_or_else(|| PngError::invalid("PNG encoder: frame has no planes"))?;
        if file.first_layer.is_some() {
            // A layered file: this frame's own record, else the whole
            // canvas left in place.
            let fctl = match frame.blob(&LAYER) {
                Some(b) => fctl_from_record(&b.data, self.width, self.height)?,
                None => crate::apng::Fctl::new(0, self.width, self.height),
            };
            // Frame 0 took sequence 0 (its fcTL, before the IDAT) or 0
            // and 1 (fcTL and fdAT, behind a blank default image).
            let base = u32::from(file.first_in_fdat(self.width, self.height));
            let mut fctl = fctl.with_delay(delay_cs(self.frame_rate), 100);
            fctl.sequence_number = 2 * file.frames - 1 + base;
            let image =
                ImageRef::plane(fctl.width, fctl.height, self.pix, plane.stride, &plane.data)?;
            file.stream.write_region(
                &mut file.later_frames,
                &image,
                &self.opts,
                self.threads,
                &fctl,
            )?;
            file.frames += 1;
            return Ok(());
        }
        let image = ImageRef::plane(self.width, self.height, self.pix, plane.stride, &plane.data)
            .map_err(|e| {
            // Looked for on the failure path only: a full-canvas
            // file reads no frame's blobs after the first.
            if frame.blob(&LAYER).is_some() {
                PngError::invalid(
                    "PNG encoder: frame carries an image-layer record but the first \
                         frame of the file carried none; a layered file starts with a \
                         layer (attach the record to every frame)",
                )
            } else {
                e
            }
        })?;
        // Frame n's fcTL carries sequence 2n - 1 and its fdAT 2n; frame
        // 0's fcTL is sequence 0 (W3C PNG3 §4.9.2).
        let sequence = 2 * file.frames - 1;
        file.stream.write_frame(
            &mut file.later_frames,
            &image,
            &self.opts,
            self.threads,
            sequence,
            delay_cs(self.frame_rate),
            100,
        )?;
        file.frames += 1;
        Ok(())
    }

    /// Turn the pending file, if any, into a packet: the still when one
    /// frame was sent and no frame rate was set (a frame packet when
    /// that frame is a layer), else the APNG of every frame.
    fn finalize(&mut self) -> Result<(), PngError> {
        let Some(file) = self.pending.take() else {
            return Ok(());
        };
        let animation = file.frames > 1 || self.animated_hint;
        let bytes = match &file.first_layer {
            Some(first) if !animation => still_to_frame_packet(&file.still, &file.layout, first),
            Some(first) if file.first_in_fdat(self.width, self.height) => still_to_region_apng(
                &file.still,
                &file.layout,
                self.width,
                self.height,
                &file.later_frames,
                file.frames,
                self.opts.num_plays,
                first,
            )?,
            first if animation => still_to_apng(
                &file.still,
                &file.layout,
                &file.later_frames,
                file.frames,
                self.opts.num_plays,
                &first.unwrap_or_else(|| {
                    crate::apng::Fctl::new(0, self.width, self.height)
                        .with_delay(delay_cs(self.frame_rate), 100)
                }),
            ),
            _ => file.still,
        };
        let mut pkt = Packet::new(0, self.time_base, bytes);
        pkt.pts = file.pts;
        pkt.dts = pkt.pts;
        pkt.flags.keyframe = true;
        self.pending_out.push_back(pkt);
        Ok(())
    }
}

/// `VideoFrame`-flavoured wrapper around [`crate::encode`].
/// Preserved for existing callers. `palette` is the legacy `PLTE ||
/// tRNS` blob for `Pal8` (ignored when the frame carries a palette
/// side-channel).
pub fn encode_single(
    frame: &VideoFrame,
    width: u32,
    height: u32,
    pix: PixelFormat,
    palette: &[u8],
) -> oxideav_core::Result<Vec<u8>> {
    encode_single_with_options(
        frame,
        width,
        height,
        pix,
        palette,
        &EncodeOptions::default(),
    )
}

/// `VideoFrame`-flavoured wrapper around [`crate::encode`] with
/// options. Preserved for existing callers.
pub fn encode_single_with_options(
    frame: &VideoFrame,
    width: u32,
    height: u32,
    pix: PixelFormat,
    palette: &[u8],
    opts: &EncodeOptions,
) -> oxideav_core::Result<Vec<u8>> {
    let pix = from_core_pixel_format(pix)?;
    let (mut frame_palette, mut metadata) = (None, None);
    let frame_blobs = frame.blobs();
    let image = video_frame_view(
        frame,
        width,
        height,
        pix,
        palette,
        &frame_blobs,
        &[],
        &mut frame_palette,
        &mut metadata,
    )?;
    let with_chunks = options_with_blob_chunks(&image, &frame_blobs, &[], opts)?;
    let opts = with_chunks.as_ref().unwrap_or(opts);
    Ok(encode_view(&image, opts, opts.threads.max(1))?)
}

// ---- Container + registration ----

/// Register the PNG codec (decoder + encoder) into `reg`.
pub fn register_codecs(reg: &mut CodecRegistry) {
    let caps = CodecCapabilities::video("png_sw")
        .with_intra_only(true)
        .with_lossless(true)
        .with_max_size(16384, 16384)
        .with_pixel_formats(vec![
            PixelFormat::Rgba,
            PixelFormat::Rgb24,
            PixelFormat::Gray8,
            PixelFormat::Pal8,
            PixelFormat::Rgb48Le,
            PixelFormat::Rgba64Le,
            PixelFormat::Gray16Le,
            PixelFormat::Ya8,
            PixelFormat::Ya16Le,
        ])
        // `iCCP`, `eXIf` and the `XML:com.adobe.xmp` `iTXt` (W3C PNG3
        // §11.3.2.4 / §11.3.4.5 / §11.3.3.4), then the format-native
        // `png-<chunk>` kinds (`crate::native`); every other kind has no
        // PNG chunk and is dropped. `image-layer` is a frame's place on
        // the animation canvas, written as its `fcTL` (`crate::layer`).
        .with_embedded_blob_kinds(
            [BlobKind::ICC, BlobKind::EXIF, BlobKind::XMP]
                .into_iter()
                .chain(crate::native::native_kinds())
                .chain([LAYER])
                .collect(),
        );
    reg.register(
        CodecInfo::new(CodecId::new(CODEC_ID_STR))
            .capabilities(caps)
            .decoder(make_decoder)
            .encoder(make_encoder)
            .encoder_options::<EncodeOptions>()
            .decoder_options::<DecoderOptions>(),
    );
}

/// Register the PNG / APNG container (demuxer + muxer + extensions + probe).
pub fn register_containers(reg: &mut ContainerRegistry) {
    crate::container::register(reg);
}

/// Unified registration entry point — installs the PNG codec into the
/// codec sub-registry and the PNG/APNG container into the container
/// sub-registry of the supplied [`RuntimeContext`].
pub fn register(ctx: &mut RuntimeContext) {
    register_codecs(&mut ctx.codecs);
    register_containers(&mut ctx.containers);
}

oxideav_core::register!("png", register);

#[cfg(test)]
mod register_tests {
    use super::*;

    #[test]
    fn register_via_runtime_context_installs_both_sides() {
        let mut ctx = RuntimeContext::new();
        register(&mut ctx);
        let id = CodecId::new(CODEC_ID_STR);
        assert!(
            ctx.codecs.has_decoder(&id),
            "PNG decoder factory not installed via RuntimeContext"
        );
        assert!(
            ctx.codecs.has_encoder(&id),
            "PNG encoder factory not installed via RuntimeContext"
        );
        assert_eq!(
            ctx.containers.container_for_extension("png"),
            Some("png"),
            "PNG container extension not installed via RuntimeContext"
        );
    }

    #[test]
    fn filter_option_parses_brute_and_rejects_unknown() {
        use crate::filter::FilterStrategy;
        use oxideav_core::OptionValue;

        // `brute` (any case) maps to the whole-image exhaustive search.
        for raw in ["brute", "BRUTE", "Brute"] {
            let mut opts = EncodeOptions::default();
            opts.apply("filter", &OptionValue::String(raw.to_string()))
                .expect("filter=brute should parse");
            assert_eq!(opts.filter_strategy, FilterStrategy::Brute, "raw {raw:?}");
        }

        // An unknown filter value still errors, and the message now lists
        // `brute` among the accepted values.
        let mut opts = EncodeOptions::default();
        let err = opts
            .apply("filter", &OptionValue::String("wibble".into()))
            .unwrap_err();
        assert!(err.to_string().contains("brute"), "got {err}");
    }
}
