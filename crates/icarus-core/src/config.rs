use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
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

impl GuardConfig {
    pub fn apply_persisted(&mut self, p: &PersistedConfig) {
        self.no_keepalive = p.no_keepalive;
        self.idle_gate_secs = p.idle_gate_secs;
        self.keepalive_interval_secs = p.keepalive_interval_secs.max(1);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedConfig {
    pub no_keepalive: bool,
    pub idle_gate_secs: u64,
    pub keepalive_interval_secs: u64,
}

impl Default for PersistedConfig {
    fn default() -> Self {
        let g = GuardConfig::default();
        Self {
            no_keepalive: g.no_keepalive,
            idle_gate_secs: g.idle_gate_secs,
            keepalive_interval_secs: g.keepalive_interval_secs,
        }
    }
}

impl PersistedConfig {
    pub fn from_guard(cfg: &GuardConfig) -> Self {
        Self {
            no_keepalive: cfg.no_keepalive,
            idle_gate_secs: cfg.idle_gate_secs,
            keepalive_interval_secs: cfg.keepalive_interval_secs.max(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_config_defaults_and_applies_to_guard() {
        let p = PersistedConfig::default();
        assert!(!p.no_keepalive);
        assert_eq!(p.idle_gate_secs, 180);
        assert_eq!(p.keepalive_interval_secs, 6);

        let mut g = GuardConfig {
            force: true,
            dry_run: true,
            ..Default::default()
        };
        let updated = PersistedConfig {
            no_keepalive: true,
            idle_gate_secs: 300,
            keepalive_interval_secs: 0,
        };
        g.apply_persisted(&updated);
        assert!(g.no_keepalive);
        assert_eq!(g.idle_gate_secs, 300);
        // keepalive interval must never drop to 0
        assert_eq!(g.keepalive_interval_secs, 1);
        // CLI-only fields remain untouched
        assert!(g.force);
        assert!(g.dry_run);

        let back = PersistedConfig::from_guard(&g);
        assert_eq!(
            back,
            PersistedConfig {
                no_keepalive: true,
                idle_gate_secs: 300,
                keepalive_interval_secs: 1,
            }
        );
    }
}
