# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.19](https://github.com/OxideAV/oxideav-png/compare/v0.1.18...v0.1.19) - 2026-12-27

### Other

- Require oxideav-core 0.3

## [0.1.18](https://github.com/OxideAV/oxideav-png/compare/v0.1.17...v0.1.18) - 2026-12-27

### Other

- Composite with alpha when an animation shows the cleared canvas
- truecolour animations and a still through the registry

### Fixed

- An animation in a colour type without alpha (greyscale, truecolour,
  indexed) that shows the cleared output buffer — a first frame
  smaller than the canvas, or a region disposed of to background that
  the next frame does not cover — came out of the default (composited)
  decode with those pixels opaque black. Its composited frames now
  carry an alpha channel (`Gray8` → `Ya8`, `Gray16Le` → `Ya16Le`,
  `Rgb24` → `Rgba`, `Rgb48Le` → `Rgba64Le`, `Pal8` → `Rgba`) and the
  cleared pixels are transparent black, as the same file's `layers`
  composited by the caller. The layout is decided once per stream from
  the `fcTL` chunks: the demuxer states it as the stream's
  `pixel_format`, the decoder follows the stream parameters, and
  `decode_apng` / `decode_all` apply the same rule. Files that can key
  the cleared buffer (`tRNS` key, palette entry of alpha 0),
  animations that never show it, and stills keep their layout and
  their decode cost.

## [0.1.17](https://github.com/OxideAV/oxideav-png/compare/v0.1.16...v0.1.17) - 2026-12-27

### Other

- Document animation layers, loop count and background colour
- APNG frames as layers: decoder option, encoder records, background colour
- animation frames through the registry, with allocation counts

### Added

- `apng::shows_cleared_canvas` and `ApngInfo::composited_pixel_format`:
  whether an animation shows cleared pixels, and the layout of its
  composited frames, from the frame controls alone.
- The registry decoder answers `output_pixel_format` /
  `output_params`: the layout of its frames, before the first one when
  the stream's `IHDR` heads the extradata (under `layers` this is the
  stored layout even where the stream is labelled with the alpha
  form). `output_params_generation` moves when stills of different
  layouts are sent to one decoder; an animation never moves it.
- `layers` bench: truecolour animations (sprites, full canvases) and a
  truecolour still.

- Animation layers through the registry. The decoder option `layers`
  (default off) hands out each APNG frame as the file's own `fcTL`
  rectangle with the framework's `image-layer` frame record (offset,
  own size, disposal, blending) instead of the composited canvas. The
  encoder lists `image-layer` among its `embedded_blob_kinds` and
  writes frames that carry the record as `fcTL` rectangles with their
  offset, `dispose_op` and `blend_op`; one layer per encoder gives a
  frame packet the muxer assembles with each packet's duration. A
  first frame that does not cover the canvas gets a blank default
  image outside the animation. Frames without a record are written as
  before, byte for byte.
- `background_color` container metadata: the demuxer reports `bKGD` as
  `#rrggbbaa` (`#rrrrggggbbbbaaaa` for a 16-bit colour) and the muxer
  writes the pair as a `bKGD` chunk in the file's colour type and bit
  depth.
- `layer` module (`LAYER_KIND`, `record_from_fctl`,
  `fctl_from_record`) and `DecoderOptions`.
- `layers` bench: composited and layered decode, full-canvas and
  layered encode through the registry, with allocation counts.

### Changed

- The registry advertises a decoder option schema (`layers`).
- `loop_count` is documented as the number of plays (`0` = forever) on
  the demuxer, the muxer and the encoder, and pinned by tests on the
  layered paths.

## [0.1.16](https://github.com/OxideAV/oxideav-png/compare/v0.1.15...v0.1.16) - 2026-12-24

### Other

- Move libpng interop to dlsym 0.2 and clean up the fuzz targets

## [0.1.15](https://github.com/OxideAV/oxideav-png/compare/v0.1.14...v0.1.15) - 2026-12-13

### Other

- Repair rustdoc links and mark literal notation as code
- Repair rustdoc links and mark literal notation as code
- separate png usage from engineering notes
- brute tries seven row-strategies; filter option lists entropy
- hostile input: shared text-inflate budgets on the framework paths; packed decodes check their output size
- no cICP for a cHRM-derived colour signal; README throughput tables, effort ladder, changelog
- iCCP colour-space rule in strict decode; PngMetadata::without_unsafe_to_copy
- hostile input: muxer default image streamed, registry decoder limits, container_transcode fuzz target
- rows converted to RGB(A) as they are reconstructed; tRNS key on sub-byte greyscale
- entropy row-filter selection and a 1..=9 effort dial
- decode 4x: DEFLATE provider to compcol 0.8, slab-wise streaming inflate; throughput bench
- text chunks are string metadata; animated files keep their ancillary chunks
- every ancillary chunk crosses the framework as a png-<chunk> blob record

### Changed

- The DEFLATE provider is compcol 0.8 (was 0.6): its table-driven
  inflate is where a decode spends its time. With the two decoder
  changes below, decode is 2.2–4.4× faster on real files (16 MP RGB
  photo 42 → 140 MP/s, RGBA screenshot 71 → 258 MP/s) and encode
  1.6–2.3× (default level, RGBA photo 19.6 → 31.0 MP/s); paired
  before → after tables in the README. Its encoder writes some
  larger streams with different (equally valid, slightly smaller)
  bytes, so an encoded file may differ byte-for-byte from 0.1.14's; the
  decoded pixels do not.
- The streaming decoder inflates a cache-sized slab of rows per step
  instead of one row, which keeps the inflater on its fast path
  (16 MP RGB photo: 134 → 103 ms on top of the provider change).
- `benches/throughput.rs`: megapixels-per-second and stage breakdown
  for real files (`PNG_BENCH_FILES`).
- `decode_rgba8` / `decode_rgb8` convert each row as it is
  reconstructed instead of building the native-layout plane first
  (and return the reconstructed plane itself when the file is already
  8-bit RGBA / RGB): one plane-sized allocation less, same pixels.
- `FilterStrategy::Brute` also tries `Entropy`, so its output can only
  get smaller.

### Added

- `EncodeOptions::effort` / `with_effort` (registry option `effort`):
  one speed / size dial `1..=9` over the row-filter policy and the
  DEFLATE level, from `Sub` + level 1 to the whole-image search at
  level 9; indexed and sub-8-bit images use filter `None` below 9.
  Effort 3 writes the default bytes; explicit `compression_level` /
  `filter_strategy` still win.
- `FilterStrategy::Entropy` (registry `filter=entropy`) and
  `filter::choose_filter_entropy`: per-row filter choice by the
  zeroth-order entropy of the filtered bytes, in integer arithmetic.
  About 2.5 % smaller than the §12.8 heuristic on photographs at equal
  level.
- `Iccp::data_colour_space` / `Iccp::conforms_to_colour_type`: the
  profile's data colour space against W3C PNG3 §11.3.2.3 (RGB for
  colour types 2 / 3 / 6, greyscale for 0 / 4). A strict decode rejects
  a mismatch; a lenient one carries the profile as before.
- `PngMetadata::without_unsafe_to_copy`: drops the unrecognised chunks
  a program that changed the pixels must not write back (§14.2).
- Registry decoder: `CodecParameters::limits` (`max_pixels_per_frame`,
  `max_alloc_bytes_per_frame`) tighten the decode limits, and an
  animation's canvas — sized by the stream, not by the frame packet —
  is checked against them before it is allocated.
- `tests/exhaustive_small_images.rs` (every colour type × bit depth,
  plain and Adam7, 1×1 to 9×9, decoder against hand-built files and
  encoder under every filter policy) and the `container_transcode`
  fuzz target (demux → decode → encode → mux on repaired chunk
  streams).
- Registry path: every ancillary chunk now crosses the framework. The
  decoder attaches, and the demuxer puts on the stream, a format-native
  blob record per chunk the well-known kinds and the colour signal do
  not cover — `png-gama`, `png-chrm`, `png-srgb`, `png-mdcv`,
  `png-clli`, `png-sbit`, `png-phys`, `png-time`, `png-bkgd`,
  `png-hist`, `png-trns` (the keyed sample of a greyscale / truecolour
  image), `png-splt`, `png-text`, `png-ztxt`, `png-itxt`, and
  `png-chunk` / `png-chunk-after-idat` for unrecognised ancillary
  chunks (type bytes + body) — each holding the chunk body as stored.
  The encoder writes them back (a frame's records of a kind before the
  stream's) and lists the kinds in
  `CodecCapabilities::embedded_blob_kinds`. A record that does not fit
  the output picture is dropped rather than failing the encode; the
  frame's colour signal decides the colour chunk, with `png-srgb`
  supplying the rendering intent; an unrecognised chunk is written only
  when it is safe to copy (W3C PNG3 §14.2).
- `metadata_blobs(&PngMetadata)` builds those records for a frame or
  stream assembled by hand.
- `From<PngImage> for VideoFrame` / `PngImage::from_video_frame` carry
  `transparency` (the `tRNS` key) and `metadata.gamma` as `png-trns` /
  `png-gama` records.

- Container: `Demuxer::metadata` reports every `tEXt` / `zTXt` / `iTXt`
  chunk (other than the XMP packet) as a `(key, value)` pair, the
  predefined keywords under the framework's names (`Title` → `title`,
  `Author` → `artist`, `Creation Time` → `date`, …); the muxer's
  `set_metadata` writes pairs as text chunks (`tEXt`, `zTXt` when long,
  `iTXt` when not Latin-1) and reconciles them with text the packet
  already carries, so a remux or transcode writes each text once.
  `carries_metadata_key` answers for every valid keyword.

### Fixed

- `decode_rgba8` / `decode_rgb8` check their output size (4 / 3 bytes
  per pixel, up to 32× the file's own plane for a 1-bit image) against
  the 1 GiB default limit before allocating it; they used to check
  only the native plane.
- Text chunks are inflated under shared budgets on the framework
  paths: the demuxer's text pairs hold at most 16 MiB in all (a chunk
  past that is left out of the pairs, not out of the file), and the
  compressed text records an encoder is handed may inflate to
  `MAX_INFLATED_METADATA_LEN` together.
- Registry encoder: a frame decoded from a file described by `gAMA` +
  `cHRM` alone was written with a `cICP` naming those primaries and no
  transfer function, which outranks the pair. The pair is now written
  back and no `cICP` is added for a signal that only repeats the
  `cHRM`.
- A `tRNS` key on a 1 / 2 / 4-bit greyscale image never matched: the
  decoded plane is scaled to 8 bits and the key was left at the file's
  depth, so `decode_rgba8` and `PngImage::to_rgba8` showed the keyed
  pixels opaque. `PngImage::transparency` now holds the key in the
  image's own (scaled) samples.
- Muxer: assembling an animation whose first frame does not cover the
  canvas allocated the whole canvas (a size the packet headers choose)
  to build the blank default image; it is now compressed as it is
  generated (a 2×2 frame on a 3000×3000 canvas: 36 MB → 0.6 MB peak).
- `demux → mux` of an animated file dropped every ancillary chunk
  (colour chunks, ICC profile, Exif, text, `pHYs`, unknown chunks). The
  first frame packet now carries the file's chunks and the muxer writes
  them back in place.
- Registry decoder: frames 1… of an animation carried no colour signal
  and no blob records; they now carry the file's, like frame 0.
- A greyscale / truecolour file's `tRNS` key no longer disappears when
  the file is decoded and re-encoded through the registry codec.

## [0.1.14](https://github.com/OxideAV/oxideav-png/compare/v0.1.13...v0.1.14) - 2026-11-07

### Other

