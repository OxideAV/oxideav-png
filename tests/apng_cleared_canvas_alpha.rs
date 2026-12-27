//! An animation in a colour type without alpha that shows the cleared
//! output buffer is composited with an alpha channel.
//!
//! W3C PNG3 §4.9.3 / §11.3.6.2: the output buffer starts each play
//! "fully transparent black" and `APNG_DISPOSE_OP_BACKGROUND` clears a
//! frame's region back to it. A greyscale, truecolour or indexed file
//! with no `tRNS` way of saying "transparent" has nothing to write
//! those pixels with, so its composited pictures come out in the
//! layout with an alpha channel added — decided once for the stream
//! from the `fcTL` records, never per frame. Animations that never
//! show the cleared buffer, files that can key it, and stills keep
//! the stored layout.
#![cfg(feature = "registry")]

use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;

use oxideav_core::{CodecId, CodecParameters, Frame, PixelFormat, RuntimeContext, VideoFrame};
use oxideav_png::chunk::write_chunk;
use oxideav_png::{PngPixelFormat, decode_apng, parse_apng};

const SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

fn zlib(raw: &[u8]) -> Vec<u8> {
    compcol::vec::compress_to_vec_with::<compcol::zlib::Zlib>(
        raw,
        compcol::zlib::EncoderConfig { level: 6 },
    )
    .expect("zlib compress")
}

/// `(x, y, w, h, dispose_op, blend_op)` of a frame.
type Region = (u32, u32, u32, u32, u8, u8);

/// A hand-built animation: colour type, bit depth (8 or 16), palette
/// and `tRNS` bytes, whether a default image sits outside the
/// animation, and the frame regions.
struct Anim<'a> {
    w: u32,
    h: u32,
    colour_type: u8,
    depth: u8,
    plte: Option<&'a [u8]>,
    trns: Option<&'a [u8]>,
    hidden_default: bool,
    frames: &'a [Region],
}

