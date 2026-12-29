use hidapi::{DeviceInfo, HidApi, HidDevice, HidError};
use icarus_core::{PID_DONGLE, REPORT_ID, REPORT_LEN, USAGE, USAGE_PAGE, VID};
use std::ffi::CStr;

/// Vendor-defined TLC signature for Interface 1 (`0xFFB2`, Usage `0x01`, Report ID `0x06`).
#[cfg(target_os = "linux")]
const RDESC_TLC_FFB2: &[u8] = &[0x06, 0xB2, 0xFF, 0x09, 0x01];
#[cfg(target_os = "linux")]
const RDESC_RID_06: &[u8] = &[0x85, 0x06];

pub type Report = [u8; REPORT_LEN];
pub type TransceiveOutcome = (Option<Report>, Vec<Report>);

#[derive(Debug)]
pub struct DongleHandle {
    device: HidDevice,
    pub path: String,
    pub product: String,
}

impl DongleHandle {
    /// Opens the NearLink dongle (`7768:6434`) on Usage Page `0xFFB2`, Usage `0x01`.
    pub fn open(api: &mut HidApi) -> Result<Option<Self>, String> {
        api.refresh_devices()
            .map_err(|e| format!("HID enumerate failed: {e}"))?;

        let candidate = select_dongle_info(api.device_list());
        let Some(info) = candidate else {
            return Ok(None);
        };

        let path_cstr = info.path();
        let path_str = path_cstr.to_string_lossy().into_owned();
        let product = info
            .product_string()
            .unwrap_or("ICARUS-v2-NL")
            .to_string();

        match api.open_path(path_cstr) {
            Ok(device) => Ok(Some(Self {
                device,
                path: path_str,
                product,
            })),
            Err(e) => Err(format_open_error(&path_str, &e)),
        }
    }

    /// Writes an exact 64-byte Report ID `0x06` command.
    pub fn write_report(&self, report: &[u8; REPORT_LEN]) -> Result<(), String> {
        debug_assert_eq!(report[0], REPORT_ID);
        let written = self
            .device
            .write(report)
            .map_err(|e| format!("HID write failed: {e}"))?;
        if written == 0 {
            return Err("HID write returned 0 bytes".to_string());
        }
        Ok(())
    }

    /// Reads up to `REPORT_LEN` bytes, returning `Ok(Some(buf))` ONLY for Report ID `0x06`.
    /// Report ID `0x07` multiplexed on shared Linux `hidraw` nodes is silently ignored.
    pub fn read_report_timeout(
        &self,
        timeout_ms: i32,
    ) -> Result<Option<[u8; REPORT_LEN]>, String> {
        let mut buf = [0u8; REPORT_LEN];
        let n = self
            .device
            .read_timeout(&mut buf, timeout_ms)
            .map_err(|e| format!("HID read failed: {e}"))?;
        if n == 0 || buf[0] != REPORT_ID {
            return Ok(None);
        }
        Ok(Some(buf))
    }

    /// Drains any stale queued reports without blocking.
    pub fn drain_pending(&self) -> Vec<[u8; REPORT_LEN]> {
        let mut out = Vec::new();
        for _ in 0..8 {
            match self.read_report_timeout(0) {
                Ok(Some(buf)) => out.push(buf),
                Ok(None) | Err(_) => break,
            }
        }
        out
    }

    /// Sends a 64-byte Report ID `0x06` query and waits for a matching response.
    /// Any unrelated packets received while waiting are returned in `side_packets`
    /// so the caller can feed them through passive RX snooping.
    pub fn transceive(
        &self,
        tx: &Report,
        timeout_ms: u64,
        matcher: impl Fn(&Report) -> bool,
    ) -> Result<TransceiveOutcome, String> {
        self.write_report(tx)?;

        let start = std::time::Instant::now();
        let mut side_packets = Vec::new();
        while start.elapsed().as_millis() < u128::from(timeout_ms) {
            let remaining = (timeout_ms as i32)
                .saturating_sub(start.elapsed().as_millis() as i32)
                .clamp(1, 50);
            if let Some(rx) = self.read_report_timeout(remaining)? {
                if matcher(&rx) {
                    return Ok((Some(rx), side_packets));
                }
                side_packets.push(rx);
            }
        }
        Ok((None, side_packets))
    }
}

fn select_dongle_info<'a>(devices: impl Iterator<Item = &'a DeviceInfo>) -> Option<&'a DeviceInfo> {
    #[allow(unused_mut)]
    let mut fallback: Option<&'a DeviceInfo> = None;

    for info in devices {
        if info.vendor_id() != VID || info.product_id() != PID_DONGLE {
            continue;
        }
        if info.interface_number() == 0 {
            // Never open Interface 0 (Mouse/Keyboard/Consumer/System).
            continue;
        }
        if info.usage_page() == USAGE_PAGE && info.usage() == USAGE {
            return Some(info);
        }

        #[cfg(target_os = "linux")]
        if info.interface_number() == 1 && verify_linux_sysfs_rdesc(info.path()) {
            fallback = Some(info);
        }
    }

    fallback
}

#[cfg(target_os = "linux")]
fn verify_linux_sysfs_rdesc(path: &CStr) -> bool {
    let path_str = path.to_string_lossy();
    let Some(name) = path_str.rsplit('/').next() else {
        return false;
    };
    let rdesc_path = format!("/sys/class/hidraw/{name}/device/report_descriptor");
    let Ok(bytes) = std::fs::read(rdesc_path) else {
        return false;
    };
    bytes.windows(RDESC_TLC_FFB2.len()).any(|w| w == RDESC_TLC_FFB2)
        && bytes.windows(RDESC_RID_06.len()).any(|w| w == RDESC_RID_06)
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
fn verify_linux_sysfs_rdesc(_path: &CStr) -> bool {
    false
}

fn format_open_error(path: &str, err: &HidError) -> String {
    #[cfg(target_os = "linux")]
    {
        format!(
            "Failed to open {path}: {err}. Check udev rules (install packaging/99-pressplay.rules to /etc/udev/rules.d/ and reload udev)."
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        format!("Failed to open {path}: {err}")
    }
}

/// Checks whether the dongle is present in HID enumeration without failing on open permissions.
#[cfg(target_os = "linux")]
pub fn check_linux_hidraw_permissions() -> Option<String> {
    let api = HidApi::new().ok()?;
    for info in api.device_list() {
        if info.vendor_id() == VID && info.product_id() == PID_DONGLE && info.interface_number() == 1 {
            let p = info.path().to_string_lossy().into_owned();
            if let Err(e) = std::fs::OpenOptions::new().read(true).write(true).open(&p) {
                return Some(format!(
                    "Permission check failed on {p} ({e}). Install udev rules:\n  sudo install -m 644 packaging/99-pressplay.rules /etc/udev/rules.d/99-pressplay.rules && sudo udevadm control --reload-rules && sudo udevadm trigger"
                ));
            }
            return None;
        }
    }
    None
}
