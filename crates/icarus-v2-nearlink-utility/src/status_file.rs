use crate::platform;
use icarus_core::StatusSnapshot;
use std::fs;
use std::path::PathBuf;

pub fn status_path() -> PathBuf {
    platform::runtime_dir().join("status.json")
}

pub fn write_status(snapshot: &StatusSnapshot) {
    let path = status_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if let Ok(json) = serde_json::to_string_pretty(snapshot) {
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

pub fn read_status() -> Option<StatusSnapshot> {
    let raw = fs::read_to_string(status_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn remove_status() {
    let _ = fs::remove_file(status_path());
}
