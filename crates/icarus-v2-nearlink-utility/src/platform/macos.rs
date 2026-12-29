use std::ffi::{c_char, c_void};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFMutableDictionaryRef = *mut c_void;
type IOObjectT = u32;
type IOServiceT = u32;
type IORegistryEntryT = u32;
type MachPortT = u32;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;

#[repr(C)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
    fn IOServiceGetMatchingService(main_port: MachPortT, matching: CFMutableDictionaryRef)
        -> IOServiceT;
    fn IORegistryEntryCreateCFProperty(
        entry: IORegistryEntryT,
        key: CFStringRef,
        allocator: CFAllocatorRef,
        options: u32,
    ) -> CFTypeRef;
    fn IOObjectRelease(object: IOObjectT) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFNumberGetValue(number: CFTypeRef, the_type: isize, value_ptr: *mut c_void) -> u8;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFRelease(cf: CFTypeRef);
}

extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_continuous_time() -> u64;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
}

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
    idle_gate_ns: u64,
}

impl IdleTracker {
    pub fn new(idle_gate_secs: u64) -> Self {
        Self {
            idle_gate_ns: idle_gate_secs.saturating_mul(1_000_000_000),
        }
    }

    pub fn is_idle(&self) -> bool {
        match query_hid_idle_time_ns() {
            Some(idle_ns) => idle_ns >= self.idle_gate_ns,
            None => false,
        }
    }

    pub fn backend_name(&self) -> &'static str {
        "iokit-HIDIdleTime"
    }
}

fn query_hid_idle_time_ns() -> Option<u64> {
    unsafe {
        let matching = IOServiceMatching(b"IOHIDSystem\0".as_ptr() as *const c_char);
        if matching.is_null() {
            return None;
        }
        // IOServiceGetMatchingService consumes one reference to `matching`.
        let service = IOServiceGetMatchingService(0, matching);
        if service == 0 {
            return None;
        }

        let key = CFStringCreateWithCString(
            std::ptr::null(),
            b"HIDIdleTime\0".as_ptr() as *const c_char,
            K_CF_STRING_ENCODING_UTF8,
        );
        if key.is_null() {
            IOObjectRelease(service);
            return None;
        }

        let prop = IORegistryEntryCreateCFProperty(service, key, std::ptr::null(), 0);
        CFRelease(key);
        IOObjectRelease(service);

        if prop.is_null() {
            return None;
        }

        let result = if CFGetTypeID(prop) == CFNumberGetTypeID() {
            let mut val: i64 = 0;
            if CFNumberGetValue(
                prop,
                K_CF_NUMBER_SINT64_TYPE,
                &mut val as *mut i64 as *mut c_void,
            ) != 0
                && val >= 0
            {
                Some(val as u64)
            } else {
                None
            }
        } else {
            None
        };

        CFRelease(prop);
        result
    }
}

pub struct SleepDetector {
    last_delta_ms: u64,
    numer: u64,
    denom: u64,
}

impl SleepDetector {
    pub fn new() -> Self {
        let mut info = MachTimebaseInfo { numer: 1, denom: 1 };
        unsafe {
            let _ = mach_timebase_info(&mut info);
        }
        let numer = u64::from(info.numer.max(1));
        let denom = u64::from(info.denom.max(1));
        let last_delta_ms = continuous_minus_absolute_ms(numer, denom);
        Self {
            last_delta_ms,
            numer,
            denom,
        }
    }

    pub fn check_resumed(&mut self) -> bool {
        let now = continuous_minus_absolute_ms(self.numer, self.denom);
        let jump = now.saturating_sub(self.last_delta_ms);
        self.last_delta_ms = now;
        jump > 5_000
    }
}

