//! Audio output (WASAPI on Windows, PulseAudio/PipeWire on Linux) configuration and MMCSS Pro Audio probe for low-latency EcoQoS bypass.

use crate::ZeroDoubleAudioController;

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::{probe_wasapi_and_mmcss, NativeWasapiRenderer};

#[cfg(not(windows))]
mod pulse;
#[cfg(not(windows))]
pub use pulse::{probe_wasapi_and_mmcss, NativeWasapiRenderer};

/// Result of probing WASAPI and MMCSS Pro Audio thread priority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MmcssProbeResult {
    pub mmcss_enabled: bool,
    pub task_name: String,
    pub bypass_ecoqos: bool,
    pub wasapi_format: String,
}

/// WASAPI stream runtime configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasapiStreamConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub period_frames: u32,
    pub auto_mute_speaker: bool,
    pub restore_speaker: bool,
}

impl Default for WasapiStreamConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48000,
            channels: 2,
            bits_per_sample: 16,
            period_frames: 480, // 10ms at 48kHz
            auto_mute_speaker: true,
            restore_speaker: true,
        }
    }
}

impl WasapiStreamConfig {
    /// Return the list of HID consumer usages to mute the iPhone physical speaker when audio starts.
    pub fn start_mute_usages(&self) -> Vec<u16> {
        if self.auto_mute_speaker {
            ZeroDoubleAudioController::on_stream_start()
        } else {
            Vec::new()
        }
    }

    /// Return the list of HID consumer usages to restore the iPhone physical speaker when audio stops.
    pub fn stop_restore_usages(&self) -> Vec<u16> {
        if self.restore_speaker {
            ZeroDoubleAudioController::on_stream_stop()
        } else {
            Vec::new()
        }
    }
}

/// Detailed Win32 COM WASAPI Shared-Mode + MMCSS hardware probe report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasapiProbeReport {
    pub mmcss_enabled: bool,
    pub task_name: String,
    pub bypass_ecoqos: bool,
    pub mmdevice_enumerator_ok: bool,
    pub audio_client_ok: bool,
    pub audio_render_client_ok: bool,
    pub virtual_null_sink: bool,
    pub buffer_frames: u32,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub backend: String,
    pub detail: String,
}

/// Probes real Win32 COM WASAPI Shared-Mode interfaces (`IMMDeviceEnumerator`, `IAudioClient`, `IAudioRenderClient`)
/// paired with MMCSS `"Pro Audio"` thread boosting.
pub fn probe_wasapi_shared_engine() -> WasapiProbeReport {
    let mmcss = probe_wasapi_and_mmcss();
    let (mmcss_enabled, task_name, bypass_ecoqos) = match mmcss {
        Ok(r) => (r.mmcss_enabled, r.task_name, r.bypass_ecoqos),
        Err(e) => (false, format!("Unavailable ({e})"), false),
    };

    match NativeWasapiRenderer::open_default_shared(48000, 2) {
        Ok(r) => WasapiProbeReport {
            mmcss_enabled,
            task_name,
            bypass_ecoqos,
            mmdevice_enumerator_ok: r.has_enumerator(),
            audio_client_ok: r.has_audio_client(),
            audio_render_client_ok: r.has_render_client(),
            virtual_null_sink: r.is_virtual_null_sink(),
            buffer_frames: r.buffer_size_frames(),
            sample_rate: r.sample_rate(),
            channels: r.channels(),
            bits_per_sample: 16,
            backend: r.backend_name().to_string(),
            detail: r.detail().to_string(),
        },
        Err(e) => WasapiProbeReport {
            mmcss_enabled,
            task_name,
            bypass_ecoqos,
            mmdevice_enumerator_ok: false,
            audio_client_ok: false,
            audio_render_client_ok: false,
            virtual_null_sink: true,
            buffer_frames: 0,
            sample_rate: 48000,
            channels: 2,
            bits_per_sample: 16,
            backend: "Error".to_string(),
            detail: e,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wasapi_stream_config_defaults() {
        let cfg = WasapiStreamConfig::default();
        assert_eq!(cfg.sample_rate, 48000);
        assert_eq!(cfg.channels, 2);
        assert_eq!(cfg.period_frames, 480);
        assert_eq!(cfg.start_mute_usages().len(), 16);
        assert_eq!(cfg.stop_restore_usages().len(), 5);
    }
}
