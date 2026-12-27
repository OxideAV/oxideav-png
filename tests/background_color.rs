//! `bKGD` as the container's `background_color` metadata: the demuxer
//! reports the chunk as straight RGBA in hexadecimal and the muxer
//! writes the pair back as a `bKGD` chunk in the file's colour type.
#![cfg(feature = "registry")]

use std::io::{Cursor, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};

use oxideav_core::{Packet, RuntimeContext, StreamInfo};
use oxideav_png::{
    Bkgd, DecodeOptions, EncodeOptions, Palette, PngImage, PngMetadata, PngPixelFormat,
    decode_with, encode, parse_metadata,
};

const KEY: &str = "background_color";

struct SharedWriter(Arc<Mutex<Cursor<Vec<u8>>>>);

impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.lock().unwrap().flush()
    }
}

impl Seek for SharedWriter {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.0.lock().unwrap().seek(pos)
    }
}

fn context() -> RuntimeContext {
    let mut ctx = RuntimeContext::new();
    oxideav_png::register(&mut ctx);
    ctx
}

fn demux(ctx: &RuntimeContext, file: &[u8]) -> (StreamInfo, Vec<(String, String)>, Vec<Packet>) {
    let mut dm = ctx
        .containers
        .open_demuxer("png", Box::new(Cursor::new(file.to_vec())), &ctx.codecs)
        .unwrap();
    let stream = dm.streams()[0].clone();
    let meta = dm.metadata().to_vec();
    let mut pkts = Vec::new();
    while let Ok(p) = dm.next_packet() {
        pkts.push(p);
    }
    (stream, meta, pkts)
}

fn background(ctx: &RuntimeContext, file: &[u8]) -> Option<String> {
    demux(ctx, file)
        .1
        .into_iter()
        .find(|(k, _)| k == KEY)
        .map(|(_, v)| v)
}

/// Remux `file` with what its demuxer reported, `value` as the
/// `background_color` pair.
fn remux(ctx: &RuntimeContext, file: &[u8], value: &str) -> oxideav_core::Result<Vec<u8>> {
    let (stream, mut meta, pkts) = demux(ctx, file);
    meta.retain(|(k, _)| k != KEY);
    meta.push((KEY.to_string(), value.to_string()));
    let shared = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let mut m = ctx.containers.open_muxer(
        "png",
        Box::new(SharedWriter(Arc::clone(&shared))),
        std::slice::from_ref(&stream),
    )?;
    m.set_metadata(&meta)?;
    m.write_header()?;
    for p in &pkts {
        m.write_packet(p)?;
    }
    m.write_trailer()?;
    drop(m);
    Ok(Arc::try_unwrap(shared)
        .unwrap()
        .into_inner()
        .unwrap()
        .into_inner())
}

fn image(format: PngPixelFormat) -> PngImage {
    let bpp = match format {
        PngPixelFormat::Gray8 | PngPixelFormat::Pal8 => 1,
        PngPixelFormat::Ya8 | PngPixelFormat::Gray16Le => 2,
        PngPixelFormat::Rgb24 => 3,
        PngPixelFormat::Rgba | PngPixelFormat::Ya16Le => 4,
        PngPixelFormat::Rgb48Le => 6,
        _ => 8,
    };
    let data: Vec<u8> = (0..4 * 3 * bpp).map(|i| (i % 2) as u8).collect();
    let img = PngImage::packed(4, 3, format, 4 * bpp, data).unwrap();
    if format == PngPixelFormat::Pal8 {
        img.with_palette(Palette::from_rgb(
            &[0, 0, 0, 250, 10, 20, 0, 255, 0, 30, 60, 90],
            None,
        ))
    } else {
        img
    }
}

fn file(format: PngPixelFormat, bkgd: Option<Bkgd>, bit_depth: Option<u8>) -> Vec<u8> {
    let opts = EncodeOptions::new()
        .with_metadata(PngMetadata::default().with_bkgd(bkgd))
        .with_bit_depth(bit_depth);
    encode(&image(format), &opts).unwrap()
}

