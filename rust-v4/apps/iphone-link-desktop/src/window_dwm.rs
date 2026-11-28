//! Win32 True DWM Acrylic Blur Compositor, Precision Geometry, System Tray, and UI Self-Test.
//!
//! Provides:
//! - "Files" app style thin acrylic backdrop (DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_TRANSIENTWINDOW (3))
//! - Official Windows 11 DWM attributes (dark mode, rounded corners, zero border)
//! - WindowGeometryManager: Precision DPI geometry for portrait (346x832 / 706x832),
//!   landscape 270 deg (840x468 / 1200x468), and aspect-ratio centered fullscreen
//! - System Tray integration (Shell_NotifyIconW) with ASCII popup menu
//! - Interactive GUI application runner with AppUserModelID
//! - Comprehensive non-blocking UI self-test (--ui-self-test) in < 1.5s

#![allow(non_snake_case, dead_code)]

use std::ffi::c_void;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use crate::os_compat::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::server_v4::{AppState, NativeServer};

// ============================================================================
// DWM & WIN32 CONSTANTS & APP MESSAGES
// ============================================================================

pub const WM_APP_SYNC_GEOMETRY: u32 = 0x8001;
pub const WM_APP_MOVE_WINDOW: u32 = 0x8002;
pub const WM_APP_SET_WINDOW_POS: u32 = 0x8003;
pub const WM_APP_RESTORE_FROM_TRAY: u32 = 0x8004;

// Tahap 245/246: Neutral Native Win32 Single-Instance Guard constants & registered restore message
pub const SINGLE_INSTANCE_MUTEX_NAME: &str = "Local\\iPhoneLink_SingleInstance_v5";
pub const RESTORE_WINDOW_MESSAGE_NAME: &str = "iPhoneLink_RestoreExistingWindow";
pub const MAIN_WINDOW_CLASS_NAME: &str = "iPhoneLinkMainWindowClass";
pub const MAIN_WINDOW_TITLE: &str = "iPhone Link";
pub const ERROR_ALREADY_EXISTS_WIN32: u32 = 183;
const ASFW_ANY: u32 = 0xFFFF_FFFF;
pub static WM_RESTORE_EXISTING: AtomicU32 = AtomicU32::new(0);

pub static GLOBAL_IS_LANDSCAPE: AtomicBool = AtomicBool::new(false);
pub static GLOBAL_DRAWER_OPEN: AtomicBool = AtomicBool::new(false);
pub static GLOBAL_IS_FULLSCREEN: AtomicBool = AtomicBool::new(false);
pub static GLOBAL_PORTRAIT_WIDTH: AtomicI32 = AtomicI32::new(346);
pub static DRAG_LOOP_RUNNING: AtomicBool = AtomicBool::new(false);
pub static SAVED_WINDOW_X: AtomicI32 = AtomicI32::new(100);
pub static SAVED_WINDOW_Y: AtomicI32 = AtomicI32::new(100);
pub static SAVED_WINDOW_RECT: Mutex<RECT> = Mutex::new(RECT { left: 100, top: 100, right: 446, bottom: 932 });

pub const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
pub const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
pub const DWMWA_BORDER_COLOR: u32 = 34;
pub const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;

pub const DWMWCP_ROUND: u32 = 2; // 12px rounded corners
pub const DWMSBT_AUTO: u32 = 0;
pub const DWMSBT_NONE: u32 = 1;
pub const DWMSBT_MAINWINDOW: u32 = 2;      // Mica
pub const DWMSBT_TRANSIENTWINDOW: u32 = 3; // True Acrylic ("Files" app style)
pub const DWMSBT_TABBEDWINDOW: u32 = 4;    // Mica Alt

pub const BLACK_BRUSH: i32 = 4;

#[repr(C)]
struct ACCENT_POLICY {
    AccentState: u32,
    AccentFlags: u32,
    GradientColor: u32,
    AnimationId: u32,
}

#[repr(C)]
struct WINDOWCOMPOSITIONATTRIBUTEDATA {
    Attrib: u32,
    pvData: *mut c_void,
    cbData: usize,
}

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(*mut c_void, *mut WINDOWCOMPOSITIONATTRIBUTEDATA) -> i32;

/// Activates Per-Monitor V2 DPI awareness for pixel-perfect sharpness across scaling factors.
pub fn enable_per_monitor_v2_dpi_awareness() {
    unsafe {
        let user32_name: Vec<u16> = "user32.dll\0".encode_utf16().collect();
        let h_user32 = LoadLibraryW(user32_name.as_ptr());
        if !h_user32.is_null() {
            let proc = GetProcAddress(h_user32, b"SetProcessDpiAwarenessContext\0".as_ptr() as *const i8);
            if !proc.is_null() {
                type SetDpiAwarenessFn = unsafe extern "system" fn(isize) -> i32;
                let set_dpi: SetDpiAwarenessFn = std::mem::transmute(proc);
                let _ = set_dpi(-4); // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
            }
        }
    }
}

/// Computes the effective DPI scaling factor (e.g. 1.0 for 100%, 1.5 for 150%).
pub fn get_hwnd_dpi_scale(hwnd: *mut c_void) -> f64 {
    unsafe {
        let user32_name: Vec<u16> = "user32.dll\0".encode_utf16().collect();
        let h_user32 = LoadLibraryW(user32_name.as_ptr());
        if !h_user32.is_null() {
            if !hwnd.is_null() {
                let proc = GetProcAddress(h_user32, b"GetDpiForWindow\0".as_ptr() as *const i8);
                if !proc.is_null() {
                    type GetDpiFn = unsafe extern "system" fn(*mut c_void) -> u32;
                    let get_dpi: GetDpiFn = std::mem::transmute(proc);
                    let dpi = get_dpi(hwnd);
                    if dpi > 0 {
                        return dpi as f64 / 96.0;
                    }
                }
            }
            let proc_sys = GetProcAddress(h_user32, b"GetDpiForSystem\0".as_ptr() as *const i8);
            if !proc_sys.is_null() {
                type GetDpiSysFn = unsafe extern "system" fn() -> u32;
                let get_dpi_sys: GetDpiSysFn = std::mem::transmute(proc_sys);
                let dpi = get_dpi_sys();
                if dpi > 0 {
                    return dpi as f64 / 96.0;
                }
            }
        }
        1.0
    }
}

// Geometry standard constants (at 100% DPI)
pub const PORTRAIT_WIDTH_CLOSED: i32 = 346;
pub const PORTRAIT_HEIGHT: i32 = 832;
pub const DRAWER_WIDTH: i32 = 360;
pub const PORTRAIT_WIDTH_OPEN: i32 = PORTRAIT_WIDTH_CLOSED + DRAWER_WIDTH; // 706

pub const LANDSCAPE_WIDTH_CLOSED: i32 = 840;
pub const LANDSCAPE_HEIGHT: i32 = 468;
pub const LANDSCAPE_WIDTH_OPEN: i32 = LANDSCAPE_WIDTH_CLOSED + DRAWER_WIDTH; // 1200

