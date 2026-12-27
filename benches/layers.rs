//! Animation through the framework registry: what a frame costs when
//! the decoder composites it onto the canvas (the default), when it
//! hands out the file's own sub-rectangles with their `image-layer`
//! record (the `layers` decoder option), and what the encoder pays for
//! full canvases and for layers.
//!
//! A plain `fn main` harness (`harness = false`): every case prints its
//! median wall-clock time, the heap allocations of one run and the
//! bytes they asked for, as a Markdown table row.
//!
//! ```text
//! cargo bench --bench layers
//! PNG_BENCH_REPS=31 cargo bench --bench layers
//! ```
//!
//! The animation is synthetic: a 512×512 RGBA canvas, one full-canvas
//! frame and 23 sprites of 96×96 cycling through the three disposals
//! and the two blend modes.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use oxideav_core::{
    BlobKind, CodecId, CodecParameters, Frame, MetadataBlob, Packet, PixelFormat, RuntimeContext,
    VideoFrame, VideoPlane,
};
use oxideav_png::apng::{Blend, Disposal};
use oxideav_png::{ApngFrameSpec, PngImage, PngPixelFormat, encode_apng_frames};

struct Counting;

static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

// SAFETY: every method forwards to `System` with the caller's own
// arguments; the counters are plain atomics.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size() as u64, Relaxed);
        // SAFETY: the caller's layout, handed through unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size() as u64, Relaxed);
        // SAFETY: the caller's layout, handed through unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Relaxed);
        BYTES.fetch_add(new_size as u64, Relaxed);
        // SAFETY: `ptr` came from `System` with this layout.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

const CANVAS: u32 = 512;
const SPRITE: u32 = 96;
const FRAMES: u32 = 24;

