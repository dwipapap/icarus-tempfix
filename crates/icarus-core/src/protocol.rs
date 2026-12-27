use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

pub const VID: u16 = 0x7768;
pub const PID_DONGLE: u16 = 0x6434;
pub const PID_WIRED: u16 = 0x6D34;
pub const USAGE_PAGE: u16 = 0xFFB2;
pub const USAGE: u16 = 0x01;
pub const REPORT_ID: u8 = 0x06;
pub const REPORT_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareVersion {
    pub major: u8,
    pub minor: u8,
    pub patch: u8,
}

impl FirmwareVersion {
    /// Decodes wire format `(buf[9], buf[10])` where `buf[9]` is decimal patch
    /// and `buf[10]` packs BCD-style nibbles `(major << 4) | minor`.
    pub fn from_wire(patch: u8, maj_min: u8) -> Self {
        Self {
            major: maj_min >> 4,
            minor: maj_min & 0x0F,
            patch,
        }
    }

    pub fn is_known(self) -> bool {
        self.major >= 1
    }

    pub fn is_affected(self) -> bool {
        self.major == 1 && self.minor == 0 && self.patch <= 10
    }

    pub fn is_fixed(self) -> bool {
        (self.major, self.minor, self.patch) >= (1, 0, 11)
    }
}

impl Ord for FirmwareVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch))
    }
}

