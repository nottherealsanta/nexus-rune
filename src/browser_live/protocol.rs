// Adapted from opencode-rune browser-pane (MIT License, Copyright (c) 2026 Anomaly).
//! The small subset of the browser engine's NDJSON protocol used by the viewer.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMsg<'a> {
    Hello { token: &'a str, role: &'static str, mach_service: &'a str, pid: u32, tab_lifecycle: bool },
    ListTabs,
    SetVisibleTabs { tab_ids: Vec<u64> },
    Resize { tab_id: u64, width_pt: f32, height_pt: f32, scale: f32 },
    FocusTab { tab_id: u64 },
    Reload { tab_id: u64, ignore_cache: bool },
    SetColorScheme { dark: bool },
    MouseMove { tab_id: u64, x: f32, y: f32, mods: u8, leave: bool },
    MouseButton { tab_id: u64, x: f32, y: f32, button: PointerBtn, up: bool, clicks: u32, mods: u8 },
    Wheel { tab_id: u64, x: f32, y: f32, dx: f32, dy: f32, mods: u8 },
    Key { tab_id: u64, down: bool, text: Option<String>, named: Option<String>, mods: u8 },
    Ime { tab_id: u64, commit: Option<String>, preedit: Option<String> },
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerBtn { Primary, Secondary, Middle }

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorKind { #[default] Default, Pointer, Text, Crosshair, ResizeColumn, ResizeRow, Grab, Grabbing, NotAllowed, Move }

#[derive(Clone, Debug, Deserialize)]
pub struct TabSnapshot {
    pub tab_id: u64,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub loading: bool,
    #[serde(default)]
    pub load_error: Option<String>,
    #[serde(default)]
    pub agent_driven: bool,
    #[serde(default)]
    pub cursor: CursorKind,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EngineMsg {
    HelloOk,
    #[serde(alias = "tab_list")]
    Tabs { #[serde(default)] tabs: Vec<TabSnapshot> },
    TabUpdate { tab: TabSnapshot },
    TabClosed { tab_id: u64 },
    #[serde(other)]
    Other,
}

pub fn resolve<'a>(tabs: &'a [TabSnapshot], target: &str) -> Option<&'a TabSnapshot> {
    tabs.iter().find(|tab| tab.target_id.as_deref() == Some(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_commands_match_engine_wire_format() {
        assert_eq!(serde_json::to_value(HostMsg::Reload { tab_id: 42, ignore_cache: false }).unwrap(),
            serde_json::json!({"type":"reload", "tab_id":42, "ignore_cache":false}));
        assert_eq!(serde_json::to_value(HostMsg::SetColorScheme { dark: true }).unwrap(),
            serde_json::json!({"type":"set_color_scheme", "dark":true}));
    }

    #[test]
    fn accepts_old_and_new_tab_lists_without_guessing_target_ids() {
        let EngineMsg::Tabs { tabs } = serde_json::from_str(r#"{"type":"tab_list","tabs":[{"tab_id":1,"url":"https://a"},{"tab_id":2,"target_id":"cdp","url":"https://b"}]}"#).unwrap() else { panic!() };
        assert_eq!(resolve(&tabs, "cdp").unwrap().tab_id, 2);
        assert!(!tabs[0].loading && tabs[0].load_error.is_none() && !tabs[0].agent_driven);
        assert!(resolve(&tabs, "old").is_none());
        let EngineMsg::Tabs { tabs } = serde_json::from_str(r#"{"type":"tabs","tabs":[{"tab_id":1,"url":"x"},{"tab_id":2,"url":"x"}]}"#).unwrap() else { panic!() };
        assert!(resolve(&tabs, "x").is_none());
    }

    #[test]
    fn reads_toolbar_status() {
        let tab: TabSnapshot = serde_json::from_str(r#"{"tab_id":3,"loading":true,"load_error":"net_error","agent_driven":true}"#).unwrap();
        assert!(tab.loading && tab.agent_driven);
        assert_eq!(tab.load_error.as_deref(), Some("net_error"));
    }
}
