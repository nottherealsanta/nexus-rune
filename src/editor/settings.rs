//! Client-local editor settings ("Editor settings" row and Settings › Editor). Both save options
//! default off so no file is rewritten without the user turning them on; indentation guides are on
//! by default. The file mirrors the Markdown preference pattern (`rune-editor-settings.json`,
//! `localStorage` on the web).

use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditorSettings {
    pub trim_trailing: bool,
    pub final_newline: bool,
    pub indent_guides: bool,
    /// Expand and scroll the Files tree to the active file (default off).
    pub auto_reveal: bool,
    /// Show blame for the caret's line (default off).
    pub blame: bool,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self { trim_trailing: false, final_newline: false, indent_guides: true, auto_reveal: false, blame: false }
    }
}

impl EditorSettings {
    pub fn json(self) -> String {
        json!({"trim_trailing_whitespace": self.trim_trailing, "final_newline": self.final_newline, "indent_guides": self.indent_guides, "auto_reveal": self.auto_reveal, "blame": self.blame}).to_string()
    }
    pub fn parse(raw: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(raw).ok()?;
        Some(Self {
            trim_trailing: v.get("trim_trailing_whitespace").and_then(Value::as_bool).unwrap_or(false),
            final_newline: v.get("final_newline").and_then(Value::as_bool).unwrap_or(false),
            indent_guides: v.get("indent_guides").and_then(Value::as_bool).unwrap_or(true),
            auto_reveal: v.get("auto_reveal").and_then(Value::as_bool).unwrap_or(false),
            blame: v.get("blame").and_then(Value::as_bool).unwrap_or(false),
        })
    }
    pub fn path() -> Option<std::path::PathBuf> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            std::env::var_os("NEXUS10_HOME").map(std::path::PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".nexus")))
                .map(|h| h.join("rune-editor-settings.json"))
        }
        #[cfg(target_arch = "wasm32")]
        { None }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
const WEB_KEY: &str = "nexus.rune.editor";

#[cfg(not(target_arch = "wasm32"))]
pub fn load() -> EditorSettings {
    EditorSettings::path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| EditorSettings::parse(&s)).unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn save(settings: EditorSettings) -> Result<(), String> {
    let path = EditorSettings::path().ok_or("NEXUS10_HOME and HOME are not set")?;
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    std::fs::write(path, settings.json()).map_err(|e| e.to_string())
}

#[cfg(target_arch = "wasm32")]
pub fn load() -> EditorSettings {
    web_storage_get(WEB_KEY).and_then(|s| EditorSettings::parse(&s)).unwrap_or_default()
}

#[cfg(target_arch = "wasm32")]
pub fn save(settings: EditorSettings) -> Result<(), String> {
    web_storage_set(WEB_KEY, &settings.json()).ok_or_else(|| "Browser storage is unavailable".to_owned())
}

#[cfg(target_arch = "wasm32")]
fn web_storage_get(key: &str) -> Option<String> {
    use wasm_bindgen::JsCast;
    let storage = js_sys::Reflect::get(&wasm_bindgen::JsValue::from(wasm_sys::window()?), &wasm_bindgen::JsValue::from_str("localStorage")).ok()?;
    let f: js_sys::Function = js_sys::Reflect::get(&storage, &wasm_bindgen::JsValue::from_str("getItem")).ok()?.dyn_into().ok()?;
    f.call1(&storage, &wasm_bindgen::JsValue::from_str(key)).ok()?.as_string()
}

#[cfg(target_arch = "wasm32")]
fn web_storage_set(key: &str, value: &str) -> Option<()> {
    use wasm_bindgen::JsCast;
    let storage = js_sys::Reflect::get(&wasm_bindgen::JsValue::from(wasm_sys::window()?), &wasm_bindgen::JsValue::from_str("localStorage")).ok()?;
    let f: js_sys::Function = js_sys::Reflect::get(&storage, &wasm_bindgen::JsValue::from_str("setItem")).ok()?.dyn_into().ok()?;
    f.call2(&storage, &wasm_bindgen::JsValue::from_str(key), &wasm_bindgen::JsValue::from_str(value)).ok()?;
    Some(())
}

#[cfg(target_arch = "wasm32")]
mod wasm_sys {
    pub fn window() -> Option<web_sys::Window> { web_sys::window() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_default_off_and_round_trip() {
        assert_eq!(EditorSettings::default(), EditorSettings { trim_trailing: false, final_newline: false, indent_guides: true, auto_reveal: false, blame: false });
        let on = EditorSettings { trim_trailing: true, final_newline: true, indent_guides: false, auto_reveal: true, blame: true };
        assert_eq!(EditorSettings::parse(&on.json()), Some(on));
        let mixed = EditorSettings { trim_trailing: true, final_newline: false, indent_guides: true, auto_reveal: false, blame: false };
        assert_eq!(EditorSettings::parse(&mixed.json()), Some(mixed));
        assert_eq!(EditorSettings::parse(r#"{"trim_trailing_whitespace":true}"#), Some(EditorSettings { trim_trailing: true, final_newline: false, indent_guides: true, auto_reveal: false, blame: false }));
        assert_eq!(EditorSettings::parse("not json"), None);
    }
}