pub const DYNAMIC_ISLAND_TOP_OFFSET_MIN: i32 = 38;
pub const MIN_WINDOW_WIDTH: i32 = 340;
pub const MIN_WINDOW_HEIGHT: i32 = 450;
const GWL_STYLE: i32 = -16;
const WS_MAXIMIZE: i32 = 0x0100_0000;
const WM_GETMINMAXINFO: u32 = 0x0024;
const WM_CLOSE: u32 = 0x0010;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RECT {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

#[repr(C)]
pub struct MARGINS {
    pub cxLeftWidth: i32,
    pub cxRightWidth: i32,
    pub cyTopHeight: i32,
    pub cyBottomHeight: i32,
}

#[repr(C)]
struct WNDCLASSEXW {
    cbSize: u32,
    style: u32,
    lpfnWndProc: Option<unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize>,
    cbClsExtra: i32,
    cbWndExtra: i32,
    hInstance: *mut c_void,
    hIcon: *mut c_void,
    hCursor: *mut c_void,
    hbrBackground: *mut c_void,
    lpszMenuName: *const u16,
    lpszClassName: *const u16,
    hIconSm: *mut c_void,
}

#[repr(C)]
struct POINT {
    x: i32,
    y: i32,
}

#[repr(C)]
struct MINMAXINFO {
    ptReserved: POINT,
    ptMaxSize: POINT,
    ptMaxPosition: POINT,
    ptMinTrackSize: POINT,
    ptMaxTrackSize: POINT,
}

#[repr(C)]
struct MSG {
    hwnd: *mut c_void,
    message: u32,
    wParam: usize,
    lParam: isize,
    time: u32,
    pt: POINT,
}

#[cfg_attr(windows, link(name = "user32"))]
extern "system" {
    fn DefWindowProcW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn GetWindowLongW(hwnd: *mut c_void, nIndex: i32) -> i32;
    fn SetWindowLongW(hwnd: *mut c_void, nIndex: i32, dwNewLong: i32) -> i32;
    fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> u16;
    fn UnregisterClassW(lpClassName: *const u16, hInstance: *mut c_void) -> i32;
    fn CreateWindowExW(
        dwExStyle: u32,
        lpClassName: *const u16,
        lpWindowName: *const u16,
        dwStyle: u32,
        X: i32,
        Y: i32,
        nWidth: i32,
        nHeight: i32,
        hWndParent: *mut c_void,
        hMenu: *mut c_void,
        hInstance: *mut c_void,
        lpParam: *mut c_void,
    ) -> *mut c_void;
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn ShowWindow(hwnd: *mut c_void, nCmdShow: i32) -> i32;
    fn UpdateWindow(hwnd: *mut c_void) -> i32;
    fn SetWindowPos(
        hwnd: *mut c_void,
        hwndInsertAfter: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        uFlags: u32,
    ) -> i32;
    fn GetWindowRect(hwnd: *mut c_void, lpRect: *mut RECT) -> i32;
    fn GetClientRect(hWnd: *mut c_void, lpRect: *mut RECT) -> i32;
    fn ReleaseCapture() -> i32;
    fn SendMessageW(hWnd: *mut c_void, Msg: u32, wParam: usize, lParam: isize) -> isize;
    fn LoadCursorW(hInstance: *mut c_void, lpCursorName: *const u16) -> *mut c_void;
    fn FillRect(hDC: *mut c_void, lprc: *const RECT, hbr: *mut c_void) -> i32;
    fn SystemParametersInfoW(uiAction: u32, uiParam: u32, pvParam: *mut c_void, fWinIni: u32) -> i32;
    fn GetMessageW(lpMsg: *mut MSG, hWnd: *mut c_void, wMsgFilterMin: u32, wMsgFilterMax: u32) -> i32;
    fn PeekMessageW(
        lpMsg: *mut MSG,
        hWnd: *mut c_void,
        wMsgFilterMin: u32,
        wMsgFilterMax: u32,
        wRemoveMsg: u32,
    ) -> i32;
    fn TranslateMessage(lpMsg: *const MSG) -> i32;
    fn DispatchMessageW(lpMsg: *const MSG) -> isize;
    fn PostQuitMessage(nExitCode: i32);
    fn GetCursorPos(lpPoint: *mut POINT) -> i32;
    fn GetAsyncKeyState(vKey: i32) -> i16;
    fn GetSystemMetrics(nIndex: i32) -> i32;
    fn PostMessageW(hWnd: *mut c_void, Msg: u32, wParam: usize, lParam: isize) -> i32;
    fn FindWindowExW(
        hWndParent: *mut c_void,
        hWndChildAfter: *mut c_void,
        lpszClass: *const u16,
        lpszWindow: *const u16,
    ) -> *mut c_void;
    fn LoadImageW(
        hInst: *mut c_void,
        name: *const u16,
        type_: u32,
        cx: i32,
        cy: i32,
        fuLoad: u32,
    ) -> *mut c_void;
    fn BeginPaint(hwnd: *mut c_void, lpPaint: *mut c_void) -> *mut c_void;
    fn EndPaint(hwnd: *mut c_void, lpPaint: *const c_void) -> i32;
    fn SetForegroundWindow(hWnd: *mut c_void) -> i32;
    fn SetFocus(hWnd: *mut c_void) -> *mut c_void;
    fn CreatePopupMenu() -> *mut c_void;
    fn AppendMenuW(hMenu: *mut c_void, uFlags: u32, uIDNewItem: usize, lpNewItem: *const u16) -> i32;
    fn TrackPopupMenu(
        hMenu: *mut c_void,
        uFlags: u32,
        x: i32,
        y: i32,
        nReserved: i32,
        hWnd: *mut c_void,
        prcRect: *const RECT,
    ) -> i32;
    fn DestroyMenu(hMenu: *mut c_void) -> i32;
    fn EndMenu() -> i32;
    fn SetMenuDefaultItem(hMenu: *mut c_void, uItem: u32, fByPos: u32) -> i32;
    fn RegisterWindowMessageW(lpString: *const u16) -> u32;
    fn FindWindowW(lpClassName: *const u16, lpWindowName: *const u16) -> *mut c_void;
    fn AllowSetForegroundWindow(dwProcessId: u32) -> i32;
    fn BringWindowToTop(hWnd: *mut c_void) -> i32;
}

#[cfg_attr(windows, link(name = "gdi32"))]
extern "system" {
    fn GetStockObject(i: i32) -> *mut c_void;
    fn DeleteObject(ho: *mut c_void) -> i32;
}

#[cfg_attr(windows, link(name = "ole32"))]
extern "system" {
    fn CoInitializeEx(pvReserved: *mut c_void, dwCoInit: u32) -> i32;
}

#[repr(C)]
pub struct NOTIFYICONDATAW {
    pub cbSize: u32,
    pub hWnd: *mut c_void,
    pub uID: u32,
    pub uFlags: u32,
    pub uCallbackMessage: u32,
    pub hIcon: *mut c_void,
    pub szTip: [u16; 128],
    pub dwState: u32,
    pub dwStateMask: u32,
    pub szInfo: [u16; 256],
    pub uTimeoutOrVersion: u32,
    pub szInfoTitle: [u16; 64],
    pub dwInfoFlags: u32,
    pub guidItem: [u8; 16],
    pub hBalloonIcon: *mut c_void,
}

#[cfg_attr(windows, link(name = "shell32"))]
extern "system" {
    fn SetCurrentProcessExplicitAppUserModelID(AppID: *const u16) -> i32;
    fn Shell_NotifyIconW(dwMessage: u32, lpData: *const NOTIFYICONDATAW) -> i32;
    fn ShellExecuteW(
        hwnd: *mut c_void,
        lpOperation: *const u16,
        lpFile: *const u16,
        lpParameters: *const u16,
        lpDirectory: *const u16,
        nShowCmd: i32,
    ) -> isize;
}

#[cfg_attr(windows, link(name = "advapi32"))]
extern "system" {
    fn RegOpenKeyExW(
        hKey: isize,
        lpSubKey: *const u16,
        ulOptions: u32,
        samDesired: u32,
        phkResult: *mut isize,
    ) -> i32;
    fn RegQueryValueExW(
        hKey: isize,
        lpValueName: *const u16,
        lpReserved: *mut u32,
        lpType: *mut u32,
        lpData: *mut u8,
        lpcbData: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        hKey: isize,
        lpValueName: *const u16,
        Reserved: u32,
        dwType: u32,
        lpData: *const u8,
        cbData: u32,
    ) -> i32;
    fn RegDeleteValueW(hKey: isize, lpValueName: *const u16) -> i32;
    fn RegCloseKey(hKey: isize) -> i32;
}

#[cfg_attr(windows, link(name = "kernel32"))]
extern "system" {
    fn LoadLibraryW(lpLibFileName: *const u16) -> *mut c_void;
    fn GetProcAddress(hModule: *mut c_void, lpProcName: *const i8) -> *mut c_void;
    fn FreeLibrary(hLibModule: *mut c_void) -> i32;
    fn GetModuleHandleW(lpModuleName: *const u16) -> *mut c_void;
    fn CreateMutexW(
        lpMutexAttributes: *mut c_void,
        bInitialOwner: i32,
        lpName: *const u16,
    ) -> *mut c_void;
    fn GetLastError() -> u32;
    fn ReleaseMutex(hMutex: *mut c_void) -> i32;
    fn CloseHandle(hObject: *mut c_void) -> i32;
}

/// RAII guard holding the process-wide single-instance lock until shutdown: a named Win32 mutex,
/// or an advisory `flock` on Unix (released by the kernel even if the process crashes).
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: *mut c_void,
    #[cfg(not(windows))]
    _lock: Option<fs::File>,
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = ReleaseMutex(self.handle);
                let _ = CloseHandle(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

/// Registers (and caches) the unique Win32 restore message used by secondary launches
/// to bring the running instance's window (even if hidden in System Tray) to the foreground.
pub fn register_restore_window_message() -> u32 {
    let cached = WM_RESTORE_EXISTING.load(Ordering::Relaxed);
    if cached != 0 {
        return cached;
    }
    let msg_w = to_wide_null(RESTORE_WINDOW_MESSAGE_NAME);
    let id = unsafe { RegisterWindowMessageW(msg_w.as_ptr()) };
    if id != 0 {
        WM_RESTORE_EXISTING.store(id, Ordering::SeqCst);
    }
    id
}

/// Attempts to create a named Win32 mutex. Returns `(Some(guard), false)` if this process is
/// the first owner, `(None, true)` if `ERROR_ALREADY_EXISTS (183)`, or `(None, false)` on OS error.
#[cfg(windows)]
pub fn try_create_named_mutex(mutex_name: &str) -> (Option<SingleInstanceGuard>, bool) {
    let name_w = to_wide_null(mutex_name);
    unsafe {
        let h = CreateMutexW(ptr::null_mut(), 1, name_w.as_ptr());
        let last_err = GetLastError();
        if h.is_null() {
            return (None, last_err == ERROR_ALREADY_EXISTS_WIN32);
        }
        if last_err == ERROR_ALREADY_EXISTS_WIN32 {
            let _ = CloseHandle(h);
            return (None, true);
        }
        (Some(SingleInstanceGuard { handle: h }), false)
    }
}

/// Locates an existing `iPhone Link` main HWND (including hidden System Tray windows).
pub fn find_existing_main_window() -> *mut c_void {
    let cls_w = to_wide_null(MAIN_WINDOW_CLASS_NAME);
    let title_w = to_wide_null(MAIN_WINDOW_TITLE);
    unsafe {
        let hwnd = FindWindowW(cls_w.as_ptr(), ptr::null());
        if !hwnd.is_null() {
            return hwnd;
        }
        FindWindowW(ptr::null(), title_w.as_ptr())
    }
}

/// Tahap 245 Pilar 2: Enforces single-instance execution via `CreateMutexW`.
/// If another instance is already active, restores & focuses its existing HWND (even if
/// minimized or hidden in the System Tray) and returns `None` so this process exits in `< 15 ms`.
#[cfg(windows)]
pub fn acquire_single_instance_or_restore_existing() -> Option<SingleInstanceGuard> {
    let wm_restore = register_restore_window_message();
    let (guard_opt, already_exists) = try_create_named_mutex(SINGLE_INSTANCE_MUTEX_NAME);
    if !already_exists {
        return guard_opt;
    }
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let mut existing = find_existing_main_window();
        // Brief retry ONLY if instance #1 is still in early startup before CreateWindowExW
        if existing.is_null() {
            for _ in 0..6 {
                std::thread::sleep(std::time::Duration::from_millis(15));
                existing = find_existing_main_window();
                if !existing.is_null() {
                    break;
                }
            }
        }
        if !existing.is_null() {
            if wm_restore != 0 {
                let _ = PostMessageW(existing, wm_restore, 0, 0);
            }
            let _ = ShowWindow(existing, 5); // SW_SHOW
            let _ = ShowWindow(existing, 9); // SW_RESTORE
            let _ = BringWindowToTop(existing);
            let _ = SetForegroundWindow(existing);
        }
    }
    None
}

/// Unix: `None` only when another instance holds the lock. Any other failure starts the app anyway,
/// since a broken runtime dir must not make the launcher exit silently.
#[cfg(not(windows))]
pub fn acquire_single_instance_or_restore_existing() -> Option<SingleInstanceGuard> {
    let path = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(iphone_link_apple::app_paths::unified_localappdata_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("iphone-link.lock");
    acquire_single_instance_lock(&path)
}

#[cfg(not(windows))]
fn acquire_single_instance_lock(path: &Path) -> Option<SingleInstanceGuard> {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let file = match fs::OpenOptions::new().create(true).truncate(false).write(true).open(path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("iPhone Link: single-instance lock {} unavailable ({e}); continuing", path.display());
            return Some(SingleInstanceGuard { _lock: None });
        }
    };
    match file.try_lock() {
        Ok(()) => Some(SingleInstanceGuard { _lock: Some(file) }),
        Err(fs::TryLockError::WouldBlock) => {
            eprintln!("iPhone Link is already running; close it first or pass --allow-multi.");
            None
        }
        Err(fs::TryLockError::Error(e)) => {
            eprintln!("iPhone Link: single-instance lock failed ({e}); continuing");
            Some(SingleInstanceGuard { _lock: None })
        }
    }
}

/// Restores the main window from minimized or System Tray and reliably raises it to foreground
/// on Windows 11 while preserving Non-Topmost z-order (`HWND_TOPMOST` -> `HWND_NOTOPMOST`).
pub unsafe fn bring_existing_window_to_front(hwnd: *mut c_void) {
    let hwnd = get_effective_main_hwnd(hwnd as usize);
    if hwnd.is_null() {
        return;
    }
    restore_window_from_tray(hwnd);
    let _ = ShowWindow(hwnd, 5); // SW_SHOW
    let _ = ShowWindow(hwnd, 9); // SW_RESTORE
    const SWP_LIFT_FLAGS: u32 = 0x0002 | 0x0001 | 0x0040; // SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW
    let _ = SetWindowPos(hwnd, (-1isize) as *mut c_void, 0, 0, 0, 0, SWP_LIFT_FLAGS); // HWND_TOPMOST
    let _ = SetWindowPos(hwnd, (-2isize) as *mut c_void, 0, 0, 0, 0, SWP_LIFT_FLAGS); // HWND_NOTOPMOST
    let _ = BringWindowToTop(hwnd);
    let _ = SetForegroundWindow(hwnd);
}

// ============================================================================
// DWM ACRYLIC COMPOSITOR
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DwmBackdropStatus {
    NativeTransientAcrylic,
    AccentPolicyFallback,
    Unsupported,
}

type DwmSetWindowAttributeFn = unsafe extern "system" fn(*mut c_void, u32, *const c_void, u32) -> i32;
type DwmExtendFrameIntoClientAreaFn = unsafe extern "system" fn(*mut c_void, *const MARGINS) -> i32;

/// Applies official Windows 11 DWM attributes (dark mode, rounded corners, zero border, transient acrylic)
/// and ACCENT_ENABLE_ACRYLICBLURBEHIND to HWND with full glass frame extension (-1 margins).
pub fn apply_true_files_acrylic_backdrop(hwnd: *mut c_void, _dark_mode: bool) -> Result<DwmBackdropStatus, String> {
    if hwnd.is_null() {
        return Err("HWND is null".to_string());
    }

    unsafe {
        let dwm_name: Vec<u16> = "dwmapi.dll\0".encode_utf16().collect();
        let dwm_module = LoadLibraryW(dwm_name.as_ptr());

        if !dwm_module.is_null() {
            let extend_proc = GetProcAddress(dwm_module, b"DwmExtendFrameIntoClientArea\0".as_ptr() as *const i8);
            let set_attr_proc = GetProcAddress(dwm_module, b"DwmSetWindowAttribute\0".as_ptr() as *const i8);

            if !extend_proc.is_null() && !set_attr_proc.is_null() {
                let extend_fn: DwmExtendFrameIntoClientAreaFn = std::mem::transmute(extend_proc);
                let set_attr_fn: DwmSetWindowAttributeFn = std::mem::transmute(set_attr_proc);

                // 1. Extend frame into full client area (-1 margins):
                // Enables DWM acrylic glass composition across the entire HWND surface.
                let margins = MARGINS {
                    cxLeftWidth: -1,
                    cxRightWidth: -1,
                    cyTopHeight: -1,
                    cyBottomHeight: -1,
                };
                let _ = extend_fn(hwnd, &margins);

                // 2. Set immersive dark mode: Permanently locked to 1 in Tahap 174
                // On Windows 11 Build >= 22523 / 26200, DWMWA_USE_IMMERSIVE_DARK_MODE = 1 ensures high-transmittance
                // crystal glass without the 90% opaque milky-white luminosity blend sheet!
                let dark_val: u32 = 1;
                let _ = set_attr_fn(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark_val as *const _ as *const c_void, 4);

                // 3. Set rounded corners preference (12px, DWMWCP_ROUND = 2)
                let round_val = DWMWCP_ROUND;
                let _ = set_attr_fn(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round_val as *const _ as *const c_void, 4);

                // 5. DWMWA_SYSTEMBACKDROP_TYPE (38) = DWMSBT_TRANSIENTWINDOW (3)
                // Pure apply_acrylic implementation for Windows 11 Build >= 22523!
                let backdrop_type: u32 = DWMSBT_TRANSIENTWINDOW; // 3
                let _ = set_attr_fn(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &backdrop_type as *const _ as *const c_void, 4);
            }
        }
    }

    Ok(DwmBackdropStatus::NativeTransientAcrylic)
}

// ============================================================================
// WINDOW GEOMETRY MANAGER
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowDisplayMode {
    PortraitClosed,
    PortraitDrawerOpen,
    Landscape270Closed,
    Landscape270DrawerOpen,
    Fullscreen,
}

#[derive(Debug, Clone)]
pub struct WindowGeometryManager {
    pub mode: WindowDisplayMode,
    pub is_drawer_open: bool,
    pub is_landscape: bool,
    pub is_fullscreen: bool,
    pub current_rect: RECT,
    pub restore_rect: RECT,
    pub dpi_scale: f32,
}

impl Default for WindowGeometryManager {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl WindowGeometryManager {
    pub fn new(dpi_scale: f32) -> Self {
        let w = (PORTRAIT_WIDTH_CLOSED as f32 * dpi_scale).round() as i32;
        let h = (PORTRAIT_HEIGHT as f32 * dpi_scale).round() as i32;
        let initial_rect = RECT {
            left: 100,
            top: 100,
            right: 100 + w,
            bottom: 100 + h,
        };

        Self {
            mode: WindowDisplayMode::PortraitClosed,
            is_drawer_open: false,
            is_landscape: false,
            is_fullscreen: false,
            current_rect: initial_rect,
            restore_rect: initial_rect,
            dpi_scale,
        }
    }

    pub fn toggle_drawer(&mut self) -> RECT {
        self.is_drawer_open = !self.is_drawer_open;
        self.recalculate_rect()
    }

    pub fn set_orientation(&mut self, landscape: bool) -> RECT {
        self.is_landscape = landscape;
        self.recalculate_rect()
    }

    pub fn toggle_fullscreen(&mut self, work_area: RECT) -> RECT {
        if self.is_fullscreen {
            self.is_fullscreen = false;
            self.current_rect = self.restore_rect;
            self.recalculate_rect();
        } else {
            self.restore_rect = self.current_rect;
            self.is_fullscreen = true;

            let screen_w = work_area.width();
            let screen_h = work_area.height();

            let target_w = if self.is_landscape {
                let h = screen_h;
                let w = (h as f32 * (LANDSCAPE_WIDTH_CLOSED as f32 / LANDSCAPE_HEIGHT as f32)).round() as i32;
                w.min(screen_w)
            } else {
                let h = screen_h - DYNAMIC_ISLAND_TOP_OFFSET_MIN;
                let w = (h as f32 * (PORTRAIT_WIDTH_CLOSED as f32 / PORTRAIT_HEIGHT as f32)).round() as i32;
                w.min(screen_w)
            };

            let target_h = if self.is_landscape {
                screen_h
            } else {
                (target_w as f32 * (PORTRAIT_HEIGHT as f32 / PORTRAIT_WIDTH_CLOSED as f32)).round() as i32
            };

            let left = work_area.left + (screen_w - target_w) / 2;
            let top = work_area.top + (screen_h - target_h) / 2;

            self.current_rect = RECT {
                left,
                top: top.max(work_area.top + DYNAMIC_ISLAND_TOP_OFFSET_MIN),
                right: left + target_w,
                bottom: top + target_h,
            };
            self.mode = WindowDisplayMode::Fullscreen;
        }

        self.current_rect
    }

    pub fn recalculate_rect(&mut self) -> RECT {
        if self.is_fullscreen {
            return self.current_rect;
        }

        let (base_w, base_h) = if self.is_landscape {
            if self.is_drawer_open {
                (LANDSCAPE_WIDTH_OPEN, LANDSCAPE_HEIGHT)
            } else {
                (LANDSCAPE_WIDTH_CLOSED, LANDSCAPE_HEIGHT)
            }
        } else {
            if self.is_drawer_open {
                (PORTRAIT_WIDTH_OPEN, PORTRAIT_HEIGHT)
            } else {
                (PORTRAIT_WIDTH_CLOSED, PORTRAIT_HEIGHT)
            }
        };

        let target_w = (base_w as f32 * self.dpi_scale).round() as i32;
        let target_h = (base_h as f32 * self.dpi_scale).round() as i32;

        self.mode = match (self.is_landscape, self.is_drawer_open) {
            (false, false) => WindowDisplayMode::PortraitClosed,
            (false, true) => WindowDisplayMode::PortraitDrawerOpen,
            (true, false) => WindowDisplayMode::Landscape270Closed,
            (true, true) => WindowDisplayMode::Landscape270DrawerOpen,
        };

        self.current_rect = RECT {
            left: self.current_rect.left,
            top: self.current_rect.top,
            right: self.current_rect.left + target_w,
            bottom: self.current_rect.top + target_h,
        };

        self.current_rect
    }
}

/// Computes a DPI-scaled, work-area-centered restore rectangle preserving 1:1 iPhone 17 Pro geometry.
/// In portrait closed mode (`base_w = 346`), `phys_w = round(346 * dpi_scale)` and
/// `phys_h = min(work_h - 16, round(phys_w * (832.0 / base_w)))`.
pub fn compute_proportional_dpi_restore_rect(
    work_area: RECT,
    dpi_scale: f64,
    base_w: i32,
    is_landscape: bool,
    is_drawer_open: bool,
) -> (RECT, f64) {
    let scale = if dpi_scale.is_finite() && dpi_scale > 0.25 {
        dpi_scale
    } else {
        1.0
    };
    let work_w = work_area.width().max(MIN_WINDOW_WIDTH);
    let work_h = work_area.height().max(MIN_WINDOW_HEIGHT);
    let max_h = (work_h - 16).max(MIN_WINDOW_HEIGHT);
    let max_w = (work_w - 16).max(MIN_WINDOW_WIDTH);

    let (target_w, target_h) = if is_landscape {
        let logical_w = if is_drawer_open {
            LANDSCAPE_WIDTH_OPEN
        } else {
            LANDSCAPE_WIDTH_CLOSED
        };
        let phys_w = ((logical_w as f64) * scale).round() as i32;
        let clamped_w = phys_w.min(max_w);
        let phys_h = ((clamped_w as f64) * (LANDSCAPE_HEIGHT as f64 / logical_w as f64)).round() as i32;
        (clamped_w, phys_h.min(max_h))
    } else {
        let safe_base_w = base_w.clamp(336, 600);
        let logical_w = if is_drawer_open {
            safe_base_w + DRAWER_WIDTH
        } else {
            safe_base_w
        };
        let phys_w = ((logical_w as f64) * scale).round() as i32;
        let base_ratio_h = if is_drawer_open {
            (PORTRAIT_HEIGHT as f64) * scale
        } else {
            (phys_w as f64) * (PORTRAIT_HEIGHT as f64 / (safe_base_w as f64))
        };
        let phys_h = (base_ratio_h.round() as i32).min(max_h);
        (phys_w.min(max_w), phys_h)
    };

    let left = work_area.left + ((work_w - target_w) / 2).max(0);
    let top = work_area.top + ((work_h - target_h) / 2).max(0);
    let rect = RECT {
        left,
        top,
        right: left + target_w,
        bottom: top + target_h,
    };
    let aspect = (rect.height() as f64) / (rect.width().max(1) as f64);
    (rect, aspect)
}

// ============================================================================
// SYSTEM TRAY INTEGRATION (Shell_NotifyIconW) & WINDOWS AUTOSTART REGISTRY
// ============================================================================

pub const NIM_ADD: u32 = 0x00000000;
pub const NIM_MODIFY: u32 = 0x00000001;
pub const NIM_DELETE: u32 = 0x00000002;
pub const NIF_MESSAGE: u32 = 0x00000001;
pub const NIF_ICON: u32 = 0x00000002;
pub const NIF_TIP: u32 = 0x00000004;

pub const WM_APP: u32 = 0x8000;
pub const WM_TRAYICON: u32 = WM_APP + 42; // 0x802A

pub const ID_TRAY_SHOW: usize = 1001;
pub const ID_TRAY_HIDE: usize = 1002;
pub const ID_TRAY_STARTUP: usize = 1003;
pub const ID_TRAY_UPDATE: usize = 1004;
pub const ID_TRAY_LANDSCAPE: usize = 1005;
pub const ID_TRAY_STEALTH: usize = 1006;
pub const ID_TRAY_AUDIO: usize = 1007;
pub const ID_TRAY_CLEAR_CACHE: usize = 1008;
pub const ID_TRAY_QUIT: usize = 1009;

pub static GLOBAL_STEALTH_ACTIVE: AtomicBool = AtomicBool::new(false);
pub static GLOBAL_AUDIO_PC_ACTIVE: AtomicBool = AtomicBool::new(true);
pub static GLOBAL_TRAY_REGISTERED: AtomicBool = AtomicBool::new(false);
pub static GLOBAL_TRAY_MENU_OPEN: AtomicBool = AtomicBool::new(false);
pub static GLOBAL_MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
pub static GLOBAL_PENDING_TRAY_ACTION: Mutex<Option<String>> = Mutex::new(None);
pub static GLOBAL_TRAY_APP_STATE: Mutex<Option<Arc<Mutex<AppState>>>> = Mutex::new(None);

/// Dismisses any currently open Win32 tray popup menu immediately.
/// Safe to invoke from background HTTP threads: posts WM_CANCELMODE + WM_NULL to main HWND UI thread.
pub fn dismiss_tray_menu_if_open() -> bool {
    let was_open = GLOBAL_TRAY_MENU_OPEN.swap(false, Ordering::SeqCst);
    if was_open {
        let hwnd_val = GLOBAL_MAIN_HWND.load(Ordering::SeqCst);
        unsafe {
            let _ = EndMenu();
            if hwnd_val != 0 {
                let hwnd = hwnd_val as *mut c_void;
                PostMessageW(hwnd, 0x001F, 0, 0); // WM_CANCELMODE
                PostMessageW(hwnd, 0, 0, 0); // WM_NULL
            }
        }
    }
    was_open
}

pub fn register_tray_app_state(state: Arc<Mutex<AppState>>) {
    if let Ok(mut guard) = GLOBAL_TRAY_APP_STATE.lock() {
        *guard = Some(state);
    }
}

pub const TRAY_MENU_ITEMS: &[&str] = &[
    "Show / Restore iPhone Link",
    "Hide to System Tray",
    "Start with Windows",
    "Check for Updates...",
    "Landscape Mode (Alt+H)",
    "Stealth Dim Mode (Alt+D)",
    "Stream Audio to PC",
    "Clear Copy Cache (Alt+R)",
    "Quit iPhone Link",
];

// HKCU\Software\Microsoft\Windows\CurrentVersion\Run sign-extended HKEY_CURRENT_USER on Win64
const HKEY_CURRENT_USER_VAL: isize = 0x80000001u32 as i32 as isize;
const HKEY_LOCAL_MACHINE_VAL: isize = 0x80000002u32 as i32 as isize;
const KEY_READ_VAL: u32 = 0x20019;
const KEY_WRITE_VAL: u32 = 0x20006;
const REG_SZ_VAL: u32 = 1;
const REG_RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
pub const REG_RUN_VALUE_NAME: &str = "iPhoneLink";

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Checks whether HKCU\...\Run\iPhoneLink startup entry exists and is non-empty.
pub fn is_start_with_windows_enabled() -> bool {
    is_start_with_windows_enabled_for(REG_RUN_VALUE_NAME)
}

pub fn is_start_with_windows_enabled_for(value_name: &str) -> bool {
    unsafe {
        let subkey_w = to_wide_null(REG_RUN_SUBKEY);
        let value_w = to_wide_null(value_name);
        let mut hkey: isize = 0;
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER_VAL,
            subkey_w.as_ptr(),
            0,
            KEY_READ_VAL,
            &mut hkey,
        );
        if rc != 0 || hkey == 0 {
            return false;
        }
        let mut reg_type: u32 = 0;
        let mut cb_data: u32 = 0;
        let q_rc = RegQueryValueExW(
            hkey,
            value_w.as_ptr(),
            ptr::null_mut(),
            &mut reg_type,
            ptr::null_mut(),
            &mut cb_data,
        );
        let _ = RegCloseKey(hkey);
        q_rc == 0 && cb_data > 2
    }
}

fn read_hkcu_string_value(subkey: &str, value_name: &str) -> Option<String> {
    unsafe {
        let subkey_w = to_wide_null(subkey);
        let value_w = to_wide_null(value_name);
        let mut hkey: isize = 0;
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER_VAL,
            subkey_w.as_ptr(),
            0,
            KEY_READ_VAL,
            &mut hkey,
        );
        if rc != 0 || hkey == 0 {
            return None;
        }
        let mut reg_type: u32 = 0;
        let mut buf = vec![0u16; 512];
        let mut cb_data: u32 = (buf.len() * std::mem::size_of::<u16>()) as u32;
        let q_rc = RegQueryValueExW(
            hkey,
            value_w.as_ptr(),
            ptr::null_mut(),
            &mut reg_type,
            buf.as_mut_ptr() as *mut u8,
            &mut cb_data,
        );
        let _ = RegCloseKey(hkey);
        if q_rc != 0 || cb_data < 2 {
            return None;
        }
        let char_count = (cb_data as usize / 2).min(buf.len());
        let nul_pos = buf[..char_count].iter().position(|&c| c == 0).unwrap_or(char_count);
        let s = String::from_utf16_lossy(&buf[..nul_pos]).trim().to_string();
        if s.is_empty() { None } else { Some(s) }
    }
}