impl Anim<'_> {
    fn channels(&self) -> usize {
        match self.colour_type {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            _ => 4,
        }
    }

    /// The samples of pixel `(x, y)` (canvas coordinates) of frame
    /// `i`: opaque, different in every frame and at every position.
    /// An indexed file uses indices 1.. of an 8-entry palette.
    fn samples(&self, i: usize, x: u32, y: u32) -> Vec<u16> {
        let v = (i as u32 * 37 + x * 5 + y * 11) as u16;
        if self.colour_type == 3 {
            return vec![1 + v % 7];
        }
        let max = if self.depth == 16 { 65535 } else { 255 };
        let mut s: Vec<u16> = (0..self.channels() as u16)
            .map(|c| (v.wrapping_mul(259).wrapping_add(c * 4001) % max) + 1)
            .collect();
        if matches!(self.colour_type, 4 | 6) {
            *s.last_mut().unwrap() = max;
        }
        s
    }

    fn image_data(&self, i: usize, (x, y, w, h, ..): Region) -> Vec<u8> {
        let mut raw = Vec::new();
        for row in 0..h {
            raw.push(0); // filter None
            for col in 0..w {
                for s in self.samples(i, x + col, y + row) {
                    if self.depth == 16 {
                        raw.extend_from_slice(&s.to_be_bytes());
                    } else {
                        raw.push(s as u8);
                    }
                }
            }
        }
        zlib(&raw)
    }

    fn file(&self) -> Vec<u8> {
        let mut out = SIG.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&self.w.to_be_bytes());
        ihdr.extend_from_slice(&self.h.to_be_bytes());
        ihdr.extend_from_slice(&[self.depth, self.colour_type, 0, 0, 0]);
        write_chunk(&mut out, b"IHDR", &ihdr);
        let mut actl = (self.frames.len() as u32).to_be_bytes().to_vec();
        actl.extend_from_slice(&0u32.to_be_bytes());
        write_chunk(&mut out, b"acTL", &actl);
        if let Some(p) = self.plte {
            write_chunk(&mut out, b"PLTE", p);
        }
        if let Some(t) = self.trns {
            write_chunk(&mut out, b"tRNS", t);
        }
        if self.hidden_default {
            let whole = (0, 0, self.w, self.h, 0, 0);
            write_chunk(&mut out, b"IDAT", &self.image_data(99, whole));
        }
        let mut seq = 0u32;
        for (i, &region) in self.frames.iter().enumerate() {
            let (x, y, w, h, dispose, blend) = region;
            let mut fctl = Vec::new();
            for v in [seq, w, h, x, y] {
                fctl.extend_from_slice(&v.to_be_bytes());
            }
            fctl.extend_from_slice(&[0, 1, 0, 10, dispose, blend]);
            seq += 1;
            write_chunk(&mut out, b"fcTL", &fctl);
            let data = self.image_data(i, region);
            if i == 0 && !self.hidden_default {
                write_chunk(&mut out, b"IDAT", &data);
            } else {
                let mut fdat = seq.to_be_bytes().to_vec();
                seq += 1;
                fdat.extend_from_slice(&data);
                write_chunk(&mut out, b"fdAT", &fdat);
            }
        }
        write_chunk(&mut out, b"IEND", &[]);
        out
    }

    /// One drawn pixel in the alpha form of the stored layout: the
    /// samples (a palette entry looked up) and full alpha,
    /// little-endian for 16 bits.
    fn widened(&self, samples: &[u16]) -> Vec<u8> {
        if self.colour_type == 3 {
            let e = usize::from(samples[0]) * 3;
            let p = self.plte.unwrap();
            let a = self
                .trns
                .and_then(|t| t.get(usize::from(samples[0])).copied())
                .unwrap_or(255);
            return vec![p[e], p[e + 1], p[e + 2], a];
        }
        let mut out = Vec::new();
        for &s in samples {
            if self.depth == 16 {
                out.extend_from_slice(&s.to_le_bytes());
            } else {
                out.push(s as u8);
            }
        }
        out.extend(std::iter::repeat_n(255, usize::from(self.depth / 8)));
        out
    }

    /// The pictures of the animation in the alpha form: every drawn
    /// pixel opaque, every cleared one all zero. Frame pixels here are
    /// opaque, so both blend modes replace the region.
    fn played_with_alpha(&self) -> Vec<Vec<u8>> {
        let (w, h) = (self.w as usize, self.h as usize);
        let mut canvas: Vec<Option<Vec<u16>>> = vec![None; w * h];
        let mut shown = Vec::new();
        for (i, &(x, y, fw, fh, dispose, _)) in self.frames.iter().enumerate() {
            let before = canvas.clone();
            let at = |row: u32, col: u32| (y + row) as usize * w + (x + col) as usize;
            for row in 0..fh {
                for col in 0..fw {
                    canvas[at(row, col)] = Some(self.samples(i, x + col, y + row));
                }
            }
            let zero = vec![0u8; self.widened(&self.samples(0, 0, 0)).len()];
            shown.push(
                canvas
                    .iter()
                    .flat_map(|p| match p {
                        Some(s) => self.widened(s),
                        None => zero.clone(),
                    })
                    .collect(),
            );
            let dispose = if i == 0 && dispose == 2 { 1 } else { dispose };
            for row in 0..fh {
                for col in 0..fw {
                    match dispose {
                        1 => canvas[at(row, col)] = None,
                        2 => canvas[at(row, col)] = before[at(row, col)].clone(),
                        _ => {}
                    }
                }
            }
        }
        shown
    }
}

const W: u32 = 12;
const H: u32 = 9;

/// A full first frame, a region disposed of to background, and a
/// frames elsewhere: the cleared region shows in the third and fourth
/// pictures.
const HOLE: [Region; 4] = [
    (0, 0, W, H, 0, 0),
    (2, 1, 5, 4, 1, 1),
    (8, 5, 3, 3, 2, 0),
    (0, 0, 2, 2, 0, 1),
];

