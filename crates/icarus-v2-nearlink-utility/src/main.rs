#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod config_file;
mod hid;
mod platform;
mod status_file;

use hid::DongleHandle;
use hidapi::HidApi;
use icarus_core::{
    alt_rate_for, build_query_dongle_fw, build_query_mouse_status, build_set_polling_rate,
    parse_beacon, parse_dongle_fw, parse_mouse_status, rate_idx_to_hz, Action, Beacon,
    GuardConfig, GuardStateMachine, LogLevel, StatusSnapshot, REPORT_ID,
};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static STOP_FLAG: AtomicBool = AtomicBool::new(false);

const HOTPLUG_POLL_INTERVAL: Duration = Duration::from_millis(2500);
const READ_TIMEOUT_MS: i32 = 200;
const QUERY_TIMEOUT_MS: u64 = 350;
const STATUS_FLUSH_INTERVAL: Duration = Duration::from_secs(1);

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn elapsed_ms(start: Instant) -> u64 {
    start.elapsed().as_millis() as u64
}

fn log_msg(level: LogLevel, verbose: bool, msg: &str) {
    if matches!(level, LogLevel::Debug) && !verbose {
        return;
    }
    let tag = match level {
        LogLevel::Debug => "DEBUG",
        LogLevel::Info => "INFO",
        LogLevel::Warn => "WARN",
        LogLevel::Error => "ERROR",
    };
    eprintln!("[{tag}] {msg}");
}

#[derive(Debug, Clone, Default)]
pub struct ProbeResult {
    pub dongle_present: bool,
    pub dongle_path: Option<String>,
    pub dongle_fw: Option<String>,
    pub mouse_online: bool,
    pub mouse_fw: Option<String>,
    pub battery_pct: Option<u8>,
    pub charging: Option<bool>,
    pub saved_rate_idx: Option<u8>,
    pub saved_rate_hz: Option<u16>,
    pub light_sleep_s: Option<u16>,
    pub deep_sleep_s: Option<u16>,
    pub error: Option<String>,
}

/// Performs a strictly read-only probe (`06 07` and `06 05` only).
pub fn probe_dongle_readonly() -> ProbeResult {
    let mut result = ProbeResult::default();
    let mut api = match HidApi::new() {
        Ok(a) => a,
        Err(e) => {
            result.error = Some(format!("HID init failed: {e}"));
            return result;
        }
    };

    let handle = match DongleHandle::open(&mut api) {
        Ok(Some(h)) => h,
        Ok(None) => return result,
        Err(e) => {
            result.error = Some(e);
            return result;
        }
    };

    result.dongle_present = true;
    result.dongle_path = Some(handle.path.clone());
    let _ = handle.drain_pending();

    if let Ok((Some(rx), _)) =
        handle.transceive(&build_query_dongle_fw(), QUERY_TIMEOUT_MS, |b| {
            b[0] == REPORT_ID && b[1] == 0x07
        })
    {
        if let Some(dfw) = parse_dongle_fw(&rx) {
            result.dongle_fw = Some(dfw.fw.to_string());
        }
    }

    if let Ok((Some(rx), _)) =
        handle.transceive(&build_query_mouse_status(), QUERY_TIMEOUT_MS, |b| {
            (b[0] == REPORT_ID && b[1] == 0x05)
                || matches!(parse_beacon(b), Some(Beacon::Disconnected))
        })
    {
        if let Some(Beacon::Disconnected) = parse_beacon(&rx) {
            result.mouse_online = false;
        } else if let Some(ms) = parse_mouse_status(&rx) {
            result.mouse_online = ms.online;
            result.mouse_fw = Some(ms.fw.to_string());
            result.battery_pct = Some(ms.battery_pct);
            result.charging = Some(ms.charging);
            result.saved_rate_idx = Some(ms.saved_rate_idx);
            result.saved_rate_hz = rate_idx_to_hz(ms.saved_rate_idx);
            result.light_sleep_s = Some(ms.light_sleep_s);
            result.deep_sleep_s = Some(ms.deep_sleep_s);
        }
    }

    result
}