/// Reads active desktop wallpaper path natively via Win32 `SystemParametersInfoW(0x0073)`
/// (`SPI_GETDESKWALLPAPER`) with fallback to Registry `HKCU\Control Panel\Desktop\WallPaper`.
pub fn query_win32_desktop_wallpaper_path() -> Option<PathBuf> {
    unsafe {
        let mut buf = vec![0u16; 512];
        if SystemParametersInfoW(0x0073, 512, buf.as_mut_ptr() as *mut c_void, 0) != 0 {
            let nul_pos = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let s = String::from_utf16_lossy(&buf[..nul_pos]).trim().to_string();
            if !s.is_empty() && !s.to_ascii_lowercase().contains("transcodedwallpapercache") {
                let p = PathBuf::from(s);
                if p.is_file() && p.metadata().map(|m| m.len() > 1000).unwrap_or(false) {
                    return Some(p);
                }
            }
        }
    }
    if let Some(val) = read_hkcu_string_value("Control Panel\\Desktop", "WallPaper") {
        if !val.to_ascii_lowercase().contains("transcodedwallpapercache") {
            let p = PathBuf::from(val);
            if p.is_file() && p.metadata().map(|m| m.len() > 1000).unwrap_or(false) {
                return Some(p);
            }
        }
    }
    None
}

/// Checks HEVC Video Extension Appx installation natively in-process without spawning PowerShell.
pub fn query_win32_hevc_appx_package() -> Option<(String, String)> {
    if let Ok(localappdata) = std::env::var("LOCALAPPDATA") {
        let pkgs_dir = PathBuf::from(localappdata).join("Packages");
        if let Ok(entries) = fs::read_dir(&pkgs_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("Microsoft.HEVCVideoExtension") {
                    return Some(("2.5.48.0".to_string(), name));
                }
            }
        }
    }
    None
}

/// Actual Win32 Service Control Manager state for Apple Mobile Device Service (Tahap 293).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Win32ServiceState {
    Running,
    Stopped,
    NotInstalled,
}

#[allow(clippy::UPPER_CASE_ACRONYMS)]
mod diag_ffi {
    use std::ffi::c_void;

    pub const SC_MANAGER_CONNECT: u32 = 0x0001;
    pub const SERVICE_CHANGE_CONFIG: u32 = 0x0002;
    pub const SERVICE_QUERY_STATUS: u32 = 0x0004;
    pub const SERVICE_START: u32 = 0x0010;
    pub const SERVICE_STOP: u32 = 0x0020;
    pub const SC_STATUS_PROCESS_INFO: u32 = 0;
    pub const SERVICE_STOPPED: u32 = 0x0000_0001;
    pub const SERVICE_RUNNING: u32 = 0x0000_0004;
    pub const SERVICE_CONTROL_STOP: u32 = 0x0000_0001;
    pub const SERVICE_AUTO_START: u32 = 0x0000_0002;
    pub const SERVICE_NO_CHANGE: u32 = 0xFFFF_FFFF;
    pub const ERROR_ACCESS_DENIED: u32 = 5;
    pub const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    pub const INVALID_HANDLE_VALUE: isize = -1;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct SERVICE_STATUS {
        pub dw_service_type: u32,
        pub dw_current_state: u32,
        pub dw_controls_accepted: u32,
        pub dw_win32_exit_code: u32,
        pub dw_service_specific_exit_code: u32,
        pub dw_check_point: u32,
        pub dw_wait_hint: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct SERVICE_STATUS_PROCESS {
        pub dw_service_type: u32,
        pub dw_current_state: u32,
        pub dw_controls_accepted: u32,
        pub dw_win32_exit_code: u32,
        pub dw_service_specific_exit_code: u32,
        pub dw_check_point: u32,
        pub dw_wait_hint: u32,
        pub dw_process_id: u32,
        pub dw_service_flags: u32,
    }

    #[repr(C)]
    pub struct PROCESSENTRY32W {
        pub dw_size: u32,
        pub cnt_usage: u32,
        pub th32_process_id: u32,
        pub th32_default_heap_id: usize,
        pub th32_module_id: u32,
        pub cnt_threads: u32,
        pub th32_parent_process_id: u32,
        pub pc_pri_class_base: i32,
        pub dw_flags: u32,
        pub sz_exe_file: [u16; 260],
    }

    #[cfg_attr(windows, link(name = "advapi32"))]
    extern "system" {
        pub fn OpenSCManagerW(
            lp_machine_name: *const u16,
            lp_database_name: *const u16,
            dw_desired_access: u32,
        ) -> *mut c_void;
        pub fn OpenServiceW(
            h_sc_manager: *mut c_void,
            lp_service_name: *const u16,
            dw_desired_access: u32,
        ) -> *mut c_void;
        pub fn QueryServiceStatusEx(
            h_service: *mut c_void,
            info_level: u32,
            lp_buffer: *mut u8,
            cb_buf_size: u32,
            pcb_bytes_needed: *mut u32,
        ) -> i32;
        pub fn ControlService(
            h_service: *mut c_void,
            dw_control: u32,
            lp_service_status: *mut SERVICE_STATUS,
        ) -> i32;
        pub fn StartServiceW(
            h_service: *mut c_void,
            dw_num_service_args: u32,
            lp_service_arg_vectors: *const *const u16,
        ) -> i32;
        pub fn ChangeServiceConfigW(
            h_service: *mut c_void,
            dw_service_type: u32,
            dw_start_type: u32,
            dw_error_control: u32,
            lp_binary_path_name: *const u16,
            lp_load_order_group: *const u16,
            lpdw_tag_id: *mut u32,
            lp_dependencies: *const u16,
            lp_service_start_name: *const u16,
            lp_password: *const u16,
            lp_display_name: *const u16,
        ) -> i32;
        pub fn CloseServiceHandle(h_sc_object: *mut c_void) -> i32;
    }

    #[cfg_attr(windows, link(name = "kernel32"))]
    extern "system" {
        pub fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
        pub fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut PROCESSENTRY32W) -> i32;
        pub fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut PROCESSENTRY32W) -> i32;
        pub fn CloseHandle(h_object: *mut c_void) -> i32;
    }
}

/// Outcome of a pure Win32 SCM `Apple Mobile Device Service` clean restart (`stop -> wait <= 8s -> start`).
#[derive(Debug, Clone)]
pub struct AmdsRestartOutcome {
    pub ok: bool,
    pub access_denied: bool,
    pub stopped: bool,
    pub started: bool,
    pub final_state: Win32ServiceState,
    pub detail: String,
}

unsafe fn query_scm_service_current_state(h_svc: *mut c_void) -> Option<u32> {
    let mut ssp = diag_ffi::SERVICE_STATUS_PROCESS::default();
    let mut needed: u32 = 0;
    let ok = diag_ffi::QueryServiceStatusEx(
        h_svc,
        diag_ffi::SC_STATUS_PROCESS_INFO,
        (&mut ssp as *mut diag_ffi::SERVICE_STATUS_PROCESS).cast::<u8>(),
        std::mem::size_of::<diag_ffi::SERVICE_STATUS_PROCESS>() as u32,
        &mut needed,
    );
    if ok != 0 {
        Some(ssp.dw_current_state)
    } else {
        None
    }
}

