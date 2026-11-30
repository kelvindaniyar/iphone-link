//! Link-time stand-ins for the Win32 functions the Windows code paths declare, so the shared
//! code links on Linux. Every stub reports failure (NULL / FALSE / an error code), which sends
//! the callers down their existing "API unavailable" branches. Arguments are ignored, which is
//! sound under the C calling convention (the caller owns argument cleanup).
//!
//! Not stubbed: ws2_32 (`socket`, `bind`, ... collide with libc) and bcrypt; their users are
//! compiled only on Windows.
#![cfg(not(windows))]
#![allow(non_snake_case)]


// advapi32.dll
#[no_mangle]
pub extern "C" fn ChangeServiceConfigW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn CloseServiceHandle() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn ControlService() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn OpenSCManagerW() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn OpenServiceW() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn QueryServiceStatusEx() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn RegCloseKey() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn RegDeleteValueW() -> i32 {
    2 // ERROR_FILE_NOT_FOUND
}
#[no_mangle]
pub extern "C" fn RegOpenKeyExW() -> i32 {
    2 // ERROR_FILE_NOT_FOUND
}
#[no_mangle]
pub extern "C" fn RegQueryValueExW() -> i32 {
    2 // ERROR_FILE_NOT_FOUND
}
#[no_mangle]
pub extern "C" fn RegSetValueExW() -> i32 {
    2 // ERROR_FILE_NOT_FOUND
}
#[no_mangle]
pub extern "C" fn StartServiceW() -> i32 {
    0
}

// crypt32.dll
#[no_mangle]
pub extern "C" fn CryptProtectData() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn CryptUnprotectData() -> i32 {
    0
}

// gdi32.dll
#[no_mangle]
pub extern "C" fn CombineRgn() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn CreateRectRgn() -> isize {
    0
}
#[no_mangle]
pub extern "C" fn DeleteObject() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn GetStockObject() -> usize {
    0
}

// kernel32.dll
#[no_mangle]
pub extern "C" fn AssignProcessToJobObject() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn AttachConsole() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn CloseHandle() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn CreateJobObjectW() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn CreateMutexW() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn CreateToolhelp32Snapshot() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn DeleteFileW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn FreeLibrary() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn GetComputerNameExW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn GetCurrentProcess() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn GetFileAttributesW() -> u32 {
    u32::MAX // INVALID_FILE_ATTRIBUTES
}
#[no_mangle]
pub extern "C" fn GetLastError() -> u32 {
    120 // ERROR_CALL_NOT_IMPLEMENTED
}
#[no_mangle]
pub extern "C" fn GetModuleHandleW() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn GetProcAddress() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn GlobalAlloc() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn GlobalLock() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn GlobalUnlock() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn K32EmptyWorkingSet() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn K32GetProcessMemoryInfo() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn LoadLibraryA() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn LoadLibraryW() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn LocalFree() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn Process32FirstW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn Process32NextW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn ReleaseMutex() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn SetFileAttributesW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn SetInformationJobObject() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn SetProcessWorkingSetSize() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn Sleep(ms: u32) {
    std::thread::sleep(std::time::Duration::from_millis(ms as u64));
}

// ole32.dll
#[no_mangle]
pub extern "C" fn CoInitializeEx() -> i32 {
    0x8000_4001_u32 as i32 // HRESULT E_NOTIMPL
}
#[no_mangle]
pub extern "C" fn CoTaskMemFree() {}

// shell32.dll
#[no_mangle]
pub extern "C" fn SetCurrentProcessExplicitAppUserModelID() -> i32 {
    0x8000_4001_u32 as i32 // HRESULT E_NOTIMPL
}
#[no_mangle]
pub extern "C" fn ShellExecuteW() -> isize {
    0
}
#[no_mangle]
pub extern "C" fn Shell_NotifyIconW() -> i32 {
    0
}

