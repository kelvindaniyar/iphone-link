//! Linux video path: native video sink -> system FFmpeg decode (HEVC / H.264) -> RGBA frame for the
//! in-scene Slint `Image`. Windows uses the D3D11 / DirectComposition `LiveVideoPipeline` instead.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use iphone_link_apple::mirror::{
    self, BoundedNativeVideoQueue, NativeVideoEvent, NATIVE_AIRPLAY_VIDEO_QUEUE_CAPACITY,
};
use iphone_link_ffmpeg::{VideoCodec, VideoDecoder, VideoFrameRgba};
use iphone_link_video::mf_decoder::{avcc_sample_to_annex_b, parse_avcc_sps_pps, AvccConfig};
use slint::{Rgba8Pixel, SharedPixelBuffer};

/// Latest decoded picture, already cropped to the visible area.
pub struct LinuxVideoFrame {
    pub pixels: SharedPixelBuffer<Rgba8Pixel>,
    /// Visible stream size before downscaling (used to map pointer input to the device).
    pub stream_w: u32,
    pub stream_h: u32,
}

#[derive(Debug, Clone, Default)]
pub struct LinuxVideoTelemetry {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub decoded_frames: u64,
    pub decode_errors: u64,
    pub decoder_error: String,
}

struct Shared {
    stop: AtomicBool,
    /// `max_w << 32 | max_h` in physical pixels; 0 = native size.
    max_out: AtomicU64,
    latest: Mutex<Option<LinuxVideoFrame>>,
    frame_pending: AtomicBool,
    telemetry: Mutex<LinuxVideoTelemetry>,
}

pub struct LinuxVideoPipeline {
    queue: Arc<BoundedNativeVideoQueue>,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl LinuxVideoPipeline {
    /// Registers the native video sink and starts the decode worker. `on_frame_ready` runs on the
    /// worker thread once per new frame batch; the UI then calls `take_frame` on its own thread.
    pub fn start(on_frame_ready: Arc<dyn Fn() + Send + Sync>) -> Self {
        let queue = Arc::new(BoundedNativeVideoQueue::new_with_h264_capacity(
            48,
            NATIVE_AIRPLAY_VIDEO_QUEUE_CAPACITY,
        ));
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            max_out: AtomicU64::new(0),
            latest: Mutex::new(None),
            frame_pending: AtomicBool::new(false),
            telemetry: Mutex::new(LinuxVideoTelemetry::default()),
        });
        mirror::register_native_video_sink(Some(queue.clone()));
        let (q, sh) = (queue.clone(), shared.clone());
        let worker = std::thread::Builder::new()
            .name("linux-video-decode".into())
            .spawn(move || decode_loop(&q, &sh, on_frame_ready.as_ref()))
            .ok();
        Self { queue, shared, worker }
    }

    /// Caps decoded output to the on-screen surface size (physical pixels).
    pub fn set_max_output(&self, w: u32, h: u32) {
        self.shared.max_out.store(((w as u64) << 32) | h as u64, Ordering::Relaxed);
    }

    pub fn take_frame(&self) -> Option<LinuxVideoFrame> {
        self.shared.frame_pending.store(false, Ordering::Release);
        self.shared.latest.lock().ok()?.take()
    }

    pub fn telemetry(&self) -> LinuxVideoTelemetry {
        self.shared.telemetry.lock().map(|t| t.clone()).unwrap_or_default()
    }

    pub fn shutdown(&mut self) {
        if self.worker.is_none() {
            return;
        }
        mirror::register_native_video_sink(None);
        self.shared.stop.store(true, Ordering::Release);
        self.queue.close();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

impl Drop for LinuxVideoPipeline {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Active decoder plus the per-codec state needed to feed it.
struct Session {
    codec: VideoCodec,
    decoder: VideoDecoder,
    avcc: Option<AvccConfig>,
    raw_avcc: Vec<u8>,
    /// Coded size and `[top, left, bottom, right]` trim announced by `HevcConfig`.
    coded: (u32, u32),
    trim: [u32; 4],
    awaiting_key: bool,
}

fn decode_loop(queue: &BoundedNativeVideoQueue, sh: &Shared, notify: &(dyn Fn() + Send + Sync)) {
    let mut session: Option<Session> = None;
    while !sh.stop.load(Ordering::Acquire) {
        let Some(ev) = queue.recv_timeout(Duration::from_millis(100)) else { continue };
        match ev {
            NativeVideoEvent::Stopped => {
                session = None;
                if let Ok(mut l) = sh.latest.lock() {
                    *l = None;
                }
                if let Ok(mut t) = sh.telemetry.lock() {
                    *t = LinuxVideoTelemetry::default();
                }
            }
            NativeVideoEvent::HevcConfig { width, height, trim, .. } => {
                if let Some(s) = ensure_session(&mut session, VideoCodec::Hevc, sh) {
                    s.coded = (width, height);
                    s.trim = trim;
                }
            }
            NativeVideoEvent::HevcFrame { annex_b, is_keyframe, trim, .. } => {
                let Some(s) = ensure_session(&mut session, VideoCodec::Hevc, sh) else { continue };
                s.trim = trim;
                feed(s, &annex_b, is_keyframe, sh, notify);
            }
            NativeVideoEvent::H264Avcc { avcc, .. } => {
                let Some(s) = ensure_session(&mut session, VideoCodec::H264, sh) else { continue };
                if avcc.is_empty() || s.raw_avcc == avcc {
                    continue; // repeated avcC resend: keep the decoder's reference pictures
                }
                match parse_avcc_sps_pps(&avcc) {
                    Ok(cfg) => {
                        s.avcc = Some(cfg);
                        s.raw_avcc = avcc;
                        s.awaiting_key = true;
                    }
                    Err(e) => set_error(sh, &format!("invalid avcC: {e:?}")),
                }
            }
            NativeVideoEvent::H264Frame { avcc_payload, is_keyframe, .. } => {
                let Some(s) = ensure_session(&mut session, VideoCodec::H264, sh) else { continue };
                let Some(cfg) = s.avcc.as_ref() else { continue };
                let annex_b = avcc_sample_to_annex_b(cfg, &avcc_payload, is_keyframe);
                feed(s, &annex_b, is_keyframe, sh, notify);
            }
        }
    }
}

fn ensure_session<'a>(
    session: &'a mut Option<Session>,
    codec: VideoCodec,
    sh: &Shared,
) -> Option<&'a mut Session> {
    if session.as_ref().is_some_and(|s| s.codec == codec) {
        return session.as_mut();
    }
    match VideoDecoder::new(codec) {
        Ok(decoder) => {
            if let Ok(mut t) = sh.telemetry.lock() {
                *t = LinuxVideoTelemetry {
                    codec: match codec {
                        VideoCodec::Hevc => "HEVC".into(),
                        VideoCodec::H264 => "H.264".into(),
                    },
                    ..Default::default()
                };
            }
            *session = Some(Session {
                codec,
                decoder,
                avcc: None,
                raw_avcc: Vec::new(),
                coded: (0, 0),
                trim: [0; 4],
                awaiting_key: true,
            });
            session.as_mut()
        }
        Err(e) => {
            *session = None;
            set_error(sh, &e);
            None
        }
    }
}

