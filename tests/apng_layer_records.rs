//! Animation frames as layers through the registry: the decoder's
//! `layers` option hands out each frame's own `fcTL` rectangle with
//! its `image-layer` record, and the encoder writes frames carrying
//! the record back as `fcTL` rectangles — offset, `dispose_op` and
//! `blend_op` kept, on the stream's canvas.
#![cfg(feature = "registry")]

use std::io::{Cursor, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};

use oxideav_core::{
    BlobKind, CodecId, CodecParameters, Frame, MetadataBlob, Packet, PixelFormat, RuntimeContext,
    StreamInfo, TimeBase, VideoFrame, VideoPlane,
};
use oxideav_png::apng::{Blend, Disposal};
use oxideav_png::chunk::write_chunk;
use oxideav_png::decoder::parse_apng;

const KIND: BlobKind = BlobKind::from_static("image-layer");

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

fn zlib(raw: &[u8]) -> Vec<u8> {
    compcol::vec::compress_to_vec_with::<compcol::zlib::Zlib>(
        raw,
        compcol::zlib::EncoderConfig { level: 6 },
    )
    .unwrap()
}

/// RGBA8 frame data: `w × h` pixels of `px`, filter None.
fn frame_z(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
    let mut row = vec![0u8];
    row.extend(px.repeat(w as usize));
    zlib(&row.repeat(h as usize))
}

/// `(x, y, w, h, dispose_op, blend_op, pixel)` per frame, the ops as
/// the `fcTL` codes.
type Spec = (u32, u32, u32, u32, u8, u8, [u8; 4]);

const W: u32 = 8;
const H: u32 = 6;

fn fctl_body(seq: u32, &(x, y, w, h, d, b, _): &Spec) -> Vec<u8> {
    let mut f = seq.to_be_bytes().to_vec();
    for v in [w, h, x, y] {
        f.extend_from_slice(&v.to_be_bytes());
    }
    f.extend_from_slice(&3u16.to_be_bytes());
    f.extend_from_slice(&100u16.to_be_bytes());
    f.extend_from_slice(&[d, b]);
    f
}

fn ihdr_body(w: u32, h: u32) -> Vec<u8> {
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    ihdr
}

/// An 8×6 RGBA APNG of `frames`, `plays` plays. With `hidden_default`
/// the IDAT is a default image outside the animation (all zero) and
/// every frame is an `fdAT` frame; otherwise frame 0 (which must cover
/// the canvas) is the default image.
fn apng(frames: &[Spec], plays: u32, hidden_default: bool) -> Vec<u8> {
    let mut out = vec![137, 80, 78, 71, 13, 10, 26, 10];
    write_chunk(&mut out, b"IHDR", &ihdr_body(W, H));
    let mut actl = (frames.len() as u32).to_be_bytes().to_vec();
    actl.extend_from_slice(&plays.to_be_bytes());
    write_chunk(&mut out, b"acTL", &actl);
    if hidden_default {
        write_chunk(&mut out, b"IDAT", &frame_z(W, H, [0, 0, 0, 0]));
    }
    let mut seq = 0u32;
    for (i, spec) in frames.iter().enumerate() {
        write_chunk(&mut out, b"fcTL", &fctl_body(seq, spec));
        seq += 1;
        let data = frame_z(spec.2, spec.3, spec.6);
        if i == 0 && !hidden_default {
            write_chunk(&mut out, b"IDAT", &data);
        } else {
            let mut fd = seq.to_be_bytes().to_vec();
            fd.extend_from_slice(&data);
            write_chunk(&mut out, b"fdAT", &fd);
            seq += 1;
        }
    }
    write_chunk(&mut out, b"IEND", &[]);
    out
}

/// Every disposal and both blend modes, semi-transparent pixels
/// included.
const LAYERS: &[Spec] = &[
    (0, 0, 8, 6, 0, 0, [0, 0, 255, 255]),
    (2, 1, 3, 2, 2, 1, [255, 0, 0, 128]),
    (4, 3, 4, 3, 1, 0, [0, 255, 0, 0]),
    (1, 0, 2, 6, 0, 1, [255, 255, 0, 200]),
];

