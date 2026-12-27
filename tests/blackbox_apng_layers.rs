//! Layered APNG against tools run as opaque processes: `ffmpeg`,
//! Pillow (`python3` with `PIL`) and, for the `bKGD` chunk, ImageMagick
//! (`magick`); each check is skipped when its tool is not installed.
//!
//! * Files this crate writes from layers — offsets, the three
//!   disposals, both blend modes, a first frame that is the default
//!   image and one behind a blank default image, a play count, a
//!   `bKGD` — are played by the tools to the pictures this crate's own
//!   decoder shows, and report the same play count and background.
//! * Animations the tools write come out of the `layers` decoder
//!   option as rectangles whose records, composited by the small
//!   player below, give the pictures the tool shows for its own file;
//!   their play count is the `loop_count` the demuxer reports.
//!
//! Two things observed of `ffmpeg` 9.0.1 shape the checks. It refuses
//! a file whose default image is not part of the animation ("Not yet
//! implemented"), so that form is checked with Pillow only. And it
//! shows a full-canvas frame that is both drawn `APNG_BLEND_OP_OVER` and disposed
//! `APNG_DISPOSE_OP_BACKGROUND` without the canvas under the frame's
//! transparent pixels, where W3C PNG3 §11.3.6.2 applies the disposal
//! after the frame's delay; Pillow 13 and this crate show the canvas.
//! The list played by `ffmpeg` leaves that one combination out.
#![cfg(feature = "registry")]

use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;

use oxideav_core::{
    BlobKind, CodecId, CodecParameters, Frame, MetadataBlob, PixelFormat, RuntimeContext,
    VideoFrame, VideoPlane,
};

const KIND: BlobKind = BlobKind::from_static("image-layer");

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("apng-layers");
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir.join(name)
}

