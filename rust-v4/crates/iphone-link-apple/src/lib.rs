// Win32 symbols referenced by Windows-only paths resolve to failing stubs off Windows.
#[cfg(not(windows))]
extern crate iphone_link_win32_stubs;

pub mod airplay;
pub mod amfi;
pub mod app_paths;
pub mod connection;
pub mod ddi;
pub mod diag_log;
pub mod hid;
pub mod http_client;
pub mod idevice_ext;
pub mod link;
pub mod media_rtp;
pub mod mirror;
pub mod models;
pub mod physical_stream;
pub mod plist_ext;
pub mod rp_wifi_tls;
pub mod stream;
pub mod tunnel;
pub mod usbmux;
pub mod watch;
pub mod wifi;
pub mod wifi_discovery;
pub mod win_cng;

