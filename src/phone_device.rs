//! Phone device behaviour that is not layout: haptics and Dynamic Type.
//!
//! iOS uses `UIImpactFeedbackGenerator` / `UINotificationFeedbackGenerator` and the system's preferred
//! content-size category (NSH exposes the same through its `Haptics` module and the system font). The
//! web PWA uses `navigator.vibrate` for the same taps; every other target is a no-op. Unit tests cover
//! the pure category mapping so the device path stays a thin wrapper.

/// A short physical tap. `Light`/`Medium`/`Heavy` match `UIImpactFeedbackStyle` and the PWA's vibration.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Impact { Light, Medium, Heavy }

impl Impact {
    /// The vibration length in milliseconds on the web (iOS uses the system's own weight).
    pub fn vibrate_ms(self) -> u32 {
        match self { Impact::Light => 10, Impact::Medium => 18, Impact::Heavy => 30 }
    }
}

/// A task outcome, as `UINotificationFeedbackType`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome { Success, Warning, Error }

impl Outcome {
    pub fn vibrate_ms(self) -> u32 { match self { Outcome::Success => 12, Outcome::Warning => 24, Outcome::Error => 34 } }
}

/// A selection changed (a tab, a picker row, a segment).
pub fn selection() {
    #[cfg(target_os = "ios")]
    ios_selection();
    #[cfg(target_arch = "wasm32")]
    vibrate(8);
}

/// An element was hit: opening a session, sending, confirming.
pub fn impact(_kind: Impact) {
    #[cfg(target_os = "ios")]
    ios_impact(_kind);
    #[cfg(target_arch = "wasm32")]
    vibrate(_kind.vibrate_ms());
}

/// A task ended: an approval allowed, denied, or a send failed.
pub fn outcome(_kind: Outcome) {
    #[cfg(target_os = "ios")]
    ios_outcome(_kind);
    #[cfg(target_arch = "wasm32")]
    vibrate(_kind.vibrate_ms());
}

/// The system's preferred body-text scale, relative to the Large default (17 pt). 1.0 off iOS.
pub fn text_scale() -> f32 {
    #[cfg(target_os = "ios")]
    {
        use std::sync::OnceLock;
        static SCALE: OnceLock<f32> = OnceLock::new();
        *SCALE.get_or_init(|| ios_content_size_category().map_or(1.0, |c| content_size_scale(&c)))
    }
    // Debug builds only: `NEXUS_RUNE_TEXT_SCALE` gives headless screenshots a larger system text size.
    #[cfg(not(target_os = "ios"))]
    { if cfg!(all(debug_assertions, not(target_arch = "wasm32"))) && let Some(k) = std::env::var("NEXUS_RUNE_TEXT_SCALE").ok().and_then(|v| v.parse().ok()) { k } else { 1.0 } }
}

/// A `UIContentSizeCategory` value as the body-text multiplier (iOS's body sizes over 17 pt).
pub fn content_size_scale(category: &str) -> f32 {
    let scale: f32 = match category {
        "UICTContentSizeCategoryXS" => 14.0 / 17.0,
        "UICTContentSizeCategoryS" => 15.0 / 17.0,
        "UICTContentSizeCategoryM" => 16.0 / 17.0,
        "UICTContentSizeCategoryL" => 1.0,
        "UICTContentSizeCategoryXL" => 19.0 / 17.0,
        "UICTContentSizeCategoryXXL" => 21.0 / 17.0,
        "UICTContentSizeCategoryXXXL" => 23.0 / 17.0,
        "UICTContentSizeCategoryAccessibilityM" => 28.0 / 17.0,
        "UICTContentSizeCategoryAccessibilityL" => 33.0 / 17.0,
        "UICTContentSizeCategoryAccessibilityXL" => 40.0 / 17.0,
        "UICTContentSizeCategoryAccessibilityXXL" => 47.0 / 17.0,
        "UICTContentSizeCategoryAccessibilityXXXL" => 53.0 / 17.0,
        _ => 1.0,
    };
    scale.clamp(0.8, 3.2)
}

