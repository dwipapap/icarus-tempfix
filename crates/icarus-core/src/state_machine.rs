use crate::config::GuardConfig;
use crate::protocol::{
    alt_rate_for, classify_foreign_rx, parse_beacon, parse_dongle_fw, parse_mouse_status,
    rate_idx_to_hz, Beacon, FirmwareVersion, ForeignTraffic,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

const ONE_HOUR_MS: u64 = 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardMode {
    Unknown,
    ActiveFull,
    ActiveMouseOnly,
    ActiveDongleOnly,
    PassiveFixed,
    PassiveUnknownFw,
}

impl GuardMode {
    pub fn label(self) -> &'static str {
        match self {
            GuardMode::Unknown => "WAITING_FW",
            GuardMode::ActiveFull => "ACTIVE_FULL",
            GuardMode::ActiveMouseOnly => "ACTIVE_MOUSE_ONLY",
            GuardMode::ActiveDongleOnly => "ACTIVE_DONGLE_ONLY",
            GuardMode::PassiveFixed => "PASSIVE_FIXED",
            GuardMode::PassiveUnknownFw => "PASSIVE_UNKNOWN_FW",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    SendQueryDongleFw,
    SendQueryMouseStatus,
    SendHealToggle {
        alt_rate: u8,
        saved_rate: u8,
        delay_ms: u64,
        dry_run: bool,
        reason: &'static str,
    },
    Log {
        level: LogLevel,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusSnapshot {
    pub pid: u32,
    pub state: String,
    pub dongle_connected: bool,
    pub mouse_online: bool,
    pub dongle_fw: Option<String>,
    pub mouse_fw: Option<String>,
    pub battery_pct: Option<u8>,
    pub charging: Option<bool>,
    pub saved_rate_idx: Option<u8>,
    pub saved_rate_hz: Option<u16>,
    pub light_sleep_s: Option<u16>,
    pub deep_sleep_s: Option<u16>,
    pub guard_mode: GuardMode,
    pub user_idle: bool,
    pub idle_backend: String,
    pub no_keepalive: bool,
    pub dry_run: bool,
    pub total_heals: u64,
    pub last_heal_unix_ms: Option<u64>,
    pub last_heal_reason: Option<String>,
    pub last_update_unix_ms: u64,
    pub write_backoff_active: bool,
    pub error_count: u64,
    pub last_error: Option<String>,
}

pub struct GuardStateMachine {
    config: GuardConfig,
    dongle_present: bool,
    mouse_online: bool,
    dongle_fw: Option<FirmwareVersion>,
    mouse_fw: Option<FirmwareVersion>,
    battery_pct: Option<u8>,
    charging: Option<bool>,
    saved_rate_idx: Option<u8>,
    light_sleep_s: Option<u16>,
    deep_sleep_s: Option<u16>,
    guard_mode: GuardMode,
    fixed_notice_logged: bool,
    user_idle: bool,
    last_keepalive_ms: u64,
    write_backoff_until_ms: u64,
    pending_heal_reason: Option<&'static str>,
    refresh_after_backoff: bool,
    last_heal_ms: Option<u64>,
    heal_history_ms: VecDeque<u64>,
    total_heals: u64,
    last_heal_unix_ms: Option<u64>,
    last_heal_reason: Option<String>,
    error_count: u64,
    last_error: Option<String>,
}

impl GuardStateMachine {
    pub fn new(config: GuardConfig) -> Self {
        Self {
            config,
            dongle_present: false,
            mouse_online: false,
            dongle_fw: None,
            mouse_fw: None,
            battery_pct: None,
            charging: None,
            saved_rate_idx: None,
            light_sleep_s: None,
            deep_sleep_s: None,
            guard_mode: GuardMode::Unknown,
            fixed_notice_logged: false,
            user_idle: false,
            last_keepalive_ms: 0,
            write_backoff_until_ms: 0,
            pending_heal_reason: None,
            refresh_after_backoff: false,
            last_heal_ms: None,
            heal_history_ms: VecDeque::new(),
            total_heals: 0,
            last_heal_unix_ms: None,
            last_heal_reason: None,
            error_count: 0,
            last_error: None,
        }
    }

    pub fn config(&self) -> &GuardConfig {
        &self.config
    }

    pub fn update_config(&mut self, cfg: GuardConfig) {
        self.config = cfg;
        let mut ignored = Vec::new();
        self.recompute_mode(&mut ignored);
    }

    pub fn trigger_manual_fix(&mut self, now_ms: u64) -> Vec<Action> {
        let mut actions = Vec::new();

        if !self.dongle_present {
            actions.push(Action::Log {
                level: LogLevel::Warn,
                message: "manual fix skipped: dongle is not connected".to_string(),
            });
            return actions;
        }

        if self.in_write_backoff(now_ms) {
            actions.push(Action::Log {
                level: LogLevel::Info,
                message: "deferring manual fix due to active foreign write backoff".to_string(),
            });
            return actions;
        }

        if !self.config.force {
            match self.dongle_fw {
                Some(fw) if fw.is_affected() => {}
                Some(fw) if fw.is_fixed() => {
                    actions.push(Action::Log {
                        level: LogLevel::Info,
                        message: format!(
                            "skipping manual fix: dongle FW {fw} is already fixed (>= 1.0.11)"
                        ),
                    });
                    return actions;
                }
                Some(fw) => {
                    actions.push(Action::Log {
                        level: LogLevel::Warn,
                        message: format!(
                            "skipping manual fix: unknown dongle FW {fw} (use --force to override)"
                        ),
                    });
                    return actions;
                }
                None => {
                    self.pending_heal_reason = Some("manual");
                    actions.push(Action::Log {
                        level: LogLevel::Info,
                        message: "manual fix waiting for dongle FW before toggling polling rate"
                            .to_string(),
                    });
                    actions.push(Action::SendQueryDongleFw);
                    if self.saved_rate_idx.is_none() {
                        actions.push(Action::SendQueryMouseStatus);
                    }
                    return actions;
                }
            }
        }

        let Some(saved_rate) = self.saved_rate_idx else {
            self.pending_heal_reason = Some("manual");
            actions.push(Action::Log {
                level: LogLevel::Info,
                message: "manual fix waiting for mouse status before toggling polling rate"
                    .to_string(),
            });
            actions.push(Action::SendQueryMouseStatus);
            return actions;
        };

        if !self.mouse_online {
            actions.push(Action::Log {
                level: LogLevel::Warn,
                message: "manual fix skipped: mouse is offline".to_string(),
            });
            return actions;
        }

        if saved_rate > 3 {
            actions.push(Action::Log {
                level: LogLevel::Warn,
                message: format!("skipping manual fix: invalid saved_rate_idx={saved_rate}"),
            });
            return actions;
        }

        actions.push(Action::SendHealToggle {
            alt_rate: alt_rate_for(saved_rate),
            saved_rate,
            delay_ms: self.config.heal_toggle_delay_ms,
            dry_run: self.config.dry_run,
            reason: "manual",
        });
        actions
    }

    pub fn guard_mode(&self) -> GuardMode {
        self.guard_mode
    }

    pub fn dongle_present(&self) -> bool {
        self.dongle_present
    }

    pub fn mouse_online(&self) -> bool {
        self.mouse_online
    }

    pub fn dongle_fw(&self) -> Option<FirmwareVersion> {
        self.dongle_fw
    }

    pub fn mouse_fw(&self) -> Option<FirmwareVersion> {
        self.mouse_fw
    }

    pub fn saved_rate_idx(&self) -> Option<u8> {
        self.saved_rate_idx
    }

    pub fn in_write_backoff(&self, now_ms: u64) -> bool {
        now_ms < self.write_backoff_until_ms
    }

    pub fn record_error(&mut self, message: String) {
        self.error_count = self.error_count.saturating_add(1);
        self.last_error = Some(message);
    }

    pub fn record_heal_executed(&mut self, now_ms: u64, now_unix_ms: u64, reason: &str) {
        self.last_heal_ms = Some(now_ms);
        self.heal_history_ms.push_back(now_ms);
        self.prune_heal_history(now_ms);
        self.total_heals = self.total_heals.saturating_add(1);
        self.last_heal_unix_ms = Some(now_unix_ms);
        self.last_heal_reason = Some(reason.to_string());
    }

    pub fn on_dongle_connected(&mut self, now_ms: u64) -> Vec<Action> {
        self.dongle_present = true;
        self.mouse_online = false;
        self.dongle_fw = None;
        self.mouse_fw = None;
        self.battery_pct = None;
        self.charging = None;
        self.saved_rate_idx = None;
        self.light_sleep_s = None;
        self.deep_sleep_s = None;
        self.guard_mode = GuardMode::Unknown;
        self.fixed_notice_logged = false;
        self.last_keepalive_ms = now_ms;
        self.pending_heal_reason = Some("startup");
        self.refresh_after_backoff = false;

        vec![
            Action::Log {
                level: LogLevel::Info,
                message: "dongle 7768:6434 connected; probing FW and mouse status".to_string(),
            },
            Action::SendQueryDongleFw,
            Action::SendQueryMouseStatus,
        ]
    }

    pub fn on_dongle_disconnected(&mut self, _now_ms: u64) -> Vec<Action> {
        self.dongle_present = false;
        self.mouse_online = false;
        self.pending_heal_reason = None;
        self.refresh_after_backoff = false;
        vec![Action::Log {
            level: LogLevel::Info,
            message: "dongle 7768:6434 disconnected; pausing HID polling".to_string(),
        }]
    }

    pub fn on_os_resume(&mut self, now_ms: u64) -> Vec<Action> {
        let mut actions = vec![Action::Log {
            level: LogLevel::Info,
            message: "OS resume detected; scheduling mouse/dongle check".to_string(),
        }];

        if !self.dongle_present {
            return actions;
        }

        self.pending_heal_reason = Some("os_resume");
        if self.in_write_backoff(now_ms) {
            self.refresh_after_backoff = true;
            return actions;
        }

        if self.dongle_fw.is_none() {
            actions.push(Action::SendQueryDongleFw);
        }
        actions.push(Action::SendQueryMouseStatus);
        actions
    }

    pub fn on_rx_packet(
        &mut self,
        buf: &[u8],
        now_ms: u64,
        from_own_request: bool,
    ) -> Vec<Action> {
        let mut actions = Vec::new();

        if !from_own_request {
            match classify_foreign_rx(buf) {
                ForeignTraffic::Beacon(Beacon::Connected) => {
                    self.mouse_online = true;
                    self.pending_heal_reason = Some("reconnect");
                    actions.push(Action::Log {
                        level: LogLevel::Info,
                        message: "mouse RF link connected beacon received".to_string(),
                    });
                    if self.in_write_backoff(now_ms) {
                        self.refresh_after_backoff = true;
                    } else {
                        if self.dongle_fw.is_none() {
                            actions.push(Action::SendQueryDongleFw);
                        }
                        actions.push(Action::SendQueryMouseStatus);
                    }
                }
                ForeignTraffic::Beacon(Beacon::Disconnected) => {
                    self.mouse_online = false;
                    self.pending_heal_reason = None;
                    actions.push(Action::Log {
                        level: LogLevel::Info,
                        message: "mouse RF link disconnected beacon; stopping keepalive".to_string(),
                    });
                }
                ForeignTraffic::Read => {
                    self.last_keepalive_ms = now_ms;
                    actions.push(Action::Log {
                        level: LogLevel::Debug,
                        message: "snooped foreign HID read; keepalive timer reset".to_string(),
                    });
                }
                ForeignTraffic::Write => {
                    let backoff_ms = self.config.snoop_write_backoff_secs.saturating_mul(1000);
                    self.write_backoff_until_ms = now_ms.saturating_add(backoff_ms);
                    self.pending_heal_reason = None;
                    self.refresh_after_backoff = true;
                    actions.push(Action::Log {
                        level: LogLevel::Info,
                        message: format!(
                            "snooped foreign HID write; backing off for {}s",
                            self.config.snoop_write_backoff_secs
                        ),
                    });
                }
                ForeignTraffic::Ignore => {}
            }
            return actions;
        }

        // Handling responses to our own requests.
        if let Some(Beacon::Disconnected) = parse_beacon(buf) {
            if self.mouse_online {
                actions.push(Action::Log {
                    level: LogLevel::Info,
                    message: "dongle reports mouse offline (06 fa .. 01 00); stopping keepalive"
                        .to_string(),
                });
            }
            self.mouse_online = false;
            self.pending_heal_reason = None;
            return actions;
        }

        if let Some(dfw) = parse_dongle_fw(buf) {
            let changed = self.dongle_fw != Some(dfw.fw);
            self.dongle_fw = Some(dfw.fw);
            self.recompute_mode(&mut actions);
            if changed {
                actions.push(Action::Log {
                    level: LogLevel::Info,
                    message: format!("dongle PID 0x{:04X} FW {}", dfw.pid, dfw.fw),
                });
            }
            if self.mouse_online && self.saved_rate_idx.is_some() {
                if let Some(reason) = self.pending_heal_reason.take() {
                    if let Some(heal_action) =
                        self.maybe_build_heal_action(now_ms, reason, &mut actions)
                    {
                        actions.push(heal_action);
                    }
                }
            }
            return actions;
        }

        if let Some(status) = parse_mouse_status(buf) {
            let was_online = self.mouse_online;
            self.mouse_fw = Some(status.fw);
            self.mouse_online = status.online;
            self.battery_pct = Some(status.battery_pct);
            self.charging = Some(status.charging);
            self.saved_rate_idx = Some(status.saved_rate_idx);
            self.light_sleep_s = Some(status.light_sleep_s);
            self.deep_sleep_s = Some(status.deep_sleep_s);
            self.last_keepalive_ms = now_ms;
            self.recompute_mode(&mut actions);

            if !was_online && status.online {
                let hz = rate_idx_to_hz(status.saved_rate_idx)
                    .map(|v| format!("{v}Hz"))
                    .unwrap_or_else(|| format!("idx={}", status.saved_rate_idx));
                actions.push(Action::Log {
                    level: LogLevel::Info,
                    message: format!(
                        "mouse online: FW {}, battery {}% (charging={}), saved rate {}",
                        status.fw, status.battery_pct, status.charging, hz
                    ),
                });
            }

            if status.online {
                if self.dongle_fw.is_some() || self.config.force {
                    if let Some(reason) = self.pending_heal_reason.take() {
                        if let Some(heal_action) =
                            self.maybe_build_heal_action(now_ms, reason, &mut actions)
                        {
                            actions.push(heal_action);
                        }
                    }
                } else if !self.in_write_backoff(now_ms) {
                    // Keep pending_heal_reason until dongle FW is known so heal is not lost.
                    actions.push(Action::SendQueryDongleFw);
                }
            } else {
                self.pending_heal_reason = None;
            }
        }

        actions
    }

    pub fn on_tick(&mut self, now_ms: u64, user_idle: bool) -> Vec<Action> {
        let mut actions = Vec::new();
        self.user_idle = user_idle;

        if !self.dongle_present {
            return actions;
        }

        if self.in_write_backoff(now_ms) {
            return actions;
        }

        if self.refresh_after_backoff {
            self.refresh_after_backoff = false;
            if self.dongle_fw.is_none() {
                actions.push(Action::SendQueryDongleFw);
            }
            if self.mouse_online {
                actions.push(Action::SendQueryMouseStatus);
                self.last_keepalive_ms = now_ms;
                return actions;
            }
        }

        let needs_initial_probe = self.mouse_online
            && (self.dongle_fw.is_none()
                || self.mouse_fw.is_none()
                || self.saved_rate_idx.is_none());

        let should_keepalive = self.mouse_online
            && !self.user_idle
            && !self.config.no_keepalive
            && self.mouse_needs_keepalive();

        if needs_initial_probe || should_keepalive {
            let interval_ms = self.config.keepalive_interval_secs.saturating_mul(1000);
            if now_ms.saturating_sub(self.last_keepalive_ms) >= interval_ms {
                self.last_keepalive_ms = now_ms;
                if self.dongle_fw.is_none() {
                    actions.push(Action::SendQueryDongleFw);
                }
                if self.mouse_fw.is_none() || self.saved_rate_idx.is_none() || should_keepalive {
                    actions.push(Action::SendQueryMouseStatus);
                }
            }
        }

        actions
    }

    pub fn snapshot(
        &self,
        pid: u32,
        now_ms: u64,
        now_unix_ms: u64,
        idle_backend: &str,
    ) -> StatusSnapshot {
        let state = if !self.dongle_present {
            "WAITING_FOR_DONGLE"
        } else if self.guard_mode == GuardMode::PassiveFixed {
            "PASSIVE_FIXED"
        } else if self.guard_mode == GuardMode::PassiveUnknownFw {
            "PASSIVE_UNKNOWN_FW"
        } else if !self.mouse_online {
            "MOUSE_OFFLINE"
        } else if self.in_write_backoff(now_ms) {
            "WRITE_BACKOFF"
        } else if self.config.no_keepalive {
            "AUTO_HEAL_ONLY"
        } else if self.user_idle {
            "IDLE_PAUSED"
        } else {
            "ACTIVE"
        };

        StatusSnapshot {
            pid,
            state: state.to_string(),
            dongle_connected: self.dongle_present,
            mouse_online: self.mouse_online,
            dongle_fw: self.dongle_fw.map(|v| v.to_string()),
            mouse_fw: self.mouse_fw.map(|v| v.to_string()),
            battery_pct: self.battery_pct,
            charging: self.charging,
            saved_rate_idx: self.saved_rate_idx,
            saved_rate_hz: self.saved_rate_idx.and_then(rate_idx_to_hz),
            light_sleep_s: self.light_sleep_s,
            deep_sleep_s: self.deep_sleep_s,
            guard_mode: self.guard_mode,
            user_idle: self.user_idle,
            idle_backend: idle_backend.to_string(),
            no_keepalive: self.config.no_keepalive,
            dry_run: self.config.dry_run,
            total_heals: self.total_heals,
            last_heal_unix_ms: self.last_heal_unix_ms,
            last_heal_reason: self.last_heal_reason.clone(),
            last_update_unix_ms: now_unix_ms,
            write_backoff_active: self.in_write_backoff(now_ms),
            error_count: self.error_count,
            last_error: self.last_error.clone(),
        }
    }

    fn mouse_needs_keepalive(&self) -> bool {
        if self.config.force {
            return true;
        }
        matches!(self.mouse_fw, Some(fw) if fw.is_affected())
    }

    fn dongle_needs_heal(&self) -> bool {
        if self.config.force {
            return true;
        }
        matches!(self.dongle_fw, Some(fw) if fw.is_affected())
    }

    fn recompute_mode(&mut self, actions: &mut Vec<Action>) {
        let mode = if self.config.force {
            GuardMode::ActiveFull
        } else {
            match (self.mouse_fw, self.dongle_fw) {
                (Some(m), Some(d)) if !m.is_known() || !d.is_known() => GuardMode::PassiveUnknownFw,
                (Some(m), Some(d)) if m.is_fixed() && d.is_fixed() => GuardMode::PassiveFixed,
                (Some(m), Some(d)) if m.is_affected() && d.is_affected() => GuardMode::ActiveFull,
                (Some(m), Some(d)) if m.is_affected() && d.is_fixed() => GuardMode::ActiveMouseOnly,
                (Some(m), Some(d)) if m.is_fixed() && d.is_affected() => GuardMode::ActiveDongleOnly,
                (None, Some(d)) if !d.is_known() => GuardMode::PassiveUnknownFw,
                (None, Some(d)) if d.is_affected() => GuardMode::ActiveDongleOnly,
                (Some(m), None) if !m.is_known() => GuardMode::PassiveUnknownFw,
                (Some(m), None) if m.is_affected() => GuardMode::ActiveMouseOnly,
                _ => GuardMode::Unknown,
            }
        };

        self.guard_mode = mode;

        if mode == GuardMode::PassiveFixed && !self.fixed_notice_logged {
            self.fixed_notice_logged = true;
            actions.push(Action::Log {
                level: LogLevel::Info,
                message: "Both mouse and dongle firmware are >= 1.0.11 (fixed). Entering passive mode; you can safely run `icarus-v2-nearlink-utility uninstall`."
                    .to_string(),
            });
        }
    }

    fn prune_heal_history(&mut self, now_ms: u64) {
        while let Some(&ts) = self.heal_history_ms.front() {
            if now_ms.saturating_sub(ts) >= ONE_HOUR_MS {
                self.heal_history_ms.pop_front();
            } else {
                break;
            }
        }
    }

    fn maybe_build_heal_action(
        &mut self,
        now_ms: u64,
        reason: &'static str,
        actions: &mut Vec<Action>,
    ) -> Option<Action> {
        if !self.dongle_needs_heal() {
            return None;
        }
        if self.in_write_backoff(now_ms) {
            actions.push(Action::Log {
                level: LogLevel::Info,
                message: "deferring auto-heal due to active foreign write backoff".to_string(),
            });
            self.refresh_after_backoff = true;
            return None;
        }

        let saved_rate = self.saved_rate_idx?;
        if saved_rate > 3 {
            actions.push(Action::Log {
                level: LogLevel::Warn,
                message: format!("skipping auto-heal: invalid saved_rate_idx={saved_rate}"),
            });
            return None;
        }

        let cooldown_ms = self.config.heal_cooldown_secs.saturating_mul(1000);
        if let Some(last) = self.last_heal_ms {
            if now_ms.saturating_sub(last) < cooldown_ms {
                actions.push(Action::Log {
                    level: LogLevel::Info,
                    message: format!(
                        "skipping auto-heal ({reason}): cooldown active ({}s remaining)",
                        cooldown_ms.saturating_sub(now_ms.saturating_sub(last)) / 1000
                    ),
                });
                return None;
            }
        }

        self.prune_heal_history(now_ms);
        if self.heal_history_ms.len() >= self.config.max_heals_per_hour {
            actions.push(Action::Log {
                level: LogLevel::Warn,
                message: format!(
                    "skipping auto-heal ({reason}): hourly cap ({}/hr) reached to protect flash NV",
                    self.config.max_heals_per_hour
                ),
            });
            return None;
        }

        let alt_rate = alt_rate_for(saved_rate);
        if self.config.dry_run {
            self.last_heal_ms = Some(now_ms);
        }

        Some(Action::SendHealToggle {
            alt_rate,
            saved_rate,
            delay_ms: self.config.heal_toggle_delay_ms,
            dry_run: self.config.dry_run,
            reason,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_dongle_fw(patch: u8, maj_min: u8) -> [u8; 64] {
        let mut b = [0u8; 64];
        b[0] = 0x06;
        b[1] = 0x07;
        b[2] = 0x06;
        b[5] = 0x01;
        b[7] = 0x34;
        b[8] = 0x64;
        b[9] = patch;
        b[10] = maj_min;
        b
    }

    fn make_mouse_status(patch: u8, maj_min: u8, online: bool, rate_idx: u8) -> [u8; 64] {
        let mut b = [0u8; 64];
        b[0] = 0x06;
        b[1] = 0x05;
        b[2] = 0x26;
        b[5] = 0x01;
        b[7] = 0x34;
        b[8] = 0x6D;
        b[9] = patch;
        b[10] = maj_min;
        b[11] = 0x02;
        b[12] = u8::from(online);
        b[13] = 85;
        b[14] = 0;
        b[30] = rate_idx;
        b[37] = 30;
        b[39] = 180;
        b
    }

    fn make_bs20_beacon(connected: bool) -> [u8; 64] {
        let mut b = [0u8; 64];
        b[0] = 0x06;
        b[1] = 0xFA;
        b[2] = 0x02;
        b[5] = 0x01;
        b[6] = u8::from(connected);
        b
    }

    #[test]
    fn mixed_fw_gating_matrix() {
        // Both fixed -> PassiveFixed
        let mut sm = GuardStateMachine::new(GuardConfig::default());
        let _ = sm.on_dongle_connected(0);
        let _ = sm.on_rx_packet(&make_dongle_fw(11, 0x10), 100, true);
        let actions = sm.on_rx_packet(&make_mouse_status(11, 0x10, true, 3), 200, true);
        assert_eq!(sm.guard_mode(), GuardMode::PassiveFixed);
        assert!(!actions.iter().any(|a| matches!(a, Action::SendHealToggle { .. })));
        assert!(actions.iter().any(|a| matches!(a, Action::Log { message, .. } if message.contains("uninstall"))));
        assert!(sm.on_tick(20_000, false).is_empty());

        // Mouse <= 1.0.10, Dongle >= 1.0.11 -> keepalive ON, heal OFF
        let mut sm = GuardStateMachine::new(GuardConfig::default());
        let _ = sm.on_dongle_connected(0);
        let _ = sm.on_rx_packet(&make_dongle_fw(11, 0x10), 100, true);
        let actions = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 3), 200, true);
        assert_eq!(sm.guard_mode(), GuardMode::ActiveMouseOnly);
        assert!(!actions.iter().any(|a| matches!(a, Action::SendHealToggle { .. })));
        assert!(sm.on_tick(6_200, false).contains(&Action::SendQueryMouseStatus));

        // Mouse >= 1.0.11, Dongle <= 1.0.10 -> keepalive OFF, heal ON
        let mut sm = GuardStateMachine::new(GuardConfig::default());
        let _ = sm.on_dongle_connected(0);
        let _ = sm.on_rx_packet(&make_dongle_fw(10, 0x10), 100, true);
        let actions = sm.on_rx_packet(&make_mouse_status(11, 0x10, true, 2), 200, true);
        assert_eq!(sm.guard_mode(), GuardMode::ActiveDongleOnly);
        assert!(actions.contains(&Action::SendHealToggle {
            alt_rate: 1,
            saved_rate: 2,
            delay_ms: 50,
            dry_run: false,
            reason: "startup",
        }));
        assert!(sm.on_tick(20_000, false).is_empty());

        // Unknown major (0.3.10) -> PassiveUnknownFw unless force=true
        let mut sm = GuardStateMachine::new(GuardConfig::default());
        let _ = sm.on_dongle_connected(0);
        let _ = sm.on_rx_packet(&make_dongle_fw(10, 0x03), 100, true);
        let actions = sm.on_rx_packet(&make_mouse_status(10, 0x03, true, 3), 200, true);
        assert_eq!(sm.guard_mode(), GuardMode::PassiveUnknownFw);
        assert!(!actions.iter().any(|a| matches!(a, Action::SendHealToggle { .. })));
        assert!(sm.on_tick(20_000, false).is_empty());
    }

    #[test]
    fn keepalive_respects_idle_gate_and_no_keepalive_and_offline() {
        let mut sm = GuardStateMachine::new(GuardConfig::default());
        let _ = sm.on_dongle_connected(0);
        let _ = sm.on_rx_packet(&make_dongle_fw(10, 0x10), 10, true);
        let _ = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 2), 20, true);

        // Before 6s -> quiet
        assert!(sm.on_tick(5_000, false).is_empty());
        // At 6s active -> sends 06 05
        assert_eq!(sm.on_tick(6_020, false), vec![Action::SendQueryMouseStatus]);
        // At 13s idle -> suppressed
        assert!(sm.on_tick(13_000, true).is_empty());
        // Mouse disconnects -> suppressed even when active
        let _ = sm.on_rx_packet(&make_bs20_beacon(false), 14_000, false);
        assert!(sm.on_tick(25_000, false).is_empty());

        // no_keepalive mode suppresses 06 05 entirely
        let cfg = GuardConfig {
            no_keepalive: true,
            ..Default::default()
        };
        let mut sm2 = GuardStateMachine::new(cfg);
        let _ = sm2.on_dongle_connected(0);
        let _ = sm2.on_rx_packet(&make_dongle_fw(10, 0x10), 10, true);
        let _ = sm2.on_rx_packet(&make_mouse_status(10, 0x10, true, 3), 20, true);
        assert!(sm2.on_tick(30_000, false).is_empty());
    }

    #[test]
    fn passive_snooping_resets_keepalive_and_enforces_30s_write_backoff() {
        let mut sm = GuardStateMachine::new(GuardConfig::default());
        let _ = sm.on_dongle_connected(0);
        let _ = sm.on_rx_packet(&make_dongle_fw(10, 0x10), 10, true);
        let _ = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 3), 20, true);
        sm.record_heal_executed(20, 1_000, "startup");

        // Foreign read at t=5s resets timer so t=6s is silent
        let _ = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 3), 5_000, false);
        assert!(sm.on_tick(6_500, false).is_empty());
        assert_eq!(sm.on_tick(11_000, false), vec![Action::SendQueryMouseStatus]);

        // Foreign write at t=12s triggers 30s backoff suppressing BOTH 06 05 and 06 13 02
        let _ = sm.on_rx_packet(&[0x06, 0x13, 0x02, 0x00], 12_000, false);
        assert!(sm.in_write_backoff(41_999));
        assert!(sm.on_tick(25_000, false).is_empty());
        // Reconnect beacon during backoff must NOT emit heal or query immediately
        let actions = sm.on_rx_packet(&make_bs20_beacon(true), 26_000, false);
        assert!(!actions.iter().any(|a| matches!(
            a,
            Action::SendQueryMouseStatus | Action::SendHealToggle { .. }
        )));
        // Once backoff expires, re-queries mouse status to refresh saved_rate
        assert_eq!(sm.on_tick(42_001, false), vec![Action::SendQueryMouseStatus]);
    }

    #[test]
    fn heal_enforces_cooldown_and_hourly_cap() {
        let mut sm = GuardStateMachine::new(GuardConfig::default());
        let _ = sm.on_dongle_connected(0);
        let _ = sm.on_rx_packet(&make_dongle_fw(10, 0x10), 10, true);

        // First startup heal succeeds
        let a1 = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 3), 20, true);
        assert!(a1.iter().any(|a| matches!(a, Action::SendHealToggle { alt_rate: 2, saved_rate: 3, .. })));
        sm.record_heal_executed(20, 1000, "startup");

        // Reconnect 10s later -> blocked by 60s cooldown
        let _ = sm.on_rx_packet(&make_bs20_beacon(true), 10_000, false);
        let a2 = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 3), 10_100, true);
        assert!(!a2.iter().any(|a| matches!(a, Action::SendHealToggle { .. })));

        // Run 9 more heals spaced 65s apart -> total 10 heals in 1 hour
        let mut t = 65_100;
        for _ in 0..9 {
            let _ = sm.on_rx_packet(&make_bs20_beacon(true), t, false);
            let a = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 2), t + 50, true);
            assert!(a.iter().any(|x| matches!(x, Action::SendHealToggle { alt_rate: 1, saved_rate: 2, .. })));
            sm.record_heal_executed(t + 50, t + 50, "reconnect");
            t += 65_000;
        }

        // 11th heal within the same hour -> blocked by hourly cap!
        let _ = sm.on_rx_packet(&make_bs20_beacon(true), t, false);
        let a11 = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 2), t + 50, true);
        assert!(!a11.iter().any(|a| matches!(a, Action::SendHealToggle { .. })));

        // After 1 hour passes from the first heal -> allowed again!
        let t_later = ONE_HOUR_MS + 1000;
        let _ = sm.on_rx_packet(&make_bs20_beacon(true), t_later, false);
        let a_ok = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 2), t_later + 50, true);
        assert!(a_ok.iter().any(|a| matches!(a, Action::SendHealToggle { .. })));
    }

    #[test]
    fn reconnect_when_started_asleep_queries_status_first_then_heals() {
        let mut sm = GuardStateMachine::new(GuardConfig::default());
        let _ = sm.on_dongle_connected(0);
        let _ = sm.on_rx_packet(&make_dongle_fw(10, 0x10), 50, true);
        // Mouse was asleep on startup -> offline beacon, saved_rate_idx stays None.
        let _ = sm.on_rx_packet(&make_bs20_beacon(false), 100, true);
        assert!(!sm.mouse_online());
        assert_eq!(sm.saved_rate_idx(), None);

        // Mouse wakes up -> reconnect beacon must query 06 05 first, NOT emit blind heal.
        let wake_actions = sm.on_rx_packet(&make_bs20_beacon(true), 10_000, false);
        assert_eq!(
            wake_actions
                .iter()
                .filter(|a| matches!(a, Action::SendQueryMouseStatus))
                .count(),
            1
        );
        assert!(!wake_actions
            .iter()
            .any(|a| matches!(a, Action::SendHealToggle { .. })));

        // Once 06 05 reply arrives with saved_rate_idx=3 and FW 1.0.10, heal fires immediately.
        let status_actions = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 3), 10_100, true);
        assert!(status_actions.contains(&Action::SendHealToggle {
            alt_rate: 2,
            saved_rate: 3,
            delay_ms: 50,
            dry_run: false,
            reason: "reconnect",
        }));
    }

    #[test]
    fn out_of_order_mouse_status_before_dongle_fw_preserves_pending_heal() {
        // Case 1: affected dongle FW arrives AFTER mouse status -> still heals.
        let mut sm = GuardStateMachine::new(GuardConfig::default());
        let _ = sm.on_dongle_connected(0);
        let status_actions = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 2), 100, true);
        assert!(status_actions.contains(&Action::SendQueryDongleFw));
        assert!(!status_actions
            .iter()
            .any(|a| matches!(a, Action::SendHealToggle { .. })));

        let dfw_actions = sm.on_rx_packet(&make_dongle_fw(10, 0x10), 200, true);
        assert!(dfw_actions.contains(&Action::SendHealToggle {
            alt_rate: 1,
            saved_rate: 2,
            delay_ms: 50,
            dry_run: false,
            reason: "startup",
        }));

        // Case 2: fixed dongle FW arrives AFTER mouse status -> clears pending heal, no write.
        let mut sm_fixed = GuardStateMachine::new(GuardConfig::default());
        let _ = sm_fixed.on_dongle_connected(0);
        let _ = sm_fixed.on_rx_packet(&make_mouse_status(10, 0x10, true, 3), 100, true);
        let dfw_fixed = sm_fixed.on_rx_packet(&make_dongle_fw(11, 0x10), 200, true);
        assert_eq!(sm_fixed.guard_mode(), GuardMode::ActiveMouseOnly);
        assert!(!dfw_fixed
            .iter()
            .any(|a| matches!(a, Action::SendHealToggle { .. })));
    }

    #[test]
    fn retries_initial_probe_when_online_with_unknown_saved_rate_even_in_no_keepalive() {
        let cfg = GuardConfig {
            no_keepalive: true,
            ..Default::default()
        };
        let mut sm = GuardStateMachine::new(cfg);
        let _ = sm.on_dongle_connected(0);
        let _ = sm.on_rx_packet(&make_dongle_fw(10, 0x10), 50, true);
        // Reconnect beacon arrives, mouse online, but first 06 05 query timed out.
        let _ = sm.on_rx_packet(&make_bs20_beacon(true), 1_000, false);
        assert_eq!(sm.saved_rate_idx(), None);

        // After keepalive interval, tick retries 06 05 to learn saved_rate_idx & mouse_fw.
        let retry = sm.on_tick(6_001, true);
        assert_eq!(retry, vec![Action::SendQueryMouseStatus]);

        // Once learned, no_keepalive suppresses further ticks completely.
        let heal = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 3), 6_100, true);
        assert!(heal.iter().any(|a| matches!(a, Action::SendHealToggle { .. })));
        assert!(sm.on_tick(30_000, false).is_empty());
    }

    #[test]
    fn update_config_preserves_state_and_recomputes_mode() {
        let mut sm = GuardStateMachine::new(GuardConfig::default());
        let _ = sm.on_dongle_connected(0);
        let _ = sm.on_rx_packet(&make_dongle_fw(10, 0x10), 50, true);
        let _ = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 3), 100, true);
        sm.record_heal_executed(100, 1_000, "startup");
        // Foreign write backoff active until 35_000
        let _ = sm.on_rx_packet(&[0x06, 0x13, 0x02, 0x00], 5_000, false);
        assert!(sm.in_write_backoff(20_000));

        let new_cfg = GuardConfig {
            no_keepalive: true,
            idle_gate_secs: 600,
            keepalive_interval_secs: 10,
            ..Default::default()
        };
        sm.update_config(new_cfg);

        assert_eq!(sm.dongle_fw().map(|v| v.to_string()).as_deref(), Some("1.0.10"));
        assert_eq!(sm.mouse_fw().map(|v| v.to_string()).as_deref(), Some("1.0.10"));
        assert_eq!(sm.saved_rate_idx(), Some(3));
        assert!(sm.in_write_backoff(20_000));
        assert_eq!(sm.guard_mode(), GuardMode::ActiveFull);
        assert!(sm.config().no_keepalive);
        assert_eq!(sm.config().idle_gate_secs, 600);
        assert_eq!(sm.config().keepalive_interval_secs, 10);

        let snap = sm.snapshot(123, 36_000, 2_000, "test");
        assert_eq!(snap.total_heals, 1);
        assert_eq!(snap.state, "AUTO_HEAL_ONLY");

        // Enabling force recomputes mode to ActiveFull even for fixed FW.
        let mut sm_fixed = GuardStateMachine::new(GuardConfig::default());
        let _ = sm_fixed.on_dongle_connected(0);
        let _ = sm_fixed.on_rx_packet(&make_dongle_fw(11, 0x10), 10, true);
        let _ = sm_fixed.on_rx_packet(&make_mouse_status(11, 0x10, true, 3), 20, true);
        assert_eq!(sm_fixed.guard_mode(), GuardMode::PassiveFixed);

        let force_cfg = GuardConfig {
            force: true,
            ..Default::default()
        };
        sm_fixed.update_config(force_cfg);
        assert_eq!(sm_fixed.guard_mode(), GuardMode::ActiveFull);
    }

    #[test]
    fn trigger_manual_fix_respects_fw_backoff_and_queries_when_unknown() {
        // Dongle disconnected -> warns, no write
        let mut sm = GuardStateMachine::new(GuardConfig::default());
        let a = sm.trigger_manual_fix(100);
        assert!(!a.iter().any(|x| matches!(x, Action::SendHealToggle { .. })));

        // Dongle connected, saved_rate unknown -> queries 06 05 first, then heals as "manual"
        let _ = sm.on_dongle_connected(0);
        let _ = sm.on_rx_packet(&make_dongle_fw(10, 0x10), 50, true);
        let _ = sm.on_rx_packet(&make_bs20_beacon(false), 60, true);
        let q = sm.trigger_manual_fix(500);
        assert!(q.contains(&Action::SendQueryMouseStatus));
        assert!(!q.iter().any(|x| matches!(x, Action::SendHealToggle { .. })));
        let h = sm.on_rx_packet(&make_mouse_status(10, 0x10, true, 3), 600, true);
        assert!(h.contains(&Action::SendHealToggle {
            alt_rate: 2,
            saved_rate: 3,
            delay_ms: 50,
            dry_run: false,
            reason: "manual",
        }));
        sm.record_heal_executed(600, 1_000, "manual");

        // Immediate second manual fix bypasses automatic 60s cooldown
        let h2 = sm.trigger_manual_fix(1_000);
        assert!(h2.contains(&Action::SendHealToggle {
            alt_rate: 2,
            saved_rate: 3,
            delay_ms: 50,
            dry_run: false,
            reason: "manual",
        }));

        // Respects foreign write backoff
        let _ = sm.on_rx_packet(&[0x06, 0x13, 0x02, 0x00], 2_000, false);
        let deferred = sm.trigger_manual_fix(5_000);
        assert!(!deferred.iter().any(|x| matches!(x, Action::SendHealToggle { .. })));

        // Respects fixed dongle FW unless force=true
        let mut sm_fixed = GuardStateMachine::new(GuardConfig::default());
        let _ = sm_fixed.on_dongle_connected(0);
        let _ = sm_fixed.on_rx_packet(&make_dongle_fw(11, 0x10), 10, true);
        let _ = sm_fixed.on_rx_packet(&make_mouse_status(11, 0x10, true, 3), 20, true);
        let blocked = sm_fixed.trigger_manual_fix(100);
        assert!(!blocked.iter().any(|x| matches!(x, Action::SendHealToggle { .. })));
    }
}
