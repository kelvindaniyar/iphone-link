//! Shims that let Windows-centric helpers compile elsewhere. Off Windows the values they produce
//! only reach the failing Win32 stubs (see `iphone-link-win32-stubs`) or are ignored.

#[cfg(windows)]
pub use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
pub use std::os::windows::process::CommandExt;

#[cfg(not(windows))]
pub trait OsStrExt {
    /// UTF-16 code units of the (lossily converted) string.
    fn encode_wide(&self) -> std::vec::IntoIter<u16>;
}

#[cfg(not(windows))]
impl OsStrExt for std::ffi::OsStr {
    fn encode_wide(&self) -> std::vec::IntoIter<u16> {
        self.to_string_lossy().encode_utf16().collect::<Vec<_>>().into_iter()
    }
}

#[cfg(not(windows))]
pub trait CommandExt {
    /// Win32 process creation flags have no meaning here.
    fn creation_flags(&mut self, flags: u32) -> &mut Self;
}

#[cfg(not(windows))]
impl CommandExt for std::process::Command {
    fn creation_flags(&mut self, _flags: u32) -> &mut Self {
        self
    }
}