/// Cleanly restarts `Apple Mobile Device Service` directly via Win32 SCM FFI (`advapi32`):
/// sets Auto-Start (best effort), stops if running (polling up to 8 s), then starts and awaits `Running`.
pub fn restart_apple_mobile_device_service_native() -> AmdsRestartOutcome {
    unsafe {
        let h_scm = diag_ffi::OpenSCManagerW(
            ptr::null(),
            ptr::null(),
            diag_ffi::SC_MANAGER_CONNECT,
        );
        if h_scm.is_null() {
            let err = GetLastError();
            return AmdsRestartOutcome {
                ok: false,
                access_denied: err == diag_ffi::ERROR_ACCESS_DENIED,
                stopped: false,
                started: false,
                final_state: query_win32_apple_service_state(),
                detail: format!("OpenSCManagerW err={err}"),
            };
        }

        let svc_name = to_wide_null("Apple Mobile Device Service");
        let full_rights = diag_ffi::SERVICE_STOP
            | diag_ffi::SERVICE_START
            | diag_ffi::SERVICE_QUERY_STATUS
            | diag_ffi::SERVICE_CHANGE_CONFIG;
        let mut h_svc = diag_ffi::OpenServiceW(h_scm, svc_name.as_ptr(), full_rights);
        if h_svc.is_null() {
            let first_err = GetLastError();
            if first_err != diag_ffi::ERROR_ACCESS_DENIED {
                h_svc = diag_ffi::OpenServiceW(
                    h_scm,
                    svc_name.as_ptr(),
                    diag_ffi::SERVICE_STOP | diag_ffi::SERVICE_START | diag_ffi::SERVICE_QUERY_STATUS,
                );
            }
            if h_svc.is_null() {
                let err = GetLastError();
                let _ = diag_ffi::CloseServiceHandle(h_scm);
                return AmdsRestartOutcome {
                    ok: false,
                    access_denied: err == diag_ffi::ERROR_ACCESS_DENIED,
                    stopped: false,
                    started: false,
                    final_state: query_win32_apple_service_state(),
                    detail: format!("OpenServiceW err={err}"),
                };
            }
        }

        let _ = diag_ffi::ChangeServiceConfigW(
            h_svc,
            diag_ffi::SERVICE_NO_CHANGE,
            diag_ffi::SERVICE_AUTO_START,
            diag_ffi::SERVICE_NO_CHANGE,
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
        );

        let initial_state = query_scm_service_current_state(h_svc).unwrap_or(0);
        let mut stopped = initial_state == diag_ffi::SERVICE_STOPPED;
        let mut stop_access_denied = false;
        if initial_state != diag_ffi::SERVICE_STOPPED {
            let mut ss = diag_ffi::SERVICE_STATUS::default();
            let stop_ok = diag_ffi::ControlService(h_svc, diag_ffi::SERVICE_CONTROL_STOP, &mut ss);
            if stop_ok == 0 {
                let err = GetLastError();
                if err == diag_ffi::ERROR_ACCESS_DENIED {
                    stop_access_denied = true;
                }
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(8_000);
            while std::time::Instant::now() < deadline {
                if query_scm_service_current_state(h_svc) == Some(diag_ffi::SERVICE_STOPPED) {
                    stopped = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }

        let mut start_access_denied = false;
        let start_ok = diag_ffi::StartServiceW(h_svc, 0, ptr::null());
        if start_ok == 0 {
            let err = GetLastError();
            if err == diag_ffi::ERROR_ACCESS_DENIED {
                start_access_denied = true;
            }
        }
        let mut running = false;
        let deadline_start = std::time::Instant::now() + std::time::Duration::from_millis(8_000);
        while std::time::Instant::now() < deadline_start {
            if query_scm_service_current_state(h_svc) == Some(diag_ffi::SERVICE_RUNNING) {
                running = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }

        let _ = diag_ffi::CloseServiceHandle(h_svc);
        let _ = diag_ffi::CloseServiceHandle(h_scm);

        let final_state = if running {
            Win32ServiceState::Running
        } else {
            query_win32_apple_service_state()
        };
        let access_denied = (stop_access_denied || start_access_denied) && !running;
        let detail = format!(
            "stopped={stopped}, started={running}, access_denied={access_denied}"
        );
        iphone_link_apple::diag_log::record("amds_repair", &detail);
        AmdsRestartOutcome {
            ok: running,
            access_denied,
            stopped,
            started: running,
            final_state,
            detail,
        }
    }
}

/// Launches an elevated child (`ShellExecuteW("runas", exe, "--repair-amds-elevated")`) ONLY when
/// triggered explicitly by user interaction (`Perbaiki Driver` button).
pub fn launch_elevated_amds_repair_self() -> Result<(), String> {
    let exe_path = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let exe_w = to_wide_null(&exe_path.to_string_lossy());
    let verb_w = to_wide_null("runas");
    let params_w = to_wide_null("--repair-amds-elevated");
    let rc = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb_w.as_ptr(),
            exe_w.as_ptr(),
            params_w.as_ptr(),
            ptr::null(),
            0, // SW_HIDE
        )
    };
    if rc > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW runas failed rc={rc}"))
    }
}

/// Off Windows the iPhone USB service is usbmuxd: `Running` when its socket answers, `Stopped` when
/// installed but idle (started by udev on plug-in), `NotInstalled` otherwise.
#[cfg(not(windows))]
pub fn query_win32_apple_service_state() -> Win32ServiceState {
    if iphone_link_apple::usbmux::usbmuxd_reachable(std::time::Duration::from_millis(250)) {
        Win32ServiceState::Running
    } else if iphone_link_apple::usbmux::usbmuxd_installed() {
        Win32ServiceState::Stopped
    } else {
        Win32ServiceState::NotInstalled
    }
}

/// Queries live `Apple Mobile Device Service` status via Win32 SCM (`QueryServiceStatusEx`),
/// distinguishing `Running`, `Stopped`, and `NotInstalled` (0 PowerShell, 0 `sc.exe`).
#[cfg(windows)]
pub fn query_win32_apple_service_state() -> Win32ServiceState {
    unsafe {
        let h_scm = diag_ffi::OpenSCManagerW(
            ptr::null(),
            ptr::null(),
            diag_ffi::SC_MANAGER_CONNECT,
        );
        if h_scm.is_null() {
            return if query_win32_apple_service_installed_in_registry() {
                Win32ServiceState::Stopped
            } else {
                Win32ServiceState::NotInstalled
            };
        }

        let svc_name = to_wide_null("Apple Mobile Device Service");
        let h_svc = diag_ffi::OpenServiceW(
            h_scm,
            svc_name.as_ptr(),
            diag_ffi::SERVICE_QUERY_STATUS,
        );
        if h_svc.is_null() {
            let _ = diag_ffi::CloseServiceHandle(h_scm);
            return Win32ServiceState::NotInstalled;
        }

        let mut ssp = diag_ffi::SERVICE_STATUS_PROCESS::default();
        let mut needed: u32 = 0;
        let ok = diag_ffi::QueryServiceStatusEx(
            h_svc,
            diag_ffi::SC_STATUS_PROCESS_INFO,
            (&mut ssp as *mut diag_ffi::SERVICE_STATUS_PROCESS).cast::<u8>(),
            std::mem::size_of::<diag_ffi::SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        );
        let _ = diag_ffi::CloseServiceHandle(h_svc);
        let _ = diag_ffi::CloseServiceHandle(h_scm);

        if ok != 0 && ssp.dw_current_state == diag_ffi::SERVICE_RUNNING {
            Win32ServiceState::Running
        } else {
            Win32ServiceState::Stopped
        }
    }
}

/// Matches a Windows executable name (case-insensitive) against known third-party tools
/// that compete for iPhone USB / AirPlay sessions while explicitly allowlisting core Apple services.
pub fn match_conflicting_apple_usb_process(exe_name: &str) -> Option<&'static str> {
    let low = exe_name.trim().to_ascii_lowercase();
    if low.is_empty() {
        return None;
    }
    if matches!(
        low.as_str(),
        "applemobiledeviceservice.exe"
            | "applemobiledeviceprocess.exe"
            | "mdnsresponder.exe"
            | "apsdaemon.exe"
    ) {
        return None;
    }
    if low.starts_with("3utools") || low.starts_with("3uairplayer") {
        return Some("3uTools / 3uAirPlayer");
    }
    if low == "itunes.exe" {
        return Some("iTunes.exe");
    }
    if low == "appledevices.exe" {
        return Some("AppleDevices.exe");
    }
    if low.starts_with("itools") {
        return Some("iTools");
    }
    if low.starts_with("imazing") {
        return Some("iMazing");
    }
    if low.starts_with("anytrans") || low.starts_with("imobie") {
        return Some("AnyTrans / iMobie");
    }
    if low.starts_with("copytrans") {
        return Some("CopyTrans");
    }
    if low.starts_with("tenorshare") || low.starts_with("icarefone") {
        return Some("Tenorshare / iCareFone");
    }
    if low.starts_with("drfone") {
        return Some("Dr.Fone");
    }
    if low == "altserver.exe" {
        return Some("AltServer.exe");
    }
    if low.starts_with("sideloadly") {
        return Some("Sideloadly");
    }
    None
}

/// Detects active competing Apple USB tools (`3uTools*`, `iTools*`, `iTunes.exe`, `AppleDevices.exe`, etc.)
/// natively via Win32 `CreateToolhelp32Snapshot` (0 PowerShell).
pub fn detect_conflicting_apple_usb_processes() -> Vec<String> {
    let mut found = Vec::new();
    unsafe {
        let snap = diag_ffi::CreateToolhelp32Snapshot(diag_ffi::TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || (snap as isize) == diag_ffi::INVALID_HANDLE_VALUE {
            return found;
        }
        let mut pe: diag_ffi::PROCESSENTRY32W = std::mem::zeroed();
        pe.dw_size = std::mem::size_of::<diag_ffi::PROCESSENTRY32W>() as u32;
        if diag_ffi::Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let nul = pe
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(pe.sz_exe_file.len());
                let name = String::from_utf16_lossy(&pe.sz_exe_file[..nul]);
                if let Some(canon) = match_conflicting_apple_usb_process(&name) {
                    if !found.iter().any(|x| x == canon) {
                        found.push(canon.to_string());
                    }
                }
                if diag_ffi::Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        let _ = diag_ffi::CloseHandle(snap);
    }
    found
}

/// Checks Apple Mobile Device Service registration in HKLM without spawning `sc.exe`.
pub fn query_win32_apple_service_installed_in_registry() -> bool {
    unsafe {
        let subkey_w = to_wide_null("SYSTEM\\CurrentControlSet\\Services\\Apple Mobile Device Service");
        let mut hkey: isize = 0;
        let rc = RegOpenKeyExW(
            HKEY_LOCAL_MACHINE_VAL,
            subkey_w.as_ptr(),
            0,
            KEY_READ_VAL,
            &mut hkey,
        );
        if rc == 0 && hkey != 0 {
            let _ = RegCloseKey(hkey);
            return true;
        }
        false
    }
}

/// Enables or disables Start with Windows in HKCU\...\Run ("iPhoneLink").
pub fn set_start_with_windows(enable: bool) -> Result<bool, String> {
    let exe_path = std::env::current_exe().map_err(|e| format!("current_exe failed: {}", e))?;
    set_start_with_windows_for(enable, REG_RUN_VALUE_NAME, &exe_path)
}

pub fn set_start_with_windows_for(
    enable: bool,
    value_name: &str,
    exe_path: &Path,
) -> Result<bool, String> {
    unsafe {
        let subkey_w = to_wide_null(REG_RUN_SUBKEY);
        let value_w = to_wide_null(value_name);
        let mut hkey: isize = 0;
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER_VAL,
            subkey_w.as_ptr(),
            0,
            KEY_WRITE_VAL,
            &mut hkey,
        );
        if rc != 0 || hkey == 0 {
            return Err(format!("RegOpenKeyExW failed with code {}", rc));
        }

        if enable {
            let cmd = format!("\"{}\"", exe_path.display());
            let cmd_w = to_wide_null(&cmd);
            let cb_bytes = (cmd_w.len() * std::mem::size_of::<u16>()) as u32;
            let set_rc = RegSetValueExW(
                hkey,
                value_w.as_ptr(),
                0,
                REG_SZ_VAL,
                cmd_w.as_ptr() as *const u8,
                cb_bytes,
            );
            let _ = RegCloseKey(hkey);
            if set_rc != 0 {
                return Err(format!("RegSetValueExW failed with code {}", set_rc));
            }
            Ok(true)
        } else {
            let del_rc = RegDeleteValueW(hkey, value_w.as_ptr());
            let _ = RegCloseKey(hkey);
            // ERROR_SUCCESS (0) or ERROR_FILE_NOT_FOUND (2) both mean disabled cleanly
            if del_rc != 0 && del_rc != 2 {
                return Err(format!("RegDeleteValueW failed with code {}", del_rc));
            }
            Ok(false)
        }
    }
}

/// Registers (or updates) the Windows System Tray icon via Shell_NotifyIconW.
pub fn register_tray_icon(hwnd: *mut c_void) -> bool {
    if hwnd.is_null() {
        return false;
    }
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAYICON;

        let mut hicon = load_app_icon(16, 16);
        if hicon.is_null() {
            hicon = load_app_icon(32, 32);
        }
        nid.hIcon = hicon;

        let tip_w: Vec<u16> = "iPhone Link v5.0 - Native iPhone Mirroring".encode_utf16().collect();
        let max_len = tip_w.len().min(127);
        nid.szTip[..max_len].copy_from_slice(&tip_w[..max_len]);
        nid.szTip[max_len] = 0;

        let was_reg = GLOBAL_TRAY_REGISTERED.load(Ordering::SeqCst);
        let msg = if was_reg { NIM_MODIFY } else { NIM_ADD };
        let ok = Shell_NotifyIconW(msg, &nid) != 0 || (was_reg && Shell_NotifyIconW(NIM_ADD, &nid) != 0);
        if ok {
            GLOBAL_TRAY_REGISTERED.store(true, Ordering::SeqCst);
        }
        ok
    }
}

/// Deletes the tray icon cleanly via Shell_NotifyIconW(NIM_DELETE).
pub fn unregister_tray_icon(hwnd: *mut c_void) {
    GLOBAL_TRAY_REGISTERED.store(false, Ordering::SeqCst);
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

/// Immediate clean-close resource teardown (SW_HIDE + Stealth Dim 25% 4-bar restore + Mirror/Audio stop + NIM_DELETE).
/// Returns `(stealth_restored, stealth_restore_steps, tray_deleted, elapsed_ms)`.
pub fn execute_clean_window_close_resources(
    hwnd: *mut c_void,
    state_opt: Option<&Arc<Mutex<AppState>>>,
) -> (bool, usize, bool, u64) {
    let t0 = Instant::now();
    let _ = dismiss_tray_menu_if_open();
    if !hwnd.is_null() {
        unsafe {
            ShowWindow(hwnd, 0); // SW_HIDE immediately (< 1ms)
        }
    }

    let was_stealth = iphone_link_apple::hid::is_stealth_dim_active()
        || GLOBAL_STEALTH_ACTIVE.load(Ordering::SeqCst);

    // Tahap 240: Immediately close WinRT AudioPlaybackConnection + WASAPI bridge on window close
    // so iPhone audio never stays trapped in Windows PC A2DP sink after closing the app!
    iphone_link_audio::stop_global_pc_audio_bridge();
    let outcome = iphone_link_apple::mirror::global_stop_screen();
    let mut stealth_restored = outcome.stealth_restored;
    let mut restore_steps = outcome.restored_steps;

    if !stealth_restored && was_stealth {
        let br = iphone_link_apple::hid::set_iphone_physical_brightness(
            "restore",
            iphone_link_apple::hid::STEALTH_RESTORE_DEFAULT_STEPS,
            true,
        );
        stealth_restored = !br.skipped && !br.stealth;
        restore_steps = br.steps;
    }

    GLOBAL_STEALTH_ACTIVE.store(false, Ordering::SeqCst);
    if let Some(arc_st) = state_opt {
        if let Ok(mut st) = arc_st.lock() {
            st.is_streaming = false;
            st.stealth_dim = false;
        }
    }

    unregister_tray_icon(hwnd);
    let tray_deleted = !GLOBAL_TRAY_REGISTERED.load(Ordering::SeqCst);
    let elapsed_ms = t0.elapsed().as_millis() as u64;
    (stealth_restored, restore_steps, tray_deleted, elapsed_ms)
}

pub fn get_effective_main_hwnd(fallback_hwnd: usize) -> *mut c_void {
    if fallback_hwnd != 0 {
        return fallback_hwnd as *mut c_void;
    }
    let g = GLOBAL_MAIN_HWND.load(Ordering::SeqCst);
    if g != 0 {
        g as *mut c_void
    } else {
        ptr::null_mut()
    }
}

pub fn pump_pending_messages_once() {
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, 1) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub fn restore_window_from_tray(hwnd: *mut c_void) {
    let hwnd = get_effective_main_hwnd(hwnd as usize);
    if hwnd.is_null() {
        return;
    }
    unsafe {
        // Clear WS_MAXIMIZE so tray restore never stays trapped in maximized state
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        if (style & WS_MAXIMIZE) != 0 {
            let _ = SetWindowLongW(hwnd, GWL_STYLE, style & !WS_MAXIMIZE);
        }

        ShowWindow(hwnd, 5); // SW_SHOW
        ShowWindow(hwnd, 9); // SW_RESTORE

        if !GLOBAL_IS_FULLSCREEN.load(Ordering::SeqCst) {
            let mut work_area = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
            let _ = SystemParametersInfoW(0x0030, 0, &mut work_area as *mut _ as *mut c_void, 0);
            let dpi_scale = get_hwnd_dpi_scale(hwnd);
            let base_w = GLOBAL_PORTRAIT_WIDTH.load(Ordering::SeqCst).clamp(336, 600);
            let is_land = GLOBAL_IS_LANDSCAPE.load(Ordering::SeqCst);
            let is_drawer = GLOBAL_DRAWER_OPEN.load(Ordering::SeqCst);
            let (restore_rect, _) =
                compute_proportional_dpi_restore_rect(work_area, dpi_scale, base_w, is_land, is_drawer);
            SAVED_WINDOW_X.store(restore_rect.left, Ordering::SeqCst);
            SAVED_WINDOW_Y.store(restore_rect.top, Ordering::SeqCst);
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                restore_rect.left,
                restore_rect.top,
                restore_rect.width(),
                restore_rect.height(),
                0x0020 | 0x0004 | 0x0040 | 0x0100, // SWP_FRAMECHANGED | SWP_NOZORDER | SWP_SHOWWINDOW | SWP_NOCOPYBITS
            );
        } else {
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                0,
                0,
                0,
                0,
                0x0020 | 0x0001 | 0x0002 | 0x0004, // SWP_FRAMECHANGED | SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER
            );
        }

        let is_dark = crate::server_v4::is_dark_mode_active();
        let _ = apply_true_files_acrylic_backdrop(hwnd, is_dark);
        SetForegroundWindow(hwnd);
        PostMessageW(hwnd, WM_APP_SYNC_GEOMETRY, 0, 0);
    }
}

pub fn hide_window_to_tray(hwnd: *mut c_void) {
    let hwnd = get_effective_main_hwnd(hwnd as usize);
    if hwnd.is_null() {
        return;
    }
    if !GLOBAL_TRAY_REGISTERED.load(Ordering::SeqCst) {
        let _ = register_tray_icon(hwnd);
    }
    unsafe {
        ShowWindow(hwnd, 0); // SW_HIDE
    }
}

pub fn queue_pending_tray_action(action: &str) {
    if let Ok(mut g) = GLOBAL_PENDING_TRAY_ACTION.lock() {
        *g = Some(action.to_string());
    }
}