- advertise Gray16Le / Ya8 / Ya16Le encoder formats
- colour type 4 / 16-bit decodes to native Ya16Le ([#28](https://github.com/OxideAV/oxideav-png/pull/28))
- caller-controlled chunk order + parse_chunk_order (#28 part 2)

### Fixed

- The registry codec capabilities now list `Gray16Le`, `Ya8` and `Ya16Le`,
  which the encoder already accepted.

### Added

- `EncodeOptions::chunk_order` / `with_chunk_order` (#28): a
  `ChunkOrder` (a list of `ChunkSlot`s — a chunk type, optionally one
  instance of a multi-instance type, with `PLTE` / `tRNS` / `IDAT` as
  markers) places the ancillary chunks in the caller's order, text and
  `tIME` after `IDAT` included, for the still and APNG encoders. The
  order is checked against W3C PNG3 §5.6 Table 7 (and §14.2 for unknown
  chunks) before anything is written. Slots for absent chunks are
  skipped; unlisted chunks keep a default place. `None` or an empty
  order writes the same bytes as before. Text form
  `"iCCP,cHRM,IDAT,tEXt#1"` via `FromStr` / `Display`, also the
  registry option `chunk_order`.
- `parse_chunk_order(&[u8])` (#28) reads a file's chunk order as a
  `ChunkOrder`; with `decode` and `parse_metadata` it re-encodes an
  ImageMagick-written file with its chunk sequence unchanged
  (`tests/chunk_order.rs`, two ImageMagick fixtures).

### Changed

- **Output layout change (#28):** colour type 4 at bit depth 16
  (16-bit gray + alpha) now decodes to the native two-sample
  `PngPixelFormat::Ya16Le` (`oxideav_core::PixelFormat::Ya16Le` on the
  registry path) — little-endian gray then alpha, 4 bytes per pixel —
  instead of being widened to `Rgba64Le` with the gray replicated. This
  holds for `decode` / `decode_with` / `decode_from`, Adam7 files,
  `info`, `decode_all`, `decode_apng` (the animation canvas is
  `Ya16Le`, OVER blends both samples at 16-bit precision), the registry
  decoder, `decode_png_to_frame` and the container's stream
  `pixel_format`. The 8-bit conversions (`decode_rgba8`,
  `decode_over_background`, `to_rgba8`) are unchanged. Callers that
  matched on `Rgba64Le` for these files must handle `Ya16Le`; an
  encode → decode round trip of a `Ya16Le` image is now the identity.
  Every other colour type / depth decodes as before.

### Fixed

- A palette image whose `tRNS` comes both from the palette alpha and
  from `metadata.trns` with the same payload (a decoded file re-encoded
  with its parsed metadata) writes one `tRNS` instead of failing;
  different payloads are still an error (#28).
- The encoder no longer adds a `cICP` / `sRGB` derived from
  `PngImage::color` when the options metadata already has a `cHRM` or
  `iCCP` (a decoded file's `color` derived from its `cHRM` added a
  `cICP` on re-encode) (#28).

## [0.1.13](https://github.com/OxideAV/oxideav-png/compare/v0.1.12...v0.1.13) - 2026-10-24

### Fixed

- fixup for #26: edition 2024 — explicit unsafe blocks in the counting allocator, rustfmt import order
- fixup for #25: rustfmt import order (edition 2024)
- fixup for #23: rustfmt import order (edition 2024)
- fixup for #22: clippy 1.95 collapsible_if (let chains in chunk_set), rustfmt import order
- fixup for #21: rustfmt import order (edition 2024)
- fixup for #20: clippy 1.95 is_none_or, rustfmt import order
- fixup for #19: edition 2024 — explicit unsafe blocks in the counting allocator, rustfmt import order
- fixup for #18: rustfmt (edition 2024 import order) + CHANGELOG entry

### Other

- PngPixelFormat::Ya16Le encodes as colour type 4 / 16-bit (#28 part 1)
- APNG frames through the registry are whole rendered canvases; OVER uses the canvas alpha; muxer writes loop_count and keeps fcTL layers
- PngEncoder stays UnwindSafe / RefUnwindSafe (hold the failed file's error as plain data)
- registry path carries metadata-blob and palette-alpha records
- add DecodeOptions::inflate_metadata, to decode without inflating metadata
- the framework Encoder compresses frames in place
- encode_single reads the frame's plane in place
- stream encode_to in three runs instead of the whole file
- write metadata payloads straight into the output
- add encode_into, which appends to a caller's buffer
- add encode_plane, which encodes a borrowed plane in any layout
- read images through a borrowed view; encode_rgb8 / rgba8 copy nothing
- pin the encoder's output bytes at v0.1.12
- hardware-engine crates load OS APIs through dlsym, not libloading
- edition 2024, MSRV 1.95

### Added

- `tests/encode_output_pinned.rs` pins the length and FNV-1a 64 hash of
  the file every encode entry point writes for 103 synthetic cases
  (every layout, padded strides, sub-byte depths, Adam7, every filter
  strategy, three DEFLATE levels, multi-segment pixel streams, the full
  ancillary chunk set, the image-derived chunks, APNG, `encode_rgb8` /
  `encode_rgba8`, `encode_single` and the framework `Encoder`, four
  threads) plus nine compressor block / window edge sizes, recorded from
  the v0.1.12 encoder; byte-movement refactors must leave them unchanged
  (#18, eas4ai).
- `encode_into(&PngImage, &EncodeOptions, &mut Vec<u8>)` appends the
  file to a caller's buffer and truncates the buffer back to its
  original length on error. When the buffer has less spare room than
  the size `encode` reserves up front (a third of the raw plane plus
  1 KiB), that much is reserved once; otherwise the caller's
  reservation is used as it is. `encode` calls it.
- `encode_plane(width, height, PixelFormat, stride, &[u8],
  Option<&Palette>, &EncodeOptions)` encodes a borrowed plane in any
  layout without copying it into a `PngImage`. It writes the file
  `encode` writes for the same plane, rejects what `PngImage::packed`
  rejects, and rejects a `Pal8` plane without a palette.

- The registry path carries the framework's metadata-blob and
  palette-alpha records. `icc` / `exif` / `xmp` blobs on a frame (else
  of the same kind on the stream's `CodecParameters::blobs`) become
  `iCCP` / `eXIf` / the `XML:com.adobe.xmp` `iTXt` through
  `encode_single`, the framework `Encoder` and
  `PngImage::from_video_frame`; a `Pal8` frame's palette-alpha record
  becomes `tRNS` (it was dropped, so a translucent palette encoded
  opaque). The decoder attaches the file's ICC / Exif / XMP as blob
  records and the `tRNS` alpha as the palette-alpha record to every
  frame (`From<PngImage> for VideoFrame` too), and the demuxer puts the
  blobs on the stream's `CodecParameters`. The codec's capabilities
  declare `embedded_blob_kinds = [icc, exif, xmp]`. Frames without
  records encode to the same bytes as before.

- The `loop_count` encoder option (u32, `0` = forever) sets the
  `acTL` `num_plays` of the APNG the framework `Encoder` writes; it was
  always 0.
- The PNG muxer writes the `acTL` `num_plays` (W3C PNG3 §11.3.6.1) from
  the stream's `loop_count` option, else from a `("loop_count", n)`
  pair given to `Muxer::set_metadata` (the pair the demuxer reports;
  `carries_metadata_key("loop_count")` is true). It was hard-coded to
  0, and a whole APNG packet from the encoder was written with the
  encoder's value whatever the stream said; the muxer now rewrites that
  packet's `acTL` too.

- `PngPixelFormat::Ya16Le` (16-bit gray + alpha, little-endian per
  sample, 4 bytes per pixel) encodes as colour type 4 at bit depth 16
  — the file ImageMagick / libpng write for such images — instead of
  having to be widened to 16-bit RGBA (colour type 6, a third more raw
  bytes). It maps to `oxideav_core::PixelFormat::Ya16Le` on the
  registry path. Decoding still widens colour type 4 / 16-bit to
  `Rgba64Le` (#28, part 1).

### Changed

- edition 2024, MSRV 1.95; tests / fuzz harness load their black-box reference (libpng) through dlsym instead of libloading
- `encode_rgb8` / `encode_rgba8` read the caller's slice in place,
  through `encode_plane`, instead of copying it into a `PngImage`. For
  a 512 x 512 RGBA slice, `encode_rgba8` allocated a 1,048,576-byte
  copy of the plane and held 1,825,880 bytes at its peak; it now
  allocates no block larger than its 350,549-byte output reservation
  and peaks at 777,272 bytes, output included. The output bytes are
  unchanged.
- **Metadata payloads are written straight into the output.** `iCCP`,
  `zTXt`, `iTXt` (the image's XMP packet included), `tEXt` and `eXIf`
  go through the incremental chunk emitter: a compressed body reaches
  the output as the compressor produces it, and no compressed-body
  buffer, chunk-data buffer, clone of `EncodeOptions::metadata` or copy
  of the image's ICC profile, Exif block or XMP packet is made. For a
  1 MiB `iCCP` profile through `encode`, the largest block falls from
  2,097,916 to 1,049,440 bytes (now the output itself) and the peak
  from 4,195,776 to 1,772,054 bytes; through `encode_into` into a
  buffer reserved for the whole file, from 2,097,152 to 186,672 bytes
  and from 4,194,667 to 722,614 bytes. For a 1 MiB `tEXt` through
  `encode`, the largest block falls from 2,097,242 to 1,060,096 bytes
  and the peak from 4,457,481 to 1,457,432 bytes. A `zTXt` whose text
  has characters outside ASCII still converts the text to its Latin-1
  bytes once: compcol's output depends on how its input is split, so
  the text goes to the compressor in one piece to keep the bytes
  unchanged. Streamed chunks are checked against the `2^31 - 1`-byte
  chunk limit, so a chunk over it is now an encode error; 0.1.12 wrote
  its length field as given, wrapping at `2^32`. Only a `tEXt`, an
  `eXIf`, or an `iTXt` whose language tag or translated keyword is that
  long can reach the limit: the `iCCP`, `zTXt` and `iTXt` text bodies
  are bounded at 64 MiB. The output bytes are unchanged.
- `encode_to` streams the file to the writer in three runs (the
  signature and the chunks before the pixel data, the `IDAT` chunk,
  the trailer) instead of encoding the whole file first: the `IDAT`
  chunk is buffered whole, because its length precedes its data, and
  the rest streams. The bytes are unchanged. An error in the options or
  the metadata still leaves the writer untouched; after an error in the
  pixel stream or in the writer, the writer may hold the start of the
  file.
- `encode_single` / `encode_single_with_options` read the frame's plane
  in place instead of cloning it into a `PngImage`. For a 512 x 512
  RGBA frame, `encode_single` allocated a 1,048,576-byte copy of the
  plane and held 1,825,880 bytes at its peak; it now allocates no block
  larger than its 350,549-byte output reservation and peaks at 777,272
  bytes, output included. The output bytes are unchanged.
- The framework `Encoder` no longer clones each frame in `send_frame`:
  it compresses the frame there, read in place from the caller's frame,
  and `flush` emits the PNG, or the APNG when more than one frame was
  sent or a frame rate is set. Sending, flushing and receiving a
  512 x 512 RGBA frame allocated a 1,048,576-byte copy of the plane and
  held 1,826,040 bytes at its peak; it now allocates no block larger
  than the 350,549-byte output reservation and peaks at 777,272 bytes,
  output included. The output bytes are unchanged; an APNG is
  assembled at `flush` with one copy of the compressed frames.
- A frame the framework `Encoder` cannot encode is now reported by the
  `send_frame` that carried it; before, every `send_frame` returned
  `Ok` and the error came from `flush`. As before, the whole file
  fails: later frames of that file are dropped (their `send_frame`
  returns `Ok`), `flush` returns the same error, no packet is emitted
  and no frame is renumbered, and frames sent after that `flush` start
  a new file. When frames are sent after a `flush` and one fails,
  `receive_packet` returns the error after any packet already queued,
  as before. When a file has more than one fault, the error reported
  is the first one the encoder meets in frame order, which can differ
  from the one 0.1.12 reported.
  The held error is kept as plain data (an I/O error as its kind and
  message), so `PngEncoder` stays `UnwindSafe` / `RefUnwindSafe` as in
  0.1.12.
- `DecodeOptions::inflate_metadata` / `with_inflate_metadata(bool)`
  (default `true`, today's behaviour). With `false`, `decode_with` and
  `decode_all_with` inflate no metadata body: the `iCCP` profile and a
  compressed XMP `iTXt` packet are left out of `metadata`, and their
  chunks are checked only up to the compressed body (an uncompressed
  XMP packet is still read). Each body may inflate to
  `MAX_INFLATED_METADATA_LEN` (64 MiB) whatever the image's size, so a
  caller that wants the pixels, or that reads those chunks itself
  under its own limits, can now decode without paying for them. For a
  16 x 16 RGBA file whose `iCCP` and XMP each inflate to 32 MiB, the
  decode allocated 288,027,585 bytes, its largest block 59,064,320
  bytes; under the option it allocates 37,329 bytes, against 37,081
  for the same image without the two chunks. An `iCCP` chunk with a
  valid profile name and compression method still outranks `sRGB` and
  `cHRM` in the colour precedence (W3C PNG3 §4.3).

### Fixed

- APNG frames decoded through the registry are the whole canvas as
  displayed. The demuxer handed each frame out as a still of its own
  `fcTL` size and dropped its offset, `dispose_op` and `blend_op`, so
  the decoder returned 48x36 / 16x16 sub-pictures for a 64x64
  animation (the oxideav-image gateway drew them at +0+0 over the
  previous canvas: `APNG_BLEND_OP_SOURCE` frames appeared to keep the
  old canvas under their transparent pixels). Frame packets now carry
  their `fcTL`, and the decoder renders them onto the canvas named by
  the stream's extradata IHDR with the same code as `decode_apng`. On
  ImageMagick's `-dispose Background` moving-square APNG every frame
  now matches `ffmpeg -f framemd5` (frames 2-4 were wrong).
- `APNG_BLEND_OP_OVER` takes the canvas pixel's alpha into account:
  αo = αs + αd(1 − αs), Co = (Cs·αs + Cd·αd·(1 − αs)) / αo, rounded to
  nearest (§11.3.6.2 → §13.16). The canvas alpha was ignored, so a
  translucent pixel drawn over transparency came out darkened
  ((255,0,0,128) over transparent gave (128,0,0,128)). The first frame
  after a clear is copied, as SOURCE ("functionally equivalent").
- `APNG_DISPOSE_OP_BACKGROUND` and the initial canvas on palette and
  tRNS-keyed gray / RGB animations are transparent: they clear to the
  first palette entry with alpha 0, or to the keyed sample, instead of
  palette index 0 / black.
- The muxer keeps each demuxed frame's region offset, `dispose_op` and
  `blend_op` (it rewrote every frame to 0, 0 / NONE / SOURCE), uses the
  stream's `width x height` as the canvas, writes a default image
  outside the animation when the first frame does not cover the canvas,
  and rejects frames whose colour type, bit depth or interlace differ.

## [0.1.12](https://github.com/OxideAV/oxideav-png/compare/v0.1.11...v0.1.12) - 2026-10-05

### Other

- APNG container timing honours the stream time base (exact fcTL fractions both ways)
- fallible constructors, encode_all for APNG, from_video_frame returns PngError, exclude tests/fuzz
- README examples use the current registry API
- gray layouts accept any YUV matrix (luma is matrix-invariant), write cICP matrix 0

### Fixed

- **APNG container timing honours the stream time base.** The `png`
  muxer wrote every frame's `fcTL` as `duration / 100` whatever the
  stream's `time_base` (a 1/1000 stream's 100 ms frame became 1 s); it
  now writes the exact reduced fraction `duration × num / den` of the
  packet's (else the stream's) time base into `delay_num / delay_den`
  (fitted into the `u16` fields: 100 / 200 / 50 ms → 1/10, 1/5, 1/20).
  The demuxer's tick is `1 / lcm(delay_den…)` of the file — `1/100` for
  centisecond files, as before — so each frame's `duration` is exact
  (a zero delay is one tick; denominators whose lcm exceeds 10⁶ fall
  back to `1/1000` with rounding), and `duration_micros` follows the
  real time base. `demux(mux(frames)).delays == input` is pinned for
  1/1000, 1/100, 1/30 and 1001/30000 streams.

### Changed

- **Fallible constructors (`IMAGE_CRATE_API` fleet sweep, breaking).**
  `PngImage::new` / `packed` / `from_rgb8` / `from_rgba8` return
  `Result<PngImage, PngError>` and reject a zero dimension, a plane
  count other than one, a stride shorter than the row, or a buffer
  shorter than `(height − 1) × stride + row` with `InvalidData`, so an
  image that exists is always consistent. Callers append `?` (or
  `.unwrap()` for literal test data); the infallible signatures are not
  kept.
- `PngImage::from_video_frame` and `TryFrom<(&VideoFrame,
  &CodecParameters)>` return `PngError` instead of
  `oxideav_core::Error` (contract ruling); the registry adapter maps it.
- `encode_apng*` and `encode_apng_frames*` now write the canvas source
  image's `color` / `metadata` / `transparency` as chunks exactly as
  `encode` does for a still (`sRGB` / `cICP` / `gAMA` / `iCCP` / `eXIf`
  / XMP `iTXt` / `tRNS`); previously only `EncodeOptions::metadata`
  reached an APNG.

### Added

- `encode_all(&[Frame], &EncodeOptions)`, the mirror of `decode_all`: a
  single delay-less frame is a plain PNG, otherwise a full-canvas APNG
  (canvas = frame 0's geometry / layout, `fcTL` delay = the finest
  rational fitting 16 bits, loop count from the new
  `EncodeOptions::num_plays` / `with_num_plays`).
  `decode_all(encode_all(frames)) == frames` is pinned for
  whole-millisecond delays. `encode_apng` / `encode_apng_frames` stay
  as the depth entry points.
- `Cargo.toml` `exclude = ["/tests", "/fuzz"]` (crates.io 10 MiB cap).

## [0.1.11](https://github.com/OxideAV/oxideav-png/compare/v0.1.10...v0.1.11) - 2026-10-03

### Other

- keep the deprecated decode entry points at their decoder:: module path
- external round-trip counts image planes, not side-channel records
- README in the contract order + CHANGELOG for the image-crate API
- ci-standalone runs the no-registry tests; decode fuzz target covers the contract surface
- image-crate API contract — root vocabulary, PngImage reshape, registry adapter

### Changed

- **Image-crate API contract (`IMAGE_CRATE_API`, breaking).** The root
  now exposes the vocabulary every OxideAV image crate shares: `probe`,
  `info` → `ImageInfo`, `decode` / `decode_with(&DecodeOptions)`,
  `decode_rgb8` → `RgbImage`, `decode_rgba8` → `RgbaImage`,
  `decode_all` → `Vec<Frame>` (APNG), `decode_from<R: Read>`,
  `encode(&PngImage, &EncodeOptions)`, `encode_rgb8` / `encode_rgba8`,
  `encode_to<W: Write>`; `PixelFormat` / `Error` aliases.
- `PngImage` is reshaped to the contract's image type: `width`,
  `height`, `format: PixelFormat`, `planes: Vec<Plane>` (one packed
  plane), `color: ColorInfo`, `metadata: Metadata`, `palette:
  Option<Palette>` (RGBA entries, built from `PLTE` + `tRNS`), plus
  PNG's keyed `transparency: Option<Trns>`; constructors `new` /
  `packed` / `from_rgb8` / `from_rgba8` and `width()` / `height()` /
  `format()` / `stride()` / `as_bytes()` / `into_raw()` / `to_rgb8()` /
  `to_rgba8()`. The old `pixel_format` / `stride` / `data` fields and
  the `PLTE || tRNS` palette blob are gone; `PngImage::new` now takes
  `(width, height, format, planes)`.
- `decode` fills `color` (W3C PNG3 §4.3 Table 1 precedence: `cICP` >
  `iCCP` > `sRGB` > `cHRM` / `gAMA`) and `metadata` (`iCCP`, `eXIf`,
  XMP `iTXt`, `gAMA`); `encode` writes them back (`sRGB` / `cICP`,
  `iCCP`, `eXIf`, XMP, `gAMA`, `tRNS`) unless `EncodeOptions::metadata`
  names the chunk; `decode(encode(img)) == img` is pinned.
- `DecodeOptions`: `max_width` / `max_height` / `max_pixels` /
  `max_bytes` (default 1 GiB of decoded plane) checked against the
  header before any allocation (`PngError::LimitExceeded`), and
  `strict` (ancillary colour / metadata chunks must parse, be unique
  and respect §5.6 Table 7 ordering; lenient mode drops them).
- `PngError` gains `LimitExceeded(String)` and `Io(std::io::Error)`;
  `Error` is its alias.
- `EncodeOptions` (renamed from `PngEncoderOptions`) gains `threads`
  (`with_threads`) and `with_level`.
- `Pal8` encode writes `PLTE` from every palette entry and `tRNS` up to
  the last non-opaque entry (previously the `PLTE` length was guessed
  from the highest index used).
- APNG frames from `decode_apng` / `decode_all` carry the palette,
  keyed transparency, colour and metadata of the stream;
  `ApngFrameImage` gains an exact `delay: Duration`; `ApngInfo` gains
  `color` / `metadata`.
- `registry`: `From<PngImage> for VideoFrame` (plane + palette /
  colour-signal side-channels), `PngImage::from_video_frame` /
  `TryFrom<(&VideoFrame, &CodecParameters)>`, `to_core_pixel_format`,
  `to_color_signal` / `from_color_signal`; the trait `Decoder` /
  `Encoder` call the standalone functions. `PngError::LimitExceeded`
  maps to `oxideav_core::Error::ResourceExhausted`.
- Tests that exercise the framework path are `#![cfg(feature =
  "registry")]`; CI's `ci-standalone` job now runs
  `cargo test --no-default-features`. The `decode` fuzz target covers
  `probe` / `info` / `decode_with` / `decode_rgb8` / `decode_all`.

### Deprecated

- `decode_png` → `decode`; `decode_png_to_rgba` → `decode_rgba8`;
  `decode_png_over_background` → `decode_over_background`;
  `encode_png_image` / `encode_png_image_with_options` → `encode`;
  `encode_png_image_threaded` → `encode` with
  `EncodeOptions::with_threads`; `PngEncoderOptions` → `EncodeOptions`;
  `RgbaBitmap` → `RgbaImage`. All remain as thin wrappers for one
  release.

## [0.1.10](https://github.com/OxideAV/oxideav-png/compare/v0.1.9...v0.1.10) - 2026-10-02

### Other

- demote parser plumbing out of the public API (hygiene re-audit)

## [0.1.9](https://github.com/OxideAV/oxideav-png/compare/v0.1.8...v0.1.9) - 2026-10-02

### Other

- #[non_exhaustive] public records + constructors (0.2.0 API shape)
- record end-to-end CLI timing and the filter-cost finding
- stream the inflater one wire row at a time into the output plane
- default DEFLATE level 2 by measurement + black-box reader gate
- stream filtered rows into segmented, thread-parallel IDAT deflate
- record the r448 profile pass in BENCHMARKS.md + README + CHANGELOG
- share one CRC-validating chunk walk + const-depth sub-byte packing
- whole-plane flatten fast path + paired-byte LE->BE swap on encode
- single-allocation decode pipeline + lockstep promotion loops
- register-lane unfilter kernels + read-only $12.8 heuristic
- bound every zlib inflate + $4.3 colour precedence + Table 17 sRGB gate
- fix shift overflow in depth sample-scaling on out-of-range widths
- fix clippy useless_borrows_in_formatting in trns test
- document §12.4/§13.12 sample-depth scaling (README + CHANGELOG)
- criterion bench for §12.4/§13.12 sample-depth rescaling
- exercise depth scaling in the decode fuzz target
- integration test for §12.4/§13.12 sample-depth rescaling
- sample-depth scaling module (§12.4 / §13.12)
- add CI / crates.io / docs.rs / MIT-license badges
- incremental chunk CRC in write_chunk — drop per-chunk concat alloc
- slice-by-16 chunk CRC-32 — ~5.8x throughput, bit-identical output
- document §5.1/§5.6 chunk-ordering enforcement (README + CHANGELOG)
- police §5.6 ancillary ordering at the container demux boundary
- enforce the "After PLTE" half of the bKGD/hIST/tRNS ordering bucket
- enforce §5.1/§5.6 critical-chunk ordering in the shared walker
- enforce §5.6 ancillary ordering + consecutive IDAT on the APNG path
- reject non-consecutive IDAT chunks on decode (§5.6 / §11.2.3)
- enforce §5.6 Table 7 chunk-ordering buckets on metadata decode
- README — document r374 APNG compositing/validation deepening
- cover 16-bit gray/RGB tRNS-keyed APNG OVER compositing
- reject non-zero first-frame offset in default-image APNG encode
- enforce APNG acTL placement in the container demuxer
- APNG OVER honours tRNS transparency on alpha-less canvases
- end-to-end APNG blend/dispose round-trip coverage
- validate APNG acTL placement and multiplicity
- enforce APNG default-image fcTL restrictions + first-frame disposal
- APNG OVER compositing at 16-bit precision
- fuzz encode_options reaches FilterStrategy::Brute
- FilterStrategy::Brute — whole-image exhaustive filter search (W3C PNG3 §12.7)
- property sweep for the unknown-chunk capture → re-emit round-trip
- preserve unrecognised ancillary chunks for the §14.2 editor round-trip
- head/body-split the §6 reconstruct + §12.8 heuristic loops
- fuzz decode_png_over_background + document bKGD compositing in README
- decode_png_over_background — §13.15/§13.16 bKGD background compositing
- Bkgd::resolve_rgb8 — resolve bKGD chunk to 8-bit sRGB background (§13.15/§13.12)
- neutralize reference-library mention in srgb test comment
- document sRGB linear-light conversion (README/CHANGELOG/crate docs)
- integration test — sRGB chunk roundtrip + linear-light compositing
- sRGB EOTF linear-light conversion module (§11.3.2 / §13)
- region-aware APNG encoder (fcTL/fdAT with per-frame region + delay + dispose/blend)
- 16-bit decoder gamma correction (W3C PNG3 §13.13)
- indexed-image palette gamma correction (W3C PNG3 §13.13)
- decoder gamma handling (W3C PNG3 §13.13 / RFC 2083 §10.5)
- metadata_chunk_splice target over the ancillary-chunk parsers
- enforce W3C PNG3 §4.9.2 fcTL/fdAT sequence-number rules
- refresh to current status, drop per-round changelog cruft
- drive compression_level in encode_options target
- caller-selectable IDAT/fdAT DEFLATE compression level (1..=9)
- gate IHDR field validity at wire-decode boundary (W3C PNG3 §11.2.1)
- add encode_options target over encode_png_image_with_options matrix

### Changed

- **API shape (0.2.0): every public struct with public fields is now
  `#[non_exhaustive]`**, so future fields never force another major
  bump. Fields remain public for reading; construction moves to
  constructors (all additive):
  - Options / builders (`Default` + `with_<field>`; `Option` fields
    take `impl Into<Option<T>>`): `PngEncoderOptions` (`with_interlace`,
    `with_metadata`, `with_bit_depth`, `with_filter_strategy`,
    `with_compression_level`), `PngMetadata` (`with_<chunk>` for each
    of the 14 optional records + `with_splt` / `with_texts` /
    `with_ztxts` / `with_itxts` / `with_unknowns`), `GammaParams`
    (`with_file_gamma` / `with_display_exponent` / `with_user_exponent`).
  - Image records (`new(required…)` + setters): `PngImage::new(width,
    height, pixel_format, stride, data)` + `with_palette`,
    `RgbaBitmap::new`, `ApngImage::new`, `ApngFrameImage::new`,
    `ApngFrameSpec::new(image)` + `with_x_offset` / `with_y_offset` /
    `with_delay_num` / `with_delay_den` / `with_dispose_op` /
    `with_blend_op` (alongside the existing `full_canvas`).
  - Wire records (`new` in wire order): `Ihdr::new(width, height,
    bit_depth, colour_type)` + `with_compression` / `with_filter` /
    `with_interlace`; `Actl::new`; `Fctl::new(sequence_number, width,
    height)` + `with_offset` / `with_delay` / `with_dispose_op` /
    `with_blend_op`; `ApngInfo::new`;
    `ApngFrame::new`; `Phys::new`, `Time::new`, `Hist::new`,
    `Exif::new`, `Srgb::new`, `Cicp::new`, `Gama::new`,
    `Chrm::new(white, red, green, blue)` (each an `(x, y)` pair),
    `Mdcv::new([r, g, b], white, max_luminance, min_luminance)`,
    `Clli::new`, `SpltEntry::new`, `Splt::new`, `Text::new`,
    `Ztxt::new`, `Iccp::new`, `Itxt::new(keyword, text)` +
    `with_compressed` / `with_language_tag` / `with_translated_keyword`,
    `UnknownChunk::new`.
- **`#[non_exhaustive]` enums**: `PngError` (error classes grow),
  `FilterStrategy` (new policies are expected), `PngPixelFormat` (the
  decoder's output layouts are a crate choice, not a spec list),
  `ColourSource` (the colour-chunk precedence list follows the spec's
  colour chunks). Enums the PNG specification closes stay exhaustive:
  `FilterType` (filter method 0's five filters), `ColourType` (five
  colour types), `ApngDisposal` / `ApngBlend` (fcTL operators),
  `PhysUnit`, `RenderingIntent`, and the per-colour-type `Sbit` /
  `Bkgd` / `Trns` forms.
- **Plumbing demoted out of the public API** (re-audit of the
  `#[non_exhaustive]` pass: the attribute belongs on records a user
  deliberately constructs or reads; parser-internal records do not
  get it). `SeqKind` / `SeqChunk` / `validate_apng_sequence` /
  `parse_fdat` / `build_fdat` (the `apng` module's sequence-number
  walk) and the encoder's incremental `ChunkWriter` are now
  `pub(crate)`; `ChunkRef` / `read_chunk` / `ChunkIter` (the raw
  chunk walk behind `parse_metadata` / `parse_apng`) stay `pub` for
  the signatures that need them but are `#[doc(hidden)]` and no longer
  `#[non_exhaustive]` (`ChunkRef::new` removed with them). Everything
  reachable through the documented API keeps its attribute: `Ihdr`,
  `ApngInfo` / `ApngFrame` / `Actl` / `Fctl` (read through
  `parse_apng`), `Hist` / `SpltEntry` / `UnknownChunk` (set or read
  through `PngMetadata`) and `ColourSource` (returned by
  `PngMetadata::colour_source`).
- Migration: struct literals and struct-update syntax
  (`..Default::default()`) on these types no longer compile from
  outside the crate — replace with the constructors above; exhaustive
  `match`es on the four enums need a `_` arm. `cargo semver-checks`
  reports exactly these two lint classes (`struct_marked_non_exhaustive`
  × 33, `enum_marked_non_exhaustive` × 3) and nothing else.

- **Default DEFLATE level is now 2** (`DEFAULT_COMPRESSION_LEVEL`, a
  new public constant) instead of 6. Chosen by measurement on a 12 MP
  RGB24 photograph, `Adaptive` filter, one thread: level 1 0.35 s /
  +10.0 % size vs level 6, **level 2 0.41 s / +8.1 %**, level 4
  0.59 s / +5.0 %, level 6 3.30 s, level 9 19.4 s / −3.9 % — level 2
  is the only level under ~0.5 s within ~10 % of the level-6 size
  (65 ms at 16 threads). `compression_level: Some(6)` (registry
  `level=6`) restores the previous output; on single-segment (small)
  images it is byte-identical to the pre-round-464 encoder. The
  compressed metadata chunks (`zTXt` / `iTXt` / `iCCP`) keep their
  fixed level 6.
- Round 464 — the encoder streams instead of materialising. The
  non-interlaced ≥ 8-bit path (every RGB / RGBA / Gray / Ya /
  16-bit encode, APNG frames included) now filters rows one at a
  time straight out of the caller's plane (honouring `stride`;
  16-bit rows are byte-swapped into a two-row ring) and deflates
  them directly into the `IDAT` / `fdAT` chunk through a new
  incremental chunk writer. The `(1 + row_bytes) × height` filtered
  image, the flattened copy of the source plane, and the separate
  compressed-stream buffer are gone — a 12 MP RGB24 encode holds
  the input, the output, and a few row buffers. Sub-byte (1/2/4-bit)
  non-interlaced encodes stream from their packed rows the same way;
  the Adam7 paths keep their pass-concatenated stream (they are
  strided gathers, not source rows) but compress it through the same
  machinery. The §12.8 `Adaptive` heuristic short-circuits a row
  identical to the previous one (`Up`, or `None` for an all-zero
  row — exactly what the five sums would pick) with a zero fill.
- The IDAT / fdAT pixel stream is cut into independent DEFLATE
  segments of about 1 MiB of filtered rows. Each segment is a run of
  RFC 1951 blocks closed by a sync flush (byte-aligned, `BFINAL = 0`),
  so the segments concatenate into one deflate stream; the crate
  writes the RFC 1950 container around them — `CMF` / `FLG` header,
  the `01 00 00 FF FF` final empty stored block, and the Adler-32
  trailer folded from the per-segment sums. The segment grid depends
  only on the image, never on the thread budget, so the emitted
  bytes are identical at any thread count (pinned by tests across
  every layout, stride, depth, interlace, `Brute` and APNG). A stream
  that fits one segment goes through compcol's zlib encoder with a
  normal `finish` — byte-identical to the previous one-shot output,
  so small images are unchanged. Ratio cost of segmenting on a 12 MP
  photo: +0.01 % (level 1) to +0.04 % (level 6).
- A `plane` shorter than `height × stride` (or a `stride` shorter
  than the row) is now an encode error instead of a panic.
- The decoder streams too: for non-interlaced images (and APNG
  frames) the inflater fills one wire row at a time, which is
  reconstructed in place into the output plane against the previous
  reconstructed row — the `(1 + row_bytes) × height` filtered
  intermediate and its row-copy pass are gone, so a 12 MP decode
  holds the file bytes and the output plane (peak RSS 51.8 MB for a
  13.2 MB file → 36.6 MB plane). The bomb bound is enforced per byte:
  the first byte past the header-implied size is rejected on the spot
  (`inflates past …`, same message as before), a stream that ends
  early is a truncation error, and bytes after the zlib trailer are
  ignored as before. Interlaced images keep the capped
  inflate-then-scatter path. Attribution on the 12 MP RGB24 photo:
  compcol's inflate 206 ms of a 216 ms decode (level-2 file; 170 /
  181 ms for level 6) — the remaining ~10 ms is reconstruction, so
  further decode speed would have to come from the inflater.

- Round 448 profile/bench depth pass — decode and encode are
  measurably faster with **zero behaviour change** (output verified
  byte-identical to the previous build across 74 encode and 77 decode
  configurations spanning every colour type, bit depth, interlace
  mode, filter strategy, and the APNG / RGBA-promotion paths):
  - §6.3/§6.5/§6.6 filter reconstruction now runs on const-generic
    register-lane kernels (bpp 1..=8) that carry the left / upper-left
    neighbours in registers instead of re-reading just-written row
    bytes; the Paeth predictor uses the algebraically identical
    `pa=|b−c|, pb=|a−c|, pc=|a+b−2c|` distance form (same §6.6
    selection order). Unfilter kernel throughput roughly doubles
    (gray8 0.63 → 1.48 GiB/s, rgba64 2.29 → 5.15 GiB/s).
  - The §12.8 min-sum-abs filter heuristic evaluates all five
    candidate sums read-only from the raw row — filtered bytes are
    produced once, for the winning filter only (+12–22 %).
  - Single-allocation decode pipeline: the reconstruction buffer
    passes through sub-byte expansion and image assembly by value,
    16-bit BE→LE conversion swaps in place, a lone IDAT chunk is
    borrowed instead of concatenated, and `decode_png_to_rgba` /
    `decode_png_over_background` share one CRC-validating chunk walk
    with the pixel decode instead of walking the file twice.
  - Lockstep loops for RGBA promotion (256-entry PLTE+tRNS table for
    `Pal8`, hoisted tRNS keys), const-depth 1/2/4-bit sub-byte
    expand/pack, Adam7 scatter (contiguous pass-7 rows, const-width
    strided moves), APNG SOURCE-blend row blits, and the encoder's
    whole-plane / paired-byte flatten fast paths.
  - Measured on the crate's Criterion suites as a paired same-sitting
    A/B vs the pre-round tree: decode geo-mean **+28.7 %** across 14
    scenarios (rgba 1080p 237 → 281 MiB/s, rgb48 511 → 683 MiB/s,
    rgba64 593 → 847 MiB/s, pal8→RGBA 897 → 1721 MiB/s, APNG +30 %),
    encode geo-mean +6.2 % across 10 scenarios (gray16 357 → 417
    MiB/s; the level-6 zlib pixel stream dominates the rest). Full
    tables in the new `BENCHMARKS.md`.
  - New unit tests pin the optimised kernels bit-exact against
    literal-spec reference loops (every filter × bpp 1..=9 × lane-
    boundary-crossing lengths) and the read-only heuristic against a
    materialise-then-sum trial.

### Added

- `encode_png_image_threaded` / `encode_apng_threaded` /
  `encode_apng_frames_threaded` — the existing entry points plus a
  thread budget: up to `threads` workers deflate the independent
  segments concurrently (`std::thread::scope`, no new dependency).
  The framework encoder implements `Encoder::set_execution_context`
  and maps `ExecutionContext::threads` onto it, so
  `oxideav convert` (which grants the host budget) gets the parallel
  path while the un-threaded API stays serial per the core threading
  contract. 12 MP RGB24 photo, M4 Max, level 6: 3.30 s → 0.40 s at
  16 threads; level 2: 0.41 s → 65 ms; level 1: 0.35 s → 54 ms.
- End to end, `oxideav convert x.heic out.png` on a 12 MP image is
  0.22 s wall at the default (HEIF decode + conversion + PNG encode,
  host thread budget) against ≈ 3.4 s before; the CLI's explicit
  `--opt` frame-tap path does not yet grant a thread budget and runs
  the encoder serially (0.48–1.95 s depending on the level).
- `level` and `compression` registry option keys as aliases of
  `compression_level`, so `oxideav convert --opt level=…` reaches the
  PNG encoder's speed / size dial.
- The framework encoder moves the buffered frame's plane into the
  encode instead of cloning it (one copy fewer per frame).
- `tests/blackbox_readers.rs` — the round-trip gate: 142 option
  combinations (7 layouts × levels 1/2/6 × `adaptive` / `paeth` /
  `sub` / `none` × rows / Adam7, plus `Brute`), each spanning several
  DEFLATE segments, are decoded byte-exact by the crate's decoder and
  — when the binaries are present — by ImageMagick (`magick identify`
  + raw sample dump compared byte-for-byte) and macOS `sips`. The
  12 MP real-photo output was additionally inflated by an independent
  zlib and compared byte-exact against the source raster.
- `benches/encode_12mp.rs` — a plain-`main` harness that prints a
  Markdown table of encode ms / bytes / decode ms for every
  (layout × level × filter × thread budget) at 4032×3024, on
  synthetic photographic and flat content or on a real RGB24 raster
  (`PNG_BENCH_RAW`), with a `PNG_BENCH_STAGES` breakdown
  (heuristic / filter / deflate) so encode time can be attributed.

- Every zlib inflate in the crate is now **output-bounded** — the
  decompression-bomb defence W3C PNG3 §13.3 motivates ("chunks can be
  extremely large", up to 2^31-1 bytes, and DEFLATE expands ~1000:1).
  The IDAT and per-frame fdAT pixel streams are capped at the exact
  filtered-stream size implied by the IHDR / fcTL dimensions plus one
  byte (new `Ihdr::expected_filtered_len()`, covering both the
  non-interlaced §7.2 layout and the Adam7 §8.1 per-pass sum with
  empty-pass and saturating-arithmetic handling), so a bomb-shaped
  stream behind a small declared canvas errors at the bound instead of
  being fully materialised and only then length-checked. The
  compressed metadata bodies (`zTXt` / `iTXt` text, `iCCP` profile),
  which have no intrinsic expected size, are capped at the new
  `MAX_INFLATED_METADATA_LEN` (64 MiB — orders of magnitude above any
  legitimate annotation or ICC profile); the three `to_bytes` emitters
  mirror the bound so every chunk the encoder writes round-trips
  through its own parser. A body that would inflate past its bound is
  an `InvalidData` error naming the bound. New
  `tests/hostile_inflate.rs` suite (18 tests): per-chunk and
  full-file bombs, oversized-profile encode rejection, IDAT / fdAT
  bombs behind 1×1 / 2×2 canvases, under-cap legitimate payloads,
  `expected_filtered_len` hand-computed pins (including the 7×7 Adam7
  sum and the max-dimension saturation case), plus iTXt hostile-body
  depth: invalid UTF-8 and embedded NUL inside the *compressed* text
  arm, invalid UTF-8 in the translated keyword, non-ASCII language
  tag, and truncated `iCCP` framings.

- `PngMetadata::colour_source()` — the W3C PNG3 §4.3 "Color Chunk
  Priority" resolution (Table 1: `cICP` 1 > `iCCP` 2 > `sRGB` 3 >
  `cHRM`/`gAMA` 4; "the chunk with the lowest Priority number should
  take precedence and any higher-numbered chunk types should be
  ignored"). Returns the new `ColourSource` enum (with a `priority()`
  accessor) telling a colour-managing caller which populated signal
  governs the samples; `None` when the datastream carries no
  colour-space chunk at all. Read-side resolution only — all chunks
  still round-trip verbatim. Pinned by `tests/colour_precedence.rs`
  across singles, pairs, the full stack, and a real encode → parse
  round-trip.

- `Gama::SRGB` (45455) and `Chrm::SRGB` (sRGB primaries + D65 white
  point) constants — the one set of companion values W3C PNG3
  §11.3.2.5 Table 17 permits alongside an `sRGB` chunk ("Only the
  following values shall be used"). The encoder now rejects an `sRGB`
  chunk paired with a *contradicting* `gAMA` or `cHRM` (which would
  hand sRGB-unaware decoders a different colour space than sRGB-aware
  ones); non-`sRGB` streams keep free choice of `gAMA` / `cHRM`
  values. Enforced on both the static and APNG encode paths.

- New `depth` module implementing W3C PNG3 §12.4 sample-depth scaling and
  §13.12 sample-depth rescaling. Pure primitives `rescale_sample` (the
  linear `floor(input × max_out / max_in + 0.5)` equation),
  `scale_up_bit_replication` (§12.4 left bit replication, matching the
  spec's `27@5bit → 222@8bit` worked example and property-tested to stay
  within one of linear across every depth pair), `scale_up_zero_fill`,
  and `recover_sbit` (§13.12 significant-bit recovery by right shift).
  Decoder conveniences `rescale_16bit_to_8bit` /
  `rescale_16bit_to_8bit_via_sbit` accurately reduce a decoded 16-bit
  `PngImage` (`Gray16Le` / `Rgb48Le` / `Rgba64Le`) to 8 bits, the latter
  first recovering each channel's `sBIT` significant bits. Covered by 26
  unit tests, a `tests/depth_rescale.rs` integration suite driving the
  real encode → decode path, a `depth` criterion bench, and an extension
  to the `decode` fuzz target's liveness contract. No behavioural change
  to existing decode / encode paths.

- Decode-side enforcement of the W3C PNG3 §5.1 / §5.6 chunk-ordering
  rules ("Chunks higher up shall appear before chunks lower down"). The
  shared chunk walker rejects a non-`IHDR` first chunk, a duplicate
  `IHDR`, a `PLTE` that does not precede the first `IDAT`, and a
  non-consecutive `IDAT` run (§5.6 / §11.2.3). The §5.6 Table 7
  ancillary buckets are policed before any chunk body is parsed —
  `cHRM` / `cICP` / `gAMA` / `iCCP` / `mDCV` / `cLLI` / `sBIT` / `sRGB`
  before PLTE and IDAT; `bKGD` / `hIST` / `tRNS` after PLTE (when
  present) and before IDAT; `eXIf` / `pHYs` / `sPLT` before IDAT;
  `tIME` / `tEXt` / `zTXt` / `iTXt` unconstrained. The checks fire
  uniformly on `parse_metadata`, `parse_apng`, and the container
  demuxer. New `chunk_ordering_enforcement.rs` integration test (29
  cases) drives every bucket and both the static and animated paths.

- The region-aware APNG encoder now rejects a non-zero `x_offset` /
  `y_offset` on the first frame when no separate default image is
  supplied (the first frame is then the default-image `fcTL`, which W3C
  PNG3 §11.3.5.1 requires at offset (0, 0)), with a clear §11.3.5.1
  message instead of an opaque region-bounds failure.

- The container demuxer now enforces the APNG `acTL` placement /
  multiplicity rules (W3C PNG3 §4.9.1 "an acTL chunk must appear in the
  stream before any IDAT chunks"; §5.6 ordering table acTL "Multiple OK?
  No") at the demux boundary, matching the standalone `parse_apng` gate,
  rather than splitting frames off an ill-formed stream. Factored into a
  shared `validate_apng_chunk_placement` helper with inline coverage.

- APNG `APNG_BLEND_OP_OVER` now honours `tRNS`-keyed transparency on the
  alpha-less canvas formats (colour types 0/2/3). W3C PNG3 §11.3.6.2 says
  an OVER frame is "composited onto the output buffer based on its
  alpha"; for grayscale / truecolour / indexed the alpha is carried by
  `tRNS` (RFC 2083 §4.2.9), not by the pixel. Previously OVER on these
  formats degraded to a plain Source overwrite, ignoring the keyed
  transparency. The compositor now derives a frame-invariant transparency
  key (palette per-index alpha tail, or the keyed gray / RGB sample
  scaled to the canvas byte layout) and leaves the canvas untouched where
  the source pixel is fully transparent. Because the composited canvas is
  itself alpha-less, the behaviour is binary (transparent → skip, opaque
  → write) — there is no representable partial blend. Covered by
  `apng_trns_over_compositing.rs` (palette skip/overwrite, grayscale key,
  truecolour key).

- End-to-end APNG `blend_op` / `dispose_op` round-trip coverage
  (`apng_blend_dispose_roundtrip.rs`): the region-aware encoder builds
  animations exercising `Blend::Over` partial-alpha compositing,
  `Disposal::Background` region clear, and `Disposal::Previous` region
  revert; each is decoded back through the compositor and checked against
  a hand-computed model, including the opaque-OVER-equals-SOURCE
  invariant.

- APNG `acTL` placement / multiplicity validation: `parse_apng` now
  rejects an `acTL` that appears after the first `IDAT` (W3C PNG3 §4.9.1:
  "an acTL chunk must appear in the stream before any IDAT chunks") and a
  stream carrying more than one `acTL` (W3C PNG3 §5.6 ordering table:
  acTL "Multiple OK? No"). Covered by `apng_actl_ordering.rs`.

- APNG default-image `fcTL` restrictions (W3C PNG3 §11.3.5.1): when the
  static image is the first animation frame (an `fcTL` precedes `IDAT`),
  that `fcTL`'s `x_offset` / `y_offset` must be 0 and its `width` /
  `height` must equal the IHDR fields. `parse_apng` now rejects a
  malformed default-image `fcTL`. The restriction is correctly scoped:
  an `fcTL` appearing *after* `IDAT` (separate static image, not part of
  the animation) may still carry offsets and a sub-canvas extent.

- APNG first-frame disposal normalisation (W3C PNG3 §11.3.5.1): "If the
  first fcTL chunk uses a dispose_op of APNG_DISPOSE_OP_PREVIOUS it
  should be treated as APNG_DISPOSE_OP_BACKGROUND." The compositor now
  maps a first-frame `Previous` disposal to `Background` (region clear)
  rather than attempting to revert to a non-existent prior buffer state.
  Covered by `apng_default_fctl_restrictions.rs`.

- APNG `APNG_BLEND_OP_OVER` compositing at 16-bit-per-channel precision.
  The frame-compositor previously implemented the non-premultiplied OVER
  operation (W3C PNG3 §13.16 "Alpha Channel Processing", referenced by
  the §11.3.5 `blend_op` description) only for 8-bit RGBA and 8-bit
  gray+alpha canvases; 16-bit canvases (colour type 6 bit depth 16, and
  colour type 4 bit depth 16 expanded internally to RGBA64) fell through
  to a Source overwrite, silently dropping the alpha blend. The
  compositor now blends little-endian 16-bit samples with the same
  rounded integer OVER arithmetic scaled to a 65535 denominator,
  including the `a_out = a_src + a_dst·(1 − a_src)` resultant-alpha rule.
  New `apng_16bit_compositing.rs` pins the partial-alpha blend, the
  fully-opaque overwrite shortcut, the fully-transparent leave-canvas
  shortcut, and the gray+alpha-16 path.

- `FilterStrategy::Brute` — whole-image exhaustive filter search (W3C
  PNG3 §12.7: "An encoder could try every combination of filters to find
  what compresses best for a given image … if compression efficiency is
  valued over speed of compression"). Rather than the intractable
  `5^rows` per-row combinatorial search, `Brute` builds the whole-image
  filtered byte stream under each of the six candidate row-strategies —
  the §12.8 `Adaptive` min-sum-abs-delta heuristic plus each of the five
  `Fixed` filter types — deflates every candidate, and emits the one
  whose DEFLATE output is smallest. `Adaptive` minimises a *proxy* for
  compressed size (signed-byte absolute sum); `Brute` measures the real
  compressed size, so its output is always at least as small as
  `Adaptive` and never larger than any `Fixed` choice (verified by the
  new size-optimality tests). It is the slowest strategy (six full-image
  deflate passes) and is opt-in. Wired through all four encode paths —
  the non-interlaced ≥ 8-bit path, the non-interlaced sub-byte path, the
  Adam7 ≥ 8-bit path, and the Adam7 sub-byte path — by factoring the
  per-row/per-pass filter loop out of each `deflate_encode_pixels*`
  function into a strategy-parametric stream builder, then dispatching to
  a shared `brute_compress` compare loop over
  `FilterStrategy::BRUTE_CANDIDATES`. The sub-byte per-sample bit-depth
  validation (`v > (1 << bit_depth) - 1`) runs exactly once before the
  six filter trials, so an over-range sample is still a single clean
  encode error, not a panic or six errors. Registry-side the `filter`
  option gains a `brute` value (case-insensitive); the rejection message
  now lists it. 4 new tests (3 in `tests/filter_strategy.rs` covering the
  size-optimality property + bit-exact round-trip on the non-interlaced,
  Adam7, and sub-byte paths; 1 in `registry.rs` covering `filter=brute`
  parsing + the updated unknown-value error). Default-options and
  `Adaptive` / `Fixed` callers are byte-for-byte unchanged.

- Unrecognised-ancillary-chunk preservation for the PNG *editor*
  round-trip (W3C PNG3 §14.2). `parse_metadata` now captures any
  ancillary chunk type the codec does not parse into a new
  `PngMetadata::unknowns: Vec<UnknownChunk>`, recording the chunk's
  4-byte type, payload bytes, and an `after_idat` flag (which side of the
  `IDAT` run it sat on). The encoder replays each captured chunk on the
  same side of `IDAT` — §14.2's one positional rule for the editor case.
  `UnknownChunk::is_safe_to_copy()` / `is_private()` surface the §5.4
  property bits. An unrecognised *critical* chunk is now a hard decode
  error on both `parse_metadata` and `decode_png` (§5.4 / §14.2:
  decoders/editors must terminate rather than silently produce a
  possibly-wrong image); a §13.1-malformed name (non-letter byte) is
  dropped rather than captured. New `tests/unknown_chunk_preservation.rs`
  (9 cases) covers before/after-IDAT capture, round-trip side
  preservation, critical rejection on both decode paths, malformed-name
  dropping, and file-order preservation. The `metadata_chunk_splice`
  fuzz target's splice set gains `prVt` / `prVT` / `PrIv` / `pH1s` so the
  budget reaches the new unknown-chunk paths.

- `decode_png_over_background` — decode a PNG and composite it over a
  solid background, returning an opaque 8-bit `RgbaBitmap` (the §13.15 /
  §13.16 "display the image against a background" path). Decoding runs as
  `decode_png_to_rgba`, then every pixel's straight alpha is composited
  over the background in **linear light** (§13.16 "should be performed
  with intensity samples, not gamma-encoded samples") via
  `composite_over_background`. Background source precedence (§13.15):
  caller `override_bg` > the datastream's `bKGD` chunk (resolved through
  `Bkgd::resolve_rgb8`) > `DEFAULT_BACKGROUND_GREY` (the §13.15
  medium-grey `153`). New public const `DEFAULT_BACKGROUND_GREY`. A
  6-test integration suite (`tests/bkgd_compositing.rs`) covers the
  default-grey fallback, override precedence, RGB-chunk half-alpha blend,
  the indexed `tRNS`/`bKGD`-index transparent-entry path, the opaque
  no-op, and the packed-opaque-output invariant. The new entry point is
  also driven by the `decode` fuzz target (chunk-resolution + override
  arms).
- `Bkgd::resolve_rgb8` — resolve a `bKGD` chunk into a concrete 8-bit
  sRGB background colour `[R, G, B]`, the §13.15 form a viewer needs to
  fill transparent pixels and screen space. Grayscale and RGB samples are
  rescaled from the IHDR `bit_depth` to 8 bits with the §13.12 linear
  equation `floor(input * 255 / (2^bit_depth - 1) + 0.5)` (sub-byte grey
  `15`@4-bit → `255`, not `15`; 16-bit `0x8000` → `128` rather than a
  low-byte discard) and grey replicated into R = G = B; a `Palette` index
  selects an `R G B` triple from the `PLTE` body (missing / too-short
  palette or an out-of-range index is an error). 8 unit tests.
- sRGB linear-light conversion (`srgb` module) — the IEC 61966-2-1 sRGB
  electro-optical transfer function and its exact inverse, referenced by
  W3C PNG 3rd Edition / ISO 15948 §11.3.2 for the sRGB-default colour
  space and §13 as the prerequisite for correct compositing. Driven by
  three committed bit-exact numeric tables (`png_sRGB_table` /
  `png_sRGB_base` / `png_sRGB_delta` under `docs/image/png/tables/`):
  `srgb_to_linear8(u8) → u16` (8-bit sRGB → 16-bit Q16 linear, one
  lookup), `srgb_from_linear(u32) → u8` (8-bit-scaled linear → sRGB byte
  via base/delta, exact inverse for all 256 values), `srgb_to_scaled_linear8`,
  `linearize_rgba` (alpha passed through linearly per §13.16), and
  `composite_over_background` performing source-over alpha compositing in
  linear light (a 50%-white pixel over black re-encodes to ~188 sRGB, not
  the gamma-space 128). 8 unit tests + a 4-test integration suite
  (`tests/srgb_compositing.rs`) round-trip an `sRGB`-chunked PNG through
  the decoder and composite it.

- region-aware APNG encoder (W3C PNG 3rd Edition §11.3.6 / §4.9) — new
  `encode_apng_frames` / `encode_apng_frames_with_options` plus the
  `ApngFrameSpec` struct and `ApngBlend` / `ApngDisposal` re-exports.
  Where the existing `encode_apng` paints every frame full-canvas with
  `Disposal::None` / `Blend::Source` and one shared delay, the new
  entry points take a `&[ApngFrameSpec]` where each frame carries its
  own sub-canvas region (`x_offset` / `y_offset` + a smaller frame
  extent that becomes the `fcTL` width/height), its own `delay_num` /
  `delay_den` rational duration, and its own
  `Disposal::{None,Background,Previous}` / `Blend::{Source,Over}`
  operators. An optional separate full-canvas default (still) image is
  written into the `IDAT` before the first `fcTL` and excluded from
  `acTL.num_frames`; with no separate default the first frame's
  full-canvas pixels become the `IDAT` *and* the first animation frame
  (`fcTL` precedes `IDAT`, the `first_frame_is_default` path). Frame
  regions are policed against §11.3.6.1 (non-zero extent,
  `x_offset + width ≤ canvas_width`, `y_offset + height ≤
  canvas_height`) before any compression work; the first `fcTL` carries
  sequence number 0 with every subsequent `fcTL` / `fdAT` sequence
  number contiguous-ascending (§4.9.2); each frame's sub-region is
  compressed against a synthetic per-frame IHDR (Adam7 interlace
  included). 9 round-trip tests (`tests/apng_region_encode.rs`) encode
  hand-built animations and decode them back through the crate's own
  compositor, covering the separate-default-image case, partial-region
  frames, `Background` disposal clearing, `Over` alpha blending,
  rational-delay preservation, and the geometry / format rejection
  paths. A new `apng_region_encode` fuzz target drives the encoder
  directly with fuzz-derived regions / offsets / delays / operators
  (215k+ executions, zero crashes) and asserts encode→decode frame-count
  consistency.
- decoder gamma handling (W3C PNG3 §13.13 / RFC 2083 §10.5) — opt-in
  colour transform that undoes a file's `gAMA`-encoded samples and
  re-applies a target display's gamma. New `gamma` module exposes
  `GammaParams { file_gamma, display_exponent, user_exponent }` with the
  spec's merged decoding exponent `user_exponent / (file_gamma *
  display_exponent)`, a 256-entry 8-bit correction LUT
  (`GammaParams::build_lut`, `floor((s/255)^e * 255 + 0.5)`), and
  in-place `RgbaBitmap` appliers (`apply_to_rgba` / `apply_gama_to_rgba`).
  Defaults follow the spec: `display_exponent = 2.2` ("A display exponent
  of 2.2 should be used unless detailed calibration measurements are
  available", §13.13), `user_exponent = 1.0`, and `file_gamma = 1/2.2`
  for the unknown-gamma case. Alpha is never gamma-corrected ("alpha is
  always represented linearly", §13.16) — only R/G/B bytes pass through
  the LUT. A zero `gAMA` is treated as "no usable file gamma" and ignored
  (§13.13 "Decoders should ignore it"), as are non-positive
  display/file-gamma factors. The codec proper still round-trips the raw
  `gAMA` integer verbatim; this is a separate caller-invoked stage. 10
  unit tests cover identity exponents, endpoint fixing (0→0, 255→255),
  the spec rounding, alpha preservation, the darken/lighten user-exponent
  behaviour, and the zero/degenerate guards.
- indexed-image palette gamma correction (W3C PNG3 §13.13) — the spec's
  explicit "one-time correction of the palette is sufficient"
  optimisation for colour type 3. `apply_to_palette` /
  `apply_gama_to_palette` run the same `build_lut()` table over a `Pal8`
  image's `PngImage::palette` `PLTE` `R/G/B` triples once (rather than
  gamma-correcting every output pixel); `plte_len` bounds the `PLTE`
  portion and any `tRNS` alpha tail at/after that offset is left
  untouched (§13.16). A malformed `plte_len` (not a multiple of 3, or
  past the buffer) is clamped to the largest whole-triple prefix that
  fits. 5 unit tests cover LUT parity with the full-colour path, the
  `tRNS` alpha-tail preservation, the clamp, and the zero-`gAMA` /
  identity-exponent no-ops.
- 16-bit decoder gamma correction (W3C PNG3 §13.13) — the §13.13 transform
  is bit-depth-general (`sample = integer_sample / (2^sampledepth - 1.0)`;
  `framebuf_sample = floor(display_input × MAX_FRAMEBUF_SAMPLE + 0.5)`,
  "MAX_FRAMEBUF_SAMPLE … 255 for 8-bit, 31 for 5-bit, etc"), so the 8-bit
  LUT is the `MAX = 255` specialisation and the new
  `GammaParams::build_lut16` is the `MAX = 65535` one — a 65536-entry
  `u16` table (`floor((s/65535)^e × 65535 + 0.5)`), heap-boxed (128 KiB)
  so it never materialises on the stack. `apply_to_png16` /
  `apply_gama_to_png16` run it across the little-endian colour samples of
  a `PngImage` in the three 16-bit layouts (`Gray16Le` = 1 colour sample,
  `Rgb48Le` = 3, `Rgba64Le` = 3 + a §13.16-linear alpha sample left
  untouched). The same merged decoding exponent drives both widths, so the
  endpoints stay pinned (`0 → 0`, `65535 → 65535`). Non-16-bit formats
  (`Gray8` / `Rgb24` / `Pal8` / `Ya8` / `Rgba`) are a no-op `false` (the
  8-bit appliers own those widths); a `stride` wider than `width × bpp`
  corrects only the live samples and skips trailing padding. Re-exported
  as `apply_gamma_to_png16` / `apply_gama_to_png16`. 10 unit tests cover
  LUT16 endpoints / identity, the spec rounding, 8-bit/16-bit endpoint
  parity, per-channel correction on all three layouts, alpha preservation
  on `Rgba64Le`, the non-16-bit rejection, wider-stride padding
  preservation, and the zero-`gAMA` / non-positive-factor no-ops.

### Changed

- The chunk CRC-32 (`filter::crc32`, RFC 2083 §5.5) now uses the
  slice-by-16 algorithm: sixteen input bytes are consumed per iteration
  through sixteen independent lookup tables (derived from the base
  `0xEDB88320`-reflected table) and combined with XOR, which exposes far
  more instruction-level parallelism than the byte-at-a-time recurrence.
  Output is bit-identical to the previous byte-at-a-time table loop — a
  new `crc_slice_matches_bitwise_across_lengths` test verifies equality
  against the bit-serial reference `crc32_loop` at every length from 0 to
  200 (crossing several 16-byte block boundaries and every remainder
  size), plus an all-`0x00` / all-`0xFF` degenerate-input check. The CRC
  runs over every chunk's type + data on both decode (validation) and
  encode (emission), so on an IDAT-heavy image it is an O(file-size)
  cost. Measured throughput on the new `crc` bench: ≈5.8× on 1 MiB
  buffers (≈0.5 → ≈2.9 GiB/s) and ≈6× on 64 B / 1 KiB inputs. Buffers
  below one 16-byte block fall back to the classic single-byte loop.

- `chunk::write_chunk` now computes each chunk's CRC incrementally
  (`filter::crc32_update` / `CRC32_INIT`) over the type slice then the
  data slice, rather than concatenating `type ++ data` into a throwaway
  `Vec` first. This removes one heap allocation + copy per chunk emitted.
  The `chunk_crc` bench scenario measures the concat-vs-incremental gap at
  ≈42% (13 B chunk) / ≈26% (256 B) — larger the smaller the chunk, since
  the eliminated cost is the fixed allocation. Output is byte-identical
  (every encode→decode roundtrip test re-validates the emitted CRC on the
  decode side); a `crc_incremental_matches_contiguous` unit test asserts
  `crc32_update(crc32_update(INIT, a), b) ^ 0xFFFF_FFFF == crc32(a ++ b)`
  across split points spanning several block boundaries.

- New `crc` criterion bench (`benches/crc.rs`) drives `crc32` over
  8 B … 1 MiB buffers so the CRC inner loop can be A/B-ed in isolation
  from the surrounding chunk walk and DEFLATE cost, plus a `chunk_crc`
  scenario comparing the concat and incremental CRC shapes.

### Other

- fuzz: `metadata_chunk_splice` target — build a valid 8x8 base PNG
  (grayscale / RGB / palette) with the standalone encoder, then splice
  1..=8 fuzz-derived ancillary chunks (type drawn from the
  `parse_metadata` dispatch set: `sBIT pHYs tIME bKGD hIST tRNS eXIf sRGB
  cICP gAMA cHRM mDCV cLLI sPLT tEXt zTXt iCCP iTXt`, payload
  fuzz-controlled) immediately before `IEND` with a correct length prefix
  + CRC32. Funnels the mutation budget *inside* the per-chunk `::parse`
  routines — keyword / `NUL` splitting, the compression-method byte, the
  zlib inflate of the `zTXt` / `iTXt` / `iCCP` bodies, `sPLT` entry
  strides, the `eXIf` TIFF probe, and `bKGD` / `hIST` PLTE-index bounds —
  that the raw-bytes `decode` target rarely reaches past the signature /
  framing / CRC gate. Drives `parse_metadata` + `decode_png` +
  `decode_png_to_rgba`; asserts liveness only (no panic / abort / OOB /
  OOM on any spliced input). 866k runs clean at ~7.2k exec/s
- enforce the APNG shared `fcTL`/`fdAT` sequence-number rules (W3C PNG3
  §4.9.2): the first `fcTL` must carry sequence number 0, and every
  subsequent `fcTL`/`fdAT` must be contiguous-ascending with no gaps or
  duplicates ("Decoders shall treat out-of-order APNG chunks as an
  error", §4.9.1); also reject `acTL.num_frames == 0` (§4.9: "0 is not a
  valid value"). Applied on both the standalone `parse_apng` / `decode_apng`
  path and the demuxer frame-splitter; `num_frames` *mismatch* with the
  fcTL count stays advisory as before
- caller-selectable IDAT/fdAT DEFLATE compression level (1..=9) via
  `PngEncoderOptions::compression_level` and the registry
  `compression_level` option; `None`/`0` keeps the historical level 6
  (RFC 2083 §5 fixes only the deflate/inflate *method*, not the level)
- gate IHDR field validity at the wire-decode boundary (W3C PNG3 §11.2.1):
  reject zero width/height, non-Table-12 colour-type/bit-depth pairs, and
  unknown compression/filter/interlace methods

### Fixed

- `depth` sample-scaling primitives (`scale_up_zero_fill`,
  `scale_up_bit_replication`, `recover_sbit`) no longer panic with a
  shift-left/right overflow when handed a bit-width argument wider than a
  PNG sample. A legal PNG sample depth is at most 16 bits (RFC 2083
  §11.2.2 — "the allowed bit depths are 1, 2, 4, 8, and 16"), so the
  width arguments now saturate to 16 — the widest legal depth and the
  `u16` sample width — keeping every shift inside the type width for any
  width value. Found by the `decode` fuzz target, which exercises the
  primitives with arbitrary width bytes (a decoder-DoS: a 13→80-bit
  "scale" drove a `<< 67` over the `u16` width). Regression-pinned with
  the crash vector plus a full-width `0..=255` sweep of all three
  functions.

## [0.1.8](https://github.com/OxideAV/oxideav-png/compare/v0.1.7...v0.1.8) - 2026-06-12

### Other

- migrate DEFLATE/zlib from miniz_oxide to compcol
- police fcTL frame region against IHDR canvas (W3C PNG3 §11.3.6.1)
- typed ColourType primitive for the IHDR colour-type byte
- typed ChunkType accessor for W3C PNG3 §5.4 property bits
- drop release-plz.toml — use release-plz defaults across the workspace
- caller-selectable per-row filter strategy (W3C PNG3 §12.7)
- Adam7 interlaced sub-byte encode for ct=0 / ct=3 (depth 1/2/4)
- filter_roundtrip target — direct per-row §6.2..§6.6 reconstruction
- sub-byte (1/2/4-bit) encode for colour type 0 / 3
- scrub bait phrase from CRC-32 comment (cite RFC 2083 Annex D directly)
- tRNS round-trip for ct=0 / ct=2 / ct=3 via PngMetadata::trns
- round-trip the mDCV + cLLI HDR static-metadata chunks
- round-trip the iCCP + iTXt remaining-gap ancillary chunks
- round-trip the zTXt compressed-textual-data chunk
- parametric APNG frame-scan decode-loop throughput target (r196)

### Changed

- Replaced `miniz_oxide` with `compcol` (the workspace-wide pure-Rust
  compression collection, `zlib` feature only) as the DEFLATE/zlib
  (RFC 1950/1951) provider for IDAT / fdAT pixel streams and the
  `zTXt` / `iTXt` / `iCCP` chunk bodies. The crate's whole compression
  surface now goes through two thin one-shot wrappers in a new private
  `zlibvec` module (`compress_to_vec_zlib(data, level)` /
  `decompress_to_vec_zlib(data)`), so the dependency choice is a
  single-file concern. Decode output is byte-identical (verified
  old-vs-new over an externally generated corpus covering gray 1/4/8/
  16-bit, indexed, RGB/RGBA 8/16-bit, and Adam7-interlaced inputs);
  encoded files carry different compressed bytes (different deflate
  implementation, still level 6 — the zlib default — with the same
  CMF/FLG `0x78` framing) but self-roundtrip bit-exactly and validate
  externally (CRC + RFC 1950 stream incl. Adler-32, plus third-party
  decoder pixel-match on plain and interlaced output). Compressed
  output measures ~0.6 % larger at level 6 on a 1080p plasma frame.

### Added

- `encode_options` cargo-fuzz target exercising
  `encode_png_image_with_options` over the option matrix the existing
  `encode_decode_roundtrip` target (which only ever uses
  `PngEncoderOptions::default()`) never reaches: Adam7 interlace (both
  the >=8-bit and the sub-byte 1/2/4-bit pass layouts), caller-supplied
  sub-byte `bit_depth` packing — including the rejection arms (depth on
  a non-Gray8 / non-Pal8 source, `bit_depth = 16`, non-power-of-two
  depths), every `FilterStrategy` variant (Adaptive plus `Fixed` ×5),
  and the ancillary-metadata emission path (`tEXt` / `pHYs` / `tIME` /
  `gAMA`). Accepted output is decoded through `decode_png` +
  `decode_png_to_rgba`; the target asserts liveness of the
  option-bearing encode path and decode-liveness + dimension
  preservation on its bytes. Cleared a 180 s / ~557 k-exec local run
  with no panic / abort / overflow.
- Typed `ColourType` primitive wrapping the IHDR colour-type byte
  (W3C PNG3 §11.2.1 "Color type is a single-byte integer") with the
  §6.1 / Table 9 named encoding: `Greyscale` (0), `Truecolor` (2),
  `IndexedColor` (3), `GreyscaleAlpha` (4), `TruecolorAlpha` (6).
  `ColourType::from_byte` rejects every value outside that set so a
  malformed IHDR cannot slip an undefined combination (1 = palette
  without truecolor, 5 / 7 = palette + alpha) past the typed gate.
  The §6.1 component bits — `1` palette used, `2` truecolor used,
  `4` alpha used — are surfaced as `palette_used` / `truecolor_used`
  / `alpha_used` `const fn` predicates so callers do not re-derive
  the bit math at every branch. `channels` returns 1 / 3 / 1 / 2 / 4
  per §4.5 pixel layouts and `requires_plte` flags the colour-type-3
  row of Table 12 where a `PLTE` chunk is mandatory.
  `allows_bit_depth` decodes W3C PNG3 §11.2.1 Table 12 ("Allowed
  combinations of color type and bit depth") in one place — greyscale
  accepts 1/2/4/8/16, indexed 1/2/4/8 (no 16-bit), truecolor /
  greyscale-with-alpha / truecolor-with-alpha 8 and 16 only.
  `Ihdr::colour_type_typed()` lifts the raw `u8` field into the
  typed enum without breaking the existing `colour_type: u8` field;
  `Ihdr::is_allowed_combination()` returns the Table 12 verdict for
  the parsed (colour_type, bit_depth) pair. `Ihdr::channels()` was
  rewired through the typed primitive so the channel-count math
  lives behind a single typed accessor. Seven unit tests cross-
  check the typed primitive against the worked entries in §6.1 /
  Table 9 (every named row + every undefined byte rejected), the
  §6.1 component-bit decomposition (palette / truecolor / alpha
  bits set on exactly the expected variants), §4.5 channel counts
  (1, 3, 1, 2, 4 across the five rows), Table 12 acceptance for
  each colour type's allowed bit depths, and the indexed-only
  `requires_plte` rider. Re-exported from the crate root as
  `oxideav_png::ColourType`. Pure typed-primitive addition; no
  decode / encode behavioural change.

- Typed `ChunkType` accessor exposing the W3C PNG 3rd Edition §5.4
  ("Chunk naming conventions") property bits — `is_ancillary`,
  `is_critical`, `is_private`, `is_public`, `is_reserved_bit_set`,
  `is_safe_to_copy`, `is_unsafe_to_copy` — all `const fn` for use in
  compile-time tables. Wraps the existing four-byte `chunk_type`
  `[u8; 4]` so the bit-5 (value `0x20`) property-bit decoding lives in
  one place instead of being re-derived at every call site. Backed by
  a `ChunkRef::type_code()` bridge so callers that hold a borrowed
  chunk can drop straight into the typed accessor without copying the
  four bytes through a local. Also exposes `is_well_formed_name()`
  which enforces the §13.1 "type names shall consist of letters"
  constraint (ASCII A..Z / a..z only — digits, punctuation, and
  control bytes all rejected), and `as_str()` which mirrors the
  `ChunkRef::type_str` `"????"` fallback for non-letter bytes.
  `From<[u8; 4]>` and `Into<[u8; 4]>` round-trip the wrapped name.
  Eleven unit tests cross-check the property bits against the §5.4
  worked example (`cHNk` → ancillary, public, reserved-bit-clear,
  safe-to-copy), the four critical chunks (`IHDR` / `PLTE` / `IDAT` /
  `IEND` all uppercase first letter), every §11.3 ancillary chunk
  the codec round-trips, the §11.3.2 colour-space chunks plus `tIME`
  carrying the unsafe-to-copy bit set, the §11.3.6 APNG chunks
  (`acTL` / `fcTL` / `fdAT`) reading as private (their second letter
  is lowercase from the original Mozilla minting and §5.4's "property
  bits are an inherent part of the chunk type" rule freezes that),
  and the reserved-bit / well-formedness rejection of synthesised
  ill-formed names (digits, underscores, high-bit bytes). Pure
  accessor — no parsing or chunk-stream behaviour changes, additive
  to the existing `chunk` module surface. Re-exported from the crate
  root as `oxideav_png::ChunkType` so consumers don't need to import
  through `chunk::`.

- Encoder filter-selection strategy (W3C PNG3 §12.7). New
  `PngEncoderOptions::filter_strategy: FilterStrategy` field plumbed
  through every encode path — non-interlaced ≥ 8-bit, Adam7 ≥ 8-bit,
  and Adam7 sub-byte (and both the standalone `encode_png_image_with_
  options` and `encode_apng_with_options` entry points). Two variants:
  `Adaptive` (the default — keeps the long-standing per-row §12.8
  min-sum-abs-delta heuristic across all five filter types) and
  `Fixed(FilterType)` which pins one filter type for every row and
  skips the heuristic trial. §12.7's spec mapping is preserved as a
  doc reference: `Fixed(Paeth)` is most likely the best fixed choice
  on truecolour / grayscale, `Fixed(None)` is recommended for indexed
  (colour type 3) and bit depths below 8. Registry-side schema gains
  a `filter` string option that accepts `adaptive` / `none` / `sub` /
  `up` / `average` / `paeth` (case-insensitive); the empty string maps
  to `adaptive` for back-compat with callers that bind the field but
  leave it empty. Default-options encodes produce the same bytes as
  pre-r245 so callers that never touch the new field see no change.

- Adam7 interlaced sub-byte encode. `PngEncoderOptions::interlace =
  true` combined with `bit_depth = Some(1 | 2 | 4)` is now supported
  on colour type 0 (grayscale) and colour type 3 (indexed) sources.
  Each of the seven Adam7 passes is gathered into its own
  `pw × ph` sub-image, packed MSB-first into `ceil(pw * bit_depth /
  8)` wire row bytes per RFC 2083 §2.6 ("The data within each pass is
  laid out as though it were a complete image of the appropriate
  dimensions … each such scanline is padded as needed to fill an
  integral number of bytes"), then filtered with the per-row min-sum-
  abs heuristic (§12.8) against a zero prior row at the top of each
  pass (§6.3 "the entire prior scanline must be treated as being
  zeroes for the first scanline … of a pass of an interlaced image").
  Empty passes (the §2.6 caution for fewer-than-five-columns / rows
  inputs) emit no filter-type bytes. Available on both the standalone
  PNG encoder (`encode_png_image_with_options`) and APNG output
  (`encode_apng_with_options`). Source sample range remains validated
  against `(1 << bit_depth) - 1` per pixel.

### Removed

- The "Adam7 + sub-byte not implemented" rejection on
  `encode_png_image_with_options` and `encode_apng_with_options`.

### Added (existing entries)

- New `filter_roundtrip` fuzz target driving `filter_row` +
  `unfilter_row` directly with fuzz-derived `(FilterType, bpp,
  row_size, prev_row, row)` tuples. Bypasses the chunk-CRC / IDAT-
  inflate / IHDR-shape gates so the mutation budget lands inside the
  RFC 2083 §6.2..§6.6 reconstruction arithmetic — all five filter
  types, every `bpp` ∈ 1..=8 (the full range
  `Ihdr::bpp_for_filter` emits), row sizes up to 2 KB, and arbitrary
  prior-row bytes. Asserts two properties: (1) liveness on equal-
  length slices — the only documented `Err` path is a row / prev_row
  length mismatch, impossible by construction — and (2) the §6.1
  reversibility property `unfilter(filter(row)) == row` for every
  shape sampled. Counterpart to the existing `decode` target, which
  reaches `unfilter_row` only after the framing gates have absorbed
  most of the mutation budget; the new target widens filter-path
  coverage without re-paying the CRC + inflate cost on every
  iteration. Six fuzz targets total now under `fuzz/fuzz_targets/`.
- Sub-byte encode for colour type 0 (grayscale) and colour type 3
  (indexed) at bit depths 1, 2, and 4. Opt-in via the new
  `PngEncoderOptions::bit_depth: Option<u8>` field (also reachable
  through the registry-side `CodecParameters::options` schema as a
  `u32` named `"bit_depth"`, with `0` standing for "leave native"). On
  `Gray8` and `Pal8` sources only — the RFC 2083 §11.2.2 allowed-
  combinations table forbids sub-byte depths on colour types 2 / 4 / 6,
  so any other source `PngPixelFormat` paired with a sub-byte option
  is rejected as an encode error. Each source byte is treated as a
  pre-quantized sample value or palette index in
  `0..=(1 << bit_depth) - 1`; an over-range sample is rejected ahead of
  the wire so the encoder cannot emit a payload whose high bits would
  spill into a neighbouring pixel after the bit-pack. Packing follows
  PNG §2.3 / W3C PNG3 §11.1.2: pixels lie left-to-right with the
  leftmost pixel in the high-order bits of each byte, the rightmost in
  the low-order bits. Rows whose pixel count is not a multiple of
  `8 / bit_depth` (the spec's "Scanlines always begin on byte
  boundaries" rule) get the trailing byte's low-order positions
  zero-padded for deterministic output; §2.3 marks these padding bits
  unspecified. The on-wire row count is `ceil(width * bit_depth / 8)`
  per the spec; the §6 filters operate on the packed bytes (`bpp = 1`
  per the existing `Ihdr::bpp_for_filter` rule for sub-byte depths,
  matching the decoder's reconstruction path). APNG sub-byte encode
  rides the same path — the IHDR is fixed across the whole APNG, so a
  single `bit_depth` covers every frame.
  Closes the long-standing "Not preserved: sub-byte encode (decode
  only — encoder always writes 8/16-bit)" line in the crate README.
  Adam7 interlaced sub-byte encode (`interlace = true` paired with a
  sub-byte `bit_depth`) is rejected with a clear error for now — each
  pass would need its own sub-byte pack, deferred to a follow-up round.
  Non-interlaced sub-byte and Adam7-with-`bit_depth: None` encode are
  both supported, including the round-trip through the standalone
  `decode_png` path (1-bit gray ×255, 2-bit ×85, 4-bit ×17 §13.12
  scale-up on the decode side). 23 new integration tests in
  `tests/subbyte_encode.rs` cover the gray + indexed round-trip at
  every depth (multiple-of-byte and odd widths each), the IHDR
  bit-depth field placement, the MSB-first packing on a known 8-pixel
  source, the four negative cases (RGB / RGBA source rejection;
  over-range sample rejection; bit_depth = `0/3/5/6/7/9/16/32`
  rejection; interlace + sub-byte rejection), the `bit_depth = Some(8)`
  no-op behaviour for `Gray8` / `Pal8`, and an APNG sub-byte 2-frame
  round-trip. The registry-side `CodecOptionsStruct` schema grows a
  second `OptionField` so framework-side callers can request sub-byte
  encode through the same string-typed `CodecParameters::options` map
  the rest of the codec set uses.

- `tRNS` (simple transparency, RFC 2083 §4.2.9 / W3C PNG3 §11.3.1.1)
  round-trip via `PngMetadata::trns`. Closes the long-standing
  "Not preserved: `tRNS` chunk emission for ct=0 / ct=2" line in the
  crate README. Surfaced as `metadata::Trns`, a three-variant enum
  whose discriminant matches the IHDR colour type — `Grayscale(u16)`
  for ct=0 (2-byte BE keyed gray sample, bounds-checked against
  `(1<<bit_depth)-1`), `Rgb(u16, u16, u16)` for ct=2 (6-byte BE keyed
  RGB triple, same per-channel bound), and `Palette(Vec<u8>)` for
  ct=3 (1..=PLTE-entry-count alpha tail; the spec's "missing trailing
  entries are opaque" rule from §4.2.9 is preserved by reading the
  vector verbatim and letting the existing decode-side promotion
  default uncovered indices to 255). Colour types 4 and 6 are
  rejected on parse — "tRNS is prohibited for color types 4 and 6,
  since a full alpha channel is already present" (§4.2.9 final
  paragraph). The encoder gains a `resolve_trns_bytes` helper that
  reconciles the new metadata path against the long-standing
  `image.palette = PLTE || tRNS` tail (Pal8 only); supplying both is
  an explicit "duplicate tRNS chunk would be emitted" encode error
  per §5.6 Table 1 "Multiple OK? No". Variant-vs-IHDR-colour-type
  mismatch (e.g. `Trns::Rgb` on a Gray8 image) is also an explicit
  encode error so a malformed payload cannot reach the wire. The
  chunk lands "After PLTE; before IDAT" per the same table — the
  encoder writes it in the existing PLTE/tRNS slot for both static
  PNG and APNG paths. The §4.2.9 "compare both bytes of a 16-bit
  sample" rule (a 16-bit gray of `0x0001` keyed transparent must NOT
  flag `0x0002` as transparent too) is preserved by the existing
  `png_image_to_rgba` 16-bit comparison path; a fresh integration
  test pins the round-trip of a `Trns::Grayscale(0x0001)` value
  through `Gray16Le`. 16 new unit tests in `metadata.rs` (variant
  round-trip at 8/16-bit, wrong-length rejection, bit-depth-cap
  rejection, ct=4/6 prohibition, ct=3 shorter-than-PLTE acceptance,
  ct=3 longer-than-PLTE rejection, missing-PLTE rejection, the
  `matches_colour_type` discriminator) plus 9 new integration tests
  in `metadata_roundtrip.rs` (ct=0/ct=2/ct=3 encoder round-trip,
  Gray16Le both-bytes preservation, palette-path-vs-metadata-path
  equivalence, dual-source duplicate rejection, variant/IHDR
  mismatch rejection, sample-beyond-bit-depth rejection,
  PLTE→tRNS→IDAT ordering, duplicate-chunk rejection via byte splice,
  and ct=6 prohibition rejection via byte splice).

- `mDCV` (Mastering Display Color Volume, W3C PNG3 §11.3.2.7) and
  `cLLI` (Content Light Level Information, W3C PNG3 §11.3.2.8)
  HDR static-metadata round-trip. Surfaced as `metadata::Mdcv`
  (three primary chromaticities, the white-point chromaticity, plus
  `max_luminance` / `min_luminance`) and `metadata::Clli`
  (`max_content_light_level` / `max_frame_average_light_level`), held
  by `PngMetadata::mdcv: Option<Mdcv>` and `PngMetadata::clli:
  Option<Clli>`. Both chunks are short fixed-layout payloads (24 bytes
  for `mDCV` per §11.3.2.7 Table 19; 8 bytes for `cLLI` per §11.3.2.8
  Table 20); the codec stores the "stored integer" big-endian samples
  verbatim so a round-trip is byte-exact (chromaticities × 50000,
  luminances × 10000), and convenience accessors re-divide for
  callers that want floats. Single-instance only — duplicate `mDCV` /
  `cLLI` is rejected on parse per §5.6 Table 1 "Multiple OK? No".
  Both chunks must precede `PLTE` and `IDAT` per the same table; the
  encoder emits them after the §4.3-ranked colour chunks (cICP →
  iCCP → sBIT → sRGB → gAMA → cHRM → mDCV → cLLI) so the basic
  colour-space signal leads the file and the HDR supplemental
  colour-volume metadata trails — pairing naturally with `cICP` for
  HDR10 streams (BT.2100 primaries + PQ transfer + full-range mDCV +
  cLLI). A zero in either `cLLI` field is the spec's "unknown / not
  currently calculable" sentinel (§11.3.2.8): preserved verbatim so a
  live APNG encoder can emit a placeholder and rewrite the value when
  the stream ends. 8 new unit tests + 11 new integration tests cover
  round-trip on the §11.3.2.7 BT.2100 + Display P3 worked examples
  (Examples 5-9 hex bytes), the §11.3.2.8 1000/250 cd/m² HDR10 case
  (Examples 13-14), all-zero placeholder preservation,
  wrong-length rejection, duplicate-chunk rejection, ordering-rule
  enforcement (mDCV/cLLI precede PLTE + IDAT and trail the §4.3
  colour chunks), and a combined HDR10 cICP + mDCV + cLLI
  round-trip. Closes the "Not preserved" README entry for both
  chunks.

- `iCCP` (embedded ICC profile, W3C PNG3 §11.3.2.3) round-trip.
  Surfaced as `metadata::Iccp` (`pub name`, `pub profile: Vec<u8>`)
  and held by `PngMetadata::iccp: Option<Iccp>`. The on-wire payload
  is a 1-79-byte Latin-1 profile name + `NUL` separator + 1-byte
  compression method (only `0` = deflate defined per §11.3.2.3 "The
  only compression method defined in this specification is method 0";
  the codec rejects any other value) + zlib-compressed profile bytes.
  The decoder reuses the shared keyword validator for the profile
  name, inflates the body via `miniz_oxide`, and surfaces the
  decompressed profile as an opaque `Vec<u8>` (PNG cites ICC.1 /
  ISO 15076-1 for the internal structure and the codec does not
  interpret it). The encoder re-validates the name and deflates the
  profile at the project's default level (6). Single-instance only —
  duplicate `iCCP` is rejected on parse per §5.6 Table 1 "Multiple
  OK? No". Emitted before `PLTE` and `IDAT` in §4.3 Color-Chunk-
  Priority order, between `cICP` (rank 1) and `sRGB` (rank 3). 8 new
  unit + 5 integration tests cover round-trip, empty-profile,
  unknown-method rejection, corrupted-zlib rejection, missing-NUL
  rejection, missing-method-byte rejection, invalid-name rejection,
  large-payload compression (4 KB run-of-one → <200 wire bytes),
  duplicate rejection on parse, and chunk-precedes-PLTE/IDAT
  ordering. Closes the README "Not preserved" entry for `iCCP`.

- `iTXt` (international textual data, W3C PNG3 §11.3.3.4) round-trip.
  Surfaced as `metadata::Itxt` (`pub keyword`, `pub compressed`,
  `pub language_tag`, `pub translated_keyword`, `pub text`) and held
  by `PngMetadata::itxts: Vec<Itxt>`. The UTF-8 successor to `tEXt`
  pairs a Latin-1 keyword with a language-tagged UTF-8 text body,
  optionally zlib-compressed. The on-wire payload is `keyword || NUL
  || compression_flag (0/1) || compression_method (1 B, only 0 =
  deflate defined when flag=1, ignored when flag=0) || language_tag
  || NUL || translated_keyword || NUL || text` per §11.3.3.4. The
  decoder reuses the shared keyword validator, accepts any method
  byte when the flag is `0` (per "decoders shall ignore it"),
  validates UTF-8 round-tripping of the translated keyword + text,
  enforces the no-`NUL`-in-text rule on the decompressed body, and
  validates the language tag against the ASCII subset of BCP47 (the
  IANA subtag-registry constraint is encoder-side per the spec and
  offline-only at the project level). The encoder validates the
  keyword, the language tag's ASCII bytes, and the no-`NUL` rule on
  the translated keyword + text, then deflates the text body when
  `compressed = true`. `iTXt` is the third metadata chunk PNG
  explicitly permits to repeat with identical keywords (§11.3.3.4
  inherits §4.2.7 ¶3); file order is preserved on decode and
  replayed on encode. Emitted before `IDAT` alongside `tEXt` /
  `zTXt`; the encoder writes them after `zTXt` so the Latin-1
  chunks lead the internationalised UTF-8 chunks in the stream. 16
  new unit + 9 integration tests cover uncompressed / compressed
  round-trip, UTF-8 translated keyword + text (Japanese, French),
  empty-language-and-translated-keyword, multi-instance + identical-
  keyword, large-payload compression, unknown-flag rejection,
  unknown-method rejection when compressed, method-byte ignored when
  uncompressed, missing-keyword-NUL / missing-language-NUL /
  missing-translated-keyword-NUL rejection, corrupted-zlib rejection
  when compressed, invalid UTF-8 text rejection, non-ASCII language
  tag rejection on both encode and decode, `NUL`-in-translated-
  keyword / `NUL`-in-text rejection on encode,
  `NUL`-in-decompressed-text rejection on parse, chunk-ordering vs
  `IDAT`, and coexistence with `tEXt` / `zTXt` in one file. Closes
  the README "Not preserved" entry for `iTXt`; the only remaining
  ancillary-chunk gaps are the PNG 3rd edition HDR-side `mDCV`
  (§11.3.2.7) and `cLLI` (§11.3.2.8).

- `zTXt` (compressed textual data, RFC 2083 §4.2.10 / W3C PNG3
  §11.3.3.3) round-trip. Surfaced as `metadata::Ztxt` (`pub keyword`,
  `pub text`) and held by `PngMetadata::ztxts: Vec<Ztxt>`. Semantically
  equivalent to `tEXt` — Latin-1 keyword (1-79 printable bytes, no
  leading / trailing / consecutive spaces, no NUL) + Latin-1 text body
  — but the body is zlib-compressed on the wire. The on-wire payload
  layout is `keyword || NUL || compression_method (1 B, only 0 =
  deflate defined) || zlib-compressed text` per §4.2.10 ("A zTXt chunk
  contains"). The decoder reuses the existing keyword validator,
  rejects any compression method other than `0` ("The only value
  presently defined for it is 0"), inflates the body via the same
  `miniz_oxide` path used for IDAT, and enforces the no-NUL-in-text
  rule from §4.2.7 ("Neither the keyword nor the text string can
  contain a null character") on the decompressed payload. The encoder
  re-validates the keyword and text codepoints (Latin-1 single-byte,
  no NUL) and deflates the body at the project's default compression
  level (6) — `miniz_oxide`'s `compress_to_vec_zlib`. `zTXt` is the
  second metadata chunk PNG allows to repeat without uniqueness
  constraints (§4.2.10 ¶6 "Any number of zTXt and tEXt chunks can
  appear in the same file"); decode preserves file order and encode
  replays it via `Vec<Ztxt>`. Emitted before `IDAT` alongside `tEXt`
  in the §5.6 Table 1 "Multiple OK? Yes / Ordering: None" bucket; the
  encoder writes `tEXt` ahead of `zTXt` so a streaming reader sees the
  cheap-to-display plain annotations first. 14 new unit + integration
  tests cover round-trip, multi-instance + same-keyword, large-payload
  compression (4 KB run-of-one → <200 wire bytes), unknown-method
  rejection, corrupted-zlib rejection, decompressed-NUL rejection,
  invalid-keyword rejection, chunk-ordering vs `IDAT`, ordering vs
  `tEXt`, and coexistence with `tEXt` in one file. Closes the README
  "Not preserved" entry for `zTXt`; only `iCCP` and `iTXt` remain on
  that list.

- benches: parametric `decode_apng_frame_scan` group sweeping 2 / 8 / 32
  frames at 128×128 RGBA — measures per-frame decode-loop cost
  (fcTL+fdAT sequence-number walk, disposal/blend state machine,
  per-frame inflate setup) so future optimisation rounds can A/B-test
  loop overhead in isolation from per-pixel inflate work (r196).

## [0.1.7](https://github.com/OxideAV/oxideav-png/compare/v0.1.6...v0.1.7) - 2026-05-29

### Other

- round-trip gAMA + cHRM colour-management chunks
- apply tRNS keyed transparency to Gray*/Rgb* in decode_png_to_rgba (RFC 2083 §4.2.9)
- tEXt round-trip (RFC 2083 §4.2.7 / W3C PNG3 §11.3.3.3)
- add criterion decode/encode/roundtrip harnesses (r154)
- add apng_frame_walk + encode_decode_roundtrip targets
- add decode target; fix APNG out-of-canvas fcTL offset panic
- round-trip the sPLT suggested-palette chunk
- round-trip the cICP (coding-independent code points) chunk
- round-trip the sRGB chunk (W3C PNG3 §11.3.2.5)
- round-trip the eXIf (Exif profile) ancillary chunk
- round-trip bKGD + hIST ancillary chunks
- round-trip sBIT / pHYs / tIME ancillary chunks

### Added

- `gAMA` (image gamma, RFC 2083 §4.2.3 / W3C PNG3 §11.3.2.2) and `cHRM`
  (primary chromaticities + white point, RFC 2083 §4.2.2 / W3C PNG3
  §11.3.2.1) metadata round-trip. `gAMA` is one 4-byte big-endian
  unsigned integer equal to the image gamma × 100000 (γ 0.45 ⇒ `45000`),
  preserved verbatim (the spec's "decoders should ignore a zero gamma"
  is a `should`, so the raw integer round-trips). `cHRM` is eight 4-byte
  big-endian integers — white-point x/y, red x/y, green x/y, blue x/y —
  each the 1931 CIE coordinate × 100000 (0.3127 ⇒ `31270`). Both new
  structs expose float-coordinate helpers (`Gama::gamma`,
  `Chrm::{white_point,red,green,blue}`). The encoder emits them before
  `PLTE`/`IDAT` in §4.3 "Color Chunk Priority" order (cICP `1` > sRGB
  `3` > cHRM/gAMA `4`), `gAMA` ahead of `cHRM`; the decoder reads them
  back in `parse_metadata` and rejects malformed lengths and duplicate
  chunks. Closes the README "Not preserved" entries for `gAMA` / `cHRM`.

- `tRNS` keyed-transparency application during `decode_png_to_rgba` for
  colour type 0 (grayscale, 8 / 16-bit) and colour type 2 (truecolor,
  8 / 16-bit) per RFC 2083 §4.2.9. The chunk's 2-byte BE gray sample
  (or 3 × 2-byte BE RGB triple) names one source pixel value that must
  emerge from the 8-bit-RGBA promotion with α=0; every other pixel
  stays opaque (α=255). The match is performed against the source
  sample at its full bit depth *before* the 16→8 promotion drops the
  low byte (§4.2.9 note: "Although decoders may drop the low-order
  byte of the samples for display, this must not occur until after
  the data has been tested for transparency. For example, if the
  grayscale level 0x0001 is specified to be transparent, it would be
  incorrect to compare only the high-order byte and decide that
  0x0002 is also transparent"). Closes the README "Not preserved"
  bullet "tRNS alpha applied to Gray*/Rgb* pixels on decode".

- `tRNS` structural validation in `decode_png` and `parse_apng`
  (RFC 2083 §4.2.9): colour type 0 enforces a 2-byte payload; colour
  type 2 enforces a 6-byte payload; colour types 4 and 6 reject the
  chunk outright ("tRNS is prohibited for color types 4 and 6, since
  a full alpha channel is already present"); colour type 3 caps the
  alpha-list length at the `PLTE` entry count ("tRNS chunk must not
  contain more alpha values than there are palette entries"); the
  sample value for ct=0 / ct=2 must fit `(1 << bit_depth) - 1`
  (§4.2.9 "range 0 .. (2^bitdepth)-1"). Previously the decoder
  accepted any `tRNS` length on ct=0 / ct=2 / ct=4 / ct=6 without
  diagnostic. Twelve integration tests in
  `tests/trns_gray_rgb_promotion.rs` cover each accept + reject
  path.

- `tEXt` round-trip (RFC 2083 §4.2.7 / W3C PNG3 §11.3.3.3): a Latin-1
  keyword (1-79 printable bytes, no leading / trailing / consecutive
  spaces, no null, case-sensitive) plus NUL separator plus zero-or-more
  Latin-1 text bytes (no null permitted in the text; chunk length is
  the only end marker). Surfaced as `metadata::Text` (`pub keyword`,
  `pub text`) and held by `PngMetadata::texts: Vec<Text>`. `tEXt` is
  the most permissive metadata chunk PNG defines: any number of
  instances may appear, and more than one with the same keyword is
  explicitly allowed (§4.2.7 paragraph 3) — the decoder preserves
  file order and the encoder replays it. Keyword validation is
  shared verbatim with the existing `sPLT` palette-name predicate
  (`validate_keyword`). Emitted before `IDAT` in the same "Multiple
  OK? Yes / Ordering: None" bucket as `sPLT` (RFC 2083 §4.3
  Table 1). The encoder re-validates on `to_bytes` — refuses any
  keyword that fails the rules, any text codepoint above Latin-1
  (U+0100+), and any NUL inside the text — so a malformed `Text`
  value can't silently corrupt the output PNG. Unit tests cover
  every reject path (empty keyword, 80-byte keyword, leading
  space, consecutive spaces, non-breaking space at U+00A0, DEL at
  U+007F, NUL in text on both parse and encode, non-Latin-1
  codepoint in text); integration tests in
  `tests/metadata_roundtrip.rs` cover end-to-end encode → decode
  with single-instance, multi-instance-same-keyword,
  empty-text-string, and Latin-1 high-byte payloads, plus a
  chunk-position check that the `tEXt` chunk precedes `IDAT` in
  the output PNG.
- Criterion bench harnesses (`benches/decode.rs`, `benches/encode.rs`,
  `benches/roundtrip.rs`) covering the PNG + APNG decoder and encoder
  hot paths across every pixel layout the codec supports: 1920×1080
  RGBA (the 1080p baseline), 320×240 RGBA / RGB24 / Pal8 / Rgba64Le,
  640×480 RGB24, 512×512 Gray8 / Gray16Le / Rgb48Le, plus Adam7
  seven-pass interlaced encode + decode and a 4-frame APNG round-trip
  that exercises the `acTL` / `fcTL` / `fdAT` framing. A dedicated
  `parse_metadata` scenario isolates the chunk-walk / CRC cost from
  the IDAT inflate path. Each scenario synthesises a fresh input on
  the fly with the public encoder API — no committed fixture files —
  so the benches stay reproducible from a clean checkout. Mirrors
  the `oxideav-bmp` / `oxideav-gif` / `oxideav-tiff` bench shape per
  the workspace "saturated → fuzz/bench/profile" memo so r155+
  optimisation rounds have a stable r154 baseline to A/B against.
  Initial r154 numbers on this dev box: decode_rgba_320x240
  ~302 MiB/s, decode_rgba_1920x1080 ~325 MiB/s, encode_rgba_320x240
  ~13 MiB/s (encoder is filter-heuristic + miniz-deflate bound).
- `fuzz/fuzz_targets/apng_frame_walk.rs` cargo-fuzz target exercising
  the APNG composite state machine (`acTL` / `fcTL` / `fdAT`) on byte-
  level *valid* inputs that are combinatorially adversarial in their
  `blend_op` / `dispose_op` / `x_offset` / `y_offset` choices. Builds
  a base APNG with the standalone encoder, then walks the chunk stream
  and rewrites every `fcTL` payload (recomputing CRC32) before driving
  `parse_apng` + `decode_apng_info` across 1-8-frame chains. Pushes
  offsets into in-canvas, on-edge, just-past-canvas, and near-`u32::MAX`
  bands so the `Disposal::Background` clear, `Disposal::Previous`
  snapshot, and `Blend::Over` alpha-composite arms all get hit.
- `fuzz/fuzz_targets/encode_decode_roundtrip.rs` cargo-fuzz target
  asserting the standalone decoder is a right inverse of the standalone
  encoder for both static PNG (`encode_png_image` / `decode_png`) and
  animated PNG (`encode_apng` / `decode_apng`) on encoder-emitted
  bitstreams. Re-encodes the decoded image (and APNG frame chain) and
  decodes the result a second time to confirm image-level idempotence.
  Mirrors the `gif::roundtrip` / `flac::roundtrip` shape and covers
  the no-`oxideav-core` standalone build path.
- `fuzz/fuzz_targets/decode.rs` cargo-fuzz target driving the standalone
  decode entry points (`decode_png`, `decode_png_to_rgba`,
  `parse_metadata`, `parse_apng`, `decode_apng`) over arbitrary bytes —
  asserts the decoder never panics / aborts / overflows / OOMs on hostile
  input. Covers chunk-CRC framing, the IDAT zlib stream, per-row filters,
  sub-byte unpacking, Adam7 interlacing, PLTE/tRNS bounds, and the
  APNG acTL/fcTL/fdAT container + disposal/blend paths.

- `Splt` / `SpltEntry` covering the `sPLT` suggested-palette chunk (W3C
  PNG3 §11.3.4.4 / Table 25). A named standalone palette independent of
  `PLTE`: a 1-79-byte Latin-1 palette name (`tEXt`-keyword rules per
  §11.3.3.1 — printable `0x20..=0x7E` / `0xA1..=0xFF`, no leading /
  trailing / consecutive spaces), an 8- or 16-bit sample depth, and a
  list of `RGBA` + `frequency` entries (6-byte stride at depth 8,
  10-byte at depth 16; the post-depth payload must divide evenly by the
  stride). Decode rejects a missing `NUL` separator, an invalid name, a
  sample depth other than 8/16, and a misaligned entry region; encode
  additionally rejects an 8-bit sample value > 255. `sPLT` is the lone
  PNG metadata chunk that permits multiple instances (Table 7 "Multiple
  OK? Yes"), so `PngMetadata::splt` is a `Vec<Splt>`; the decoder
  accepts repeats but rejects duplicate palette names, and the encoder
  emits each instance before `IDAT` (§5.6 Table 7) in `Vec` order.
- `metadata` module: `Sbit`, `Phys`, `PhysUnit`, `Time`, `PngMetadata`
  with round-trip parsers + encoders for the `sBIT`, `pHYs`, and `tIME`
  ancillary chunks (RFC 2083 §4.2.5 / §4.2.6 / §4.2.8).
- `parse_metadata(&[u8]) -> PngMetadata` standalone entry point.
- `PngEncoderOptions::metadata: Option<PngMetadata>` so encoders can
  embed any subset of the three chunks at spec-compliant positions
  (sBIT before PLTE+IDAT; pHYs / tIME before IDAT).
- `Bkgd` (`Grayscale(u16)` / `Rgb(u16,u16,u16)` / `Palette(u8)`) and
  `Hist { frequencies: Vec<u16> }` covering the `bKGD` and `hIST`
  ancillary chunks (RFC 2083 §4.2.1 / §4.2.4, W3C PNG3 §11.3.4.1 /
  §11.3.4.2). Both round-trip through `PngMetadata` and emit at the
  spec-mandated "after PLTE, before IDAT" position. `bKGD` grayscale
  / RGB samples are range-checked against `(1 << IHDR.bit_depth) - 1`;
  indexed `bKGD` rejects palette indices ≥ the PLTE entry count; `hIST`
  decode rejects orphan chunks (no `PLTE`) and length mismatches.
- `Exif { data: Vec<u8> }` covering the `eXIf` ancillary chunk (W3C
  PNG3 §11.3.4.5). Carried as an opaque TIFF blob: decode validates the
  byte-order header (`II`/42 LE or `MM`/42 BE, §11.3.4.5.2) and rejects
  any other value, but does not interpret the TIFF directory. Round-trips
  through `PngMetadata`, emitted before `IDAT` (§5.6 Table 1); duplicate
  `eXIf` chunks are rejected on decode.
- `Srgb { rendering_intent: RenderingIntent }` covering the `sRGB`
  ancillary chunk (W3C PNG3 §11.3.2.5). One-byte payload selecting the
  ICC rendering intent (`0` Perceptual / `1` Relative colorimetric /
  `2` Saturation / `3` Absolute colorimetric, Table 16); reserved values
  `4..=255` are rejected on decode. Round-trips through `PngMetadata`,
  emitted before `PLTE` + `IDAT` (§5.6 Table 1) alongside `sBIT`;
  duplicate `sRGB` chunks are rejected on decode.
- `Cicp { color_primaries, transfer_function, matrix_coefficients,
  video_full_range_flag }` covering the `cICP` ancillary chunk (W3C
  PNG3 §11.3.2.6 / Table 18). Four-byte payload re-using the ITU-T
  H.273 colour-primaries / transfer-function / video-range registries;
  `matrix_coefficients` is pinned at `0` per §11.3.2.6 ("PNG is
  RGB-only") and `video_full_range_flag` is bounds-checked to `0..=1`
  (anything else is reserved by H.273 §8.3) — both rejected on decode
  outside their ranges. The first two bytes are round-tripped verbatim
  so forward-compatible H.273 code points still survive the codec.
  Round-trips through `PngMetadata`, emitted ahead of `sBIT` / `sRGB`
  in the pre-`PLTE` / pre-`IDAT` bucket (§4.3 Table 1 ranks `cICP` as
  the highest-precedence colour chunk); duplicate `cICP` chunks are
  rejected on decode.

### Fixed

- `decode_apng`: a malformed APNG `fcTL` whose `x_offset` / `y_offset`
  placed a frame entirely outside the canvas panicked in the
  Background-disposal clear path (`clear_region` turned the out-of-canvas
  start column into a byte offset past the canvas buffer and indexed an
  empty slice out of bounds). The clear now returns early when the start
  column is at or beyond the canvas width — the visible region is zero so
  there is nothing to clear. Found via the new `decode` fuzz target's
  attack-surface analysis; regression test in
  `tests/apng_malformed_offset.rs`.

## [0.1.6](https://github.com/OxideAV/oxideav-png/compare/v0.1.5...v0.1.6) - 2026-05-06

### Other

- reframe FFI claim — HW-engine crates use OS FFI by necessity
- drop dead `linkme` dep
- re-export __oxideav_entry from registry sub-module
- auto-register via oxideav_core::register! macro (linkme distributed slice)
- unify entry point on register(&mut RuntimeContext) ([#502](https://github.com/OxideAV/oxideav-png/pull/502))

## [0.1.5](https://github.com/OxideAV/oxideav-png/compare/v0.1.4...v0.1.5) - 2026-05-04

### Added

- decode_png_to_rgba convenience helper
- standalone-friendly retrofit (registry feature gate)

### Fixed

- *(clippy)* underscore-prefix unused height arg in rgba_video_frame

### Other

- pending cleanup after standalone refactor
- add external libpng cross-roundtrip (640x480 RGBA)
- add cargo-fuzz harness mirroring oxideav-webp

### Added

- Standalone-friendly retrofit: `oxideav-core` is now gated behind the
  default-on `registry` feature. Image-library consumers can depend on
  `oxideav-png` with `default-features = false` to skip the framework
  dependency tree entirely. The standalone API exposes
  `decode_png` / `encode_png_image` / `decode_apng` / `encode_apng`
  plus crate-local `PngImage` / `PngError` types using std primitives
  only. `Decoder` / `Encoder` / `Demuxer` / `Muxer` trait impls and
  `register*` helpers stay behind the `registry` feature gate.
- New `decode_png_to_rgba(&[u8]) -> Result<RgbaBitmap>` convenience
  entry point (and matching `RgbaBitmap` struct) for callers that just
  want pixels to blit. Promotes every supported source pixel format
  (`Gray8` / `Gray16Le` / `Rgb24` / `Rgb48Le` / `Pal8` with
  `PLTE` + `tRNS` / `Ya8` / `Rgba` / `Rgba64Le`) to 8-bit RGBA with
  α-fill for opaque sources. Eliminates the need for downstream
  consumers (e.g. scribe's CBDT path on Pal8 emoji glyphs) to walk
  `PLTE` + `tRNS` chunks themselves.

## [0.1.4](https://github.com/OxideAV/oxideav-png/compare/v0.1.3...v0.1.4) - 2026-05-03

### Other

- cargo fmt: pending rustfmt cleanup
- replace never-match regex with semver_check = false
- migrate to centralized OxideAV/.github reusable workflows
- drop duplicated #[allow(clippy::too_many_arguments)] on blit_sub_into_canvas
- adopt slim VideoFrame shape
- pin release-plz to patch-only bumps

## [0.1.3](https://github.com/OxideAV/oxideav-png/compare/v0.1.2...v0.1.3) - 2026-04-25

### Other

- drop oxideav-codec/oxideav-container shims, import from oxideav-core

## [0.1.2](https://github.com/OxideAV/oxideav-png/compare/v0.1.1...v0.1.2) - 2026-04-24

### Other

- bump miniz_oxide 0.7 → 0.9

## [0.1.1](https://github.com/OxideAV/oxideav-png/compare/v0.1.0...v0.1.1) - 2026-04-19

### Other

- cargo fmt
- add Adam7 interlaced encode via PngEncoderOptions

## [0.0.5](https://github.com/OxideAV/oxideav-png/compare/v0.0.4...v0.0.5) - 2026-04-19

### Other

- bump oxideav-container dep to "0.1"
- drop Cargo.lock — this crate is a library
- bump oxideav-pixfmt dep to "0.1"
- bump to oxideav-core 0.1.1 + codec 0.1.1
- migrate register() to CodecInfo builder
- bump oxideav-core + oxideav-codec deps to "0.1"
- thread &dyn CodecResolver through open()
- drop dead bindings, fold redundant branches

## [0.0.4](https://github.com/OxideAV/oxideav-png/compare/v0.0.3...v0.0.4) - 2026-04-17

### Other

- precisely describe ancillary chunk handling