/// A first frame that is a region of the canvas.
const REGION_FIRST: &[Spec] = &[
    (1, 1, 3, 2, 0, 1, [10, 20, 30, 255]),
    (0, 0, 8, 6, 1, 1, [200, 0, 0, 100]),
    (4, 3, 4, 3, 2, 0, [0, 255, 0, 255]),
    (5, 0, 3, 6, 0, 1, [0, 0, 255, 77]),
];

/// The record of `spec`, written out by hand from the documented
/// layout: version 1, disposal (`fcTL` 0 / 1 / 2 → 1 / 2 / 3), blending
/// (`fcTL` source 0 → 1, over 1 → 0), a zero byte, canvas `0 × 0` (the
/// stream's), then offset and size, little-endian.
fn record_bytes(&(x, y, w, h, d, b, _): &Spec) -> Vec<u8> {
    let mut r = vec![1, d + 1, 1 - b, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    for v in [x, y, w, h] {
        r.extend_from_slice(&v.to_le_bytes());
    }
    r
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

fn mux(
    ctx: &RuntimeContext,
    stream: &StreamInfo,
    metadata: &[(String, String)],
    packets: &[Packet],
) -> oxideav_core::Result<Vec<u8>> {
    let shared = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let mut m = ctx.containers.open_muxer(
        "png",
        Box::new(SharedWriter(Arc::clone(&shared))),
        std::slice::from_ref(stream),
    )?;
    if !metadata.is_empty() {
        m.set_metadata(metadata)?;
    }
    m.write_header()?;
    for p in packets {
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

/// Demux `file` and decode every packet through the registry decoder.
fn decode_frames(ctx: &RuntimeContext, file: &[u8], layers: bool) -> Vec<VideoFrame> {
    let (stream, _, pkts) = demux(ctx, file);
    let mut params = stream.params.clone();
    if layers {
        params.options = params.options.set("layers", "true");
    }
    let mut dec = ctx.codecs.first_decoder(&params).unwrap();
    pkts.iter()
        .map(|p| {
            dec.send_packet(p).unwrap();
            match dec.receive_frame().unwrap() {
                Frame::Video(v) => v,
                _ => unreachable!(),
            }
        })
        .collect()
}

/// The composited pictures of `file`, by the standalone decoder.
fn shown(file: &[u8]) -> Vec<Vec<u8>> {
    oxideav_png::decode_apng(file)
        .unwrap()
        .frames
        .iter()
        .map(|f| f.image.as_bytes().unwrap().to_vec())
        .collect()
}

/// `spec` as the frame an application sends the encoder: the
/// rectangle's own pixels and its record.
fn layer_frame(spec: &Spec) -> VideoFrame {
    VideoFrame {
        pts: Some(0),
        planes: vec![VideoPlane {
            stride: spec.2 as usize * 4,
            data: spec.6.repeat((spec.2 * spec.3) as usize),
        }],
    }
    .with_blob(MetadataBlob::new(KIND, record_bytes(spec)))
}

fn encoder_params() -> CodecParameters {
    let mut p = CodecParameters::video(CodecId::new("png"));
    p.width = Some(W);
    p.height = Some(H);
    p.pixel_format = Some(PixelFormat::Rgba);
    p
}

/// One encoder, every frame, one packet.
fn encode_together(
    ctx: &RuntimeContext,
    params: &CodecParameters,
    frames: &[VideoFrame],
) -> oxideav_core::Result<Packet> {
    let mut enc = ctx.codecs.first_encoder(params)?;
    for f in frames {
        enc.send_frame(&Frame::Video(f.clone()))?;
    }
    enc.flush()?;
    enc.receive_packet()
}

/// One encoder per frame — what a caller does to have the muxer
/// assemble the file with each packet's own timing.
fn encode_apart(ctx: &RuntimeContext, frames: &[VideoFrame]) -> Vec<Packet> {
    frames
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let mut pkt = encode_together(ctx, &encoder_params(), std::slice::from_ref(f)).unwrap();
            pkt.time_base = TimeBase::new(1, 100);
            pkt.pts = Some(i as i64 * 7);
            pkt.duration = Some(7);
            pkt
        })
        .collect()
}

fn stream_for(loop_count: Option<&str>) -> StreamInfo {
    let mut params = encoder_params();
    if let Some(v) = loop_count {
        params.options = params.options.set("loop_count", v);
    }
    StreamInfo {
        index: 0,
        time_base: TimeBase::new(1, 100),
        duration: None,
        start_time: Some(0),
        params,
    }
}

/// The `fcTL` regions and ops of `file` as [`Spec`]s without pixels.
fn regions(file: &[u8]) -> Vec<(u32, u32, u32, u32, u8, u8)> {
    parse_apng(file)
        .unwrap()
        .frames
        .iter()
        .map(|f| {
            let c = &f.fctl;
            (
                c.x_offset,
                c.y_offset,
                c.width,
                c.height,
                match c.dispose_op {
                    Disposal::None => 0,
                    Disposal::Background => 1,
                    Disposal::Previous => 2,
                },
                match c.blend_op {
                    Blend::Source => 0,
                    Blend::Over => 1,
                },
            )
        })
        .collect()
}

fn spec_regions(specs: &[Spec]) -> Vec<(u32, u32, u32, u32, u8, u8)> {
    specs
        .iter()
        .map(|&(x, y, w, h, d, b, _)| (x, y, w, h, d, b))
        .collect()
}

#[test]
fn layers_option_hands_out_rectangles_with_their_records() {
    let ctx = context();
    let file = apng(LAYERS, 3, false);
    let frames = decode_frames(&ctx, &file, true);
    assert_eq!(frames.len(), LAYERS.len());
    for (frame, spec) in frames.iter().zip(LAYERS) {
        let plane = &frame.image_planes()[0];
        assert_eq!(plane.stride, spec.2 as usize * 4);
        assert_eq!(plane.data, spec.6.repeat((spec.2 * spec.3) as usize));
        let records: Vec<MetadataBlob> =
            frame.blobs().into_iter().filter(|b| b.is(&KIND)).collect();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].data, record_bytes(spec));
    }
    // The exact bytes of one record: the 3×2 frame at +2+1, restored to
    // the previous contents, drawn over.
    #[rustfmt::skip]
    let expected: [u8; 28] = [
        1, 3, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0,
        2, 0, 0, 0, 1, 0, 0, 0,
        3, 0, 0, 0, 2, 0, 0, 0,
    ];
    assert_eq!(frames[1].blob(&KIND).unwrap().data, expected);
    // The stream keeps the canvas.
    let (stream, _, _) = demux(&ctx, &file);
    assert_eq!(
        (stream.params.width, stream.params.height),
        (Some(W), Some(H))
    );
}