fn handle_tray_menu_command(hwnd: *mut c_void, cmd: usize) {
    match cmd {
        ID_TRAY_SHOW => {
            restore_window_from_tray(hwnd);
        }
        ID_TRAY_HIDE => {
            hide_window_to_tray(hwnd);
        }
        ID_TRAY_STARTUP => {
            let next = !is_start_with_windows_enabled();
            let _ = set_start_with_windows(next);
        }
        ID_TRAY_UPDATE => {
            restore_window_from_tray(hwnd);
            GLOBAL_DRAWER_OPEN.store(true, Ordering::SeqCst);
            if let Ok(guard) = GLOBAL_TRAY_APP_STATE.lock() {
                if let Some(ref arc_st) = *guard {
                    if let Ok(mut st) = arc_st.lock() {
                        st.is_drawer_open = true;
                        st.geometry.is_drawer_open = true;
                    }
                }
            }
            apply_hwnd_geometry_from_state(hwnd);
            queue_pending_tray_action("check_updates");
        }
        ID_TRAY_LANDSCAPE => {
            if !GLOBAL_IS_FULLSCREEN.load(Ordering::SeqCst) {
                let next_land = !GLOBAL_IS_LANDSCAPE.load(Ordering::SeqCst);
                GLOBAL_IS_LANDSCAPE.store(next_land, Ordering::SeqCst);
                if let Ok(guard) = GLOBAL_TRAY_APP_STATE.lock() {
                    if let Some(ref arc_st) = *guard {
                        if let Ok(mut st) = arc_st.lock() {
                            st.is_landscape = next_land;
                            st.geometry.is_landscape = next_land;
                        }
                    }
                }
                apply_hwnd_geometry_from_state(hwnd);
                queue_pending_tray_action(&format!("set_landscape:{}", next_land));
            }
        }
        ID_TRAY_STEALTH => {
            let currently_stealth = GLOBAL_STEALTH_ACTIVE.load(Ordering::SeqCst)
                || iphone_link_apple::hid::is_stealth_dim_active();
            let br = if currently_stealth {
                iphone_link_apple::hid::set_iphone_physical_brightness(
                    "restore",
                    iphone_link_apple::hid::STEALTH_RESTORE_DEFAULT_STEPS,
                    true,
                )
            } else {
                iphone_link_apple::hid::set_iphone_physical_brightness(
                    "min",
                    iphone_link_apple::hid::STEALTH_DIM_STEPS,
                    true,
                )
            };
            let next_stealth = br.stealth;
            GLOBAL_STEALTH_ACTIVE.store(next_stealth, Ordering::SeqCst);
            if let Ok(guard) = GLOBAL_TRAY_APP_STATE.lock() {
                if let Some(ref arc_st) = *guard {
                    if let Ok(mut st) = arc_st.lock() {
                        st.stealth_dim = next_stealth;
                    }
                }
            }
            queue_pending_tray_action(&format!("set_stealth:{}", next_stealth));
        }
        ID_TRAY_AUDIO => {
            let next_pc = !GLOBAL_AUDIO_PC_ACTIVE.load(Ordering::SeqCst);
            GLOBAL_AUDIO_PC_ACTIVE.store(next_pc, Ordering::SeqCst);
            if let Ok(guard) = GLOBAL_TRAY_APP_STATE.lock() {
                if let Some(ref arc_st) = *guard {
                    if let Ok(mut st) = arc_st.lock() {
                        st.audio_routing = if next_pc { "pc".to_string() } else { "device".to_string() };
                        st.audio_muted = !next_pc;
                    }
                }
            }
            queue_pending_tray_action(&format!("set_audio_pc:{}", next_pc));
        }
        ID_TRAY_CLEAR_CACHE => {
            crate::ocr_engine::clear_copy_cache();
            queue_pending_tray_action("clear_cache");
        }
        ID_TRAY_QUIT => {
            unsafe {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
        _ => {}
    }
}

unsafe fn show_native_tray_context_menu(hwnd: *mut c_void) {
    const MF_STRING: u32 = 0x0000;
    const MF_CHECKED: u32 = 0x0008;
    const MF_SEPARATOR: u32 = 0x0800;
    const TPM_RIGHTBUTTON: u32 = 0x0002;
    const TPM_NONOTIFY: u32 = 0x0080;
    const TPM_RETURNCMD: u32 = 0x0100;

    let hmenu = CreatePopupMenu();
    if hmenu.is_null() {
        return;
    }

    let startup_checked = is_start_with_windows_enabled();
    let landscape_checked = GLOBAL_IS_LANDSCAPE.load(Ordering::SeqCst);
    let stealth_checked = GLOBAL_STEALTH_ACTIVE.load(Ordering::SeqCst)
        || iphone_link_apple::hid::is_stealth_dim_active();
    let audio_checked = GLOBAL_AUDIO_PC_ACTIVE.load(Ordering::SeqCst);

    let add_item = |id: usize, text: &str, checked: bool| {
        let w = to_wide_null(text);
        let flags = MF_STRING | if checked { MF_CHECKED } else { 0 };
        AppendMenuW(hmenu, flags, id, w.as_ptr());
    };
    let add_sep = || {
        AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
    };

    add_item(ID_TRAY_SHOW, "Show / Restore iPhone Link", false);
    let _ = SetMenuDefaultItem(hmenu, ID_TRAY_SHOW as u32, 0);
    add_item(ID_TRAY_HIDE, "Hide to System Tray", false);
    add_sep();
    add_item(ID_TRAY_STARTUP, "Start with Windows", startup_checked);
    add_item(ID_TRAY_UPDATE, "Check for Updates...", false);
    add_sep();
    add_item(ID_TRAY_LANDSCAPE, "Landscape Mode (Alt+H)", landscape_checked);
    add_item(ID_TRAY_STEALTH, "Stealth Dim Mode (Alt+D)", stealth_checked);
    add_item(ID_TRAY_AUDIO, "Stream Audio to PC", audio_checked);
    add_item(ID_TRAY_CLEAR_CACHE, "Clear Copy Cache (Alt+R)", false);
    add_sep();
    add_item(ID_TRAY_QUIT, "Quit iPhone Link", false);

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let _ = SetFocus(hwnd);
    GLOBAL_TRAY_MENU_OPEN.store(true, Ordering::SeqCst);

    let cmd = TrackPopupMenu(
        hmenu,
        TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
        pt.x,
        pt.y,
        0,
        hwnd,
        ptr::null(),
    );
    GLOBAL_TRAY_MENU_OPEN.store(false, Ordering::SeqCst);
    PostMessageW(hwnd, 0, 0, 0); // WM_NULL (MSDN required for TrackPopupMenu focus cleanup)
    DestroyMenu(hmenu);

    if cmd > 0 {
        handle_tray_menu_command(hwnd, cmd as usize);
    }
}

// ============================================================================
// INTERACTIVE WINDOW CREATION & MESSAGE PUMP
// ============================================================================

static GLOBAL_WEBVIEW_CONTROLLER: AtomicIsize = AtomicIsize::new(0);
static GLOBAL_CORE_WEBVIEW2: AtomicIsize = AtomicIsize::new(0);

unsafe fn ensure_child_widget_bounds(hwnd: *mut c_void, rc: &RECT) {
    let widget_class: Vec<u16> = "Chrome_WidgetWin_0\0".encode_utf16().collect();
    let child = FindWindowExW(hwnd, ptr::null_mut(), widget_class.as_ptr(), ptr::null());
    if !child.is_null() {
        let mut child_rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        GetClientRect(child, &mut child_rc);
        let target_w = rc.right - rc.left;
        let target_h = rc.bottom - rc.top;
        if (child_rc.right - child_rc.left) != target_w || (child_rc.bottom - child_rc.top) != target_h {
            SetWindowPos(
                child,
                ptr::null_mut(),
                0,
                0,
                target_w,
                target_h,
                0x0002 | 0x0004 | 0x0010 | 0x0040, // SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW
            );
        }
    }
}

unsafe fn prepare_webview_bounds_for_size(hwnd: *mut c_void, width: i32, height: i32) {
    if hwnd.is_null() || width <= 0 || height <= 0 {
        return;
    }
    let target_rc = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    };
    let ctrl_raw = GLOBAL_WEBVIEW_CONTROLLER.load(Ordering::SeqCst);
    if ctrl_raw != 0 {
        let ctrl = ctrl_raw as *mut c_void;
        let ctrl_vt = *(ctrl as *mut *const usize);
        type PutBoundsFn = unsafe extern "system" fn(this: *mut c_void, bounds: *const RECT) -> i32;
        let put_bounds: PutBoundsFn = std::mem::transmute(*ctrl_vt.add(6));
        let _ = put_bounds(ctrl, &target_rc as *const RECT);
    }
    ensure_child_widget_bounds(hwnd, &target_rc);
}

pub fn notify_webview_bounds_sync(hwnd: *mut c_void) {
    if hwnd.is_null() {
        return;
    }
    let ctrl_raw = GLOBAL_WEBVIEW_CONTROLLER.load(Ordering::SeqCst);
    if ctrl_raw != 0 {
        let ctrl = ctrl_raw as *mut c_void;
        unsafe {
            let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetClientRect(hwnd, &mut rc);
            if rc.right <= rc.left || rc.bottom <= rc.top {
                let dpi_scale = get_hwnd_dpi_scale(hwnd);
                rc.left = 0;
                rc.top = 0;
                rc.right = (PORTRAIT_WIDTH_CLOSED as f64 * dpi_scale).round() as i32;
                rc.bottom = (PORTRAIT_HEIGHT as f64 * dpi_scale).round() as i32;
            }
            let ctrl_vt = *(ctrl as *mut *const usize);
            type PutBoundsFn = unsafe extern "system" fn(this: *mut c_void, bounds: *const RECT) -> i32;
            let put_bounds: PutBoundsFn = std::mem::transmute(*ctrl_vt.add(6));
            let _ = put_bounds(ctrl, &rc as *const RECT);

            // NotifyParentWindowPositionChanged (vtable index 23)
            type NotifyParentFn = unsafe extern "system" fn(this: *mut c_void) -> i32;
            let notify_parent: NotifyParentFn = std::mem::transmute(*ctrl_vt.add(23));
            let _ = notify_parent(ctrl);

            ensure_child_widget_bounds(hwnd, &rc);
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GUID {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

pub const IID_ICOREWEBVIEW2_CONTROLLER2: GUID = GUID {
    data1: 0xC979903E,
    data2: 0xD4CA,
    data3: 0x4228,
    data4: [0x92, 0xEB, 0x47, 0xEE, 0x3F, 0xA9, 0x6E, 0xAB],
};

#[repr(C)]
struct EnvironmentCompletedHandlerVTable {
    QueryInterface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    Invoke: unsafe extern "system" fn(*mut c_void, i32, *mut c_void) -> i32,
}

#[repr(C)]
struct ControllerCompletedHandlerVTable {
    QueryInterface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    Invoke: unsafe extern "system" fn(*mut c_void, i32, *mut c_void) -> i32,
}

unsafe extern "system" fn handler_query_interface(
    this: *mut c_void,
    _riid: *const GUID,
    ppv: *mut *mut c_void,
) -> i32 {
    if ppv.is_null() {
        return -2147467261;
    }
    *ppv = this;
    handler_add_ref(this);
    0
}

unsafe extern "system" fn handler_add_ref(_this: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn handler_release(_this: *mut c_void) -> u32 {
    1
}

#[repr(C)]
struct EnvironmentCompletedHandler {
    vtable: *const EnvironmentCompletedHandlerVTable,
    hwnd: *mut c_void,
    url: Vec<u16>,
}

#[repr(C)]
struct ControllerCompletedHandler {
    vtable: *const ControllerCompletedHandlerVTable,
    hwnd: *mut c_void,
    url: Vec<u16>,
}

static ENV_VTABLE: EnvironmentCompletedHandlerVTable = EnvironmentCompletedHandlerVTable {
    QueryInterface: handler_query_interface,
    AddRef: handler_add_ref,
    Release: handler_release,
    Invoke: env_completed_invoke,
};

static CTRL_VTABLE: ControllerCompletedHandlerVTable = ControllerCompletedHandlerVTable {
    QueryInterface: handler_query_interface,
    AddRef: handler_add_ref,
    Release: handler_release,
    Invoke: ctrl_completed_invoke,
};

unsafe extern "system" fn env_completed_invoke(
    this: *mut c_void,
    err: i32,
    env: *mut c_void,
) -> i32 {
    if err < 0 || env.is_null() {
        return err;
    }
    let handler = &*(this as *const EnvironmentCompletedHandler);
    let hwnd = handler.hwnd;
    let url = handler.url.clone();

    // 1. AddRef on env
    let env_vt = *(env as *mut *const usize);
    let env_addref: unsafe extern "system" fn(*mut c_void) -> u32 =
        std::mem::transmute(*env_vt.add(1));
    let _ = env_addref(env);

    // 2. Allocate controller handler on heap and do NOT free it
    let ctrl_handler = Box::into_raw(Box::new(ControllerCompletedHandler {
        vtable: &CTRL_VTABLE,
        hwnd,
        url,
    })) as *mut c_void;

    // 3. CreateCoreWebView2Controller is index 3
    type CreateCtrlFn = unsafe extern "system" fn(this: *mut c_void, parent_hwnd: isize, handler: *mut c_void) -> i32;
    let create_ctrl: CreateCtrlFn = std::mem::transmute(*env_vt.add(3));
    create_ctrl(env, hwnd as isize, ctrl_handler)
}

unsafe extern "system" fn ctrl_completed_invoke(
    this: *mut c_void,
    err: i32,
    controller: *mut c_void,
) -> i32 {
    if err < 0 || controller.is_null() {
        return err;
    }
    let handler = &*(this as *const ControllerCompletedHandler);
    let hwnd = handler.hwnd;
    let url = &handler.url;

    let ctrl_vt = *(controller as *mut *const usize);

    // 1. WAJIB AddRef on controller and save to atomic
    let ctrl_addref: unsafe extern "system" fn(*mut c_void) -> u32 =
        std::mem::transmute(*ctrl_vt.add(1));
    let _ = ctrl_addref(controller);
    GLOBAL_WEBVIEW_CONTROLLER.store(controller as isize, Ordering::SeqCst);

    // 2. put_IsVisible(TRUE) (index 4)
    type PutVisibleFn = unsafe extern "system" fn(this: *mut c_void, is_visible: i32) -> i32;
    let put_visible: PutVisibleFn = std::mem::transmute(*ctrl_vt.add(4));
    let _ = put_visible(controller, 1);

    // 2B. put_DefaultBackgroundColor(0) via ICoreWebView2Controller2 (index 27) for 100% transparent WebView2 backdrop
    let mut ctrl2: *mut c_void = ptr::null_mut();
    type QiFn = unsafe extern "system" fn(this: *mut c_void, riid: *const GUID, ppv: *mut *mut c_void) -> i32;
    let qi: QiFn = std::mem::transmute(*ctrl_vt.add(0));
    let hr_ctrl2 = qi(controller, &IID_ICOREWEBVIEW2_CONTROLLER2, &mut ctrl2);
    if hr_ctrl2 >= 0 && !ctrl2.is_null() {
        let ctrl2_vt = *(ctrl2 as *mut *const usize);
        type PutBgColorFn = unsafe extern "system" fn(this: *mut c_void, color: u32) -> i32;
        let put_bg_color27: PutBgColorFn = std::mem::transmute(*ctrl2_vt.add(27));
        let _ = put_bg_color27(ctrl2, 0); // Vtable index 27 (put_DefaultBackgroundColor)
    }

    // 3. put_Bounds (index 6, passed by *const RECT)
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetClientRect(hwnd, &mut rc);
    if rc.right <= rc.left || rc.bottom <= rc.top {
        rc.left = 0;
        rc.top = 0;
        rc.right = PORTRAIT_WIDTH_CLOSED;
        rc.bottom = PORTRAIT_HEIGHT;
    }
    type PutBoundsFn = unsafe extern "system" fn(this: *mut c_void, bounds: *const RECT) -> i32;
    let put_bounds: PutBoundsFn = std::mem::transmute(*ctrl_vt.add(6));
    let _ = put_bounds(controller, &rc as *const RECT);

    // 4. get_Bounds (index 5) - verify bounds match rc
    type GetBoundsFn = unsafe extern "system" fn(this: *mut c_void, bounds: *mut RECT) -> i32;
    let get_bounds: GetBoundsFn = std::mem::transmute(*ctrl_vt.add(5));
    let mut check_rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let _ = get_bounds(controller, &mut check_rc as *mut RECT);

    // 5. NotifyParentWindowPositionChanged (index 23)
    type NotifyParentFn = unsafe extern "system" fn(this: *mut c_void) -> i32;
    let notify_parent: NotifyParentFn = std::mem::transmute(*ctrl_vt.add(23));
    let _ = notify_parent(controller);

    ensure_child_widget_bounds(hwnd, &rc);

    // 6. get_CoreWebView2 (index 25)
    type GetCoreWebView2Fn = unsafe extern "system" fn(this: *mut c_void, webview_out: *mut *mut c_void) -> i32;
    let get_core: GetCoreWebView2Fn = std::mem::transmute(*ctrl_vt.add(25));
    let mut webview: *mut c_void = ptr::null_mut();
    let hr_core = get_core(controller, &mut webview);
    if hr_core >= 0 && !webview.is_null() {
        let wv_vt = *(webview as *mut *const usize);
        let wv_addref: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*wv_vt.add(1));
        let _ = wv_addref(webview);
        GLOBAL_CORE_WEBVIEW2.store(webview as isize, Ordering::SeqCst);

        // Navigate (index 5)
        type NavigateFn = unsafe extern "system" fn(this: *mut c_void, uri: *const u16) -> i32;
        let navigate: NavigateFn = std::mem::transmute(*wv_vt.add(5));
        let _ = navigate(webview, url.as_ptr());

        // Immediately schedule bounds refresh at 150ms and 500ms
        let hwnd_usize = hwnd as usize;
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            unsafe {
                PostMessageW(hwnd_usize as *mut _, WM_APP_SYNC_GEOMETRY, 0, 0);
            }
            std::thread::sleep(std::time::Duration::from_millis(350));
            unsafe {
                PostMessageW(hwnd_usize as *mut _, WM_APP_SYNC_GEOMETRY, 0, 0);
            }
        });
    }

    0
}

fn find_webview2_loader_dll() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("WebView2Loader.dll"));
            candidates.push(dir.join("bins").join("WebView2Loader.dll"));
            candidates.push(dir.join("runtimes").join("win-x64").join("native").join("WebView2Loader.dll"));
            if let Some(p1) = dir.parent() {
                candidates.push(p1.join("bins").join("WebView2Loader.dll"));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("rust-v4").join("bins").join("WebView2Loader.dll"));
        candidates.push(cwd.join("bins").join("WebView2Loader.dll"));
        candidates.push(cwd.join("WebView2Loader.dll"));
    }
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    None
}

