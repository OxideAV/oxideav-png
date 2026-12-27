//! PNG / APNG container demuxer + muxer.
//!
//! Non-animated PNG: one `Packet` on stream 0 containing the whole file.
//! Animated PNG (has `acTL`): one `Packet` per animation frame, where each
//! packet is a valid standalone PNG in itself — we extract the default
//! image + all metadata chunks for the static frames, and for animated
//! frames we synthesise a PNG that replaces the file's default image with
//! that animation frame's pixel data (so a downstream decoder can decode
//! each packet independently). Each frame packet is a still of the
//! frame's own `fcTL` size and carries that `fcTL` chunk (region offset,
//! delay, `dispose_op`, `blend_op`): the registry decoder renders it onto
//! the animation canvas (the IHDR at the head of the stream's extradata)
//! and hands out the whole canvas as displayed, and the muxer writes the
//! frame back at its offset with its ops.
//!
//! The first frame packet of an animated file also carries the file's
//! other chunks (colour, text, physical size, …; in file order, on the
//! side of the image data they were found on): the muxer writes them
//! back around the frames, so `mux(demux(file))` keeps them, and the
//! decoder stamps the records they give on every frame.
//!
//! Text: each `tEXt` / `zTXt` / `iTXt` chunk other than the XMP packet
//! is one `(key, value)` pair of `Demuxer::metadata`, in file order,
//! and the muxer writes the pairs handed to `Muxer::set_metadata` as
//! text chunks (see `crate::textmeta` for the key vocabulary and how
//! pairs meet text chunks a packet already carries).
//!
//! Loop count: the demuxer reports the `acTL` `num_plays` as the
//! `("loop_count", n)` metadata pair; the muxer writes `num_plays` from
//! the stream's `loop_count` option, else from a `loop_count` pair handed
//! to `Muxer::set_metadata` (W3C PNG3 §11.3.6.1: the number of plays,
//! `0` = indefinitely). The value is the number of plays in both
//! directions, never a count of repeats.
//!
//! Background: a `bKGD` chunk is the `("background_color", "#rrggbbaa")`
//! pair of `Demuxer::metadata`, and the muxer writes that pair from
//! `Muxer::set_metadata` as a `bKGD` chunk in the file's colour type
//! (see `crate::background` for the value and the conversions).
//!
//! The default image: when the first `fcTL` precedes the `IDAT`, the
//! default image is the animation's first frame and comes out as the
//! first packet. When the `IDAT` precedes every `fcTL`, the default
//! image "is not part of the animation" (W3C PNG3 §4.9.1): it is not
//! a frame, no packet carries it, and the stream is the `fdAT` frames
//! only. The muxer writes the first form when its first frame covers
//! the canvas at `0, 0`, else the second with a blank (all-zero) default
//! image, since the `fcTL` of a default image must be the whole canvas.
//!
//! Timing: an `fcTL` delay is the rational `delay_num / delay_den`
//! seconds (W3C PNG3 §11.3.6.1; `delay_den = 0` means 100). The demuxer
//! picks the stream `time_base` as `1 / lcm(delay_den…)` over the file's
//! frames — `1/100` for the common centisecond files — so every frame's
//! `duration` is exact in ticks (a zero delay is one tick), and a file
//! whose denominators do not fit (lcm above 10⁶) falls back to `1/1000`
//! with rounding. The muxer honours the stream (or packet) `time_base`
//! the other way: a packet's `duration` becomes the fraction
//! `duration × num / den` in the stream's own denominator when the
//! `u16` `fcTL` fields hold it (so the file demuxes back at the same
//! tick: `demux(mux(frames))` returns the input `duration`s and
//! `time_base`), reduced by the gcd only when they do not, and
//! approximated at `delay_den = 65535` as a last resort.
//!
//! Pixel format: the stream's `pixel_format` is the layout of the
//! frames the decoder hands out by default, one for the whole stream.
//! It is the file's own layout (`IHDR` colour type and bit depth) for
//! a still and for an animation that never shows the cleared output
//! buffer. An animation that does — a first frame smaller than the
//! canvas, or a region disposed of to background that the next frame
//! does not cover — in a colour type that cannot say "transparent" (no
//! alpha channel, no `tRNS` key, no palette entry of alpha 0) is
//! labelled with that layout's alpha form (`Rgb24` → `Rgba`, …), and
//! the decoder composites it with the alpha channel. The demuxer reads
//! the whole file at open, so every `fcTL` is known before the stream
//! is described; the packets are unchanged (each still a picture in
//! the file's colour type).
//!
//! The `CodecParameters::extradata` carries the original IHDR bytes plus,
//! for palettised PNGs, the PLTE and tRNS chunk data concatenated in that
//! order (layout: `[IHDR (13 bytes)] [PLTE ...] [tRNS ...]`, with length
//! prefixes as `u32` BE before each non-IHDR block so callers can parse).
//!
//! Whole module gated behind the `registry` feature — the container
//! surface is framework-side only.

use std::io::{Read, SeekFrom, Write};

use oxideav_core::{
    CodecId, CodecParameters, CodecResolver, MediaType, Packet, Result, StreamInfo, TimeBase,
};
use oxideav_core::{ContainerRegistry, Demuxer, Error, Muxer, ProbeData, ReadSeek, WriteSeek};

use crate::apng::parse_fdat;
use crate::chunk::{ChunkRef, PNG_MAGIC, write_chunk};
use crate::decoder::{Ihdr, parse_all_chunks, validate_ancillary_ordering};
use crate::registry::to_core_pixel_format;

/// Register the PNG / APNG container (demuxer + muxer + extensions + probe).
pub fn register(reg: &mut ContainerRegistry) {
    reg.register_demuxer("png", open_demuxer);
    reg.register_muxer("png", open_muxer);
    reg.register_extension("png", "png");
    reg.register_extension("apng", "png");
    reg.register_probe("png", probe);
}