/// Regions over a kept canvas: nothing is ever cleared in view.
const KEPT: [Region; 4] = [
    (0, 0, W, H, 0, 0),
    (2, 1, 5, 4, 1, 1),
    (1, 0, 7, 6, 0, 0),
    (0, 0, 2, 2, 2, 1),
];

const PALETTE: [u8; 24] = [
    0, 0, 0, 200, 10, 10, 10, 200, 10, 10, 10, 200, 90, 90, 0, 0, 90, 90, 90, 0, 90, 250, 250, 250,
];

fn anim<'a>(colour_type: u8, depth: u8, frames: &'a [Region]) -> Anim<'a> {
    Anim {
        w: W,
        h: H,
        colour_type,
        depth,
        plte: (colour_type == 3).then_some(&PALETTE[..]),
        trns: None,
        hidden_default: false,
        frames,
    }
}

fn context() -> RuntimeContext {
    let mut ctx = RuntimeContext::new();
    oxideav_png::register(&mut ctx);
    ctx
}

/// What the registry gives for `file`: the stream parameters, the
/// frames, and the decoder's own word on their layout before the first
/// frame and after the last, with its change counter.
struct Decoded {
    params: CodecParameters,
    frames: Vec<VideoFrame>,
    stated_before: Option<PixelFormat>,
    stated_after: Option<PixelFormat>,
    generation: u64,
}

fn through_registry(ctx: &RuntimeContext, file: &[u8], layers: bool) -> Decoded {
    let mut dm = ctx
        .containers
        .open_demuxer("png", Box::new(Cursor::new(file.to_vec())), &ctx.codecs)
        .unwrap();
    let params = dm.streams()[0].params.clone();
    let mut decoder_params = params.clone();
    if layers {
        decoder_params.options = decoder_params.options.set("layers", "true");
    }
    let mut dec = ctx.codecs.first_decoder(&decoder_params).unwrap();
    let stated_before = dec.output_params().and_then(|p| p.pixel_format);
    let mut frames = Vec::new();
    while let Ok(pkt) = dm.next_packet() {
        dec.send_packet(&pkt).unwrap();
        match dec.receive_frame().unwrap() {
            Frame::Video(v) => frames.push(v),
            other => panic!("not a picture: {other:?}"),
        }
    }
    Decoded {
        params,
        frames,
        stated_before,
        stated_after: dec.output_pixel_format(),
        generation: dec.output_params_generation(),
    }
}

fn planes(frames: &[VideoFrame]) -> Vec<Vec<u8>> {
    frames
        .iter()
        .map(|f| f.image_planes()[0].data.clone())
        .collect()
}

#[test]
fn a_cleared_region_is_transparent_in_every_layout_without_alpha() {
    let ctx = context();
    for (colour_type, depth, stored, with_alpha) in [
        (0, 8, PngPixelFormat::Gray8, PngPixelFormat::Ya8),
        (0, 16, PngPixelFormat::Gray16Le, PngPixelFormat::Ya16Le),
        (2, 8, PngPixelFormat::Rgb24, PngPixelFormat::Rgba),
        (2, 16, PngPixelFormat::Rgb48Le, PngPixelFormat::Rgba64Le),
        (3, 8, PngPixelFormat::Pal8, PngPixelFormat::Rgba),
    ] {
        let a = anim(colour_type, depth, &HOLE);
        let file = a.file();
        let expected = a.played_with_alpha();
        let name = format!("colour type {colour_type}, {depth} bits");

        // The rule, from the frame controls alone.
        let info = parse_apng(&file).unwrap();
        assert_eq!(info.ihdr.output_pixel_format().unwrap(), stored, "{name}");
        assert_eq!(
            info.composited_pixel_format().unwrap(),
            with_alpha,
            "{name}"
        );

        // Standalone.
        let ours = decode_apng(&file).unwrap();
        assert_eq!(ours.pixel_format, with_alpha, "{name}");
        for (i, (f, e)) in ours.frames.iter().zip(&expected).enumerate() {
            assert_eq!(f.image.format(), with_alpha, "{name}");
            assert!(f.image.palette.is_none() && f.image.transparency.is_none());
            assert_eq!(f.image.as_bytes().unwrap(), &e[..], "{name}: frame {i}");
        }
        assert_eq!(ours.frames.len(), expected.len());
        // The third picture shows the region the second was cleared from.
        let bpp = with_alpha.bytes_per_pixel();
        let cleared = (2 * W as usize + 3) * bpp;
        assert!(expected[2][cleared..cleared + bpp].iter().all(|&b| b == 0));
        assert!(expected[1][cleared..cleared + bpp].iter().any(|&b| b != 0));

        // Through the registry: the stream is labelled once, the
        // decoder states the same before its first frame, and nothing
        // changes on the way.
        let got = through_registry(&ctx, &file, false);
        let label = oxideav_png::to_core_pixel_format(with_alpha);
        assert_eq!(got.params.pixel_format, Some(label), "{name}: stream");
        assert_eq!(got.stated_before, Some(label), "{name}: decoder, before");
        assert_eq!(got.stated_after, Some(label), "{name}: decoder, after");
        assert_eq!(got.generation, 0, "{name}");
        assert_eq!(planes(&got.frames), expected, "{name}: registry frames");
        for f in &got.frames {
            assert_eq!(f.image_planes()[0].stride, W as usize * bpp);
            assert!(f.palette().is_none(), "{name}: no palette on RGBA");
        }
    }
}