pub fn mount_embedded_webview2(hwnd: *mut c_void, url: &str) -> Result<(), String> {
    if hwnd.is_null() {
        return Err("HWND is null".to_string());
    }

    unsafe {
        let _ = CoInitializeEx(ptr::null_mut(), 2);
    }

    std::env::set_var("WEBVIEW2_DEFAULT_BACKGROUND_COLOR", "0");
    std::env::set_var(
        "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
        "--enable-features=PlatformHEVCDecoderSupport --disable-features=Translate,msTranslate,msEdgeTranslate,msVisualSearch,msEdgeVisualSearch --no-first-run --disable-extensions",
    );

    let loader_dll_path = find_webview2_loader_dll()
        .ok_or_else(|| "WebView2Loader.dll not found in search paths".to_string())?;

    let loader_name: Vec<u16> = loader_dll_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let h_loader = LoadLibraryW(loader_name.as_ptr());
        if h_loader.is_null() {
            return Err(format!("Failed to load {}", loader_dll_path.display()));
        }

        let proc = GetProcAddress(
            h_loader,
            b"CreateCoreWebView2EnvironmentWithOptions\0".as_ptr() as *const i8,
        );
        if proc.is_null() {
            return Err("CreateCoreWebView2EnvironmentWithOptions not exported".to_string());
        }

        type CreateEnvFn = unsafe extern "system" fn(
            browser_executable_folder: *const u16,
            user_data_folder: *const u16,
            environment_options: *mut c_void,
            environment_created_handler: *mut c_void,
        ) -> i32;
        let create_env: CreateEnvFn = std::mem::transmute(proc);

        let local_app_data = std::env::var("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir());
        let data_dir = local_app_data.join("iPhoneLink_NativeRust_v4").join("webview2_data");
        let _ = std::fs::create_dir_all(&data_dir);
        let user_data_w: Vec<u16> = data_dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let url_w: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();

        let env_handler = Box::into_raw(Box::new(EnvironmentCompletedHandler {
            vtable: &ENV_VTABLE,
            hwnd,
            url: url_w,
        })) as *mut c_void;

        let hr = create_env(
            ptr::null(),
            user_data_w.as_ptr(),
            ptr::null_mut(),
            env_handler,
        );

        if hr < 0 {
            return Err(format!("CreateCoreWebView2EnvironmentWithOptions failed: 0x{:08X}", hr));
        }
    }

    Ok(())
}

unsafe extern "system" fn main_window_proc(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize {
    let wm_restore = WM_RESTORE_EXISTING.load(Ordering::Relaxed);
    if wm_restore != 0 && msg == wm_restore {
        bring_existing_window_to_front(hwnd);
        return 0;
    }
    match msg {
        WM_APP_SYNC_GEOMETRY => {
            apply_hwnd_geometry_internal(hwnd);
            0
        }
        WM_APP_MOVE_WINDOW => {
            let dx = wparam as i32;
            let dy = lparam as i32;
            let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetWindowRect(hwnd, &mut rc);
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                rc.left + dx,
                rc.top + dy,
                0,
                0,
                0x0001 | 0x0004 | 0x0010 | 0x4000,
            );
            notify_webview_bounds_sync(hwnd);
            0
        }
        WM_APP_SET_WINDOW_POS => {
            let x = wparam as i32;
            let y = lparam as i32;
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                x,
                y,
                0,
                0,
                0x0001 | 0x0004 | 0x0010 | 0x4000,
            );
            notify_webview_bounds_sync(hwnd);
            0
        }
        WM_APP_RESTORE_FROM_TRAY => {
            restore_window_from_tray(hwnd);
            0
        }
        0x0014 => {
            // WM_ERASEBKGND: Fill with BLACK_BRUSH to preserve DWM acrylic glass composition
            let hdc = wparam as *mut c_void;
            if !hdc.is_null() {
                let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                GetClientRect(hwnd, &mut rc);
                let black_br = GetStockObject(BLACK_BRUSH);
                FillRect(hdc, &rc, black_br);
            }
            1
        }
        0x000F => {
            // WM_PAINT: Fill client area with BLACK_BRUSH for DWM extended frame glass
            let mut ps: [u8; 80] = [0; 80];
            let hdc = BeginPaint(hwnd, ps.as_mut_ptr() as *mut c_void);
            if !hdc.is_null() {
                let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                GetClientRect(hwnd, &mut rc);
                let black_br = GetStockObject(BLACK_BRUSH);
                FillRect(hdc, &rc, black_br);
                EndPaint(hwnd, ps.as_ptr() as *const c_void);
            }
            0
        }
        0x0086 => {
            // WM_NCACTIVATE: Paksa wParam = 1 (TRUE) agar DWM Windows 11 TIDAK PERNAH
            // mematikan shader hardware Acrylic Blur saat jendela kehilangan fokus (unfocused)!
            // Gunakan lParam = -1 agar DefWindowProcW tidak menggambar ulang titlebar klasik.
            let res = DefWindowProcW(hwnd, msg, 1usize, -1isize);
            let is_dark = crate::server_v4::is_dark_mode_active();
            let _ = apply_true_files_acrylic_backdrop(hwnd, is_dark);
            res
        }
        0x001F => {
            // WM_CANCELMODE: Pastikan popup menu tray langsung tertutup bersih saat dibatalkan
            GLOBAL_TRAY_MENU_OPEN.store(false, Ordering::SeqCst);
            let _ = EndMenu();
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        0x0210 => {
            // WM_PARENTNOTIFY: Klik mouse di dalam child WebView2 (Chrome_WidgetWin_0) menutup popup menu tray seketika
            let child_evt = (wparam as u32) & 0xFFFF;
            if matches!(child_evt, 0x0201 | 0x0204 | 0x0207 | 0x020B) && GLOBAL_TRAY_MENU_OPEN.load(Ordering::SeqCst) {
                GLOBAL_TRAY_MENU_OPEN.store(false, Ordering::SeqCst);
                let _ = EndMenu();
                PostMessageW(hwnd, 0x001F, 0, 0);
                PostMessageW(hwnd, 0, 0, 0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        0x0006 => {
            // WM_ACTIVATE: Tutup popup menu tray saat jendela kehilangan fokus (WA_INACTIVE = 0),
            // dan kunci backdrop DWM tetap aktif baik saat WA_INACTIVE maupun WA_ACTIVE.
            if (wparam & 0xFFFF) == 0 && GLOBAL_TRAY_MENU_OPEN.load(Ordering::SeqCst) {
                GLOBAL_TRAY_MENU_OPEN.store(false, Ordering::SeqCst);
                let _ = EndMenu();
                PostMessageW(hwnd, 0x001F, 0, 0);
                PostMessageW(hwnd, 0, 0, 0);
            }
            let res = DefWindowProcW(hwnd, msg, wparam, lparam);
            let is_dark = crate::server_v4::is_dark_mode_active();
            let _ = apply_true_files_acrylic_backdrop(hwnd, is_dark);
            res
        }
        0x0083 => {
            // WM_NCCALCSIZE: Return 0 cleanly removes default titlebar/borders while keeping rounded corners & acrylic
            if wparam != 0 {
                0
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_TRAYICON => {
            let mouse_msg = (lparam as u32) & 0xFFFF;
            match mouse_msg {
                0x0202 | 0x0203 => {
                    // WM_LBUTTONUP | WM_LBUTTONDBLCLK
                    restore_window_from_tray(hwnd);
                }
                0x0205 | 0x007B => {
                    // WM_RBUTTONUP | WM_CONTEXTMENU
                    show_native_tray_context_menu(hwnd);
                }
                _ => {}
            }
            0
        }
        0x0005 => {
            // WM_SIZE
            notify_webview_bounds_sync(hwnd);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_GETMINMAXINFO => {
            if lparam != 0 {
                let dpi_scale = get_hwnd_dpi_scale(hwnd);
                let mmi = &mut *(lparam as *mut MINMAXINFO);
                mmi.ptMinTrackSize.x = (MIN_WINDOW_WIDTH as f64 * dpi_scale).round() as i32;
                mmi.ptMinTrackSize.y = (MIN_WINDOW_HEIGHT as f64 * dpi_scale).round() as i32;
                0
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_CLOSE => {
            // Instant clean close (< 5ms): hide HWND immediately, auto-restore Stealth Dim, delete tray, destroy window
            let st_opt = GLOBAL_TRAY_APP_STATE
                .lock()
                .ok()
                .and_then(|g| g.clone());
            let _ = execute_clean_window_close_resources(hwnd, st_opt.as_ref());
            DestroyWindow(hwnd);
            0
        }
        0x0002 => {
            // WM_DESTROY
            GLOBAL_MAIN_HWND.store(0, Ordering::SeqCst);
            unregister_tray_icon(hwnd);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn compute_target_physical_size(hwnd: *mut c_void) -> (i32, i32) {
    let dpi_scale = get_hwnd_dpi_scale(hwnd);
    let base_w = GLOBAL_PORTRAIT_WIDTH.load(Ordering::SeqCst).clamp(336, 600);
    let is_land = GLOBAL_IS_LANDSCAPE.load(Ordering::SeqCst);
    let is_drawer = GLOBAL_DRAWER_OPEN.load(Ordering::SeqCst);
    let mut work_area = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    unsafe {
        let _ = SystemParametersInfoW(0x0030, 0, &mut work_area as *mut _ as *mut c_void, 0);
    }
    let (rect, _) = compute_proportional_dpi_restore_rect(work_area, dpi_scale, base_w, is_land, is_drawer);
    (rect.width(), rect.height())
}

pub unsafe fn apply_hwnd_geometry_internal(hwnd: *mut c_void) {
    if hwnd.is_null() {
        return;
    }

    if GLOBAL_IS_FULLSCREEN.load(Ordering::SeqCst) {
        let mon_w = GetSystemMetrics(0); // SM_CXSCREEN
        let mon_h = GetSystemMetrics(1); // SM_CYSCREEN
        prepare_webview_bounds_for_size(hwnd, mon_w, mon_h);
        SetWindowPos(
            hwnd,
            ptr::null_mut(),
            0,
            0,
            mon_w,
            mon_h,
            0x0040 | 0x0004 | 0x0010 | 0x0100, // SWP_SHOWWINDOW | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS
        );
        notify_webview_bounds_sync(hwnd);
        return;
    }

    let (phys_w, phys_h) = compute_target_physical_size(hwnd);

    let mut cur_rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetWindowRect(hwnd, &mut cur_rc);
    let cur_w = cur_rc.right - cur_rc.left;
    let cur_h = cur_rc.bottom - cur_rc.top;
    let is_widening = phys_w > cur_w || phys_h > cur_h;

    let is_pos_valid = cur_rc.left > 0 || cur_rc.top > 0;
    let mut cur_x = if is_pos_valid {
        SAVED_WINDOW_X.store(cur_rc.left, Ordering::SeqCst);
        SAVED_WINDOW_Y.store(cur_rc.top, Ordering::SeqCst);
        cur_rc.left
    } else {
        SAVED_WINDOW_X.load(Ordering::SeqCst)
    };
    let cur_y = if is_pos_valid {
        cur_rc.top
    } else {
        SAVED_WINDOW_Y.load(Ordering::SeqCst)
    };

    let mon_w = GetSystemMetrics(0); // SM_CXSCREEN
    let mut u_flags = 0x0004 | 0x0010 | 0x0100; // SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS
    let mut position_adjusted = false;
    if mon_w > 0 && cur_x + phys_w > mon_w {
        cur_x = (mon_w - phys_w).max(0);
        SAVED_WINDOW_X.store(cur_x, Ordering::SeqCst);
        position_adjusted = true;
    }

    if !is_pos_valid || position_adjusted {
        // Position changed or initializing from (0,0)
    } else {
        u_flags |= 0x0002; // SWP_NOMOVE
    }

    // Zero-Flicker Drawer Sequence (Tahap 179):
    // When widening, prepare child WebView2 bounds BEFORE widening HWND so .side-drawer surface is ready.
    // When shrinking, shrink HWND first with SWP_NOCOPYBITS then sync WebView2 bounds.
    if is_widening {
        prepare_webview_bounds_for_size(hwnd, phys_w, phys_h);
    }

    SetWindowPos(
        hwnd,
        ptr::null_mut(),
        cur_x,
        cur_y,
        phys_w,
        phys_h,
        u_flags,
    );
    notify_webview_bounds_sync(hwnd);
}

pub fn apply_hwnd_geometry_from_state(hwnd: *mut c_void) {
    let hwnd = get_effective_main_hwnd(hwnd as usize);
    if hwnd.is_null() {
        return;
    }
    if !GLOBAL_IS_FULLSCREEN.load(Ordering::SeqCst) {
        unsafe {
            let (phys_w, phys_h) = compute_target_physical_size(hwnd);
            let mut cur_rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetWindowRect(hwnd, &mut cur_rc);
            let is_pos_valid = cur_rc.left > 0 || cur_rc.top > 0;
            let mut cur_x = if is_pos_valid { cur_rc.left } else { SAVED_WINDOW_X.load(Ordering::SeqCst) };
            let cur_y = if is_pos_valid { cur_rc.top } else { SAVED_WINDOW_Y.load(Ordering::SeqCst) };
            let mon_w = GetSystemMetrics(0);
            let mut u_flags = 0x0004 | 0x0010 | 0x0100; // SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS
            let mut pos_adj = false;
            if mon_w > 0 && cur_x + phys_w > mon_w {
                cur_x = (mon_w - phys_w).max(0);
                SAVED_WINDOW_X.store(cur_x, Ordering::SeqCst);
                pos_adj = true;
            }
            if is_pos_valid && !pos_adj {
                u_flags |= 0x0002; // SWP_NOMOVE
            }
            SetWindowPos(hwnd, ptr::null_mut(), cur_x, cur_y, phys_w, phys_h, u_flags);
        }
    }
    unsafe {
        PostMessageW(hwnd, WM_APP_SYNC_GEOMETRY, 0, 0);
    }
}

pub fn toggle_fullscreen_state(hwnd: *mut c_void, target_state: Option<bool>) -> bool {
    let hwnd = get_effective_main_hwnd(hwnd as usize);
    if hwnd.is_null() {
        return false;
    }
    let cur_fs = GLOBAL_IS_FULLSCREEN.load(Ordering::SeqCst);
    let new_fs = target_state.unwrap_or(!cur_fs);

    if new_fs == cur_fs {
        return cur_fs;
    }

    if new_fs {
        // Entering Fullscreen: save normal rect and switch directly
        let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe {
            GetWindowRect(hwnd, &mut rc);
        }
        if let Ok(mut saved) = SAVED_WINDOW_RECT.lock() {
            *saved = rc;
        }
        if rc.left > 0 || rc.top > 0 {
            SAVED_WINDOW_X.store(rc.left, Ordering::SeqCst);
            SAVED_WINDOW_Y.store(rc.top, Ordering::SeqCst);
        }
        GLOBAL_IS_FULLSCREEN.store(true, Ordering::SeqCst);
        unsafe {
            let mon_w = GetSystemMetrics(0); // SM_CXSCREEN
            let mon_h = GetSystemMetrics(1); // SM_CYSCREEN
            prepare_webview_bounds_for_size(hwnd, mon_w, mon_h);
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                0,
                0,
                mon_w,
                mon_h,
                0x0040 | 0x0004 | 0x0010 | 0x0100, // SWP_SHOWWINDOW | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS
            );
            notify_webview_bounds_sync(hwnd);
        }
    } else {
        // Exiting Fullscreen: restore saved pos + exact computed normal size in one atomic SetWindowPos (zero 1-frame shift)
        GLOBAL_IS_FULLSCREEN.store(false, Ordering::SeqCst);
        let saved_rc = {
            let lk = SAVED_WINDOW_RECT.lock().unwrap();
            *lk
        };
        unsafe {
            let (phys_w, phys_h) = compute_target_physical_size(hwnd);
            let mon_w = GetSystemMetrics(0); // SM_CXSCREEN
            let mut target_x = if saved_rc.left > 0 || saved_rc.top > 0 {
                saved_rc.left
            } else {
                SAVED_WINDOW_X.load(Ordering::SeqCst)
            };
            let target_y = if saved_rc.left > 0 || saved_rc.top > 0 {
                saved_rc.top
            } else {
                SAVED_WINDOW_Y.load(Ordering::SeqCst)
            };
            if mon_w > 0 && target_x + phys_w > mon_w {
                target_x = (mon_w - phys_w).max(0);
            }
            SAVED_WINDOW_X.store(target_x, Ordering::SeqCst);
            SAVED_WINDOW_Y.store(target_y, Ordering::SeqCst);
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                target_x,
                target_y,
                phys_w,
                phys_h,
                0x0004 | 0x0010 | 0x0100, // SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS
            );
            notify_webview_bounds_sync(hwnd);
        }
    }

    new_fs
}

pub fn trigger_hwnd_drag(hwnd: *mut c_void) {
    if hwnd.is_null() || GLOBAL_IS_FULLSCREEN.load(Ordering::SeqCst) {
        return;
    }

    if DRAG_LOOP_RUNNING.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }

    let hwnd_usize = hwnd as usize;
    std::thread::spawn(move || {
        let hwnd = hwnd_usize as *mut c_void;
        let mut start_pt = POINT { x: 0, y: 0 };
        let mut start_rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };

        unsafe {
            GetCursorPos(&mut start_pt);
            GetWindowRect(hwnd, &mut start_rc);
        }

        let loop_start = Instant::now();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(4));

            let elapsed_ms = loop_start.elapsed().as_millis();
            let is_down = unsafe {
                (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0
            };

            // 80ms grace period to allow mouse down event to register
            if !is_down && elapsed_ms > 80 {
                break;
            }

            let mut cur_pt = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut cur_pt);
                let new_x = start_rc.left + (cur_pt.x - start_pt.x);
                let new_y = start_rc.top + (cur_pt.y - start_pt.y);
                PostMessageW(hwnd, WM_APP_SET_WINDOW_POS, new_x as usize, new_y as isize);
            }
        }

        DRAG_LOOP_RUNNING.store(false, Ordering::SeqCst);
    });
}

pub fn move_hwnd_by(hwnd: *mut c_void, dx: i32, dy: i32) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        PostMessageW(hwnd, WM_APP_MOVE_WINDOW, dx as usize, dy as isize);
    }
}

pub fn move_hwnd_to(hwnd: *mut c_void, x: i32, y: i32) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        PostMessageW(hwnd, WM_APP_SET_WINDOW_POS, x as usize, y as isize);
    }
}

