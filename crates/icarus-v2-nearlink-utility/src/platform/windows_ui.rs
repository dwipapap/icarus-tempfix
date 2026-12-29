use crate::config_file;
use crate::platform::windows;
use crate::{probe_dongle_readonly, run_fix_now_direct, status_file, FixNowOutcome, ProbeResult};
use icarus_core::{PersistedConfig, StatusSnapshot};
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontIndirectW, DeleteObject, GetSysColor, GetSysColorBrush, InvalidateRect, SetBkMode,
    SetTextColor, COLOR_BTNFACE, COLOR_GRAYTEXT, HDC, HFONT, HGDIOBJ, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, BST_CHECKED, BST_UNCHECKED, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX,
};
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, GetSystemMetricsForDpi, SystemParametersInfoForDpi,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, IsDialogMessageW, KillTimer, LoadCursorW, LoadImageW,
    MessageBoxW, MoveWindow, PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
    BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON, BS_DEFPUSHBUTTON,
    BS_GROUPBOX, BS_PUSHBUTTON, CBS_DROPDOWNLIST, CBS_HASSTRINGS, CB_ADDSTRING, CB_GETCURSEL,
    CB_SETCURSEL, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HICON, HMENU, ICON_BIG,
    ICON_SMALL, IDCANCEL, IDC_ARROW, IDOK, IDYES, IMAGE_ICON, LR_SHARED, MB_DEFBUTTON2,
    MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_YESNO, MSG, NONCLIENTMETRICSW,
    SM_CXICON, SM_CXSCREEN, SM_CXSMICON, SM_CYICON, SM_CYSCREEN, SM_CYSMICON,
    SPI_GETNONCLIENTMETRICS, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOW, WM_CLOSE,
    WM_COMMAND, WM_CREATE, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_NCCREATE,
    WM_NCDESTROY, WM_SETFONT, WM_SETICON, WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_GROUP,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VSCROLL,
};

const WINDOW_CLASS: &str = "PressPlayIcarusV2NearLinkUtilityWindow";
const WINDOW_TITLE: &str = "Press Play — Icarus V2 NearLink Utility";
const WINDOW_STYLE: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;

const CLIENT_W: i32 = 500;
const CLIENT_H: i32 = 446;

const TIMER_REFRESH_ID: usize = 1;
const TIMER_REFRESH_MS: u32 = 2000;

const ID_OK: u16 = IDOK as u16;
const ID_CANCEL: u16 = IDCANCEL as u16;

const ID_RADIO_STANDARD: u16 = 101;
const ID_RADIO_BATTERY: u16 = 102;
const ID_COMBO_IDLE: u16 = 103;
const ID_CHECK_AUTOSTART: u16 = 104;
const ID_BTN_INSTALL: u16 = 201;
const ID_BTN_SAVE: u16 = 202;
const ID_BTN_FIX: u16 = 203;
const ID_BTN_UNINSTALL: u16 = 204;
const ID_BTN_CLOSE: u16 = 205;

const IDLE_PRESETS: &[(u64, &str)] = &[
    (60, "1 menit"),
    (180, "3 menit (Default)"),
    (300, "5 menit"),
    (600, "10 menit"),
    (900, "15 menit"),
];

struct StatusDisplay {
    service: String,
    dongle: String,
    mouse: String,
    description: String,
}

struct UiState {
    installed: bool,
    keepalive_interval_secs: u64,
    idle_options: Vec<(u64, String)>,
    dpi: u32,
    font: HFONT,
    last_status: Option<StatusDisplay>,
    initial_probe: Option<ProbeResult>,

    grp_status: HWND,
    lbl_svc_key: HWND,
    lbl_svc_val: HWND,
    lbl_dgl_key: HWND,
    lbl_dgl_val: HWND,
    lbl_mse_key: HWND,
    lbl_mse_val: HWND,
    lbl_status_desc: HWND,

    grp_settings: HWND,
    lbl_mode: HWND,
    rad_standard: HWND,
    lbl_std_desc: HWND,
    rad_battery: HWND,
    lbl_eco_desc: HWND,
    lbl_idle: HWND,
    cmb_idle: HWND,
    chk_autostart: HWND,

    btn_install: HWND,
    btn_save: HWND,
    btn_fix: HWND,
    btn_uninstall: HWND,
    btn_close: HWND,
}