#[test]
fn default_decode_is_composited_and_carries_no_record() {
    let ctx = context();
    let file = apng(LAYERS, 0, false);
    let frames = decode_frames(&ctx, &file, false);
    let pictures = shown(&file);
    assert_eq!(frames.len(), pictures.len());
    for (frame, picture) in frames.iter().zip(&pictures) {
        assert_eq!(&frame.image_planes()[0].data, picture);
        assert!(frame.blob(&KIND).is_none());
    }
    // `layers=false` is the default spelled out.
    let (stream, _, pkts) = demux(&ctx, &file);
    let mut params = stream.params.clone();
    params.options = params.options.set("layers", "false");
    let mut dec = ctx.codecs.first_decoder(&params).unwrap();
    dec.send_packet(&pkts[1]).unwrap();
    let Frame::Video(v) = dec.receive_frame().unwrap() else {
        unreachable!()
    };
    assert_eq!(v.image_planes()[0].data.len(), (W * H * 4) as usize);
}

/// A default image ahead of the first `fcTL` is not part of the
/// animation: neither mode hands it out.
#[test]
fn a_default_image_outside_the_animation_is_not_a_frame() {
    let ctx = context();
    let file = apng(REGION_FIRST, 0, true);
    for layers in [false, true] {
        assert_eq!(decode_frames(&ctx, &file, layers).len(), REGION_FIRST.len());
    }
    let frames = decode_frames(&ctx, &file, true);
    assert_eq!(
        frames[0].blob(&KIND).unwrap().data,
        record_bytes(&REGION_FIRST[0])
    );
    assert_eq!(frames[0].image_planes()[0].data.len(), 3 * 2 * 4);
}

