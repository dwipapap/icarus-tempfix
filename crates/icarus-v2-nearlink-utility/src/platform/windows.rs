use crate::config_file;
use icarus_core::PersistedConfig;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE, STILL_ACTIVE,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Console::{
    AttachConsole, SetConsoleCtrlHandler, ATTACH_PARENT_PROCESS,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE,
    REG_SZ,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, CreateProcessW, GetExitCodeProcess, OpenEventW, OpenProcess,
    ResetEvent, SetEvent, TerminateProcess, WaitForSingleObject, CREATE_NEW_PROCESS_GROUP,
    CREATE_NO_WINDOW, EVENT_MODIFY_STATE, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, STARTUPINFOW,
};
use windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE_NAME: &str = "PressPlayIcarusV2NearLinkUtility";
const MUTEX_NAME: &str = "Local\\PressPlayIcarusV2NearLinkUtility";
const STOP_EVENT_NAME: &str = "Local\\PressPlayIcarusV2NearLinkUtilityStop";
const RELOAD_EVENT_NAME: &str = "Local\\PressPlayIcarusV2NearLinkUtilityReload";
const FIX_NOW_EVENT_NAME: &str = "Local\\PressPlayIcarusV2NearLinkUtilityFixNow";

static STOP_FLAG_PTR: AtomicPtr<AtomicBool> = AtomicPtr::new(null_mut());
static STOP_EVENT_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static RELOAD_EVENT_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FIX_NOW_EVENT_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

pub(crate) fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> i32 {
    let ptr = STOP_FLAG_PTR.load(Ordering::Relaxed);
    if !ptr.is_null() {
        (*ptr).store(true, Ordering::SeqCst);
        return 1;
    }
    0
}

pub fn install_signal_handler(stop_flag: &'static AtomicBool) {
    STOP_FLAG_PTR.store(
        stop_flag as *const AtomicBool as *mut AtomicBool,
        Ordering::SeqCst,
    );
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), 1);
    }
}

fn is_event_signaled(slot: &AtomicPtr<c_void>) -> bool {
    let handle = slot.load(Ordering::Acquire);
    if handle.is_null() {
        return false;
    }
    unsafe { WaitForSingleObject(handle, 0) == WAIT_OBJECT_0 }
}

pub fn is_stop_event_signaled() -> bool {
    is_event_signaled(&STOP_EVENT_HANDLE)
}

pub fn is_reload_event_signaled() -> bool {
    is_event_signaled(&RELOAD_EVENT_HANDLE)
}

pub fn is_fix_now_event_signaled() -> bool {
    is_event_signaled(&FIX_NOW_EVENT_HANDLE)
}

pub fn attach_parent_console() {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

pub struct IdleTracker {
    idle_gate_ms: u64,
}

impl IdleTracker {
    pub fn new(idle_gate_secs: u64) -> Self {
        Self {
            idle_gate_ms: idle_gate_secs.saturating_mul(1000),
        }
    }

    pub fn is_idle(&self) -> bool {
        let mut lii = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        let ok = unsafe { GetLastInputInfo(&mut lii) };
        if ok == 0 {
            return false;
        }
        // Reconstruct 32-bit dwTime onto 64-bit tick counter to handle 49.7-day rollover.
        let tick64 = unsafe { GetTickCount64() };
        let high = tick64 & 0xFFFF_FFFF_0000_0000;
        let mut last = high | u64::from(lii.dwTime);
        if last > tick64 {
            last = last.wrapping_sub(0x1_0000_0000);
        }
        tick64.saturating_sub(last) >= self.idle_gate_ms
    }

    pub fn backend_name(&self) -> &'static str {
        "win32-GetLastInputInfo"
    }
}

pub struct SleepDetector {
    last_delta_ms: u64,
}

impl SleepDetector {
    pub fn new() -> Self {
        Self {
            last_delta_ms: tick_minus_unbiased_ms().unwrap_or(0),
        }
    }

    pub fn check_resumed(&mut self) -> bool {
        let Some(now) = tick_minus_unbiased_ms() else {
            return false;
        };
        let jump = now.saturating_sub(self.last_delta_ms);
        self.last_delta_ms = now;
        jump > 5_000
    }
}

fn tick_minus_unbiased_ms() -> Option<u64> {
    unsafe {
        let tick_ms = GetTickCount64();
        let mut unbiased_100ns: u64 = 0;
        if QueryUnbiasedInterruptTime(&mut unbiased_100ns) == 0 {
            return None;
        }
        let unbiased_ms = unbiased_100ns / 10_000;
        Some(tick_ms.saturating_sub(unbiased_ms))
    }
}

pub fn runtime_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("PressPlay").join("icarus-v2-nearlink-utility")
}

pub fn config_dir() -> PathBuf {
    runtime_dir()
}

fn installed_bin_path() -> PathBuf {
    runtime_dir().join("icarus-v2-nearlink-utility.exe")
}

pub struct SingleInstanceGuard {
    handle: HANDLE,
    stop_event: HANDLE,
    reload_event: HANDLE,
    fix_now_event: HANDLE,
}