impl UiState {
    fn new(cfg: &PersistedConfig, installed: bool, initial_probe: Option<ProbeResult>) -> Self {
        let mut idle_options: Vec<(u64, String)> = IDLE_PRESETS
            .iter()
            .map(|&(secs, label)| (secs, label.to_string()))
            .collect();
        if !idle_options.iter().any(|(secs, _)| *secs == cfg.idle_gate_secs) {
            idle_options.push((
                cfg.idle_gate_secs,
                format!("{} detik (Kustom)", cfg.idle_gate_secs),
            ));
        }

        Self {
            installed,
            keepalive_interval_secs: cfg.keepalive_interval_secs.max(1),
            idle_options,
            dpi: 96,
            font: null_mut(),
            last_status: None,
            initial_probe,
            grp_status: null_mut(),
            lbl_svc_key: null_mut(),
            lbl_svc_val: null_mut(),
            lbl_dgl_key: null_mut(),
            lbl_dgl_val: null_mut(),
            lbl_mse_key: null_mut(),
            lbl_mse_val: null_mut(),
            lbl_status_desc: null_mut(),
            grp_settings: null_mut(),
            lbl_mode: null_mut(),
            rad_standard: null_mut(),
            lbl_std_desc: null_mut(),
            rad_battery: null_mut(),
            lbl_eco_desc: null_mut(),
            lbl_idle: null_mut(),
            cmb_idle: null_mut(),
            chk_autostart: null_mut(),
            btn_install: null_mut(),
            btn_save: null_mut(),
            btn_fix: null_mut(),
            btn_uninstall: null_mut(),
            btn_close: null_mut(),
        }
    }

    fn all_controls(&self) -> [HWND; 22] {
        [
            self.grp_status,
            self.lbl_svc_key,
            self.lbl_svc_val,
            self.lbl_dgl_key,
            self.lbl_dgl_val,
            self.lbl_mse_key,
            self.lbl_mse_val,
            self.lbl_status_desc,
            self.grp_settings,
            self.lbl_mode,
            self.rad_standard,
            self.lbl_std_desc,
            self.rad_battery,
            self.lbl_eco_desc,
            self.lbl_idle,
            self.cmb_idle,
            self.chk_autostart,
            self.btn_install,
            self.btn_save,
            self.btn_fix,
            self.btn_uninstall,
            self.btn_close,
        ]
    }
}

fn scale(px: i32, dpi: u32) -> i32 {
    (px * dpi as i32 + 48) / 96
}

fn wide(s: &str) -> Vec<u16> {
    windows::to_wide(s)
}

unsafe fn set_text_if_changed(ctrl: HWND, current: &mut String, next: String) {
    if *current != next {
        let text = wide(&next);
        SetWindowTextW(ctrl, text.as_ptr());
        *current = next;
    }
}

unsafe fn create_ui_font(dpi: u32) -> HFONT {
    let mut ncm: NONCLIENTMETRICSW = std::mem::zeroed();
    ncm.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
    let ok = SystemParametersInfoForDpi(
        SPI_GETNONCLIENTMETRICS,
        ncm.cbSize,
        &mut ncm as *mut _ as *mut c_void,
        0,
        dpi,
    );
    if ok != 0 {
        let font = CreateFontIndirectW(&ncm.lfMessageFont);
        if !font.is_null() {
            return font;
        }
    }
    null_mut()
}

unsafe fn create_child(
    hinst: HINSTANCE,
    parent: HWND,
    class: &str,
    text: &str,
    style: u32,
    id: u16,
) -> HWND {
    let class_w = wide(class);
    let text_w = wide(text);
    CreateWindowExW(
        0,
        class_w.as_ptr(),
        text_w.as_ptr(),
        WS_CHILD | style,
        0,
        0,
        0,
        0,
        parent,
        id as usize as HMENU,
        hinst,
        null(),
    )
}

unsafe fn apply_font(state: &UiState) {
    if state.font.is_null() {
        return;
    }
    for ctrl in state.all_controls() {
        if !ctrl.is_null() {
            SendMessageW(ctrl, WM_SETFONT, state.font as WPARAM, 1);
        }
    }
}

unsafe fn mv(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, dpi: u32) {
    MoveWindow(
        hwnd,
        scale(x, dpi),
        scale(y, dpi),
        scale(w, dpi),
        scale(h, dpi),
        1,
    );
}

unsafe fn apply_layout(state: &UiState, dpi: u32) {
    // GroupBox 1: Status Perangkat
    mv(state.grp_status, 16, 14, 468, 132, dpi);
    mv(state.lbl_svc_key, 30, 38, 72, 18, dpi);
    mv(state.lbl_svc_val, 104, 38, 366, 18, dpi);
    mv(state.lbl_dgl_key, 30, 58, 72, 18, dpi);
    mv(state.lbl_dgl_val, 104, 58, 366, 18, dpi);
    mv(state.lbl_mse_key, 30, 78, 72, 18, dpi);
    mv(state.lbl_mse_val, 104, 78, 366, 18, dpi);
    mv(state.lbl_status_desc, 30, 102, 440, 36, dpi);

    // GroupBox 2: Pengaturan
    mv(state.grp_settings, 16, 158, 468, 228, dpi);
    mv(state.lbl_mode, 30, 182, 440, 18, dpi);
    mv(state.rad_standard, 30, 204, 440, 20, dpi);
    mv(state.lbl_std_desc, 50, 224, 420, 34, dpi);
    mv(state.rad_battery, 30, 262, 440, 20, dpi);
    mv(state.lbl_eco_desc, 50, 282, 420, 34, dpi);
    mv(state.lbl_idle, 30, 322, 172, 20, dpi);
    // ComboBox height controls the drop-down list height in Win32.
    mv(state.cmb_idle, 206, 319, 172, 220, dpi);
    mv(state.chk_autostart, 30, 352, 440, 22, dpi);

    // Bottom button row
    if state.installed {
        mv(state.btn_save, 16, 400, 146, 30, dpi);
        mv(state.btn_fix, 170, 400, 102, 30, dpi);
        mv(state.btn_uninstall, 280, 400, 114, 30, dpi);
        mv(state.btn_close, 402, 400, 82, 30, dpi);
    } else {
        mv(state.btn_install, 244, 400, 148, 30, dpi);
        mv(state.btn_close, 400, 400, 84, 30, dpi);
    }
}