/// A still is the whole picture in either mode.
#[test]
fn a_still_has_no_record_under_the_option() {
    let ctx = context();
    let image = oxideav_png::PngImage::from_rgba8(3, 2, vec![7; 24]).unwrap();
    let file = oxideav_png::encode(&image, &oxideav_png::EncodeOptions::new()).unwrap();
    let frames = decode_frames(&ctx, &file, true);
    assert_eq!(frames.len(), 1);
    assert!(frames[0].blob(&KIND).is_none());
    assert_eq!(frames[0].image_planes()[0].data, vec![7; 24]);
}

#[test]
fn encoder_writes_the_layers_it_is_sent() {
    let ctx = context();
    let file = apng(LAYERS, 0, false);
    // Decoded layers straight back into one encoder.
    let layers = decode_frames(&ctx, &file, true);
    let mut params = encoder_params();
    params.options = params.options.set("loop_count", "3");
    let pkt = encode_together(&ctx, &params, &layers).unwrap();
    assert_eq!(regions(&pkt.data), spec_regions(LAYERS));
    assert_eq!(shown(&pkt.data), shown(&file));
    let info = parse_apng(&pkt.data).unwrap();
    assert_eq!(info.actl.num_plays, 3);
    assert!(info.first_frame_is_default);
    // And the file decodes back to the same layers.
    for (frame, spec) in decode_frames(&ctx, &pkt.data, true).iter().zip(LAYERS) {
        assert_eq!(frame.blob(&KIND).unwrap().data, record_bytes(spec));
        assert_eq!(
            frame.image_planes()[0].data,
            spec.6.repeat((spec.2 * spec.3) as usize)
        );
    }
}

/// One encoder per layer gives frame packets — stills of the layer's
/// own size carrying their `fcTL`, no `acTL` — and the muxer assembles
/// them with each packet's duration, the stream's `loop_count` and the
/// `background_color` pair.
#[test]
fn frame_packets_mux_into_the_layered_file() {
    let ctx = context();
    let frames: Vec<VideoFrame> = LAYERS.iter().map(layer_frame).collect();
    let pkts = encode_apart(&ctx, &frames);
    for (pkt, spec) in pkts.iter().zip(LAYERS) {
        let chunks = oxideav_png::chunk::ChunkIter::new(&pkt.data, 8)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(chunks.iter().any(|c| c.is_type(b"fcTL")));
        assert!(!chunks.iter().any(|c| c.is_type(b"acTL")));
        // A plain PNG reader sees the layer's own picture.
        let still = oxideav_png::decode(&pkt.data).unwrap();
        assert_eq!((still.width(), still.height()), (spec.2, spec.3));
    }
    let meta = vec![("background_color".to_string(), "#204060ff".to_string())];
    let out = mux(&ctx, &stream_for(Some("5")), &meta, &pkts).unwrap();
    assert_eq!(regions(&out), spec_regions(LAYERS));
    assert_eq!(shown(&out), shown(&apng(LAYERS, 0, false)));
    let info = parse_apng(&out).unwrap();
    assert_eq!(info.actl.num_plays, 5);
    for f in &info.frames {
        assert_eq!((f.fctl.delay_num, f.fctl.delay_den), (7, 100));
    }
    let (stream, meta, back) = demux(&ctx, &out);
    assert_eq!(
        (stream.params.width, stream.params.height),
        (Some(W), Some(H))
    );
    assert!(meta.contains(&("loop_count".to_string(), "5".to_string())));
    assert!(meta.contains(&("background_color".to_string(), "#204060ff".to_string())));
    assert_eq!(back.len(), LAYERS.len());
    // The file is valid under the strict chunk rules.
    oxideav_png::decode_with(&out, &oxideav_png::DecodeOptions::new().with_strict(true)).unwrap();
}