fn print_help() {
    print!(
        r#"Press Play — Icarus V2 NearLink Utility (icarus-v2-nearlink-utility {version})
Official polling rate stability utility for Press Play Icarus V2 NearLink.

USAGE:
    icarus-v2-nearlink-utility <COMMAND> [OPTIONS]

COMMANDS:
    run         Run the background polling-rate stability service
    status      Show live service and device status
    fix-now     Perform one guarded polling-rate fix (alias: heal-once)
    install     Install user-session autostart and persist config.json
    uninstall   Stop service and remove autostart, config, and installed binary

CONFIGURATION:
    Persistent settings are stored in config.json (CLI flags override config.json):
      {cfg_path}

OPTIONS (run):
    --idle-secs <N>       Pause active polling after N seconds idle (default: 180)
    --keepalive-secs <N>  Active check interval in seconds (default: 6)
    --no-keepalive        Battery-saver mode (restore polling rate after sleep only)
    --force               Bypass firmware version safety gating
    --dry-run             Log intended fixes without sending writes
    --verbose             Show debug logs

OPTIONS (status):
    --json                Output status as JSON

OPTIONS (fix-now):
    --force               Bypass firmware version safety gating
    --dry-run             Log intended fix without writing

OPTIONS (install):
    --no-keepalive        Save battery-saver mode to config.json
    --idle-secs <N>       Save idle timeout in seconds to config.json

FLAGS:
    -h, --help            Print help
    -V, --version         Print version
"#,
        version = env!("CARGO_PKG_VERSION"),
        cfg_path = config_file::config_path().display()
    );
}