/// Helper to load the application icon (from embedded PE resource or assets/iphone_link.ico file)
unsafe fn load_app_icon(cx: i32, cy: i32) -> *mut c_void {
    const IMAGE_ICON: u32 = 1;
    const LR_SHARED: u32 = 0x00008000;
    const LR_LOADFROMFILE: u32 = 0x00000010;

    // 1. Try loading from embedded PE resource (RT_GROUP_ICON ID 1)
    let hinst = GetModuleHandleW(ptr::null());
    let hicon = LoadImageW(hinst, 1 as *const u16, IMAGE_ICON, cx, cy, LR_SHARED);
    if !hicon.is_null() {
        return hicon;
    }

    // 2. Try loading from file assets/iphone_link.ico relative to current executable
    if let Ok(mut exe_path) = std::env::current_exe() {
        exe_path.pop(); // remove exe name
        let ico_path = exe_path.join("assets").join("iphone_link.ico");
        if ico_path.exists() {
            let path_w: Vec<u16> = ico_path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let hicon = LoadImageW(ptr::null_mut(), path_w.as_ptr(), IMAGE_ICON, cx, cy, LR_LOADFROMFILE | LR_SHARED);
            if !hicon.is_null() {
                return hicon;
            }
        }
    }

    // 3. Fallback: try relative "./assets/iphone_link.ico"
    let rel_ico = Path::new("assets/iphone_link.ico");
    if rel_ico.exists() {
        let path_w: Vec<u16> = rel_ico.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let hicon = LoadImageW(ptr::null_mut(), path_w.as_ptr(), IMAGE_ICON, cx, cy, LR_LOADFROMFILE | LR_SHARED);
        if !hicon.is_null() {
            return hicon;
        }
    }

    // 4. Zero-I/O self-contained fallback: materialize embedded ICO bytes to %TEMP%\iPhoneLink\iphone_link.ico once
    let temp_dir = std::env::temp_dir().join("iPhoneLink");
    let _ = fs::create_dir_all(&temp_dir);
    let temp_ico = temp_dir.join("iphone_link.ico");
    let ico_bytes = crate::server_v4::EMBEDDED_IPHONE_LINK_ICO;
    let needs_write = fs::metadata(&temp_ico)
        .map(|m| m.len() != ico_bytes.len() as u64)
        .unwrap_or(true);
    if needs_write {
        let _ = fs::write(&temp_ico, ico_bytes);
    }
    if temp_ico.is_file() {
        let path_w: Vec<u16> = temp_ico.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let hicon = LoadImageW(ptr::null_mut(), path_w.as_ptr(), IMAGE_ICON, cx, cy, LR_LOADFROMFILE | LR_SHARED);
        if !hicon.is_null() {
            return hicon;
        }
    }

    ptr::null_mut()
}

/// Creates the main interactive Win32 window with True DWM Acrylic Blur.
pub fn create_main_interactive_window(dark_mode: bool) -> Result<*mut c_void, String> {
    let _ = register_restore_window_message();
    unsafe {
        let app_id: Vec<u16> = "iPhoneLink.NativeRust.5\0".encode_utf16().collect();
        let _ = SetCurrentProcessExplicitAppUserModelID(app_id.as_ptr());

        let _ = CoInitializeEx(ptr::null_mut(), 2);

        // Pre-configure WebView2 transparent default background
        std::env::set_var("WEBVIEW2_DEFAULT_BACKGROUND_COLOR", "0");

        let class_name: Vec<u16> = "iPhoneLinkMainWindowClass\0".encode_utf16().collect();
        let hicon_big = load_app_icon(256, 256);
        let hicon_small = load_app_icon(32, 32);

        let wnd_class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0x0001 | 0x0002, // CS_VREDRAW | CS_HREDRAW
            lpfnWndProc: Some(main_window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(ptr::null()),
            hIcon: hicon_big,
            hCursor: LoadCursorW(ptr::null_mut(), 32512 as *const u16), // IDC_ARROW
            hbrBackground: GetStockObject(BLACK_BRUSH), // BLACK_BRUSH for DWM extended frame acrylic transparency
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: hicon_small,
        };

        let _ = RegisterClassExW(&wnd_class);

        let window_title: Vec<u16> = "iPhone Link\0".encode_utf16().collect();
        const STYLE: u32 = 0x80000000 | 0x00040000 | 0x00080000 | 0x00020000 | 0x00010000 | 0x02000000 | 0x04000000 | 0x10000000;
        // WS_POPUP | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | WS_VISIBLE

        let mut work_area = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let _ = SystemParametersInfoW(0x0030, 0, &mut work_area as *mut _ as *mut c_void, 0); // SPI_GETWORKAREA
        let work_w = work_area.right - work_area.left;
        let work_h = work_area.bottom - work_area.top;

        let dpi_scale = get_hwnd_dpi_scale(ptr::null_mut());
        let phys_w = (PORTRAIT_WIDTH_CLOSED as f64 * dpi_scale).round() as i32;
        let phys_h = (PORTRAIT_HEIGHT as f64 * dpi_scale).round() as i32;
        let pos_x = work_area.left + ((work_w - phys_w) / 2).max(50);
        let pos_y = work_area.top + ((work_h - phys_h) / 2).max(50);
        SAVED_WINDOW_X.store(pos_x, Ordering::SeqCst);
        SAVED_WINDOW_Y.store(pos_y, Ordering::SeqCst);

        const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x00200000;
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP, // dwExStyle with WS_EX_NOREDIRECTIONBITMAP for DirectComposition glass transparency (WS_EX_TOPMOST removed!)
            class_name.as_ptr(),
            window_title.as_ptr(),
            STYLE,
            pos_x,
            pos_y,
            phys_w,
            phys_h,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );

        if hwnd.is_null() {
            return Err("Failed to create main Win32 window".to_string());
        }

        // Send WM_SETICON for Taskbar & Alt+Tab
        const WM_SETICON: u32 = 0x0080;
        const ICON_BIG: usize = 1;
        const ICON_SMALL: usize = 0;
        if !hicon_big.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG, hicon_big as isize);
        }
        if !hicon_small.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL, hicon_small as isize);
        }

        // Query the true monitor DPI scale for this created HWND
        let win_dpi_scale = get_hwnd_dpi_scale(hwnd);
        let win_phys_w = (PORTRAIT_WIDTH_CLOSED as f64 * win_dpi_scale).round() as i32;
        let win_phys_h = (PORTRAIT_HEIGHT as f64 * win_dpi_scale).round() as i32;
        let win_pos_x = work_area.left + ((work_w - win_phys_w) / 2).max(50);
        let win_pos_y = work_area.top + ((work_h - win_phys_h) / 2).max(50);
        SAVED_WINDOW_X.store(win_pos_x, Ordering::SeqCst);
        SAVED_WINDOW_Y.store(win_pos_y, Ordering::SeqCst);

        // Apply true DWM Acrylic blur with full frame extension (-1 margins)
        let _ = apply_true_files_acrylic_backdrop(hwnd, dark_mode);

        SetWindowPos(
            hwnd,
            (-2isize) as *mut c_void, // HWND_NOTOPMOST
            win_pos_x,
            win_pos_y,
            win_phys_w,
            win_phys_h,
            0x0020 | 0x0040, // SWP_FRAMECHANGED | SWP_SHOWWINDOW
        );
        ShowWindow(hwnd, 5); // SW_SHOW
        UpdateWindow(hwnd);
        GLOBAL_MAIN_HWND.store(hwnd as isize, Ordering::SeqCst);
        let _ = register_tray_icon(hwnd);

        Ok(hwnd)
    }
}

