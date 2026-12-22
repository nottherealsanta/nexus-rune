//! Small text formats NSH uses: relative times, clock times, durations, token counts, paths.

/// Wall-clock seconds since the Unix epoch.
pub fn now() -> f64 {
    #[cfg(target_arch = "wasm32")]
    { js_sys::Date::now() / 1000.0 }
    #[cfg(not(target_arch = "wasm32"))]
    { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64()) }
}

/// Local hours and minutes of a Unix time.
fn local_hm(secs: f64) -> (u32, u32) {
    #[cfg(target_arch = "wasm32")]
    {
        let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(secs * 1000.0));
        (d.get_hours(), d.get_minutes())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let t = secs as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() { return (0, 0); }
        (tm.tm_hour as u32, tm.tm_min as u32)
    }
}

/// Local calendar date of a Unix timestamp, shared by date-based sidebar grouping.
pub fn local_ymd(secs: f64) -> Option<(i32, u32, u32)> {
    if !secs.is_finite() || secs < 0.0 { return None; }
    #[cfg(target_arch = "wasm32")]
    {
        let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(secs * 1000.0));
        let (y, m, day) = (d.get_full_year() as i32, d.get_month(), d.get_date());
        if y <= 0 || !(0..=11).contains(&m) || !(1..=31).contains(&day) { return None; }
        Some((y, m as u32 + 1, day as u32))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let t = secs as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() { return None; }
        Some((tm.tm_year + 1900, (tm.tm_mon + 1) as u32, tm.tm_mday as u32))
    }
}

/// Whether the platform prefers a 24-hour clock. Fall back to 24h if the OS cannot tell us.
pub fn system_uses_24h() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::{JsCast, JsValue};
        let Ok(intl) = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("Intl")) else { return true };
        let Ok(ctor) = js_sys::Reflect::get(&intl, &JsValue::from_str("DateTimeFormat")).and_then(|v| v.dyn_into::<js_sys::Function>().map_err(Into::into)) else { return true };
        let options = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&options, &JsValue::from_str("hour"), &JsValue::from_str("numeric"));
        let args = js_sys::Array::new();
        args.push(&JsValue::UNDEFINED);
        args.push(&options);
        let Ok(formatter) = js_sys::Reflect::construct(&ctor, &args) else { return true };
        let cycle = js_sys::Reflect::get(&formatter, &JsValue::from_str("resolvedOptions"))
            .ok().and_then(|f| f.dyn_into::<js_sys::Function>().ok())
            .and_then(|f| f.call0(&formatter).ok())
            .and_then(|o| js_sys::Reflect::get(&o, &JsValue::from_str("hourCycle")).ok())
            .and_then(|v| v.as_string());
        !matches!(cycle.as_deref(), Some("h11" | "h12"))
    }
    #[cfg(target_os = "macos")]
    { macos_uses_24h().unwrap_or(true) }
    #[cfg(not(any(target_arch = "wasm32", target_os = "macos")))]
    { true }
}

#[cfg(target_os = "macos")]
fn macos_uses_24h() -> Option<bool> {
    use std::ffi::{c_char, c_long, c_void, CStr};
    type CF = *const c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFLocaleCopyCurrent() -> CF;
        fn CFStringCreateWithCString(alloc: CF, text: *const c_char, encoding: u32) -> CF;
        fn CFDateFormatterCreateDateFormatFromTemplate(alloc: CF, template: CF, options: usize, locale: CF) -> CF;
        fn CFStringGetCString(string: CF, buffer: *mut c_char, size: c_long, encoding: u32) -> bool;
        fn CFRelease(value: CF);
    }
    const UTF8: u32 = 0x0800_0100;
    unsafe {
        let locale = CFLocaleCopyCurrent();
        if locale.is_null() { return None; }
        let template = CFStringCreateWithCString(std::ptr::null(), c"j".as_ptr(), UTF8);
        if template.is_null() { CFRelease(locale); return None; }
        let format = CFDateFormatterCreateDateFormatFromTemplate(std::ptr::null(), template, 0, locale);
        CFRelease(template);
        CFRelease(locale);
        if format.is_null() { return None; }
        let mut buf = [0 as c_char; 128];
        let ok = CFStringGetCString(format, buf.as_mut_ptr(), buf.len() as c_long, UTF8);
        CFRelease(format);
        if !ok { return None; }
        hour_cycle_from_pattern(CStr::from_ptr(buf.as_ptr()).to_str().ok()?)
    }
}

#[cfg(any(test, target_os = "macos"))]
fn hour_cycle_from_pattern(pattern: &str) -> Option<bool> {
    let mut chars = pattern.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.peek() == Some(&'\'') { chars.next(); } else { quoted = !quoted; }
        } else if !quoted {
            match c { 'H' | 'k' => return Some(true), 'h' | 'K' => return Some(false), _ => {} }
        }
    }
    None
}

/// Format local hours and minutes per `ui.time_format` (`24h` default, `12h`, `system`).
pub fn format_hm(h: u32, m: u32, format: &str, system_24h: bool) -> String {
    let h = h % 24;
    let h24 = match format { "12h" => false, "system" => system_24h, _ => true };
    if h24 { format!("{h:02}:{:02}", m % 60) }
    else {
        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
        format!("{h12}:{:02} {}", m % 60, if h < 12 { "AM" } else { "PM" })
    }
}