fn continuous_minus_absolute_ms(numer: u64, denom: u64) -> u64 {
    unsafe {
        let cont = mach_continuous_time();
        let abs = mach_absolute_time();
        let diff_ticks = cont.saturating_sub(abs);
        let ns = (u128::from(diff_ticks) * u128::from(numer)) / u128::from(denom);
        (ns / 1_000_000) as u64
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn runtime_dir() -> PathBuf {
    home_dir().join("Library/Caches/PressPlay/icarus-v2-nearlink-utility")
}

pub fn config_dir() -> PathBuf {
    home_dir().join("Library/Application Support/PressPlay/icarus-v2-nearlink-utility")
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

fn installed_bin_path() -> PathBuf {
    home_dir().join(".local/bin/icarus-v2-nearlink-utility")
}

fn launch_agent_plist_path() -> PathBuf {
    home_dir().join("Library/LaunchAgents/com.pressplay.icarus-v2-nearlink-utility.plist")
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn install_autostart(no_keepalive: bool, idle_secs: u64) -> Result<String, String> {
    let current_exe =
        std::env::current_exe().map_err(|e| format!("failed to get current exe path: {e}"))?;
    let bin_path = installed_bin_path();
    if let Some(parent) = bin_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    if current_exe != bin_path {
        let tmp = bin_path.with_extension("tmp");
        fs::copy(&current_exe, &tmp)
            .map_err(|e| format!("failed to copy binary to {}: {e}", tmp.display()))?;
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755));
        fs::rename(&tmp, &bin_path)
            .map_err(|e| format!("failed to install binary to {}: {e}", bin_path.display()))?;
    }

    let plist_path = launch_agent_plist_path();
    if let Some(parent) = plist_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }

    let mut extra_args = String::new();
    if no_keepalive {
        extra_args.push_str("\n        <string>--no-keepalive</string>");
    }

    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n\
<dict>\n\
    <key>Label</key>\n\
    <string>com.pressplay.icarus-v2-nearlink-utility</string>\n\
    <key>ProgramArguments</key>\n\
    <array>\n\
        <string>{}</string>\n\
        <string>run</string>\n\
        <string>--idle-secs</string>\n\
        <string>{idle_secs}</string>{extra_args}\n\
    </array>\n\
    <key>RunAtLoad</key>\n\
    <true/>\n\
    <key>KeepAlive</key>\n\
    <true/>\n\
    <key>ProcessType</key>\n\
    <string>Background</string>\n\
</dict>\n\
</plist>\n",
        xml_escape(&bin_path.to_string_lossy())
    );

    fs::write(&plist_path, plist)
        .map_err(|e| format!("failed to write {}: {e}", plist_path.display()))?;

    let uid = unsafe { libc::getuid() };
    let domain = format!("gui/{uid}");
    let _ = Command::new("launchctl")
        .args(["bootout", &domain, &plist_path.to_string_lossy()])
        .status();

    let status = Command::new("launchctl")
        .args(["bootstrap", &domain, &plist_path.to_string_lossy()])
        .status();

    match status {
        Ok(s) if s.success() => {}
        _ => {
            let fallback = Command::new("launchctl")
                .args(["load", "-w", &plist_path.to_string_lossy()])
                .status()
                .map_err(|e| format!("failed to run launchctl load: {e}"))?;
            if !fallback.success() {
                return Err("launchctl failed to load LaunchAgent plist".to_string());
            }
        }
    }

    Ok(format!(
        "Installed binary to {}\nInstalled & loaded LaunchAgent: {}",
        bin_path.display(),
        plist_path.display()
    ))
}

pub fn uninstall_autostart() -> Result<String, String> {
    let plist_path = launch_agent_plist_path();
    let uid = unsafe { libc::getuid() };
    let domain = format!("gui/{uid}");

    let _ = Command::new("launchctl")
        .args(["bootout", &domain, &plist_path.to_string_lossy()])
        .status();
    let _ = Command::new("launchctl")
        .args(["unload", "-w", &plist_path.to_string_lossy()])
        .status();

    if plist_path.exists() {
        fs::remove_file(&plist_path)
            .map_err(|e| format!("failed to remove {}: {e}", plist_path.display()))?;
    }

    crate::platform::remove_runtime_files();
    crate::config_file::remove_config();

    let bin_path = installed_bin_path();
    if bin_path.exists() {
        fs::remove_file(&bin_path)
            .map_err(|e| format!("failed to remove {}: {e}", bin_path.display()))?;
    }

    Ok("Uninstalled icarus-v2-nearlink-utility LaunchAgent, runtime files, and binary.".to_string())
}

#[cfg(test)]
mod tests {
    use super::xml_escape;

    #[test]
    fn escapes_xml_special_chars_for_plist() {
        assert_eq!(
            xml_escape("/Users/Tom & Jerry/<bin>/\"x\"'y'"),
            "/Users/Tom &amp; Jerry/&lt;bin&gt;/&quot;x&quot;&apos;y&apos;"
        );
    }
}
