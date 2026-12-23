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

/// What a new-session draft belongs to: the layout (project and worktree) shown, else the project.
pub fn scope(s: &State) -> String {
    s.layout_store.key.clone().unwrap_or_else(|| format!("p:{}", s.project.as_deref().unwrap_or_default()))
}

pub fn generation(s: &State) -> u64 { s.layout_store.generation }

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

/// The remembered widths of the desktop sidebars: global on this device, not per project or synced.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SidebarWidths {
    pub left: f32,
    pub right: f32,
}

impl Default for SidebarWidths {
    fn default() -> Self {
        SidebarWidths { left: crate::ui::DEFAULT_LEFT_W, right: crate::ui::DEFAULT_RIGHT_W }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    static TEST_SIDEBARS_PATH: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Points this test thread's sidebar-width store at `path` (unit tests keep it out of the real home).
#[cfg(all(test, not(target_arch = "wasm32")))]
pub fn set_test_sidebars_path(path: Option<std::path::PathBuf>) {
    TEST_SIDEBARS_PATH.with(|slot| *slot.borrow_mut() = path);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
fn sidebars_path() -> Option<std::path::PathBuf> { TEST_SIDEBARS_PATH.with(|slot| slot.borrow().clone()) }

#[cfg(all(not(test), not(target_arch = "wasm32")))]
fn sidebars_path() -> Option<std::path::PathBuf> {
    std::env::var_os("NEXUS10_HOME").map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".nexus")))
        .map(|h| h.join("rune-sidebars.json"))
}

#[cfg(not(target_arch = "wasm32"))]
fn sidebars_read() -> Option<String> { std::fs::read_to_string(sidebars_path()?).ok() }
#[cfg(not(target_arch = "wasm32"))]
fn sidebars_write(value: &str) -> Result<(), String> {
    let path = sidebars_path().ok_or("NEXUS10_HOME and HOME are not set")?;
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    std::fs::write(path, value).map_err(|e| e.to_string())
}

#[cfg(target_arch = "wasm32")]
fn sidebars_read() -> Option<String> { storage("getItem", &["nexus.rune.sidebars".into()])?.as_string() }
#[cfg(target_arch = "wasm32")]
fn sidebars_write(value: &str) -> Result<(), String> {
    storage("setItem", &["nexus.rune.sidebars".into(), value.into()]).ok_or_else(|| "Browser storage is unavailable".to_owned())?;
    Ok(())
}

fn sanitize_width(value: f32, min: f32, max: f32, default: f32) -> f32 {
    if value.is_finite() { value.clamp(min, max) } else { default }
}

/// Loads the remembered sidebar widths, falling back to the defaults when missing or unreadable.
pub fn load_sidebars() -> SidebarWidths {
    let defaults = SidebarWidths::default();
    let raw = sidebars_read().and_then(|v| serde_json::from_str::<SidebarWidths>(&v).ok());
    match raw {
        Some(w) => SidebarWidths {
            left: sanitize_width(w.left, crate::ui::LEFT_MIN_W, crate::ui::LEFT_MAX_W, defaults.left),
            right: sanitize_width(w.right, crate::ui::RIGHT_MIN_W, crate::ui::RIGHT_MAX_W, defaults.right),
        },
        None => defaults,
    }
}

/// Saves the sidebar widths to this device's local UI state.
pub fn save_sidebars(s: &State) {
    if s.is_phone() { return; }
    let widths = SidebarWidths { left: s.left_w, right: s.right_w };
    if let Ok(text) = serde_json::to_string(&widths) { let _ = sidebars_write(&text); }
}

