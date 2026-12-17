//! Dedicated Zero-Bluetooth CoreDevice WASAPI audio pipeline (`48 kHz` AAC-ELD -> PCM -> Event-driven WASAPI).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::aac_decoder::AacEldDecoder;
use crate::jitter_buffer::AdaptiveAudioBuffer;
use crate::wasapi_output::{is_device_invalidated_hr, MmcssProAudioGuard, NativeWasapiRenderer};
use crate::{resolve_zlaac_dll_path, AudioBufferPreset, ZeroDoubleAudioController, COREDEVICE_AAC_ELD_COOKIE};

/// Bounded inter-thread queue depth for incoming CoreDevice AAC-ELD Access Units.
/// At ~10.67 ms per 512-sample AAC-ELD AU (48 kHz), 96 packets ~= 1.02 s worst-case cap without OOM.
pub const COREDEVICE_AUDIO_CHANNEL_CAPACITY: usize = 96;
pub const COREDEVICE_AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const COREDEVICE_AUDIO_CHANNELS: u16 = 2;

/// Coordinates automatic iPhone speaker mute (`0x00EA` x16) and restore (`0x00E9` x5)
/// strictly around verified CoreDevice audio delivery so unstarted or failed audio streams
/// never leave the iPhone speaker muted or toggle volume unexpectedly.
pub struct ZeroDoubleAudioGuard {
    audio_stream_started: AtomicBool,
    first_audio_packet_seen: AtomicBool,
    did_mute_iphone: AtomicBool,
}

impl Default for ZeroDoubleAudioGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl ZeroDoubleAudioGuard {
    pub const fn new() -> Self {
        Self {
            audio_stream_started: AtomicBool::new(false),
            first_audio_packet_seen: AtomicBool::new(false),
            did_mute_iphone: AtomicBool::new(false),
        }
    }

    pub fn reset(&self) {
        self.audio_stream_started.store(false, Ordering::Release);
        self.first_audio_packet_seen.store(false, Ordering::Release);
        self.did_mute_iphone.store(false, Ordering::Release);
    }

    pub fn mark_audio_stream_started(&self) {
        self.audio_stream_started.store(true, Ordering::Release);
    }

    pub fn is_audio_stream_started(&self) -> bool {
        self.audio_stream_started.load(Ordering::Acquire)
    }

    pub fn has_seen_first_packet(&self) -> bool {
        self.first_audio_packet_seen.load(Ordering::Acquire)
    }

    pub fn did_mute_iphone(&self) -> bool {
        self.did_mute_iphone.load(Ordering::Acquire)
    }

    /// Fires on first received CoreDevice audio RTP packet. Returns mute usages (`0x00EA` x16)
    /// ONLY if `startmediastream(type="audio")` succeeded, PC audio is enabled, and not muted.
    pub fn on_first_audio_packet(&self, pc_audio_enabled: bool, muted: bool) -> Option<Vec<u16>> {
        self.first_audio_packet_seen.store(true, Ordering::Release);
        if !self.audio_stream_started.load(Ordering::Acquire) || !pc_audio_enabled || muted {
            return None;
        }
        if self
            .did_mute_iphone
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            Some(ZeroDoubleAudioController::on_stream_start())
        } else {
            None
        }
    }

    /// Returns restore usages (`0x00E9` x5) ONLY if this session previously muted the iPhone.
    pub fn on_mute_or_device_only(&self) -> Option<Vec<u16>> {
        if self.did_mute_iphone.swap(false, Ordering::AcqRel) {
            Some(ZeroDoubleAudioController::on_stream_stop())
        } else {
            None
        }
    }

    /// Re-applies mute usages (`0x00EA` x16) when unmuting or switching back to PC audio while
    /// the CoreDevice audio stream has already delivered its first audio RTP packet.
    pub fn on_unmute_while_active(&self) -> Option<Vec<u16>> {
        if !self.audio_stream_started.load(Ordering::Acquire)
            || !self.first_audio_packet_seen.load(Ordering::Acquire)
        {
            return None;
        }
        if self
            .did_mute_iphone
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            Some(ZeroDoubleAudioController::on_stream_start())
        } else {
            None
        }
    }

    /// Marks stream stopped and returns restore usages (`0x00E9` x5) ONLY if iPhone was muted.
    pub fn on_stream_stop(&self) -> Option<Vec<u16>> {
        self.audio_stream_started.store(false, Ordering::Release);
        self.first_audio_packet_seen.store(false, Ordering::Release);
        if self.did_mute_iphone.swap(false, Ordering::AcqRel) {
            Some(ZeroDoubleAudioController::on_stream_stop())
        } else {
            None
        }
    }
}

