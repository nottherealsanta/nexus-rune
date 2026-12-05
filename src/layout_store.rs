//! Desktop tab-group persistence, separate from Core configuration.
use std::collections::HashMap;

use crate::app::State;
use crate::layout::{Layout, Tab};
use crate::net;

#[derive(Default)]
pub struct LayoutStore {
    key: Option<String>,
    project: Option<String>,
    ever_loaded: bool,
    saved: String,
    generation: u64,
    dirty: HashMap<String, HashMap<String, crate::editor::FileBuf>>,
}

pub fn generation(s: &State) -> u64 { s.layout_store.generation }

fn park_buffers(s: &mut State) {
    let dirty: HashMap<_, _> = std::mem::take(&mut s.editor.bufs).into_iter().filter(|(_, b)| b.dirty()).collect();
    if !dirty.is_empty() {
        if let Some(key) = &s.layout_store.key { s.layout_store.dirty.entry(key.clone()).or_default().extend(dirty); }
    }
    s.docs.files.clear();
    s.docs.diffs.clear();
}

fn key(project: &str, worktree: &str) -> String {
    serde_json::to_string(&(project, worktree)).unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
fn path() -> Option<std::path::PathBuf> {
    std::env::var_os("NEXUS10_HOME").map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".nexus")))
        .map(|h| h.join("rune-layouts.json"))
}

#[cfg(not(target_arch = "wasm32"))]
fn read() -> Option<String> { std::fs::read_to_string(path()?).ok() }
#[cfg(not(target_arch = "wasm32"))]
fn write(value: &str) -> Result<(), String> {
    let path = path().ok_or("NEXUS10_HOME and HOME are not set")?;
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    std::fs::write(path, value).map_err(|e| e.to_string())
}

#[cfg(target_arch = "wasm32")]
fn storage(method: &str, args: &[wasm_bindgen::JsValue]) -> Option<wasm_bindgen::JsValue> {
    use wasm_bindgen::{JsCast, JsValue};
    let storage = js_sys::Reflect::get(&JsValue::from(web_sys::window()?), &JsValue::from_str("localStorage")).ok()?;
    let function: js_sys::Function = js_sys::Reflect::get(&storage, &JsValue::from_str(method)).ok()?.dyn_into().ok()?;
    let array = js_sys::Array::new();
    for arg in args { array.push(arg); }
    function.apply(&storage, &array).ok()
}
#[cfg(target_arch = "wasm32")]
fn read() -> Option<String> { storage("getItem", &["nexus.rune.layouts".into()])?.as_string() }
#[cfg(target_arch = "wasm32")]
fn write(value: &str) -> Result<(), String> {
    storage("setItem", &["nexus.rune.layouts".into(), value.into()]).ok_or_else(|| "Browser storage is unavailable".to_owned())?;
    Ok(())
}