#[cfg(target_os = "ios")]
fn ios_content_size_category() -> Option<String> {
    use objc2::runtime::{AnyClass, AnyObject};
    unsafe {
        let cls = AnyClass::get(c"UIApplication")?;
        let app: *mut AnyObject = objc2::msg_send![cls, sharedApplication];
        if app.is_null() { return None; }
        let category: *mut AnyObject = objc2::msg_send![app, preferredContentSizeCategory];
        if category.is_null() { return None; }
        let utf8: *const std::ffi::c_char = objc2::msg_send![category, UTF8String];
        if utf8.is_null() { return None; }
        std::ffi::CStr::from_ptr(utf8).to_str().ok().map(str::to_owned)
    }
}

#[cfg(target_os = "ios")]
fn ios_impact(kind: Impact) {
    use objc2::runtime::{AnyClass, AnyObject};
    // UIImpactFeedbackStyle: light 0, medium 1, heavy 2.
    let style = match kind { Impact::Light => 0isize, Impact::Medium => 1, Impact::Heavy => 2 };
    unsafe {
        let Some(cls) = AnyClass::get(c"UIImpactFeedbackGenerator") else { return };
        let feedback: *mut AnyObject = objc2::msg_send![cls, alloc];
        let feedback: *mut AnyObject = objc2::msg_send![feedback, initWithStyle: style];
        let _: () = objc2::msg_send![feedback, prepare];
        let _: () = objc2::msg_send![feedback, impactOccurred];
        let _: () = objc2::msg_send![feedback, release];
    }
}

#[cfg(target_os = "ios")]
fn ios_selection() {
    use objc2::runtime::{AnyClass, AnyObject};
    unsafe {
        let Some(cls) = AnyClass::get(c"UISelectionFeedbackGenerator") else { return };
        let feedback: *mut AnyObject = objc2::msg_send![cls, new];
        let _: () = objc2::msg_send![feedback, selectionChanged];
        let _: () = objc2::msg_send![feedback, release];
    }
}

#[cfg(target_os = "ios")]
fn ios_outcome(kind: Outcome) {
    use objc2::runtime::{AnyClass, AnyObject};
    // UINotificationFeedbackType: success 0, warning 1, error 2.
    let style = match kind { Outcome::Success => 0isize, Outcome::Warning => 1, Outcome::Error => 2 };
    unsafe {
        let Some(cls) = AnyClass::get(c"UINotificationFeedbackGenerator") else { return };
        let feedback: *mut AnyObject = objc2::msg_send![cls, new];
        let _: () = objc2::msg_send![feedback, prepare];
        let _: () = objc2::msg_send![feedback, notificationOccurred: style];
        let _: () = objc2::msg_send![feedback, release];
    }
}

#[cfg(target_arch = "wasm32")]
fn vibrate(ms: u32) {
    use wasm_bindgen::{JsCast, JsValue};
    let Some(w) = web_sys::window() else { return };
    let Ok(nav) = js_sys::Reflect::get(&w, &JsValue::from_str("navigator")) else { return };
    let Ok(f) = js_sys::Reflect::get(&nav, &JsValue::from_str("vibrate")) else { return };
    if let Some(f) = f.dyn_ref::<js_sys::Function>() { let _ = f.call1(&nav, &JsValue::from_f64(ms as f64)); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_sizes_map_to_the_system_body_scale() {
        assert_eq!(content_size_scale("UICTContentSizeCategoryL"), 1.0);
        assert!((content_size_scale("UICTContentSizeCategoryXS") - 14.0 / 17.0).abs() < 1e-6);
        assert!((content_size_scale("UICTContentSizeCategoryXXXL") - 23.0 / 17.0).abs() < 1e-6);
        assert!((content_size_scale("UICTContentSizeCategoryAccessibilityXXXL") - 53.0 / 17.0).abs() < 1e-6);
        assert_eq!(content_size_scale("unknown"), 1.0);
        assert_eq!(content_size_scale(""), 1.0);
    }

    #[test]
    fn vibration_lengths_grow_with_weight() {
        assert!(Impact::Light.vibrate_ms() < Impact::Medium.vibrate_ms());
        assert!(Impact::Medium.vibrate_ms() < Impact::Heavy.vibrate_ms());
        assert!(Outcome::Success.vibrate_ms() < Outcome::Warning.vibrate_ms());
        assert!(Outcome::Warning.vibrate_ms() < Outcome::Error.vibrate_ms());
    }
}