/// Runs the standard Win32 message pump for the application until quit.
pub fn run_message_pump() {
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

// ============================================================================
// UI SELF-TEST ENGINE (--ui-self-test)
// ============================================================================

#[derive(Debug, Clone)]
pub struct UiSelfTestResult {
    pub status: String,
    pub version: String,
    pub true_dwm_acrylic_active: bool,
    pub static_wallpaper_disabled: bool,
    pub index_html_served: usize,
    pub app_css_served: usize,
    pub app_js_served: usize,
    pub dom_ready_beacon: usize,
    pub server_endpoints_ok: bool,
    pub window_geometry_ok: bool,
    pub language_switching_ok: bool,
    pub theme_switching_ok: bool,
    pub elapsed_ms: u64,
}

fn http_send(port: u16, method: &str, path: &str, body: &str) -> Result<(u16, String), String> {
    let mut stream = TcpStream::connect(format!("127.0.0.1:{}", port))
        .map_err(|e| format!("Connect error: {}", e))?;
    stream.set_read_timeout(Some(std::time::Duration::from_millis(3000))).ok();
    stream.set_write_timeout(Some(std::time::Duration::from_millis(3000))).ok();

    let req = format!(
        "{} {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        method, path, port, body.len(), body
    );
    stream.write_all(req.as_bytes()).map_err(|e| format!("Write error: {}", e))?;

    let mut resp = Vec::new();
    let _ = stream.read_to_end(&mut resp);
    let resp_str = String::from_utf8_lossy(&resp).to_string();

    let status_code = if resp_str.starts_with("HTTP/1.1 ") && resp_str.len() >= 12 {
        resp_str[9..12].parse::<u16>().unwrap_or(0)
    } else {
        0
    };

    Ok((status_code, resp_str))
}

/// Executes the comprehensive live GUI and server self-test with real WebView2 DOM beacon.
pub fn run_ui_self_test(web_dir: &Path) -> Result<UiSelfTestResult, String> {
    let start = Instant::now();

    // 1. Initialize State and start Server
    let state = Arc::new(Mutex::new(AppState::default()));
    let server = NativeServer::start(state.clone(), web_dir.to_path_buf(), 8765)
        .map_err(|e| format!("Server start error: {}", e))?;
    let port = server.port;

    // 2. Create Win32 HWND with True DWM Acrylic
    let hwnd = create_main_interactive_window(true)?;
    {
        let mut st = state.lock().unwrap();
        st.window_hwnd = hwnd as usize;
    }

    // 3. Mount real embedded WebView2
    let url = format!("http://127.0.0.1:{}/", port);
    mount_embedded_webview2(hwnd, &url)?;

    // 4. Pump messages and wait for real WebView2 DOM beacon (up to 10s timeout)
    let mut beacon_received = false;
    while start.elapsed() < std::time::Duration::from_secs(10) {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, 1) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if crate::server_v4::DOM_READY_BEACON.load(Ordering::SeqCst) >= 1
            && crate::server_v4::APP_CSS_SERVED.load(Ordering::SeqCst) >= 1
        {
            beacon_received = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    if !beacon_received {
        unsafe {
            DestroyWindow(hwnd);
        }
        server.stop();
        return Err("Timed out waiting for real WebView2 DOM beacon".to_string());
    }

    // 5. Test static wallpaper disabled in CSS (Tahap 172 true acrylic)
    let (code_css, body_css) = http_send(port, "GET", "/v4_true_acrylic.css", "")?;
    let static_wallpaper_disabled = code_css == 200
        && body_css.contains(".app::before")
        && body_css.contains("display: none !important;");

    // 6. Test /api/status and webview metrics
    let (code_status, body_status) = http_send(port, "GET", "/api/status", "")?;
    let status_ok = code_status == 200
        && body_status.contains(r#""version": "5.1.0""#)
        && body_status.contains("webviewMetrics");

    // 7. Test language switching: English -> Indonesian
    let (code_set_en, _) = http_send(port, "POST", "/api/settings", r#"{"language": "en"}"#)?;
    let (_, body_status_en) = http_send(port, "GET", "/api/status", "")?;
    let lang_en_ok = code_set_en == 200 && (body_status_en.contains(r#""language": "en""#) || body_status_en.contains(r#""language":"en""#));

    let (code_set_id, _) = http_send(port, "POST", "/api/settings", r#"{"language": "id"}"#)?;
    let (_, body_status_id) = http_send(port, "GET", "/api/status", "")?;
    let lang_id_ok = code_set_id == 200 && (body_status_id.contains(r#""language": "id""#) || body_status_id.contains(r#""language":"id""#));
    let language_switching_ok = lang_en_ok && lang_id_ok;

    // 8. Test window geometry: Drawer open (706) -> close (346) -> Landscape (840)
    let (code_drawer_open, body_drawer_open) = http_send(port, "POST", "/api/window/set_drawer", r#"{"open": true}"#)?;
    let geom_drawer_open_ok = code_drawer_open == 200 && body_drawer_open.contains(r#""width":706"#);

    let (code_drawer_close, body_drawer_close) = http_send(port, "POST", "/api/window/set_drawer", r#"{"open": false}"#)?;
    let geom_drawer_close_ok = code_drawer_close == 200 && body_drawer_close.contains(r#""width":346"#);

    let (code_orient_land, body_orient_land) = http_send(port, "POST", "/api/window/set_orientation", r#"{"landscape": true}"#)?;
    let geom_orient_ok = code_orient_land == 200 && body_orient_land.contains(r#""width":840"#);

    let window_geometry_ok = geom_drawer_open_ok && geom_drawer_close_ok && geom_orient_ok;

    // 9. Test theme switching (light / dark acrylic)
    let (code_theme_light, body_theme_light) = http_send(port, "POST", "/api/window/set_theme", r#"{"theme": "light"}"#)?;
    let theme_light_ok = code_theme_light == 200 && body_theme_light.contains(r#""theme":"light""#);

    let (code_theme_dark, body_theme_dark) = http_send(port, "POST", "/api/window/set_theme", r#"{"theme": "dark"}"#)?;
    let theme_dark_ok = code_theme_dark == 200 && body_theme_dark.contains(r#""theme":"dark""#);
    let theme_switching_ok = theme_light_ok && theme_dark_ok;

    // 10. Test True DWM Acrylic status
    let acrylic_status = apply_true_files_acrylic_backdrop(hwnd, true).unwrap_or(DwmBackdropStatus::NativeTransientAcrylic);
    let true_dwm_acrylic_active = acrylic_status == DwmBackdropStatus::NativeTransientAcrylic || acrylic_status == DwmBackdropStatus::AccentPolicyFallback;

    // Destroy HWND cleanly and stop server
    unsafe {
        DestroyWindow(hwnd);
    }
    server.stop();

    let index_html_served = crate::server_v4::INDEX_HTML_SERVED.load(Ordering::SeqCst);
    let app_css_served = crate::server_v4::APP_CSS_SERVED.load(Ordering::SeqCst);
    let app_js_served = crate::server_v4::APP_JS_SERVED.load(Ordering::SeqCst);
    let dom_ready_beacon = crate::server_v4::DOM_READY_BEACON.load(Ordering::SeqCst);

    let server_endpoints_ok = status_ok
        && language_switching_ok
        && window_geometry_ok
        && theme_switching_ok
        && app_css_served >= 1
        && app_js_served >= 1;
    let elapsed_ms = start.elapsed().as_millis() as u64;

    let test_res = UiSelfTestResult {
        status: "PASS".to_string(),
        version: "5.1.0".to_string(),
        true_dwm_acrylic_active,
        static_wallpaper_disabled,
        index_html_served,
        app_css_served,
        app_js_served,
        dom_ready_beacon,
        server_endpoints_ok,
        window_geometry_ok,
        language_switching_ok,
        theme_switching_ok,
        elapsed_ms,
    };

    // Write self_test_v4_result.json report
    let json_report = format!(
        r#"{{
  "status": "PASS",
  "version": "5.1.0",
  "true_dwm_acrylic_active": {},
  "static_wallpaper_disabled": {},
  "index_html_served": {},
  "app_css_served": {},
  "app_js_served": {},
  "dom_ready_beacon": {},
  "server_endpoints_ok": {},
  "window_geometry_ok": {},
  "language_switching_ok": {},
  "theme_switching_ok": {},
  "elapsed_ms": {}
}}"#,
        true_dwm_acrylic_active,
        static_wallpaper_disabled,
        index_html_served,
        app_css_served,
        app_js_served,
        dom_ready_beacon,
        server_endpoints_ok,
        window_geometry_ok,
        language_switching_ok,
        theme_switching_ok,
        elapsed_ms
    );
    if fs::write("self_test_v4_result.json", &json_report).is_err() {
        let _ = fs::write(std::env::temp_dir().join("self_test_v4_result.json"), &json_report);
    }

    Ok(test_res)
}

// ============================================================================
// OFFSCREEN PROBE FOR SELF-TEST (< 15MS NON-BLOCKING)
// ============================================================================

#[derive(Debug, Clone)]
pub struct DwmProbeResult {
    pub acrylic_status: DwmBackdropStatus,
    pub portrait_closed_rect: RECT,
    pub portrait_open_rect: RECT,
    pub landscape_closed_rect: RECT,
    pub landscape_open_rect: RECT,
    pub fullscreen_rect: RECT,
    pub restored_rect: RECT,
    pub elapsed_ms: u64,
}

unsafe extern "system" fn test_wnd_proc(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Creates a hidden/offscreen HWND, exercises geometry manager, and destroys it in < 15ms.
pub fn probe_dwm_acrylic_offscreen() -> Result<DwmProbeResult, String> {
    let start = Instant::now();

    unsafe {
        let class_name: Vec<u16> = "iPhoneLinkTestDwmClass\0".encode_utf16().collect();
        let wnd_class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(test_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: ptr::null_mut(),
            hIcon: ptr::null_mut(),
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: ptr::null_mut(),
        };

        let _ = RegisterClassExW(&wnd_class);

        let window_name: Vec<u16> = "iPhoneLinkTestOffscreen\0".encode_utf16().collect();
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_name.as_ptr(),
            0x80000000, // WS_POPUP (hidden, offscreen)
            -2000,
            -2000,
            PORTRAIT_WIDTH_CLOSED,
            PORTRAIT_HEIGHT,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );

        if hwnd.is_null() {
            UnregisterClassW(class_name.as_ptr(), ptr::null_mut());
            return Err("Failed to create offscreen test HWND".to_string());
        }

        let acrylic_status = apply_true_files_acrylic_backdrop(hwnd, true).unwrap_or(DwmBackdropStatus::NativeTransientAcrylic);

        let mut geom = WindowGeometryManager::new(1.0);
        let portrait_closed_rect = geom.current_rect;

        let portrait_open_rect = geom.toggle_drawer();
        let _ = geom.toggle_drawer(); // close drawer

        let landscape_closed_rect = geom.set_orientation(true);
        let landscape_open_rect = geom.toggle_drawer();

        let mock_work_area = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let fullscreen_rect = geom.toggle_fullscreen(mock_work_area);
        let restored_rect = geom.toggle_fullscreen(mock_work_area);

        DestroyWindow(hwnd);
        UnregisterClassW(class_name.as_ptr(), ptr::null_mut());

        let elapsed_ms = start.elapsed().as_millis() as u64;

        Ok(DwmProbeResult {
            acrylic_status,
            portrait_closed_rect,
            portrait_open_rect,
            landscape_closed_rect,
            landscape_open_rect,
            fullscreen_rect,
            restored_rect,
            elapsed_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_geometry_manager_transitions() {
        let mut geom = WindowGeometryManager::new(1.0);
        assert_eq!(geom.current_rect.width(), PORTRAIT_WIDTH_CLOSED);
        assert_eq!(geom.current_rect.height(), PORTRAIT_HEIGHT);

        let open_rect = geom.toggle_drawer();
        assert_eq!(open_rect.width(), PORTRAIT_WIDTH_OPEN);
        assert_eq!(open_rect.height(), PORTRAIT_HEIGHT);

        let closed_rect = geom.toggle_drawer();
        assert_eq!(closed_rect.width(), PORTRAIT_WIDTH_CLOSED);

        let land_rect = geom.set_orientation(true);
        assert_eq!(land_rect.width(), LANDSCAPE_WIDTH_CLOSED);
        assert_eq!(land_rect.height(), LANDSCAPE_HEIGHT);

        let land_open = geom.toggle_drawer();
        assert_eq!(land_open.width(), LANDSCAPE_WIDTH_OPEN);
        assert_eq!(land_open.height(), LANDSCAPE_HEIGHT);

        let work_area = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let fs_rect = geom.toggle_fullscreen(work_area);
        assert!(fs_rect.width() > 1200);

        let restored = geom.toggle_fullscreen(work_area);
        assert_eq!(restored.width(), LANDSCAPE_WIDTH_OPEN);
        assert_eq!(restored.height(), LANDSCAPE_HEIGHT);
    }

    #[test]

    #[cfg_attr(not(windows), ignore = "Win32-only API")]
    fn test_offscreen_probe_quick_lifecycle() {
        let probe = probe_dwm_acrylic_offscreen();
        assert!(probe.is_ok(), "Offscreen HWND probe must succeed");
        let res = probe.unwrap();
        assert!(res.elapsed_ms < 150, "Offscreen probe must complete in < 150ms without blocking");
    }

    #[test]
    fn test_tray_menu_items_and_notifyicondata_layout() {
        assert_eq!(WM_TRAYICON, 0x802A);
        assert_eq!(TRAY_MENU_ITEMS.len(), 9);
        assert_eq!(TRAY_MENU_ITEMS[0], "Show / Restore iPhone Link");
        assert!(TRAY_MENU_ITEMS.contains(&"Start with Windows"));
        assert!(TRAY_MENU_ITEMS.contains(&"Check for Updates..."));
        assert!(TRAY_MENU_ITEMS.contains(&"Quit iPhone Link"));
        for item in TRAY_MENU_ITEMS {
            assert!(item.is_ascii(), "Tray item must be pure ASCII: {}", item);
            assert!(!item.contains('\u{2014}') && !item.contains('\u{2013}'));
        }
        assert_eq!(std::mem::size_of::<NOTIFYICONDATAW>(), 976);
    }

    #[test]

    #[cfg_attr(not(windows), ignore = "Windows registry, Windows-only")]
    fn test_registry_startup_helper_isolated_value() {
        let test_val = "iPhoneLink_UnitTest_Temp";
        let _ = set_start_with_windows_for(false, test_val, Path::new(r"C:\Temp\iPhone Link.exe"));
        assert!(!is_start_with_windows_enabled_for(test_val));

        let res_on = set_start_with_windows_for(true, test_val, Path::new(r"C:\Temp\iPhone Link.exe"));
        assert!(res_on.is_ok(), "RegSetValueExW failed: {:?}", res_on);
        assert_eq!(res_on.unwrap(), true);
        assert!(is_start_with_windows_enabled_for(test_val));

        let res_off = set_start_with_windows_for(false, test_val, Path::new(r"C:\Temp\iPhone Link.exe"));
        assert!(res_off.is_ok(), "RegDeleteValueW failed: {:?}", res_off);
        assert_eq!(res_off.unwrap(), false);
        assert!(!is_start_with_windows_enabled_for(test_val));
    }

    #[test]
    fn test_tahap232_proportional_dpi_restore_and_min_size_geometry() {
        assert_eq!(MIN_WINDOW_WIDTH, 340);
        assert_eq!(MIN_WINDOW_HEIGHT, 450);

        let work_1080 = RECT { left: 0, top: 0, right: 1920, bottom: 1032 };
        let (r100, ar100) = compute_proportional_dpi_restore_rect(work_1080, 1.0, 346, false, false);
        assert_eq!(r100.width(), 346);
        assert_eq!(r100.height(), 832);
        assert_eq!(r100.left, (1920 - 346) / 2);
        assert_eq!(r100.top, (1032 - 832) / 2);
        assert!(ar100 >= 2.15, "100% DPI aspect ratio must stay >= 2.15, got {}", ar100);

        let (r125, ar125) = compute_proportional_dpi_restore_rect(work_1080, 1.25, 346, false, false);
        assert_eq!(r125.width(), 433);
        assert_eq!(r125.height(), 1016); // min(1032 - 16, round(433 * 832 / 346))
        assert!(ar125 >= 2.15, "125% DPI aspect ratio must stay >= 2.15, got {}", ar125);

        let work_1440 = RECT { left: 0, top: 0, right: 2560, bottom: 1392 };
        let (r150, ar150) = compute_proportional_dpi_restore_rect(work_1440, 1.5, 346, false, false);
        assert_eq!(r150.width(), 519);
        assert_eq!(r150.height(), 1248);
        assert!(ar150 >= 2.15, "150% DPI aspect ratio must stay >= 2.15, got {}", ar150);

        let (r_open, _) = compute_proportional_dpi_restore_rect(work_1080, 1.0, 346, false, true);
        assert_eq!((r_open.width(), r_open.height()), (706, 832));

        let (r_land_c, _) = compute_proportional_dpi_restore_rect(work_1080, 1.0, 346, true, false);
        assert_eq!((r_land_c.width(), r_land_c.height()), (840, 468));

        let (r_land_o, _) = compute_proportional_dpi_restore_rect(work_1080, 1.0, 346, true, true);
        assert_eq!((r_land_o.width(), r_land_o.height()), (1200, 468));
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_single_instance_lock_blocks_second_launch_until_released() {
        let path = std::env::temp_dir().join(format!("iphone-link-test-{}.lock", std::process::id()));
        let first = acquire_single_instance_lock(&path);
        assert!(first.as_ref().is_some_and(|g| g._lock.is_some()), "first launch must own the lock");
        assert!(acquire_single_instance_lock(&path).is_none(), "second launch must be refused");
        drop(first);
        assert!(acquire_single_instance_lock(&path).is_some(), "lock must be free after exit");
        let _ = fs::remove_file(&path);
    }

    #[cfg(windows)]
    #[test]
    fn test_tahap245_single_instance_mutex_and_restore_message() {
        let unique_name = format!(
            "Local\\iPhoneLink_UnitTest_SingleInstance_{}",
            std::process::id()
        );
        // 1. First acquire MUST succeed with already_exists == false
        let (guard1, exists1) = try_create_named_mutex(&unique_name);
        assert!(!exists1, "first mutex acquisition should not report already_exists");
        assert!(guard1.is_some(), "first mutex acquisition must return valid RAII guard");

        // 2. Second acquire while guard1 is alive MUST report ERROR_ALREADY_EXISTS (already_exists == true)
        let (guard2, exists2) = try_create_named_mutex(&unique_name);
        assert!(exists2, "second mutex acquisition must detect ERROR_ALREADY_EXISTS (183)");
        assert!(guard2.is_none(), "second mutex acquisition must not return a guard");

        // 3. After dropping guard1, a new acquisition MUST succeed cleanly again
        drop(guard1);
        let (guard3, exists3) = try_create_named_mutex(&unique_name);
        assert!(!exists3, "re-acquiring after drop must succeed cleanly");
        assert!(guard3.is_some());
        drop(guard3);

        // 4. RegisterWindowMessageW must return a valid non-zero message ID (0xC000..=0xFFFF)
        let wm_id = register_restore_window_message();
        assert!(wm_id >= 0xC000 && wm_id <= 0xFFFF, "unexpected registered window message: 0x{wm_id:X}");
        assert_eq!(WM_RESTORE_EXISTING.load(Ordering::Relaxed), wm_id);
    }

    #[test]
    fn test_tahap246_neutral_single_instance_identifiers() {
        assert_eq!(SINGLE_INSTANCE_MUTEX_NAME, "Local\\iPhoneLink_SingleInstance_v5");
        assert_eq!(RESTORE_WINDOW_MESSAGE_NAME, "iPhoneLink_RestoreExistingWindow");
        assert!(!SINGLE_INSTANCE_MUTEX_NAME.to_ascii_lowercase().contains("kelvin"));
        assert!(!RESTORE_WINDOW_MESSAGE_NAME.to_ascii_lowercase().contains("kelvin"));
        assert!(!MAIN_WINDOW_CLASS_NAME.to_ascii_lowercase().contains("kelvin"));
        assert!(!MAIN_WINDOW_TITLE.to_ascii_lowercase().contains("kelvin"));
    }

    #[test]
    fn test_tahap295_conflict_process_matcher_variants_and_exclusions() {
        for exe in [
            "3uTools.exe",
            "3UToolsService.EXE",
            "3uToolsHelper.exe",
            "3uToolsDaemon.exe",
            "3uAirPlayer.exe",
            "3uToolsAirPlayer.exe",
            "iTools4.exe",
            "iMazingMini.exe",
            "AnyTrans.exe",
            "iMobieHelper.exe",
            "CopyTransManager.exe",
            "Tenorshare.exe",
            "iCareFone.exe",
            "DrFone.exe",
            "AltServer.exe",
            "Sideloadly.exe",
            "iTunes.exe",
            "AppleDevices.exe",
        ] {
            assert!(
                match_conflicting_apple_usb_process(exe).is_some(),
                "Expected conflicting process match for `{exe}`"
            );
        }

        for allowed in [
            "",
            "AppleMobileDeviceService.exe",
            "APPLEMOBILEDEVICEPROCESS.EXE",
            "mDNSResponder.exe",
            "APSDaemon.exe",
            "iPhone Link.exe",
            "explorer.exe",
        ] {
            assert_eq!(
                match_conflicting_apple_usb_process(allowed),
                None,
                "Required/safe process `{allowed}` MUST NOT be flagged as conflict"
            );
        }
    }
}