fn parse_u64_arg(args: &[String], i: &mut usize, flag: &str) -> Result<u64, String> {
    *i += 1;
    let val = args
        .get(*i)
        .ok_or_else(|| format!("missing value for {flag}"))?;
    val.parse::<u64>()
        .map_err(|_| format!("invalid integer for {flag}: {val}"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    #[cfg(target_os = "windows")]
    {
        if args.is_empty() {
            platform::run_windows_wizard();
            return ExitCode::SUCCESS;
        }
        platform::attach_parent_console();
    }

    if args.is_empty() {
        print_help();
        return ExitCode::SUCCESS;
    }

    let result = match args[0].as_str() {
        "-h" | "--help" | "help" => {
            print_help();
            Ok(())
        }
        "-V" | "--version" | "version" => {
            println!("icarus-v2-nearlink-utility {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "run" => cmd_run(&args[1..]),
        "status" => cmd_status(&args[1..]),
        "fix-now" | "heal-once" => cmd_fix_now(&args[1..]),
        "install" => cmd_install(&args[1..]),
        "uninstall" => cmd_uninstall(),
        other => Err(format!("unknown command: {other}\nRun `icarus-v2-nearlink-utility --help` for usage.")),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn build_run_config(
    cli_idle_secs: Option<u64>,
    cli_keepalive_secs: Option<u64>,
    cli_no_keepalive: bool,
    force: bool,
    dry_run: bool,
) -> GuardConfig {
    let persisted = config_file::read_config();
    let mut config = GuardConfig::default();
    config.apply_persisted(&persisted);
    if let Some(idle) = cli_idle_secs {
        config.idle_gate_secs = idle;
    }
    if let Some(keepalive) = cli_keepalive_secs {
        config.keepalive_interval_secs = keepalive;
    }
    if cli_no_keepalive {
        config.no_keepalive = true;
    }
    config.force = force;
    config.dry_run = dry_run;
    config
}

fn cmd_run(args: &[String]) -> Result<(), String> {
    let mut cli_idle_secs: Option<u64> = None;
    let mut cli_keepalive_secs: Option<u64> = None;
    let mut cli_no_keepalive = false;
    let mut force = false;
    let mut dry_run = false;
    let mut verbose = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--idle-secs" => {
                cli_idle_secs = Some(parse_u64_arg(args, &mut i, "--idle-secs")?);
            }
            "--keepalive-secs" => {
                let secs = parse_u64_arg(args, &mut i, "--keepalive-secs")?;
                if secs == 0 {
                    return Err("--keepalive-secs must be >= 1".to_string());
                }
                cli_keepalive_secs = Some(secs);
            }
            "--no-keepalive" => cli_no_keepalive = true,
            "--force" => force = true,
            "--dry-run" => dry_run = true,
            "--verbose" | "-v" => verbose = true,
            other => return Err(format!("unknown flag for run: {other}")),
        }
        i += 1;
    }

    let config = build_run_config(
        cli_idle_secs,
        cli_keepalive_secs,
        cli_no_keepalive,
        force,
        dry_run,
    );

    let _instance = platform::SingleInstanceGuard::acquire()?;
    STOP_FLAG.store(false, Ordering::SeqCst);
    platform::install_signal_handler(&STOP_FLAG);

    let start = Instant::now();
    let pid = std::process::id();
    let mut idle_tracker = platform::IdleTracker::new(config.idle_gate_secs);
    let mut sleep_detector = platform::SleepDetector::new();
    let mut sm = GuardStateMachine::new(config.clone());

    log_msg(
        LogLevel::Info,
        verbose,
        &format!(
            "starting icarus-v2-nearlink-utility v{} (pid={pid}, idle_gate={}s, keepalive={}s, no_keepalive={}, dry_run={}, idle_backend={})",
            env!("CARGO_PKG_VERSION"),
            config.idle_gate_secs,
            config.keepalive_interval_secs,
            config.no_keepalive,
            config.dry_run,
            idle_tracker.backend_name()
        ),
    );

    let mut api = HidApi::new().map_err(|e| format!("HID initialization failed: {e}"))?;
    let mut handle: Option<DongleHandle> = None;
    let mut last_hotplug_scan: Option<Instant> = None;
    let mut last_open_error: Option<String> = None;

    let flush_status = |sm: &GuardStateMachine, idle_backend: &str| {
        let snap = sm.snapshot(pid, elapsed_ms(start), now_unix_ms(), idle_backend);
        status_file::write_status(&snap);
    };

    flush_status(&sm, idle_tracker.backend_name());
    let mut last_status_flush = Some(Instant::now());

    while !platform::stop_requested(&STOP_FLAG) {
        if platform::reload_requested() {
            let new_cfg = build_run_config(
                cli_idle_secs,
                cli_keepalive_secs,
                cli_no_keepalive,
                force,
                dry_run,
            );
            let idle_changed = new_cfg.idle_gate_secs != sm.config().idle_gate_secs;
            sm.update_config(new_cfg.clone());
            if idle_changed {
                idle_tracker = platform::IdleTracker::new(new_cfg.idle_gate_secs);
            }
            log_msg(
                LogLevel::Info,
                verbose,
                &format!(
                    "reloaded config.json (idle_gate={}s, keepalive={}s, no_keepalive={})",
                    new_cfg.idle_gate_secs,
                    new_cfg.keepalive_interval_secs,
                    new_cfg.no_keepalive
                ),
            );
            flush_status(&sm, idle_tracker.backend_name());
            last_status_flush = Some(Instant::now());
        }

        if platform::fix_now_requested() {
            let actions = sm.trigger_manual_fix(elapsed_ms(start));
            execute_actions(&mut sm, &mut handle, actions, start, verbose);
            flush_status(&sm, idle_tracker.backend_name());
            last_status_flush = Some(Instant::now());
        }

        if sleep_detector.check_resumed() {
            let actions = sm.on_os_resume(elapsed_ms(start));
            execute_actions(
                &mut sm,
                &mut handle,
                actions,
                start,
                verbose,
            );
            flush_status(&sm, idle_tracker.backend_name());
            last_status_flush = Some(Instant::now());
        }

        if handle.is_none() {
            let hotplug_due = last_hotplug_scan
                .map(|t| t.elapsed() >= HOTPLUG_POLL_INTERVAL)
                .unwrap_or(true);
            if hotplug_due {
                last_hotplug_scan = Some(Instant::now());
                match DongleHandle::open(&mut api) {
                    Ok(Some(h)) => {
                        log_msg(
                            LogLevel::Info,
                            verbose,
                            &format!("opened {} at {}", h.product, h.path),
                        );
                        last_open_error = None;
                        let _ = h.drain_pending();
                        handle = Some(h);
                        let actions = sm.on_dongle_connected(elapsed_ms(start));
                        execute_actions(&mut sm, &mut handle, actions, start, verbose);
                        flush_status(&sm, idle_tracker.backend_name());
                        last_status_flush = Some(Instant::now());
                    }
                    Ok(None) => {
                        last_open_error = None;
                    }
                    Err(e) => {
                        if last_open_error.as_deref() != Some(e.as_str()) {
                            log_msg(LogLevel::Warn, verbose, &e);
                            last_open_error = Some(e.clone());
                        }
                        sm.record_error(e);
                    }
                }
            }
            thread::sleep(Duration::from_millis(200));
            let flush_due = last_status_flush
                .map(|t| t.elapsed() >= STATUS_FLUSH_INTERVAL)
                .unwrap_or(true);
            if flush_due {
                flush_status(&sm, idle_tracker.backend_name());
                last_status_flush = Some(Instant::now());
            }
            continue;
        }

        let read_res = handle
            .as_ref()
            .expect("checked Some")
            .read_report_timeout(READ_TIMEOUT_MS);

        match read_res {
            Ok(Some(buf)) => {
                let actions = sm.on_rx_packet(&buf, elapsed_ms(start), false);
                execute_actions(&mut sm, &mut handle, actions, start, verbose);
            }
            Ok(None) => {}
            Err(e) => {
                if platform::stop_requested(&STOP_FLAG) || e.contains("Interrupted system call") {
                    continue;
                }
                log_msg(LogLevel::Warn, verbose, &format!("HID I/O error: {e}"));
                sm.record_error(e);
                handle = None;
                let actions = sm.on_dongle_disconnected(elapsed_ms(start));
                execute_actions(&mut sm, &mut handle, actions, start, verbose);
                last_hotplug_scan = Some(Instant::now());
                flush_status(&sm, idle_tracker.backend_name());
                last_status_flush = Some(Instant::now());
                continue;
            }
        }

        let is_idle = idle_tracker.is_idle();
        let tick_actions = sm.on_tick(elapsed_ms(start), is_idle);
        if !tick_actions.is_empty() {
            execute_actions(&mut sm, &mut handle, tick_actions, start, verbose);
        }

        let flush_due = last_status_flush
            .map(|t| t.elapsed() >= STATUS_FLUSH_INTERVAL)
            .unwrap_or(true);
        if flush_due {
            flush_status(&sm, idle_tracker.backend_name());
            last_status_flush = Some(Instant::now());
        }
    }

    log_msg(LogLevel::Info, verbose, "shutdown signal received; exiting cleanly");
    status_file::remove_status();
    let _ = std::fs::remove_file(platform::runtime_dir().join("icarus-v2-nearlink-utility.pid"));
    Ok(())
}

fn enqueue_dedup(queue: &mut Vec<Action>, start_idx: usize, incoming: Vec<Action>) {
    for action in incoming {
        let is_dup = matches!(
            action,
            Action::SendQueryDongleFw | Action::SendQueryMouseStatus
        ) && queue[start_idx..].contains(&action);
        if !is_dup {
            queue.push(action);
        }
    }
}

fn execute_actions(
    sm: &mut GuardStateMachine,
    handle: &mut Option<DongleHandle>,
    initial: Vec<Action>,
    start: Instant,
    verbose: bool,
) {
    let mut queue = initial;
    let mut idx = 0;

    while idx < queue.len() {
        let action = queue[idx].clone();
        idx += 1;

        match action {
            Action::Log { level, message } => {
                log_msg(level, verbose, &message);
            }
            Action::SendQueryDongleFw => {
                let Some(dev) = handle.as_ref() else { continue };
                match dev.transceive(&build_query_dongle_fw(), QUERY_TIMEOUT_MS, |b| {
                    b[0] == REPORT_ID && b[1] == 0x07
                }) {
                    Ok((rx_opt, side)) => {
                        for pkt in side {
                            let next = sm.on_rx_packet(&pkt, elapsed_ms(start), false);
                            enqueue_dedup(&mut queue, idx, next);
                        }
                        if let Some(rx) = rx_opt {
                            let next = sm.on_rx_packet(&rx, elapsed_ms(start), true);
                            enqueue_dedup(&mut queue, idx, next);
                        }
                    }
                    Err(e) => {
                        log_msg(LogLevel::Warn, verbose, &format!("06 07 query failed: {e}"));
                        sm.record_error(e);
                        *handle = None;
                        queue.extend(sm.on_dongle_disconnected(elapsed_ms(start)));
                        break;
                    }
                }
            }
            Action::SendQueryMouseStatus => {
                let Some(dev) = handle.as_ref() else { continue };
                match dev.transceive(&build_query_mouse_status(), QUERY_TIMEOUT_MS, |b| {
                    (b[0] == REPORT_ID && b[1] == 0x05)
                        || matches!(parse_beacon(b), Some(Beacon::Disconnected))
                }) {
                    Ok((rx_opt, side)) => {
                        for pkt in side {
                            let next = sm.on_rx_packet(&pkt, elapsed_ms(start), false);
                            enqueue_dedup(&mut queue, idx, next);
                        }
                        if let Some(rx) = rx_opt {
                            let next = sm.on_rx_packet(&rx, elapsed_ms(start), true);
                            enqueue_dedup(&mut queue, idx, next);
                        }
                    }
                    Err(e) => {
                        log_msg(LogLevel::Warn, verbose, &format!("06 05 query failed: {e}"));
                        sm.record_error(e);
                        *handle = None;
                        queue.extend(sm.on_dongle_disconnected(elapsed_ms(start)));
                        break;
                    }
                }
            }
            Action::SendHealToggle {
                alt_rate,
                saved_rate,
                delay_ms,
                dry_run,
                reason,
            } => {
                let alt_hz = rate_idx_to_hz(alt_rate).unwrap_or(0);
                let saved_hz = rate_idx_to_hz(saved_rate).unwrap_or(0);

                if dry_run {
                    log_msg(
                        LogLevel::Info,
                        verbose,
                        &format!(
                            "[DRY-RUN] would heal polling rate ({reason}): toggle {alt_hz}Hz (idx={alt_rate}) -> wait {delay_ms}ms -> {saved_hz}Hz (idx={saved_rate}); no write sent"
                        ),
                    );
                    continue;
                }

                let Some(dev) = handle.as_ref() else { continue };
                log_msg(
                    LogLevel::Info,
                    verbose,
                    &format!(
                        "executing auto-heal ({reason}): {alt_hz}Hz (idx={alt_rate}) -> {saved_hz}Hz (idx={saved_rate})"
                    ),
                );

                let tx_alt = build_set_polling_rate(alt_rate);
                match dev.transceive(&tx_alt, 200, |b| b[0] == REPORT_ID && b[1] == 0x13) {
                    Ok((_, side)) => {
                        for pkt in side {
                            let next = sm.on_rx_packet(&pkt, elapsed_ms(start), false);
                            enqueue_dedup(&mut queue, idx, next);
                        }
                    }
                    Err(e) => {
                        log_msg(LogLevel::Error, verbose, &format!("heal step 1 failed: {e}"));
                        sm.record_error(e);
                        *handle = None;
                        queue.extend(sm.on_dongle_disconnected(elapsed_ms(start)));
                        break;
                    }
                }

                thread::sleep(Duration::from_millis(delay_ms));

                let tx_saved = build_set_polling_rate(saved_rate);
                match dev.transceive(&tx_saved, 200, |b| b[0] == REPORT_ID && b[1] == 0x13) {
                    Ok((_, side)) => {
                        for pkt in side {
                            let next = sm.on_rx_packet(&pkt, elapsed_ms(start), false);
                            enqueue_dedup(&mut queue, idx, next);
                        }
                    }
                    Err(e) => {
                        log_msg(LogLevel::Error, verbose, &format!("heal step 2 failed: {e}"));
                        sm.record_error(e);
                        *handle = None;
                        queue.extend(sm.on_dongle_disconnected(elapsed_ms(start)));
                        break;
                    }
                }

                sm.record_heal_executed(elapsed_ms(start), now_unix_ms(), reason);
            }
        }
    }
}

fn cmd_status(args: &[String]) -> Result<(), String> {
    let json_mode = args.iter().any(|a| a == "--json");

    if let Some(snap) = status_file::read_status() {
        let alive = platform::is_pid_alive(snap.pid);
        if alive {
            if json_mode {
                let out = serde_json::to_string_pretty(&snap)
                    .map_err(|e| format!("JSON serialize failed: {e}"))?;
                println!("{out}");
            } else {
                print_status_snapshot(&snap, true);
            }
            return Ok(());
        }
    }

    // Daemon not running -> do a direct read-only probe of the dongle.
    let probe = probe_dongle_readonly();
    if json_mode {
        let snap = StatusSnapshot {
            pid: 0,
            state: "STOPPED".to_string(),
            dongle_connected: probe.dongle_present,
            mouse_online: probe.mouse_online,
            dongle_fw: probe.dongle_fw,
            mouse_fw: probe.mouse_fw,
            battery_pct: probe.battery_pct,
            charging: probe.charging,
            saved_rate_idx: probe.saved_rate_idx,
            saved_rate_hz: probe.saved_rate_hz,
            light_sleep_s: probe.light_sleep_s,
            deep_sleep_s: probe.deep_sleep_s,
            guard_mode: icarus_core::GuardMode::Unknown,
            user_idle: false,
            idle_backend: "n/a".to_string(),
            no_keepalive: false,
            dry_run: false,
            total_heals: 0,
            last_heal_unix_ms: None,
            last_heal_reason: None,
            last_update_unix_ms: now_unix_ms(),
            write_backoff_active: false,
            error_count: u64::from(probe.error.is_some()),
            last_error: probe.error,
        };
        let out = serde_json::to_string_pretty(&snap)
            .map_err(|e| format!("JSON serialize failed: {e}"))?;
        println!("{out}");
        return Ok(());
    }

    println!("Daemon:       STOPPED");
    if let Some(err) = probe.error {
        println!("Probe error:  {err}");
        return Ok(());
    }
    if !probe.dongle_present {
        println!("Dongle:       NOT DETECTED (7768:6434)");
        return Ok(());
    }
    println!(
        "Dongle:       CONNECTED ({})",
        probe.dongle_path.as_deref().unwrap_or("unknown path")
    );
    println!(
        "Dongle FW:    {}",
        probe.dongle_fw.as_deref().unwrap_or("unknown")
    );
    if probe.mouse_online {
        let hz = probe
            .saved_rate_hz
            .map(|h| format!("{h} Hz"))
            .unwrap_or_else(|| "unknown".to_string());
        let batt = probe
            .battery_pct
            .map(|b| {
                if probe.charging.unwrap_or(false) {
                    format!("{b}% (charging)")
                } else {
                    format!("{b}%")
                }
            })
            .unwrap_or_else(|| "unknown".to_string());
        println!(
            "Mouse:        ONLINE (FW {})",
            probe.mouse_fw.as_deref().unwrap_or("unknown")
        );
        println!("Battery:      {batt}");
        println!("Saved rate:   {hz}");
        if let (Some(ls), Some(ds)) = (probe.light_sleep_s, probe.deep_sleep_s) {
            println!("Sleep timers: light={ls}s, deep={ds}s");
        }
    } else {
        println!("Mouse:        OFFLINE (asleep, off, or plugged in via USB)");
    }
    Ok(())
}

fn print_status_snapshot(snap: &StatusSnapshot, alive: bool) {
    let daemon_label = if alive {
        format!("RUNNING (pid {})", snap.pid)
    } else {
        "STOPPED".to_string()
    };
    println!("Daemon:       {daemon_label}");
    println!("State:        {}", snap.state);
    println!("Guard mode:   {}", snap.guard_mode.label());
    println!(
        "Dongle:       {}",
        if snap.dongle_connected {
            "CONNECTED (7768:6434)"
        } else {
            "NOT DETECTED"
        }
    );
    println!(
        "Dongle FW:    {}",
        snap.dongle_fw.as_deref().unwrap_or("unknown")
    );
    println!(
        "Mouse:        {}",
        if snap.mouse_online {
            format!("ONLINE (FW {})", snap.mouse_fw.as_deref().unwrap_or("unknown"))
        } else {
            "OFFLINE".to_string()
        }
    );
    if let Some(batt) = snap.battery_pct {
        let chg = if snap.charging.unwrap_or(false) {
            " (charging)"
        } else {
            ""
        };
        println!("Battery:      {batt}%{chg}");
    }
    if let Some(hz) = snap.saved_rate_hz {
        println!("Saved rate:   {hz} Hz");
    }
    if let (Some(ls), Some(ds)) = (snap.light_sleep_s, snap.deep_sleep_s) {
        println!("Sleep timers: light={ls}s, deep={ds}s");
    }
    println!(
        "Idle:         {} (backend: {})",
        if snap.user_idle { "IDLE" } else { "ACTIVE" },
        snap.idle_backend
    );
    println!(
        "Options:      no_keepalive={}, dry_run={}, write_backoff={}",
        snap.no_keepalive, snap.dry_run, snap.write_backoff_active
    );
    println!("Total heals:  {}", snap.total_heals);
    if let Some(reason) = &snap.last_heal_reason {
        println!("Last heal:    {reason}");
    }
    if snap.error_count > 0 {
        println!(
            "Errors:       {} (last: {})",
            snap.error_count,
            snap.last_error.as_deref().unwrap_or("-")
        );
    }
}

pub enum FixNowOutcome {
    Fixed { alt_hz: u16, saved_hz: u16 },
    DryRun { dongle_fw: String, alt_hz: u16, saved_hz: u16 },
    AlreadyFixed { dongle_fw: String },
}

pub fn run_fix_now_direct(force: bool, dry_run: bool) -> Result<FixNowOutcome, String> {
    let mut api = HidApi::new().map_err(|e| format!("HID initialization failed: {e}"))?;
    let Some(handle) = DongleHandle::open(&mut api)? else {
        return Err("NearLink dongle 7768:6434 not found".to_string());
    };
    let _ = handle.drain_pending();

    let (dfw_opt, _) = handle.transceive(&build_query_dongle_fw(), QUERY_TIMEOUT_MS, |b| {
        b[0] == REPORT_ID && b[1] == 0x07
    })?;
    let dongle_fw = dfw_opt.as_ref().and_then(|b| parse_dongle_fw(b)).map(|d| d.fw);

    if !force {
        match dongle_fw {
            Some(fw) if fw.is_affected() => {}
            Some(fw) if fw.is_fixed() => {
                return Ok(FixNowOutcome::AlreadyFixed {
                    dongle_fw: fw.to_string(),
                });
            }
            other => {
                return Err(format!(
                    "Refusing fix with unknown/unreadable dongle FW ({other:?}); use --force to override."
                ));
            }
        }
    }

    let (ms_opt, _) = handle.transceive(&build_query_mouse_status(), QUERY_TIMEOUT_MS, |b| {
        (b[0] == REPORT_ID && b[1] == 0x05)
            || matches!(parse_beacon(b), Some(Beacon::Disconnected))
    })?;
    let Some(ms_buf) = ms_opt else {
        return Err("Timed out waiting for mouse status response".to_string());
    };
    if let Some(Beacon::Disconnected) = parse_beacon(&ms_buf) {
        return Err("Mouse is offline / not connected to the dongle".to_string());
    }
    let Some(status) = parse_mouse_status(&ms_buf) else {
        return Err("Failed to parse mouse status response".to_string());
    };
    if !status.online {
        return Err("Mouse reports offline".to_string());
    }
    if status.saved_rate_idx > 3 {
        return Err(format!("Invalid saved polling rate index: {}", status.saved_rate_idx));
    }

    let saved = status.saved_rate_idx;
    let alt = alt_rate_for(saved);
    let saved_hz = rate_idx_to_hz(saved).unwrap_or(0);
    let alt_hz = rate_idx_to_hz(alt).unwrap_or(0);

    if dry_run {
        return Ok(FixNowOutcome::DryRun {
            dongle_fw: dongle_fw
                .map(|f| f.to_string())
                .unwrap_or_else(|| "unknown".to_string()),
            alt_hz,
            saved_hz,
        });
    }

    let _ = handle.transceive(&build_set_polling_rate(alt), 200, |b| {
        b[0] == REPORT_ID && b[1] == 0x13
    })?;
    thread::sleep(Duration::from_millis(50));
    let _ = handle.transceive(&build_set_polling_rate(saved), 200, |b| {
        b[0] == REPORT_ID && b[1] == 0x13
    })?;

    Ok(FixNowOutcome::Fixed { alt_hz, saved_hz })
}

fn cmd_fix_now(args: &[String]) -> Result<(), String> {
    let mut force = false;
    let mut dry_run = false;

    for arg in args {
        match arg.as_str() {
            "--force" => force = true,
            "--dry-run" => dry_run = true,
            other => return Err(format!("unknown flag for fix-now: {other}")),
        }
    }

    match run_fix_now_direct(force, dry_run)? {
        FixNowOutcome::Fixed { alt_hz, saved_hz } => {
            println!("Restored polling rate to {saved_hz} Hz (toggled via {alt_hz} Hz).");
        }
        FixNowOutcome::DryRun {
            dongle_fw,
            alt_hz,
            saved_hz,
        } => {
            println!(
                "[DRY-RUN] Would restore polling rate on dongle FW {dongle_fw} to {saved_hz} Hz (toggled via {alt_hz} Hz); no write sent."
            );
        }
        FixNowOutcome::AlreadyFixed { dongle_fw } => {
            println!(
                "Dongle FW {dongle_fw} is already fixed (>= 1.0.11); skipping fix (use --force to override)."
            );
        }
    }
    Ok(())
}

fn cmd_install(args: &[String]) -> Result<(), String> {
    let mut persisted = config_file::read_config();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--no-keepalive" => persisted.no_keepalive = true,
            "--idle-secs" => persisted.idle_gate_secs = parse_u64_arg(args, &mut i, "--idle-secs")?,
            other => return Err(format!("unknown flag for install: {other}")),
        }
        i += 1;
    }

    config_file::write_config(&persisted)?;
    let msg = platform::install_autostart(persisted.no_keepalive, persisted.idle_gate_secs)?;
    println!("{msg}");
    Ok(())
}

fn cmd_uninstall() -> Result<(), String> {
    let msg = platform::uninstall_autostart()?;
    println!("{msg}");
    Ok(())
}