unsafe fn sync_button_visibility(state: &UiState) {
    if state.installed {
        ShowWindow(state.btn_install, SW_HIDE);
        EnableWindow(state.btn_install, 0);
        ShowWindow(state.btn_save, SW_SHOW);
        EnableWindow(state.btn_save, 1);
        ShowWindow(state.btn_fix, SW_SHOW);
        EnableWindow(state.btn_fix, 1);
        ShowWindow(state.btn_uninstall, SW_SHOW);
        EnableWindow(state.btn_uninstall, 1);
    } else {
        ShowWindow(state.btn_save, SW_HIDE);
        EnableWindow(state.btn_save, 0);
        ShowWindow(state.btn_fix, SW_HIDE);
        EnableWindow(state.btn_fix, 0);
        ShowWindow(state.btn_uninstall, SW_HIDE);
        EnableWindow(state.btn_uninstall, 0);
        ShowWindow(state.btn_install, SW_SHOW);
        EnableWindow(state.btn_install, 1);
    }
}

unsafe fn update_idle_combo_enabled(state: &UiState) {
    let std_selected = SendMessageW(state.rad_standard, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
    EnableWindow(state.cmb_idle, i32::from(std_selected));
    EnableWindow(state.lbl_idle, i32::from(std_selected));
}

unsafe fn read_form_config(state: &UiState) -> (PersistedConfig, bool) {
    let battery_mode = SendMessageW(state.rad_battery, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
    let sel = SendMessageW(state.cmb_idle, CB_GETCURSEL, 0, 0);
    let idle_gate_secs = if sel >= 0 {
        state
            .idle_options
            .get(sel as usize)
            .map(|(s, _)| *s)
            .unwrap_or(180)
    } else {
        180
    };
    let autostart = SendMessageW(state.chk_autostart, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
    let cfg = PersistedConfig {
        no_keepalive: battery_mode,
        idle_gate_secs,
        keepalive_interval_secs: state.keepalive_interval_secs.max(1),
    };
    (cfg, autostart)
}

fn format_mouse_line(
    online: bool,
    battery_pct: Option<u8>,
    charging: Option<bool>,
    rate_hz: Option<u16>,
) -> String {
    if !online {
        return "Tidak terhubung atau sedang tidur".to_string();
    }
    let mut parts = vec!["Terhubung".to_string()];
    if let Some(batt) = battery_pct {
        if charging.unwrap_or(false) {
            parts.push(format!("{batt}% (Mengisi daya)"));
        } else {
            parts.push(format!("{batt}%"));
        }
    }
    if let Some(hz) = rate_hz {
        parts.push(format!("{hz} Hz"));
    }
    parts.join(" • ")
}

fn describe_state(state: &str) -> &'static str {
    match state {
        "ACTIVE" => "Polling rate sedang dijaga stabil selama perangkat digunakan.",
        "IDLE_PAUSED" => {
            "Mode siaga aktif — pemantauan ringan dijeda sementara saat tidak digunakan."
        }
        "AUTO_HEAL_ONLY" => {
            "Mode hemat baterai aktif — polling rate dipulihkan otomatis setelah perangkat bangun."
        }
        "WRITE_BACKOFF" => {
            "Menunggu sebentar selagi aplikasi konfigurasi perangkat sedang digunakan."
        }
        "MOUSE_OFFLINE" => "Menunggu mouse aktif kembali atau keluar dari mode tidur.",
        "WAITING_FOR_DONGLE" => "Silakan hubungkan dongle NearLink ke komputer Anda.",
        "PASSIVE_FIXED" => {
            "Firmware perangkat Anda sudah menyertakan perbaikan resmi. Utilitas ini dapat dihapus."
        }
        "PASSIVE_UNKNOWN_FW" => {
            "Versi firmware tidak dikenali. Tidak ada perubahan otomatis yang dilakukan."
        }
        "STOPPED" => "Layanan belum aktif.",
        _ => "Layanan berjalan normal.",
    }
}

fn build_status_from_snapshot(snap: &StatusSnapshot, running: bool) -> StatusDisplay {
    let service = if running { "Aktif" } else { "Tidak Aktif" }.to_string();
    let dongle = if snap.dongle_connected {
        match snap.dongle_fw.as_deref() {
            Some(fw) => format!("Terhubung (FW {fw})"),
            None => "Terhubung".to_string(),
        }
    } else {
        "Tidak terdeteksi".to_string()
    };
    let mouse = format_mouse_line(
        snap.mouse_online,
        snap.battery_pct,
        snap.charging,
        snap.saved_rate_hz,
    );
    let description = if running {
        describe_state(&snap.state)
    } else {
        describe_state("STOPPED")
    }
    .to_string();
    StatusDisplay {
        service,
        dongle,
        mouse,
        description,
    }
}

fn build_status_from_probe(probe: &ProbeResult) -> StatusDisplay {
    let dongle = if probe.dongle_present {
        match probe.dongle_fw.as_deref() {
            Some(fw) => format!("Terhubung (FW {fw})"),
            None => "Terhubung".to_string(),
        }
    } else {
        "Tidak terdeteksi".to_string()
    };
    let mouse = format_mouse_line(
        probe.mouse_online,
        probe.battery_pct,
        probe.charging,
        probe.saved_rate_hz,
    );
    let description = if !probe.dongle_present {
        describe_state("WAITING_FOR_DONGLE")
    } else {
        describe_state("STOPPED")
    }
    .to_string();
    StatusDisplay {
        service: "Tidak Aktif".to_string(),
        dongle,
        mouse,
        description,
    }
}

unsafe fn refresh_status_ui(state: &mut UiState) {
    let running = windows::is_daemon_running();
    let next = if running {
        state.initial_probe = None;
        if let Some(snap) = status_file::read_status() {
            build_status_from_snapshot(&snap, true)
        } else {
            StatusDisplay {
                service: "Aktif".to_string(),
                dongle: "Memeriksa perangkat...".to_string(),
                mouse: "Menunggu data perangkat...".to_string(),
                description: "Layanan sedang memulai pemeriksaan perangkat.".to_string(),
            }
        }
    } else if let Some(probe) = &state.initial_probe {
        build_status_from_probe(probe)
    } else if let Some(snap) = status_file::read_status() {
        build_status_from_snapshot(&snap, false)
    } else {
        StatusDisplay {
            service: "Tidak Aktif".to_string(),
            dongle: "Tidak terdeteksi".to_string(),
            mouse: "Tidak terhubung atau sedang tidur".to_string(),
            description: describe_state("STOPPED").to_string(),
        }
    };

    if let Some(prev) = &mut state.last_status {
        set_text_if_changed(state.lbl_svc_val, &mut prev.service, next.service);
        set_text_if_changed(state.lbl_dgl_val, &mut prev.dongle, next.dongle);
        set_text_if_changed(state.lbl_mse_val, &mut prev.mouse, next.mouse);
        set_text_if_changed(state.lbl_status_desc, &mut prev.description, next.description);
    } else {
        SetWindowTextW(state.lbl_svc_val, wide(&next.service).as_ptr());
        SetWindowTextW(state.lbl_dgl_val, wide(&next.dongle).as_ptr());
        SetWindowTextW(state.lbl_mse_val, wide(&next.mouse).as_ptr());
        SetWindowTextW(state.lbl_status_desc, wide(&next.description).as_ptr());
        state.last_status = Some(next);
    }
}

unsafe fn show_msg(hwnd: HWND, text: &str, flags: u32) -> i32 {
    let title = wide(WINDOW_TITLE);
    let body = wide(text);
    MessageBoxW(hwnd, body.as_ptr(), title.as_ptr(), flags)
}

unsafe fn handle_install(hwnd: HWND, cell: &RefCell<UiState>) {
    let (cfg, autostart) = {
        let Ok(st) = cell.try_borrow() else { return };
        read_form_config(&st)
    };
    let result = windows::ensure_installed_and_running(autostart, &cfg);
    match result {
        Ok(()) => {
            let save_btn = {
                let Ok(mut st) = cell.try_borrow_mut() else {
                    return;
                };
                st.installed = true;
                st.initial_probe = None;
                sync_button_visibility(&st);
                apply_layout(&st, st.dpi);
                InvalidateRect(hwnd, null(), 1);
                refresh_status_ui(&mut st);
                st.btn_save
            };
            SetFocus(save_btn);
            let _ = show_msg(
                hwnd,
                "Utilitas berhasil dipasang dan telah aktif. Anda dapat membuka kembali aplikasi ini kapan saja untuk mengubah pengaturan atau menghapus instalasi.",
                MB_OK | MB_ICONINFORMATION,
            );
        }
        Err(err) => {
            let _ = show_msg(
                hwnd,
                &format!("Gagal memasang utilitas:\n{err}"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

unsafe fn handle_save(hwnd: HWND, cell: &RefCell<UiState>) {
    let (cfg, autostart) = {
        let Ok(st) = cell.try_borrow() else { return };
        read_form_config(&st)
    };
    match windows::ensure_installed_and_running(autostart, &cfg) {
        Ok(()) => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.installed = true;
                refresh_status_ui(&mut st);
            }
            let _ = show_msg(
                hwnd,
                "Pengaturan berhasil disimpan dan diterapkan.",
                MB_OK | MB_ICONINFORMATION,
            );
        }
        Err(err) => {
            let _ = show_msg(
                hwnd,
                &format!("Gagal menyimpan pengaturan:\n{err}"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

fn friendly_fix_error(err: &str) -> String {
    let lower = err.to_ascii_lowercase();
    if lower.contains("not found") {
        "Dongle NearLink tidak terdeteksi. Pastikan dongle terhubung ke komputer Anda.".to_string()
    } else if lower.contains("offline") {
        "Mouse tidak terhubung atau sedang tidur. Gerakkan mouse Anda lalu coba kembali.".to_string()
    } else if lower.contains("unknown/unreadable") {
        "Versi firmware perangkat tidak dikenali sehingga perbaikan otomatis dibatalkan demi keamanan."
            .to_string()
    } else {
        format!("Gagal melakukan pemulihan polling rate:\n{err}")
    }
}

unsafe fn handle_fix_now(hwnd: HWND, cell: &RefCell<UiState>) {
    if windows::is_daemon_running() {
        if let Some(snap) = status_file::read_status() {
            if !snap.dongle_connected {
                let _ = show_msg(
                    hwnd,
                    "Dongle NearLink tidak terdeteksi. Pastikan dongle terhubung ke komputer Anda.",
                    MB_OK | MB_ICONWARNING,
                );
                return;
            }
            if snap.state == "PASSIVE_FIXED" {
                let _ = show_msg(
                    hwnd,
                    "Firmware perangkat Anda sudah menyertakan perbaikan resmi. Tindakan ini tidak diperlukan.",
                    MB_OK | MB_ICONINFORMATION,
                );
                return;
            }
            if snap.state == "PASSIVE_UNKNOWN_FW" {
                let _ = show_msg(
                    hwnd,
                    "Versi firmware perangkat tidak dikenali sehingga perbaikan otomatis dibatalkan demi keamanan.",
                    MB_OK | MB_ICONWARNING,
                );
                return;
            }
            if !snap.mouse_online {
                let _ = show_msg(
                    hwnd,
                    "Mouse tidak terhubung atau sedang tidur. Gerakkan mouse Anda lalu coba kembali.",
                    MB_OK | MB_ICONWARNING,
                );
                return;
            }
        }

        if windows::signal_fix_now_daemon() {
            if let Ok(mut st) = cell.try_borrow_mut() {
                refresh_status_ui(&mut st);
            }
            let _ = show_msg(
                hwnd,
                "Permintaan pemulihan polling rate telah dikirim.",
                MB_OK | MB_ICONINFORMATION,
            );
            return;
        }
    }

    let (text, flags) = match run_fix_now_direct(false, false) {
        Ok(FixNowOutcome::Fixed { saved_hz, .. }) => (
            format!("Polling rate berhasil dipulihkan kembali ke {saved_hz} Hz."),
            MB_OK | MB_ICONINFORMATION,
        ),
        Ok(FixNowOutcome::AlreadyFixed { .. }) => (
            "Firmware perangkat Anda sudah menyertakan perbaikan resmi. Tindakan ini tidak diperlukan."
                .to_string(),
            MB_OK | MB_ICONINFORMATION,
        ),
        Ok(FixNowOutcome::DryRun { saved_hz, .. }) => (
            format!("Simulasi pemulihan selesai untuk polling rate {saved_hz} Hz."),
            MB_OK | MB_ICONINFORMATION,
        ),
        Err(err) => (friendly_fix_error(&err), MB_OK | MB_ICONERROR),
    };
    if let Ok(mut st) = cell.try_borrow_mut() {
        refresh_status_ui(&mut st);
    }
    let _ = show_msg(hwnd, &text, flags);
}

unsafe fn handle_uninstall(hwnd: HWND) {
    let choice = show_msg(
        hwnd,
        "Apakah Anda yakin ingin menghentikan dan menghapus utilitas ini dari Windows?",
        MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
    );
    if choice != IDYES {
        return;
    }
    match windows::uninstall_autostart() {
        Ok(_) => {
            let _ = show_msg(
                hwnd,
                "Utilitas telah dihentikan dan dihapus dari komputer Anda.",
                MB_OK | MB_ICONINFORMATION,
            );
            DestroyWindow(hwnd);
        }
        Err(err) => {
            let _ = show_msg(
                hwnd,
                &format!("Gagal menghapus instalasi:\n{err}"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

unsafe fn init_controls(hwnd: HWND, state: &mut UiState) {
    let hinst = GetModuleHandleW(null());
    let dpi = {
        let d = GetDpiForWindow(hwnd);
        if d == 0 {
            96
        } else {
            d
        }
    };
    state.dpi = dpi;
    state.font = create_ui_font(dpi);

    // Load embedded resource icon ID 1 for titlebar and taskbar.
    let big_cx = GetSystemMetricsForDpi(SM_CXICON, dpi);
    let big_cy = GetSystemMetricsForDpi(SM_CYICON, dpi);
    let sm_cx = GetSystemMetricsForDpi(SM_CXSMICON, dpi);
    let sm_cy = GetSystemMetricsForDpi(SM_CYSMICON, dpi);
    let icon_big =
        LoadImageW(hinst, 1 as *const u16, IMAGE_ICON, big_cx, big_cy, LR_SHARED) as HICON;
    let icon_sm = LoadImageW(hinst, 1 as *const u16, IMAGE_ICON, sm_cx, sm_cy, LR_SHARED) as HICON;
    if !icon_big.is_null() {
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, icon_big as LPARAM);
    }
    if !icon_sm.is_null() {
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, icon_sm as LPARAM);
    }

    // GroupBox 1: Status Perangkat
    state.grp_status =
        create_child(hinst, hwnd, "BUTTON", "Status Perangkat", BS_GROUPBOX as u32, 0);
    state.lbl_svc_key = create_child(hinst, hwnd, "STATIC", "Layanan :", 0, 0);
    state.lbl_svc_val = create_child(hinst, hwnd, "STATIC", "-", 0, 0);
    state.lbl_dgl_key = create_child(hinst, hwnd, "STATIC", "Dongle  :", 0, 0);
    state.lbl_dgl_val = create_child(hinst, hwnd, "STATIC", "-", 0, 0);
    state.lbl_mse_key = create_child(hinst, hwnd, "STATIC", "Mouse   :", 0, 0);
    state.lbl_mse_val = create_child(hinst, hwnd, "STATIC", "-", 0, 0);
    state.lbl_status_desc = create_child(hinst, hwnd, "STATIC", "", 0, 0);

    // GroupBox 2: Pengaturan
    state.grp_settings =
        create_child(hinst, hwnd, "BUTTON", "Pengaturan", BS_GROUPBOX as u32, 0);
    state.lbl_mode = create_child(hinst, hwnd, "STATIC", "Mode Kinerja:", 0, 0);
    state.rad_standard = create_child(
        hinst,
        hwnd,
        "BUTTON",
        "Standar (Direkomendasikan)",
        (BS_AUTORADIOBUTTON as u32) | WS_GROUP | WS_TABSTOP,
        ID_RADIO_STANDARD,
    );
    state.lbl_std_desc = create_child(
        hinst,
        hwnd,
        "STATIC",
        "Menjaga polling rate tetap stabil selama digunakan dan tidur otomatis saat tidak aktif.",
        0,
        0,
    );
    state.rad_battery = create_child(
        hinst,
        hwnd,
        "BUTTON",
        "Hemat Baterai",
        (BS_AUTORADIOBUTTON as u32) | WS_TABSTOP,
        ID_RADIO_BATTERY,
    );
    state.lbl_eco_desc = create_child(
        hinst,
        hwnd,
        "STATIC",
        "Memulihkan polling rate otomatis setelah sleep tanpa konsumsi baterai tambahan.",
        0,
        0,
    );
    state.lbl_idle = create_child(hinst, hwnd, "STATIC", "Batas Waktu Tidak Aktif:", 0, 0);
    state.cmb_idle = create_child(
        hinst,
        hwnd,
        "COMBOBOX",
        "",
        (CBS_DROPDOWNLIST as u32) | (CBS_HASSTRINGS as u32) | WS_VSCROLL | WS_GROUP | WS_TABSTOP,
        ID_COMBO_IDLE,
    );
    state.chk_autostart = create_child(
        hinst,
        hwnd,
        "BUTTON",
        "Jalankan otomatis saat Windows menyala",
        (BS_AUTOCHECKBOX as u32) | WS_GROUP | WS_TABSTOP,
        ID_CHECK_AUTOSTART,
    );

    // Action buttons
    state.btn_install = create_child(
        hinst,
        hwnd,
        "BUTTON",
        "Pasang & Aktifkan",
        (BS_DEFPUSHBUTTON as u32) | WS_GROUP | WS_TABSTOP,
        ID_BTN_INSTALL,
    );
    state.btn_save = create_child(
        hinst,
        hwnd,
        "BUTTON",
        "Simpan Pengaturan",
        (BS_DEFPUSHBUTTON as u32) | WS_GROUP | WS_TABSTOP,
        ID_BTN_SAVE,
    );
    state.btn_fix = create_child(
        hinst,
        hwnd,
        "BUTTON",
        "Fix Sekarang",
        (BS_PUSHBUTTON as u32) | WS_TABSTOP,
        ID_BTN_FIX,
    );
    state.btn_uninstall = create_child(
        hinst,
        hwnd,
        "BUTTON",
        "Hapus Instalasi",
        (BS_PUSHBUTTON as u32) | WS_TABSTOP,
        ID_BTN_UNINSTALL,
    );
    state.btn_close = create_child(
        hinst,
        hwnd,
        "BUTTON",
        "Tutup",
        (BS_PUSHBUTTON as u32) | WS_TABSTOP,
        ID_BTN_CLOSE,
    );

    // Show all non-mode-specific controls explicitly.
    for ctrl in [
        state.grp_status,
        state.lbl_svc_key,
        state.lbl_svc_val,
        state.lbl_dgl_key,
        state.lbl_dgl_val,
        state.lbl_mse_key,
        state.lbl_mse_val,
        state.lbl_status_desc,
        state.grp_settings,
        state.lbl_mode,
        state.rad_standard,
        state.lbl_std_desc,
        state.rad_battery,
        state.lbl_eco_desc,
        state.lbl_idle,
        state.cmb_idle,
        state.chk_autostart,
        state.btn_close,
    ] {
        ShowWindow(ctrl, SW_SHOW);
    }

    // Populate ComboBox entries.
    let cfg = config_file::read_config();
    let mut selected_idx: usize = 1;
    for (idx, (secs, label)) in state.idle_options.iter().enumerate() {
        let label_w = wide(label);
        SendMessageW(state.cmb_idle, CB_ADDSTRING, 0, label_w.as_ptr() as LPARAM);
        if *secs == cfg.idle_gate_secs {
            selected_idx = idx;
        }
    }
    SendMessageW(state.cmb_idle, CB_SETCURSEL, selected_idx, 0);

    // Populate radio buttons & autostart checkbox.
    if cfg.no_keepalive {
        SendMessageW(state.rad_standard, BM_SETCHECK, BST_UNCHECKED as WPARAM, 0);
        SendMessageW(state.rad_battery, BM_SETCHECK, BST_CHECKED as WPARAM, 0);
    } else {
        SendMessageW(state.rad_standard, BM_SETCHECK, BST_CHECKED as WPARAM, 0);
        SendMessageW(state.rad_battery, BM_SETCHECK, BST_UNCHECKED as WPARAM, 0);
    }
    let autostart = if state.installed {
        windows::is_autostart_enabled()
    } else {
        true
    };
    SendMessageW(
        state.chk_autostart,
        BM_SETCHECK,
        if autostart {
            BST_CHECKED as WPARAM
        } else {
            BST_UNCHECKED as WPARAM
        },
        0,
    );

    apply_font(state);
    apply_layout(state, dpi);
    sync_button_visibility(state);
    update_idle_combo_enabled(state);
    refresh_status_ui(state);

    SetTimer(hwnd, TIMER_REFRESH_ID, TIMER_REFRESH_MS, None);
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<UiState>;

    match msg {
        WM_CREATE => {
            if !state_ptr.is_null() {
                if let Ok(mut st) = (*state_ptr).try_borrow_mut() {
                    init_controls(hwnd, &mut st);
                }
            }
            0
        }
        WM_CTLCOLORSTATIC => {
            let hdc = wparam as HDC;
            let ctrl = lparam as HWND;
            SetBkMode(hdc, TRANSPARENT as i32);
            if !state_ptr.is_null() {
                if let Ok(st) = (*state_ptr).try_borrow() {
                    if ctrl == st.lbl_std_desc || ctrl == st.lbl_eco_desc {
                        SetTextColor(hdc, GetSysColor(COLOR_GRAYTEXT));
                    }
                }
            }
            GetSysColorBrush(COLOR_BTNFACE) as LRESULT
        }
        WM_COMMAND => {
            if !state_ptr.is_null() {
                let cell = &*state_ptr;
                let id = (wparam & 0xFFFF) as u16;
                let code = ((wparam >> 16) & 0xFFFF) as u32;
                if code == BN_CLICKED {
                    match id {
                        ID_RADIO_STANDARD | ID_RADIO_BATTERY => {
                            if let Ok(st) = cell.try_borrow() {
                                update_idle_combo_enabled(&st);
                            }
                        }
                        ID_BTN_INSTALL => handle_install(hwnd, cell),
                        ID_BTN_SAVE => handle_save(hwnd, cell),
                        ID_BTN_FIX => handle_fix_now(hwnd, cell),
                        ID_BTN_UNINSTALL => handle_uninstall(hwnd),
                        ID_BTN_CLOSE | ID_CANCEL => {
                            DestroyWindow(hwnd);
                        }
                        ID_OK => {
                            let installed = cell.try_borrow().map(|st| st.installed).unwrap_or(false);
                            if installed {
                                handle_save(hwnd, cell);
                            } else {
                                handle_install(hwnd, cell);
                            }
                        }
                        _ => {}
                    }
                } else if id == ID_CANCEL {
                    DestroyWindow(hwnd);
                } else if id == ID_OK {
                    let installed = cell.try_borrow().map(|st| st.installed).unwrap_or(false);
                    if installed {
                        handle_save(hwnd, cell);
                    } else {
                        handle_install(hwnd, cell);
                    }
                }
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_REFRESH_ID && !state_ptr.is_null() {
                if let Ok(mut st) = (*state_ptr).try_borrow_mut() {
                    refresh_status_ui(&mut st);
                }
            }
            0
        }
        WM_DPICHANGED => {
            if !state_ptr.is_null() {
                if let Ok(mut st) = (*state_ptr).try_borrow_mut() {
                    let new_dpi = (wparam & 0xFFFF) as u32;
                    if new_dpi != 0 {
                        st.dpi = new_dpi;
                        let new_font = create_ui_font(new_dpi);
                        if !new_font.is_null() {
                            let old_font = st.font;
                            st.font = new_font;
                            apply_font(&st);
                            if !old_font.is_null() {
                                DeleteObject(old_font as HGDIOBJ);
                            }
                        }
                        apply_layout(&st, new_dpi);
                    }
                }
                let r = &*(lparam as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_REFRESH_ID);
            if !state_ptr.is_null() {
                if let Ok(mut st) = (*state_ptr).try_borrow_mut() {
                    if !st.font.is_null() {
                        DeleteObject(st.font as HGDIOBJ);
                        st.font = null_mut();
                    }
                }
            }
            PostQuitMessage(0);
            0
        }
        WM_NCDESTROY => {
            // UiState lives on run_windows_ui's stack; clear pointer without freeing.
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run_windows_ui() {
    unsafe {
        let class_w = wide(WINDOW_CLASS);
        let existing = FindWindowW(class_w.as_ptr(), null());
        if !existing.is_null() {
            ShowWindow(existing, SW_RESTORE);
            SetForegroundWindow(existing);
            return;
        }

        let icce = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        };
        InitCommonControlsEx(&icce);

        let hinst = GetModuleHandleW(null());
        let icon_big = LoadImageW(
            hinst,
            1 as *const u16,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXICON),
            GetSystemMetrics(SM_CYICON),
            LR_SHARED,
        ) as HICON;
        let icon_sm = LoadImageW(
            hinst,
            1 as *const u16,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        ) as HICON;

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: icon_big,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            lpszMenuName: null(),
            lpszClassName: class_w.as_ptr(),
            hIconSm: icon_sm,
        };

        if RegisterClassExW(&wc) == 0 {
            return;
        }

        let cfg = config_file::read_config();
        let installed = windows::is_installed();
        let initial_probe = if windows::is_daemon_running() {
            None
        } else {
            Some(probe_dongle_readonly())
        };
        // Kept alive on stack across the entire synchronous message loop.
        let state = RefCell::new(UiState::new(&cfg, installed, initial_probe));

        let mut rect = RECT {
            left: 0,
            top: 0,
            right: CLIENT_W,
            bottom: CLIENT_H,
        };
        AdjustWindowRectExForDpi(&mut rect, WINDOW_STYLE, 0, 0, 96);
        let win_w = rect.right - rect.left;
        let win_h = rect.bottom - rect.top;
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let x = (screen_w - win_w) / 2;
        let y = (screen_h - win_h) / 2;

        let title_w = wide(WINDOW_TITLE);
        let hwnd = CreateWindowExW(
            0,
            class_w.as_ptr(),
            title_w.as_ptr(),
            WINDOW_STYLE,
            x,
            y,
            win_w,
            win_h,
            null_mut(),
            null_mut(),
            hinst,
            &state as *const RefCell<UiState> as *const c_void,
        );
        if hwnd.is_null() {
            return;
        }

        // Resize to the window's actual monitor DPI before showing.
        let actual_dpi = GetDpiForWindow(hwnd);
        if actual_dpi != 0 && actual_dpi != 96 {
            let mut r = RECT {
                left: 0,
                top: 0,
                right: scale(CLIENT_W, actual_dpi),
                bottom: scale(CLIENT_H, actual_dpi),
            };
            AdjustWindowRectExForDpi(&mut r, WINDOW_STYLE, 0, 0, actual_dpi);
            let dw = r.right - r.left;
            let dh = r.bottom - r.top;
            let dx = (screen_w - dw) / 2;
            let dy = (screen_h - dh) / 2;
            SetWindowPos(
                hwnd,
                null_mut(),
                dx,
                dy,
                dw,
                dh,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        ShowWindow(hwnd, SW_SHOW);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
