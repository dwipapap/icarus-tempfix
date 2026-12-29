use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
mod windows_ui;

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
use windows as imp;

pub struct IdleTracker {
    inner: imp::IdleTracker,
}

impl IdleTracker {
    pub fn new(idle_gate_secs: u64) -> Self {
        Self {
            inner: imp::IdleTracker::new(idle_gate_secs),
        }
    }

    pub fn is_idle(&self) -> bool {
        self.inner.is_idle()
    }

    pub fn backend_name(&self) -> &'static str {
        self.inner.backend_name()
    }
}

pub struct SleepDetector {
    inner: imp::SleepDetector,
}

impl SleepDetector {
    pub fn new() -> Self {
        Self {
            inner: imp::SleepDetector::new(),
        }
    }

    /// Returns `true` if the OS appears to have resumed from suspend/sleep
    /// (sleep-delta > 5 seconds).
    pub fn check_resumed(&mut self) -> bool {
        self.inner.check_resumed()
    }
}

pub struct SingleInstanceGuard {
    _inner: imp::SingleInstanceGuard,
}

impl SingleInstanceGuard {
    pub fn acquire() -> Result<Self, String> {
        Ok(Self {
            _inner: imp::SingleInstanceGuard::acquire()?,
        })
    }
}

pub fn runtime_dir() -> PathBuf {
    imp::runtime_dir()
}

pub fn config_dir() -> PathBuf {
    imp::config_dir()
}

pub fn install_signal_handler(stop_flag: &'static AtomicBool) {
    imp::install_signal_handler(stop_flag);
}

pub fn stop_requested(stop_flag: &AtomicBool) -> bool {
    let flag = stop_flag.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(target_os = "windows")]
    {
        flag || imp::is_stop_event_signaled()
    }
    #[cfg(not(target_os = "windows"))]
    {
        flag
    }
}

pub fn reload_requested() -> bool {
    #[cfg(target_os = "windows")]
    {
        imp::is_reload_event_signaled()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

pub fn fix_now_requested() -> bool {
    #[cfg(target_os = "windows")]
    {
        imp::is_fix_now_event_signaled()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

pub fn is_pid_alive(pid: u32) -> bool {
    imp::is_pid_alive(pid)
}

#[cfg(target_os = "windows")]
pub fn read_pid_file() -> Option<u32> {
    let raw = std::fs::read_to_string(runtime_dir().join("icarus-v2-nearlink-utility.pid")).ok()?;
    raw.trim().parse::<u32>().ok()
}

pub fn remove_runtime_files() {
    let dir = runtime_dir();
    let _ = std::fs::remove_file(dir.join("icarus-v2-nearlink-utility.pid"));
    let _ = std::fs::remove_file(dir.join("status.json"));
    let _ = std::fs::remove_file(dir.join("icarus-v2-nearlink-utility.lock"));
}

pub fn install_autostart(no_keepalive: bool, idle_secs: u64) -> Result<String, String> {
    imp::install_autostart(no_keepalive, idle_secs)
}

pub fn uninstall_autostart() -> Result<String, String> {
    imp::uninstall_autostart()
}

#[cfg(target_os = "windows")]
pub fn attach_parent_console() {
    imp::attach_parent_console();
}

#[cfg(target_os = "windows")]
pub fn run_windows_wizard() {
    windows_ui::run_windows_ui();
}