// user32.dll
#[no_mangle]
pub extern "C" fn AllowSetForegroundWindow() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn AppendMenuW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn BeginPaint() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn BringWindowToTop() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn CloseClipboard() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn CreatePopupMenu() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn CreateWindowExW() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn DefWindowProcW() -> isize {
    0
}
#[no_mangle]
pub extern "C" fn DestroyMenu() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn DestroyWindow() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn DispatchMessageW() -> isize {
    0
}
#[no_mangle]
pub extern "C" fn EmptyClipboard() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn EndMenu() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn EndPaint() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn FillRect() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn FindWindowExW() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn FindWindowW() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn GetAsyncKeyState() -> i16 {
    0
}
#[no_mangle]
pub extern "C" fn GetClientRect() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn GetClipboardData() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn GetClipboardSequenceNumber() -> u32 {
    0
}
#[no_mangle]
pub extern "C" fn GetCursorPos() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn GetKeyState() -> i16 {
    0
}
#[no_mangle]
pub extern "C" fn GetMessageW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn GetSystemMetrics() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn GetWindowLongPtrW() -> isize {
    0
}
#[no_mangle]
pub extern "C" fn GetWindowLongW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn GetWindowRect() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn LoadCursorW() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn LoadImageW() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn OpenClipboard() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn PeekMessageW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn PostMessageW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn PostQuitMessage() {}
#[no_mangle]
pub extern "C" fn RegisterClassExW() -> u16 {
    0
}
#[no_mangle]
pub extern "C" fn RegisterWindowMessageW() -> u32 {
    0
}
#[no_mangle]
pub extern "C" fn ReleaseCapture() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn ScreenToClient() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn SendMessageW() -> isize {
    0
}
#[no_mangle]
pub extern "C" fn SetCapture() -> isize {
    0
}
#[no_mangle]
pub extern "C" fn SetClipboardData() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn SetCursor() -> isize {
    0
}
#[no_mangle]
pub extern "C" fn SetFocus() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn SetForegroundWindow() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn SetMenuDefaultItem() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn SetWindowLongPtrW() -> isize {
    0
}
#[no_mangle]
pub extern "C" fn SetWindowLongW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn SetWindowPos() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn SetWindowRgn() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn SetWindowTextW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn ShowWindow() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn ShowWindowAsync() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn SystemParametersInfoW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn TrackPopupMenu() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn TranslateMessage() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn UnregisterClassW() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn UpdateWindow() -> i32 {
    0
}

// winhttp.dll
#[no_mangle]
pub extern "C" fn WinHttpAddRequestHeaders() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn WinHttpCloseHandle() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn WinHttpConnect() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn WinHttpOpen() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn WinHttpOpenRequest() -> usize {
    0
}
#[no_mangle]
pub extern "C" fn WinHttpQueryDataAvailable() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn WinHttpQueryHeaders() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn WinHttpReadData() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn WinHttpReceiveResponse() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn WinHttpSendRequest() -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn WinHttpSetTimeouts() -> i32 {
    0
}

// winmm.dll
#[no_mangle]
pub extern "C" fn timeBeginPeriod() -> u32 {
    97 // TIMERR_NOCANDO
}
#[no_mangle]
pub extern "C" fn timeEndPeriod() -> u32 {
    97 // TIMERR_NOCANDO
}
#[no_mangle]
pub extern "C" fn waveOutClose() -> u32 {
    8 // MMSYSERR_NOTSUPPORTED
}
#[no_mangle]
pub extern "C" fn waveOutOpen() -> u32 {
    8 // MMSYSERR_NOTSUPPORTED
}
#[no_mangle]
pub extern "C" fn waveOutPrepareHeader() -> u32 {
    8 // MMSYSERR_NOTSUPPORTED
}
#[no_mangle]
pub extern "C" fn waveOutReset() -> u32 {
    8 // MMSYSERR_NOTSUPPORTED
}
#[no_mangle]
pub extern "C" fn waveOutSetVolume() -> u32 {
    8 // MMSYSERR_NOTSUPPORTED
}
#[no_mangle]
pub extern "C" fn waveOutUnprepareHeader() -> u32 {
    8 // MMSYSERR_NOTSUPPORTED
}
#[no_mangle]
pub extern "C" fn waveOutWrite() -> u32 {
    8 // MMSYSERR_NOTSUPPORTED
}
