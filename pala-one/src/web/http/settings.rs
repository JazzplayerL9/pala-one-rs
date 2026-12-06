use crate::settings::DeviceSettings;
use crate::statistics::Statistics;
use alloc::{format, string::String};
use littlefs2::fs::Filesystem;
use pala_core::battery::BatteryStatus;
use pala_core::http_util::{parse_query_bool, parse_query_u8};

pub(super) fn format_settings_json(s: &DeviceSettings) -> String {
    format!(
        "{{\"font_family\":{},\"font_size\":{},\"line_spacing\":{},\"margins\":{},\"status_bar_mode\":{},\"sleep_timeout\":{},\"full_refresh_every\":{},\"half_para_gaps\":{},\"bionic_reading\":{},\"dark_mode\":{},\"rotate_180\":{},\"keep_page_on_sleep\":{},\"para_indent\":{},\"justify\":{}}}",
        s.font_family,
        s.font_size,
        s.line_spacing,
        s.margins,
        s.status_bar_mode,
        s.sleep_timeout,
        s.full_refresh_every,
        s.half_para_gaps,
        s.bionic_reading,
        s.dark_mode,
        s.rotate_180,
        s.keep_page_on_sleep,
        s.para_indent,
        s.justify
    )
}

pub(super) fn apply_settings_query(req: &str, settings: &mut DeviceSettings) -> bool {
    let mut changed = false;
    if let Some(v) = parse_query_u8(req, "ff").filter(|&v| v <= 1) {
        settings.font_family = v;
        changed = true;
    }
    if let Some(v) = parse_query_u8(req, "fs").filter(|&v| v <= 3) {
        settings.font_size = v;
        changed = true;
    }
    if let Some(v) = parse_query_u8(req, "ls").filter(|&v| v <= 3) {
        settings.line_spacing = v;
        changed = true;
    }
    if let Some(v) = parse_query_u8(req, "mg").filter(|&v| v <= 2) {
        settings.margins = v;
        changed = true;
    }
    if let Some(v) = parse_query_u8(req, "sb").filter(|&v| v <= 2) {
        settings.status_bar_mode = v;
        changed = true;
    }
    if let Some(v) = parse_query_u8(req, "st").filter(|&v| matches!(v, 0 | 1 | 2 | 5 | 15 | 30)) {
        settings.sleep_timeout = v;
        changed = true;
    }
    if let Some(v) = parse_query_u8(req, "fr").filter(|&v| matches!(v, 0 | 10 | 20 | 50)) {
        settings.full_refresh_every = v;
        changed = true;
    }
    for (key, field) in [
        ("hp", &mut settings.half_para_gaps),
        ("br", &mut settings.bionic_reading),
        ("dm", &mut settings.dark_mode),
        ("rt", &mut settings.rotate_180),
        ("kp", &mut settings.keep_page_on_sleep),
        ("pi", &mut settings.para_indent),
        ("jt", &mut settings.justify),
    ] {
        if let Some(v) = parse_query_bool(req, key) {
            *field = v;
            changed = true;
        }
    }
    changed
}

pub(super) fn format_info_json(
    fs: &Filesystem<'_, crate::storage::PalaStorage>,
    battery: BatteryStatus,
    free_bytes: usize,
) -> String {
    let stats = Statistics::load(fs);
    format!(
        "{{\"version\":\"{}\",\"pages_read\":{},\"button_presses\":{},\"total_sessions\":{},\"free_bytes\":{},\"battery_pct\":{},\"battery_charging\":{},\"battery_mv\":{}}}",
        env!("CARGO_PKG_VERSION"),
        stats.pages_read,
        stats.button_presses,
        stats.total_sessions,
        free_bytes,
        battery.percent,
        battery.charging,
        battery.voltage_mv
    )
}