pub fn probe(p: &ProbeData) -> u8 {
    if p.buf.len() < 8 {
        return 0;
    }
    if p.buf[0..8] == PNG_MAGIC { 100 } else { 0 }
}

// ---- Demuxer ------------------------------------------------------------

fn open_demuxer(
    mut input: Box<dyn ReadSeek>,
    _codecs: &dyn CodecResolver,
) -> Result<Box<dyn Demuxer>> {
    input.seek(SeekFrom::Start(0))?;
    let mut buf = Vec::new();
    input.read_to_end(&mut buf)?;
    drop(input);

    if buf.len() < 8 || buf[0..8] != PNG_MAGIC {
        return Err(Error::invalid("PNG: bad magic"));
    }

    // Walk chunks to classify. parse_all_chunks already enforced the
    // §5.1/§5.6 critical-chunk ordering (IHDR-first, single IHDR,
    // PLTE-before-IDAT) and the §5.6 consecutive-IDAT rule; police the
    // §5.6 Table 7 ancillary ordering here too so a demuxed stream is
    // held to the same standard as the standalone parse_metadata path.
    let chunks = parse_all_chunks(&buf)?;
    validate_ancillary_ordering(&chunks)?;
    let ihdr = Ihdr::parse(
        chunks
            .iter()
            .find(|c| c.is_type(b"IHDR"))
            .ok_or_else(|| Error::invalid("PNG: missing IHDR"))?
            .data,
    )?;
    let has_actl = chunks.iter().any(|c| c.is_type(b"acTL"));
    if has_actl {
        // Reject a malformed APNG container at the demux boundary so it fails
        // to the same standard as the standalone parse_apng path rather than
        // splitting frames off an ill-formed stream.
        validate_apng_chunk_placement(&chunks)?;
    }
    let loop_count = if let Some(actl) = chunks.iter().find(|c| c.is_type(b"acTL")) {
        if actl.data.len() == 8 {
            Some(u32::from_be_bytes([
                actl.data[4],
                actl.data[5],
                actl.data[6],
                actl.data[7],
            ]))
        } else {
            None
        }
    } else {
        None
    };

    let plte = chunks
        .iter()
        .find(|c| c.is_type(b"PLTE"))
        .map(|c| c.data.to_vec());
    let trns = chunks
        .iter()
        .find(|c| c.is_type(b"tRNS"))
        .map(|c| c.data.to_vec());

    // Build extradata: IHDR bytes || PLTE (with u32 BE length prefix) || tRNS (with u32 BE length prefix).
    let mut extradata = Vec::new();
    extradata.extend_from_slice(ihdr_chunk_data(&chunks)?);
    if let Some(p) = &plte {
        extradata.extend_from_slice(&(p.len() as u32).to_be_bytes());
        extradata.extend_from_slice(p);
    } else {
        extradata.extend_from_slice(&0u32.to_be_bytes());
    }
    if let Some(t) = &trns {
        extradata.extend_from_slice(&(t.len() as u32).to_be_bytes());
        extradata.extend_from_slice(t);
    } else {
        extradata.extend_from_slice(&0u32.to_be_bytes());
    }

    let mut params = CodecParameters::video(CodecId::new(crate::CODEC_ID_STR));
    params.media_type = MediaType::Video;
    params.width = Some(ihdr.width);
    params.height = Some(ihdr.height);
    // The layout of the frames the decoder hands out. A still, and an
    // animation that never shows the cleared output buffer, are in the
    // file's own layout. An animation that does, in a colour type that
    // cannot say "transparent", is composited with an alpha channel:
    // the whole file is in hand here, so every `fcTL` is read before
    // the stream is described and the answer holds for all its frames
    // (`ApngInfo::composited_pixel_format` has the rule). The decoder
    // goes by this field.
    let format = if has_actl {
        // Read only when the colour type leaves the question open; a
        // malformed `fcTL` is refused where the frames are split.
        let fctls = chunks
            .iter()
            .filter(|c| c.is_type(b"fcTL"))
            .filter_map(|c| crate::apng::Fctl::parse(c.data).ok());
        crate::decoder::composited_pixel_format(&ihdr, plte.as_deref(), trns.as_deref(), fctls)?
    } else {
        ihdr.output_pixel_format()?
    };
    params.pixel_format = Some(to_core_pixel_format(format));
    params.extradata = extradata;
    // The file's ICC profile / Exif / XMP as stream-level blob records
    // (the decoder attaches the same records to every frame).
    let side = crate::sideinfo::extract(&chunks, false, true)?;
    params.blobs = crate::registry::blobs_from_metadata(&side.metadata);
    // Every other ancillary chunk as its format-native record.
    params
        .blobs
        .extend(crate::native::blobs_from_chunks(&chunks, &ihdr));

    let time_base = if has_actl {
        apng_time_base(&chunks)?
    } else {
        TimeBase::new(1, 100)
    };
    let packets = if has_actl {
        build_apng_packets(&buf, &chunks, time_base)?
    } else {
        // Non-animated: single-packet representation = whole file.
        let mut pkt = Packet::new(0, time_base, buf.clone());
        pkt.pts = Some(0);
        pkt.dts = Some(0);
        pkt.duration = Some(1);
        pkt.flags.keyframe = true;
        vec![pkt]
    };

    let total_duration: i64 = packets.iter().map(|p| p.duration.unwrap_or(0)).sum();
    let stream = StreamInfo {
        index: 0,
        time_base,
        duration: Some(total_duration.max(1)),
        start_time: Some(0),
        params,
    };

    let mut metadata: Vec<(String, String)> = Vec::new();
    if let Some(lc) = loop_count {
        metadata.push(("loop_count".into(), lc.to_string()));
    }
    // The `bKGD` colour (see `crate::background`).
    if let Some(rgba) = crate::background::rgba_of(&chunks, &ihdr) {
        metadata.push((
            crate::background::KEY.into(),
            crate::background::format(rgba),
        ));
    }
    // The text chunks as string metadata (see `crate::textmeta`).
    metadata.extend(crate::textmeta::pairs_from_chunks(&chunks));

    Ok(Box::new(PngDemuxer {
        stream,
        packets,
        pos: 0,
        metadata,
    }))
}