#[test]
fn demuxer_reports_bkgd_as_rgba_hex() {
    let ctx = context();
    use PngPixelFormat::*;
    let cases: [(PngPixelFormat, Bkgd, Option<u8>, &str); 9] = [
        (Rgb24, Bkgd::Rgb(0x10, 0x80, 0xFF), None, "#1080ffff"),
        (Rgba, Bkgd::Rgb(0, 0, 0), None, "#000000ff"),
        // 16-bit samples that are 8-bit values widened keep the short form.
        (
            Rgb48Le,
            Bkgd::Rgb(0x1010, 0x8080, 0xFFFF),
            None,
            "#1080ffff",
        ),
        (
            Rgba64Le,
            Bkgd::Rgb(0x1234, 0, 0xFFFF),
            None,
            "#12340000ffffffff",
        ),
        (Gray8, Bkgd::Grayscale(0x40), None, "#404040ff"),
        // A 2-bit grey level 2 of 3 is two thirds of full scale.
        (Gray8, Bkgd::Grayscale(2), Some(2), "#aaaaaaff"),
        (Gray8, Bkgd::Grayscale(1), Some(1), "#ffffffff"),
        (Ya16Le, Bkgd::Grayscale(0x0102), None, "#010201020102ffff"),
        (Pal8, Bkgd::Palette(1), None, "#fa0a14ff"),
    ];
    for (format, bkgd, depth, expected) in cases {
        let f = file(format, Some(bkgd), depth);
        assert_eq!(
            background(&ctx, &f).as_deref(),
            Some(expected),
            "{format:?} {bkgd:?}"
        );
    }
    // No chunk, no pair.
    assert_eq!(background(&ctx, &file(Rgb24, None, None)), None);
}

#[test]
fn muxer_writes_the_pair_as_bkgd_in_the_files_colour_type() {
    let ctx = context();
    use PngPixelFormat::*;
    let cases: [(PngPixelFormat, Option<u8>, &str, Bkgd); 9] = [
        (Rgb24, None, "#1080ff", Bkgd::Rgb(0x10, 0x80, 0xFF)),
        (Rgba, None, "#1080ff40", Bkgd::Rgb(0x10, 0x80, 0xFF)),
        (Rgb48Le, None, "1080FFFF", Bkgd::Rgb(0x1010, 0x8080, 0xFFFF)),
        (
            Rgba64Le,
            None,
            "#12340000ffffffff",
            Bkgd::Rgb(0x1234, 0, 0xFFFF),
        ),
        // 16-bit value into an 8-bit file: rounded to nearest.
        (Rgb24, None, "#12f0000080ffffff", Bkgd::Rgb(0x13, 0, 0x80)),
        (Gray8, None, "#404040ff", Bkgd::Grayscale(0x40)),
        (Gray8, Some(2), "#aaaaaaff", Bkgd::Grayscale(2)),
        // Not a grey: the luma, 587 / 1000 of full scale for pure green.
        (Ya8, None, "#00ff00", Bkgd::Grayscale(150)),
        // The nearest palette entry.
        (Pal8, None, "#f00000", Bkgd::Palette(1)),
    ];
    for (format, depth, value, expected) in cases {
        let plain = file(format, None, depth);
        let out = remux(&ctx, &plain, value).unwrap();
        assert_eq!(
            parse_metadata(&out).unwrap().bkgd,
            Some(expected),
            "{format:?} {value}"
        );
        // After PLTE, before IDAT: the strict chunk rules hold.
        decode_with(&out, &DecodeOptions::new().with_strict(true)).unwrap();
        // The pixels are untouched.
        assert_eq!(
            oxideav_png::decode(&out).unwrap().as_bytes(),
            oxideav_png::decode(&plain).unwrap().as_bytes()
        );
    }
}

