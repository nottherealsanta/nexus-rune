// Adapted from opencode-rune browser-pane (MIT License, Copyright (c) 2026 Anomaly).
//! The small subset of the browser engine's NDJSON protocol used by the viewer.

use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMsg<'a> {
    Hello { token: &'a str, role: &'static str, mach_service: &'a str, pid: u32, tab_lifecycle: bool },
    ListTabs,
    SetVisibleTabs { tab_ids: Vec<u64> },
    Resize { tab_id: u64, width_pt: f32, height_pt: f32, scale: f32 },
}

#[derive(Clone, Debug, Deserialize)]
pub struct TabSnapshot {
    pub tab_id: u64,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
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

/// URL fallback is only safe if it identifies exactly one older-engine tab.
pub fn resolve<'a>(tabs: &'a [TabSnapshot], target: &str, url: &str) -> Option<&'a TabSnapshot> {
    if let Some(tab) = tabs.iter().find(|tab| tab.target_id.as_deref() == Some(target)) {
        return Some(tab);
    }
    if url.is_empty() { return None; }
    let mut matching = tabs.iter().filter(|tab| tab.target_id.is_none() && tab.url == url);
    let first = matching.next()?;
    if matching.next().is_some() { None } else { Some(first) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_old_and_new_tab_lists_and_never_guesses_ambiguous_urls() {
        let EngineMsg::Tabs { tabs } = serde_json::from_str(r#"{"type":"tab_list","tabs":[{"tab_id":1,"url":"https://a"},{"tab_id":2,"target_id":"cdp","url":"https://b"}]}"#).unwrap() else { panic!() };
        assert_eq!(resolve(&tabs, "cdp", "https://a").unwrap().tab_id, 2);
        assert_eq!(resolve(&tabs, "old", "https://a").unwrap().tab_id, 1);
        assert!(resolve(&tabs, "wrong", "https://b").is_none());
        let EngineMsg::Tabs { tabs } = serde_json::from_str(r#"{"type":"tabs","tabs":[{"tab_id":1,"url":"x"},{"tab_id":2,"url":"x"}]}"#).unwrap() else { panic!() };
        assert!(resolve(&tabs, "old", "x").is_none());
    }
}
