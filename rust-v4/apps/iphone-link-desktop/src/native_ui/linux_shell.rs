//! Linux window shell for the native UI. Slint's winit backend owns the window, so this module
//! supplies what the Windows DirectComposition host does there: window chrome (drag, resize) and the
//! video surface, drawn in-scene as a Slint `Image` fed by `LinuxVideoPipeline` (system FFmpeg).

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::Instant;

use iphone_link_apple::{hid, mirror};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Image, SharedString};

use super::{should_video_hwnd_be_visible, MainWindow};
use crate::linux_video::{map_pointer_to_hid, LinuxVideoPipeline};

struct Shell {
    ui: slint::Weak<MainWindow>,
    video: LinuxVideoPipeline,
    /// Visible stream size of the frame on screen (pointer mapping).
    stream: Cell<(u32, u32)>,
    /// Last HID point while a touch is down, for releases outside the picture.
    touch: Cell<Option<(u16, u16)>>,
    fps_window: Cell<(Instant, u64)>,
}

thread_local! {
    static SHELL: RefCell<Option<Shell>> = const { RefCell::new(None) };
}

/// Called once on the UI thread after the main window is shown.
pub(super) fn install(ui: &MainWindow) {
    ui.set_opaque_backdrop(true);
    ui.set_native_drag_area(true);
    // The in-scene video fills the whole stage; `stage-slot` clamps the hole to its own bounds.
    ui.set_video_hole_x(0.0);
    ui.set_video_hole_y(38.0);
    ui.set_video_hole_w(100_000.0);
    ui.set_video_hole_h(100_000.0);

    let video = LinuxVideoPipeline::start(Arc::new(|| {
        let _ = slint::invoke_from_event_loop(present_latest_frame);
    }));

    let weak = ui.as_weak();
    ui.on_begin_window_drag(move || {
        if let Some(u) = weak.upgrade() {
            u.window().with_winit_window(|w| {
                let _ = w.drag_window();
            });
        }
    });
    ui.on_video_pointer(|kind, x, y, w, h| on_video_pointer(kind.as_str(), x, y, w, h));

    SHELL.with(|s| {
        *s.borrow_mut() = Some(Shell {
            ui: ui.as_weak(),
            video,
            stream: Cell::new((0, 0)),
            touch: Cell::new(None),
            fps_window: Cell::new((Instant::now(), 0)),
        })
    });
}

pub(super) fn shutdown() {
    if let Some(mut shell) = SHELL.with(|s| s.borrow_mut().take()) {
        shell.video.shutdown();
    }
}

pub(super) fn resize_logical(w: f32, h: f32) {
    SHELL.with(|s| {
        if let Some(u) = s.borrow().as_ref().and_then(|sh| sh.ui.upgrade()) {
            if !u.window().is_fullscreen() {
                u.window().set_size(slint::LogicalSize::new(w, h));
            }
        }
    });
}

/// Runs on the UI thread whenever the decoder has a new picture.
fn present_latest_frame() {
    SHELL.with(|s| {
        let s = s.borrow();
        let Some(sh) = s.as_ref() else { return };
        let Some(u) = sh.ui.upgrade() else { return };
        // Decode no larger than the window: the stage never exceeds it.
        let size = u.window().size();
        sh.video.set_max_output(size.width, size.height);
        let Some(frame) = sh.video.take_frame() else { return };
        sh.stream.set((frame.stream_w, frame.stream_h));
        if u.get_video_frame_active() {
            u.set_video_frame(Image::from_rgba8(frame.pixels));
        }
    });
}

/// Mirrors the Windows "Layer 0 visibility gate": shows the in-scene video once a frame decoded while
/// running, hides it otherwise, and publishes resolution / codec / fps telemetry.
pub(super) fn sync_video_state(u: &MainWindow, phase: &str, stage: &str) {
    SHELL.with(|s| {
        let s = s.borrow();
        let Some(sh) = s.as_ref() else { return };
        let tel = sh.video.telemetry();
        let want = should_video_hwnd_be_visible(phase, stage);
        if want && tel.decoded_frames > 0 && !u.get_first_frame_ready() {
            u.set_transition_active(false);
            u.set_reveal_blur_visible(false);
            u.set_standby_opacity(0.0);
            u.set_sequoia_opacity(0.0);
            u.set_sequoia_text_opacity(0.0);
            u.set_first_frame_ready(true);
            u.set_video_layer_active(true);
            u.set_video_frame_active(true);
        } else if !want && u.get_video_frame_active() {
            u.set_video_frame_active(false);
            u.set_video_layer_active(false);
            u.set_first_frame_ready(false);
            u.set_video_frame(Image::default());
            sh.stream.set((0, 0));
            sh.touch.set(None);
        }
        if phase == "running" && tel.decoded_frames == 0 && !tel.decoder_error.is_empty() {
            u.set_error_text(SharedString::from(decoder_error_text(&tel.decoder_error, u.get_lang_en())));
        }
        if tel.width > 0 && tel.height > 0 {
            u.set_live_res(SharedString::from(format!("{}x{}", tel.width, tel.height)));
        }
        if !tel.codec.is_empty() {
            u.set_live_codec(SharedString::from(tel.codec.as_str()));
        }
        let (since, frames) = sh.fps_window.get();
        let secs = since.elapsed().as_secs_f64();
        if secs >= 0.75 {
            let fps = (tel.decoded_frames.saturating_sub(frames) as f64 / secs).round() as i32;
            sh.fps_window.set((Instant::now(), tel.decoded_frames));
            u.set_live_fps(if phase == "running" { fps } else { 0 });
        }
    });
}

fn decoder_error_text(err: &str, en: bool) -> String {
    if err.contains("libavcodec") || err.contains("libswscale") || err.contains("no decoder") {
        if en {
            "Video decoder unavailable. Install FFmpeg (Debian/Ubuntu/Kali: sudo apt install ffmpeg) and restart iPhone Link.".into()
        } else {
            "Decoder video tidak tersedia. Pasang FFmpeg (Debian/Ubuntu/Kali: sudo apt install ffmpeg) lalu buka ulang iPhone Link.".into()
        }
    } else if en {
        format!("Video decoder error: {err}")
    } else {
        format!("Kesalahan decoder video: {err}")
    }
}

fn on_video_pointer(kind: &str, x: f32, y: f32, w: f32, h: f32) {
    if mirror::is_airplay_standalone_no_hid_active() {
        return;
    }
    SHELL.with(|s| {
        let s = s.borrow();
        let Some(sh) = s.as_ref() else { return };
        let (sw, sh_h) = sh.stream.get();
        let point = map_pointer_to_hid(x, y, w, h, sw, sh_h);
        match kind {
            "down" => {
                if let Some((hx, hy)) = point {
                    sh.touch.set(Some((hx, hy)));
                    hid::dispatch_physical_touch(true, hx, hy);
                }
            }
            "move" => {
                if let (Some(_), Some((hx, hy))) = (sh.touch.get(), point) {
                    sh.touch.set(Some((hx, hy)));
                    hid::dispatch_physical_touch(true, hx, hy);
                }
            }
            _ => {
                if let Some(last) = sh.touch.take() {
                    let (hx, hy) = point.unwrap_or(last);
                    hid::dispatch_physical_touch(false, hx, hy);
                }
            }
        }
    });
}
