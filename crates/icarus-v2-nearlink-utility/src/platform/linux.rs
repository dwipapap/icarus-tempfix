use crate::hid;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1, ext_idle_notifier_v1,
};

const BACKEND_INIT: u8 = 0;
const BACKEND_WAYLAND: u8 = 1;
const BACKEND_WAYLAND_INPUT: u8 = 2;
const BACKEND_LOGIND: u8 = 3;
const BACKEND_NONE: u8 = 4;

static STOP_FLAG_PTR: std::sync::atomic::AtomicPtr<AtomicBool> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

extern "C" fn handle_unix_signal(_sig: libc::c_int) {
    let ptr = STOP_FLAG_PTR.load(Ordering::Relaxed);
    if !ptr.is_null() {
        unsafe {
            (*ptr).store(true, Ordering::SeqCst);
        }
    }
}

pub fn install_signal_handler(stop_flag: &'static AtomicBool) {
    STOP_FLAG_PTR.store(stop_flag as *const AtomicBool as *mut AtomicBool, Ordering::SeqCst);
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_unix_signal as *const () as usize;
        sa.sa_flags = 0;
        libc::sigemptyset(&mut sa.sa_mask);
        libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
        libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
    }
}

pub struct IdleTracker {
    is_idle: Arc<AtomicBool>,
    backend: Arc<AtomicU8>,
}

impl IdleTracker {
    pub fn new(idle_gate_secs: u64) -> Self {
        let is_idle = Arc::new(AtomicBool::new(false));
        let backend = Arc::new(AtomicU8::new(BACKEND_INIT));

        let idle_flag = Arc::clone(&is_idle);
        let backend_flag = Arc::clone(&backend);
        let timeout_ms = idle_gate_secs.saturating_mul(1000).min(u32::MAX as u64) as u32;

        // First try Wayland ext-idle-notify-v1 (synchronous handshake for reliable backend reporting).
        let (tx, rx) = std::sync::mpsc::channel::<bool>();
        let wayland_idle = Arc::clone(&idle_flag);
        let wayland_backend = Arc::clone(&backend_flag);

        thread::Builder::new()
            .name("icarus-wayland-idle".to_string())
            .spawn(move || {
                if !run_wayland_idle_loop(timeout_ms, wayland_idle, wayland_backend, Some(tx.clone())) {
                    let _ = tx.send(false);
                }
            })
            .ok();

        let wayland_ok = rx
            .recv_timeout(Duration::from_millis(800))
            .unwrap_or(false);

        if !wayland_ok {
            // Fallback: check systemd-logind LockedHint / IdleHint periodically.
            if detect_logind_session().is_some() {
                backend_flag.store(BACKEND_LOGIND, Ordering::Relaxed);
                let logind_idle = Arc::clone(&idle_flag);
                thread::Builder::new()
                    .name("icarus-logind-idle".to_string())
                    .spawn(move || loop {
                        logind_idle.store(query_logind_idle(), Ordering::Relaxed);
                        thread::sleep(Duration::from_secs(10));
                    })
                    .ok();
            } else {
                backend_flag.store(BACKEND_NONE, Ordering::Relaxed);
            }
        }

        Self { is_idle, backend }
    }

    pub fn is_idle(&self) -> bool {
        self.is_idle.load(Ordering::Relaxed)
    }

    pub fn backend_name(&self) -> &'static str {
        match self.backend.load(Ordering::Relaxed) {
            BACKEND_WAYLAND => "wayland-ext-idle-notify-v1",
            BACKEND_WAYLAND_INPUT => "wayland-ext-idle-notify-v1(input)",
            BACKEND_LOGIND => "systemd-logind",
            BACKEND_NONE => "none(always-active)",
            _ => "initializing",
        }
    }
}

