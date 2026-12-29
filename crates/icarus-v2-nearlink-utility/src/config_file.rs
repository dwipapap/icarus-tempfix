use crate::platform;
use icarus_core::PersistedConfig;
use std::fs;
use std::path::{Path, PathBuf};

pub fn config_path() -> PathBuf {
    platform::config_dir().join("config.json")
}

pub fn read_config() -> PersistedConfig {
    read_config_from(&config_path())
}

pub fn write_config(cfg: &PersistedConfig) -> Result<(), String> {
    write_config_to(&config_path(), cfg)
}

pub fn remove_config() {
    let path = config_path();
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(path.with_extension("json.tmp"));
}

fn read_config_from(path: &Path) -> PersistedConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return PersistedConfig::default();
    };
    let mut cfg: PersistedConfig = serde_json::from_str(&raw).unwrap_or_default();
    cfg.keepalive_interval_secs = cfg.keepalive_interval_secs.max(1);
    cfg
}

fn write_config_to(path: &Path, cfg: &PersistedConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create config dir {}: {e}", parent.display()))?;
    }
    let normalized = PersistedConfig {
        keepalive_interval_secs: cfg.keepalive_interval_secs.max(1),
        ..cfg.clone()
    };
    let json = serde_json::to_string_pretty(&normalized)
        .map_err(|e| format!("failed to serialize config.json: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json)
        .map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path)
        .map_err(|e| format!("failed to atomically replace {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_config_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir()
            .join(format!("icarus-v2-nearlink-utility-cfg-test-{tag}-{}-{nanos}", std::process::id()))
            .join("config.json")
    }

    #[test]
    fn atomic_write_read_and_partial_defaults() {
        let path = temp_config_path("roundtrip");
        let cfg = PersistedConfig {
            no_keepalive: true,
            idle_gate_secs: 600,
            keepalive_interval_secs: 10,
        };
        write_config_to(&path, &cfg).expect("write should succeed");
        assert!(!path.with_extension("json.tmp").exists());
        assert_eq!(read_config_from(&path), cfg);

        // Partial JSON fills missing fields with defaults and clamps 0 keepalive to 1
        fs::write(&path, r#"{"no_keepalive": true, "keepalive_interval_secs": 0}"#)
            .expect("write partial");
        assert_eq!(
            read_config_from(&path),
            PersistedConfig {
                no_keepalive: true,
                idle_gate_secs: 180,
                keepalive_interval_secs: 1,
            }
        );

        // Malformed JSON falls back to defaults
        fs::write(&path, "{not valid json").expect("write bad json");
        assert_eq!(read_config_from(&path), PersistedConfig::default());

        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }
}