/// The first `frames` pictures `ffmpeg` shows for the APNG at `path`,
/// as RGBA.
fn ffmpeg_pictures(path: &PathBuf, frames: usize, w: u32, h: u32) -> Vec<Vec<u8>> {
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-f", "apng", "-i"])
        .arg(path)
        .args(["-frames:v", &frames.to_string()])
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .output()
        .expect("run ffmpeg");
    assert!(
        out.status.success(),
        "ffmpeg refused {}: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let size = (w * h * 4) as usize;
    assert_eq!(out.stdout.len() % size, 0, "whole pictures");
    out.stdout.chunks_exact(size).map(<[u8]>::to_vec).collect()
}

/// What Pillow reads from the APNG at `path`: its loop count, whether
/// it has a default image outside the animation, and the picture shown
/// for each animation frame.
/// `None` when `python3` or Pillow is not installed.
fn pillow_read(path: &PathBuf, w: u32, h: u32) -> Option<(String, bool, Vec<Vec<u8>>)> {
    const SCRIPT: &str = r#"
import sys
from PIL import Image
im = Image.open(sys.argv[1])
n = getattr(im, "n_frames", 1)
out = sys.stdout.buffer
out.write(("%s|%s\n" % (im.info.get("loop"), im.info.get("default_image"))).encode())
for i in range(n):
    im.seek(i)
    out.write(im.convert("RGBA").tobytes())
"#;
    let out = python(&["-I", "-c", SCRIPT], path)?;
    let nl = out.iter().position(|&b| b == b'\n').expect("header line");
    let head = String::from_utf8_lossy(&out[..nl]).into_owned();
    let mut fields = head.split('|').map(str::to_string);
    let (plays, default) = (fields.next().unwrap(), fields.next().unwrap() == "True");
    let size = (w * h * 4) as usize;
    assert_eq!((out.len() - nl - 1) % size, 0, "whole pictures");
    let mut pictures: Vec<Vec<u8>> = out[nl + 1..]
        .chunks_exact(size)
        .map(<[u8]>::to_vec)
        .collect();
    if default {
        // Pillow lists the default image first.
        pictures.remove(0);
    }
    Some((plays, default, pictures))
}

/// Run `python3 args… path`; its stdout, or `None` when `python3` or
/// Pillow is missing.
fn python(args: &[&str], path: &PathBuf) -> Option<Vec<u8>> {
    let has_pillow = Command::new("python3")
        .args(["-I", "-c", "import PIL"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !has_pillow {
        return None;
    }
    let out = Command::new("python3")
        .args(args)
        .arg(path)
        .output()
        .expect("run python3");
    assert!(
        out.status.success(),
        "Pillow refused {}: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    Some(out.stdout)
}

fn context() -> RuntimeContext {
    let mut ctx = RuntimeContext::new();
    oxideav_png::register(&mut ctx);
    ctx
}

/// `(x, y, w, h, disposal code, blending code)` of the record: codes
/// as the record stores them (disposal 1 none / 2 background / 3
/// previous; blending 0 over / 1 source).
type Rect = (u32, u32, u32, u32, u8, u8);

/// A layer: its record and its own RGBA pixels.
type Layer = (Rect, Vec<u8>);

fn record(&(x, y, w, h, dispose, blend): &Rect) -> MetadataBlob {
    let mut r = vec![1, dispose, blend, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    for v in [x, y, w, h] {
        r.extend_from_slice(&v.to_le_bytes());
    }
    MetadataBlob::new(KIND, r)
}

fn rect_of(record: &[u8]) -> Rect {
    assert_eq!(record.len(), 28);
    assert_eq!((record[0], record[3]), (1, 0));
    assert_eq!(&record[4..12], &[0; 8], "the stream's canvas");
    let word = |i: usize| u32::from_le_bytes(record[i..i + 4].try_into().unwrap());
    (word(12), word(16), word(20), word(24), record[1], record[2])
}

/// Play layers on a `w × h` RGBA canvas by the record's rules; the
/// picture shown for each. Pixels must be opaque or fully transparent
/// (no partial blend is computed here).
fn play(w: u32, h: u32, layers: &[(Rect, Vec<u8>)]) -> Vec<Vec<u8>> {
    let mut canvas = vec![0u8; (w * h * 4) as usize];
    let mut shown = Vec::new();
    for (i, ((x, y, lw, lh, dispose, blend), pixels)) in layers.iter().enumerate() {
        let before = canvas.clone();
        for row in 0..*lh {
            for col in 0..*lw {
                let s = &pixels[((row * lw + col) * 4) as usize..][..4];
                let at = (((y + row) * w + x + col) * 4) as usize;
                assert!(s[3] == 0 || s[3] == 255, "binary alpha only");
                // The first frame is drawn on a cleared canvas.
                if *blend == 1 || i == 0 || s[3] == 255 {
                    canvas[at..at + 4].copy_from_slice(s);
                }
            }
        }
        shown.push(canvas.clone());
        // Previous on the first frame restores the cleared canvas.
        let dispose = if i == 0 && *dispose == 3 { 2 } else { *dispose };
        for row in 0..*lh {
            let at = (((y + row) * w + x) * 4) as usize;
            let run = (*lw * 4) as usize;
            match dispose {
                2 => canvas[at..at + run].fill(0),
                3 => canvas[at..at + run].copy_from_slice(&before[at..at + run]),
                _ => {}
            }
        }
    }
    shown
}

/// A `w × h` sprite: opaque, coloured by `seed`, with a transparent
/// diagonal band so OVER and SOURCE differ.
fn sprite(w: u32, h: u32, seed: u8) -> Vec<u8> {
    let mut data = Vec::new();
    for y in 0..h {
        for x in 0..w {
            if (x + y) % 5 == 0 {
                data.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                data.extend_from_slice(&[
                    seed.wrapping_mul(40).wrapping_add(x as u8 * 3),
                    seed.wrapping_mul(90).wrapping_add(y as u8 * 5),
                    255 - seed.wrapping_mul(25),
                    255,
                ]);
            }
        }
    }
    data
}

fn encode(ctx: &RuntimeContext, w: u32, h: u32, layers: &[(Rect, Vec<u8>)], plays: u32) -> Vec<u8> {
    let mut params = CodecParameters::video(CodecId::new("png"));
    params.width = Some(w);
    params.height = Some(h);
    params.pixel_format = Some(PixelFormat::Rgba);
    params.options = params.options.set("loop_count", plays.to_string());
    let mut enc = ctx.codecs.first_encoder(&params).unwrap();
    for (rect, pixels) in layers {
        let frame = VideoFrame {
            pts: Some(0),
            planes: vec![VideoPlane {
                stride: rect.2 as usize * 4,
                data: pixels.clone(),
            }],
        }
        .with_blob(record(rect));
        enc.send_frame(&Frame::Video(frame)).unwrap();
    }
    enc.flush().unwrap();
    enc.receive_packet().unwrap().data
}

/// Demux `file` and decode it with the `layers` option.
fn layers_of(ctx: &RuntimeContext, file: &[u8]) -> (u32, u32, Option<String>, Vec<Layer>) {
    let mut dm = ctx
        .containers
        .open_demuxer("png", Box::new(Cursor::new(file.to_vec())), &ctx.codecs)
        .unwrap();
    let loop_count = dm
        .metadata()
        .iter()
        .find(|(k, _)| k == "loop_count")
        .map(|(_, v)| v.clone());
    let mut params = dm.streams()[0].params.clone();
    let (w, h) = (params.width.unwrap(), params.height.unwrap());
    let format = params.pixel_format.unwrap();
    params.options = params.options.set("layers", "true");
    let mut dec = ctx.codecs.first_decoder(&params).unwrap();
    let mut out = Vec::new();
    while let Ok(pkt) = dm.next_packet() {
        dec.send_packet(&pkt).unwrap();
        let Frame::Video(v) = dec.receive_frame().unwrap() else {
            unreachable!()
        };
        let rect = rect_of(&v.blob(&KIND).expect("a layer record").data);
        let plane = &v.image_planes()[0].data;
        let rgba = match format {
            PixelFormat::Rgba => plane.clone(),
            PixelFormat::Rgb24 => plane
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 255])
                .collect(),
            other => panic!("unexpected layout {other:?}"),
        };
        assert_eq!(rgba.len(), (rect.2 * rect.3 * 4) as usize);
        out.push((rect, rgba));
    }
    (w, h, loop_count, out)
}

fn our_pictures(file: &[u8]) -> Vec<Vec<u8>> {
    oxideav_png::decode_apng(file)
        .unwrap()
        .frames
        .iter()
        .map(|f| f.image.as_bytes().unwrap().to_vec())
        .collect()
}

/// Seven layers: every disposal with either blend mode, regions and
/// full canvases.
fn seven_layers(w: u32, h: u32) -> Vec<(Rect, Vec<u8>)> {
    let rects: [Rect; 7] = [
        (0, 0, w, h, 1, 1),
        (5, 4, 12, 9, 1, 0),
        (20, 10, 15, 15, 2, 1),
        (8, 2, 20, 20, 3, 0),
        (0, 0, w, h, 2, 0),
        (30, 20, 10, 10, 3, 1),
        (1, 1, 6, 28, 1, 0),
    ];
    rects
        .iter()
        .enumerate()
        .map(|(i, r)| (*r, sprite(r.2, r.3, i as u8 + 1)))
        .collect()
}

#[test]
fn the_layered_files_we_write_play_the_same_elsewhere() {
    let ctx = context();
    let (w, h) = (40u32, 30u32);
    let full = seven_layers(w, h);
    // The same animation started by a region: a blank default image
    // outside the animation.
    let region_first: Vec<(Rect, Vec<u8>)> = full[1..].to_vec();
    // For ffmpeg: the OVER + BACKGROUND frame left in place instead
    // (see the file notes).
    let mut for_ffmpeg = full.clone();
    for_ffmpeg[4].0.4 = 1;

    for (name, layers, plays, hidden, ffmpeg) in [
        ("first-frame-default.png", &full, 2u32, false, false),
        ("blank-default.png", &region_first, 0, true, false),
        ("for-ffmpeg.png", &for_ffmpeg, 7, false, true),
    ] {
        let file = encode(&ctx, w, h, layers, plays);
        let expected = play(w, h, layers);
        assert_eq!(our_pictures(&file), expected, "{name}: own decoder");
        // The records read back from the file are the ones sent.
        let (_, _, loop_count, back) = layers_of(&ctx, &file);
        assert_eq!(loop_count, Some(plays.to_string()));
        assert_eq!(&back, layers, "{name}: layers read back");

        let path = scratch(name);
        std::fs::write(&path, &file).unwrap();
        if ffmpeg && have_ffmpeg() {
            let theirs = ffmpeg_pictures(&path, layers.len(), w, h);
            assert_eq!(theirs.len(), layers.len(), "{name}: ffmpeg frame count");
            for (i, (t, e)) in theirs.iter().zip(&expected).enumerate() {
                assert!(t == e, "{name}: frame {i} differs in ffmpeg");
            }
        }
        match pillow_read(&path, w, h) {
            Some((their_plays, default, theirs)) => {
                assert_eq!(their_plays, plays.to_string(), "{name}: Pillow loop");
                assert_eq!(default, hidden, "{name}: Pillow default image");
                assert_eq!(theirs.len(), layers.len(), "{name}: Pillow frame count");
                for (i, (t, e)) in theirs.iter().zip(&expected).enumerate() {
                    assert!(t == e, "{name}: frame {i} differs in Pillow");
                }
            }
            None => eprintln!("Pillow not installed: {name} not checked with it"),
        }
        let _ = std::fs::remove_file(&path);
    }
}

/// The "Background color" line of `magick identify -verbose`; `None`
/// when ImageMagick is not installed.
fn magick_background(path: &PathBuf) -> Option<String> {
    let out = Command::new("magick")
        .args(["identify", "-verbose"])
        .arg(path)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        text.contains("png:bKGD: chunk was found"),
        "magick found no bKGD in {}",
        path.display()
    );
    text.lines()
        .find_map(|l| l.trim().strip_prefix("Background color: "))
        .map(str::to_string)
}

/// The muxer's `bKGD` from the `background_color` pair as ImageMagick
/// reads it, and its `num_plays` from `loop_count` as Pillow does.
#[test]
fn the_background_and_play_count_the_muxer_writes_are_read_elsewhere() {
    let ctx = context();
    let (w, h) = (40u32, 30u32);
    let layers = seven_layers(w, h);
    let file = encode(&ctx, w, h, &layers, 0);
    // Remux the frames with a play count and a background.
    let mut dm = ctx
        .containers
        .open_demuxer("png", Box::new(Cursor::new(file)), &ctx.codecs)
        .unwrap();
    let stream = dm.streams()[0].clone();
    let path = scratch("background.png");
    let mut mx = ctx
        .containers
        .open_muxer(
            "png",
            Box::new(std::fs::File::create(&path).unwrap()),
            std::slice::from_ref(&stream),
        )
        .unwrap();
    mx.set_metadata(&[
        ("loop_count".to_string(), "4".to_string()),
        ("background_color".to_string(), "#204060ff".to_string()),
    ])
    .unwrap();
    mx.write_header().unwrap();
    while let Ok(pkt) = dm.next_packet() {
        mx.write_packet(&pkt).unwrap();
    }
    mx.write_trailer().unwrap();
    drop(mx);
    let expected = play(w, h, &layers);
    assert_eq!(our_pictures(&std::fs::read(&path).unwrap()), expected);
    match pillow_read(&path, w, h) {
        Some((plays, default, theirs)) => {
            assert_eq!(plays, "4");
            assert!(!default);
            assert!(theirs == expected);
        }
        None => eprintln!("Pillow not installed: skipped"),
    }
    match magick_background(&path) {
        Some(colour) => assert_eq!(colour, "srgb(32,64,96)"),
        None => eprintln!("magick not installed: skipped"),
    }
    let _ = std::fs::remove_file(&path);
}

/// `bKGD` chunks ImageMagick writes, in three colour types, as the
/// demuxer's `background_color`.
#[test]
fn magick_backgrounds_are_the_demuxers_background_color() {
    let ctx = context();
    for (name, args, expected) in [
        (
            "magick-rgb8.png",
            &["-background", "#204060", "-define", "png:color-type=2"][..],
            "#204060ff",
        ),
        (
            "magick-rgba16.png",
            &[
                "-background",
                "#204060",
                "-depth",
                "16",
                "-define",
                "png:color-type=6",
                "-define",
                "png:bit-depth=16",
            ][..],
            "#204060ff",
        ),
        (
            "magick-grey8.png",
            &[
                "-background",
                "gray(40%)",
                "-depth",
                "8",
                "-define",
                "png:color-type=0",
                "-define",
                "png:bit-depth=8",
            ][..],
            "#666666ff",
        ),
    ] {
        let path = scratch(name);
        let made = Command::new("magick")
            .args(["-size", "5x4", "gradient:"])
            .args(args)
            .arg(&path)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("magick not installed: skipped");
            return;
        }
        let file = std::fs::read(&path).unwrap();
        let dm = ctx
            .containers
            .open_demuxer("png", Box::new(Cursor::new(file)), &ctx.codecs)
            .unwrap();
        let colour = dm
            .metadata()
            .iter()
            .find(|(k, _)| k == "background_color")
            .map(|(_, v)| v.clone());
        assert_eq!(colour.as_deref(), Some(expected), "{name}");
        let _ = std::fs::remove_file(&path);
    }
}

/// An animation Pillow writes with stated disposals and blend modes,
/// with and without a default image outside the animation.
#[test]
fn a_pillow_animation_comes_out_as_its_layers() {
    const SCRIPT: &str = r#"
import sys
from PIL import Image, ImageDraw
hidden = sys.argv[1] == "hidden"
frames = []
for i in range(6):
    im = Image.new("RGBA", (48, 36), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    if i == 0:
        d.rectangle([0, 0, 47, 35], fill=(20, 40, 160, 255))
    d.rectangle([4 + 6 * i, 6 + 2 * i, 14 + 6 * i, 16 + 2 * i], fill=(250, 200 - 30 * i, 10, 255))
    frames.append(im)
frames[0].save(sys.argv[2], format="PNG", save_all=True, append_images=frames[1:],
               loop=5, duration=[40, 50, 60, 70, 80, 90],
               disposal=[0, 1, 2, 0, 1, 2], blend=[0, 1, 1, 0, 1, 0],
               default_image=hidden)
"#;
    let ctx = context();
    for mode in ["shown", "hidden"] {
        let path = scratch(&format!("from-pillow-{mode}.png"));
        if python(&["-I", "-c", SCRIPT, mode], &path).is_none() {
            eprintln!("Pillow not installed: skipped");
            return;
        }
        let file = std::fs::read(&path).unwrap();
        let info = oxideav_png::parse_apng(&file).unwrap();
        assert_eq!(info.first_frame_is_default, mode == "shown");

        let (w, h, loop_count, layers) = layers_of(&ctx, &file);
        assert_eq!((w, h), (48, 36));
        assert_eq!(loop_count.as_deref(), Some("5"), "{mode}");
        // With a default image outside the animation Pillow keeps the
        // first picture for it and animates the rest.
        let animated = if mode == "hidden" { 5 } else { 6 };
        assert_eq!(layers.len(), animated, "{mode}");
        assert!(
            layers.iter().any(|(r, _)| r.2 < w || r.3 < h),
            "{mode}: only full canvases, the check would prove nothing"
        );
        assert!(
            layers.iter().any(|(r, _)| r.4 == 2),
            "{mode}: a background disposal"
        );
        assert!(
            layers.iter().any(|(r, _)| r.4 == 3),
            "{mode}: a previous disposal"
        );
        assert!(
            layers.iter().any(|(r, _)| r.5 == 0),
            "{mode}: an OVER frame"
        );
        let played = play(w, h, &layers);
        let (_, default, theirs) = pillow_read(&path, w, h).unwrap();
        assert_eq!(default, mode == "hidden");
        assert_eq!(theirs.len(), played.len(), "{mode}");
        for (i, (p, t)) in played.iter().zip(&theirs).enumerate() {
            assert!(
                p == t,
                "{mode}: frame {i}: the records do not play to Pillow's picture"
            );
        }
        assert_eq!(our_pictures(&file), played, "{mode}: composited decode");

        // Written again from those layers: the same layers, the same
        // pictures in Pillow.
        let again = encode(&ctx, w, h, &layers, 5);
        assert_eq!(layers_of(&ctx, &again).3, layers, "{mode}");
        std::fs::write(&path, &again).unwrap();
        let (plays, _, theirs_again) = pillow_read(&path, w, h).unwrap();
        assert_eq!(plays, "5");
        assert!(
            theirs_again == theirs,
            "{mode}: Pillow on the re-encoded file"
        );
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn an_ffmpeg_animation_comes_out_as_its_layers() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not installed: skipped");
        return;
    }
    let ctx = context();
    let path = scratch("from-ffmpeg.png");
    // A test card with a running counter: most of each frame repeats.
    let status = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg("testsrc=size=64x48:rate=10:duration=0.8,format=rgba")
        .args(["-plays", "3", "-f", "apng"])
        .arg(&path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success());
    let file = std::fs::read(&path).unwrap();

    let (w, h, loop_count, layers) = layers_of(&ctx, &file);
    assert_eq!((w, h), (64, 48));
    // `-plays 3`: three plays, as `acTL` num_plays states them.
    assert_eq!(loop_count.as_deref(), Some("3"));
    assert_eq!(layers.len(), 8);
    for (rect, _) in &layers {
        assert!(rect.0 + rect.2 <= w && rect.1 + rect.3 <= h);
        assert!((1..=3).contains(&rect.4) && rect.5 <= 1);
    }
    assert!(
        layers.iter().skip(1).any(|(r, _)| r.2 < w || r.3 < h),
        "ffmpeg wrote only full canvases: the check would prove nothing"
    );
    let played = play(w, h, &layers);
    let theirs = ffmpeg_pictures(&path, layers.len(), w, h);
    assert_eq!(theirs.len(), layers.len());
    for (i, (p, t)) in played.iter().zip(&theirs).enumerate() {
        assert!(
            p == t,
            "frame {i}: the records do not play to ffmpeg's picture"
        );
    }
    assert_eq!(our_pictures(&file), played, "composited decode");

    // Re-encoded from those layers, the file keeps them and ffmpeg
    // shows the same pictures.
    let again = encode(&ctx, w, h, &layers, 3);
    assert_eq!(layers_of(&ctx, &again).3, layers);
    let path2 = scratch("from-ffmpeg-again.png");
    std::fs::write(&path2, &again).unwrap();
    assert!(ffmpeg_pictures(&path2, layers.len(), w, h) == theirs);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&path2);
}