/// The report: the default decode against the same file's layers
/// composited by the caller on a canvas with alpha.
#[test]
fn the_default_decode_is_the_layers_composited_with_alpha() {
    let ctx = context();
    let a = anim(2, 8, &HOLE);
    let file = a.file();
    let layered = through_registry(&ctx, &file, true);
    // The layers are the stored rectangles in the stored layout; the
    // decoder says so although the stream is labelled for the default
    // decode, and it is the decoder's word that describes its frames.
    assert_eq!(layered.params.pixel_format, Some(PixelFormat::Rgba));
    assert_eq!(layered.stated_before, Some(PixelFormat::Rgb24));
    assert_eq!(layered.stated_after, Some(PixelFormat::Rgb24));
    assert_eq!(layered.generation, 0);
    let mut resolved = layered.params.clone();
    let watch = oxideav_core::OutputParamsWatch::new();
    let mut probe_params = layered.params.clone();
    probe_params.options = probe_params.options.set("layers", "true");
    let probe = ctx.codecs.first_decoder(&probe_params).unwrap();
    watch.prime(probe.as_ref(), &mut resolved);
    assert_eq!(resolved.pixel_format, Some(PixelFormat::Rgb24));

    let mut canvas = vec![0u8; (W * H * 4) as usize];
    let mut shown = Vec::new();
    for (f, &(x, y, w, h, dispose, _)) in layered.frames.iter().zip(&HOLE) {
        let plane = &f.image_planes()[0];
        assert_eq!(plane.stride, w as usize * 3);
        assert_eq!(plane.data.len(), (w * h * 3) as usize);
        let before = canvas.clone();
        for row in 0..h {
            for col in 0..w {
                let s = &plane.data[((row * w + col) * 3) as usize..][..3];
                let at = (((y + row) * W + x + col) * 4) as usize;
                canvas[at..at + 3].copy_from_slice(s);
                canvas[at + 3] = 255;
            }
        }
        shown.push(canvas.clone());
        for row in 0..h {
            let at = (((y + row) * W + x) * 4) as usize;
            let run = (w * 4) as usize;
            match dispose {
                1 => canvas[at..at + run].fill(0),
                2 => canvas[at..at + run].copy_from_slice(&before[at..at + run]),
                _ => {}
            }
        }
    }
    let composited = through_registry(&ctx, &file, false);
    assert_eq!(planes(&composited.frames), shown);
    // Transparent where the second frame was cleared away.
    let at = ((2 * W + 3) * 4) as usize;
    assert_eq!(&shown[2][at..at + 4], &[0, 0, 0, 0]);
}