impl SingleInstanceGuard {
    pub fn acquire() -> Result<Self, String> {
        let name = to_wide(MUTEX_NAME);
        let handle = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err("CreateMutexW failed".to_string());
        }
        let err = unsafe { GetLastError() };
        if err == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(handle);
            }
            return Err("another instance of icarus-v2-nearlink-utility is already running".to_string());
        }

        let stop_name = to_wide(STOP_EVENT_NAME);
        let stop_event = unsafe { CreateEventW(null(), 1, 0, stop_name.as_ptr()) };
        if !stop_event.is_null() {
            unsafe {
                let _ = ResetEvent(stop_event);
            }
            STOP_EVENT_HANDLE.store(stop_event, Ordering::Release);
        }

        let reload_name = to_wide(RELOAD_EVENT_NAME);
        let reload_event = unsafe { CreateEventW(null(), 0, 0, reload_name.as_ptr()) };
        if !reload_event.is_null() {
            unsafe {
                let _ = ResetEvent(reload_event);
            }
            RELOAD_EVENT_HANDLE.store(reload_event, Ordering::Release);
        }

        let fix_now_name = to_wide(FIX_NOW_EVENT_NAME);
        let fix_now_event = unsafe { CreateEventW(null(), 0, 0, fix_now_name.as_ptr()) };
        if !fix_now_event.is_null() {
            unsafe {
                let _ = ResetEvent(fix_now_event);
            }
            FIX_NOW_EVENT_HANDLE.store(fix_now_event, Ordering::Release);
        }

        let dir = runtime_dir();
        let _ = fs::create_dir_all(&dir);
        if let Ok(mut pf) = File::create(dir.join("icarus-v2-nearlink-utility.pid")) {
            let _ = writeln!(pf, "{}", std::process::id());
        }

        Ok(Self {
            handle,
            stop_event,
            reload_event,
            fix_now_event,
        })
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        STOP_EVENT_HANDLE.store(null_mut(), Ordering::Release);
        RELOAD_EVENT_HANDLE.store(null_mut(), Ordering::Release);
        FIX_NOW_EVENT_HANDLE.store(null_mut(), Ordering::Release);
        for h in [
            self.fix_now_event,
            self.reload_event,
            self.stop_event,
            self.handle,
        ] {
            if !h.is_null() {
                unsafe {
                    CloseHandle(h);
                }
            }
        }
    }
}

pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

fn signal_named_event(event_name: &str) -> bool {
    unsafe {
        let wide = to_wide(event_name);
        let ev = OpenEventW(EVENT_MODIFY_STATE, 0, wide.as_ptr());
        if !ev.is_null() {
            let ok = SetEvent(ev) != 0;
            CloseHandle(ev);
            ok
        } else {
            false
        }
    }
}

pub fn signal_reload_daemon() -> bool {
    signal_named_event(RELOAD_EVENT_NAME)
}

pub fn signal_fix_now_daemon() -> bool {
    signal_named_event(FIX_NOW_EVENT_NAME)
}

pub fn is_daemon_running() -> bool {
    if let Some(pid) = crate::platform::read_pid_file() {
        if is_pid_alive(pid) {
            return true;
        }
    }
    unsafe {
        let wide = to_wide(STOP_EVENT_NAME);
        let ev = OpenEventW(EVENT_MODIFY_STATE, 0, wide.as_ptr());
        if !ev.is_null() {
            CloseHandle(ev);
            return true;
        }
    }
    false
}

fn stop_running_daemon() {
    let pid = crate::platform::read_pid_file().filter(|&p| p != 0 && p != std::process::id());

    // Signal the named stop event first so the daemon exits cleanly between HID operations.
    let stop_event_signaled = signal_named_event(STOP_EVENT_NAME);

    if let Some(pid) = pid {
        unsafe {
            let proc_handle = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid);
            if !proc_handle.is_null() {
                let exited_cleanly = if stop_event_signaled {
                    WaitForSingleObject(proc_handle, 5_000) == WAIT_OBJECT_0
                } else {
                    false
                };
                if !exited_cleanly {
                    let _ = TerminateProcess(proc_handle, 0);
                    let _ = WaitForSingleObject(proc_handle, 3_000);
                }
                CloseHandle(proc_handle);
            }
        }
    } else if stop_event_signaled {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

pub fn is_installed() -> bool {
    is_autostart_enabled() || installed_bin_path().exists()
}

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let subkey = to_wide(RUN_KEY_PATH);
        let value = to_wide(RUN_VALUE_NAME);
        let mut hkey: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey)
            != ERROR_SUCCESS
        {
            return false;
        }
        let status = RegQueryValueExW(
            hkey,
            value.as_ptr(),
            null(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        RegCloseKey(hkey);
        status == ERROR_SUCCESS
    }
}

