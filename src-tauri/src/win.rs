//! Native Windows helpers: DPAPI encryption, single-instance mutex/event, theme detection,
//! dark native tray menus, PID liveness, tray icon metrics, and kill-on-close Job Objects.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, FALSE, GetLastError, HANDLE, HMODULE, LocalFree,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_READ, REG_DWORD, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetExitCodeProcess, INFINITE, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, SetEvent, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXSMICON, SPI_GETWORKAREA, SystemParametersInfoW,
};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const CREATE_SUSPENDED: u32 = 0x0000_0004;
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
pub const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

pub fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

/// DPAPI encrypt + base64 (byte-compatible with Python `settings.lock`).
pub fn dpapi_lock(plain: &str) -> Result<String, String> {
    let bytes = plain.as_bytes();
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &input,
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err("Windows could not lock the value".to_string());
    }
    let slice = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) };
    let encoded = B64.encode(slice);
    unsafe {
        LocalFree(output.pbData as _);
    }
    Ok(encoded)
}

/// Base64 decode + DPAPI decrypt (byte-compatible with Python `settings.unlock`).
pub fn dpapi_unlock(locked: &str) -> String {
    if locked.is_empty() {
        return String::new();
    }
    let Ok(bytes) = B64.decode(locked) else {
        return String::new();
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            ptr::null_mut(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return String::new();
    }
    let slice = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) };
    let text = String::from_utf8(slice.to_vec()).unwrap_or_default();
    unsafe {
        LocalFree(output.pbData as _);
    }
    text
}

/// Reads HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme.
/// Defaults to `true` (light) when unset, matching Windows behavior.
pub fn windows_light() -> bool {
    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value_name = wide("AppsUseLightTheme");
    let mut hkey = ptr::null_mut();
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
    if status != 0 {
        return true;
    }
    let mut data: u32 = 1;
    let mut data_len = std::mem::size_of::<u32>() as u32;
    let mut kind: u32 = 0;
    let q = unsafe {
        RegQueryValueExW(
            hkey,
            value_name.as_ptr(),
            ptr::null(),
            &mut kind,
            (&mut data as *mut u32).cast::<u8>(),
            &mut data_len,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }
    if q == 0 && kind == REG_DWORD {
        data != 0
    } else {
        true
    }
}

/// Enable Windows 10/11 dark native context menus (uxtheme ordinals 135 & 136).
pub fn enable_dark_menus() {
    unsafe {
        let name = wide("uxtheme.dll");
        let hmod: HMODULE = LoadLibraryW(name.as_ptr());
        if hmod.is_null() {
            return;
        }
        // Ordinal 135: SetPreferredAppMode(AllowDark = 1)
        if let Some(proc) = GetProcAddress(hmod, 135usize as *const u8) {
            let f: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(proc);
            let _ = f(1);
        }
        // Ordinal 136: FlushMenuThemes()
        if let Some(proc) = GetProcAddress(hmod, 136usize as *const u8) {
            let f: unsafe extern "system" fn() = std::mem::transmute(proc);
            f();
        }
    }
}

/// Registers this process's AppUserModelID so Windows 10/11 routes toast notification clicks cleanly.
pub fn set_app_user_model_id(aumid: &str) {
    unsafe {
        let dll = wide("shell32.dll");
        let hmod: HMODULE = LoadLibraryW(dll.as_ptr());
        if hmod.is_null() {
            return;
        }
        if let Some(proc) = GetProcAddress(hmod, c"SetCurrentProcessExplicitAppUserModelID".as_ptr().cast()) {
            let f: unsafe extern "system" fn(*const u16) -> i32 = std::mem::transmute(proc);
            let id = wide(aumid);
            let _ = f(id.as_ptr());
        }
    }
}

/// Exact Windows taskbar small-icon dimension (`SM_CXSMICON`), clamped to >= 16.
pub fn tray_icon_size() -> u32 {
    let n = unsafe { GetSystemMetrics(SM_CXSMICON) };
    if n >= 16 { n as u32 } else { 16 }
}

/// Primary monitor work area (screen minus taskbar) in physical pixels: `(width, height)`.
pub fn work_area_size() -> (i32, i32) {
    unsafe {
        let mut r: windows_sys::Win32::Foundation::RECT = std::mem::zeroed();
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut r as *mut windows_sys::Win32::Foundation::RECT).cast(), 0) != 0 {
            let w = (r.right - r.left).max(640);
            let h = (r.bottom - r.top).max(480);
            return (w, h);
        }
    }
    (1920, 1040)
}

/// Returns true if a Windows process with `pid` is currently still running.
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
        if h.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        ok && code == 259 // STILL_ACTIVE
    }
}

/// Computer name for the hover card's "Signed in" field.
pub fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "This PC".to_string())
}

/// Data directory `%LOCALAPPDATA%\AIUsage` (created if missing).
pub fn work_dir() -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let dir = base.join("AIUsage");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Single-instance Windows mutex + wake-up events (`Local\AIUsage.Instance` / `.Show` / `.Update`).
pub struct InstanceGuard {
    mutex: HANDLE,
    event_show: HANDLE,
    event_update: HANDLE,
}