#[test]
fn a_first_frame_smaller_than_the_canvas_gives_alpha() {
    let ctx = context();
    let frames: [Region; 2] = [(3, 2, 6, 5, 0, 0), (0, 0, 4, 4, 0, 0)];
    let a = Anim {
        hidden_default: true,
        ..anim(2, 8, &frames)
    };
    let file = a.file();
    let expected = a.played_with_alpha();
    assert_eq!(&expected[0][..4], &[0, 0, 0, 0], "outside the first frame");
    let ours = decode_apng(&file).unwrap();
    assert_eq!(ours.pixel_format, PngPixelFormat::Rgba);
    let got = through_registry(&ctx, &file, false);
    assert_eq!(got.params.pixel_format, Some(PixelFormat::Rgba));
    assert_eq!(planes(&got.frames), expected);
    assert_eq!(
        ours.frames
            .iter()
            .map(|f| f.image.as_bytes().unwrap().to_vec())
            .collect::<Vec<_>>(),
        expected
    );
}

/// Animations that never show the cleared buffer keep the stored
/// layout, and their pictures are the stored samples.
#[test]
fn an_animation_that_shows_no_cleared_pixel_keeps_its_layout() {
    let ctx = context();
    let whole: [Region; 3] = [(0, 0, W, H, 1, 0), (0, 0, W, H, 2, 1), (0, 0, W, H, 1, 0)];
    for (colour_type, depth, stored) in [
        (0, 8, PngPixelFormat::Gray8),
        (0, 16, PngPixelFormat::Gray16Le),
        (2, 8, PngPixelFormat::Rgb24),
        (2, 16, PngPixelFormat::Rgb48Le),
        (3, 8, PngPixelFormat::Pal8),
    ] {
        for frames in [&whole[..], &KEPT[..]] {
            let a = anim(colour_type, depth, frames);
            let file = a.file();
            let info = parse_apng(&file).unwrap();
            assert_eq!(info.composited_pixel_format().unwrap(), stored);
            let ours = decode_apng(&file).unwrap();
            assert_eq!(ours.pixel_format, stored);
            // The alpha-form pictures with the alpha dropped (an index
            // for the palette) are the stored-layout pictures.
            let got = through_registry(&ctx, &file, false);
            let label = oxideav_png::to_core_pixel_format(stored);
            assert_eq!(got.params.pixel_format, Some(label));
            assert_eq!(got.stated_before, Some(label));
            assert_eq!(got.generation, 0);
            let standalone: Vec<Vec<u8>> = ours
                .frames
                .iter()
                .map(|f| f.image.as_bytes().unwrap().to_vec())
                .collect();
            assert_eq!(planes(&got.frames), standalone);
            if colour_type != 3 {
                let sample = usize::from(depth / 8);
                let px = stored.bytes_per_pixel();
                for (shown, with_alpha) in standalone.iter().zip(a.played_with_alpha()) {
                    let dropped: Vec<u8> = with_alpha
                        .chunks_exact(px + sample)
                        .flat_map(|p| p[..px].to_vec())
                        .collect();
                    assert_eq!(shown, &dropped);
                }
            } else {
                assert_eq!(got.frames[0].palette().unwrap(), &PALETTE[..]);
            }
        }
    }
}

/// A file that can say "transparent" in its own layout keeps it: the
/// cleared buffer is written with the `tRNS` key or the transparent
/// palette entry, as before.
#[test]
fn a_file_with_a_transparent_key_or_entry_keeps_its_layout() {
    let ctx = context();
    let key = [0u8, 0, 0, 0, 0, 0];
    let rgb = Anim {
        trns: Some(&key),
        ..anim(2, 8, &HOLE)
    };
    let entry = [255u8, 255, 255, 0];
    let indexed = Anim {
        trns: Some(&entry),
        ..anim(3, 8, &HOLE)
    };
    for (a, stored, cleared) in [
        (&rgb, PngPixelFormat::Rgb24, &[0u8, 0, 0][..]),
        (&indexed, PngPixelFormat::Pal8, &[3u8][..]),
    ] {
        let file = a.file();
        assert_eq!(
            parse_apng(&file)
                .unwrap()
                .composited_pixel_format()
                .unwrap(),
            stored
        );
        let ours = decode_apng(&file).unwrap();
        assert_eq!(ours.pixel_format, stored);
        let bpp = stored.bytes_per_pixel();
        let at = (2 * W as usize + 3) * bpp;
        assert_eq!(
            &ours.frames[2].image.as_bytes().unwrap()[at..at + bpp],
            cleared
        );
        let got = through_registry(&ctx, &file, false);
        assert_eq!(
            got.params.pixel_format,
            Some(oxideav_png::to_core_pixel_format(stored))
        );
    }
}