fn feed(
    s: &mut Session,
    annex_b: &[u8],
    is_keyframe: bool,
    sh: &Shared,
    notify: &(dyn Fn() + Send + Sync),
) {
    if s.awaiting_key && !is_keyframe {
        return;
    }
    s.awaiting_key = false;
    let packed = sh.max_out.load(Ordering::Relaxed);
    s.decoder.set_max_output((packed >> 32) as u32, packed as u32);
    let (coded, trim) = (s.coded, s.trim);
    let mut produced = 0u64;
    let mut dims = (0, 0);
    let res = s.decoder.decode(annex_b, |f| {
        if let Some(frame) = crop_frame(&f, coded, trim) {
            dims = (frame.stream_w, frame.stream_h);
            if let Ok(mut l) = sh.latest.lock() {
                *l = Some(frame);
            }
            produced += 1;
        }
    });
    let mut t = sh.telemetry.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = res {
        t.decode_errors += 1;
        t.decoder_error = e;
        drop(t);
        // Corrupt reference chain: resync on the next keyframe.
        s.decoder.flush();
        s.awaiting_key = true;
        if s.codec == VideoCodec::Hevc {
            mirror::request_live_pli();
        }
        return;
    }
    if produced == 0 {
        return;
    }
    t.decoded_frames += produced;
    (t.width, t.height) = dims;
    drop(t);
    if !sh.frame_pending.swap(true, Ordering::AcqRel) {
        notify();
    }
}

fn set_error(sh: &Shared, msg: &str) {
    if let Ok(mut t) = sh.telemetry.lock() {
        t.decoder_error = msg.to_string();
    }
}

/// Copies the visible area of `f` into a new pixel buffer. The HEVC trim refers to the coded size;
/// FFmpeg already applies the SPS conformance window, so trim is applied only to uncropped pictures.
fn crop_frame(f: &VideoFrameRgba<'_>, coded: (u32, u32), trim: [u32; 4]) -> Option<LinuxVideoFrame> {
    let [top, left, bottom, right] = trim;
    let uncropped = (f.src_width, f.src_height) == coded && coded.0 > left + right && coded.1 > top + bottom;
    let (t, l, b, r) = if uncropped { (top, left, bottom, right) } else { (0, 0, 0, 0) };
    let stream_w = f.src_width - l - r;
    let stream_h = f.src_height - t - b;
    // Trim in output pixels (the picture may be downscaled).
    let sx = f.width as f64 / f.src_width.max(1) as f64;
    let sy = f.height as f64 / f.src_height.max(1) as f64;
    let (ox, oy) = ((l as f64 * sx).round() as u32, (t as f64 * sy).round() as u32);
    let ow = ((stream_w as f64 * sx).round() as u32).clamp(1, f.width - ox.min(f.width - 1));
    let oh = ((stream_h as f64 * sy).round() as u32).clamp(1, f.height - oy.min(f.height - 1));
    let stride = f.width as usize * 4;
    if f.rgba.len() < stride * f.height as usize {
        return None;
    }
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(ow, oh);
    let dst = pixels.make_mut_bytes();
    let row = ow as usize * 4;
    for y in 0..oh as usize {
        let src = (oy as usize + y) * stride + ox as usize * 4;
        dst[y * row..(y + 1) * row].copy_from_slice(&f.rgba[src..src + row]);
    }
    Some(LinuxVideoFrame { pixels, stream_w, stream_h })
}

