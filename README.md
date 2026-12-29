# Press Play — Icarus V2 NearLink Utility

Official cross-OS (Windows 10/11, Linux, macOS) user-session utility fixing the **Press Play Icarus V2 NearLink** (`7768:6434`, FW `1.0.10`) sleep/standby polling-rate drop issue without modifying firmware or requiring root/admin.

> **Temporary workaround:** Once official firmware is updated or provided, the utility automatically enters passive mode and recommends uninstalling itself.

## How It Works

1. **Active stability check (`06 05`, zero flash writes):** Sends a read-only status query every `6s` only while the mouse is online, the user is active (default idle gate: **3 minutes** / `180s`), and no web/app write is in progress. Prevents the firmware's `10s` `STANDBY` transition that drops 1000 Hz to 500 Hz.
2. **Edge-triggered recovery (`06 13 02`):** Only on genuine RF reconnect (`06 FA 02 00 00 01 01` / `C0 01`), OS resume from sleep, or startup — toggles `alt_rate -> saved_rate` (`1000->500->1000`, `500->250->500`) to restore the dongle's low-latency interval. Guarded by a **60s cooldown** and **10 fixes/hour** cap to protect flash NV longevity.
3. **Passive coexistence:** Listens passively on Usage Page `0xFFB2`; any foreign read (`06 05/07/10/11/30`) resets the timer, and any foreign write (`06 12/13/31`) triggers a **30s full backoff** so `hub.pressplayid.com` (WebHID) and `NearLinkMouse.exe` are never disrupted.
4. **Firmware auto-gating:**
   - Mouse `<= 1.0.10`: active stability check enabled
   - Dongle `<= 1.0.10`: reconnect polling-rate fix enabled
   - Both `>= 1.0.11`: passive mode (`PASSIVE_FIXED`)

## Usage

### Windows (Settings Window or CLI)
- **Double-click `icarus-v2-nearlink-utility.exe`**: No black console window! Opens the native **Press Play — Icarus V2 NearLink Utility** settings window (Bahasa Indonesia Formal, DPI-aware, single-instance):
  - Live device status (service, dongle FW, mouse connection/battery/polling rate) refreshed every 2 seconds
  - Choose performance mode (**Standar** or **Hemat Baterai**), idle timeout (`1 / 3 / 5 / 10 / 15` minutes), and Windows startup toggle
  - One-click **Pasang & Aktifkan**, **Simpan Pengaturan**, **Fix Sekarang**, and **Hapus Instalasi**
- **CLI** (PowerShell / CMD):
  ```powershell
  .\icarus-v2-nearlink-utility.exe status
  .\icarus-v2-nearlink-utility.exe fix-now
  .\icarus-v2-nearlink-utility.exe run --dry-run --verbose
  .\icarus-v2-nearlink-utility.exe install --idle-secs 180
  .\icarus-v2-nearlink-utility.exe uninstall
  ```

### Linux (systemd user + Wayland `ext-idle-notify-v1` / `logind`)
1. Install udev permissions (if not already present):
   ```bash
   sudo install -m 644 packaging/99-pressplay.rules /etc/udev/rules.d/99-pressplay.rules
   sudo udevadm control --reload-rules && sudo udevadm trigger
   ```
2. Check status / dry-run:
   ```bash
   ./icarus-v2-nearlink-utility status
   ./icarus-v2-nearlink-utility run --dry-run --verbose
   ```
3. Install as user service:
   ```bash
   ./icarus-v2-nearlink-utility install
   ./icarus-v2-nearlink-utility uninstall
   ```

### macOS (LaunchAgent + zero-TCC IOKit `HIDIdleTime`)
If downloaded from a browser without notarization, remove the quarantine attribute first:
```bash
xattr -d com.apple.quarantine ./icarus-v2-nearlink-utility
./icarus-v2-nearlink-utility status
./icarus-v2-nearlink-utility install
./icarus-v2-nearlink-utility uninstall
```

## Configuration (`config.json`)

User settings are persisted in `config.json` (atomically written). Explicit CLI flags passed to `run` always take precedence over `config.json`, which in turn overrides built-in defaults.

- **Windows:** `%LOCALAPPDATA%\PressPlay\icarus-v2-nearlink-utility\config.json`
- **Linux:** `$XDG_CONFIG_HOME/icarus-v2-nearlink-utility/config.json` (fallback `~/.config/icarus-v2-nearlink-utility/config.json`)
- **macOS:** `~/Library/Application Support/PressPlay/icarus-v2-nearlink-utility/config.json`

```json
{
  "no_keepalive": false,
  "idle_gate_secs": 180,
  "keepalive_interval_secs": 6
}
```

On Windows, the `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\PressPlayIcarusV2NearLinkUtility` startup entry stays flag-free (`"<exe>" run`), reading settings from `config.json` and reloading live when updated from the Settings window.

## CLI Commands & Flags

- `run` — Run the background polling-rate stability service
  - `--idle-secs <N>` — Pause active polling after user idle seconds (default: `180`)
  - `--keepalive-secs <N>` — Active check interval in seconds (default: `6`)
  - `--no-keepalive` — Battery-saver mode (restore polling rate after sleep only)
  - `--dry-run` — Never transmit write commands; log intended fixes instead
  - `--force` — Bypass firmware version gating
  - `--verbose` — Enable debug logging
- `status [--json]` — Show live service and device status
- `fix-now [--dry-run] [--force]` — Perform one guarded polling-rate fix (`heal-once` kept as a backwards-compatible alias)
- `install [--no-keepalive] [--idle-secs <N>]` — Install user-session autostart and persist `config.json`
- `uninstall` — Stop service and remove autostart, `config.json`, runtime files, and installed binary

## Safety & Notes

- Never sends firmware updates or factory resets.
- Never opens Interface 0 (mouse/keyboard input interface).
- Uses `hidapi`'s `macos-shared-device` feature so Chrome WebHID (`hub.pressplayid.com`) continues to work simultaneously.
- Unsigned v1 binaries are built transparently via GitHub Actions with `SHA256SUMS.txt` and are **not** packed with UPX.

## License

MIT — see [LICENSE](LICENSE).