/// Palette entries that are translucent but never fully transparent
/// cannot stand for the cleared buffer: the canvas gets alpha and the
/// entries keep theirs.
#[test]
fn a_palette_without_a_transparent_entry_is_looked_up() {
    let alpha = [255u8, 128, 255, 255, 255, 255, 255, 255];
    let a = Anim {
        trns: Some(&alpha),
        ..anim(3, 8, &HOLE)
    };
    let file = a.file();
    let ours = decode_apng(&file).unwrap();
    assert_eq!(ours.pixel_format, PngPixelFormat::Rgba);
    // The first frame is copied: every pixel is its palette entry.
    assert_eq!(
        ours.frames[0].image.as_bytes().unwrap(),
        &a.played_with_alpha()[0][..]
    );
    let translucent = ours.frames[0]
        .image
        .as_bytes()
        .unwrap()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[3] == 128)
        .count();
    assert!(translucent > 0, "entry 1 keeps its alpha");
    // The third picture still shows the cleared region.
    let at = (2 * W as usize + 3) * 4;
    assert_eq!(
        &ours.frames[2].image.as_bytes().unwrap()[at..at + 4],
        &[0; 4]
    );
}

/// A decoder that is not told the animation needs alpha (stream
/// parameters without the alpha form) keeps the stored layout for the
/// whole animation; one that is told composites with alpha, whoever
/// built the parameters.
#[test]
fn the_stream_pixel_format_selects_the_canvas() {
    let ctx = context();
    let file = anim(2, 8, &HOLE).file();
    let mut dm = ctx
        .containers
        .open_demuxer("png", Box::new(Cursor::new(file.clone())), &ctx.codecs)
        .unwrap();
    let mut packets = Vec::new();
    while let Ok(p) = dm.next_packet() {
        packets.push(p);
    }
    let run = |params: &CodecParameters| -> (Vec<Vec<u8>>, Option<PixelFormat>, u64) {
        let mut dec = ctx.codecs.first_decoder(params).unwrap();
        let mut out = Vec::new();
        for p in &packets {
            dec.send_packet(p).unwrap();
            let Frame::Video(v) = dec.receive_frame().unwrap() else {
                unreachable!()
            };
            out.push(v.image_planes()[0].data.clone());
        }
        (
            out,
            dec.output_pixel_format(),
            dec.output_params_generation(),
        )
    };
    // Bare parameters: the stored layout, one format for every frame.
    let bare = CodecParameters::video(CodecId::new("png"));
    let (frames, stated, generation) = run(&bare);
    assert_eq!(stated, Some(PixelFormat::Rgb24));
    assert_eq!(generation, 0);
    assert!(frames.iter().all(|f| f.len() == (W * H * 3) as usize));
    // The stored layout named: the same.
    let mut named = dm.streams()[0].params.clone();
    named.pixel_format = Some(PixelFormat::Rgb24);
    assert_eq!(run(&named).0, frames);
    // The alpha form named, with or without the stream's header.
    let mut asked = bare.clone();
    asked.pixel_format = Some(PixelFormat::Rgba);
    let (with_alpha, stated, generation) = run(&asked);
    assert_eq!(stated, Some(PixelFormat::Rgba));
    assert_eq!(generation, 0);
    assert_eq!(with_alpha, anim(2, 8, &HOLE).played_with_alpha());
    assert_eq!(run(&dm.streams()[0].params).0, with_alpha);
}