unsafe impl Send for InstanceGuard {}
unsafe impl Sync for InstanceGuard {}

impl InstanceGuard {
    pub fn acquire(show_existing: bool, update_existing: bool) -> Option<Self> {
        let ev_show_name = wide("Local\\AIUsage.Show");
        let ev_upd_name = wide("Local\\AIUsage.Update");
        let mx_name = wide("Local\\AIUsage.Instance");
        unsafe {
            let ev_show = CreateEventW(ptr::null(), FALSE, FALSE, ev_show_name.as_ptr());
            let ev_upd = CreateEventW(ptr::null(), FALSE, FALSE, ev_upd_name.as_ptr());
            let mx = CreateMutexW(ptr::null(), FALSE, mx_name.as_ptr());
            if GetLastError() == ERROR_ALREADY_EXISTS {
                if update_existing && !ev_upd.is_null() {
                    SetEvent(ev_upd);
                } else if show_existing && !ev_show.is_null() {
                    SetEvent(ev_show);
                }
                if !ev_show.is_null() {
                    CloseHandle(ev_show);
                }
                if !ev_upd.is_null() {
                    CloseHandle(ev_upd);
                }
                if !mx.is_null() {
                    CloseHandle(mx);
                }
                return None;
            }
            Some(Self {
                mutex: mx,
                event_show: ev_show,
                event_update: ev_upd,
            })
        }
    }

    pub fn spawn_wake_listener<F: Fn() + Send + 'static>(&self, on_wake: F) {
        let ev = self.event_show as isize;
        if ev == 0 {
            return;
        }
        std::thread::spawn(move || unsafe {
            while WaitForSingleObject(ev as HANDLE, INFINITE) == WAIT_OBJECT_0 {
                on_wake();
            }
        });
    }

    pub fn spawn_update_listener<F: Fn() + Send + 'static>(&self, on_update: F) {
        let ev = self.event_update as isize;
        if ev == 0 {
            return;
        }
        std::thread::spawn(move || unsafe {
            while WaitForSingleObject(ev as HANDLE, INFINITE) == WAIT_OBJECT_0 {
                on_update();
            }
        });
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.event_show.is_null() {
                CloseHandle(self.event_show);
            }
            if !self.event_update.is_null() {
                CloseHandle(self.event_update);
            }
            if !self.mutex.is_null() {
                CloseHandle(self.mutex);
            }
        }
    }
}

/// Windows Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
/// Assigning a suspended child process before resuming guarantees no orphan CLIs survive crashes or exit.
pub struct KillOnCloseJob {
    handle: HANDLE,
}

unsafe impl Send for KillOnCloseJob {}
unsafe impl Sync for KillOnCloseJob {}

impl KillOnCloseJob {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let job = CreateJobObjectW(ptr::null(), ptr::null());
            if job.is_null() {
                return Err("could not set up a check".to_string());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return Err("could not set up a check".to_string());
            }
            Ok(Self { handle: job })
        }
    }

    pub fn assign_and_resume(&self, process_handle: HANDLE) -> Result<(), String> {
        unsafe {
            if AssignProcessToJobObject(self.handle, process_handle) == 0 {
                return Err("could not set up a check".to_string());
            }
            let ntdll_name = wide("ntdll.dll");
            let ntdll = LoadLibraryW(ntdll_name.as_ptr());
            if ntdll.is_null() {
                return Err("could not set up a check".to_string());
            }
            let proc = GetProcAddress(ntdll, c"NtResumeProcess".as_ptr().cast::<u8>());
            let Some(func) = proc else {
                return Err("could not set up a check".to_string());
            };
            let nt_resume: unsafe extern "system" fn(HANDLE) -> i32 = std::mem::transmute(func);
            if nt_resume(process_handle) != 0 {
                return Err("could not set up a check".to_string());
            }
            Ok(())
        }
    }

    pub fn terminate(&self) {
        unsafe {
            TerminateJobObject(self.handle, 1);
        }
    }
}

impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_null() {
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_roundtrip() {
        let locked = dpapi_lock("super-secret-hub-key").expect("lock");
        assert_ne!(locked, "super-secret-hub-key");
        assert_eq!(dpapi_unlock(&locked), "super-secret-hub-key");
        assert_eq!(dpapi_unlock(""), "");
        assert_eq!(dpapi_unlock("not-valid-base64!!!"), "");
    }

    #[test]
    fn current_pid_is_alive() {
        assert!(pid_alive(std::process::id()));
        assert!(!pid_alive(0));
    }

    #[test]
    fn kill_on_close_job_terminates_child_process() {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};

        let job = KillOnCloseJob::new().expect("create job");
        let mut child = Command::new("cmd")
            .args(["/C", "ping -n 30 127.0.0.1 >nul"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn()
            .expect("spawn cmd");
        let pid = child.id();
        job.assign_and_resume(child.as_raw_handle() as _)
            .expect("assign and resume");
        assert!(pid_alive(pid), "child should be alive after resume");
        job.terminate();
        let _ = child.wait();
        assert!(!pid_alive(pid), "child should be dead after job terminate");
    }
}
