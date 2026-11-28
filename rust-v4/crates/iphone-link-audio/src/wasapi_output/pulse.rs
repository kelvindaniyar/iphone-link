//! Linux backend: PulseAudio "simple" API (also served by PipeWire's pipewire-pulse), loaded at
//! runtime. Keeps the WASAPI renderer's contract: `write_pcm_s16le` never blocks and accepts only
//! what fits in the buffer; a writer thread feeds the blocking `pa_simple_write`.

use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};

use super::MmcssProbeResult;

const PA_STREAM_PLAYBACK: c_int = 1;
const PA_SAMPLE_S16LE: c_int = 3;
/// Client-side queue (what `write_pcm_s16le` may accept ahead of the server).
const QUEUE_MS: u32 = 100;
/// Server-side target buffer.
const SERVER_TLENGTH_MS: u32 = 40;
/// Largest chunk handed to one `pa_simple_write`.
const CHUNK_MS: u32 = 10;

#[repr(C)]
struct PaSampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct PaBufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

struct PaApi {
    _lib: Library,
    new: unsafe extern "C" fn(
        *const c_char, *const c_char, c_int, *const c_char, *const c_char,
        *const PaSampleSpec, *const c_void, *const PaBufferAttr, *mut c_int,
    ) -> *mut c_void,
    write: unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int,
    flush: unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int,
    free: unsafe extern "C" fn(*mut c_void),
}

unsafe impl Send for PaApi {}
unsafe impl Sync for PaApi {}

fn pa_api() -> Result<&'static PaApi, String> {
    static API: OnceLock<Result<PaApi, String>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let lib = Library::open(Some("libpulse-simple.so.0"), RTLD_NOW | RTLD_LOCAL)
            .map_err(|e| format!("libpulse-simple.so.0 unavailable ({e}); install libpulse0"))?;
        macro_rules! sym {
            ($n:literal) => {
                *lib.get(concat!($n, "\0").as_bytes()).map_err(|e| format!("{}: {e}", $n))?
            };
        }
        Ok(PaApi {
            new: sym!("pa_simple_new"),
            write: sym!("pa_simple_write"),
            flush: sym!("pa_simple_flush"),
            free: sym!("pa_simple_free"),
            _lib: lib,
        })
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// Owned `pa_simple*`; only the writer thread touches it while the stream is alive.
struct PaHandle {
    api: &'static PaApi,
    h: *mut c_void,
}
unsafe impl Send for PaHandle {}

impl Drop for PaHandle {
    fn drop(&mut self) {
        unsafe { (self.api.free)(self.h) };
    }
}

struct Shared {
    queue: Mutex<VecDeque<i16>>,
    wake: Condvar,
    quit: AtomicBool,
    flush: AtomicBool,
}

struct Stream {
    shared: Arc<Shared>,
    writer: Option<JoinHandle<()>>,
}

impl Stream {
    fn open(api: &'static PaApi, rate: u32, channels: u16) -> Result<Self, String> {
        let ss = PaSampleSpec { format: PA_SAMPLE_S16LE, rate, channels: channels as u8 };
        let bytes_per_ms = rate * channels as u32 * 2 / 1000;
        let attr = PaBufferAttr {
            maxlength: u32::MAX,
            tlength: bytes_per_ms * SERVER_TLENGTH_MS,
            prebuf: u32::MAX,
            minreq: u32::MAX,
            fragsize: u32::MAX,
        };
        let mut err: c_int = 0;
        let h = unsafe {
            (api.new)(
                std::ptr::null(),
                c"iPhone Link".as_ptr(),
                PA_STREAM_PLAYBACK,
                std::ptr::null(),
                c"iPhone audio".as_ptr(),
                &ss,
                std::ptr::null(),
                &attr,
                &mut err,
            )
        };
        if h.is_null() {
            return Err(format!("pa_simple_new failed (error {err})"));
        }
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
            quit: AtomicBool::new(false),
            flush: AtomicBool::new(false),
        });
        let handle = PaHandle { api, h };
        let chunk_samples = (rate * CHUNK_MS / 1000) as usize * channels as usize;
        let sh = shared.clone();
        let writer = std::thread::Builder::new()
            .name("iphone-pulse-writer".into())
            .spawn(move || writer_loop(handle, sh, chunk_samples))
            .map_err(|e| format!("spawn pulse writer: {e}"))?;
        Ok(Self { shared, writer: Some(writer) })
    }
}