/// A still is untouched: same label, same bytes, whatever the stream
/// parameters ask.
#[test]
fn a_still_keeps_its_layout() {
    let ctx = context();
    let data: Vec<u8> = (0..W * H * 3).map(|i| (i * 7) as u8).collect();
    let image =
        oxideav_png::PngImage::packed(W, H, PngPixelFormat::Rgb24, W as usize * 3, data.clone())
            .unwrap();
    let file = oxideav_png::encode(&image, &oxideav_png::EncodeOptions::default()).unwrap();
    let got = through_registry(&ctx, &file, false);
    assert_eq!(got.params.pixel_format, Some(PixelFormat::Rgb24));
    assert_eq!(got.stated_before, Some(PixelFormat::Rgb24));
    assert_eq!(got.generation, 0);
    assert_eq!(planes(&got.frames), vec![data.clone()]);
    let mut params = got.params.clone();
    params.pixel_format = Some(PixelFormat::Rgba);
    let mut dec = ctx.codecs.first_decoder(&params).unwrap();
    let mut dm = ctx
        .containers
        .open_demuxer("png", Box::new(Cursor::new(file)), &ctx.codecs)
        .unwrap();
    dec.send_packet(&dm.next_packet().unwrap()).unwrap();
    let Frame::Video(v) = dec.receive_frame().unwrap() else {
        unreachable!()
    };
    assert_eq!(v.image_planes()[0].data, data);
    assert_eq!(dec.output_pixel_format(), Some(PixelFormat::Rgb24));
}

/// Stills of different layouts through one decoder: its stated layout
/// follows the frames and the change counter moves once per change.
#[test]
fn stills_of_two_layouts_move_the_change_counter() {
    let ctx = context();
    let still = |format: PngPixelFormat| {
        let bpp = format.bytes_per_pixel();
        let data = vec![7u8; 4 * 3 * bpp];
        let image = oxideav_png::PngImage::packed(4, 3, format, 4 * bpp, data).unwrap();
        oxideav_png::encode(&image, &oxideav_png::EncodeOptions::default()).unwrap()
    };
    let mut dec = ctx
        .codecs
        .first_decoder(&CodecParameters::video(CodecId::new("png")))
        .unwrap();
    assert_eq!(dec.output_pixel_format(), None);
    let mut seen = Vec::new();
    for format in [
        PngPixelFormat::Rgb24,
        PngPixelFormat::Rgb24,
        PngPixelFormat::Rgba,
        PngPixelFormat::Rgba,
        PngPixelFormat::Gray8,
    ] {
        let pkt = oxideav_core::Packet::new(0, oxideav_core::TimeBase::new(1, 100), still(format));
        dec.send_packet(&pkt).unwrap();
        dec.receive_frame().unwrap();
        seen.push((
            dec.output_pixel_format().unwrap(),
            dec.output_params_generation(),
        ));
    }
    assert_eq!(
        seen,
        [
            (PixelFormat::Rgb24, 0),
            (PixelFormat::Rgb24, 0),
            (PixelFormat::Rgba, 1),
            (PixelFormat::Rgba, 1),
            (PixelFormat::Gray8, 2),
        ]
    );
}