/// Largest `lcm` the demux tick accepts before falling back to `1/1000`.
const MAX_TICK_DEN: i64 = 1_000_000;

/// The stream time base of an APNG: `1 / lcm` of every frame's
/// `delay_den` (`0` → 100 per the spec), so each `fcTL` delay is an
/// exact tick count; `1/1000` when the denominators do not fit.
fn apng_time_base(chunks: &[ChunkRef<'_>]) -> Result<TimeBase> {
    let mut den: i64 = 1;
    for c in chunks.iter().filter(|c| c.is_type(b"fcTL")) {
        let fctl = crate::apng::Fctl::parse(c.data)?;
        let d = i64::from(fctl.delay_den.max(1));
        den = lcm(den, d);
        if den > MAX_TICK_DEN {
            return Ok(TimeBase::new(1, 1000));
        }
    }
    Ok(TimeBase::new(1, if den == 1 { 100 } else { den }))
}

fn gcd(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

fn lcm(a: i64, b: i64) -> i64 {
    a / gcd(a, b) * b
}

/// An `fcTL` delay in ticks of `tb` (round to nearest when the tick does
/// not divide the delay; a zero delay is one tick — "as quickly as
/// possible", the viewer's lower bound).
fn fctl_ticks(fctl: &crate::apng::Fctl, tb: TimeBase) -> i64 {
    let den = i64::from(fctl.delay_den.max(1));
    let num = i64::from(fctl.delay_num);
    // ticks = num / den seconds ÷ (tb.num / tb.den) seconds per tick.
    let n = (num as i128) * (tb.0.den.max(1) as i128);
    let d = (den as i128) * (tb.0.num.max(1) as i128);
    let ticks = (n + d / 2) / d;
    i64::try_from(ticks).unwrap_or(i64::MAX).max(1)
}

/// The `fcTL` `(delay_num, delay_den)` of a packet `duration` in ticks
/// of `tb`: the fraction `duration × num / den` seconds in the stream's
/// own denominator when both fit `u16` (the file then demuxes back at
/// the same tick), else reduced by the gcd; a denominator still above
/// 65535 is scaled down with the numerator rounded, a delay above
/// 65535 s saturates.
fn fctl_delay(duration: i64, tb: TimeBase) -> (u16, u16) {
    let mut num = (duration.max(0) as i128) * (tb.0.num.max(0) as i128);
    let mut den = (tb.0.den.max(1)) as i128;
    if num > 65_535 || den > 65_535 {
        let g = {
            let (mut a, mut b) = (num, den);
            while b != 0 {
                (a, b) = (b, a % b);
            }
            a.max(1)
        };
        num /= g;
        den /= g;
    }
    if den > 65_535 {
        // Approximate with the largest denominator the field holds.
        num = (num * 65_535 + den / 2) / den;
        den = 65_535;
    }
    if num > 65_535 {
        return (u16::MAX, 1);
    }
    (num as u16, den as u16)
}

/// Lift the raw IHDR data bytes (13 bytes) out of the chunk list.
fn ihdr_chunk_data<'a>(chunks: &'a [ChunkRef<'_>]) -> Result<&'a [u8]> {
    chunks
        .iter()
        .find(|c| c.is_type(b"IHDR"))
        .map(|c| c.data)
        .ok_or_else(|| Error::invalid("PNG: missing IHDR"))
}

/// Enforce the two structural placement / multiplicity rules an APNG `acTL`
/// must satisfy, mirroring the standalone `parse_apng` gate:
///
/// * W3C PNG3 §5.6 ordering table: acTL "Multiple OK? No" — at most one.
/// * W3C PNG3 §4.9.1: "an acTL chunk must appear in the stream before any
///   IDAT chunks."
///
/// Called only when an `acTL` is present.
pub(crate) fn validate_apng_chunk_placement(chunks: &[ChunkRef<'_>]) -> Result<()> {
    if chunks.iter().filter(|c| c.is_type(b"acTL")).count() > 1 {
        return Err(Error::invalid(
            "PNG acTL: appears more than once (W3C PNG3 §5.6: \"Multiple OK? No\")",
        ));
    }
    let actl_pos = chunks.iter().position(|c| c.is_type(b"acTL"));
    let idat_pos = chunks.iter().position(|c| c.is_type(b"IDAT"));
    if let (Some(a), Some(i)) = (actl_pos, idat_pos)
        && a > i
    {
        return Err(Error::invalid(
            "PNG acTL: appears after the first IDAT (W3C PNG3 §4.9.1: \
                 \"an acTL chunk must appear in the stream before any IDAT chunks\")",
        ));
    }
    Ok(())
}

/// For an APNG file, split it into one packet per animation frame. Each
/// packet is a standalone PNG that a plain PNG decoder can decode (the
/// per-frame IDAT is inlined as a plain IDAT on top of the original header
/// chunks, and we strip acTL/fcTL/fdAT markers to make the output a still
/// image).
fn build_apng_packets(
    _file_buf: &[u8],
    chunks: &[ChunkRef<'_>],
    time_base: TimeBase,
) -> Result<Vec<Packet>> {
    use crate::apng::Fctl;

    let ihdr = chunks
        .iter()
        .find(|c| c.is_type(b"IHDR"))
        .ok_or_else(|| Error::invalid("PNG: missing IHDR"))?
        .data;
    let plte = chunks.iter().find(|c| c.is_type(b"PLTE")).map(|c| c.data);
    let trns = chunks.iter().find(|c| c.is_type(b"tRNS")).map(|c| c.data);

    // Canvas (default-image) dimensions from IHDR — every fcTL frame region is
    // policed against these per W3C PNG3 §11.3.6.1.
    if ihdr.len() < 8 {
        return Err(Error::invalid("PNG: IHDR too short for width/height"));
    }
    let canvas_width = u32::from_be_bytes([ihdr[0], ihdr[1], ihdr[2], ihdr[3]]);
    let canvas_height = u32::from_be_bytes([ihdr[4], ihdr[5], ihdr[6], ihdr[7]]);

    // The file's other chunks ride in the first frame packet, in file
    // order (the palette and transparency chunks among them, so nothing
    // moves across `PLTE`) and on the side of the image data they were
    // found on, so that a remux (and the decoder, which reads the first
    // packet's records for every frame) keeps them. Later packets carry
    // the palette and transparency only.
    let first_idat = chunks.iter().position(|c| c.is_type(b"IDAT"));
    let carried = |c: &&ChunkRef<'_>| {
        !matches!(
            &c.chunk_type,
            b"IHDR" | b"IEND" | b"IDAT" | b"acTL" | b"fcTL" | b"fdAT"
        )
    };
    let split = first_idat.unwrap_or(chunks.len());
    let before: Vec<&ChunkRef<'_>> = chunks[..split].iter().filter(carried).collect();
    let after: Vec<&ChunkRef<'_>> = chunks[split..].iter().filter(carried).collect();
    let extra = FileChunks {
        before: &before,
        after: &after,
    };

    let mut packets: Vec<Packet> = Vec::new();
    let mut pts: i64 = 0;

    // State accumulators for the currently-parsed frame.
    let mut pending_fctl: Option<Fctl> = None;
    let mut pending_data: Vec<u8> = Vec::new();
    // Shared fcTL/fdAT sequence stream (W3C PNG3 §4.9.2), validated below so
    // the demuxer rejects an out-of-order APNG to the same standard as the
    // standalone parse_apng path.
    let mut seq_stream: Vec<crate::apng::SeqChunk> = Vec::new();

    for c in chunks {
        match &c.chunk_type {
            b"fcTL" => {
                if let Some(fctl) = pending_fctl.take() {
                    let pkt = build_still_png_packet(
                        ihdr,
                        plte,
                        trns,
                        &pending_data,
                        time_base,
                        pts,
                        &fctl,
                        packets.is_empty().then_some(&extra),
                    )?;
                    let delay = fctl_ticks(&fctl, time_base);
                    pts += delay;
                    let mut p = pkt;
                    p.duration = Some(delay);
                    packets.push(p);
                }
                pending_data.clear();
                let fctl = Fctl::parse(c.data)?;
                fctl.validate_within_canvas(canvas_width, canvas_height)?;
                seq_stream.push(crate::apng::SeqChunk {
                    kind: crate::apng::SeqKind::Fctl,
                    sequence_number: fctl.sequence_number,
                });
                pending_fctl = Some(fctl);
            }
            // Only attach IDAT bytes to a frame when they're claimed by a
            // preceding fcTL — otherwise they belong to the default image.
            b"IDAT" if pending_fctl.is_some() => {
                pending_data.extend_from_slice(c.data);
            }
            b"fdAT" => {
                let (seq, payload) = parse_fdat(c.data)?;
                seq_stream.push(crate::apng::SeqChunk {
                    kind: crate::apng::SeqKind::Fdat,
                    sequence_number: seq,
                });
                pending_data.extend_from_slice(payload);
            }
            _ => {}
        }
    }

    // §4.9.2 shared-sequence validation — first fcTL is seq 0, every
    // subsequent fcTL/fdAT is contiguous-ascending with no gaps/duplicates.
    crate::apng::validate_apng_sequence(&seq_stream)?;
    if let Some(fctl) = pending_fctl.take() {
        let pkt = build_still_png_packet(
            ihdr,
            plte,
            trns,
            &pending_data,
            time_base,
            pts,
            &fctl,
            packets.is_empty().then_some(&extra),
        )?;
        let delay = fctl_ticks(&fctl, time_base);
        let mut p = pkt;
        p.duration = Some(delay);
        packets.push(p);
    }

    Ok(packets)
}

/// The chunks of an animated file other than its header, image data
/// and animation control, in file order, split at the first `IDAT`.
struct FileChunks<'a, 'b> {
    before: &'a [&'a ChunkRef<'b>],
    after: &'a [&'a ChunkRef<'b>],
}

/// Build a standalone PNG file for a single animation frame. The file-level
/// IHDR says `width x height` but the frame is actually `fctl.width x
/// fctl.height` — we rewrite IHDR to the frame-local size so the decoder
/// treats it as a plain static PNG with the right bounds. The frame's
/// `fcTL` (offset, dispose / blend ops) is carried as a chunk of the
/// packet. `extra`, for the first frame's packet, is the file's own
/// chunks in file order (`PLTE` / `tRNS` included, in place of `plte` /
/// `trns`): the ones found before the image data go before it, the
/// ones found after it go after it.
#[allow(clippy::too_many_arguments)]
fn build_still_png_packet(
    ihdr_bytes: &[u8],
    plte: Option<&[u8]>,
    trns: Option<&[u8]>,
    frame_idat: &[u8],
    time_base: TimeBase,
    pts: i64,
    fctl: &crate::apng::Fctl,
    extra: Option<&FileChunks<'_, '_>>,
) -> Result<Packet> {
    // Rewrite IHDR width/height to the frame-local size.
    let mut patched_ihdr = [0u8; 13];
    patched_ihdr.copy_from_slice(ihdr_bytes);
    patched_ihdr[0..4].copy_from_slice(&fctl.width.to_be_bytes());
    patched_ihdr[4..8].copy_from_slice(&fctl.height.to_be_bytes());

    let mut out = Vec::with_capacity(64 + frame_idat.len());
    out.extend_from_slice(&PNG_MAGIC);
    write_chunk(&mut out, b"IHDR", &patched_ihdr);
    // The frame's `fcTL` rides along verbatim: its region, dispose_op
    // and blend_op are what the registry decoder renders the frame onto
    // the animation canvas with (W3C PNG3 §11.3.6.2), and what the muxer
    // writes back. Without an `acTL` a PNG decoder reads the packet as a
    // still and skips the chunk.
    write_chunk(&mut out, b"fcTL", &fctl.to_bytes());
    match extra {
        Some(e) => {
            for c in e.before {
                write_chunk(&mut out, &c.chunk_type, c.data);
            }
        }
        None => {
            if let Some(p) = plte {
                write_chunk(&mut out, b"PLTE", p);
            }
            if let Some(t) = trns {
                write_chunk(&mut out, b"tRNS", t);
            }
        }
    }
    write_chunk(&mut out, b"IDAT", frame_idat);
    for c in extra.iter().flat_map(|e| e.after) {
        write_chunk(&mut out, &c.chunk_type, c.data);
    }
    write_chunk(&mut out, b"IEND", &[]);

    let mut pkt = Packet::new(0, time_base, out);
    pkt.pts = Some(pts);
    pkt.dts = Some(pts);
    pkt.flags.keyframe = true;
    Ok(pkt)
}

struct PngDemuxer {
    stream: StreamInfo,
    packets: Vec<Packet>,
    pos: usize,
    metadata: Vec<(String, String)>,
}

impl Demuxer for PngDemuxer {
    fn format_name(&self) -> &str {
        "png"
    }

    fn streams(&self) -> &[StreamInfo] {
        std::slice::from_ref(&self.stream)
    }

    fn next_packet(&mut self) -> Result<Packet> {
        if self.pos >= self.packets.len() {
            return Err(Error::Eof);
        }
        let pkt = self.packets[self.pos].clone();
        self.pos += 1;
        Ok(pkt)
    }

    fn metadata(&self) -> &[(String, String)] {
        &self.metadata
    }

    fn duration_micros(&self) -> Option<i64> {
        let tb = self.stream.time_base.0;
        self.stream.duration.map(|d| {
            let us = (d as i128) * 1_000_000 * (tb.num.max(0) as i128) / (tb.den.max(1) as i128);
            i64::try_from(us).unwrap_or(i64::MAX)
        })
    }
}

// ---- Muxer --------------------------------------------------------------

fn open_muxer(output: Box<dyn WriteSeek>, streams: &[StreamInfo]) -> Result<Box<dyn Muxer>> {
    if streams.len() != 1 {
        return Err(Error::unsupported(
            "PNG muxer: exactly one video stream expected",
        ));
    }
    let s = &streams[0];
    if s.params.codec_id.as_str() != crate::CODEC_ID_STR {
        return Err(Error::invalid(format!(
            "PNG muxer: codec_id must be png (got {})",
            s.params.codec_id
        )));
    }
    let loop_count = match s.params.options.get("loop_count") {
        Some(v) => Some(parse_loop_count(v)?),
        None => None,
    };
    Ok(Box::new(PngMuxer {
        output,
        stream: s.clone(),
        frames: Vec::new(),
        header_written: false,
        trailer_written: false,
        loop_count,
        metadata_loop_count: None,
        background: None,
        text_pairs: Vec::new(),
    }))
}

/// A `loop_count` value: the APNG `num_plays` (W3C PNG3 §11.3.6.1:
/// the number of times the animation plays, `0` = indefinitely).
fn parse_loop_count(v: &str) -> Result<u32> {
    v.trim().parse::<u32>().map_err(|_| {
        Error::invalid(format!(
            "PNG muxer: loop_count got {v:?}; expected the number of plays \
             0..=4294967295 (0 = loop forever)"
        ))
    })
}

/// PNG / APNG muxer.
///
/// One packet that is a whole PNG or APNG file is written as it is;
/// frame packets (the demuxer's: stills carrying their `fcTL`) and
/// several stills are assembled into one APNG. The `acTL` `num_plays`
/// is the stream's `loop_count` option, else a `("loop_count", n)` pair
/// handed to [`Muxer::set_metadata`] (the key [`Demuxer::metadata`]
/// reports), else the packet's own (`0`, loop forever, for an assembled
/// animation).
struct PngMuxer {
    output: Box<dyn WriteSeek>,
    stream: StreamInfo,
    frames: Vec<Packet>,
    header_written: bool,
    trailer_written: bool,
    /// The stream parameters' `loop_count` option.
    loop_count: Option<u32>,
    /// `loop_count` from [`Muxer::set_metadata`].
    metadata_loop_count: Option<u32>,
    /// `background_color` from [`Muxer::set_metadata`], as straight
    /// 16-bit RGBA.
    background: Option<[u16; 4]>,
    /// The other pairs from [`Muxer::set_metadata`] that PNG can store
    /// as text chunks.
    text_pairs: Vec<(String, String)>,
}

impl PngMuxer {
    fn num_plays(&self) -> Option<u32> {
        self.loop_count.or(self.metadata_loop_count)
    }
}

impl Muxer for PngMuxer {
    fn format_name(&self) -> &str {
        "png"
    }

    fn write_header(&mut self) -> Result<()> {
        self.header_written = true;
        Ok(())
    }

    fn write_packet(&mut self, packet: &Packet) -> Result<()> {
        if !self.header_written {
            return Err(Error::other("PNG muxer: write_header not called"));
        }
        self.frames.push(packet.clone());
        Ok(())
    }

    fn write_trailer(&mut self) -> Result<()> {
        if self.trailer_written {
            return Ok(());
        }
        if self.frames.is_empty() {
            return Err(Error::invalid("PNG muxer: no packets written"));
        }
        // Several packets, or the demuxer's one frame packet (a still
        // carrying an `fcTL` and no `acTL`), are frames to assemble.
        let frame_packets = self.frames.len() > 1 || {
            let chunks = parse_all_chunks(&self.frames[0].data)?;
            chunks.iter().any(|c| c.is_type(b"fcTL")) && !chunks.iter().any(|c| c.is_type(b"acTL"))
        };
        let file = if frame_packets {
            merge_still_packets_to_apng(&self.frames, &self.stream, self.num_plays())?
        } else {
            // One packet: already a whole PNG / APNG file.
            match self.num_plays() {
                Some(plays) => with_num_plays(&self.frames[0].data, plays)?,
                None => self.frames[0].data.clone(),
            }
        };
        let file = match self.background {
            Some(rgba) => crate::background::apply(&file, rgba)?,
            None => file,
        };
        if self.text_pairs.is_empty() {
            self.output.write_all(&file)?;
        } else {
            let with_text = crate::textmeta::apply_pairs(&file, &self.text_pairs)?;
            self.output.write_all(&with_text)?;
        }
        self.output.flush()?;
        self.trailer_written = true;
        Ok(())
    }

    /// Stores `loop_count` (the APNG `acTL` `num_plays`: plays, `0` =
    /// forever), `background_color` (written as the `bKGD` chunk, see
    /// `crate::background`) and every
    /// pair whose key PNG can spell as a text keyword — the
    /// predefined keywords under the framework's names (`title`,
    /// `artist`, `description`, `copyright`, `date`, `software`,
    /// `disclaimer`, `warning`, `source`, `comment`), any other valid
    /// keyword under itself. The pairs become `tEXt` chunks (`zTXt`
    /// when long, `iTXt` when the value is not Latin-1) ahead of the
    /// image data; a text chunk the packet already carries under a
    /// named key stays when a pair repeats its value and is removed
    /// otherwise, so handing over the pairs the demuxer reported
    /// changes nothing.
    fn set_metadata(&mut self, metadata: &[(String, String)]) -> Result<()> {
        self.metadata_loop_count = None;
        self.background = None;
        self.text_pairs.clear();
        for (k, v) in metadata {
            if k == "loop_count" {
                self.metadata_loop_count = Some(parse_loop_count(v)?);
            } else if k == crate::background::KEY {
                self.background = Some(crate::background::parse(v)?);
            } else if crate::textmeta::carries_key(k) {
                self.text_pairs.push((k.clone(), v.clone()));
            }
        }
        Ok(())
    }

    fn carries_metadata_key(&self, key: &str) -> bool {
        key == "loop_count" || key == crate::background::KEY || crate::textmeta::carries_key(key)
    }
}

/// `file` with its `acTL` `num_plays` set to `plays` (and that chunk's
/// CRC recomputed); a still (no `acTL`) has no loop count and comes
/// back unchanged.
fn with_num_plays(file: &[u8], plays: u32) -> Result<Vec<u8>> {
    let mut out = file.to_vec();
    let mut pos = PNG_MAGIC.len();
    while pos + 12 <= out.len() {
        let len = u32::from_be_bytes([out[pos], out[pos + 1], out[pos + 2], out[pos + 3]]) as usize;
        let end = pos
            .checked_add(12 + len)
            .filter(|&e| e <= out.len())
            .ok_or_else(|| Error::invalid("PNG muxer: truncated chunk in packet"))?;
        if &out[pos + 4..pos + 8] == b"acTL" && len == 8 {
            let mut data = [0u8; 8];
            data.copy_from_slice(&out[pos + 8..pos + 16]);
            data[4..8].copy_from_slice(&plays.to_be_bytes());
            let mut chunk = Vec::with_capacity(20);
            write_chunk(&mut chunk, b"acTL", &data);
            out.splice(pos..end, chunk);
            break;
        }
        pos = end;
    }
    Ok(out)
}

/// Take N standalone-PNG packets produced by the demuxer's APNG split (or
/// N stills) and assemble them into a single APNG file: the first
/// frame's `IDAT` becomes the default image when its region is the whole
/// canvas, the others' become `fdAT`s, each behind its `fcTL`. A packet
/// carrying an `fcTL` (the demuxer's frame packets) keeps its frame
/// region offset, `dispose_op` and `blend_op`; a plain still is a frame
/// at 0, 0 with `APNG_DISPOSE_OP_NONE` / `APNG_BLEND_OP_SOURCE`. The
/// canvas is the stream's `width × height` (the first packet's size
/// when the stream has none). Each frame's delay is its packet
/// `duration` in the packet's `time_base` (the stream's when the packet
/// carries none), written as the `delay_num / delay_den` fraction of
/// that tick (see [`fctl_delay`]); `num_plays` is `plays` (`0` when
/// `None`).
fn merge_still_packets_to_apng(
    packets: &[Packet],
    stream: &StreamInfo,
    plays: Option<u32>,
) -> Result<Vec<u8>> {
    use crate::apng::{Actl, Blend, Disposal, Fctl};

    if packets.is_empty() {
        return Err(Error::invalid("PNG muxer: empty packet list"));
    }

    // Parse each packet's IHDR + IDATs.
    struct ParsedStill {
        ihdr: Ihdr,
        idat: Vec<u8>,
        delay: (u16, u16),
        fctl: Option<Fctl>,
    }
    // The first packet's other chunks in its order, as `(type, body,
    // after IDAT)`: the palette and transparency, and what the file
    // says about itself (colour, text, physical size, …).
    let mut file_chunks: Vec<([u8; 4], &[u8], bool)> = Vec::new();
    let mut stills: Vec<ParsedStill> = Vec::new();
    let first_chunks = parse_all_chunks(&packets[0].data)?;
    let mut seen_idat = false;
    for c in &first_chunks {
        match &c.chunk_type {
            b"IDAT" => seen_idat = true,
            b"IHDR" | b"IEND" | b"acTL" | b"fcTL" | b"fdAT" => {}
            ty => file_chunks.push((*ty, c.data, seen_idat)),
        }
    }
    for p in packets {
        let chunks = parse_all_chunks(&p.data)?;
        let ihdr = Ihdr::parse(
            chunks
                .iter()
                .find(|c| c.is_type(b"IHDR"))
                .ok_or_else(|| Error::invalid("PNG muxer: packet missing IHDR"))?
                .data,
        )?;
        let fctl = match chunks.iter().find(|c| c.is_type(b"fcTL")) {
            Some(c) => Some(Fctl::parse(c.data)?),
            None => None,
        };
        let mut idat = Vec::new();
        for c in &chunks {
            if c.is_type(b"IDAT") {
                idat.extend_from_slice(c.data);
            }
        }
        let tb = if p.time_base.0.num > 0 && p.time_base.0.den > 0 {
            p.time_base
        } else {
            stream.time_base
        };
        stills.push(ParsedStill {
            ihdr,
            idat,
            delay: fctl_delay(p.duration.unwrap_or(1), tb),
            fctl,
        });
    }

    // The canvas: the stream geometry, else the first frame's; every
    // frame shares its colour type, bit depth and interlace (each frame
    // "utilizes the same bit depth, color type, compression method,
    // filter method, interlace method, and palette (if any) as the
    // static image", §11.3.6.3).
    let first = stills[0].ihdr;
    let (cw, ch) = match (stream.params.width, stream.params.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (w, h),
        _ => (first.width, first.height),
    };
    let canvas_ihdr = Ihdr {
        width: cw,
        height: ch,
        ..first
    };
    for (i, s) in stills.iter().enumerate() {
        if (s.ihdr.colour_type, s.ihdr.bit_depth, s.ihdr.interlace)
            != (first.colour_type, first.bit_depth, first.interlace)
        {
            return Err(Error::invalid(format!(
                "PNG muxer: frame {i} is colour type {} / {}-bit / interlace {}, \
                 frame 0 is {} / {}-bit / {}; APNG frames share one layout",
                s.ihdr.colour_type,
                s.ihdr.bit_depth,
                s.ihdr.interlace,
                first.colour_type,
                first.bit_depth,
                first.interlace
            )));
        }
    }
    let fctls: Vec<Fctl> = stills
        .iter()
        .map(|s| {
            let (x, y, dispose, blend) = match &s.fctl {
                Some(f) => (f.x_offset, f.y_offset, f.dispose_op, f.blend_op),
                None => (0, 0, Disposal::None, Blend::Source),
            };
            let f = Fctl::new(0, s.ihdr.width, s.ihdr.height)
                .with_offset(x, y)
                .with_delay(s.delay.0, s.delay.1)
                .with_dispose_op(dispose)
                .with_blend_op(blend);
            f.validate_within_canvas(cw, ch)?;
            Ok(f)
        })
        .collect::<Result<_>>()?;
    // The first frame is the default image when it covers the canvas.
    let first_is_default = fctls[0].x_offset == 0
        && fctls[0].y_offset == 0
        && fctls[0].width == cw
        && fctls[0].height == ch;

    let actl = Actl::new(stills.len() as u32, plays.unwrap_or(0));

    let mut out = Vec::new();
    out.extend_from_slice(&PNG_MAGIC);
    write_chunk(&mut out, b"IHDR", &canvas_ihdr.to_bytes());
    write_chunk(&mut out, b"acTL", &actl.to_bytes());
    // The first packet's chunks from before its image data, in its
    // order (`PLTE` / `tRNS` among them).
    for (ty, data, _) in file_chunks.iter().filter(|(_, _, after)| !after) {
        write_chunk(&mut out, ty, data);
    }
    if !first_is_default {
        write_chunk(
            &mut out,
            b"IDAT",
            &crate::encoder::zero_image_idat(&canvas_ihdr)?,
        );
    }

    let mut seq: u32 = 0;
    for (i, (s, f)) in stills.iter().zip(&fctls).enumerate() {
        let mut fctl = *f;
        fctl.sequence_number = seq;
        write_chunk(&mut out, b"fcTL", &fctl.to_bytes());
        seq += 1;
        if i == 0 && first_is_default {
            write_chunk(&mut out, b"IDAT", &s.idat);
        } else {
            let payload = crate::apng::build_fdat(seq, &s.idat);
            write_chunk(&mut out, b"fdAT", &payload);
            seq += 1;
        }
    }
    for (ty, data, _) in file_chunks.iter().filter(|(_, _, after)| *after) {
        write_chunk(&mut out, ty, data);
    }
    write_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apng::{Blend, Disposal, Fctl};

    /// Assemble a single-frame APNG whose `fcTL` carries the supplied frame
    /// region over a fixed `canvas_w × canvas_h` 8-bit RGBA canvas, then walk
    /// it through the same `build_apng_packets` path the demuxer uses.
    fn demux_one_frame_apng(
        canvas_w: u32,
        canvas_h: u32,
        fctl: &Fctl,
    ) -> Result<Vec<oxideav_core::Packet>> {
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&canvas_w.to_be_bytes());
        ihdr.extend_from_slice(&canvas_h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // depth 8, RGBA, deflate/none/none

        let mut actl = Vec::new();
        actl.extend_from_slice(&1u32.to_be_bytes()); // num_frames
        actl.extend_from_slice(&0u32.to_be_bytes()); // num_plays

        let mut out = Vec::new();
        out.extend_from_slice(&PNG_MAGIC);
        write_chunk(&mut out, b"IHDR", &ihdr);
        write_chunk(&mut out, b"acTL", &actl);
        write_chunk(&mut out, b"fcTL", &fctl.to_bytes());
        // A one-byte IDAT placeholder is enough — the bounds gate fires
        // before any pixel data is touched.
        write_chunk(&mut out, b"IDAT", &[0u8]);
        write_chunk(&mut out, b"IEND", &[]);

        let chunks = parse_all_chunks(&out)?;
        build_apng_packets(&out, &chunks, TimeBase::new(1, 100))
    }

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
    fn demux_accepts_in_bounds_frame_region() {
        // A frame that exactly fills the canvas demuxes to one packet.
        let pkts = demux_one_frame_apng(8, 8, &region_fctl(0, 0, 8, 8)).unwrap();
        assert_eq!(pkts.len(), 1);
    }

    #[test]
    fn demux_rejects_frame_region_past_canvas() {
        // x_offset + width = 4 + 8 = 12 > canvas width 8 → §11.3.6.1 reject.
        assert!(demux_one_frame_apng(8, 8, &region_fctl(4, 0, 8, 8)).is_err());
        // y_offset + height = 4 + 8 = 12 > canvas height 8 → reject.
        assert!(demux_one_frame_apng(8, 8, &region_fctl(0, 4, 8, 8)).is_err());
    }

    #[test]
    fn demux_rejects_zero_extent_frame() {
        assert!(demux_one_frame_apng(8, 8, &region_fctl(0, 0, 0, 8)).is_err());
    }

    /// Assemble a raw APNG byte stream with the supplied chunk layout, then
    /// run only the placement gate over its parsed chunks.
    fn placement_ok(chunk_types: &[&[u8; 4]]) -> bool {
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&4u32.to_be_bytes());
        ihdr.extend_from_slice(&4u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut actl = Vec::new();
        actl.extend_from_slice(&1u32.to_be_bytes());
        actl.extend_from_slice(&0u32.to_be_bytes());

        let mut out = Vec::new();
        out.extend_from_slice(&PNG_MAGIC);
        write_chunk(&mut out, b"IHDR", &ihdr);
        for ty in chunk_types {
            match *ty {
                b"acTL" => write_chunk(&mut out, b"acTL", &actl),
                b"IDAT" => write_chunk(&mut out, b"IDAT", &[0u8]),
                other => write_chunk(&mut out, other, &[]),
            }
        }
        write_chunk(&mut out, b"IEND", &[]);
        let chunks = parse_all_chunks(&out).unwrap();
        validate_apng_chunk_placement(&chunks).is_ok()
    }

    #[test]
    fn fctl_delay_keeps_the_stream_tick_when_the_fields_hold_it() {
        // 100 / 200 / 50 ms in a 1/1000 stream: the stream's denominator.
        assert_eq!(fctl_delay(100, TimeBase::new(1, 1000)), (100, 1000));
        assert_eq!(fctl_delay(200, TimeBase::new(1, 1000)), (200, 1000));
        assert_eq!(fctl_delay(50, TimeBase::new(1, 1000)), (50, 1000));
        assert_eq!(fctl_delay(33, TimeBase::new(1, 1000)), (33, 1000));
        // Centiseconds and frame-rate ticks.
        assert_eq!(fctl_delay(10, TimeBase::new(1, 100)), (10, 100));
        assert_eq!(fctl_delay(1, TimeBase::new(1, 30)), (1, 30));
        assert_eq!(fctl_delay(2, TimeBase::new(1001, 30000)), (2002, 30000));
        // Reduced only when a field overflows: 2 s at 1/90000.
        assert_eq!(fctl_delay(180_000, TimeBase::new(1, 90_000)), (2, 1));
        // Too fine a denominator is approximated at 65535; a huge delay saturates.
        let (n, d) = fctl_delay(1, TimeBase::new(1, 90_000));
        assert_eq!(d, 65_535);
        assert_eq!(n, 1);
        assert_eq!(fctl_delay(70_000, TimeBase::new(1, 1)), (65_535, 1));
        assert_eq!(fctl_delay(0, TimeBase::new(1, 1000)), (0, 1000));
    }

    #[test]
    fn fctl_ticks_are_exact_under_the_lcm_tick() {
        let f = |n: u16, d: u16| Fctl {
            sequence_number: 0,
            width: 1,
            height: 1,
            x_offset: 0,
            y_offset: 0,
            delay_num: n,
            delay_den: d,
            dispose_op: Disposal::None,
            blend_op: Blend::Source,
        };
        assert_eq!(fctl_ticks(&f(1, 10), TimeBase::new(1, 20)), 2);
        assert_eq!(fctl_ticks(&f(1, 20), TimeBase::new(1, 20)), 1);
        assert_eq!(fctl_ticks(&f(33, 1000), TimeBase::new(1, 1000)), 33);
        assert_eq!(
            fctl_ticks(&f(0, 100), TimeBase::new(1, 100)),
            1,
            "zero delay = one tick"
        );
        // Rounding under the fallback tick.
        assert_eq!(fctl_ticks(&f(1, 3), TimeBase::new(1, 1000)), 333);
        assert_eq!(lcm(10, 20), 20);
        assert_eq!(lcm(100, 1000), 1000);
        assert_eq!(lcm(7, 13), 91);
    }

    #[test]
    fn placement_accepts_actl_before_idat() {
        assert!(placement_ok(&[b"acTL", b"IDAT"]));
    }

    #[test]
    fn placement_rejects_actl_after_idat() {
        // §4.9.1: acTL must come before any IDAT.
        assert!(!placement_ok(&[b"IDAT", b"acTL"]));
    }

    #[test]
    fn placement_rejects_duplicate_actl() {
        // §5.6: acTL "Multiple OK? No".
        assert!(!placement_ok(&[b"acTL", b"acTL", b"IDAT"]));
    }
}