fn reps() -> usize {
    std::env::var("PNG_BENCH_REPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(15)
        .max(1)
}

/// Median milliseconds, allocations and bytes asked for of one run.
fn measure<T>(mut f: impl FnMut() -> T) -> (f64, u64, u64) {
    let (a0, b0) = (ALLOCATIONS.load(Relaxed), BYTES.load(Relaxed));
    std::hint::black_box(f());
    let allocations = ALLOCATIONS.load(Relaxed) - a0;
    let bytes = BYTES.load(Relaxed) - b0;
    let mut times: Vec<f64> = (0..reps())
        .map(|_| {
            let t = Instant::now();
            std::hint::black_box(f());
            t.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    times.sort_by(f64::total_cmp);
    (times[times.len() / 2], allocations, bytes)
}

fn row(name: &str, m: Option<(f64, u64, u64)>) {
    match m {
        Some((ms, allocations, bytes)) => println!(
            "| {name} | {ms:.2} | {:.0} | {allocations} | {bytes} |",
            f64::from(FRAMES) / (ms / 1e3)
        ),
        None => println!("| {name} | n/a | | | |"),
    }
}

fn hash(x: u32, y: u32, c: u32) -> u32 {
    let mut h = x
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add(y.wrapping_mul(0x85EB_CA77))
        .wrapping_add(c.wrapping_mul(0xC2B2_AE3D));
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^ (h >> 12)
}

/// A `w × h` RGBA picture: smooth gradients with a little noise, a
/// transparent border two pixels wide when `sprite`.
fn picture(w: u32, h: u32, seed: u32, sprite: bool) -> Vec<u8> {
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let n = hash(x, y, seed) & 7;
            let edge = sprite && (x < 2 || y < 2 || x >= w - 2 || y >= h - 2);
            data.extend_from_slice(&[
                ((x * 255 / w) + n) as u8,
                ((y * 255 / h) + n) as u8,
                (((x + y + seed * 9) & 255) + n) as u8,
                if edge { 0 } else { 255 },
            ]);
        }
    }
    data
}

/// `(x, y, w, h, dispose, blend, pixels)` of every frame.
type Layer = (u32, u32, u32, u32, Disposal, Blend, Vec<u8>);

fn layers() -> Vec<Layer> {
    let mut out = vec![(
        0,
        0,
        CANVAS,
        CANVAS,
        Disposal::None,
        Blend::Source,
        picture(CANVAS, CANVAS, 0, false),
    )];
    for i in 1..FRAMES {
        let dispose = [Disposal::None, Disposal::Background, Disposal::Previous][(i % 3) as usize];
        let blend = [Blend::Over, Blend::Source][(i % 2) as usize];
        let span = CANVAS - SPRITE;
        out.push((
            (i * 37) % span,
            (i * 53) % span,
            SPRITE,
            SPRITE,
            dispose,
            blend,
            picture(SPRITE, SPRITE, i, true),
        ));
    }
    out
}

fn animation(layers: &[Layer]) -> Vec<u8> {
    let frames: Vec<ApngFrameSpec> = layers
        .iter()
        .map(|(x, y, w, h, dispose, blend, data)| {
            let image = PngImage::packed(
                *w,
                *h,
                PngPixelFormat::Rgba,
                (*w * 4) as usize,
                data.clone(),
            )
            .unwrap();
            ApngFrameSpec::new(image)
                .with_x_offset(*x)
                .with_y_offset(*y)
                .with_delay_num(4)
                .with_dispose_op(*dispose)
                .with_blend_op(*blend)
        })
        .collect();
    encode_apng_frames(CANVAS, CANVAS, None, &frames, 0).unwrap()
}

/// The colour samples of an RGBA picture.
fn rgb_of(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect()
}

/// [`animation`] with the alpha channel dropped: a colour type 2 file.
fn animation_rgb(layers: &[Layer]) -> Vec<u8> {
    let frames: Vec<ApngFrameSpec> = layers
        .iter()
        .map(|(x, y, w, h, dispose, blend, data)| {
            let image = PngImage::packed(
                *w,
                *h,
                PngPixelFormat::Rgb24,
                (*w * 3) as usize,
                rgb_of(data),
            )
            .unwrap();
            ApngFrameSpec::new(image)
                .with_x_offset(*x)
                .with_y_offset(*y)
                .with_delay_num(4)
                .with_dispose_op(*dispose)
                .with_blend_op(*blend)
        })
        .collect();
    encode_apng_frames(CANVAS, CANVAS, None, &frames, 0).unwrap()
}

/// Demux `file` and decode every packet; the bytes of all planes.
fn decode_all(ctx: &RuntimeContext, file: &[u8], layers: bool) -> usize {
    let mut dm = ctx
        .containers
        .open_demuxer("png", Box::new(Cursor::new(file.to_vec())), &ctx.codecs)
        .unwrap();
    let mut params = dm.streams()[0].params.clone();
    if layers {
        params.options = params.options.set("layers", "true");
    }
    let mut dec = ctx.codecs.first_decoder(&params).unwrap();
    let mut total = 0;
    while let Ok(pkt) = dm.next_packet() {
        dec.send_packet(&pkt).unwrap();
        let Frame::Video(v) = dec.receive_frame().unwrap() else {
            unreachable!()
        };
        total += v.image_planes()[0].data.len();
    }
    total
}

fn encoder_params() -> CodecParameters {
    let mut p = CodecParameters::video(CodecId::new("png"));
    p.width = Some(CANVAS);
    p.height = Some(CANVAS);
    p.pixel_format = Some(PixelFormat::Rgba);
    p
}

/// The `image-layer` record (see `oxideav_png::layer`), canvas words 0.
fn record(x: u32, y: u32, w: u32, h: u32, dispose: Disposal, blend: Blend) -> MetadataBlob {
    let mut b = vec![
        1,
        match dispose {
            Disposal::None => 1,
            Disposal::Background => 2,
            Disposal::Previous => 3,
        },
        u8::from(blend == Blend::Source),
        0,
    ];
    for v in [0, 0, x, y, w, h] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    MetadataBlob::new(BlobKind::from_static("image-layer"), b)
}

/// One encoder, every frame, one packet. `None` when the encoder
/// refuses the frames (a build without layer support).
fn encode_all(ctx: &RuntimeContext, frames: &[VideoFrame]) -> Option<Packet> {
    let mut enc = ctx.codecs.first_encoder(&encoder_params()).unwrap();
    for f in frames {
        enc.send_frame(&Frame::Video(f.clone())).ok()?;
    }
    enc.flush().ok()?;
    enc.receive_packet().ok()
}

fn main() {
    let mut ctx = RuntimeContext::new();
    oxideav_png::register(&mut ctx);
    let layers = layers();
    let file = animation(&layers);

    println!(
        "{FRAMES} frames on a {CANVAS}×{CANVAS} RGBA canvas ({} bytes), {} runs each",
        file.len(),
        reps()
    );
    println!("| case | ms | frames/s | allocations | bytes asked for |");
    println!("|---|---:|---:|---:|---:|");
    row(
        "demux + decode, composited (default)",
        Some(measure(|| decode_all(&ctx, &file, false))),
    );
    let layered = decode_all(&ctx, &file, true) < decode_all(&ctx, &file, false);
    row(
        "demux + decode, `layers`",
        layered.then(|| measure(|| decode_all(&ctx, &file, true))),
    );

    // The same frames without an alpha channel (colour type 2). The
    // sprites leave cleared regions showing, so the composited canvas
    // carries alpha; full-canvas frames cannot, and neither can a still:
    // those two stay in the file's own layout.
    let opaque_sprites = animation_rgb(&layers);
    row(
        "RGB sprites: demux + decode, composited",
        Some(measure(|| decode_all(&ctx, &opaque_sprites, false))),
    );
    row(
        "RGB sprites: demux + decode, `layers`",
        Some(measure(|| decode_all(&ctx, &opaque_sprites, true))),
    );
    let whole: Vec<Layer> = (0..FRAMES)
        .map(|i| {
            let dispose =
                [Disposal::None, Disposal::Background, Disposal::Previous][(i % 3) as usize];
            let blend = [Blend::Over, Blend::Source][(i % 2) as usize];
            let data = picture(CANVAS, CANVAS, i, false);
            (0, 0, CANVAS, CANVAS, dispose, blend, data)
        })
        .collect();
    let opaque_whole = animation_rgb(&whole);
    row(
        "RGB full canvases: demux + decode, composited",
        Some(measure(|| decode_all(&ctx, &opaque_whole, false))),
    );
    let still = oxideav_png::encode(
        &PngImage::packed(
            CANVAS,
            CANVAS,
            PngPixelFormat::Rgb24,
            (CANVAS * 3) as usize,
            rgb_of(&picture(CANVAS, CANVAS, 0, false)),
        )
        .unwrap(),
        &oxideav_png::EncodeOptions::default(),
    )
    .unwrap();
    row(
        "RGB still: demux + decode (one frame)",
        Some(measure(|| decode_all(&ctx, &still, false))),
    );

    // Full canvases, as the composited decode hands them out.
    let full: Vec<VideoFrame> = (0..FRAMES)
        .map(|i| VideoFrame {
            pts: Some(i64::from(i)),
            planes: vec![VideoPlane {
                stride: (CANVAS * 4) as usize,
                data: picture(CANVAS, CANVAS, i, false),
            }],
        })
        .collect();
    row(
        "encode, full canvases (default)",
        Some(measure(|| encode_all(&ctx, &full).unwrap().data.len())),
    );
    let sprites: Vec<VideoFrame> = layers
        .iter()
        .enumerate()
        .map(|(i, (x, y, w, h, dispose, blend, data))| {
            VideoFrame {
                pts: Some(i as i64),
                planes: vec![VideoPlane {
                    stride: (*w * 4) as usize,
                    data: data.clone(),
                }],
            }
            .with_blob(record(*x, *y, *w, *h, *dispose, *blend))
        })
        .collect();
    row(
        "encode, layers",
        encode_all(&ctx, &sprites)
            .is_some()
            .then(|| measure(|| encode_all(&ctx, &sprites).unwrap().data.len())),
    );
}
