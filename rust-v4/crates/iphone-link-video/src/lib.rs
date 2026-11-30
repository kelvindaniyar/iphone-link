//! Video pipeline for iPhone Link: Direct3D 11 hardware context, Media Foundation decoder,
//! auto-rotation, edge cropping, and Liquid Glass shaders.

// Win32 symbols referenced by Windows-only paths resolve to failing stubs off Windows.
#[cfg(not(windows))]
extern crate iphone_link_win32_stubs;

pub mod autorotate;
pub mod d3d11_context;
pub mod decoder;
pub mod mf_decoder;
pub mod nv12_hd_shader;
pub mod shader_glass;
pub mod video_hwnd;

pub use video_hwnd::{StageKeyCallback, StageKeyEvent, StagePointerCallback, StagePointerEvent};