/// A first layer that does not cover the canvas cannot be the default
/// image: the file gets a blank one outside the animation.
#[test]
fn a_region_first_frame_gets_a_blank_default_image() {
    let ctx = context();
    let frames: Vec<VideoFrame> = REGION_FIRST.iter().map(layer_frame).collect();
    let reference = apng(REGION_FIRST, 0, true);

    let together = encode_together(&ctx, &encoder_params(), &frames).unwrap();
    let muxed = mux(&ctx, &stream_for(None), &[], &encode_apart(&ctx, &frames)).unwrap();
    for file in [&together.data, &muxed] {
        let info = parse_apng(file).unwrap();
        assert!(!info.first_frame_is_default);
        assert_eq!(info.frames.len(), REGION_FIRST.len());
        assert_eq!((info.ihdr.width, info.ihdr.height), (W, H));
        assert_eq!(regions(file), spec_regions(REGION_FIRST));
        assert_eq!(shown(file), shown(&reference));
        // What a reader without APNG support shows: the blank canvas.
        let default = oxideav_png::decode(file).unwrap();
        assert_eq!((default.width(), default.height()), (W, H));
        assert!(default.as_bytes().unwrap().iter().all(|&b| b == 0));
        oxideav_png::decode_with(file, &oxideav_png::DecodeOptions::new().with_strict(true))
            .unwrap();
    }
    // One frame and a frame rate: an animation of one region frame.
    let mut params = encoder_params();
    params.frame_rate = Some(oxideav_core::Rational::new(10, 1));
    let one = encode_together(&ctx, &params, &frames[..1]).unwrap();
    let info = parse_apng(&one.data).unwrap();
    assert_eq!(info.frames.len(), 1);
    assert_eq!(regions(&one.data), spec_regions(&REGION_FIRST[..1]));
}

/// In a layered file a frame without a record is the whole canvas,
/// left in place and replacing what it covers.
#[test]
fn a_frame_without_a_record_in_a_layered_file_is_the_canvas() {
    let ctx = context();
    let full = VideoFrame {
        pts: Some(1),
        planes: vec![VideoPlane {
            stride: W as usize * 4,
            data: [9, 8, 7, 255].repeat((W * H) as usize),
        }],
    };
    let frames = vec![layer_frame(&LAYERS[0]), full, layer_frame(&LAYERS[1])];
    let pkt = encode_together(&ctx, &encoder_params(), &frames).unwrap();
    assert_eq!(
        regions(&pkt.data),
        vec![(0, 0, 8, 6, 0, 0), (0, 0, 8, 6, 0, 0), (2, 1, 3, 2, 2, 1)]
    );
    assert_eq!(shown(&pkt.data)[1], [9, 8, 7, 255].repeat((W * H) as usize));
}

/// Frames without records are written as before: byte for byte the
/// standalone full-canvas APNG.
#[test]
fn frames_without_records_are_written_as_before() {
    let ctx = context();
    let planes: Vec<Vec<u8>> = (0..3u8)
        .map(|i| {
            (0..W * H * 4)
                .map(|b| (b as u8).wrapping_mul(i + 3))
                .collect()
        })
        .collect();
    let frames: Vec<VideoFrame> = planes
        .iter()
        .map(|data| VideoFrame {
            pts: Some(0),
            planes: vec![VideoPlane {
                stride: W as usize * 4,
                data: data.clone(),
            }],
        })
        .collect();
    let images: Vec<oxideav_png::PngImage> = planes
        .iter()
        .map(|d| oxideav_png::PngImage::from_rgba8(W, H, d.clone()).unwrap())
        .collect();
    let pkt = encode_together(&ctx, &encoder_params(), &frames).unwrap();
    assert_eq!(pkt.data, oxideav_png::encode_apng(&images, 10, 0).unwrap());
    // One frame: the plain still.
    let pkt = encode_together(&ctx, &encoder_params(), &frames[..1]).unwrap();
    assert_eq!(
        pkt.data,
        oxideav_png::encode(&images[0], &oxideav_png::EncodeOptions::new()).unwrap()
    );
}