fn entries() -> HashMap<String, String> {
    read().and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// Persist changed layouts only, including divider and focus changes made directly by the view.
pub fn save(s: &mut State) {
    if s.is_phone() { return; }
    let Some(key) = s.layout_store.key.clone() else { return };
    let scope = scope(s);
    let mut layout = s.layout.clone();
    layout.new_draft = s.new_drafts.get(&scope).cloned();
    let Ok(value) = serde_json::to_string(&layout) else { return };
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
            crate::new_draft::leaving(s);
            save(s);
            s.editor.bufs.clear();
            s.docs.files.clear();
            s.docs.diffs.clear();
            s.layout_store.key = None;
            s.layout_store.project = Some(project.to_owned());
            s.layout_store.generation += 1;
            s.layout = Layout::default();
            crate::new_draft::restore(s, &format!("p:{project}"));
        }
        return false;
    };
    let next_key = key(project, &tree);
    if s.layout_store.key.as_ref() == Some(&next_key) { return false; }
    let old_key = s.layout_store.key.clone();
    let old_scope = scope(s);
    let live_scope = s.new_draft_scope.clone();
    crate::new_draft::leaving(s);
    save(s);
    let saved = entries().get(&next_key).and_then(|v| Layout::from_saved(v));
    let first = !s.layout_store.ever_loaded;
    let no_saved = saved.is_none();
    let dirty_ids: std::collections::HashSet<String> = s.editor.bufs.iter().filter(|(_, b)| b.dirty()).map(|(id, _)| id.clone()).collect();
    // As NSH: tabs opened before the first restore stay, and later a worktree swap carries the unsaved files.
    let carried: Vec<Tab> = s.layout.groups.iter().flat_map(|g| &g.tabs).filter(|t| match t {
        Tab::File(f) => first || dirty_ids.contains(&f.id()),
        Tab::Diff(..) => first,
        Tab::DiffDoc(_) => false,
        Tab::Session(id) if no_saved => s.model.sessions.get(id).is_some_and(|v| v.project_id == project && !v.archived),
        _ => false,
    }).cloned().collect();
    let carried_views: HashMap<String, String> = s.layout.groups.iter()
        .flat_map(|g| g.tabs.iter().filter_map(|t| match t {
            Tab::Session(root) if carried.contains(t) => g.tab_views.get(root).map(|view| (root.clone(), view.clone())),
            _ => None,
        }))
        .collect();
    // Dirty buffers travel with their own tabs; clean buffers are re-read from the new layout.
    s.editor.bufs.retain(|id, _| dirty_ids.contains(id));
    s.docs.files.clear();
    s.docs.diffs.clear();
    s.layout = saved.unwrap_or_default();
    if let Some(d) = s.layout.new_draft.take() { s.new_drafts.insert(next_key.clone(), d); }
    // The first entry before worktrees arrive uses a temporary project scope; carry its draft into the real layout.
    if old_key.is_none() && old_scope != next_key {
        if let Some(d) = s.new_drafts.remove(&old_scope) { s.new_drafts.entry(next_key.clone()).or_insert(d); }
        if s.draft_tabs.remove(&old_scope) { s.draft_tabs.insert(next_key.clone()); }
        if s.draft_active.remove(&old_scope) { s.draft_active.insert(next_key.clone()); }
        if live_scope.as_deref() == Some(old_scope.as_str()) { s.new_draft_scope = Some(next_key.clone()); }
    }
    // Layouts saved before file tabs carried their root get this layout's project and workspace.
    for g in &mut s.layout.groups {
        for t in &mut g.tabs {
            if let Tab::File(f) = t {
                if f.project.is_empty() { f.project = project.to_owned(); }
                if f.root.is_empty() { f.root = directory.trim_end_matches('/').to_owned(); }
            }
        }
    }
    s.layout.retain_tabs(|t| match t {
        Tab::Session(id) => s.model.sessions.get(id).is_some_and(|v| !v.archived),
        Tab::DiffDoc(_) => false,
        _ => true,
    });
    for tab in carried {
        if !s.layout.groups.iter().any(|g| g.tabs.contains(&tab)) {
            let g = s.layout.focused_mut();
            if let Tab::Session(root) = &tab {
                if let Some(view) = carried_views.get(root) { g.tab_views.insert(root.clone(), view.clone()); }
            }
            g.tabs.push(tab);
            if g.active.is_none() { g.active = Some(0); }
        }
    }
    if let Some(dirty) = s.layout_store.dirty.remove(&next_key) {
        for (id, buffer) in dirty {
            let tab = Tab::File(buffer.file.clone());
            if !s.layout.groups.iter().any(|g| g.tabs.contains(&tab)) {
                let group = s.layout.focused_mut();
                group.tabs.push(tab);
                if group.active.is_none() { group.active = Some(0); }
            }
            s.editor.bufs.insert(id, buffer);
        }
    }
    s.layout_store.key = Some(next_key.clone());
    s.layout_store.project = Some(project.to_owned());
    crate::new_draft::restore(s, &next_key);
    if let Some(g) = s.layout.groups.iter().find(|g| s.layout.is_focused(g.id)) {
        if let Some(at) = g.active { s.tab_reveal = Some((g.id, at)); }
    }
    s.layout_store.ever_loaded = true;
    s.layout_store.saved.clear();
    s.layout_store.generation += 1;
    let generation = s.layout_store.generation;
    reconcile(s, project, generation);
    true
}