impl PartialOrd for FirmwareVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for FirmwareVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseStatus {
    pub pid: u16,
    pub fw: FirmwareVersion,
    pub mode: u8,
    pub online: bool,
    pub battery_pct: u8,
    pub charging: bool,
    pub saved_rate_idx: u8,
    pub light_sleep_s: u16,
    pub deep_sleep_s: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DongleFw {
    pub pid: u16,
    pub fw: FirmwareVersion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beacon {
    Connected,
    Disconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForeignTraffic {
    Read,
    Write,
    Beacon(Beacon),
    Ignore,
}

/// Builds the 64-byte read-only mouse status & config query (`06 05`).
pub fn build_query_mouse_status() -> [u8; REPORT_LEN] {
    let mut buf = [0u8; REPORT_LEN];
    buf[0] = REPORT_ID;
    buf[1] = 0x05;
    buf
}

/// Builds the 64-byte read-only dongle firmware query (`06 07`).
pub fn build_query_dongle_fw() -> [u8; REPORT_LEN] {
    let mut buf = [0u8; REPORT_LEN];
    buf[0] = REPORT_ID;
    buf[1] = 0x07;
    buf
}

/// Builds the 64-byte polling-rate setter (`06 13 02 00 00 02 <rate_idx>`).
/// Panics if `rate_idx > 3`.
pub fn build_set_polling_rate(rate_idx: u8) -> [u8; REPORT_LEN] {
    assert!(rate_idx <= 3, "invalid polling rate index: {rate_idx}");
    let mut buf = [0u8; REPORT_LEN];
    buf[0] = REPORT_ID;
    buf[1] = 0x13;
    buf[2] = 0x02;
    buf[3] = 0x00;
    buf[4] = 0x00;
    buf[5] = 0x02;
    buf[6] = rate_idx;
    buf
}

/// Converts wire polling rate index (`0..=3`) to Hz.
pub fn rate_idx_to_hz(rate_idx: u8) -> Option<u16> {
    match rate_idx {
        0 => Some(125),
        1 => Some(250),
        2 => Some(500),
        3 => Some(1000),
        _ => None,
    }
}

/// Chooses the safe alternate rate index for the `alt -> saved` reconnect heal toggle.
/// Never spikes a 500 Hz user up to 1000 Hz.
pub fn alt_rate_for(saved_rate: u8) -> u8 {
    if saved_rate == 2 {
        1
    } else {
        2
    }
}

/// Parses a `06 05` mouse status & config response.
pub fn parse_mouse_status(buf: &[u8]) -> Option<MouseStatus> {
    if buf.len() < 41 || buf[0] != REPORT_ID || buf[1] != 0x05 {
        return None;
    }
    Some(MouseStatus {
        pid: u16::from_le_bytes([buf[7], buf[8]]),
        fw: FirmwareVersion::from_wire(buf[9], buf[10]),
        mode: buf[11],
        online: buf[12] != 0,
        battery_pct: buf[13],
        charging: buf[14] != 0,
        saved_rate_idx: buf[30],
        light_sleep_s: u16::from_le_bytes([buf[37], buf[38]]),
        deep_sleep_s: u16::from_le_bytes([buf[39], buf[40]]),
    })
}

/// Parses a valid `06 07` dongle firmware response (`buf[5] == 0x01`).
pub fn parse_dongle_fw(buf: &[u8]) -> Option<DongleFw> {
    if buf.len() < 11 || buf[0] != REPORT_ID || buf[1] != 0x07 || buf[5] != 0x01 {
        return None;
    }
    Some(DongleFw {
        pid: u16::from_le_bytes([buf[7], buf[8]]),
        fw: FirmwareVersion::from_wire(buf[9], buf[10]),
    })
}

/// Parses link connect/disconnect beacons for both BS20 (`06 FA 02 00 00 01 <0|1>`)
/// and legacy (`C0 <01|xx>`) framing.
pub fn parse_beacon(buf: &[u8]) -> Option<Beacon> {
    if buf.len() >= 7
        && buf[0] == REPORT_ID
        && buf[1] == 0xFA
        && buf[2] == 0x02
        && buf[3] == 0x00
        && buf[4] == 0x00
        && buf[5] == 0x01
    {
        return match buf[6] {
            0 => Some(Beacon::Disconnected),
            1 => Some(Beacon::Connected),
            _ => None,
        };
    }

    if buf.len() >= 2 && buf[0] == 0xC0 {
        return if buf[1] == 0x01 {
            Some(Beacon::Connected)
        } else {
            Some(Beacon::Disconnected)
        };
    }

    None
}

/// Classifies an incoming report observed passively on `0xFFB2`.
pub fn classify_foreign_rx(buf: &[u8]) -> ForeignTraffic {
    if let Some(beacon) = parse_beacon(buf) {
        return ForeignTraffic::Beacon(beacon);
    }

    if buf.len() >= 2 && buf[0] == REPORT_ID {
        return match buf[1] {
            0x05 | 0x07 | 0x10 | 0x11 | 0x30 => ForeignTraffic::Read,
            0x12 | 0x13 | 0x31 => ForeignTraffic::Write,
            _ => ForeignTraffic::Ignore,
        };
    }

    ForeignTraffic::Ignore
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exact live RX dump from wired mouse /dev/hidraw1 (LIVE_AUDIT.md §4.1)
    const LIVE_MOUSE_06_05: [u8; 64] = [
        0x06, 0x05, 0x26, 0x00, 0x00, 0x01, 0x00, 0x34, 0x6d, 0x0a, 0x10, 0x04, 0x01, 0x64, 0x01,
        0x00, 0x05, 0x01, 0x0b, 0x00, 0x0f, 0x00, 0x27, 0x00, 0x3b, 0x00, 0x4f, 0x00, 0xef, 0x00,
        0x02, 0x0f, 0x00, 0x00, 0x05, 0x01, 0x02, 0x1e, 0x00, 0xb4, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ];

    // Exact live RX dump from wired mouse 06 07 (valid_flag == 0x02, must return None)
    const LIVE_MOUSE_06_07_INVALID: [u8; 64] = [
        0x06, 0x07, 0x01, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ];

    // Exact live RX dump from dongle /dev/hidraw6 06 05 (disconnected beacon)
    const LIVE_DONGLE_06_FA_DISCONNECTED: [u8; 64] = [
        0x06, 0xfa, 0x02, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ];

    // Exact live RX dump from dongle /dev/hidraw6 06 07 (valid_flag == 0x01, FW 1.0.10)
    const LIVE_DONGLE_06_07: [u8; 64] = [
        0x06, 0x07, 0x06, 0x00, 0x00, 0x01, 0x00, 0x34, 0x64, 0x0a, 0x10, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn tx_builders_match_wire_spec() {
        let q5 = build_query_mouse_status();
        assert_eq!(q5[0..3], [0x06, 0x05, 0x00]);
        assert!(q5[3..].iter().all(|&b| b == 0));

        let q7 = build_query_dongle_fw();
        assert_eq!(q7[0..3], [0x06, 0x07, 0x00]);
        assert!(q7[3..].iter().all(|&b| b == 0));

        let set_500 = build_set_polling_rate(2);
        assert_eq!(set_500[0..8], [0x06, 0x13, 0x02, 0x00, 0x00, 0x02, 0x02, 0x00]);
        assert!(set_500[8..].iter().all(|&b| b == 0));

        let set_1000 = build_set_polling_rate(3);
        assert_eq!(set_1000[6], 3);
    }

    #[test]
    #[should_panic]
    fn set_polling_rate_rejects_invalid_index() {
        let _ = build_set_polling_rate(4);
    }

    #[test]
    fn parses_live_mouse_status_dump() {
        let status = parse_mouse_status(&LIVE_MOUSE_06_05).expect("valid mouse status");
        assert_eq!(status.pid, PID_WIRED);
        assert_eq!(status.fw, FirmwareVersion { major: 1, minor: 0, patch: 10 });
        assert_eq!(status.fw.to_string(), "1.0.10");
        assert!(status.fw.is_affected());
        assert!(!status.fw.is_fixed());
        assert_eq!(status.mode, 4);
        assert!(status.online);
        assert_eq!(status.battery_pct, 100);
        assert!(status.charging);
        assert_eq!(status.saved_rate_idx, 2);
        assert_eq!(rate_idx_to_hz(status.saved_rate_idx), Some(500));
        assert_eq!(status.light_sleep_s, 30);
        assert_eq!(status.deep_sleep_s, 180);
    }

    #[test]
    fn parses_live_dongle_fw_dump_and_rejects_invalid_flag() {
        let dfw = parse_dongle_fw(&LIVE_DONGLE_06_07).expect("valid dongle fw");
        assert_eq!(dfw.pid, PID_DONGLE);
        assert_eq!(dfw.fw.to_string(), "1.0.10");
        assert!(dfw.fw.is_affected());
        assert!(parse_dongle_fw(&LIVE_MOUSE_06_07_INVALID).is_none());
    }

    #[test]
    fn firmware_version_ordering_and_gating() {
        let v1_0_10 = FirmwareVersion::from_wire(10, 0x10);
        let v1_0_11 = FirmwareVersion::from_wire(11, 0x10);
        let v1_1_0 = FirmwareVersion::from_wire(0, 0x11);
        let v2_0_0 = FirmwareVersion::from_wire(0, 0x20);
        let v0_3_10 = FirmwareVersion::from_wire(10, 0x03);

        assert!(v1_0_10 < v1_0_11);
        assert!(v1_0_11 < v1_1_0);
        assert!(v1_1_0 < v2_0_0);

        assert!(v1_0_10.is_affected());
        assert!(!v1_0_10.is_fixed());

        assert!(!v1_0_11.is_affected());
        assert!(v1_0_11.is_fixed());
        assert!(v1_1_0.is_fixed());
        assert!(v2_0_0.is_fixed());

        assert!(!v0_3_10.is_known());
        assert!(!v0_3_10.is_affected());
        assert!(!v0_3_10.is_fixed());
    }

    #[test]
    fn parses_bs20_and_legacy_beacons() {
        assert_eq!(
            parse_beacon(&LIVE_DONGLE_06_FA_DISCONNECTED),
            Some(Beacon::Disconnected)
        );
        let mut connected = LIVE_DONGLE_06_FA_DISCONNECTED;
        connected[6] = 0x01;
        assert_eq!(parse_beacon(&connected), Some(Beacon::Connected));

        assert_eq!(parse_beacon(&[0xC0, 0x01]), Some(Beacon::Connected));
        assert_eq!(parse_beacon(&[0xC0, 0x00]), Some(Beacon::Disconnected));
        assert_eq!(parse_beacon(&[0xC0, 0x02]), Some(Beacon::Disconnected));

        // DPI notification (buf[5] == 0x02) must NOT be treated as a link beacon.
        let mut dpi_notify = LIVE_DONGLE_06_FA_DISCONNECTED;
        dpi_notify[5] = 0x02;
        assert_eq!(parse_beacon(&dpi_notify), None);
    }

    #[test]
    fn classifies_foreign_rx_correctly() {
        assert_eq!(
            classify_foreign_rx(&LIVE_DONGLE_06_FA_DISCONNECTED),
            ForeignTraffic::Beacon(Beacon::Disconnected)
        );
        assert_eq!(classify_foreign_rx(&LIVE_MOUSE_06_05), ForeignTraffic::Read);
        assert_eq!(classify_foreign_rx(&[0x06, 0x07, 0x00]), ForeignTraffic::Read);
        assert_eq!(classify_foreign_rx(&[0x06, 0x10, 0x00]), ForeignTraffic::Read);
        assert_eq!(classify_foreign_rx(&[0x06, 0x11, 0x00]), ForeignTraffic::Read);
        assert_eq!(classify_foreign_rx(&[0x06, 0x30, 0x00]), ForeignTraffic::Read);
        assert_eq!(classify_foreign_rx(&[0x06, 0x12, 0x00]), ForeignTraffic::Write);
        assert_eq!(classify_foreign_rx(&[0x06, 0x13, 0x02]), ForeignTraffic::Write);
        assert_eq!(classify_foreign_rx(&[0x06, 0x31, 0x00]), ForeignTraffic::Write);
        assert_eq!(classify_foreign_rx(&[0x07, 0x01, 0x00]), ForeignTraffic::Ignore);
    }

    #[test]
    fn alt_rate_never_forces_500hz_up_to_1000hz() {
        assert_eq!(alt_rate_for(3), 2); // 1000 -> 500 -> 1000
        assert_eq!(alt_rate_for(2), 1); // 500 -> 250 -> 500
        assert_eq!(alt_rate_for(1), 2); // 250 -> 500 -> 250
        assert_eq!(alt_rate_for(0), 2); // 125 -> 500 -> 125
    }
}