fn set_run_key(command: &str) -> Result<(), String> {
    unsafe {
        let subkey = to_wide(RUN_KEY_PATH);
        let value_name = to_wide(RUN_VALUE_NAME);
        let data = to_wide(command);
        let mut hkey: HKEY = null_mut();
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            null(),
            &mut hkey,
            null_mut(),
        );
        if rc != ERROR_SUCCESS {
            return Err(format!("RegCreateKeyExW failed with code {rc}"));
        }
        let byte_len = (data.len() * size_of::<u16>()) as u32;
        let rc = RegSetValueExW(
            hkey,
            value_name.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr() as *const u8,
            byte_len,
        );
        RegCloseKey(hkey);
        if rc != ERROR_SUCCESS {
            return Err(format!("RegSetValueExW failed with code {rc}"));
        }
        Ok(())
    }
}

fn delete_run_key() {
    unsafe {
        let subkey = to_wide(RUN_KEY_PATH);
        let value_name = to_wide(RUN_VALUE_NAME);
        let mut hkey: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey)
            == ERROR_SUCCESS
        {
            let _ = RegDeleteValueW(hkey, value_name.as_ptr());
            RegCloseKey(hkey);
        }
    }
}

pub fn set_autostart_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        let bin_path = installed_bin_path();
        let run_cmd = format!("\"{}\" run", bin_path.display());
        set_run_key(&run_cmd)
    } else {
        delete_run_key();
        Ok(())
    }
}

fn spawn_background_daemon(exe: &Path) -> Result<(), String> {
    let cmdline = format!("\"{}\" run", exe.display());
    let mut cmd_wide = to_wide(&cmdline);

    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();

        // Do not combine DETACHED_PROCESS with CREATE_NO_WINDOW (Windows ignores CREATE_NO_WINDOW).
        let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
        let ok = CreateProcessW(
            null(),
            cmd_wide.as_mut_ptr(),
            null(),
            null(),
            0,
            flags,
            null(),
            null(),
            &si,
            &mut pi,
        );
        if ok == 0 {
            return Err(format!("CreateProcessW failed (error {})", GetLastError()));
        }
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }
    Ok(())
}

fn schedule_delayed_delete(bin_path: &Path) {
    let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
    let cleanup = format!(
        "\"{comspec}\" /C \"ping 127.0.0.1 -n 3 > nul & del /F /Q \"{}\"\"",
        bin_path.display()
    );
    let mut cmd_wide = to_wide(&cleanup);
    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(
            null(),
            cmd_wide.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW,
            null(),
            null(),
            &si,
            &mut pi,
        ) != 0
        {
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
        }
    }
}

pub fn ensure_installed_and_running(autostart: bool, cfg: &PersistedConfig) -> Result<(), String> {
    let current_exe =
        std::env::current_exe().map_err(|e| format!("failed to get current exe path: {e}"))?;
    let bin_path = installed_bin_path();
    if let Some(parent) = bin_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }

    config_file::write_config(cfg)?;

    let need_copy = current_exe != bin_path;
    if need_copy {
        stop_running_daemon();
        let mut last_err = None;
        for _ in 0..5 {
            match fs::copy(&current_exe, &bin_path) {
                Ok(_) => {
                    last_err = None;
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            }
        }
        if let Some(e) = last_err {
            return Err(format!("failed to copy exe to {}: {e}", bin_path.display()));
        }
    }

    set_autostart_enabled(autostart)?;

    if !need_copy && is_daemon_running() {
        if !signal_reload_daemon() {
            stop_running_daemon();
            spawn_background_daemon(&bin_path)?;
        }
    } else {
        spawn_background_daemon(&bin_path)?;
    }

    Ok(())
}

pub fn install_autostart(no_keepalive: bool, idle_secs: u64) -> Result<String, String> {
    let mut cfg = config_file::read_config();
    cfg.no_keepalive = no_keepalive;
    cfg.idle_gate_secs = idle_secs;
    ensure_installed_and_running(true, &cfg)?;
    Ok(format!(
        "Installed to {}\nSaved config to {}\nAdded HKCU\\...\\Run startup entry and started background service.",
        installed_bin_path().display(),
        config_file::config_path().display()
    ))
}

pub fn uninstall_autostart() -> Result<String, String> {
    stop_running_daemon();
    delete_run_key();
    crate::platform::remove_runtime_files();
    config_file::remove_config();

    let bin_path = installed_bin_path();
    let mut delayed_delete = false;
    if bin_path.exists() {
        let is_self = std::env::current_exe()
            .map(|p| p == bin_path)
            .unwrap_or(false);
        if is_self {
            // Windows locks the currently running executable image; delete after exit.
            schedule_delayed_delete(&bin_path);
            delayed_delete = true;
        } else {
            let mut removed = false;
            for _ in 0..5 {
                if fs::remove_file(&bin_path).is_ok() {
                    removed = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            if !removed {
                schedule_delayed_delete(&bin_path);
                delayed_delete = true;
            }
        }
    }

    if delayed_delete {
        Ok(format!(
            "Uninstalled icarus-v2-nearlink-utility, stopped background service, and removed startup entry.\n{} is in use and scheduled for deletion after exit.",
            bin_path.display()
        ))
    } else {
        Ok("Uninstalled icarus-v2-nearlink-utility, stopped background service, and removed startup entry."
            .to_string())
    }
}