#[test]
fn the_reported_pair_muxes_back_byte_for_byte() {
    let ctx = context();
    for (format, bkgd) in [
        (PngPixelFormat::Rgb24, Bkgd::Rgb(1, 2, 3)),
        (PngPixelFormat::Rgba64Le, Bkgd::Rgb(0x1234, 5, 6)),
        (PngPixelFormat::Gray8, Bkgd::Grayscale(77)),
        // Entry 3 repeats nothing; an index is kept as it is.
        (PngPixelFormat::Pal8, Bkgd::Palette(3)),
    ] {
        let f = file(format, Some(bkgd), None);
        let value = background(&ctx, &f).unwrap();
        assert_eq!(remux(&ctx, &f, &value).unwrap(), f, "{format:?}");
    }
    // Another colour replaces the chunk: still one bKGD.
    let f = file(PngPixelFormat::Rgb24, Some(Bkgd::Rgb(1, 2, 3)), None);
    let out = remux(&ctx, &f, "#0a0b0c").unwrap();
    assert_eq!(
        parse_metadata(&out).unwrap().bkgd,
        Some(Bkgd::Rgb(10, 11, 12))
    );
    assert_eq!(background(&ctx, &out).as_deref(), Some("#0a0b0cff"));
    decode_with(&out, &DecodeOptions::new().with_strict(true)).unwrap();
}

/// `bKGD` has no alpha: a fully transparent value is "no background".
#[test]
fn a_transparent_value_writes_no_chunk() {
    let ctx = context();
    let with = file(PngPixelFormat::Rgba, Some(Bkgd::Rgb(1, 2, 3)), None);
    let without = file(PngPixelFormat::Rgba, None, None);
    let out = remux(&ctx, &with, "#00000000").unwrap();
    assert_eq!(parse_metadata(&out).unwrap().bkgd, None);
    assert_eq!(background(&ctx, &out), None);
    assert_eq!(remux(&ctx, &without, "#11223300").unwrap(), without);
}

#[test]
fn a_value_that_is_not_a_colour_is_refused() {
    let ctx = context();
    let f = file(PngPixelFormat::Rgb24, None, None);
    for bad in ["", "white", "#12345", "#1234567", "#gggggg", "12 34 56"] {
        let err = remux(&ctx, &f, bad).expect_err(bad);
        assert!(
            matches!(err, oxideav_core::Error::InvalidData(_)),
            "{bad:?}: {err:?}"
        );
    }
}

#[test]
fn the_muxer_says_it_carries_the_key() {
    let ctx = context();
    let (stream, _, _) = demux(&ctx, &file(PngPixelFormat::Rgb24, None, None));
    let m = ctx
        .containers
        .open_muxer(
            "png",
            Box::new(Cursor::new(Vec::new())),
            std::slice::from_ref(&stream),
        )
        .unwrap();
    assert!(m.carries_metadata_key(KEY));
    assert!(m.carries_metadata_key("loop_count"));
}

/// In an assembled animation the chunk goes ahead of the first frame's
/// `fcTL` and image data, and the pair is not mistaken for text.
#[test]
fn an_animation_keeps_its_background_through_a_remux() {
    let ctx = context();
    let frames: Vec<PngImage> = (0..3u8)
        .map(|i| PngImage::from_rgba8(4, 3, vec![i * 40; 48]).unwrap())
        .collect();
    let apng = oxideav_png::encode_apng(&frames, 5, 2).unwrap();
    let out = remux(&ctx, &apng, "#336699").unwrap();
    assert_eq!(
        parse_metadata(&out).unwrap().bkgd,
        Some(Bkgd::Rgb(0x33, 0x66, 0x99))
    );
    assert!(parse_metadata(&out).unwrap().texts.is_empty());
    decode_with(&out, &DecodeOptions::new().with_strict(true)).unwrap();
    let info = oxideav_png::parse_apng(&out).unwrap();
    assert_eq!((info.frames.len(), info.actl.num_plays), (3, 2));
    let (_, meta, _) = demux(&ctx, &out);
    assert!(meta.contains(&(KEY.to_string(), "#336699ff".to_string())));
    assert!(meta.contains(&("loop_count".to_string(), "2".to_string())));
    // And once more with what the demuxer said: nothing moves.
    assert_eq!(remux(&ctx, &out, "#336699ff").unwrap(), out);
}
