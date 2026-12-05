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

/// `09:44`; empty for a missing time.
pub fn clock(secs: f64) -> String {
    if !(secs.is_finite() && secs > 0.0) { return String::new(); }
    let (h, m) = local_hm(secs);
    format!("{h:02}:{m:02}")
}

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
}