struct WaylandIdleState {
    notifier: Option<(ext_idle_notifier_v1::ExtIdleNotifierV1, u32)>,
    seat: Option<wl_seat::WlSeat>,
    is_idle: Arc<AtomicBool>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandIdleState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            if interface == "ext_idle_notifier_v1" && state.notifier.is_none() {
                let bound_ver = version.min(2);
                let notifier = registry.bind::<ext_idle_notifier_v1::ExtIdleNotifierV1, _, _>(
                    name,
                    bound_ver,
                    qh,
                    (),
                );
                state.notifier = Some((notifier, bound_ver));
            } else if interface == "wl_seat" && state.seat.is_none() {
                let seat =
                    registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(7), qh, ());
                state.seat = Some(seat);
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for WaylandIdleState {
    fn event(
        _state: &mut Self,
        _seat: &wl_seat::WlSeat,
        _event: wl_seat::Event,
        _: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_idle_notifier_v1::ExtIdleNotifierV1, ()> for WaylandIdleState {
    fn event(
        _state: &mut Self,
        _notifier: &ext_idle_notifier_v1::ExtIdleNotifierV1,
        _event: ext_idle_notifier_v1::Event,
        _: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for WaylandIdleState {
    fn event(
        state: &mut Self,
        _notif: &ext_idle_notification_v1::ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => {
                state.is_idle.store(true, Ordering::Relaxed);
            }
            ext_idle_notification_v1::Event::Resumed => {
                state.is_idle.store(false, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

fn run_wayland_idle_loop(
    timeout_ms: u32,
    is_idle: Arc<AtomicBool>,
    backend: Arc<AtomicU8>,
    ready_tx: Option<std::sync::mpsc::Sender<bool>>,
) -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return false;
    }
    let Ok(conn) = Connection::connect_to_env() else {
        return false;
    };
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());

    let mut state = WaylandIdleState {
        notifier: None,
        seat: None,
        is_idle,
    };

    if queue.roundtrip(&mut state).is_err() {
        return false;
    }

    let (Some((notifier, ver)), Some(seat)) = (state.notifier.as_ref(), state.seat.as_ref()) else {
        return false;
    };

    // v2 supports get_input_idle_notification (ignores video/window inhibitors -> better battery).
    let _notification = if *ver >= 2 {
        backend.store(BACKEND_WAYLAND_INPUT, Ordering::Relaxed);
        notifier.get_input_idle_notification(timeout_ms, seat, &qh, ())
    } else {
        backend.store(BACKEND_WAYLAND, Ordering::Relaxed);
        notifier.get_idle_notification(timeout_ms, seat, &qh, ())
    };

    if queue.flush().is_err() {
        return false;
    }

    if let Some(tx) = ready_tx {
        let _ = tx.send(true);
    }

    loop {
        if queue.blocking_dispatch(&mut state).is_err() {
            break;
        }
    }
    true
}

fn detect_logind_session() -> Option<String> {
    if let Ok(id) = std::env::var("XDG_SESSION_ID") {
        if !id.is_empty() {
            return Some(id);
        }
    }
    let output = Command::new("loginctl")
        .args(["list-sessions", "--no-legend"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let uid = unsafe { libc::getuid() }.to_string();
    for line in text.lines() {
        let mut cols = line.split_whitespace();
        let Some(sid) = cols.next() else { continue };
        let Some(line_uid) = cols.next() else { continue };
        if line_uid == uid {
            return Some(sid.to_string());
        }
    }
    None
}

fn query_logind_idle() -> bool {
    let Some(sid) = detect_logind_session() else {
        return false;
    };
    let Ok(output) = Command::new("loginctl")
        .args(["show-session", &sid, "-p", "LockedHint", "-p", "IdleHint"])
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .any(|l| l == "LockedHint=yes" || l == "IdleHint=yes")
}

pub struct SleepDetector {
    last_delta_ms: i64,
    last_instant: Instant,
}

impl SleepDetector {
    pub fn new() -> Self {
        Self {
            last_delta_ms: boottime_minus_monotonic_ms(),
            last_instant: Instant::now(),
        }
    }

    pub fn check_resumed(&mut self) -> bool {
        let now_delta = boottime_minus_monotonic_ms();
        let delta_jump = now_delta.saturating_sub(self.last_delta_ms);
        self.last_delta_ms = now_delta;
        self.last_instant = Instant::now();
        delta_jump > 5_000
    }
}

fn boottime_minus_monotonic_ms() -> i64 {
    let boot = clock_ms(libc::CLOCK_BOOTTIME);
    let mono = clock_ms(libc::CLOCK_MONOTONIC);
    boot.saturating_sub(mono)
}

fn clock_ms(clock_id: libc::clockid_t) -> i64 {
    unsafe {
        let mut ts: libc::timespec = std::mem::zeroed();
        if libc::clock_gettime(clock_id, &mut ts) != 0 {
            return 0;
        }
        (ts.tv_sec as i64)
            .saturating_mul(1000)
            .saturating_add((ts.tv_nsec as i64) / 1_000_000)
    }
}

pub fn runtime_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("icarus-v2-nearlink-utility");
        }
    }
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/tmp/icarus-v2-nearlink-utility-{uid}"))
}

pub fn config_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("icarus-v2-nearlink-utility");
        }
    }
    if let Ok(home) = home_dir() {
        return home.join(".config/icarus-v2-nearlink-utility");
    }
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/tmp/icarus-v2-nearlink-utility-config-{uid}"))
}

pub struct SingleInstanceGuard {
    _file: File,
}

impl SingleInstanceGuard {
    pub fn acquire() -> Result<Self, String> {
        let dir = runtime_dir();
        fs::create_dir_all(&dir)
            .map_err(|e| format!("failed to create runtime dir {}: {e}", dir.display()))?;
        let lock_path = dir.join("icarus-v2-nearlink-utility.lock");
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| format!("failed to open lock file {}: {e}", lock_path.display()))?;

        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return Err("another instance of icarus-v2-nearlink-utility is already running".to_string());
        }

        let pid_path = dir.join("icarus-v2-nearlink-utility.pid");
        if let Ok(mut pf) = File::create(&pid_path) {
            let _ = writeln!(pf, "{}", std::process::id());
        }

        Ok(Self { _file: file })
    }
}

pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    )
}

fn home_dir() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME environment variable not set".to_string())
}

fn installed_bin_path() -> Result<PathBuf, String> {
    Ok(home_dir()?.join(".local/bin/icarus-v2-nearlink-utility"))
}

fn systemd_unit_path() -> Result<PathBuf, String> {
    Ok(home_dir()?.join(".config/systemd/user/icarus-v2-nearlink-utility.service"))
}

fn systemd_escape_exec_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

pub fn install_autostart(no_keepalive: bool, idle_secs: u64) -> Result<String, String> {
    let current_exe =
        std::env::current_exe().map_err(|e| format!("failed to get current exe path: {e}"))?;
    let bin_path = installed_bin_path()?;
    if let Some(parent) = bin_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }

    if current_exe != bin_path {
        let tmp = bin_path.with_extension("tmp");
        fs::copy(&current_exe, &tmp)
            .map_err(|e| format!("failed to copy binary to {}: {e}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755));
        }
        fs::rename(&tmp, &bin_path)
            .map_err(|e| format!("failed to install binary to {}: {e}", bin_path.display()))?;
    }

    let unit_path = systemd_unit_path()?;
    if let Some(parent) = unit_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }

    let mut exec_args = format!(
        "{} run --idle-secs {idle_secs}",
        systemd_escape_exec_arg(&bin_path.to_string_lossy())
    );
    if no_keepalive {
        exec_args.push_str(" --no-keepalive");
    }

    let unit = format!(
        "[Unit]\n\
Description=Press Play — Icarus V2 NearLink Utility\n\
After=graphical-session.target\n\
\n\
[Service]\n\
Type=simple\n\
ExecStart={exec_args}\n\
Restart=on-failure\n\
RestartSec=3\n\
\n\
[Install]\n\
WantedBy=default.target\n"
    );
    fs::write(&unit_path, unit)
        .map_err(|e| format!("failed to write {}: {e}", unit_path.display()))?;

    let reload = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status()
        .map_err(|e| format!("failed to run systemctl --user daemon-reload: {e}"))?;
    if !reload.success() {
        return Err("systemctl --user daemon-reload failed".to_string());
    }

    let enable = Command::new("systemctl")
        .args(["--user", "enable", "--now", "icarus-v2-nearlink-utility.service"])
        .status()
        .map_err(|e| format!("failed to enable systemd user service: {e}"))?;
    if !enable.success() {
        return Err("systemctl --user enable --now icarus-v2-nearlink-utility.service failed".to_string());
    }

    let mut msg = format!(
        "Installed binary to {}\nInstalled & started systemd user service: {}",
        bin_path.display(),
        unit_path.display()
    );
    if let Some(perm_warn) = hid::check_linux_hidraw_permissions() {
        msg.push_str("\n\nWARNING: ");
        msg.push_str(&perm_warn);
    }
    Ok(msg)
}

pub fn uninstall_autostart() -> Result<String, String> {
    let _ = Command::new("systemctl")
        .args(["--user", "disable", "--now", "icarus-v2-nearlink-utility.service"])
        .status();

    let unit_path = systemd_unit_path()?;
    if unit_path.exists() {
        fs::remove_file(&unit_path)
            .map_err(|e| format!("failed to remove {}: {e}", unit_path.display()))?;
    }
    let _ = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status();

    crate::platform::remove_runtime_files();
    crate::config_file::remove_config();

    let bin_path = installed_bin_path()?;
    if bin_path.exists() {
        fs::remove_file(&bin_path)
            .map_err(|e| format!("failed to remove {}: {e}", bin_path.display()))?;
    }

    Ok("Uninstalled icarus-v2-nearlink-utility systemd user service, runtime files, and binary.".to_string())
}

#[cfg(test)]
mod tests {
    use super::systemd_escape_exec_arg;

    #[test]
    fn escapes_systemd_exec_start_paths() {
        assert_eq!(
            systemd_escape_exec_arg("/home/user/.local/bin/icarus-v2-nearlink-utility"),
            "\"/home/user/.local/bin/icarus-v2-nearlink-utility\""
        );
        assert_eq!(
            systemd_escape_exec_arg("/home/first last/100%/a\"b\\c"),
            "\"/home/first last/100%%/a\\\"b\\\\c\""
        );
    }
}