/// "Unspecified" has no `fcTL` code: it is written as
/// `APNG_DISPOSE_OP_NONE` and reads back as *none*.
#[test]
fn unspecified_disposal_is_written_as_none() {
    let ctx = context();
    let mut frames: Vec<VideoFrame> = LAYERS[..2].iter().map(layer_frame).collect();
    let mut record = record_bytes(&LAYERS[1]);
    record[1] = 0;
    frames[1].set_blobs(vec![MetadataBlob::new(KIND, record)]);
    let pkt = encode_together(&ctx, &encoder_params(), &frames).unwrap();
    assert_eq!(regions(&pkt.data)[1], (2, 1, 3, 2, 0, 1));
    let back = decode_frames(&ctx, &pkt.data, true);
    assert_eq!(back[1].blob(&KIND).unwrap().data[1], 1);
}

/// Indexed layers, interlaced: the same file the standalone region
/// encoder writes from the same rectangles.
#[test]
fn indexed_interlaced_layers_match_the_standalone_region_encoder() {
    use oxideav_png::{ApngFrameSpec, EncodeOptions, Palette, PngImage, PngPixelFormat};
    let ctx = context();
    let palette_rgb: Vec<u8> = (0..8u8)
        .flat_map(|i| [i * 30, 255 - i * 30, i * 9])
        .collect();
    let alpha = [255u8, 0, 128];
    let rects: [(u32, u32, u32, u32, Disposal, Blend); 3] = [
        (0, 0, 8, 6, Disposal::None, Blend::Source),
        (3, 2, 5, 3, Disposal::Background, Blend::Over),
        (1, 1, 2, 4, Disposal::Previous, Blend::Source),
    ];
    let pixels = |i: usize, w: u32, h: u32| -> Vec<u8> {
        (0..w * h)
            .map(|p| ((p as usize + i * 3) % 8) as u8)
            .collect()
    };
    let mut params = encoder_params();
    params.pixel_format = Some(PixelFormat::Pal8);
    params.options = params.options.set("interlace", "true");
    let frames: Vec<VideoFrame> = rects
        .iter()
        .enumerate()
        .map(|(i, &(x, y, w, h, dispose, blend))| {
            let mut f = VideoFrame {
                pts: Some(0),
                planes: vec![VideoPlane {
                    stride: w as usize,
                    data: pixels(i, w, h),
                }],
            };
            f.set_palette(palette_rgb.clone());
            f.set_palette_alpha(alpha.to_vec());
            let spec: Spec = (
                x,
                y,
                w,
                h,
                match dispose {
                    Disposal::None => 0,
                    Disposal::Background => 1,
                    Disposal::Previous => 2,
                },
                u8::from(blend == Blend::Over),
                [0; 4],
            );
            f.with_blob(MetadataBlob::new(KIND, record_bytes(&spec)))
        })
        .collect();
    let pkt = encode_together(&ctx, &params, &frames).unwrap();

    let specs: Vec<ApngFrameSpec> = rects
        .iter()
        .enumerate()
        .map(|(i, &(x, y, w, h, dispose, blend))| {
            let image = PngImage::packed(w, h, PngPixelFormat::Pal8, w as usize, pixels(i, w, h))
                .unwrap()
                .with_palette(Palette::from_rgb(&palette_rgb, Some(&alpha)));
            ApngFrameSpec::new(image)
                .with_x_offset(x)
                .with_y_offset(y)
                .with_delay_num(10)
                .with_dispose_op(dispose)
                .with_blend_op(blend)
        })
        .collect();
    let reference = oxideav_png::encode_apng_frames_with_options(
        W,
        H,
        None,
        &specs,
        0,
        &EncodeOptions::new().with_interlace(true),
    )
    .unwrap();
    assert_eq!(pkt.data, reference);
    assert_eq!(parse_apng(&pkt.data).unwrap().ihdr.interlace, 1);
}