static GLOBAL_ZERO_DOUBLE_GUARD: ZeroDoubleAudioGuard = ZeroDoubleAudioGuard::new();

pub fn global_zero_double_audio_guard() -> &'static ZeroDoubleAudioGuard {
    &GLOBAL_ZERO_DOUBLE_GUARD
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreDeviceAudioStats {
    pub active: bool,
    pub muted: bool,
    pub volume: u32,
    pub buffer_preset: String,
    pub lip_sync: bool,
    pub lip_sync_offset_ms: i32,
    pub packets_received: u64,
    pub packets_decoded: u64,
    pub dropped_packets: u64,
    pub underrun_count: u64,
    pub frames_rendered: u64,
    pub silence_frames_written: u64,
    pub device_reopens: u64,
    pub backend: String,
    pub decoder_ready: bool,
    pub buffer_ms: u32,
    pub target_ms: u32,
}

impl Default for CoreDeviceAudioStats {
    fn default() -> Self {
        Self {
            active: false,
            muted: false,
            volume: 100,
            buffer_preset: "normal".to_string(),
            lip_sync: true,
            lip_sync_offset_ms: 0,
            packets_received: 0,
            packets_decoded: 0,
            dropped_packets: 0,
            underrun_count: 0,
            frames_rendered: 0,
            silence_frames_written: 0,
            device_reopens: 0,
            backend: "idle".to_string(),
            decoder_ready: false,
            buffer_ms: 0,
            target_ms: AudioBufferPreset::Normal.latency_ms(),
        }
    }
}

enum AudioPacketMsg {
    AacAu(Vec<u8>),
    PcmSamples(Vec<i16>),
}

struct SharedAudioCounters {
    active: AtomicBool,
    muted: AtomicBool,
    volume: AtomicU32,
    preset_code: AtomicU8,
    lip_sync: AtomicBool,
    lip_sync_offset_ms: AtomicI32,
    packets_received: AtomicU64,
    packets_decoded: AtomicU64,
    dropped_packets: AtomicU64,
    underrun_count: AtomicU64,
    frames_rendered: AtomicU64,
    silence_frames_written: AtomicU64,
    device_reopens: AtomicU64,
    decoder_ready: AtomicBool,
    buffer_ms: AtomicU32,
    backend: Mutex<String>,
}

impl SharedAudioCounters {
    fn new(preset: AudioBufferPreset, volume: u32, muted: bool, lip_sync: bool, offset_ms: i32) -> Self {
        Self {
            active: AtomicBool::new(true),
            muted: AtomicBool::new(muted),
            volume: AtomicU32::new(volume.min(200)),
            preset_code: AtomicU8::new(preset_to_u8(preset)),
            lip_sync: AtomicBool::new(lip_sync),
            lip_sync_offset_ms: AtomicI32::new(offset_ms.clamp(-250, 250)),
            packets_received: AtomicU64::new(0),
            packets_decoded: AtomicU64::new(0),
            dropped_packets: AtomicU64::new(0),
            underrun_count: AtomicU64::new(0),
            frames_rendered: AtomicU64::new(0),
            silence_frames_written: AtomicU64::new(0),
            device_reopens: AtomicU64::new(0),
            decoder_ready: AtomicBool::new(false),
            buffer_ms: AtomicU32::new(0),
            backend: Mutex::new("Initializing".to_string()),
        }
    }

