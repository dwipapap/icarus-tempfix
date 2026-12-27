# icarus-tempfix

Cross-OS (Windows 10/11, Linux, macOS) headless user-session daemon fixing the **Press Play Icarus V2 NearLink** (`7768:6434`, FW `1.0.10`) sleep/standby polling-rate drop bug without modifying firmware or requiring root/admin.

> **Temporary workaround:** Once official firmware `>= 1.0.11` ships for both mouse and dongle, `icarus-tempfix` automatically enters passive mode and recommends uninstalling itself.

## How It Works

1. **Active keepalive (`06 05`, zero flash writes):** Sends a read-only status query every `6s` only while the mouse is online, the user is active (default idle gate: **3 minutes** / `180s`), and no web/app write is in progress. Prevents the firmware's `10s` `STANDBY` transition that drops 1000 Hz to 500 Hz.
2. **Edge-triggered auto-heal (`06 13 02`):** Only on genuine RF reconnect (`06 FA 02 00 00 01 01` / `C0 01`), OS resume from sleep, or startup — toggles `alt_rate -> saved_rate` (`1000->500->1000`, `500->250->500`) to restore the dongle's low-latency interval. Guarded by a **60s cooldown** and **10 heals/hour** cap to protect flash NV longevity.
3. **Passive coexistence:** Listens passively on Usage Page `0xFFB2`; any foreign read (`06 05/07/10/11/30`) resets the keepalive timer, and any foreign write (`06 12/13/31`) triggers a **30s full backoff** so `hub.pressplayid.com` (WebHID) and `NearLinkMouse.exe` are never disrupted.
4. **Firmware auto-gating:**
   - Mouse `<= 1.0.10`: keepalive enabled
   - Dongle `<= 1.0.10`: reconnect auto-heal enabled
   - Both `>= 1.0.11`: passive mode (`PASSIVE_FIXED`)

## Usage

### Windows (double-click or CLI)
- **Double-click `icarus-tempfix.exe`**: No black console window! Opens a native installer wizard to install to `%LOCALAPPDATA%\PressPlay\icarus-tempfix\` with `HKCU\...\Run` startup. Double-clicking again shows live status with a one-click Uninstall option.
- **CLI** (PowerShell / CMD):
  ```powershell
  .\icarus-tempfix.exe status
  .\icarus-tempfix.exe run --dry-run --verbose
  .\icarus-tempfix.exe install --idle-secs 180
  .\icarus-tempfix.exe uninstall
  ```

### Linux (systemd user + Wayland `ext-idle-notify-v1` / `logind`)
1. Install udev permissions (if not already present):
   ```bash
   sudo install -m 644 packaging/99-pressplay.rules /etc/udev/rules.d/99-pressplay.rules
   sudo udevadm control --reload-rules && sudo udevadm trigger
   ```
2. Check status / dry-run:
   ```bash
   ./icarus-tempfix status
   ./icarus-tempfix run --dry-run --verbose
   ```
3. Install as user service:
   ```bash
   ./icarus-tempfix install
   ./icarus-tempfix uninstall
   ```

### macOS (LaunchAgent + zero-TCC IOKit `HIDIdleTime`)
If downloaded from a browser without notarization, remove the quarantine attribute first:
```bash
xattr -d com.apple.quarantine ./icarus-tempfix
./icarus-tempfix status
./icarus-tempfix install
./icarus-tempfix uninstall
```

## CLI Flags

- `run --idle-secs 180` — Pause keepalive after user idle seconds (default: `180`)
- `run --keepalive-secs 6` — Keepalive interval (default: `6`)
- `run --no-keepalive` — Auto-heal only mode (0% extra mouse battery drain)
- `run --dry-run` — Never transmit `06 13 02`; log intended heal actions instead
- `run --force` — Bypass FW version gating
- `run --verbose` — Enable debug logging
- `status --json` — Print machine-readable status JSON
- `heal-once [--dry-run] [--force]` — Perform one guarded polling-rate toggle heal

## Safety & Notes

- Never sends firmware updates or factory resets.
- Never opens Interface 0 (mouse/keyboard input interface).
- Uses `hidapi`'s `macos-shared-device` feature so Chrome WebHID (`hub.pressplayid.com`) continues to work simultaneously.
- Unsigned v1 binaries are built transparently via GitHub Actions with `SHA256SUMS.txt` and are **not** packed with UPX.

## License

MIT — see [LICENSE](LICENSE).
