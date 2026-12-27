# oxideav-png

[![CI](https://github.com/OxideAV/oxideav-png/actions/workflows/ci.yml/badge.svg)](https://github.com/OxideAV/oxideav-png/actions/workflows/ci.yml) [![crates.io](https://img.shields.io/crates/v/oxideav-png.svg)](https://crates.io/crates/oxideav-png) [![docs.rs](https://docs.rs/oxideav-png/badge.svg)](https://docs.rs/oxideav-png) [![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Pure-Rust PNG + APNG decoder and encoder for oxideav

Part of the [oxideav](https://github.com/OxideAV/oxideav-workspace) framework — a pure-Rust media transcoding and streaming stack. Codec, container, and filter crates are implemented from the spec (no C codec libraries linked or wrapped, no `*-sys` crates). Optional hardware-engine crates (`oxideav-videotoolbox` / `-audiotoolbox` / `-vaapi` / `-vdpau` / `-nvidia` / `-vulkan-video`) bridge to OS APIs via runtime `dlsym`; pass `--no-hwaccel` (or omit the `hwaccel` feature) to opt out.

[Engineering notes](ENGINEERING.md) cover PNG and APNG coding, chunk order, metadata round trips and colour management.

## Standalone use

`oxideav-png` follows the OxideAV image-crate contract
(`IMAGE_CRATE_API`): the same small root vocabulary every
`oxideav-<format>` image crate exposes, usable with
`default-features = false` and no `oxideav-core`, returning pixels as
plain `Vec<u8>`.

```toml
[dependencies]
oxideav-png = { version = "0.1.14", default-features = false }
```

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read("in.png")?;
    if oxideav_png::probe(&bytes) {
        let info  = oxideav_png::info(&bytes)?;         // header only: width, height, format, frames
        let img   = oxideav_png::decode(&bytes)?;       // PngImage, native layout
        let rgba: Vec<u8> = img.to_rgba8();             // tightly packed RGBA, 4 * width bytes per row
        let (w, h) = (img.width(), img.height());

        let opts = oxideav_png::EncodeOptions::default().with_level(2);
        let out: Vec<u8> = oxideav_png::encode_rgba8(w, h, &rgba, &opts)?;
        std::fs::write("out.png", out)?;
    }
    Ok(())
}
```

| Item | Signature |
|---|---|
| `probe` | `fn(&[u8]) -> bool` — signature sniff, allocation-free |
| `info` | `fn(&[u8]) -> Result<ImageInfo, Error>` — `width`, `height`, `format`, `frames`, `has_alpha`, `color`, `has_icc` / `has_exif` / `has_xmp`, plus `bit_depth`, `colour_type`, `interlaced`, `num_plays` |
| `decode` / `decode_with` | `fn(&[u8][, &DecodeOptions]) -> Result<PngImage, Error>` — native layout, colour + metadata filled |
| `decode_rgb8` / `decode_rgba8` | `-> Result<RgbImage / RgbaImage, Error>` — `{ width, height, data }`, tightly packed, 3 / 4 bytes per pixel |
| `decode_all` / `decode_all_with` | `-> Result<Vec<Frame>, Error>` — `Frame { image, delay: Option<Duration> }`; one frame for a still, the composited chain for an APNG |
| `encode_all` | `(frames: &[Frame], opts: &EncodeOptions) -> Result<Vec<u8>, Error>` — the mirror of `decode_all`: a plain PNG for one delay-less frame, a full-canvas APNG otherwise (`EncodeOptions::num_plays` for the loop count) |
| `decode_from` | `fn<R: Read>(R) -> Result<PngImage, Error>` |
| `encode` | `fn(&PngImage, &EncodeOptions) -> Result<Vec<u8>, Error>` — as given, never a silent conversion |
| `encode_rgb8` / `encode_rgba8` | `fn(w, h, &[u8], &EncodeOptions)` — colour type 2 / 6 |
| `encode_to` | `fn<W: Write>(&PngImage, &EncodeOptions, W) -> Result<(), Error>` - streams the file in three runs; only the `IDAT` chunk is held whole |
| `encode_into` | `fn(&PngImage, &EncodeOptions, &mut Vec<u8>) -> Result<(), Error>` - appends to the caller's buffer (PNG-specific) |
| `encode_plane` | `fn(w, h, PixelFormat, stride, &[u8], Option<&Palette>, &EncodeOptions) -> Result<Vec<u8>, Error>` - a borrowed plane in any layout, read in place; `Pal8` needs the palette (PNG-specific) |
| `PngImage` | `{ width, height, format: PixelFormat, planes: Vec<Plane>, color: ColorInfo, metadata: Metadata, palette: Option<Palette>, transparency: Option<Trns> }` with `new` / `packed` / `from_rgb8` / `from_rgba8` (each `Result`, rejecting geometry / length mismatches with `InvalidData`), `width()` / `height()` / `format()` / `stride()`, `as_bytes()` / `into_raw()`, `to_rgb8()` / `to_rgba8()` |
| `PixelFormat` | `= PngPixelFormat`: `Gray8`, `Gray16Le`, `Rgb24`, `Rgb48Le`, `Pal8`, `Ya8`, `Rgba`, `Rgba64Le`, `Ya16Le` (names mirror `oxideav_core::PixelFormat`) |
| `Error` | `= PngError`: `InvalidData`, `Unsupported`, `LimitExceeded`, `Io`, `Eof`, `NeedMore`, `Other` |

`to_rgba8` is an exact integer kernel per layout: grey replicated,
palette looked up (RGBA entries), `tRNS` keyed samples → α 0 (16-bit
samples compared in full before the reduction), 16-bit samples reduced
to their high byte (W3C PNG3 §13.12 permits it; `rescale_16bit_to_8bit`
is the linear rescale), alpha 255 where the source has none. No gamma
or colour management is applied.

The pre-contract names — `decode_png`, `decode_png_to_rgba`,
`decode_png_over_background`, `encode_png_image`,
`encode_png_image_with_options`, `encode_png_image_threaded`,
`PngEncoderOptions`, `RgbaBitmap` — remain for one release as
`#[deprecated]` thin wrappers.

## Framework use

With the default-on `registry` feature the crate plugs into the
`oxideav-core` registry:

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut ctx = oxideav_core::RuntimeContext::new();
    oxideav_png::register(&mut ctx);                       // codec "png" + the PNG / APNG container
    let img = oxideav_png::decode(&std::fs::read("in.png")?)?;
    let mut params = oxideav_core::CodecParameters::video(oxideav_core::CodecId::new("png"));
    params.width = Some(img.width());
    params.height = Some(img.height());
    params.pixel_format = Some(oxideav_png::to_core_pixel_format(img.format()));
    let dec = oxideav_png::make_decoder(&params)?;         // / make_encoder
    let frame: oxideav_core::VideoFrame = img.into();      // From<PngImage>: plane + palette / palette-alpha / colour-signal / blob records
    let back = oxideav_png::PngImage::from_video_frame(&frame, &params)?;
    Ok(())
}
```

The trait-side `Decoder` / `Encoder` are thin adapters over the
standalone functions (one implementation). `decode_png_to_frame` /
`encode_single` remain as `VideoFrame`-flavoured helpers.

Framework records map onto PNG chunks both ways: the `icc` / `exif` /
`xmp` metadata blobs (a frame's record, else the stream's
`CodecParameters::blobs`) are `iCCP` / `eXIf` / the
`XML:com.adobe.xmp` `iTXt`, a `Pal8` frame's palette-alpha record is
`tRNS`, and the colour signal is `cICP` / `sRGB`. Every other
ancillary chunk travels as a format-native blob named by the
framework's `<producer>-<chunk>` rule, its payload the chunk body
exactly as stored:

| Blob kind | Chunk | Instances |
|---|---|---|
| `png-gama`, `png-chrm` | `gAMA`, `cHRM` | one each |
| `png-srgb` | `sRGB` (the rendering intent) | one |
| `png-mdcv`, `png-clli` | `mDCV`, `cLLI` | one each |
| `png-sbit` | `sBIT` | one |
| `png-phys` | `pHYs` | one |
| `png-time` | `tIME` | one |
| `png-bkgd`, `png-hist` | `bKGD`, `hIST` | one each |
| `png-trns` | `tRNS` of a greyscale / truecolour image (the keyed sample) | one |
| `png-splt` | `sPLT` | any, distinct names |
| `png-text`, `png-ztxt`, `png-itxt` | `tEXt`, `zTXt` (still compressed), `iTXt` other than XMP | any |
| `png-chunk`, `png-chunk-after-idat` | an unrecognised ancillary chunk before / after `IDAT`: its four type bytes, then its body | any |

The decoder attaches the records to every frame and the demuxer to
the stream; the encoder declares all of these kinds in
`CodecCapabilities::embedded_blob_kinds` and writes each chunk back,
a frame's records of a kind before the stream's. `metadata_blobs(&PngMetadata)`
builds the records for a frame made by hand. On encode the frame is
the authority:

- a record whose payload does not fit the picture being written — an
  `sBIT` of the wrong channel count after a pixel-format conversion, a
  16-bit `bKGD` on an 8-bit image, a `hIST` that does not match the
  palette, a `tRNS` key beside an alpha channel, a malformed body — is
  dropped, never an encode error;
- the colour signal decides the colour chunk (`sRGB` for exactly the
  sRGB signal, else `cICP`); `png-srgb` supplies only that `sRGB`
  chunk's rendering intent, and next to it `png-gama` / `png-chrm` are
  written only when they hold the values W3C PNG3 §11.3.2.5 Table 17
  allows there;
- an unrecognised chunk is written only when its type's safe-to-copy
  bit is set (W3C PNG3 §14.2: an unsafe-to-copy chunk depends on the
  image data, which the encoder cannot know to be unchanged), on the
  side of `IDAT` it came from.

Other blob kinds are dropped.

Text is also the container's string metadata. `Demuxer::metadata`
reports every `tEXt` / `zTXt` / `iTXt` chunk other than the XMP packet
as one `(key, value)` pair, in file order (after `loop_count` for an
animation), and the muxer writes the pairs handed to
`Muxer::set_metadata` as text chunks ahead of the image data: `tEXt`
for a Latin-1 value, `zTXt` from 1024 bytes, `iTXt` otherwise. The
predefined keywords use the framework's names — `Title` ↔ `title`,
`Author` ↔ `artist`, `Description` ↔ `description`, `Copyright` ↔
`copyright`, `Creation Time` ↔ `date`, `Software` ↔ `software`,
`Disclaimer` ↔ `disclaimer`, `Warning` ↔ `warning`, `Source` ↔
`source`, `Comment` ↔ `comment` — and any other keyword is its own key
(`carries_metadata_key` is `true` for every key that is a valid
keyword). A key the pairs name is decided by the pairs: a text chunk
the packet already carries under it stays, untouched, when a pair
repeats its value, and is removed otherwise; keys the pairs do not
name are left alone. So `mux.set_metadata(demux.metadata())` on a
remux, or after a decode → encode whose frames carried the `png-text`
records, writes each text once.

An animated file keeps its ancillary chunks through `demux → mux`: the
first frame packet carries them (in file order, on their side of the
image data), the muxer writes them back around the frames, and the
decoder stamps the records they give — colour signal, `icc` / `exif` /
`xmp`, the `png-*` kinds — on every frame of the animation.

### Animation layers

An animation is a canvas (the stream's `width × height`, the file's
`IHDR`) and frames that each cover a rectangle of it. By default the
decoder composites: every frame comes out as the whole canvas as
displayed, and the encoder writes every frame it is sent as a whole
canvas. Both sides can work on the file's own rectangles instead,
through the framework's `image-layer` frame record (28 bytes: offset,
own size, disposal, blending; the layout is in the `layer` module):

- **Decoder option `layers`** (`CodecParameters::options`, a boolean,
  default `false`; listed in the registry's decoder option schema).
  With `layers=true` each frame is the `fcTL` rectangle as stored,
  uncomposited, carrying its record; its plane holds the record's
  `width × height`. A still has no record.
- **Encoder.** `image-layer` is among the encoder's
  `embedded_blob_kinds`. When the first frame of a file carries the
  record, each frame is written as that rectangle (a frame without a
  record is the whole canvas, left in place). One layer sent to an
  encoder with no frame rate comes out as a *frame packet* — a still of
  the layer's size carrying its `fcTL` — which the muxer assembles into
  the animation with each packet's `duration`; several layers come out
  as one APNG. Frames without a record are written exactly as before.

| Record | `fcTL` |
|---|---|
| offset x, y | `x_offset`, `y_offset` |
| picture width, height | `width`, `height` |
| disposal none / background / previous | `dispose_op` 0 / 1 / 2 |
| disposal unspecified | written as `APNG_DISPOSE_OP_NONE`; reads back as *none* |
| blending source / over | `blend_op` 0 / 1 |

**Pixel format of an animation.** One layout per stream, decided when
the file is opened and never changed between frames. The composited
frames are in the file's own layout (`IHDR` colour type and bit depth),
with one exception. The output buffer starts "fully transparent black"
and `dispose_op` background clears a region back to it; a greyscale,
truecolour or indexed file with no `tRNS` key and no palette entry of
alpha 0 has no way to write such a pixel. When an animation in such a
layout *shows* cleared pixels, its composited frames carry an alpha
channel — `Gray8` → `Ya8`, `Gray16Le` → `Ya16Le`, `Rgb24` → `Rgba`,
`Rgb48Le` → `Rgba64Le`, `Pal8` → `Rgba` — with drawn pixels opaque
(palette entries at their own alpha) and cleared ones transparent
black. It shows cleared pixels when

- the first frame is smaller than the canvas, or
- a frame disposed of to background (or a first frame disposed of to
  previous) is followed by a frame that does not cover its region.

That is read from the `fcTL` chunks alone
(`apng::shows_cleared_canvas`, `ApngInfo::composited_pixel_format`),
before any pixel is decoded. The demuxer holds the whole file at open,
so the stream's `pixel_format` already says which it is, and the
decoder composites in the alpha form exactly when the stream
parameters it is built from name it. Every other animation, and every
still, is decoded as before, in the same layout at the same cost. A
decoder built from parameters that do not name the alpha form (a
caller feeding frame packets by hand) keeps the file's layout for the
whole animation, cleared pixels reading as black. `decode_apng` /
`decode_all` apply the same rule.

With `layers=true` the frames are the stored rectangles in the file's
own layout whatever the stream's `pixel_format` says; the decoder's
`output_params()` states the layout of the frames it returns (before
the first one) and is the word to go by.

APNG cannot place a frame outside its canvas: a record with a negative
offset, or reaching past the canvas, is an encode error. Background
disposal clears to fully transparent black, whatever `bKGD` says.

What a file says once is on the container:

| Fact | Demuxer | Muxer |
|---|---|---|
| Canvas | the stream's `width × height` | the stream's `width × height` |
| Play count (`acTL` `num_plays`) | metadata `loop_count`: the number of **plays**, `0` = forever | the stream's `loop_count` option, else the `loop_count` metadata pair; the encoder has the same `loop_count` option |
| Background (`bKGD`) | metadata `background_color`: `#rrggbbaa`, or `#rrrrggggbbbbaaaa` for a 16-bit colour that is not an 8-bit one widened; always opaque | the `background_color` pair (`#rrggbb` is opaque), written in the file's colour type: scaled to the bit depth, the luma for a greyscale file, the nearest `PLTE` entry for an indexed one. Alpha is not stored; a fully transparent value writes no `bKGD` |
| Delay | each packet's `duration` | each packet's `duration` |

**The default image.** When the first `fcTL` precedes the `IDAT`, the
default image is the first frame of the animation and the first packet.
When the `IDAT` comes first, the default image is not part of the
animation (W3C PNG3 §4.9.1): it is the picture for readers without
animation support, and neither the demuxer nor either decoder mode
hands it out as a frame. On the way out, a first frame that covers the
canvas at `0, 0` is written as the default image; any other first frame
cannot be (a default image's `fcTL` must be the whole canvas), so the
file gets a blank, all-zero default image outside the animation and
every frame is an `fdAT` frame.

## Supported layouts

Decode — IHDR colour type / bit depth → native `PixelFormat`:

| Colour type | Bit depth | `PixelFormat` | Notes |
|---|---|---|---|
| 0 greyscale | 1 / 2 / 4 / 8 | `Gray8` | sub-byte scaled ×255 / ×85 / ×17 (§13.12) |
| 0 greyscale | 16 | `Gray16Le` | |
| 2 truecolour | 8 / 16 | `Rgb24` / `Rgb48Le` | `tRNS` key on `PngImage::transparency` |
| 3 indexed | 1 / 2 / 4 / 8 | `Pal8` | one index byte per pixel; `PLTE` + `tRNS` → `Palette` (RGBA entries) |
| 4 grey + alpha | 8 / 16 | `Ya8` / `Ya16Le` | two samples per pixel at both depths |
| 6 truecolour + alpha | 8 / 16 | `Rgba` / `Rgba64Le` | |

All five row filters, Adam7, split `IDAT` runs, APNG (every dispose /
blend operator, 8- and 16-bit compositing).

Encode — `PngImage::format` → IHDR:

| `PixelFormat` | Colour type / bit depth | Options |
|---|---|---|
| `Gray8` | 0 / 8, or 1 / 2 / 4 with `EncodeOptions::bit_depth` | |
| `Gray16Le` | 0 / 16 | |
| `Rgb24` / `Rgb48Le` | 2 / 8 / 16 | |
| `Pal8` | 3 / 8, or 1 / 2 / 4 with `bit_depth` | `PLTE` from every `Palette` entry, `tRNS` up to the last non-opaque one |
| `Ya8` | 4 / 8 | |
| `Ya16Le` | 4 / 16 | |
| `Rgba` / `Rgba64Le` | 6 / 8 / 16 | |

Any layout may be Adam7 interlaced. APNG: `encode_all(&[Frame],
&EncodeOptions)` is the mirror of `decode_all` — one delay-less frame
is a plain PNG, otherwise a full-canvas APNG (every frame shares frame
0's geometry and layout; a frame's `delay` becomes the finest `fcTL`
rational that fits 16 bits, so whole-millisecond delays round-trip
exactly; the loop count is `EncodeOptions::num_plays`, `0` = forever).
The depth entry points stay: `encode_apng` (full canvas, one delay)
and `encode_apng_frames` (per-frame regions, rational delays, dispose /
blend, optional separate default image). Every APNG path writes the
canvas source's `color` / `metadata` / `transparency` chunks exactly as
`encode` does. `encode` returns `Error::Unsupported` for what PNG
cannot carry (a non-identity `color.matrix`) and never converts.

## Options

`DecodeOptions` (`Default` + `with_*`): `max_width`, `max_height`,
`max_pixels`, `max_bytes` (decoded plane bytes per image; default
1 GiB, `None` lifts it) — all checked against the header before any
allocation (`Error::LimitExceeded`) — and `strict` (default `false`):
in lenient mode a malformed or duplicated ancillary colour / metadata
chunk is dropped and the pixels still decode; in strict mode those
chunks must parse and be unique and the §5.6 Table 7 ancillary
ordering is enforced. Signature, CRCs, critical-chunk ordering, IHDR
validity, `tRNS` validity and the inflate bound are enforced in both
modes. `inflate_metadata` (default `true`): with `false`, a decode
inflates no metadata body, so the `iCCP` profile and a compressed XMP
packet are left out of `metadata` and cost nothing however far they
would inflate; the `iCCP` chunk still governs the colour.

`EncodeOptions` (`Default` + `with_*`): `effort` (one speed / size
dial, below), `compression_level` (`with_level`, 1..=9, default 2),
`filter_strategy` (adaptive §12.8 heuristic, entropy, fixed, or
brute), `interlace`, `bit_depth` (1 / 2 / 4 for `Gray8` / `Pal8`),
`threads` (workers for row filtering and DEFLATE; bytes never depend
on it), `metadata: Option<PngMetadata>` (every ancillary chunk, wins
over the image-derived chunk), `chunk_order: Option<ChunkOrder>`
(where the chunks go, below).

### Effort

`EncodeOptions::with_effort(1..=9)` (registry option `effort`) sets the
row-filter policy and the DEFLATE level together:

| effort | row filter | DEFLATE level |
|---:|---|---:|
| 1 | `Sub` on every row | 1 |
| 2 | §12.8 minimum sum of absolute differences (`Adaptive`) | 1 |
| 3 | `Adaptive` — the default bytes | 2 |
| 4 | `Entropy` | 3 |
| 5 | `Entropy` | 5 |
| 6 | `Entropy` | 6 |
| 7 | `Entropy` | 7 |
| 8 | `Entropy` | 9 |
| 9 | `Brute`: seven whole-image trials, smallest kept | 9 |

An indexed-colour image, or one written below 8 bits per sample, gets
filter `None` on every row at efforts 1 to 8 (its bytes are indices or
packed samples, which the filters do not predict; W3C PNG3 §12.7).
With an effort set, an explicit `compression_level` still decides the
level and a `filter_strategy` other than the default still decides the
filter. `FilterStrategy::Entropy` picks, per row, the filter whose
output has the lowest zeroth-order entropy (the fewest bits an ideal
order-0 coder would spend on the filtered bytes; integer arithmetic,
so the choice is the same on every platform): about 2.5 % smaller than
`Adaptive` on photographs and 0.5 % on screenshots at equal level, for
five filter passes and histograms per row. Measured sizes and times
are under *Benchmarks*.

### Chunk order

By default the ancillary chunks go in one fixed order that satisfies
W3C PNG3 §5.6 Table 7 (colour chunks, `PLTE`, `tRNS`, `bKGD`, `hIST`,
`pHYs`, `tIME`, `eXIf`, `sPLT`, `tEXt`, `zTXt`, `iTXt`, unknown
chunks, `IDAT`). `EncodeOptions::chunk_order` takes a `ChunkOrder` — a
list of `ChunkSlot`s, each a chunk type plus, for the multi-instance
types, optionally one instance — and writes the chunks in that order,
with `PLTE` / `tRNS` / `IDAT` as position markers. Text chunks and
`tIME` may follow `IDAT`. Slots for chunks the encode does not write
are skipped; unlisted chunks keep a default place. An order that breaks
Table 7 (a colour chunk after `PLTE`, `bKGD` before it, `pHYs` after
`IDAT`, an unknown chunk moved across `IDAT`) is an encode error.
`parse_chunk_order(&bytes)` reads a file's order in the same form, so
`decode` + `parse_metadata` + `parse_chunk_order` re-encodes a file
with its chunk sequence intact. The text form is
`"iCCP,cHRM,bKGD,pHYs,tIME,zTXt,tEXt,IDAT,tEXt#3"` (`FromStr` /
`Display`; the registry option `chunk_order` takes it).

```rust
fn main() -> Result<(), oxideav_png::PngError> {
    use oxideav_png::{encode, ChunkOrder, EncodeOptions, PngImage, PngMetadata, Text, Time};

    let image = PngImage::from_rgb8(1, 1, vec![0, 0, 0])?;
    let meta = PngMetadata::default()
        .with_time(Time::new(2026, 11, 8, 12, 0, 0))
        .with_texts(vec![Text::new("Comment".into(), "hi".into())]);
    let order: ChunkOrder = "IDAT,tIME,tEXt".parse()?;
    let png = encode(&image, &EncodeOptions::new().with_metadata(meta).with_chunk_order(order))?;
    // IHDR, IDAT, tIME, tEXt, IEND
    Ok(())
}
```

## Metadata and colour

`PngImage::metadata` — `icc` (`iCCP`), `exif` (`eXIf`), `xmp` (the
`XML:com.adobe.xmp` `iTXt`), `gamma` (`gAMA` / 100 000).
`PngImage::color` — `{ range, primaries, transfer, matrix }` (H.273
code points), resolved by W3C PNG3 §4.3 Table 1 precedence:

| Highest colour chunk | `color` |
|---|---|
| `cICP` | its four fields (range from the full-range flag) |
| `iCCP` | `ColorInfo::png_default()` — the profile in `metadata.icc` governs |
| `sRGB` | `ColorInfo::srgb()` = full range, primaries 1, transfer 13, matrix 0 |
| `cHRM` (+ `gAMA`) | primaries 1 (BT.709) / 9 (BT.2020) when the chromaticities match, transfer unspecified; `gAMA` only ever lands in `metadata.gamma` |
| none | `ColorInfo::png_default()` — full-range RGB, primaries / transfer unspecified (§13.14 "device-dependent RGB") |

`encode` writes them back: `gAMA` / `iCCP` (named "ICC Profile") /
`eXIf` / XMP `iTXt` from `metadata`; `sRGB` (perceptual) for exactly
`ColorInfo::srgb()` unless an ICC profile is present, otherwise `cICP`
(matrix 0) whenever a code point is specified or the range is limited;
`tRNS` from `transparency` / palette alpha. `decode(encode(img)) ==
img` for planes, colour, metadata, palette and transparency
(`tests/image_crate_api.rs`). The full chunk set (`sBIT`, `pHYs`,
`tIME`, `bKGD`, `hIST`, `mDCV`, `cLLI`, `sPLT`, text chunks, unknown
ancillary chunks) is `parse_metadata` / `PngMetadata`, see *Metadata
round-trip* below.

## Limits

The registry decoder applies `CodecParameters::limits`
(`max_pixels_per_frame`, `max_alloc_bytes_per_frame`) on top of the
defaults below, to a still's header and to an animation's canvas, and
refuses with `Error::ResourceExhausted` before allocating. The muxer
compresses the blank default image of an animation whose first frame
does not cover the canvas as it generates it, so a small frame on a
large declared canvas costs time, not memory. Text is inflated under
shared budgets: the demuxer's text pairs hold at most 16 MiB in all (a
chunk past that is left out of the pairs, never out of the file), and
the compressed text records handed to the encoder may inflate to
`MAX_INFLATED_METADATA_LEN` together.

Every function returns `Error` on hostile input, never panics (fuzzed:
`probe` / `info` / `decode` / `decode_with` / `decode_rgb8` /
`decode_rgba8` / `decode_all` plus the APNG and metadata parsers).
`DecodeOptions` limits fire before allocation; the inflate is bounded
at the exact filtered-stream size the header implies (decompression
bombs, §13.3); inflated metadata bodies are capped at
`MAX_INFLATED_METADATA_LEN`; every CRC is validated.

## License

MIT — see [LICENSE](LICENSE).