/// Maps a pointer inside the `contain`-fitted video surface to iOS HID coordinates (0..=65535).
/// Returns `None` when the pointer is in the letterbox bars.
pub fn map_pointer_to_hid(
    x: f32,
    y: f32,
    surface_w: f32,
    surface_h: f32,
    stream_w: u32,
    stream_h: u32,
) -> Option<(u16, u16)> {
    if surface_w <= 0.0 || surface_h <= 0.0 || stream_w == 0 || stream_h == 0 {
        return None;
    }
    let scale = (surface_w / stream_w as f32).min(surface_h / stream_h as f32);
    let (vw, vh) = (stream_w as f32 * scale, stream_h as f32 * scale);
    let (vx, vy) = ((surface_w - vw) / 2.0, (surface_h - vh) / 2.0);
    let (nx, ny) = ((x - vx) / vw, (y - vy) / vh);
    if !(0.0..=1.0).contains(&nx) || !(0.0..=1.0).contains(&ny) {
        return None;
    }
    Some(((nx * 65535.0).round() as u16, (ny * 65535.0).round() as u16))
}

#[cfg(test)]
mod tests {
    use super::*;
    use iphone_link_video::mf_decoder::build_synthetic_h264_ipcm_idr;

    #[test]
    fn pointer_mapping_respects_letterbox() {
        // 100x200 stream in a 200x200 surface: video spans x = 50..150.
        assert_eq!(map_pointer_to_hid(50.0, 0.0, 200.0, 200.0, 100, 200), Some((0, 0)));
        assert_eq!(map_pointer_to_hid(150.0, 200.0, 200.0, 200.0, 100, 200), Some((65535, 65535)));
        assert_eq!(map_pointer_to_hid(100.0, 100.0, 200.0, 200.0, 100, 200), Some((32768, 32768)));
        assert_eq!(map_pointer_to_hid(20.0, 100.0, 200.0, 200.0, 100, 200), None);
        assert_eq!(map_pointer_to_hid(1.0, 1.0, 0.0, 10.0, 100, 200), None);
    }

    #[test]
    fn crop_applies_trim_only_to_uncropped_pictures() {
        let rgba: Vec<u8> = (0..8 * 6).flat_map(|i| [i as u8, 0, 0, 255]).collect();
        let f = VideoFrameRgba { width: 8, height: 6, src_width: 8, src_height: 6, rgba: &rgba };
        let c = crop_frame(&f, (8, 6), [1, 2, 1, 2]).unwrap();
        assert_eq!((c.pixels.width(), c.pixels.height(), c.stream_w, c.stream_h), (4, 4, 4, 4));
        assert_eq!(c.pixels.as_bytes()[0], 10, "first pixel is (x=2, y=1)");
        // Picture already cropped by the decoder: trim must not be applied twice.
        let c = crop_frame(&f, (8, 8), [1, 2, 1, 2]).unwrap();
        assert_eq!((c.pixels.width(), c.pixels.height()), (8, 6));
    }

    #[test]
    fn decodes_synthetic_h264_avcc_stream_end_to_end() {
        if VideoDecoder::new(VideoCodec::H264).is_err() {
            eprintln!("skipping: system FFmpeg not installed");
            return;
        }
        let ready = Arc::new(AtomicU64::new(0));
        let r = ready.clone();
        let mut pipe = LinuxVideoPipeline::start(Arc::new(move || {
            r.fetch_add(1, Ordering::SeqCst);
        }));
        let f = build_synthetic_h264_ipcm_idr(64, 48, 0x90, 0);
        pipe.queue.try_push(NativeVideoEvent::H264Avcc { avcc: f.avcc_config, width: 64, height: 48 });
        pipe.queue.try_push(NativeVideoEvent::H264Frame {
            avcc_payload: f.avcc_sample,
            is_keyframe: true,
            pts_us: 0,
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let frame = loop {
            if let Some(f) = pipe.take_frame() {
                break f;
            }
            assert!(std::time::Instant::now() < deadline, "no frame: {:?}", pipe.telemetry());
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!((frame.stream_w, frame.stream_h), (64, 48));
        assert!(ready.load(Ordering::SeqCst) >= 1);
        let t = pipe.telemetry();
        assert_eq!(t.codec, "H.264");
        assert!(t.decoded_frames >= 1);
        pipe.shutdown();
    }
}
