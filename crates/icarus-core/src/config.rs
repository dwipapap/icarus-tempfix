use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardConfig {
    pub keepalive_interval_secs: u64,
    pub idle_gate_secs: u64,
    pub heal_cooldown_secs: u64,
    pub max_heals_per_hour: usize,
    pub heal_toggle_delay_ms: u64,
    pub snoop_write_backoff_secs: u64,
    pub no_keepalive: bool,
    pub force: bool,
    pub dry_run: bool,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            keepalive_interval_secs: 6,
            idle_gate_secs: 180,
            heal_cooldown_secs: 60,
            max_heals_per_hour: 10,
            heal_toggle_delay_ms: 50,
            snoop_write_backoff_secs: 30,
            no_keepalive: false,
            force: false,
            dry_run: false,
        }
    }
}