fn send_one(ctx: &RuntimeContext, frame: &VideoFrame) -> oxideav_core::Result<()> {
    let mut enc = ctx.codecs.first_encoder(&encoder_params())?;
    enc.send_frame(&Frame::Video(frame.clone()))
}

#[test]
fn encoder_refuses_hostile_records() {
    let ctx = context();
    let good = record_bytes(&LAYERS[1]);
    let with = |record: Vec<u8>| {
        let mut f = layer_frame(&LAYERS[1]);
        f.set_blobs(vec![MetadataBlob::new(KIND, record)]);
        f
    };
    assert!(send_one(&ctx, &with(good.clone())).is_ok());
    let invalid = |frame: &VideoFrame, what: &str| {
        let err = send_one(&ctx, frame).expect_err(what);
        assert!(
            matches!(err, oxideav_core::Error::InvalidData(_)),
            "{what}: {err:?}"
        );
    };
    invalid(&with(good[..27].to_vec()), "truncated record");
    invalid(&with(Vec::new()), "empty record");
    invalid(&with([good.clone(), vec![0]].concat()), "overlong record");
    for (at, value, what) in [
        (0, 2u8, "version"),
        (1, 4, "disposal code"),
        (2, 2, "blending code"),
        (3, 1, "reserved byte"),
    ] {
        let mut r = good.clone();
        r[at] = value;
        invalid(&with(r), what);
    }
    let patched = |at: usize, v: i32| {
        let mut r = good.clone();
        r[at..at + 4].copy_from_slice(&v.to_le_bytes());
        with(r)
    };
    invalid(&patched(12, -1), "negative x");
    invalid(&patched(16, -3), "negative y");
    invalid(&patched(12, 6), "past the right edge");
    invalid(&patched(16, 5), "past the bottom edge");
    invalid(&patched(12, i32::MAX), "offset near 2^31");
    invalid(&patched(20, 0), "zero width");
    invalid(&patched(24, 0), "zero height");
    invalid(&patched(4, 9), "another canvas");
    // The record's size, not the stream's, is what the plane must hold.
    invalid(&patched(20, 5), "plane smaller than the record");
    // Canvas words naming the stream's canvas are accepted.
    let mut named = good.clone();
    named[4..8].copy_from_slice(&W.to_le_bytes());
    named[8..12].copy_from_slice(&H.to_le_bytes());
    assert!(send_one(&ctx, &with(named)).is_ok());

    // A failed layer fails the file, as any frame does.
    let mut enc = ctx.codecs.first_encoder(&encoder_params()).unwrap();
    enc.send_frame(&Frame::Video(layer_frame(&LAYERS[0])))
        .unwrap();
    assert!(enc.send_frame(&Frame::Video(patched(12, -1))).is_err());
    assert!(enc.flush().is_err());

    // A record on a later frame of a file that started without one.
    let full = VideoFrame {
        pts: Some(0),
        planes: vec![VideoPlane {
            stride: W as usize * 4,
            data: vec![1; (W * H * 4) as usize],
        }],
    };
    let mut enc = ctx.codecs.first_encoder(&encoder_params()).unwrap();
    enc.send_frame(&Frame::Video(full)).unwrap();
    let err = enc
        .send_frame(&Frame::Video(layer_frame(&LAYERS[1])))
        .unwrap_err();
    assert!(err.to_string().contains("image-layer"), "{err}");
}