    fn snapshot(&self) -> CoreDeviceAudioStats {
        let preset = u8_to_preset(self.preset_code.load(Ordering::Acquire));
        CoreDeviceAudioStats {
            active: self.active.load(Ordering::Acquire),
            muted: self.muted.load(Ordering::Acquire),
            volume: self.volume.load(Ordering::Acquire),
            buffer_preset: preset_to_str(preset).to_string(),
            lip_sync: self.lip_sync.load(Ordering::Acquire),
            lip_sync_offset_ms: self.lip_sync_offset_ms.load(Ordering::Acquire),
            packets_received: self.packets_received.load(Ordering::Acquire),
            packets_decoded: self.packets_decoded.load(Ordering::Acquire),
            dropped_packets: self.dropped_packets.load(Ordering::Acquire),
            underrun_count: self.underrun_count.load(Ordering::Acquire),
            frames_rendered: self.frames_rendered.load(Ordering::Acquire),
            silence_frames_written: self.silence_frames_written.load(Ordering::Acquire),
            device_reopens: self.device_reopens.load(Ordering::Acquire),
            backend: self.backend.lock().map(|g| g.clone()).unwrap_or_default(),
            decoder_ready: self.decoder_ready.load(Ordering::Acquire),
            buffer_ms: self.buffer_ms.load(Ordering::Acquire),
            target_ms: preset.latency_ms(),
        }
    }
}

fn preset_to_u8(preset: AudioBufferPreset) -> u8 {
    match preset {
        AudioBufferPreset::Low => 0,
        AudioBufferPreset::Normal => 1,
        AudioBufferPreset::High => 2,
    }
}

fn u8_to_preset(code: u8) -> AudioBufferPreset {
    match code {
        0 => AudioBufferPreset::Low,
        2 => AudioBufferPreset::High,
        _ => AudioBufferPreset::Normal,
    }
}

fn parse_preset_str(raw: &str) -> AudioBufferPreset {
    match raw.trim().to_ascii_lowercase().as_str() {
        "low" => AudioBufferPreset::Low,
        "high" => AudioBufferPreset::High,
        _ => AudioBufferPreset::Normal,
    }
}

fn preset_to_str(preset: AudioBufferPreset) -> &'static str {
    match preset {
        AudioBufferPreset::Low => "low",
        AudioBufferPreset::Normal => "normal",
        AudioBufferPreset::High => "high",
    }
}

/// Non-blocking bounded CoreDevice Audio Player running AAC-ELD decode + `AdaptiveAudioBuffer` +
/// event-driven MMCSS `"Pro Audio"` WASAPI output on an isolated render thread.
pub struct CoreDeviceAudioPlayer {
    tx: Option<mpsc::SyncSender<AudioPacketMsg>>,
    stop_flag: Arc<AtomicBool>,
    counters: Arc<SharedAudioCounters>,
    join_handle: Option<JoinHandle<()>>,
}

impl CoreDeviceAudioPlayer {
    pub fn start(
        dll_path: Option<PathBuf>,
        preset: AudioBufferPreset,
        volume: u32,
        muted: bool,
    ) -> Result<Self, String> {
        Self::start_inner(dll_path, preset, volume, muted, true, 0, false)
    }

    pub fn start_with_config(
        dll_path: Option<PathBuf>,
        preset: AudioBufferPreset,
        volume: u32,
        muted: bool,
        lip_sync: bool,
        lip_sync_offset_ms: i32,
    ) -> Result<Self, String> {
        Self::start_inner(
            dll_path,
            preset,
            volume,
            muted,
            lip_sync,
            lip_sync_offset_ms,
            false,
        )
    }

    pub fn start_with_null_sink_for_test(
        dll_path: Option<PathBuf>,
        preset: AudioBufferPreset,
        volume: u32,
        muted: bool,
    ) -> Result<Self, String> {
        Self::start_inner(dll_path, preset, volume, muted, true, 0, true)
    }

    fn start_inner(
        dll_path: Option<PathBuf>,
        preset: AudioBufferPreset,
        volume: u32,
        muted: bool,
        lip_sync: bool,
        lip_sync_offset_ms: i32,
        force_null_sink: bool,
    ) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel::<AudioPacketMsg>(COREDEVICE_AUDIO_CHANNEL_CAPACITY);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let counters = Arc::new(SharedAudioCounters::new(
            preset,
            volume,
            muted,
            lip_sync,
            lip_sync_offset_ms,
        ));