fn writer_loop(h: PaHandle, sh: Arc<Shared>, chunk_samples: usize) {
    let mut chunk: Vec<i16> = Vec::with_capacity(chunk_samples);
    while !sh.quit.load(Ordering::Acquire) {
        {
            let Ok(mut q) = sh.queue.lock() else { break };
            while q.is_empty() && !sh.quit.load(Ordering::Acquire) {
                q = match sh.wake.wait_timeout(q, Duration::from_millis(50)) {
                    Ok((g, _)) => g,
                    Err(_) => return,
                };
                if sh.flush.swap(false, Ordering::AcqRel) {
                    unsafe { (h.api.flush)(h.h, std::ptr::null_mut()) };
                }
            }
            let n = q.len().min(chunk_samples);
            chunk.clear();
            chunk.extend(q.drain(..n));
        }
        if chunk.is_empty() {
            continue;
        }
        let mut err = 0;
        // Blocks only until the server has room; that pacing is the point of this thread.
        unsafe {
            (h.api.write)(h.h, chunk.as_ptr() as *const c_void, chunk.len() * 2, &mut err);
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        self.shared.wake.notify_all();
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
    }
}

/// Linux counterpart of the WASAPI renderer (same API, PulseAudio/PipeWire backend).
/// Falls back to a virtual null sink when no sound server is reachable.
pub struct NativeWasapiRenderer {
    stream: Option<Stream>,
    started: bool,
    buffer_frames: u32,
    sample_rate: u32,
    channels: u16,
    total_frames_written: u64,
    init_detail: String,
}

impl NativeWasapiRenderer {
    pub fn open_default_shared(sample_rate: u32, channels: u16) -> Result<Self, String> {
        let rate = if sample_rate == 0 { 48_000 } else { sample_rate };
        let ch = channels.clamp(1, 2);
        if !(8_000..=192_000).contains(&rate) {
            return Err(format!("unsupported sample rate {rate}"));
        }
        let buffer_frames = rate * QUEUE_MS / 1000;
        let (stream, init_detail) = match pa_api().and_then(|api| Stream::open(api, rate, ch)) {
            Ok(s) => (
                Some(s),
                format!("PulseAudio/PipeWire Active ({rate}Hz {ch}ch S16LE, buffer={buffer_frames} frames)"),
            ),
            Err(e) => (None, format!("VirtualNullSink ({e})")),
        };
        Ok(Self {
            stream,
            started: false,
            buffer_frames,
            sample_rate: rate,
            channels: ch,
            total_frames_written: 0,
            init_detail,
        })
    }

    pub fn start(&mut self) -> Result<(), String> {
        self.started = true;
        Ok(())
    }

    /// Stops playback and discards everything still queued.
    pub fn stop(&mut self) {
        if let Some(s) = &self.stream {
            if let Ok(mut q) = s.shared.queue.lock() {
                q.clear();
            }
            s.shared.flush.store(true, Ordering::Release);
            s.shared.wake.notify_all();
        }
        self.started = false;
    }

    /// Queues interleaved S16 frames without blocking; returns the number of frames accepted.
    pub fn write_pcm_s16le(&mut self, samples: &[i16]) -> Result<usize, String> {
        let ch = self.channels as usize;
        if samples.len() < ch {
            return Ok(0);
        }
        let input_frames = samples.len() / ch;
        self.started = true;
        let Some(stream) = &self.stream else {
            self.total_frames_written += input_frames as u64;
            return Ok(input_frames);
        };
        let mut q = stream.shared.queue.lock().map_err(|_| "audio queue poisoned".to_string())?;
        let free_frames = (self.buffer_frames as usize).saturating_sub(q.len() / ch);
        let n = free_frames.min(input_frames);
        q.extend(&samples[..n * ch]);
        drop(q);
        stream.shared.wake.notify_one();
        self.total_frames_written += n as u64;
        Ok(n)
    }

    pub fn has_enumerator(&self) -> bool {
        self.stream.is_some()
    }

    pub fn has_audio_client(&self) -> bool {
        self.stream.is_some()
    }

    pub fn has_render_client(&self) -> bool {
        self.stream.is_some()
    }

    pub fn is_virtual_null_sink(&self) -> bool {
        self.stream.is_none()
    }

    pub fn buffer_size_frames(&self) -> u32 {
        self.buffer_frames
    }

    pub fn total_frames_written(&self) -> u64 {
        self.total_frames_written
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn backend_name(&self) -> &'static str {
        if self.stream.is_some() {
            "PulseAudio"
        } else {
            "VirtualNullSink"
        }
    }

    pub fn detail(&self) -> &str {
        &self.init_detail
    }
}

/// MMCSS is Windows-only; Linux reports it as unavailable.
pub fn probe_wasapi_and_mmcss() -> Result<MmcssProbeResult, String> {
    Ok(MmcssProbeResult {
        mmcss_enabled: false,
        task_name: "n/a (Linux)".to_string(),
        bypass_ecoqos: false,
        wasapi_format: "48000Hz 16-bit Stereo PCM (PulseAudio)".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_accepts_at_most_its_buffer_and_never_blocks() {
        let mut r = NativeWasapiRenderer::open_default_shared(48_000, 2).expect("opens (or null sink)");
        let second = vec![0i16; 48_000 * 2];
        let t = std::time::Instant::now();
        let n = r.write_pcm_s16le(&second).unwrap();
        assert!(t.elapsed() < Duration::from_millis(50), "write must not block");
        if r.is_virtual_null_sink() {
            assert_eq!(n, 48_000);
        } else {
            assert_eq!(n as u32, r.buffer_size_frames());
            assert_eq!(r.backend_name(), "PulseAudio");
        }
        r.stop();
        assert_eq!(r.write_pcm_s16le(&[0]).unwrap(), 0, "half a frame is ignored");
    }
}