fn reconcile(s: &mut State, project: &str, generation: u64) {
    let files: std::collections::HashSet<crate::layout::FileRef> = s.layout.groups.iter().flat_map(|g| &g.tabs).filter_map(|t| match t { Tab::File(f) => Some(f.clone()), _ => None }).collect();
    for file in files {
        let key = file.id();
        if s.editor.bufs.get(&key).is_some_and(|b| b.dirty()) { continue; }
        #[cfg(target_os = "macos")]
        if crate::local_file::load(s, file.clone()) { continue; }
        if crate::editor::is_video(&file.path) {
            crate::editor::load_video(s, file, generation);
            continue;
        }
        if crate::editor::is_image(&file.path) {
            s.docs.files.insert(key, crate::layout::FileDoc::Image(crate::layout::ImageDoc {
                image: None, mime: crate::editor::mime_for(&file.path), size: None, error: None,
            }));
            crate::editor::load_image(s, file, generation);
            continue;
        }
        let mut url = format!("/api/project/{}/file?path={}", crate::panes::encode(&file.project), crate::panes::encode(&file.path));
        if let Some(id) = crate::editor::session_for_root(s, &file.project, &file.root) { url.push_str(&format!("&session={}", crate::panes::encode(&id))); }
        net::send_detailed(&s.handle, "GET", url, None, move |s: &mut State, result, _| {
            if s.layout_store.generation != generation { return; }
            if s.editor.bufs.get(&key).is_some_and(|b| b.dirty()) { return; }
            if !s.layout.groups.iter().any(|g| g.tabs.contains(&Tab::File(file.clone()))) { return; }
            match result {
                Err(e) if crate::editor::not_text(&e) => {
                    s.editor.bufs.remove(&key);
                    s.docs.files.insert(key, crate::layout::FileDoc::Info(crate::editor::file_info(&e)));
                }
                Err(_) => {
                    s.docs.files.remove(&key);
                    s.editor.bufs.remove(&key);
                    s.layout.retain_tabs(|t| t != &Tab::File(file.clone()));
                    crate::layout::follow(s);
                }
                Ok(value) => {
                    let result = Ok(value);
                    let text = result.as_ref().map(|v| v.get("content").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned()).unwrap_or_default();
                    crate::editor::loaded(s, file.clone(), &result);
                    s.docs.files.insert(key, crate::layout::FileDoc::Text(text));
                }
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
    let has_browser = s.layout.groups.iter().any(|g| g.tabs.iter().any(|t| matches!(t, Tab::Browser(_))));
    if has_browser {
        net::send(&s.handle, "GET", "/api/browser/tabs", None, move |s: &mut State, result, _| {
            if s.layout_store.generation != generation { return; }
            if let Ok(value) = result {
                s.resources.tabs = crate::resources::parse_tabs(&value);
            }
            let keep: std::collections::HashSet<String> = s.resources.tabs.iter().map(|t| t.id.clone()).collect();
            s.layout.retain_tabs(|t| match t {
                Tab::Browser(id) => keep.contains(id),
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
    #[cfg(target_os = "macos")]
    #[test]
    fn restored_local_tabs_require_a_fresh_picker_grant_before_loading() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let file = crate::layout::FileRef { project: crate::local_file::LOCAL_PROJECT.into(), root: "/tmp".into(), path: "private.md".into() };
        s.layout.focused_mut().tabs.push(Tab::File(file.clone()));
        reconcile(&mut s, "p", 1);
        assert!(matches!(s.docs.files.get(&file.id()), Some(crate::layout::FileDoc::Error(e)) if e.contains("picker")));
        assert!(!s.editor.bufs.contains_key(&file.id()));
    }
    #[test]
    fn keys_do_not_alias_projects_and_worktrees() {
        assert_ne!(key("a.b", "c"), key("a", "b.c"));
        assert_ne!(key("p", "main"), key("p", "/tmp/worktree"));
    }
}
