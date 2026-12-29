pub mod config;
pub mod protocol;
pub mod state_machine;

pub use config::{GuardConfig, PersistedConfig};
pub use protocol::{
    alt_rate_for, build_query_dongle_fw, build_query_mouse_status, build_set_polling_rate,
    classify_foreign_rx, parse_beacon, parse_dongle_fw, parse_mouse_status, rate_idx_to_hz,
    Beacon, DongleFw, FirmwareVersion, ForeignTraffic, MouseStatus, PID_DONGLE, PID_WIRED,
    REPORT_ID, REPORT_LEN, USAGE, USAGE_PAGE, VID,
};
pub use state_machine::{Action, GuardMode, GuardStateMachine, LogLevel, StatusSnapshot};
