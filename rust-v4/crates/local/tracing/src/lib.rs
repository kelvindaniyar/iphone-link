//! Minimal tracing macros compatible with the `tracing` 0.1 API.

#[inline]
pub fn enabled() -> bool {
    std::env::var_os("IPHONE_LINK_TRACE").is_some()
}

#[macro_export]
macro_rules! trace {
    ($($arg:tt)*) => {
        if $crate::enabled() {
            eprintln!("[TRACE] {}", format_args!($($arg)*));
        }
    };
}

#[macro_export]
macro_rules! debug {
    ($($arg:tt)*) => {
        if $crate::enabled() {
            eprintln!("[DEBUG] {}", format_args!($($arg)*));
        }
    };
}

#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => {
        if $crate::enabled() {
            eprintln!("[INFO] {}", format_args!($($arg)*));
        }
    };
}

#[macro_export]
macro_rules! warn {
    ($($arg:tt)*) => {
        if $crate::enabled() {
            eprintln!("[WARN] {}", format_args!($($arg)*));
        }
    };
}

#[macro_export]
macro_rules! error {
    ($($arg:tt)*) => {
        if $crate::enabled() {
            eprintln!("[ERROR] {}", format_args!($($arg)*));
        }
    };
}