/// The composited frames go back into the encoder under the stream's
/// own parameters and play the same; a remux of the packets is the
/// same animation.
#[test]
fn composited_frames_reencode_and_packets_remux() {
    let ctx = context();
    for colour_type in [2u8, 3] {
        let a = anim(colour_type, 8, &HOLE);
        let file = a.file();
        let expected = a.played_with_alpha();
        let got = through_registry(&ctx, &file, false);

        let mut params = CodecParameters::video(CodecId::new("png"));
        params.width = got.params.width;
        params.height = got.params.height;
        params.pixel_format = got.params.pixel_format;
        params.blobs = got.params.blobs.clone();
        let mut enc = ctx.codecs.first_encoder(&params).unwrap();
        for f in &got.frames {
            enc.send_frame(&Frame::Video(f.clone())).unwrap();
        }
        enc.flush().unwrap();
        let again = enc.receive_packet().unwrap().data;
        let back = decode_apng(&again).unwrap();
        assert_eq!(back.pixel_format, PngPixelFormat::Rgba);
        let pictures: Vec<Vec<u8>> = back
            .frames
            .iter()
            .map(|f| f.image.as_bytes().unwrap().to_vec())
            .collect();
        assert_eq!(pictures, expected, "colour type {colour_type}: re-encoded");

        let mut dm = ctx
            .containers
            .open_demuxer("png", Box::new(Cursor::new(file.clone())), &ctx.codecs)
            .unwrap();
        let stream = dm.streams()[0].clone();
        let path = scratch(&format!("remux-{colour_type}.png"));
        let mut mx = ctx
            .containers
            .open_muxer(
                "png",
                Box::new(std::fs::File::create(&path).unwrap()),
                std::slice::from_ref(&stream),
            )
            .unwrap();
        mx.write_header().unwrap();
        while let Ok(pkt) = dm.next_packet() {
            mx.write_packet(&pkt).unwrap();
        }
        mx.write_trailer().unwrap();
        drop(mx);
        let remuxed = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        // Still the file's own colour type, playing the same pictures.
        assert_eq!(remuxed[25], colour_type);
        let replayed = through_registry(&ctx, &remuxed, false);
        assert_eq!(replayed.params.pixel_format, got.params.pixel_format);
        assert_eq!(planes(&replayed.frames), expected);
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("apng-cleared-canvas");
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir.join(name)
}

/// The same truecolour file in two other players, run as opaque
/// processes (skipped when not installed). `ffmpeg` 9.0.1 and Pillow
/// 13 both keep the file's three channels and show the cleared region
/// as opaque black; every pixel a frame has drawn is the same in all
/// three, and the cleared pixels are black in all three — transparent
/// here, where §11.3.6.2 says "fully transparent black".
#[test]
fn other_players_agree_on_every_drawn_pixel() {
    let a = anim(2, 8, &HOLE);
    let file = a.file();
    let ours: Vec<Vec<u8>> = decode_apng(&file)
        .unwrap()
        .frames
        .iter()
        .map(|f| f.image.as_bytes().unwrap().to_vec())
        .collect();
    let path = scratch("hole-rgb.png");
    std::fs::write(&path, &file).unwrap();
    let size = (W * H * 4) as usize;
    let compare = |tool: &str, theirs: &[u8]| {
        assert_eq!(theirs.len(), size * ours.len(), "{tool}: frame count");
        let mut cleared = 0;
        for (i, (t, o)) in theirs.chunks_exact(size).zip(&ours).enumerate() {
            for (tp, op) in t.as_chunks::<4>().0.iter().zip(o.as_chunks::<4>().0) {
                assert_eq!(&tp[..3], &op[..3], "{tool}: frame {i} colour");
                assert!(op[3] == 0 || op[3] == 255);
                cleared += usize::from(op[3] == 0);
            }
        }
        assert_eq!(cleared, 2 * 5 * 4, "the cleared region, in two pictures");
    };

    let ffmpeg = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-f", "apng", "-i"])
        .arg(&path)
        .args(["-frames:v", "4", "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .output();
    match ffmpeg {
        Ok(out) if out.status.success() => compare("ffmpeg", &out.stdout),
        _ => eprintln!("ffmpeg not installed: skipped"),
    }

    const SCRIPT: &str = r#"
import sys
from PIL import Image
im = Image.open(sys.argv[1])
for i in range(im.n_frames):
    im.seek(i)
    sys.stdout.buffer.write(im.convert("RGBA").tobytes())
"#;
    let pillow = Command::new("python3")
        .args(["-I", "-c", SCRIPT])
        .arg(&path)
        .output();
    match pillow {
        Ok(out) if out.status.success() => compare("Pillow", &out.stdout),
        _ => eprintln!("Pillow not installed: skipped"),
    }
    let _ = std::fs::remove_file(&path);
}