        let stop_w = Arc::clone(&stop_flag);
        let counters_w = Arc::clone(&counters);

        let handle = std::thread::Builder::new()
            .name("coredevice-wasapi-audio".to_string())
            .spawn(move || {
                run_render_worker(rx, stop_w, counters_w, dll_path, preset, force_null_sink);
            })
            .map_err(|e| format!("Failed to spawn CoreDevice WASAPI audio thread: {e}"))?;

        Ok(Self {
            tx: Some(tx),
            stop_flag,
            counters,
            join_handle: Some(handle),
        })
    }

    /// Enqueues a single raw AAC-ELD Access Unit non-blockingly (`try_send` on bounded channel).
    /// Drops safely under backpressure instead of blocking the CoreDevice UDP receive loop.
    pub fn push_aac_au(&self, au: &[u8]) -> bool {
        if au.is_empty() {
            return false;
        }
        let Some(ref tx) = self.tx else {
            return false;
        };
        match tx.try_send(AudioPacketMsg::AacAu(au.to_vec())) {
            Ok(()) => true,
            Err(_) => {
                self.counters.dropped_packets.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// Enqueues decoded stereo S16LE PCM samples non-blockingly (used in offline verification tests).
    pub fn push_pcm_samples(&self, pcm: &[i16]) -> bool {
        if pcm.is_empty() {
            return false;
        }
        let Some(ref tx) = self.tx else {
            return false;
        };
        match tx.try_send(AudioPacketMsg::PcmSamples(pcm.to_vec())) {
            Ok(()) => true,
            Err(_) => {
                self.counters.dropped_packets.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    pub fn set_muted(&self, muted: bool) {
        self.counters.muted.store(muted, Ordering::Release);
    }

    pub fn is_muted(&self) -> bool {
        self.counters.muted.load(Ordering::Acquire)
    }

    pub fn set_volume(&self, volume: u32) {
        self.counters.volume.store(volume.min(200), Ordering::Release);
    }

    pub fn set_preset(&self, preset: AudioBufferPreset) {
        self.counters
            .preset_code
            .store(preset_to_u8(preset), Ordering::Release);
    }

    pub fn set_lip_sync(&self, enabled: bool, offset_ms: i32) {
        self.counters.lip_sync.store(enabled, Ordering::Release);
        self.counters
            .lip_sync_offset_ms
            .store(offset_ms.clamp(-250, 250), Ordering::Release);
    }

    pub fn stats(&self) -> CoreDeviceAudioStats {
        self.counters.snapshot()
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        self.counters.active.store(false, Ordering::Release);
        let _ = self.tx.take();
        if let Some(jh) = self.join_handle.take() {
            let _ = jh.join();
        }
    }
}

impl Drop for CoreDeviceAudioPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_render_worker(
    rx: mpsc::Receiver<AudioPacketMsg>,
    stop_flag: Arc<AtomicBool>,
    counters: Arc<SharedAudioCounters>,
    dll_path: Option<PathBuf>,
    initial_preset: AudioBufferPreset,
    force_null_sink: bool,
) {
    let _mmcss_guard = MmcssProAudioGuard::enter();

    let mut renderer = if force_null_sink {
        NativeWasapiRenderer::open_virtual_null_sink(
            COREDEVICE_AUDIO_SAMPLE_RATE,
            COREDEVICE_AUDIO_CHANNELS,
            "Headless test sink",
        )
    } else {
        match NativeWasapiRenderer::open_default_shared_event_driven(
            COREDEVICE_AUDIO_SAMPLE_RATE,
            COREDEVICE_AUDIO_CHANNELS,
        ) {
            Ok(r) => r,
            Err(e) => NativeWasapiRenderer::open_virtual_null_sink(
                COREDEVICE_AUDIO_SAMPLE_RATE,
                COREDEVICE_AUDIO_CHANNELS,
                &e,
            ),
        }
    };

    if let Ok(mut b) = counters.backend.lock() {
        *b = renderer.backend_name().to_string();
    }

    let mut decoder = dll_path.and_then(|p| {
        if p.is_file() {
            AacEldDecoder::new_with_cookie(
                &p,
                COREDEVICE_AUDIO_SAMPLE_RATE,
                COREDEVICE_AUDIO_CHANNELS,
                &COREDEVICE_AAC_ELD_COOKIE,
            )
            .ok()
        } else {
            None
        }
    });
    counters
        .decoder_ready
        .store(decoder.is_some(), Ordering::Release);

    let mut jitter = AdaptiveAudioBuffer::new(initial_preset);
    let mut primed = false;
    let mut last_reopen_attempt: Option<Instant> = None;

    while !stop_flag.load(Ordering::Acquire) {
        let mut channel_disconnected = false;
        for _ in 0..16 {
            match rx.try_recv() {
                Ok(AudioPacketMsg::AacAu(au)) => {
                    counters.packets_received.fetch_add(1, Ordering::Relaxed);
                    if let Some(ref mut dec) = decoder {
                        match dec.decode_access_unit(&au) {
                            Ok(pcm) if !pcm.is_empty() => {
                                counters.packets_decoded.fetch_add(1, Ordering::Relaxed);
                                if !counters.muted.load(Ordering::Acquire) {
                                    jitter.push_samples(&pcm);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Ok(AudioPacketMsg::PcmSamples(pcm)) => {
                    counters.packets_received.fetch_add(1, Ordering::Relaxed);
                    counters.packets_decoded.fetch_add(1, Ordering::Relaxed);
                    if !counters.muted.load(Ordering::Acquire) {
                        jitter.push_samples(&pcm);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    channel_disconnected = true;
                    break;
                }
            }
        }
        if channel_disconnected || stop_flag.load(Ordering::Acquire) {
            break;
        }

        let desired_preset = u8_to_preset(counters.preset_code.load(Ordering::Acquire));
        if jitter.preset() != desired_preset {
            jitter.set_preset(desired_preset);
        }
        let desired_vol = counters.volume.load(Ordering::Acquire);
        if jitter.volume() != desired_vol {
            jitter.set_volume(desired_vol);
        }
        let desired_ls_offset = if counters.lip_sync.load(Ordering::Acquire) {
            counters.lip_sync_offset_ms.load(Ordering::Acquire)
        } else {
            0
        };
        if jitter.lip_sync_offset_ms() != desired_ls_offset {
            jitter.set_lip_sync_offset_ms(desired_ls_offset);
        }

        let _ = renderer.wait_for_buffer_event(10);
        if stop_flag.load(Ordering::Acquire) {
            break;
        }

        // Drain any packets that arrived while waiting on WASAPI event before writing audio slice.
        for _ in 0..8 {
            match rx.try_recv() {
                Ok(AudioPacketMsg::AacAu(au)) => {
                    counters.packets_received.fetch_add(1, Ordering::Relaxed);
                    if let Some(ref mut dec) = decoder {
                        if let Ok(pcm) = dec.decode_access_unit(&au) {
                            if !pcm.is_empty() {
                                counters.packets_decoded.fetch_add(1, Ordering::Relaxed);
                                if !counters.muted.load(Ordering::Acquire) {
                                    jitter.push_samples(&pcm);
                                }
                            }
                        }
                    }
                }
                Ok(AudioPacketMsg::PcmSamples(pcm)) => {
                    counters.packets_received.fetch_add(1, Ordering::Relaxed);
                    counters.packets_decoded.fetch_add(1, Ordering::Relaxed);
                    if !counters.muted.load(Ordering::Acquire) {
                        jitter.push_samples(&pcm);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    channel_disconnected = true;
                    break;
                }
            }
        }
        if channel_disconnected || stop_flag.load(Ordering::Acquire) {
            break;
        }

        let avail_frames = match renderer.available_frames_hr() {
            Ok(n) => n,
            Err(hr) => {
                if is_device_invalidated_hr(hr) {
                    let cooldown_ok = last_reopen_attempt
                        .map(|t| t.elapsed() >= Duration::from_millis(80))
                        .unwrap_or(true);
                    if cooldown_ok {
                        last_reopen_attempt = Some(Instant::now());
                        let _ = renderer.reopen_default_shared();
                        counters.device_reopens.fetch_add(1, Ordering::Relaxed);
                        if let Ok(mut b) = counters.backend.lock() {
                            *b = renderer.backend_name().to_string();
                        }
                    } else {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                continue;
            }
        };

        let frames_to_fill = avail_frames.min(1920) as usize;
        if frames_to_fill == 0 {
            continue;
        }
        let samples_needed = frames_to_fill * (COREDEVICE_AUDIO_CHANNELS as usize);
        let is_muted = counters.muted.load(Ordering::Acquire);

        if is_muted {
            if jitter.available_samples() > 0 {
                jitter.clear();
            }
            let silence = vec![0i16; samples_needed];
            match renderer.write_pcm_s16le_hr(&silence) {
                Ok(written) => {
                    counters
                        .silence_frames_written
                        .fetch_add(written as u64, Ordering::Relaxed);
                    counters
                        .frames_rendered
                        .fetch_add(written as u64, Ordering::Relaxed);
                }
                Err(hr) if is_device_invalidated_hr(hr) => {
                    let _ = renderer.reopen_default_shared();
                    counters.device_reopens.fetch_add(1, Ordering::Relaxed);
                }
                Err(_) => {}
            }
        } else if jitter.available_samples() == 0 {
            if primed {
                counters.underrun_count.fetch_add(1, Ordering::Relaxed);
            }
            let silence = vec![0i16; samples_needed];
            match renderer.write_pcm_s16le_hr(&silence) {
                Ok(written) => {
                    counters
                        .silence_frames_written
                        .fetch_add(written as u64, Ordering::Relaxed);
                    counters
                        .frames_rendered
                        .fetch_add(written as u64, Ordering::Relaxed);
                }
                Err(hr) if is_device_invalidated_hr(hr) => {
                    let _ = renderer.reopen_default_shared();
                    counters.device_reopens.fetch_add(1, Ordering::Relaxed);
                }
                Err(_) => {}
            }
        } else {
            primed = true;
            let pcm_slice = jitter.pull_samples(samples_needed);
            match renderer.write_pcm_s16le_hr(&pcm_slice) {
                Ok(written) => {
                    counters
                        .frames_rendered
                        .fetch_add(written as u64, Ordering::Relaxed);
                }
                Err(hr) if is_device_invalidated_hr(hr) => {
                    let _ = renderer.reopen_default_shared();
                    counters.device_reopens.fetch_add(1, Ordering::Relaxed);
                }
                Err(_) => {}
            }
            counters
                .underrun_count
                .store(jitter.underrun_count(), Ordering::Relaxed);
        }

        let buf_ms = ((jitter.available_samples() / (COREDEVICE_AUDIO_CHANNELS as usize)) as u64
            * 1000
            / u64::from(COREDEVICE_AUDIO_SAMPLE_RATE)) as u32;
        counters.buffer_ms.store(buf_ms, Ordering::Relaxed);
    }

    renderer.stop();
    counters.active.store(false, Ordering::Release);
}

static GLOBAL_CD_PLAYER: OnceLock<Mutex<Option<CoreDeviceAudioPlayer>>> = OnceLock::new();
static GLOBAL_CD_MUTED: AtomicBool = AtomicBool::new(false);
static GLOBAL_CD_VOLUME: AtomicU32 = AtomicU32::new(100);
static GLOBAL_CD_PRESET_CODE: AtomicU8 = AtomicU8::new(1);
static GLOBAL_CD_LIP_SYNC: AtomicBool = AtomicBool::new(true);
static GLOBAL_CD_LIP_SYNC_OFFSET_MS: AtomicI32 = AtomicI32::new(0);

fn global_cd_slot() -> &'static Mutex<Option<CoreDeviceAudioPlayer>> {
    GLOBAL_CD_PLAYER.get_or_init(|| Mutex::new(None))
}

pub fn start_global_coredevice_audio_player() -> Result<(), String> {
    let dll_path = resolve_zlaac_dll_path();
    let preset = u8_to_preset(GLOBAL_CD_PRESET_CODE.load(Ordering::Acquire));
    let volume = GLOBAL_CD_VOLUME.load(Ordering::Acquire);
    let muted = GLOBAL_CD_MUTED.load(Ordering::Acquire);
    let lip_sync = GLOBAL_CD_LIP_SYNC.load(Ordering::Acquire);
    let offset_ms = GLOBAL_CD_LIP_SYNC_OFFSET_MS.load(Ordering::Acquire);

    let player = CoreDeviceAudioPlayer::start_with_config(
        dll_path,
        preset,
        volume,
        muted,
        lip_sync,
        offset_ms,
    )?;

    let mut guard = global_cd_slot().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut old) = guard.take() {
        old.stop();
    }
    *guard = Some(player);
    Ok(())
}

pub fn stop_global_coredevice_audio_player() {
    let mut guard = global_cd_slot().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut old) = guard.take() {
        old.stop();
    }
}

pub fn push_global_coredevice_audio_au(au: &[u8]) -> bool {
    let guard = global_cd_slot().lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(player) => player.push_aac_au(au),
        None => false,
    }
}

pub fn set_global_coredevice_audio_muted(muted: bool) {
    GLOBAL_CD_MUTED.store(muted, Ordering::Release);
    if let Ok(guard) = global_cd_slot().lock() {
        if let Some(ref player) = *guard {
            player.set_muted(muted);
        }
    }
}

pub fn set_global_coredevice_audio_config(
    volume: Option<u32>,
    preset: Option<&str>,
    lip_sync: Option<bool>,
    lip_sync_offset_ms: Option<i32>,
) {
    if let Some(v) = volume {
        GLOBAL_CD_VOLUME.store(v.min(200), Ordering::Release);
    }
    if let Some(p) = preset {
        GLOBAL_CD_PRESET_CODE.store(preset_to_u8(parse_preset_str(p)), Ordering::Release);
    }
    if let Some(ls) = lip_sync {
        GLOBAL_CD_LIP_SYNC.store(ls, Ordering::Release);
    }
    if let Some(ms) = lip_sync_offset_ms {
        GLOBAL_CD_LIP_SYNC_OFFSET_MS.store(ms.clamp(-250, 250), Ordering::Release);
    }
    if let Ok(guard) = global_cd_slot().lock() {
        if let Some(ref player) = *guard {
            if let Some(v) = volume {
                player.set_volume(v);
            }
            if let Some(p) = preset {
                player.set_preset(parse_preset_str(p));
            }
            if lip_sync.is_some() || lip_sync_offset_ms.is_some() {
                player.set_lip_sync(
                    GLOBAL_CD_LIP_SYNC.load(Ordering::Acquire),
                    GLOBAL_CD_LIP_SYNC_OFFSET_MS.load(Ordering::Acquire),
                );
            }
        }
    }
}

pub fn global_coredevice_audio_stats() -> CoreDeviceAudioStats {
    if let Ok(guard) = global_cd_slot().lock() {
        if let Some(ref player) = *guard {
            return player.stats();
        }
    }
    let preset = u8_to_preset(GLOBAL_CD_PRESET_CODE.load(Ordering::Acquire));
    CoreDeviceAudioStats {
        active: false,
        muted: GLOBAL_CD_MUTED.load(Ordering::Acquire),
        volume: GLOBAL_CD_VOLUME.load(Ordering::Acquire),
        buffer_preset: preset_to_str(preset).to_string(),
        lip_sync: GLOBAL_CD_LIP_SYNC.load(Ordering::Acquire),
        lip_sync_offset_ms: GLOBAL_CD_LIP_SYNC_OFFSET_MS.load(Ordering::Acquire),
        target_ms: preset.latency_ms(),
        ..CoreDeviceAudioStats::default()
    }
}

pub fn is_global_coredevice_audio_active() -> bool {
    if let Ok(guard) = global_cd_slot().lock() {
        if let Some(ref player) = *guard {
            return player.stats().active;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tahap299_wasapi_event_driven_null_sink_underrun_silence() {
        let mut player = CoreDeviceAudioPlayer::start_with_null_sink_for_test(
            None,
            AudioBufferPreset::Normal,
            100,
            false,
        )
        .expect("null sink player starts");
        std::thread::sleep(Duration::from_millis(45));
        let st = player.stats();
        assert!(st.active);
        assert_eq!(st.backend, "VirtualNullSink");
        assert!(
            st.silence_frames_written > 0,
            "event-driven player must fill silence frames cleanly when idle/underrun"
        );
        player.stop();
    }

    #[test]
    fn test_tahap299_audio_player_bounded_channel_backpressure_and_instant_mute() {
        let mut player = CoreDeviceAudioPlayer::start_with_null_sink_for_test(
            None,
            AudioBufferPreset::Low,
            100,
            false,
        )
        .expect("null sink player starts");

        // Flood more than COREDEVICE_AUDIO_CHANNEL_CAPACITY without sleeping -> must NEVER block!
        let start_push = Instant::now();
        let mut pushed = 0usize;
        for _ in 0..(COREDEVICE_AUDIO_CHANNEL_CAPACITY * 3) {
            if player.push_aac_au(&[0x01, 0x02, 0x03, 0x04]) {
                pushed += 1;
            }
        }
        assert!(
            start_push.elapsed() < Duration::from_millis(50),
            "bounded sync_channel try_send must never block caller"
        );
        assert!(pushed > 0);

        let mute_start = Instant::now();
        player.set_muted(true);
        assert!(player.is_muted());
        player.set_muted(false);
        assert!(!player.is_muted());
        assert!(
            mute_start.elapsed() < Duration::from_millis(10),
            "atomic mute toggle must complete immediately"
        );

        let stop_start = Instant::now();
        player.stop();
        assert!(
            stop_start.elapsed() < Duration::from_millis(100),
            "render thread shutdown must complete within 100 ms"
        );
        let st = player.stats();
        assert!(!st.active);
        assert!(st.dropped_packets > 0 || pushed < COREDEVICE_AUDIO_CHANNEL_CAPACITY * 3);
    }

    #[test]
    fn test_tahap299_zero_double_audio_guard_no_mute_before_first_packet() {
        let guard = ZeroDoubleAudioGuard::new();
        // Before startmediastream(audio) succeeds, first packet must NOT mute iPhone
        assert!(guard.on_first_audio_packet(true, false).is_none());
        assert!(!guard.did_mute_iphone());

        guard.reset();
        guard.mark_audio_stream_started();
        // Muted or device-only mode must NOT send mute usages to iPhone
        assert!(guard.on_first_audio_packet(false, false).is_none());
        assert!(!guard.did_mute_iphone());

        guard.reset();
        guard.mark_audio_stream_started();
        let usages = guard
            .on_first_audio_packet(true, false)
            .expect("first packet with active audio stream + PC mode must emit 16 mute usages");
        assert_eq!(usages.len(), 16);
        assert!(usages.iter().all(|&u| u == 0x00EA));
        assert!(guard.did_mute_iphone());
        // Second trigger must be idempotent (no duplicate mute bursts)
        assert!(guard.on_first_audio_packet(true, false).is_none());
    }

    #[test]
    fn test_tahap299_zero_double_audio_restore_only_if_muted() {
        let guard = ZeroDoubleAudioGuard::new();
        // If we never muted the iPhone (e.g. startmediastream(audio) failed), stop must NOT raise volume
        assert!(guard.on_stream_stop().is_none());
        assert!(guard.on_mute_or_device_only().is_none());

        guard.mark_audio_stream_started();
        let mute = guard.on_first_audio_packet(true, false);
        assert_eq!(mute.map(|v| v.len()), Some(16));

        // Toggle mute -> restores once
        let restore = guard
            .on_mute_or_device_only()
            .expect("must restore once when previously muted");
        assert_eq!(restore.len(), 5);
        assert!(restore.iter().all(|&u| u == 0x00E9));
        // Repeated restore or stream stop must NOT spam volume-up again
        assert!(guard.on_mute_or_device_only().is_none());
        assert!(guard.on_stream_stop().is_none());
    }
}