/// `09:44`, or `9:44 AM` with the 12-hour setting; empty for a missing time.
pub fn clock_with(secs: f64, format: &str) -> String {
    if !(secs.is_finite() && secs > 0.0) { return String::new(); }
    let (h, m) = local_hm(secs);
    // Only `system` needs the platform's hour cycle; asking costs a JS `Intl.DateTimeFormat` on each call.
    let system_24h = format == "system" && system_uses_24h();
    format_hm(h, m, format, system_24h)
}

/// `09:44`; empty for a missing time. Callers that know the setting use [`clock_with`].
pub fn clock(secs: f64) -> String { clock_with(secs, "24h") }

/// NSH's `relTime`: `now`, `5m`, `3h`, `2d`, `1w`.
pub fn rel_time(secs: f64, now: f64) -> String {
    if !(secs.is_finite() && secs > 0.0) { return String::new(); }
    let d = (now - secs).max(0.0);
    if d < 45.0 { "now".into() }
    else if d < 3600.0 { format!("{}m", (d / 60.0).round()) }
    else if d < 86400.0 { format!("{}h", (d / 3600.0).round()) }
    else if d < 86400.0 * 14.0 { format!("{}d", (d / 86400.0).round()) }
    else { format!("{}w", (d / 604800.0).round()) }
}

/// Time since a moment for a row: `just now` under 45 s, else `3m ago`, `2h ago`.
pub fn ago(secs: f64, now: f64) -> String {
    if !(secs.is_finite() && secs > 0.0) { return String::new(); }
    let age = rel_time(secs, now);
    if age == "now" { "just now".into() } else { format!("{age} ago") }
}

/// A future moment's distance: `now`, `in 5m`, `in 2h`, `in 3d`.
pub fn until(secs: f64, now: f64) -> String {
    if !(secs.is_finite() && secs > 0.0) { return String::new(); }
    let d = secs - now;
    if d <= 30.0 { "now".into() }
    else if d < 3600.0 { format!("in {}m", (d / 60.0).round()) }
    else if d < 86400.0 { format!("in {}h", (d / 3600.0).round()) }
    else { format!("in {}d", (d / 86400.0).round()) }
}

/// `0.4s`, `12s`, `1m 05s`, `1h 02m`.
pub fn duration(s: f64) -> String {
    let s = if s.is_finite() && s >= 0.0 { s } else { 0.0 };
    if s < 9.95 { return format!("{s:.1}s"); }
    let whole = s.round() as u64;
    if s < 59.5 { format!("{whole}s") }
    else if s < 3599.5 { format!("{}m {:02}s", whole / 60, whole % 60) }
    else { format!("{}h {:02}m", whole / 3600, (whole % 3600) / 60) }
}

/// Token counts: `812`, `4.9K`, `352K`, `1.2M`.
pub fn count(n: u64) -> String {
    let f = n as f64;
    if n >= 1_000_000 { format!("{:.1}M", f / 1e6) }
    else if n >= 100_000 { format!("{}K", (f / 1000.0).round()) }
    else if n >= 1000 { format!("{:.1}K", f / 1000.0) }
    else { n.to_string() }
}

/// A path with the home folder written `~`.
pub fn home_path(path: &str, home: &str) -> String {
    if !home.is_empty() {
        if path == home { return "~".into(); }
        if let Some(rest) = path.strip_prefix(home).filter(|r| r.starts_with('/')) { return format!("~{rest}"); }
    }
    path.to_owned()
}

pub fn plural(n: usize, noun: &str) -> String {
    let suffix = if n == 1 { "" } else if noun.ends_with("ch") { "es" } else { "s" };
    format!("{n} {noun}{suffix}")
}

pub fn first_line(s: &str) -> &str { s.trim().lines().next().unwrap_or_default() }

pub fn preview(s: &str, max: usize) -> String {
    if s.chars().count() <= max { return s.to_owned(); }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(duration(4.24), "4.2s");
        assert_eq!(duration(65.0), "1m 05s");
        assert_eq!(duration(3720.0), "1h 02m");
        assert_eq!(count(351_660), "352K");
        assert_eq!(count(4938), "4.9K");
        assert_eq!(rel_time(100.0, 110.0), "now");
        assert_eq!(rel_time(100.0, 100.0 + 1800.0), "30m");
        assert_eq!(until(100.0 + 300.0, 100.0), "in 5m");
        assert_eq!(until(100.0 + 5.0, 100.0), "now");
        assert_eq!(home_path("/Users/a/repos/x", "/Users/a"), "~/repos/x");
        assert_eq!(plural(2, "search"), "2 searches");
        assert_eq!(plural(1, "thought"), "1 thought");
    }

    #[test]
    fn clock_format_follows_24h_12h_and_system() {
        assert_eq!(format_hm(18, 3, "24h", true), "18:03");
        assert_eq!(format_hm(18, 3, "12h", true), "6:03 PM");
        assert_eq!(format_hm(6, 3, "12h", false), "6:03 AM");
        assert_eq!(format_hm(0, 5, "12h", true), "12:05 AM");
        assert_eq!(format_hm(12, 0, "12h", true), "12:00 PM");
        assert_eq!(format_hm(18, 3, "system", true), "18:03");
        assert_eq!(format_hm(18, 3, "system", false), "6:03 PM");
        assert_eq!(format_hm(18, 3, "unknown", false), "18:03");
    }

    #[test]
    fn locale_hour_pattern_ignores_literals() {
        assert_eq!(hour_cycle_from_pattern("h:mm a"), Some(false));
        assert_eq!(hour_cycle_from_pattern("HH:mm"), Some(true));
        assert_eq!(hour_cycle_from_pattern("'hour' HH"), Some(true));
        assert_eq!(hour_cycle_from_pattern("mm"), None);
    }
}