/// A frame packet by hand: a `w × h` still carrying `fctl`.
fn frame_packet(w: u32, h: u32, spec: &Spec) -> Packet {
    let mut out = vec![137, 80, 78, 71, 13, 10, 26, 10];
    write_chunk(&mut out, b"IHDR", &ihdr_body(w, h));
    write_chunk(&mut out, b"fcTL", &fctl_body(0, spec));
    write_chunk(&mut out, b"IDAT", &frame_z(w, h, spec.6));
    write_chunk(&mut out, b"IEND", &[]);
    Packet::new(0, TimeBase::new(1, 100), out)
}

#[test]
fn decoder_refuses_hostile_layers() {
    let ctx = context();
    let layered = |w: u32, h: u32| {
        let mut p = CodecParameters::video(CodecId::new("png"));
        p.width = Some(w);
        p.height = Some(h);
        p.options = p.options.set("layers", "true");
        p
    };
    let decode = |params: &CodecParameters, pkt: &Packet| {
        let mut dec = ctx.codecs.first_decoder(params)?;
        dec.send_packet(pkt)?;
        dec.receive_frame()
    };
    let spec: Spec = (2, 1, 3, 2, 0, 0, [1, 2, 3, 4]);
    assert!(decode(&layered(W, H), &frame_packet(3, 2, &spec)).is_ok());
    // The region leaves the stream's canvas.
    assert!(decode(&layered(4, 4), &frame_packet(3, 2, &spec)).is_err());
    assert!(decode(&layered(8, 2), &frame_packet(3, 2, &spec)).is_err());
    // The packet's picture is not the size its fcTL names.
    assert!(decode(&layered(W, H), &frame_packet(2, 2, &spec)).is_err());
    assert!(decode(&layered(W, H), &frame_packet(3, 1, &spec)).is_err());
    // Offsets no signed record can hold, without a canvas to refuse them.
    let far: Spec = (0x8000_0000, 0, 3, 2, 0, 0, [0; 4]);
    let mut no_canvas = CodecParameters::video(CodecId::new("png"));
    no_canvas.options = no_canvas.options.set("layers", "true");
    assert!(decode(&no_canvas, &frame_packet(3, 2, &far)).is_err());
    assert!(decode(&no_canvas, &frame_packet(3, 2, &spec)).is_ok());
    // A truncated fcTL.
    let mut short = vec![137, 80, 78, 71, 13, 10, 26, 10];
    write_chunk(&mut short, b"IHDR", &ihdr_body(3, 2));
    write_chunk(&mut short, b"fcTL", &fctl_body(0, &spec)[..25]);
    write_chunk(&mut short, b"IDAT", &frame_z(3, 2, [0; 4]));
    write_chunk(&mut short, b"IEND", &[]);
    assert!(
        decode(
            &layered(W, H),
            &Packet::new(0, TimeBase::new(1, 100), short)
        )
        .is_err()
    );
    // An option value that is not a boolean.
    let mut bad = layered(W, H);
    bad.options = bad.options.set("layers", "sometimes");
    assert!(ctx.codecs.first_decoder(&bad).is_err());
    // Options that are not the decoder's are still left alone.
    let mut other = layered(W, H);
    other.options = other.options.set("loop_count", "3").set("threads", "4");
    assert!(ctx.codecs.first_decoder(&other).is_ok());
}

#[test]
fn the_registry_declares_the_record_and_the_option() {
    let ctx = context();
    let id = CodecId::new("png");
    let imp = &ctx.codecs.implementations(&id)[0];
    assert!(imp.caps.embeds_blob(&KIND));
    let schema = ctx.codecs.decoder_options_schema(&id).unwrap();
    assert!(schema.iter().any(|f| f.name == "layers"));
    assert_eq!(oxideav_png::layer::LAYER_KIND, "image-layer");
    assert_eq!(oxideav_png::layer::LAYER_RECORD_LEN, 28);
    // The direct factory takes the option too.
    let mut params = encoder_params();
    params.options = params.options.set("layers", "1");
    assert!(oxideav_png::make_decoder(&params).is_ok());
    assert!(oxideav_png::DecoderOptions::new().with_layers(true).layers);
}