fn entries() -> HashMap<String, String> {
    read().and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// Persist changed layouts only, including divider and focus changes made directly by the view.
pub fn save(s: &mut State) {
    if s.is_phone() { return; }
    let Some(key) = s.layout_store.key.clone() else { return };
    let Ok(value) = serde_json::to_string(&s.layout) else { return };
    if value == s.layout_store.saved { return; }
    let mut all = entries();
    all.insert(key, value.clone());
    if let Ok(text) = serde_json::to_string(&all) {
        if write(&text).is_ok() { s.layout_store.saved = value; }
    }
}

fn worktree(s: &State, project: &str, directory: &str) -> Option<String> {
    let trees = s.worktrees.get(project)?;
    let dir = directory.trim_end_matches('/');
    let tree = trees.iter().filter(|t| {
        let path = t.path.trim_end_matches('/');
        !path.is_empty() && (dir == path || dir.starts_with(&format!("{path}/")))
    }).max_by_key(|t| t.path.len());
    Some(match tree { Some(t) if !t.main => t.path.clone(), _ => "main".to_owned() })
}

/// Switch after worktrees are known; returns true when a saved or empty layout was installed.
pub fn switch(s: &mut State, project: &str, directory: &str) -> bool {
    if s.is_phone() { return false; }
    let Some(tree) = worktree(s, project, directory) else {
        if s.layout_store.project.as_deref().is_some_and(|p| p != project) {
            save(s);
            park_buffers(s);
            s.layout_store.key = None;
            s.layout_store.project = Some(project.to_owned());
            s.layout_store.generation += 1;
            s.layout = Layout::default();
        }
        return false;
    };
    let next_key = key(project, &tree);
    if s.layout_store.key.as_ref() == Some(&next_key) { return false; }
    save(s);
    let saved = entries().get(&next_key).and_then(|v| Layout::from_saved(v));
    let first = !s.layout_store.ever_loaded;
    let pending = s.layout_store.key.is_none();
    let no_saved = saved.is_none();
    let carried: Vec<Tab> = s.layout.groups.iter().flat_map(|g| &g.tabs).filter(|t| match t {
        Tab::File(p) => first || (pending && s.editor.bufs.get(p).is_some_and(|b| b.dirty())),
        Tab::Diff(..) => first,
        Tab::Session(id) if no_saved => s.model.sessions.get(id).is_some_and(|v| v.project_id == project && !v.archived),
        _ => false,
    }).cloned().collect();
    if !first && !pending { park_buffers(s); }
    s.layout = saved.unwrap_or_default();
    s.layout.retain_tabs(|t| match t {
        Tab::Session(id) => s.model.sessions.get(id).is_some_and(|v| !v.archived),
        _ => true,
    });
    for tab in carried {
        if !s.layout.groups.iter().any(|g| g.tabs.contains(&tab)) {
            let g = s.layout.focused_mut();
            g.tabs.push(tab);
            if g.active.is_none() { g.active = Some(0); }
        }
    }
    if let Some(dirty) = s.layout_store.dirty.remove(&next_key) {
        for (path, buffer) in dirty {
            if !s.layout.groups.iter().any(|g| g.tabs.contains(&Tab::File(path.clone()))) {
                let group = s.layout.focused_mut();
                group.tabs.push(Tab::File(path.clone()));
                if group.active.is_none() { group.active = Some(0); }
            }
            s.editor.bufs.insert(path, buffer);
        }
    }
    s.layout_store.key = Some(next_key);
    s.layout_store.project = Some(project.to_owned());
    s.layout_store.ever_loaded = true;
    s.layout_store.saved.clear();
    s.layout_store.generation += 1;
    let generation = s.layout_store.generation;
    let session = s.model.sessions.values().find(|v| v.project_id == project && v.directory == directory).map(|v| v.id.clone());
    reconcile(s, project, session.as_deref(), generation);
    true
}

fn reconcile(s: &mut State, project: &str, session: Option<&str>, generation: u64) {
    let files: std::collections::HashSet<String> = s.layout.groups.iter().flat_map(|g| &g.tabs).filter_map(|t| match t { Tab::File(p) => Some(p.clone()), _ => None }).collect();
    for path in files {
        if s.editor.bufs.get(&path).is_some_and(|b| b.dirty()) { continue; }
        let mut url = format!("/api/project/{}/file?path={}", crate::panes::encode(project), crate::panes::encode(&path));
        if let Some(id) = session { url.push_str(&format!("&session={}", crate::panes::encode(id))); }
        net::send(&s.handle, "GET", url, None, move |s: &mut State, result, _| {
            if s.layout_store.generation != generation { return; }
            if s.editor.bufs.get(&path).is_some_and(|b| b.dirty()) { return; }
            if !s.layout.groups.iter().any(|g| g.tabs.contains(&Tab::File(path.clone()))) { return; }
            if result.is_err() {
                s.docs.files.remove(&path);
                s.editor.bufs.remove(&path);
                s.layout.retain_tabs(|t| t != &Tab::File(path.clone()));
                crate::layout::follow(s);
            } else {
                crate::editor::loaded(s, path.clone(), &result);
                s.docs.files.insert(path, result.map(|v| v.get("content").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned()));
            }
            s.model.bump();
        });
    }
    let has_terminals = s.layout.groups.iter().any(|g| g.tabs.iter().any(|t| matches!(t, Tab::Terminal(_))));
    if has_terminals {
        let url = format!("/api/terminal?project_id={}", crate::panes::encode(project));
        net::send(&s.handle, "GET", url, None, move |s: &mut State, result, _| {
            if s.layout_store.generation != generation { return; }
            let Ok(value) = result else { return };
            let Some(items) = value.as_array() else { return };
            s.layout.retain_tabs(|t| match t {
                Tab::Terminal(id) => items.iter().any(|v| v["id"].as_str() == Some(id) && v["status"].as_str() != Some("closed")),
                _ => true,
            });
            crate::layout::follow(s);
            s.model.bump();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys_do_not_alias_projects_and_worktrees() {
        assert_ne!(key("a.b", "c"), key("a", "b.c"));
        assert_ne!(key("p", "main"), key("p", "/tmp/worktree"));
    }
}
