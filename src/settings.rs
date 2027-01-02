//! Settings, drawn from the manifest's `[[settings.rail]]` and `[[settings.section]]` (the rows the TUI
//! shows too). Core-scope rows read and write `GET/PATCH /api/config`; client rows are this window's.

use std::collections::HashMap;

use rune::{El, Icon, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{Kit, ScrollBar, Select, SelectAppearance, Switch, TextArea, TextInput};
use serde_json::{Value, json};

use crate::app::{self, State};
use crate::commands::{self, all, key_label, manifest};
use crate::metrics as metrics;
use crate::net;
use crate::phone_style;
use crate::theme::{Tokens, settings_editor_kit, settings_kit};
use crate::ui::{BASE, BASE_MED, META, MONO};

/// A Settings page's heading: the section title, not a dialog title bar.
const PAGE_TITLE: rune::TextStyle = rune::TextStyle::new(24.0, 400.0).lh(32.0);
const SECTION_TITLE: rune::TextStyle = rune::TextStyle::new(15.0, 500.0).lh(22.0);
/// The content column: centred, with room for a label and its control beside it.
const PAGE_W: f32 = 720.0;
const RAIL_W: f32 = 272.0;
const ROW_MIN_H: f32 = 52.0;
const GROUP_RADIUS: f32 = 12.0;
const CONTROL_H: f32 = 32.0;
/// The API version this client understands, shown in About (NSH reports its own the same way).
const CLIENT_API: (u32, u32) = (1, 8);
const DEFAULT_DUPLEX_URL: &str = "ws://127.0.0.1:8765/voice";

#[derive(Default, serde::Serialize, serde::Deserialize, PartialEq, Debug)]
#[serde(default)]
struct ClientPrefs {
    dark: Option<bool>,
    left_open: Option<bool>,
    right_open: Option<bool>,
    right_section: Option<String>,
    show_archived: Option<bool>,
    show_automation_runs: Option<bool>,
    all_projects: Option<bool>,
    option_key: Option<bool>,
    notification_sounds: Option<bool>,
    wake: Option<bool>,
    wake_nexus: Option<bool>,
    wake_hey_nexus: Option<bool>,
    wake_sensitivity: Option<String>,
    turn_rail: Option<bool>,
    scrollbar: Option<bool>,
    anchor_prompt: Option<bool>,
    zoom: Option<f32>,
    auto_save: Option<String>,
    general: Option<bool>,
    project: Option<String>,
    board_open: Option<bool>,
}

#[cfg(not(target_arch = "wasm32"))]
fn prefs_path() -> Option<std::path::PathBuf> {
    std::env::var_os("NEXUS10_HOME").map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".nexus")))
        .map(|home| home.join("rune-prefs.json"))
}

#[cfg(not(target_arch = "wasm32"))]
fn read_prefs() -> Option<String> { std::fs::read_to_string(prefs_path()?).ok() }

#[cfg(not(target_arch = "wasm32"))]
fn write_prefs(value: &str) -> Result<(), String> {
    let path = prefs_path().ok_or("NEXUS10_HOME and HOME are not set")?;
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    std::fs::write(path, value).map_err(|e| e.to_string())
}

#[cfg(target_arch = "wasm32")]
fn storage_call(method: &str, args: &[wasm_bindgen::JsValue]) -> Option<wasm_bindgen::JsValue> {
    use wasm_bindgen::{JsCast, JsValue};
    let storage = js_sys::Reflect::get(&JsValue::from(web_sys::window()?), &JsValue::from_str("localStorage")).ok()?;
    let function: js_sys::Function = js_sys::Reflect::get(&storage, &JsValue::from_str(method)).ok()?.dyn_into().ok()?;
    let array = js_sys::Array::new();
    for arg in args { array.push(arg); }
    function.apply(&storage, &array).ok()
}

#[cfg(target_arch = "wasm32")]
fn read_prefs() -> Option<String> {
    storage_call("getItem", &["nexus.rune.prefs".into()])?.as_string()
}

#[cfg(target_arch = "wasm32")]
fn write_prefs(value: &str) -> Result<(), String> {
    storage_call("setItem", &["nexus.rune.prefs".into(), value.into()]).ok_or_else(|| "Browser storage is unavailable".to_owned())?;
    Ok(())
}

pub fn restore_prefs(s: &mut State) {
    if let Some(p) = read_prefs().and_then(|v| serde_json::from_str::<ClientPrefs>(&v).ok()) {
        s.dark = p.dark;
        s.left_open = p.left_open.unwrap_or(s.left_open);
        s.right_open = p.right_open.unwrap_or(s.right_open);
        match p.right_section.as_deref() {
            Some("inspector") => s.right_inspector = true,
            _ => {}
        }
        s.show_archived = p.show_archived.unwrap_or(s.show_archived);
        s.show_automation_runs = p.show_automation_runs.unwrap_or(s.show_automation_runs);
        s.phone.all_projects = p.all_projects.unwrap_or(s.phone.all_projects);
        s.voice.option_key = p.option_key;
        s.voice.notification_sounds = p.notification_sounds;
        s.wake.settings.enabled = p.wake;
        s.wake.settings.nexus = p.wake_nexus;
        s.wake.settings.hey_nexus = p.wake_hey_nexus;
        s.wake.settings.sensitivity = p.wake_sensitivity;
        s.rail_on = p.turn_rail.unwrap_or(s.rail_on);
        s.scrollbar_on = p.scrollbar.unwrap_or(s.scrollbar_on);
        s.anchor_prompt_on = p.anchor_prompt.unwrap_or(s.anchor_prompt_on);
        s.zoom = crate::zoom::normalize(p.zoom.unwrap_or(s.zoom));
        s.file_tabs.auto_save = p.auto_save.as_deref().map(crate::editor::tabs::AutoSave::parse).unwrap_or_default();
        s.general = p.general.unwrap_or(false);
        if let Some(project) = p.project.filter(|p| !p.is_empty()) { s.project = Some(project); }
        s.board.open = p.board_open.unwrap_or(false);
    }
    s.saved_prefs = prefs_json(s);
}

fn prefs_json(s: &State) -> String {
    let p = ClientPrefs {
        dark: s.dark, left_open: Some(s.left_open), right_open: Some(s.right_open),
        right_section: Some(if s.right_inspector { "inspector" } else { "context" }.into()),
        show_archived: Some(s.show_archived), show_automation_runs: Some(s.show_automation_runs),
        all_projects: Some(s.phone.all_projects), option_key: s.voice.option_key,
        notification_sounds: s.voice.notification_sounds, wake: s.wake.settings.enabled,
        wake_nexus: s.wake.settings.nexus, wake_hey_nexus: s.wake.settings.hey_nexus,
        wake_sensitivity: s.wake.settings.sensitivity.clone(),
        turn_rail: Some(s.rail_on), scrollbar: Some(s.scrollbar_on), anchor_prompt: Some(s.anchor_prompt_on),
        zoom: Some(s.zoom),
        auto_save: Some(s.file_tabs.auto_save.key().to_owned()),
        general: if s.is_phone() { None } else { Some(s.general) },
        project: if s.is_phone() { None } else { s.project.clone() },
        board_open: if s.is_phone() { None } else { Some(s.board.open) },
    };
    serde_json::to_string(&p).unwrap_or_default()
}

pub fn save_changed_prefs(s: &mut State) {
    let value = prefs_json(s);
    if value == s.saved_prefs { return; }
    if let Err(e) = write_prefs(&value) {
        s.notice = Some(format!("Could not save client preferences: {e}"));
    } else {
        s.saved_prefs = value;
    }
}

/// The Core config path behind a core-scope row.
fn config_path(id: &str) -> Option<&'static str> {
    Some(match id {
        "appearance.animations" => "ui.reduced_motion",
        "appearance.timeline_detail" => "ui.detail",
        "appearance.time_format" => "ui.time_format",
        "tools.default_permission" => "defaults.permission",
        "tools.defaults" => "tools.disabled",
        "tools.pwa" => "pwa.enabled",
        "lsp.enabled" => "lsp.enabled",
        "workers.antigravity" => "workers.antigravity",
        "browser.always_allow_user" => "browser.always_allow_user",
        "browser.show_window" => "browser.show_window",
        "browser.engine" => "browser.engine",
        "browser.open_links" => "links.open_in",
        "browser.user_browser" => "browser.user_browser",
        "browser.user_browser_path" => "browser.user_browser_path",
        "browser.user_browser_profile" => "browser.user_browser_profile",
        "mcp.full_definitions" => "mcp.full_definitions",
        "mcp.max_listed_tools" => "mcp.max_listed_tools",
        "context.usage_refresh_minutes" => "usage.refresh_minutes",
        "context.handoff_percent" => "context.handoff_percent",
        "context.title_models" => "context.title_models",
        "agents.default_root" => "defaults.agent",
        "agents.default_effort" => "defaults.effort",
        "manager.enabled" => "manager.enabled",
        "manager.mode" => "manager.mode",
        "manager.duplex_url" => "manager.duplex_url",
        "manager.live_warm" => "manager.live_warm",
        "manager.effort" => "manager.effort",
        "manager.model" => "manager.model",
        "manager.fallback_model" => "manager.fallback_model",
        "dictation.wake_acknowledgements" => "wake.acknowledgements",
        "dictation.tts_voice" => "speech.voice",
        _ => return None,
    })
}

pub(crate) fn config_value<'a>(s: &'a State, path: &str) -> Option<&'a Value> {
    let c = s.config.as_ref()?;
    path.split('.').try_fold(&c["values"], |v, k| v.get(k))
}

pub fn init_text(s: &mut State) {
    for id in ["context.title_models", "dictation.wake_acknowledgements", "manager.model", "manager.fallback_model", "manager.duplex_url", "browser.user_browser_path", "browser.user_browser_profile"] {
        let value = info(s, id);
        s.settings_text.entry(id.to_owned()).or_insert_with(|| rune::TextEdit::new(value));
    }
    let value = config_value(s, "mcp.max_listed_tools").and_then(Value::as_i64).unwrap_or(25).to_string();
    s.settings_text.entry("mcp.max_listed_tools".into()).or_insert_with(|| rune::TextEdit::new(value));
}

fn mcp_limit(input: &str) -> Option<i64> {
    let input = input.trim();
    if input.is_empty() { return None; }
    let n: f64 = input.parse().ok()?;
    n.is_finite().then(|| n.round().clamp(1.0, 1000.0) as i64)
}

fn save_mcp_limit(s: &mut State) {
    let value = s.settings_text.get("mcp.max_listed_tools").and_then(|edit| mcp_limit(&edit.text));
    let Some(value) = value else { s.notice = Some("Enter a number from 1 to 1000.".into()); return; };
    s.settings_text.insert("mcp.max_listed_tools".into(), rune::TextEdit::new(value.to_string()));
    app::set_config(s, "mcp.max_listed_tools", json!(value));
}

fn text_value(id: &str, text: &str) -> Value {
    if id == "context.title_models" || id == "dictation.wake_acknowledgements" {
        json!(text.split(',').map(str::trim).filter(|v| !v.is_empty()).collect::<Vec<_>>())
    } else if id == "manager.duplex_url" {
        let url = text.trim();
        json!(if url.is_empty() { DEFAULT_DUPLEX_URL } else { url })
    } else {
        json!(text.trim())
    }
}

fn save_text(s: &mut State, id: &str) {
    if let (Some(path), Some(edit)) = (config_path(id), s.settings_text.get(id)) {
        let value = text_value(id, &edit.text);
        app::set_config(s, path, value);
    }
}

fn saved_text(s: &State, id: &str) -> String {
    if id == "mcp.max_listed_tools" {
        config_value(s, "mcp.max_listed_tools").and_then(Value::as_i64).unwrap_or(25).to_string()
    } else {
        info(s, id)
    }
}

fn revert_text(s: &mut State, id: &str) {
    let saved = saved_text(s, id);
    s.settings_text.insert(id.to_owned(), rune::TextEdit::new(saved));
}

fn text_row(edit: &rune::TextEdit, id: &str, label: &str, s: &State, t: &Tokens, k: &Kit) -> El {
    let saved = saved_text(s, id);
    let dirty = edit.text != saved;
    let edit_id = id.to_owned();
    let submit_id = id.to_owned();
    let revert_id = id.to_owned();
    let button_id = id.to_owned();
    let field = TextInput::new(edit).label(label.to_owned()).text_style(BASE).height(CONTROL_H)
        .on_edit(move |s: &mut State| s.settings_text.get_mut(&edit_id).expect("settings text initialized"))
        .on_submit(move |s: &mut State, _| save_text(s, &submit_id))
        .on_key(move |s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
            if ev.key != rune::Key::Escape { return false; }
            let saved = saved_text(s, &revert_id);
            let differs = s.settings_text.get(&revert_id).is_some_and(|e| e.text != saved);
            if differs { revert_text(s, &revert_id); true } else { false }
        })
        .build(k);
    let phone = s.is_phone();
    let field = if phone { field.grow(1.0).shrink().min_w(0.0).min_h(44.0) } else { field.w(260.0) };
    let mut r = row().w_full().gap(8.0).center_y().child(field);
    if dirty {
        let key = format!("{id}-save");
        r = r.child(if phone {
            phone_button("Save", &key, phone_style::Kind::Filled, t, s).on_press(move |s: &mut State| save_text(s, &button_id))
        } else {
            secondary_button("Save".into(), key, t, move |s: &mut State| save_text(s, &button_id))
        });
    }
    r
}

/// Read everything the Settings rows show.
pub fn load(s: &mut State) {
    s.settings_text.clear();
    s.settings_text.insert("mcp.address".into(), rune::TextEdit::new(""));
    app::load_config(s);
    app::load_manager(s);
    for (key, path) in [("provider", "/api/provider"), ("services", "/api/services"), ("voice", "/api/voice"), ("browser", "/api/browser"), ("info", "/api/info")] {
        net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| { if let Ok(v) = r { s.settings_data.insert(key, v); } });
    }
    let project = s.project.clone().unwrap_or_default();
    load_mcp(s);
    net::send(&s.handle, "GET", format!("/api/agent?project={project}"), None, |s: &mut State, r, _| { if let Ok(v) = r { s.settings_data.insert("agents", v); } });
    if !s.is_phone() { crate::lsp_settings::open(s); }
    for key in ["manager.memory", "manager.soul"] {
        let doc = if key == "manager.soul" { "soul" } else { "memory" };
        net::send(&s.handle, "GET", format!("/api/manager/{doc}"), None, move |s: &mut State, r, _| {
            if let Ok(v) = r { s.settings_data.insert(key, v); s.model.bump(); }
        });
    }
}

fn load_mcp(s: &mut State) {
    net::send(&s.handle, "GET", "/api/mcp", None, |s: &mut State, r, _| match r {
        Ok(v) => { s.settings_data.insert("mcp", v); }, Err(e) => s.notice = Some(format!("MCP: {e}")),
    });
    if let Some(project) = s.project.clone() {
        net::send(&s.handle, "GET", format!("/api/project/{project}/mcp"), None, |s: &mut State, r, _| match r {
            Ok(v) => { s.settings_data.insert("mcp_project", v); }, Err(e) => s.notice = Some(format!("Project MCP: {e}")),
        });
    } else { s.settings_data.remove("mcp_project"); }
}

fn mcp_base(scope: &str) -> String {
    if scope == "global" { "/api/mcp".into() } else { format!("/api/project/{scope}/mcp") }
}

fn mcp_header_body(input: &str) -> Option<Value> {
    let (name, value) = input.split_once(':')?;
    let (name, value) = (name.trim(), value.trim());
    if name.is_empty() || value.is_empty() { return None; }
    Some(json!({"entry": {"headers": {name: value}}}))
}

fn mcp_add_body(address: &str) -> Option<Value> {
    let address = address.trim();
    (address.starts_with("https://") || address.starts_with("http://"))
        .then(|| json!({"entry": {"url": address}}))
}

fn mcp_toggle_body(enabled: bool) -> Value {
    json!({"entry": {"enabled": if enabled { json!(false) } else { Value::Null }}})
}

fn mcp_write(s: &mut State, method: &'static str, path: String, body: Option<Value>, close: bool) {
    let login_server = path.strip_suffix("/login").and_then(|p| p.rsplit('/').next()).map(str::to_owned);
    net::send(&s.handle, method, path, body, move |s: &mut State, r, _| {
        match r {
            Ok(mut v) => {
                if method == "DELETE" && login_server.is_none() { s.settings_data.remove("mcp_ui"); }
                if close {
                    let scope = s.settings_data.get("mcp_ui").and_then(|ui| ui["scope"].as_str()).unwrap_or("global").to_owned();
                    if let Some(name) = v["server"].as_str() {
                        s.settings_data.insert("mcp_ui", json!({"action":"detail", "scope":scope, "name":name}));
                    } else { s.settings_data.remove("mcp_ui"); }
                }
                if v["status"].is_string() {
                    if v["server"].is_null() { if let Some(name) = &login_server { v["server"] = json!(name); } }
                    s.settings_data.insert("mcp_login", v);
                } else if login_server.is_some() && method == "DELETE" { s.settings_data.remove("mcp_login"); }
                load_mcp(s);
            }
            Err(e) => s.notice = Some(format!("MCP: {e}")),
        }
    });
}

pub fn mcp_event(s: &mut State, event: &Value) {
    if event["type"] == "mcp.login" {
        if let Some(v) = event.get("data") { s.settings_data.insert("mcp_login", v.clone()); }
    }
    load_mcp(s);
}

fn mcp_add(s: &mut State, scope: &str) {
    let address = s.settings_text.get("mcp.address").map(|e| e.text.trim().to_owned()).unwrap_or_default();
    let Some(body) = mcp_add_body(&address) else { s.notice = Some("The address must start with https://".into()); return; };
    mcp_write(s, "POST", mcp_base(scope), Some(body), true);
}

fn mcp_page(s: &State, _k: &Kit, t: &Tokens) -> El {
    let mut c = col().w_full().gap(16.0);
    let mut add = row().w_full().gap(8.0).flex_wrap();
    for (label, scope) in [("Add a remote server", "global".to_owned()), ("Add to this project", s.project.clone().unwrap_or_default())] {
        if scope.is_empty() { continue; }
        add = add.child(secondary_button(label.into(), format!("mcp-add-{scope}"), t, move |s| {
            s.settings_text.insert("mcp.address".into(), rune::TextEdit::new(""));
            s.settings_data.insert("mcp_ui", json!({"action":"add", "scope":scope}));
        }));
    }
    c = c.child(add);
    let mut servers = group(t);
    let mut any_server = false;
    let mut first = true;
    for (key, scope) in [("mcp", "global".to_owned()), ("mcp_project", s.project.clone().unwrap_or_default())] {
        if scope.is_empty() { continue; }
        let Some(data) = s.settings_data.get(key) else { continue };
        if let Some(error) = data["error"].as_str() {
            if !first { servers = servers.child(divider(t)); }
            first = false;
            servers = servers.child(row().w_full().px(16.0).py(12.0)
                .child(text(error.to_owned()).font(META).color(t.muted).wrap()));
        }
        for server in data["servers"].as_array().into_iter().flatten().filter(|v| v["server"] != "(file)") {
            any_server = true;
            let name = server["server"].as_str().unwrap_or_default();
            let state = server["state"].as_str().unwrap_or("unknown");
            let name_owned = name.to_owned();
            let row_scope = scope.clone();
            if !first { servers = servers.child(divider(t)); }
            first = false;
            let tone = if matches!(state, "connected" | "running" | "ready") { t.success } else { t.muted };
            servers = servers.child(row().key(format!("mcp-open-{scope}-{name}")).w_full().min_h(52.0).px(16.0).gap(10.0).center_y()
                .role("button").label(format!("{name} · {state}")).hover_fill(t.hover)
                .child(status_dot(Some(tone), 7.0))
                .child(text(name.to_owned()).font(BASE_MED).color(t.text).grow(1.0).shrink().min_w(0.0).truncate())
                .child(text(display_option(state)).font(META).color(t.muted))
                .child(icon(&crate::icons::CHEVRON_RIGHT, 14.0).color(t.faint))
                .on_press(move |s: &mut State| {
                    s.settings_data.insert("mcp_ui", json!({"action":"detail", "scope":row_scope, "name":name_owned}));
                }));
        }
    }
    // The empty state says what a server needs, not just that there are none (NSH's McpPage).
    let loaded = s.settings_data.contains_key("mcp") && (s.project.is_none() || s.settings_data.contains_key("mcp_project"));
    if loaded && !any_server {
        if !first { servers = servers.child(divider(t)); }
        servers = servers.child(row().w_full().px(16.0).py(14.0)
            .child(text("No MCP servers yet. A remote one needs only its address; local ones are added with `nexus config import-mcp`.")
                .font(META).color(t.muted).wrap().key("mcp-empty")));
    }
    if loaded { c = c.child(servers); }
    c
}

fn mcp_detail(s: &State, server: &Value, scope: &str, k: &Kit, t: &Tokens) -> El {
            let name = server["server"].as_str().unwrap_or_default();
            let base = format!("{}/{name}", mcp_base(scope));
            let state = server["state"].as_str().unwrap_or("unknown");
            let enabled = server["enabled"] != false;
            let mut card = col().w_full().gap(6.0)
                .child(text(format!("{} · {}", display_option(state), if scope == "global" { "every project" } else { "this project" })).font(BASE_MED).color(t.text));
            if let Some(url) = server["url"].as_str() { card = card.child(text(url.to_owned()).font(META).color(t.muted).wrap()); }
            if let Some(error) = server["error"].as_str() { card = card.child(text(error.to_owned()).font(META).color(t.muted).wrap()); }
            let toggle = base.clone();
            card = card.child(provider_button(if enabled { "Switch off" } else { "Switch on" }.into(), format!("mcp-toggle-{name}"), t,
                move |s| mcp_write(s, "PATCH", toggle.clone(), Some(mcp_toggle_body(enabled)), false)));
            let restart = format!("{base}/restart");
            card = card.child(provider_button("Restart".into(), format!("mcp-restart-{name}"), t,
                move |s| mcp_write(s, "POST", restart.clone(), Some(json!({})), false)));
            if matches!(server["transport"].as_str(), Some("http" | "sse")) {
                if let Some(names) = server["header_names"].as_array().filter(|v| !v.is_empty()) {
                    let names = names.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
                    card = card.child(text(format!("headers {names} (values never shown)")).font(META).color(t.muted));
                }
                let field = format!("mcp.header.{scope}.{name}");
                if let Some(edit) = s.settings_text.get(&field) {
                    let edit_field = field.clone();
                    let save_field = field.clone();
                    let path = base.clone();
                    card = card.child(TextInput::new(edit).secure().label("Header (Name: value)").text_style(BASE)
                        .on_edit(move |s: &mut State| s.settings_text.get_mut(&edit_field).expect("header initialized"))
                        .build(k).w_full())
                        .child(provider_button("Save header".into(), format!("mcp-header-save-{name}"), t, move |s| {
                            let body = s.settings_text.get(&save_field).and_then(|e| mcp_header_body(&e.text));
                            if let Some(body) = body {
                                s.settings_text.remove(&save_field);
                                mcp_write(s, "PATCH", path.clone(), Some(body), false);
                            } else { s.notice = Some("Write the header as Name: value".into()); }
                        }));
                    if scope != "global" { card = card.child(text("This file may be committed: write a secret as ${env:NAME}, not the value.").font(META).color(t.muted).wrap()); }
                } else {
                    card = card.child(provider_button("Add a header".into(), format!("mcp-header-{name}"), t, move |s| {
                        s.settings_text.insert(field.clone(), rune::TextEdit::new(""));
                    }));
                }
            }
            let confirm = format!("mcp-remove:{scope}:{name}");
            if s.settings_confirm.as_deref() == Some(confirm.as_str()) {
                let path = base.clone();
                card = card.child(text("Remove this server? Running sessions keep their servers.").font(META).color(t.muted).wrap())
                    .child(provider_button("Confirm remove".into(), format!("mcp-confirm-remove-{name}"), t, move |s| { s.settings_confirm = None; mcp_write(s, "DELETE", path.clone(), None, false); }));
            } else {
                card = card.child(provider_button("Remove".into(), format!("mcp-remove-{name}"), t, move |s| s.settings_confirm = Some(confirm.clone())));
            }
            if server["oauth"] == true && matches!(server["transport"].as_str(), Some("http" | "sse")) {
                let path = format!("{base}/login");
                card = card.child(provider_button("Sign in".into(), format!("mcp-login-{name}"), t, move |s| mcp_write(s, "POST", path.clone(), Some(json!({})), false)));
                if let Some(login) = s.settings_data.get("mcp_login").filter(|v| v["server"] == name) {
                    if let Some(url) = login["verification_uri"].as_str() {
                        let url = url.to_owned();
                        card = card.child(el().role("button").label("Open sign-in link").child(text(url.clone()).font(BASE).color(t.text).wrap())
                            .on_press(move |s: &mut State, tx: &mut Tx| { if let Err(e) = tx.open_url(&url) { s.notice = Some(e.to_string()); } }));
                    }
                    if let Some(msg) = login["message"].as_str() { card = card.child(text(msg.to_owned()).font(META).color(t.muted).wrap()); }
                    let path = format!("{base}/login");
                    card = card.child(provider_button("Cancel sign-in / sign out".into(), format!("mcp-logout-{name}"), t, move |s| mcp_write(s, "DELETE", path.clone(), None, false)));
                }
            }
            if let Some(command) = server["command"].as_str() { card = card.child(text(format!("{command} · {} arguments", server["arg_count"].as_u64().unwrap_or(0))).font(META).color(t.muted)); }
            card.child(provider_button("Close".into(), "mcp-detail-close".into(), t, |s| { s.settings_data.remove("mcp_ui"); }))
}

fn mcp_dialogs(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(ui) = s.settings_data.get("mcp_ui") else { return };
    let scope = ui["scope"].as_str().unwrap_or("global");
    if ui["action"] == "add" {
        let Some(edit) = s.settings_text.get("mcp.address") else { return };
        let enter_scope = scope.to_owned();
        let button_scope = enter_scope.clone();
        let input = TextInput::new(edit).label("MCP server address").text_style(BASE)
            .on_edit(|s: &mut State| s.settings_text.get_mut("mcp.address").expect("MCP address initialized"))
            .on_submit(move |s: &mut State, _| mcp_add(s, &enter_scope)).build(k).key("mcp-address").w_full();
        let note = if scope == "global" { "MCP server address (https://…)" } else { "MCP server address, added to this project (https://…). It is written to .mcp.json, which may be committed." };
        let content = col().w_full().px(16.0).gap(10.0).child(text(note).font(META).color(t.muted).wrap()).child(input);
        let footer = crate::dialog_footer::actions(t, vec![
            crate::dialog_footer::button("Cancel", rune_kit::ButtonVariant::Ghost)
                .on_press(|s: &mut State| { s.settings_data.remove("mcp_ui"); }).build(k).key("mcp-cancel"),
            crate::dialog_footer::button("Add", rune_kit::ButtonVariant::Neutral)
                .on_press(move |s: &mut State| mcp_add(s, &button_scope)).build(k).key("mcp-add-confirm"),
        ]);
        rune_kit::Dialog::new("mcp-add-modal", "Add MCP server").open(true).width(440.0).fit()
            .on_close(|s: &mut State| { s.settings_data.remove("mcp_ui"); }).child(content).footer(footer).build(k, layer);
    } else if ui["action"] == "detail" {
        let name = ui["name"].as_str().unwrap_or_default();
        let key = if scope == "global" { "mcp" } else { "mcp_project" };
        if let Some(server) = s.settings_data.get(key).and_then(|v| v["servers"].as_array()).into_iter().flatten().find(|v| v["server"] == name) {
            rune_kit::Dialog::new("mcp-detail", format!("{name} server")).open(true).width(560.0).fit()
                .on_close(|s: &mut State| { s.settings_data.remove("mcp_ui"); })
                .child(col().w_full().px(16.0).pb(12.0).max_h(580.0).scroll(ScrollSpec::default())
                    .child(mcp_detail(s, server, scope, k, t)).scroll_bar_styled(crate::theme::scroll_style(t)))
                .build(k, layer);
        }
    }
}

fn reload_providers(s: &mut State) {
    net::send(&s.handle, "GET", "/api/provider", None, |s: &mut State, r, _| {
        if let Ok(v) = r {
            s.settings_data.insert("provider", v);
            crate::app::refresh_catalog(s);
            crate::accounts::refresh_usage(s);
        }
    });
}

pub fn poll_provider(s: &mut State) {
    let Some(id) = s.provider_detail.clone() else { return };
    if s.provider_logins.get(&id).and_then(|v| v["status"].as_str()) != Some("pending") { return; }
    net::send(&s.handle, "GET", format!("/api/provider/{id}/login"), None, move |s: &mut State, r, _| {
        if let Ok(v) = r {
            if matches!(v["status"].as_str(), Some("connected" | "signed_out")) { reload_providers(s); }
            s.provider_logins.insert(id, v);
        }
    });
}

pub fn provider_event(s: &mut State, event: &Value) {
    if let Some(data) = event.get("data") {
        if let Some(id) = data["provider"].as_str() { s.provider_logins.insert(id.to_owned(), data.clone()); }
        if matches!(data["status"].as_str(), Some("connected" | "signed_out")) { reload_providers(s); }
    }
}

fn provider_login(s: &mut State, id: &str, method: &str, key: Option<String>) {
    let id = id.to_owned();
    let key_login = method == "api_key";
    let mut body = json!({"method": method});
    if let Some(key) = key { body["api_key"] = json!(key); }
    net::send(&s.handle, "POST", format!("/api/provider/{id}/login"), Some(body), move |s: &mut State, r, _| {
        match r {
            Ok(v) => { if key_login { s.provider_key = rune::TextEdit::new(""); s.provider_keying = false; } s.provider_logins.insert(id.clone(), v); reload_providers(s); }
            Err(e) => { s.provider_logins.insert(id.clone(), json!({"status":"failed", "message":e})); }
        }
    });
}

fn provider_disconnect(s: &mut State, id: &str) {
    let id = id.to_owned();
    net::send(&s.handle, "DELETE", format!("/api/provider/{id}/login"), None, move |s: &mut State, r, _| {
        match r {
            Ok(_) => {
                s.provider_logins.remove(&id);
                // Core drops an account whose first sign-in is cancelled.
                if crate::accounts::row_of(s, &id).is_some_and(crate::accounts::is_pending) && s.provider_detail.as_ref() == Some(&id) {
                    s.provider_detail = None;
                }
                reload_providers(s);
            }
            Err(e) => s.notice = Some(e),
        }
    });
}

pub fn open_provider(s: &mut State, id: String) {
    s.provider_detail = Some(id.clone());
    s.provider_keying = false;
    s.provider_key = rune::TextEdit::new("");
    s.account_ui.rename = None;
    s.account_ui.error = None;
    net::send(&s.handle, "GET", format!("/api/provider/{id}/login"), None, move |s: &mut State, r, _| {
        if let Ok(v) = r { s.provider_logins.insert(id, v); }
    });
}

fn provider_button(label: String, key: String, t: &Tokens, on: impl Fn(&mut State) + 'static) -> El {
    secondary_button(label, key, t, on)
}

/// Settings buttons share one secondary look: panel fill, hairline border, text ink, hover tint.
/// The accent is kept for the one primary action a confirmation offers.
fn secondary_button(label: String, key: String, t: &Tokens, on: impl Fn(&mut State) + 'static) -> El {
    el().key(key).h(30.0).px(12.0).w_fit().center().radius(metrics::RADIUS_CONTROL).gap(6.0)
        .fill(t.panel).border(1.0, t.border).hover_fill(t.raised).role("button").label(label.clone())
        .child(text(label).font(BASE).color(t.text)).on_press(on)
}

fn primary_button(label: String, key: String, t: &Tokens, on: impl Fn(&mut State) + 'static) -> El {
    primary_button_state(label, key, t, true, on)
}

fn primary_button_state(label: String, key: String, t: &Tokens, enabled: bool, on: impl Fn(&mut State) + 'static) -> El {
    let b = el().key(key).h(30.0).px(12.0).w_fit().center().radius(metrics::RADIUS_CONTROL).gap(6.0)
        .fill(t.accent).border(1.0, t.accent).hover_fill(t.accent.mix(t.text, 0.08)).role("button").label(label.clone())
        .child(text(label).font(BASE_MED).color(t.on_accent));
    if enabled { b.on_press(on) } else { b.disabled(true).opacity(0.45) }
}

fn secondary_button_tx(label: String, key: String, t: &Tokens, on: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    el().key(key).h(30.0).px(12.0).w_fit().center().radius(metrics::RADIUS_CONTROL).gap(6.0)
        .fill(t.panel).border(1.0, t.border).hover_fill(t.raised).role("button").label(label.clone())
        .child(text(label).font(BASE).color(t.text)).on_press(on)
}

pub(crate) fn secondary_action(label: String, key: String, t: &Tokens, enabled: bool, on: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let b = el().key(key).h(30.0).px(12.0).w_fit().center().radius(metrics::RADIUS_CONTROL).gap(6.0)
        .fill(t.panel).border(1.0, t.border).hover_fill(t.raised).role("button").label(label.clone())
        .child(text(label).font(BASE).color(t.text));
    if enabled { b.on_press(on) } else { b.disabled(true).opacity(0.45) }
}

/// A quiet text link, as the settings design uses for back and close controls.
fn link_button(label: String, key: String, t: &Tokens, on: impl Fn(&mut State) + 'static) -> El {
    el().key(key).w_fit().h(24.0).px(metrics::SPACE_1).center().radius(metrics::RADIUS_CONTROL).hover_fill(t.hover).role("button").label(label.clone())
        .child(text(label).font(BASE).color(t.accent)).on_press(on)
}

fn quiet_button(label: String, key: String, t: &Tokens, destructive: bool, on: impl Fn(&mut State) + 'static) -> El {
    let glyph = text(label.clone()).font(BASE).color(t.muted);
    let glyph = if destructive { glyph.group_color(t.error) } else { glyph };
    el().key(key).h(28.0).px(6.0).center().radius(metrics::RADIUS_CONTROL).hover_group()
        .hover_fill(if destructive { t.del_bg } else { t.hover }).role("button").label(label)
        .child(glyph).on_press(on)
}

/// A provider's state as NSH and the TUI summarise it: connected (or `using $KEY`), its model count,
/// whether an API key is one way to connect, and whether the provider is unverified.
fn provider_status(s: &State, p: &Value) -> String {
    let id = p["id"].as_str().unwrap_or_default();
    let connected = p["connected"].as_bool().unwrap_or(false);
    let has_key = p["methods"].as_array().is_some_and(|m| m.iter().any(|v| v.as_str() == Some("api_key")));
    let mut parts = vec![if !connected {
        "Not connected".to_owned()
    } else if p["key_source"].as_str() == Some("env") {
        format!("Using ${}", p["key_env"].as_str().unwrap_or("KEY"))
    } else {
        "Connected".to_owned()
    }];
    if connected {
        let prefix = format!("{id}/");
        let n = s.catalog_order.iter().filter(|r| r.starts_with(&prefix)).count();
        parts.push(format!("{n} model{}", if n == 1 { "" } else { "s" }));
    } else if has_key {
        parts.push("API key".to_owned());
    }
    if p["verified"].as_bool() == Some(false) { parts.push("Unverified".to_owned()); }
    parts.join(" · ")
}

/// A provider's status as the Providers page and connect picker show it.
fn provider_row_status(s: &State, p: &Value) -> String {
    let id = p["id"].as_str().unwrap_or_default();
    match s.provider_logins.get(id).and_then(|v| v["status"].as_str()) {
        Some("pending") => "Sign-in pending · open".to_owned(),
        Some("failed") => "Sign-in failed · open".to_owned(),
        _ if crate::accounts::is_pending(p) => "Sign-in not finished".to_owned(),
        _ => provider_status(s, p),
    }
}

fn providers_in(s: &State, connected: bool) -> Vec<Value> {
    s.settings_data.get("provider").and_then(Value::as_array).into_iter().flatten()
        .filter(|p| p["id"] != "mock" && (p["connected"].as_bool() == Some(true) || crate::accounts::is_pending(p)) == connected)
        .cloned().collect()
}

fn provider_detail(s: &State, p: &Value, _k: &Kit, t: &Tokens) -> El {
    let id = p["id"].as_str().unwrap_or_default();
    let login = s.provider_logins.get(id);
    let pending = login.and_then(|v| v["status"].as_str()) == Some("pending");
    let failed = login.and_then(|v| v["status"].as_str()) == Some("failed");
    let status = if pending { "Sign-in pending · waiting for you".to_owned() }
        else if failed { "Sign-in failed · open".to_owned() }
        else if crate::accounts::is_pending(p) { "Sign-in not finished".to_owned() }
        else { provider_status(s, p) };
    let tone = if failed { t.error } else if pending || crate::accounts::is_pending(p) { t.warning } else if p["connected"] == true { t.success } else { t.muted };
    let mut c = col().w_full().gap(10.0).px(16.0).py(14.0)
        .child(status_line(status, Some(tone), t));
    if let Some(note) = p["note"].as_str() { c = c.child(text(note.to_owned()).font(META).color(t.muted).wrap()); }
    if let Some(msg) = login.and_then(|v| v["message"].as_str()) { c = c.child(text(msg.to_owned()).font(META).color(t.secondary).wrap()); }
    let mut actions = Vec::new();
    if pending {
        let has_link = login.and_then(|v| v["verification_uri"].as_str()).is_some();
        let has_code = login.and_then(|v| v["user_code"].as_str()).is_some();
        if has_link { c = c.child(text(if has_code { "Open the link and enter the code below." } else { "Open the link to sign in." }).font(META).color(t.muted).wrap()); }
        if !has_link && !has_code {
            if let Some(msg) = login.and_then(|v| v["message"].as_str()) { c = c.child(text(msg.to_owned()).font(META).color(t.muted).wrap()); }
        }
    }
    if let Some(url) = login.filter(|_| pending).and_then(|v| v["verification_uri"].as_str()) {
        let url = url.to_owned();
        let open = url.clone();
        c = c.child(el().key("provider-open-url").role("button").label("Open sign-in link").child(text(url).font(BASE).color(t.text).wrap())
            .on_press(move |s: &mut State, tx: &mut Tx| { if let Err(e) = tx.open_url(&open) { s.notice = Some(e.to_string()); } }));
    }
    if let Some(code) = login.filter(|_| pending).and_then(|v| v["user_code"].as_str()) {
        let code = code.to_owned();
        let copy = code.clone();
        c = c.child(row().gap(8.0).center_y().child(text(format!("Code: {code}")).font(BASE_MED).color(t.text))
            .child(secondary_button_tx("Copy".into(), "provider-copy-code".into(), t, move |_: &mut State, tx: &mut Tx| tx.copy(copy.clone()))));
        c = c.child(text("Waiting for authorization…").font(META).color(t.muted));
    }
    if pending || p["connected"] == true {
        if p["connected"] == true && p["key_source"].as_str() == Some("env") {
            c = c.child(text(format!("Using ${}", p["key_env"].as_str().unwrap_or("KEY"))).font(META).color(t.muted));
        }
        let id = id.to_owned();
        let label = if pending { "Cancel sign-in" } else { "Disconnect" };
        let users: Vec<String> = ["agents.models", "agents.fallbacks"].iter()
            .filter_map(|path| config_value(s, path).and_then(Value::as_object))
            .flat_map(|m| m.iter()).filter(|(_, refs)| refs.as_array().is_some_and(|a| a.iter().filter_map(Value::as_str).any(|r| r.split('/').next() == Some(id.as_str()))))
            .map(|(name, _)| name.clone()).collect();
        let confirm = format!("provider-disconnect:{id}");
        if !pending && !users.is_empty() && s.settings_confirm.as_deref() == Some(confirm.as_str()) {
            c = c.child(text(format!("Models for {} stay in their lists and are skipped while this provider is disconnected.", users.join(", "))).font(META).color(t.muted).wrap())
                .child(secondary_button("Confirm disconnect".into(), "provider-confirm-disconnect".into(), t, move |s| { s.settings_confirm = None; provider_disconnect(s, &id); }));
        } else {
            actions.push(secondary_button(label.into(), "provider-disconnect".into(), t, move |s| {
                if !pending && !users.is_empty() { s.settings_confirm = Some(confirm.clone()); } else { provider_disconnect(s, &id); }
            }));
        }
    } else if s.provider_keying {
        let save_id = id.to_owned();
        let submit_id = save_id.clone();
        c = c.child(TextInput::new(&s.provider_key).secure().label("API key").text_style(BASE)
            .on_edit(|s: &mut State| &mut s.provider_key)
            .on_submit(move |s: &mut State, _| { let key = s.provider_key.text.clone(); provider_login(s, &submit_id, "api_key", Some(key)); }).build(settings_kit(s.resolved_dark.get())).key("provider-key").w_full());
        actions.push(secondary_button("Save key".into(), "provider-key-save".into(), t, move |s| { let key = s.provider_key.text.clone(); provider_login(s, &save_id, "api_key", Some(key)); }));
        actions.push(secondary_button("Cancel".into(), "provider-key-cancel".into(), t, |s| { s.provider_key = rune::TextEdit::new(""); s.provider_keying = false; }));
    } else {
        for method in p["methods"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let method = method.to_owned();
            let id = id.to_owned();
            let label = match method.as_str() {
                "api_key" => "Add API key".to_owned(), "browser" => "Sign in with browser".to_owned(),
                "browser-long" => "Sign in with browser (1-year token)".to_owned(),
                "device" => "Sign in with a device code".to_owned(), "cli" => "Sign in with Claude Code".to_owned(),
                "cli-profile" => "Use signed-in Claude Code profile (read-only)".to_owned(),
                "local" => "Use the local server".to_owned(), _ => format!("Sign in ({method})"),
            };
            actions.push(secondary_button(label, format!("provider-method-{method}"), t, move |s| {
                if method == "api_key" { s.provider_keying = true; s.provider_key = rune::TextEdit::new(""); }
                else { provider_login(s, &id, &method, None); }
            }));
        }
        if let Some(env) = p["key_env"].as_str() { c = c.child(text(format!("Or set ${env}")).font(META).color(t.muted)); }
        if let Some(hint) = p["key_hint"].as_str() { c = c.child(text(hint.to_owned()).font(META).color(t.muted).wrap()); }
    }
    if !actions.is_empty() { c = c.child(col().w_full().gap(6.0).items_start().children(actions)); }
    if let Some(actions) = crate::accounts::detail(s, p, t) { c = c.child(actions); }
    c.child(row().w_full().pt(4.0).child(secondary_button("Close".into(), "provider-close".into(), t, |s| { s.provider_detail = None; s.provider_keying = false; s.provider_key = rune::TextEdit::new(""); })))
}

pub fn provider_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(id) = &s.provider_detail else { return };
    let Some(p) = s.settings_data.get("provider").and_then(Value::as_array).into_iter().flatten().find(|p| p["id"] == *id) else { return };
    let title = p["label"].as_str().unwrap_or(id).to_owned();
    rune_kit::Dialog::new("provider-detail", title).open(true).width(560.0).fit()
        .on_close(|s: &mut State| { if crate::accounts::cancel_rename(s) { return; } s.provider_detail = None; s.provider_keying = false; s.provider_key = rune::TextEdit::new(""); s.settings_confirm = None; })
        .child(col().w_full().px(8.0).pb(12.0).max_h(580.0).scroll(ScrollSpec::default())
            .child(provider_detail(s, p, k, t)).scroll_bar_styled(crate::theme::scroll_style(t)))
        .build(k, layer);
}

pub fn provider_connect_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    if !s.provider_connect_picker { return; }
    let providers = providers_in(s, false);
    let mut card = self::group(t).key("provider-connect-card");
    if providers.is_empty() {
        card = card.child(row().w_full().px(16.0).py(12.0)
            .child(text("All providers are connected.").font(META).color(t.muted)));
    }
    let mut first = true;
    for p in providers {
        let id = p["id"].as_str().unwrap_or_default().to_owned();
        let label = p["label"].as_str().unwrap_or(&id).to_owned();
        let status = provider_row_status(s, &p);
        let press_id = id.clone();
        if !first { card = card.child(divider(t)); }
        first = false;
        card = card.child(row().key(format!("provider-pick-{id}")).w_full().min_h(52.0).px(16.0).py(12.0).gap(10.0).center_y()
            .role("button").label(format!("Connect {label}")).hover_fill(t.hover)
            .child(col().grow(1.0).shrink().min_w(0.0).gap(3.0)
                .child(text(label).font(BASE_MED).color(t.text))
                .child(text(status).font(META).color(t.muted).truncate()))
            .child(icon(&crate::icons::CHEVRON_RIGHT, 14.0).color(t.faint))
            .on_press(move |s: &mut State| {
                s.provider_connect_picker = false;
                open_provider(s, press_id.clone());
            }));
    }
    let content = col().w_full().px(8.0).pb(12.0).gap(10.0)
        .child(card)
        .child(row().w_full().justify_end()
            .child(secondary_button("Close".into(), "provider-connect-close".into(), t, |s| { s.provider_connect_picker = false; })));
    rune_kit::Dialog::new("provider-connect-dialog", "Connect provider").open(true).width(520.0).fit()
        .on_close(|s: &mut State| { s.provider_connect_picker = false; })
        .child(content).build(k, layer);
}

fn agent_refs(s: &State, kind: &str, name: &str) -> Vec<String> {
    config_value(s, &format!("agents.{kind}")).and_then(|v| v.get(name)).and_then(Value::as_array)
        .into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn save_agent_refs(s: &mut State, kind: &str, name: &str, refs: Vec<String>) {
    let mut all = config_value(s, &format!("agents.{kind}")).and_then(Value::as_object).cloned().unwrap_or_default();
    if refs.is_empty() { all.remove(name); } else { all.insert(name.to_owned(), json!(refs)); }
    app::set_config(s, &format!("agents.{kind}"), Value::Object(all));
}

fn save_agent_effort(s: &mut State, name: &str, model: &str, effort: Option<&str>) {
    let mut all = config_value(s, "agents.efforts").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut mine = all.get(name).and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(effort) = effort { mine.insert(model.to_owned(), json!(effort)); } else { mine.remove(model); }
    if mine.is_empty() { all.remove(name); } else { all.insert(name.to_owned(), Value::Object(mine)); }
    app::set_config(s, "agents.efforts", Value::Object(all));
}

fn agent_default_effort(s: &State, name: &str) -> String {
    let effort = s.settings_data.get("agents").and_then(|v| v["agents"].as_array())
        .and_then(|agents| agents.iter().find(|a| a["name"] == name))
        .and_then(|a| a["effort"].as_str()).filter(|v| !v.is_empty());
    effort.map(|v| format!("Agent default: {v}")).unwrap_or_else(|| "Model default".into())
}

fn agent_connected(s: &State, model: &str) -> bool {
    let provider = model.split('/').next().unwrap_or_default();
    s.settings_data.get("provider").and_then(Value::as_array).into_iter().flatten()
        .any(|p| p["id"] == provider && p["connected"] == true)
}

fn step_agent_effort(s: &mut State, name: &str, model: &str, by: i32) {
    let levels = s.catalog.get(model).map(|m| m.efforts.clone()).unwrap_or_default();
    let current = config_value(s, "agents.efforts").and_then(|v| v.get(name)).and_then(|v| v.get(model)).and_then(Value::as_str);
    if levels.is_empty() { if current.is_some() { save_agent_effort(s, name, model, None); } return; }
    let at = current.and_then(|v| levels.iter().position(|x| x == v)).map_or(0, |i| i + 1);
    let next = if by > 0 { (at + 1) % (levels.len() + 1) } else { at.saturating_sub(1) };
    if next != at { save_agent_effort(s, name, model, next.checked_sub(1).map(|i| levels[i].as_str())); }
}

fn change_builtin_agent(s: &mut State, name: &str, action: &str) {
    let path = format!("/api/agent/{name}/{action}");
    let action = action.to_owned();
    net::send(&s.handle, "POST", path, Some(json!({})), move |s: &mut State, r, _| match r {
        Ok(v) => {
            let (key, path) = if action == "customize" { ("agents.copied", v["custom_path"].as_str()) } else { ("agents.moved", v["backup"].as_str()) };
            s.notice = Some(commands::ui_text(key, &[("path", path.unwrap_or_default().to_owned())]));
            let project = s.project.clone().unwrap_or_default();
            net::send(&s.handle, "GET", format!("/api/agent?project={project}"), None, |s: &mut State, r, _| {
                if let Ok(v) = r { s.settings_data.insert("agents", v); }
            });
        }
        Err(e) => s.notice = Some(e),
    });
}

fn section_head(title: &str, note: Option<&str>, t: &Tokens) -> El {
    let mut c = col().w_full().gap(4.0).child(text(title.to_owned()).font(SECTION_TITLE).color(t.text));
    if let Some(note) = note { c = c.child(text(note.to_owned()).font(META).color(t.muted).wrap()); }
    c
}

fn model_parts(model: &str) -> (String, String) {
    match model.split_once('/') {
        Some((provider, name)) => (provider.to_owned(), name.to_owned()),
        None => (String::new(), model.to_owned()),
    }
}

fn model_cell(s: &State, model: &str, t: &Tokens) -> El {
    let (provider, name) = model_parts(model);
    let provider = crate::accounts::provider_text(s, &provider);
    let mut c = col().grow(1.0).shrink().min_w(0.0).gap(1.0)
        .child(text(name).font(BASE).color(t.text).truncate());
    if !provider.is_empty() {
        c = c.child(text(provider).font(META).color(t.muted).truncate());
    }
    c
}

fn add_ghost_row(label: &str, key: String, t: &Tokens, on: impl Fn(&mut State) + 'static) -> El {
    row().key(key).w_full().min_h(42.0).px(16.0).center_y().gap(6.0).role("button").label(label.to_owned())
        .hover_fill(t.hover)
        .child(text(label.to_owned()).font(BASE).color(t.muted))
        .on_press(on)
}

fn agent_pool(s: &State, name: &str, kind: &str, t: &Tokens) -> El {
    let refs = agent_refs(s, kind, name);
    let models = kind == "models";
    let (title, note) = if models { ("Models", "One connected model is picked at random.") } else { ("Fallbacks", "Tried in order on failure.") };
    let mut section = col().w_full().gap(8.0).child(section_head(title, Some(note), t));
    let mut list = self::group(t).key(format!("agent-{kind}-card"));
    if models && !refs.is_empty() {
        list = list.child(row().w_full().px(16.0).pt(14.0).pb(6.0).gap(10.0).center_y()
            .child(el().w(8.0))
            .child(col().grow(1.0).shrink().min_w(0.0).child(text("Model").font(META).color(t.muted)))
            .child(col().w(48.0).items_end().child(text("Share").font(META).color(t.muted)))
            .child(col().w(120.0).child(text("Effort").font(META).color(t.muted)))
            .child(el().w(28.0)));
    }
    if refs.is_empty() && models {
        let agent = s.settings_data.get("agents").and_then(|v| v["agents"].as_array())
            .and_then(|agents| agents.iter().find(|a| a["name"] == name));
        let default = agent.filter(|a| a["subagent"]["effective"]["source"] == "agent")
            .and_then(|a| a["subagent"]["effective"]["model"].as_str())
            .map(|m| format!("{} (agent file)", crate::accounts::ref_text(s, m))).unwrap_or_else(|| "the parent session's model".into());
        list = list.child(row().w_full().px(16.0).py(12.0)
            .child(text(format!("None: uses {default}.")).font(META).color(t.muted).wrap()));
        list = list.child(divider(t));
    }
    let eligible = refs.iter().filter(|r| agent_connected(s, r)).count();
    for (i, model) in refs.iter().enumerate() {
        if i > 0 { list = list.child(divider(t)); }
        let connected = agent_connected(s, model);
        let mut line = row().w_full().min_w(0.0).min_h(48.0).px(16.0).py(8.0).gap(10.0).center_y()
            .child(el().w(8.0).child(status_dot(Some(if connected { t.success } else { t.muted }), 7.0)));
        if !models {
            line = line.child(col().w(20.0).child(text(format!("{}.", i + 1)).font(META).color(t.muted)));
        }
        line = line.child(model_cell(s, model, t));
        if models {
            let odds = if connected && eligible > 0 {
                let value = 100.0 / eligible as f64;
                if value.fract() == 0.0 { format!("{value:.0}%") } else { format!("{value:.1}%") }
            } else { "—".into() };
            line = line.child(col().w(48.0).items_end().child(text(odds).font(META).color(t.muted)));
        } else {
            let mut order = row().w(54.0).center_y();
            for (mark, target) in [("↑", i.checked_sub(1)), ("↓", (i + 1 < refs.len()).then_some(i + 1))] {
                if let Some(target) = target {
                    let n = name.to_owned(); let k = kind.to_owned(); let mut reordered = refs.clone(); reordered.swap(i, target);
                    order = order.child(quiet_button(mark.into(), format!("agent-{kind}-{name}-{i}-{mark}"), t, false, move |s| save_agent_refs(s, &k, &n, reordered.clone())).w(27.0));
                } else { order = order.child(el().w(27.0)); }
            }
            line = line.child(order);
        }
        if models {
            let levels = s.catalog.get(model).map(|m| m.efforts.clone()).unwrap_or_default();
            let current = config_value(s, "agents.efforts").and_then(|v| v.get(name)).and_then(|v| v.get(model)).and_then(Value::as_str);
            if !levels.is_empty() || current.is_some() {
                let n = name.to_owned(); let m = model.clone();
                let value = current.map(display_option).unwrap_or_else(|| {
                    let default = agent_default_effort(s, name);
                    default.strip_prefix("Agent default: ").map(|v| format!("Default ({v})")).unwrap_or_else(|| "Default".into())
                });
                let key_n = n.clone(); let key_m = m.clone();
                let field = row().key(format!("agent-effort-{name}-{model}")).w(120.0).h(28.0).px(8.0).gap(6.0).center_y()
                    .radius(metrics::RADIUS_CONTROL).fill(t.panel).border(1.0, t.border).hover_fill(t.raised)
                    .role("combobox").label("Effort").focusable(true)
                    .child(text(value).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
                    .child(icon(&crate::icons::CHEVRON_DOWN, 14.0).color(t.muted))
                    .on_press(move |s: &mut State| { s.settings_data.insert("agent_picker", json!({"name":n, "kind":"effort", "model":m})); })
                    .on_key(move |s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
                        match (&ev.key, ev.mods.shift) {
                            (rune::Key::Right, false) => step_agent_effort(s, &key_n, &key_m, 1),
                            (rune::Key::Right, true) => step_agent_effort(s, &key_n, &key_m, -1),
                            _ => return false,
                        }
                        true
                    });
                line = line.child(field);
            } else {
                line = line.child(col().w(120.0).child(text("—").font(BASE).color(t.muted)));
            }
        }
        let n = name.to_owned(); let k = kind.to_owned(); let m = model.clone();
        line = line.child(quiet_button("×".into(), format!("agent-{kind}-remove-{name}-{model}"), t, true, move |s| {
            let refs = agent_refs(s, &k, &n).into_iter().filter(|v| v != &m).collect(); save_agent_refs(s, &k, &n, refs);
        }).w(28.0).label("Remove"));
        list = list.child(line);
    }
    if !models && refs.is_empty() {
        list = list.child(row().w_full().px(16.0).py(12.0)
            .child(text("No fallbacks. If every model fails, the turn stops.").font(META).color(t.muted).wrap()));
        list = list.child(divider(t));
    }
    let n = name.to_owned(); let k = kind.to_owned();
    list = list.child(add_ghost_row(if models { "+ Add model" } else { "+ Add fallback" }, format!("agent-{kind}-add-{name}"), t, move |s| {
        s.settings_text.insert("agent.query".into(), rune::TextEdit::new(""));
        s.settings_data.insert("agent_picker", json!({"name":n, "kind":k}));
    }));
    section = section.child(list);
    section
}

fn agent_definition(a: &Value, name: &str, t: &Tokens) -> Option<El> {
    let builtin = a["builtin"] == true;
    let customized = a["customized"] == true;
    let custom_path = a["custom_path"].as_str().filter(|x| !x.is_empty());
    if !builtin && !customized && custom_path.is_none() { return None; }
    let (line, action, label) = if customized || (!builtin && custom_path.is_some()) {
        let path = custom_path.map(str::to_owned).unwrap_or_else(|| format!("~/.nexus/agents/{name}.md"));
        (format!("Customized — {path}"), "reset", "Reset to built-in".to_owned())
    } else {
        ("Built-in — shipped with Nexus".to_owned(), "customize", "Customize".to_owned())
    };
    let n = name.to_owned();
    let row_el = row().w_full().min_h(52.0).px(16.0).py(10.0).gap(12.0).center_y()
        .child(text(line).font(BASE).color(t.text).grow(1.0).shrink().min_w(0.0))
        .child(secondary_button(label, format!("agent-{action}-{name}"), t, move |s| change_builtin_agent(s, &n, action)));
    Some(col().w_full().gap(8.0).pt(8.0)
        .child(section_head("Definition", None, t))
        .child(group(t).key("agent-definition-card").child(row_el)))
}

fn agent_picker_dialog(s: &State, k: &Kit, t: &Tokens, layer: &mut Vec<El>) {
    let Some(ui) = s.settings_data.get("agent_picker") else { return };
    let (Some(name), Some(kind)) = (ui["name"].as_str(), ui["kind"].as_str()) else { return };
    let mut list = col().w_full().gap(2.0);
    if kind == "effort" {
        let Some(model) = ui["model"].as_str() else { return };
        let levels = s.catalog.get(model).map(|m| m.efforts.clone()).unwrap_or_default();
        for effort in std::iter::once(None).chain(levels.iter().map(|v| Some(v.as_str()))) {
            let n = name.to_owned(); let m = model.to_owned(); let value = effort.map(str::to_owned);
            let label = effort.map(str::to_owned).unwrap_or_else(|| agent_default_effort(s, name));
            list = list.child(provider_button(label, format!("agent-effort-pick-{}", effort.unwrap_or("default")), t, move |s| {
                s.settings_data.remove("agent_picker"); save_agent_effort(s, &n, &m, value.as_deref());
            }));
        }
        rune_kit::Dialog::new("agent-effort-picker", "Reasoning effort").open(true).width(440.0).fit()
            .on_close(|s: &mut State| { s.settings_data.remove("agent_picker"); })
            .child(col().w_full().px(16.0).pb(12.0).child(list)).build(k, layer);
        return;
    }
    let Some(query) = s.settings_text.get("agent.query") else { return };
    let matches = agent_pick_matches(s, kind, name);
    let idx = ui["idx"].as_u64().unwrap_or(0) as usize;
    let idx = idx.min(matches.len().saturating_sub(1));
    let favs = crate::pickers::favorites(s);
    if matches.is_empty() { list = list.child(text("No matches").font(BASE).color(t.muted).px(metrics::SPACE_3).py(metrics::SPACE_2).key("none")); }
    for (i, model) in matches.iter().enumerate() {
        let Some(info) = s.catalog.get(model) else { continue };
        let (n, kind_s, model) = (name.to_owned(), kind.to_owned(), model.clone());
        let on = i == idx;
        let row_el = row().w_full().h(metrics::HEIGHT_ROW).px(metrics::SPACE_2).gap(metrics::SPACE_2).center_y().radius(metrics::RADIUS_CONTROL)
            .key(format!("agent-pick-{model}")).role("button").label(format!("{} · {}", model, info.name))
            .child(text(if favs.contains(&model) { "★" } else { "" }).font(BASE).color(t.accent).w(14.0))
            .child(row().gap(6.0).grow(1.0).shrink().min_w(0.0).center_y()
                .child(icon(crate::icons::provider_mark(&crate::accounts::base(s, &info.provider)), 16.0).color(t.text))
                .child(text(info.name.clone()).font(if on { BASE_MED } else { BASE }).color(t.text).truncate().shrink().min_w(0.0))
                .child(text(crate::accounts::provider_text(s, &info.provider)).font(META).color(t.muted).truncate().shrink().min_w(0.0)));
        let row_el = row_el.on_press(move |s: &mut State| agent_pick_choose(s, &kind_s, &n, &model));
        list = list.child(if on { row_el.fill(t.row_selected) } else { row_el.hover_fill(t.hover) });
    }
    let input = TextInput::new(query).label("Filter models").placeholder("type to filter").text_style(BASE)
        .on_edit(|s: &mut State| s.settings_text.get_mut("agent.query").expect("agent query initialized"))
        .on_change(|s: &mut State, _| { if let Some(u) = s.settings_data.get_mut("agent_picker") { u["idx"] = json!(0); } })
        .on_key(agent_picker_key).build(k).key("agent-picker-input").w_full();
    let hint = text("↑↓ move · enter select · tab favorite · esc close").font(META).color(t.muted).key("agent-picker-hint");
    rune_kit::Dialog::new("agent-picker", format!("{} for {name}", if kind == "models" { "Models" } else { "Fallbacks" })).open(true).width(560.0).fit()
        .on_close(|s: &mut State| { s.settings_data.remove("agent_picker"); })
        .child(col().w_full().px(16.0).pb(12.0).gap(8.0).child(input)
            .child(col().w_full().max_h(360.0).shrink().min_h(0.0).scroll(ScrollSpec::default()).child(list).scroll_bar_styled(crate::theme::scroll_style(t)))
            .child(hint)).build(k, layer);
}

/// Models the agent picker lists: not already chosen, matching the filter, starred ones first.
fn agent_pick_matches(s: &State, kind: &str, name: &str) -> Vec<String> {
    let Some(query) = s.settings_text.get("agent.query") else { return Vec::new() };
    let have = agent_refs(s, kind, name);
    let favs = crate::pickers::favorites(s);
    let mut v: Vec<String> = s.catalog_order.iter().filter(|m| {
        let Some(info) = s.catalog.get(*m) else { return false };
        !have.contains(m) && (crate::panes::fuzzy(&query.text, m) || crate::panes::fuzzy(&query.text, &info.name)
            || crate::accounts::extra_label(s, &info.provider).is_some_and(|l| crate::panes::fuzzy(&query.text, &l)))
    }).cloned().collect();
    v.sort_by_key(|m| !favs.contains(m));
    v
}

fn agent_pick_choose(s: &mut State, kind: &str, name: &str, model: &str) {
    let mut refs = agent_refs(s, kind, name);
    if !refs.iter().any(|r| r == model) { refs.push(model.to_owned()); }
    s.settings_data.remove("agent_picker");
    save_agent_refs(s, kind, name, refs);
}

fn agent_picker_key(s: &mut State, ev: &rune::KeyEvent, _: &mut Tx) -> bool {
    let Some(ui) = s.settings_data.get("agent_picker") else { return false };
    let (Some(name), Some(kind)) = (ui["name"].as_str().map(str::to_owned), ui["kind"].as_str().map(str::to_owned)) else { return false };
    let matches = agent_pick_matches(s, &kind, &name);
    let idx = (ui["idx"].as_u64().unwrap_or(0) as usize).min(matches.len().saturating_sub(1));
    let set_idx = |s: &mut State, i: usize| { if let Some(u) = s.settings_data.get_mut("agent_picker") { u["idx"] = json!(i); } };
    match ev.key {
        rune::Key::Down => set_idx(s, (idx + 1).min(matches.len().saturating_sub(1))),
        rune::Key::Up => set_idx(s, idx.saturating_sub(1)),
        rune::Key::Tab => if let Some(m) = matches.get(idx) {
            let m = m.clone();
            crate::pickers::toggle_favorite_ref(s, &m);
            let favs = crate::pickers::favorites(s);
            let mut after = agent_pick_matches(s, &kind, &name);
            // The config answers later; order by the toggled state now so the highlight follows the model.
            after.sort_by_key(|x| !(favs.contains(x) != (*x == m)));
            set_idx(s, after.iter().position(|x| *x == m).unwrap_or(0));
        },
        rune::Key::Enter => if let Some(m) = matches.get(idx) { agent_pick_choose(s, &kind, &name, m); },
        _ => return false,
    }
    true
}

pub fn refresh_status(s: &mut State, event: &str) {
    let (key, path) = if event == "voice.progress" { ("voice", "/api/voice") } else { ("browser", "/api/browser") };
    net::send(&s.handle, "GET", path, None, move |s: &mut State, r, _| { if let Ok(v) = r { s.settings_data.insert(key, v); } });
}

fn action_request(id: &str) -> Option<(&'static str, &'static str)> {
    Some(match id {
        "browser.download" => ("POST", "/api/browser/install"),
        "browser.clear" => ("POST", "/api/browser/clear"),
        "dictation.stt_download" => ("POST", "/api/voice/stt/download"),
        "dictation.stt_remove" => ("DELETE", "/api/voice/stt"),
        "dictation.tts_download" => ("POST", "/api/voice/tts/download"),
        "dictation.tts_remove" => ("DELETE", "/api/voice/tts"),
        _ => return None,
    })
}

pub fn perform_browser_action(s: &mut State, id: &str) { perform_action(s, id, None); }

/// The same action confirmed from a dialog: keep it open with the error when Core refuses.
pub fn perform_browser_action_confirm(s: &mut State, id: &str, token: u64) { perform_action(s, id, Some(token)); }

pub fn ask_browser_download(s: &mut State) {
    let state = s.settings_data.get("browser").and_then(|b| b.pointer("/install/state")).and_then(Value::as_str);
    if let Some(why) = match state {
        Some("downloading") => Some("A Nexus Chromium download is already running."),
        Some("ready") => Some("Nexus Chromium is already installed."),
        _ => None,
    } {
        s.notice = Some(why.into());
        refresh_status(s, "browser.install");
        return;
    }
    if state.is_none() {
        refresh_status(s, "browser.install");
    }
    s.confirm = Some(commands::Confirm::new("Download Nexus Chromium?",
        "Size: about 200 MB\nSource: Chrome for Testing\nDestination: Core's machine\n\nNexus Chromium is downloaded only after you confirm.",
        "Download", commands::ConfirmRun::BrowserDownload));
}

pub fn ask_browser_clear(s: &mut State) {
    s.confirm = Some(commands::Confirm::new("Clear browser data?",
        "Delete the Nexus browser's sign-ins, cookies and history?", "Clear", commands::ConfirmRun::BrowserClear));
}

fn perform_action(s: &mut State, id: &str, token: Option<u64>) {
    let Some((method, path)) = action_request(id) else { return };
    let event = if id.starts_with("browser.") { "browser.install" } else { "voice.progress" };
    s.settings_confirm = None;
    net::send(&s.handle, method, path, (method == "POST").then(|| json!({})), move |s: &mut State, result, _| {
        match (&result, token) {
            (Ok(_), _) => s.notice = Some("Settings action started.".into()),
            (Err(_), Some(_)) => {}
            (Err(e), None) => s.notice = Some(e.clone()),
        }
        refresh_status(s, event);
        if let Some(t) = token { commands::confirm_done(s, t, result.map(|_| ())); }
    });
}

/// The value a choice or toggle row shows, as one of its options.
fn current(s: &State, id: &str, options: &[String]) -> Option<String> {
    let v = match id {
        "appearance.theme" => match s.dark { None => "system", Some(true) => "dark", Some(false) => "light" }.to_owned(),
        "appearance.sidebar" => if s.left_open { "full" } else { "rail" }.to_owned(),
        "appearance.details" => on_off(s.right_open),
        "appearance.show_archived" => on_off(s.show_archived),
        "appearance.show_automation_runs" => on_off(s.show_automation_runs),
        "notifications.sound" => on_off(s.voice.notification_sounds.unwrap_or(true)),
        "dictation.option_key" => on_off(s.voice.option_key.unwrap_or(true)),
        "dictation.wake" => on_off(s.wake.settings.enabled()),
        "dictation.wake_nexus" => on_off(s.wake.settings.nexus()),
        "dictation.wake_hey_nexus" => on_off(s.wake.settings.hey_nexus()),
        "dictation.wake_sensitivity" => s.wake.settings.sensitivity().to_owned(),
        "appearance.turn_rail" => on_off(s.rail_on),
        "appearance.scrollbar" => on_off(s.scrollbar_on),
        "appearance.anchor_prompt" => on_off(s.anchor_prompt_on),
        "editor.auto_save" => s.file_tabs.auto_save.key().to_owned(),
        "editor.trim_trailing_whitespace" => on_off(s.editor.settings.trim_trailing),
        "editor.final_newline" => on_off(s.editor.settings.final_newline),
        "editor.indent_guides" => on_off(s.editor.settings.indent_guides),
        "editor.auto_reveal" => on_off(s.editor.settings.auto_reveal),
        "editor.blame" => on_off(s.editor.settings.blame),
        "editor.default_markdown_view" => s.editor.markdown.pref.key().to_owned(),
        "appearance.session_scope" => if s.phone.all_projects { "all projects" } else { "this project" }.to_owned(),
        "appearance.animations" => on_off(!config_value(s, "ui.reduced_motion").and_then(Value::as_bool).unwrap_or(false)),
        "workers.antigravity" => if config_value(s, "workers.antigravity").and_then(Value::as_bool).unwrap_or(false) { "ACP" } else { "off" }.to_owned(),
        "browser.open_links" => match config_value(s, "links.open_in").and_then(Value::as_str) {
            Some("system") => "System browser",
            _ => "Nexus browser",
        }.to_owned(),
        "agents.default_root" | "agents.default_effort" => config_value(s, config_path(id)?).and_then(Value::as_str).filter(|x| !x.is_empty()).unwrap_or("automatic").to_owned(),
        _ => match config_value(s, config_path(id)?)? {
            Value::Bool(b) => on_off(*b),
            Value::String(x) => x.clone(),
            other => other.to_string(),
        },
    };
    (options.is_empty() || options.contains(&v)).then_some(v)
}

fn on_off(b: bool) -> String { if b { "on" } else { "off" }.to_owned() }

/// Apply an option to a row.
fn set(s: &mut State, id: &str, value: &str) {
    match id {
        "appearance.theme" => s.dark = match value { "dark" => Some(true), "light" => Some(false), _ => None },
        "appearance.sidebar" => s.left_open = value == "full",
        "appearance.details" => app::set_details_open(s, value == "on"),
        "appearance.show_archived" => { s.show_archived = value == "on"; s.model.bump(); }
        "appearance.show_automation_runs" => { s.show_automation_runs = value == "on"; s.model.bump(); }
        "notifications.sound" => { s.voice.notification_sounds = Some(value == "on"); }
        "dictation.option_key" => { s.voice.option_key = Some(value == "on"); }
        "dictation.wake" => crate::wake::set_enabled(s, value == "on"),
        "dictation.wake_nexus" => crate::wake::set_phrase(s, crate::wake::Phrase::Nexus, value == "on"),
        "dictation.wake_hey_nexus" => crate::wake::set_phrase(s, crate::wake::Phrase::HeyNexus, value == "on"),
        "dictation.wake_sensitivity" => crate::wake::set_sensitivity(s, value),
        "appearance.turn_rail" => { s.rail_on = value == "on"; s.model.bump(); }
        "appearance.scrollbar" => { s.scrollbar_on = value == "on"; s.model.bump(); }
        "appearance.anchor_prompt" => {
            s.anchor_prompt_on = value == "on";
            if !s.anchor_prompt_on {
                s.first_prompt_sessions.clear();
                s.prompt_anchors.clear();
                if let Some(m) = s.rail.get_mut("timeline") {
                    m.first_animation = None;
                    m.first_hold = None;
                    m.first_motion = None;
                    m.first_follow = true;
                }
            }
            s.model.bump();
        }
        "appearance.session_scope" => { s.phone.all_projects = value == "all projects"; s.model.bump(); }
        "editor.auto_save" => { s.file_tabs.auto_save = crate::editor::tabs::AutoSave::parse(value); }
        "editor.trim_trailing_whitespace" => crate::editor::set_trim_trailing(s, value == "on"),
        "editor.final_newline" => crate::editor::set_final_newline(s, value == "on"),
        "editor.indent_guides" => crate::editor::set_indent_guides(s, value == "on"),
        "editor.auto_reveal" => crate::editor::set_auto_reveal(s, value == "on"),
        "editor.blame" => crate::editor::blame::set(s, value == "on"),
        "editor.default_markdown_view" => crate::editor::markdown_edit::set_pref(s, crate::editor::markdown_edit::PreviewMode::from_key(value).unwrap_or_default()),
        "appearance.timeline_detail" => { s.detail = value.to_owned(); s.toggled.clear(); s.ui_version += 1; app::set_config(s, "ui.detail", json!(value)); }
        "appearance.animations" => app::set_config(s, "ui.reduced_motion", json!(value == "off")),
        "lsp.enabled" => crate::lsp_settings::set_enabled(s, value == "on"),
        "workers.antigravity" => app::set_config(s, "workers.antigravity", json!(value == "ACP")),
        "browser.open_links" => app::set_config(s, "links.open_in", json!(if value == "System browser" { "system" } else { "nexus" })),
        "agents.default_root" | "agents.default_effort" => {
            let v = if value == "automatic" { "" } else { value };
            app::set_config(s, config_path(id).unwrap_or_default(), json!(v));
        }
        _ => if let Some(path) = config_path(id) {
            let v = match value { "on" => json!(true), "off" => json!(false), x => json!(x) };
            app::set_config(s, path, v);
        },
    }
}

/// Rows Rune can change; the rest show their state and note but say they are not wired.
fn wired(id: &str) -> bool {
    matches!(id, "appearance.theme" | "appearance.sidebar" | "appearance.details" | "appearance.session_scope" | "appearance.show_archived" | "appearance.show_automation_runs" | "appearance.animations"
        | "appearance.turn_rail" | "appearance.scrollbar" | "appearance.anchor_prompt" | "appearance.timeline_detail" | "appearance.time_format"
        | "editor.auto_save" | "editor.trim_trailing_whitespace" | "editor.final_newline" | "editor.indent_guides" | "editor.default_markdown_view" | "editor.auto_reveal" | "editor.blame"
        | "tools.default_permission" | "tools.defaults" | "tools.ripgrep_status" | "tools.ripgrep_copy"
        | "lsp.enabled" | "tools.lsp_servers"
        | "workers.antigravity" | "browser.always_allow_user" | "browser.show_window" | "browser.engine" | "browser.open_links" | "mcp.full_definitions"
        | "mcp.max_listed_tools" | "context.usage_refresh_minutes" | "context.handoff_percent" | "agents.default_root"
        | "agents.default_effort" | "manager.enabled" | "manager.mode" | "manager.duplex_url" | "manager.live_warm" | "manager.effort" | "keybindings.list" | "dictation.option_key" | "notifications.sound"
        | "dictation.wake" | "dictation.wake_nexus" | "dictation.wake_hey_nexus" | "dictation.wake_sensitivity" | "dictation.wake_acknowledgements"
        | "tools.search_status" | "tools.pwa" | "tools.pwa_status" | "dictation.stt_model" | "dictation.tts_model" | "dictation.tts_voice" | "dictation.tts_test" | "about.versions" | "about.daemon" | "about.inspector" | "about.onboarding"
        | "context.title_models" | "manager.model" | "manager.fallback_model" | "manager.privacy" | "tools.search_start" | "browser.chromium" | "browser.status"
        | "browser.user_browser" | "browser.user_browser_path" | "browser.user_browser_profile" | "browser.download" | "browser.clear" | "dictation.stt_download" | "dictation.stt_remove" | "dictation.tts_download" | "dictation.tts_remove"
        | "manager.memory" | "manager.soul")
}

/// On/off as a compact, neutral switch.
fn switch_control(s: &State, id: &str, label: &str, default: Option<bool>, k: &Kit) -> El {
    let on = current(s, id, &["off".into(), "on".into()])
        .or_else(|| default.map(on_off))
        .as_deref() == Some("on");
    let rid = id.to_owned();
    let mut neutral = k.clone();
    let t = crate::theme::tokens(s.resolved_dark.get());
    neutral.c.bg_accent = t.text;
    neutral.c.knob_on = t.canvas;
    if !s.resolved_dark.get() { neutral.c.layer_04 = t.border_strong; }
    neutral.metrics.switch_look = settings_kit(s.resolved_dark.get()).metrics.switch_look.clone();
    let switch = Switch::new(on).flat().label(label).hide_label();
    let switch = if id == "lsp.enabled" && crate::lsp_settings::switch_blocked(s) {
        switch.state(rune_kit::State::Disabled)
    } else {
        switch.on_toggle(move |s: &mut State| set(s, &rid, if on { "off" } else { "on" }))
    };
    switch.build(&neutral).key(format!("{id}-switch"))
}

/// Two or three options as one segmented field: a bordered panel with a raised selected segment.
fn segmented(s: &State, id: &str, options: &[String], t: &Tokens) -> El {
    let cur = current(s, id, options);
    let phone = s.is_phone();
    let dark = s.resolved_dark.get();
    let (h, inner) = if phone { (48.0, 44.0) } else { (CONTROL_H, CONTROL_H - 4.0) };
    let mut r = row().key(id.to_owned()).h(h).padding(2.0).gap(2.0).radius(if phone { phone_style::BUTTON_RADIUS } else { 8.0 })
        .fill(if phone { phone_style::recess(t) } else { t.panel }).role("radiogroup").label(id.to_owned());
    if !phone { r = r.border(1.0, t.border); }
    let picked = if phone && dark { t.row_selected } else { t.raised };
    for o in options {
        let on = cur.as_deref() == Some(o.as_str());
        let (rid, val) = (id.to_owned(), o.clone());
        let label = display_option(o);
        let mut segment = el().key(o.clone()).h(inner).min_w(if phone { 56.0 } else { 0.0 }).px(12.0).center().radius(if phone { phone_style::INSET } else { 6.0 }).role("radio").checked(on).label(label.clone())
            .fill(if on { picked } else { rune::Color::TRANSPARENT }).hover_fill(if on { picked } else if phone { rune::Color::TRANSPARENT } else { t.hover })
            .child(text(label).font(if on { BASE_MED } else { BASE }).color(if on { t.text } else { t.secondary }))
            .on_press(move |s: &mut State| set(s, &rid, &val));
        // A phone has no pointer to hover with: the last tap would leave a second segment looking chosen.
        if phone && !on { segment = segment.press_fill(phone_style::pressed(t, phone_style::recess(t))); }
        r = r.child(segment);
    }
    r
}

/// A read-only value: a coloured dot carries the state, the text stays muted so it does not read
/// as an editable field.
fn status_dot(tone: Option<rune::Color>, size: f32) -> El {
    el().size(size, size).radius(size / 2.0).fill(tone.unwrap_or(rune::Color::TRANSPARENT))
}

fn status_line(value: String, tone: Option<rune::Color>, t: &Tokens) -> El {
    row().w_full().gap(8.0).center_y().items_start()
        .child(el().pt(6.0).child(status_dot(tone, 7.0)))
        .child(text(value).font(BASE).color(t.secondary).wrap().grow(1.0).shrink().min_w(0.0))
}

fn loading_status(s: &State, t: &Tokens) -> El {
    let value = if matches!(s.connection_status(), Some(("offline", _))) {
        "Unavailable while Core is offline"
    } else {
        "Loading…"
    };
    status_line(value.into(), Some(t.muted), t)
}

/// The dot for a manifest `info` value: green only for a healthy state, muted for absent/off/unknown.
fn info_tone(id: &str, value: &str, s: &State) -> Option<rune::Color> {
    let t = crate::theme::tokens(s.resolved_dark.get());
    let v = value.to_lowercase();
    match id {
        "browser.chromium" => Some(if v.starts_with("installed") { t.success } else if v.starts_with("broken") { t.error } else { t.muted }),
        "browser.status" => Some(if v.starts_with("ready") { t.success } else if v.contains("not ready") { t.warning } else { t.muted }),
        "dictation.stt_model" | "dictation.tts_model" => Some(if v.contains("absent") || v.contains("missing") || v.contains("reading") { t.muted } else { t.success }),
        "tools.ripgrep_status" => Some(if v.starts_with("ripgrep") { t.success } else { t.muted }),
        "tools.search_status" => Some(if v.starts_with("running") || v.starts_with("ready") { t.success } else if v.starts_with("failed") { t.error } else { t.muted }),
        "tools.pwa_status" => None,
        _ => None,
    }
}

/// A chip that carries its own on/off state.
fn toggle_chip(name: &str, on: bool, t: &Tokens) -> El {
    let n = name.to_owned();
    el().key(n.clone()).h(30.0).px(10.0).gap(6.0).center().radius(15.0).role("switch").checked(on).label(n.clone())
        .fill(t.panel).border(1.0, t.border).hover_fill(t.raised)
        .child(status_dot(Some(if on { t.text } else { t.muted }), 6.0))
        .child(text(n).font(BASE).color(if on { t.text } else { t.secondary }))
}

fn stepper(s: &State, id: &str, t: &Tokens) -> El {
    let n = config_path(id).and_then(|p| config_value(s, p)).and_then(Value::as_i64).unwrap_or(0);
    let (lo, hi, step) = number_bounds(id);
    let phone = s.is_phone();
    let side = if phone { 40.0 } else { CONTROL_H };
    let btn = |label: &'static str, to: i64| {
        let rid = id.to_owned();
        el().key(label).size(side, side).center().radius(metrics::RADIUS_CONTROL).fill(t.panel).border(1.0, t.border).hover_fill(t.raised).role("button").label(label)
            .child(text(label).font(BASE).color(t.secondary))
            .on_press(move |s: &mut State| { if let Some(p) = config_path(&rid) { app::set_config(s, p, json!(to)); } })
    };
    row().gap(4.0).center_y()
        .child(btn("−", (n - step).max(lo)))
        .child(text(n.to_string()).font(BASE.features("'tnum' 1")).color(t.text).px(10.0).key("n"))
        .child(btn("+", (n + step).min(hi)))
}

/// Bounds and step for a `number` row. `mcp.max_listed_tools` is the manifest's 1–1000; NSH takes
/// any whole number there, so the step is one (the smallest a button can offer).
fn number_bounds(id: &str) -> (i64, i64, i64) {
    match id { "context.handoff_percent" => (50, 95, 5), "mcp.max_listed_tools" => (1, 1000, 1), _ => (1, 120, 1) }
}

fn info(s: &State, id: &str) -> String {
    let d = |k: &str| s.settings_data.get(k);
    match id {
        "tools.ripgrep_status" => ripgrep_status_text(s).unwrap_or_else(|| "reading…".into()),
        "tools.search_status" => d("services").and_then(|v| v["services"].as_array()?.iter().find(|x| x["id"] == "search").cloned())
            .map(|x| format!("{}{}", display_option(x["state"].as_str().unwrap_or("unknown")), x["detail"].as_str().map(|d| format!(" · {d}")).unwrap_or_default()))
            .unwrap_or_else(|| "reading…".into()),
        "dictation.stt_model" | "dictation.tts_model" => {
            let k = if id.ends_with("stt_model") { "stt" } else { "tts" };
            d("voice").map(|v| format!("{} · {} · {}", v[k]["repo"].as_str().unwrap_or("?"), display_option(v[k]["state"].as_str().unwrap_or("?")),
                crate::fmt::count(v[k]["size"].as_u64().unwrap_or(0)) + "B")).unwrap_or_else(|| "reading…".into())
        }
        "browser.chromium" => d("browser").map(|v| browser_chromium_line(&v["install"])).unwrap_or_else(|| "reading…".into()),
        "browser.status" => d("browser").map(|v| if v["ok"] == true { "Ready".to_owned() } else { format!("Not ready · {}", v["problems"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(" · ")) }).unwrap_or_else(|| "reading…".into()),
        "about.versions" => {
            let core = d("info").and_then(|v| v["version"].as_str().map(str::to_owned)).unwrap_or_else(|| "?".into());
            let api = d("info").and_then(|v| v.get("api_version")).filter(|v| !v.is_null())
                .map(api_version).unwrap_or_else(|| "not reported".into());
            format!("Rune client {} (API {}.{}) · Core {core} · API {api}",
                env!("CARGO_PKG_VERSION"), CLIENT_API.0, CLIENT_API.1)
        }
        "about.daemon" => d("info").map(|v| format!("{} · pid {} · {}", v["url"].as_str().unwrap_or("?"), v["pid"], v["home"].as_str().unwrap_or("?")))
            .unwrap_or_else(|| "reading…".into()),
        "context.title_models" | "dictation.wake_acknowledgements" | "manager.model" | "manager.fallback_model" | "browser.user_browser_path" | "browser.user_browser_profile" => config_path(id).and_then(|p| config_value(s, p)).map(|v| match v {
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
            Value::String(x) => x.clone(),
            other => other.to_string(),
        }).unwrap_or_default(),
        "manager.duplex_url" => config_path(id).and_then(|p| config_value(s, p)).and_then(Value::as_str).filter(|v| !v.is_empty()).unwrap_or(DEFAULT_DUPLEX_URL).to_owned(),
        _ => String::new(),
    }
}

fn ripgrep_row(s: &State) -> Option<&Value> {
    s.settings_data.get("services")?["services"].as_array()?.iter().find(|x| x["id"] == "ripgrep")
}

fn ripgrep_status_text(s: &State) -> Option<String> {
    let row = ripgrep_row(s)?;
    if row["found"].as_bool() == Some(true) {
        let path = row["path"].as_str().unwrap_or("");
        let version = row["version"].as_str().filter(|v| !v.is_empty());
        return Some(match version {
            Some(version) => format!("ripgrep {version} · {path}"),
            None => format!("ripgrep · {path}"),
        });
    }
    Some("Not installed · using the slower built-in search".into())
}

fn ripgrep_missing(s: &State) -> bool {
    ripgrep_row(s).and_then(|row| row["found"].as_bool()) == Some(false)
}

pub fn ripgrep_copy_reason(s: &State) -> Option<String> {
    let Some(row) = ripgrep_row(s) else {
        return Some("ripgrep status is loading; open Settings to refresh it.".into());
    };
    if row["found"].as_bool() == Some(true) {
        return Some("ripgrep is already installed.".into());
    }
    row["install_command"].as_str().filter(|command| !command.is_empty())
        .map(|_| None).unwrap_or_else(|| Some("No install command is available.".into()))
}

pub fn ripgrep_install_command(s: &State) -> Option<String> {
    ripgrep_row(s).filter(|row| row["found"].as_bool() == Some(false))
        .and_then(|row| row["install_command"].as_str()).filter(|command| !command.is_empty()).map(str::to_owned)
}

pub fn copy_ripgrep_install(s: &mut State, tx: &mut Tx) {
    let Some(command) = ripgrep_install_command(s) else { return };
    tx.copy(command);
    s.notice = Some("Install command copied".into());
}

/// The phone app's row: Core's `pwa` service state, its address while running, and its error.
#[derive(PartialEq, Debug)]
struct PwaStatus {
    text: String,
    url: Option<String>,
    note: Option<String>,
    failed: bool,
}

fn pwa_status(row: Option<&Value>) -> PwaStatus {
    let plain = |text: &str| PwaStatus { text: text.to_owned(), url: None, note: None, failed: false };
    let Some(row) = row else { return plain("Off"); };
    match row["state"].as_str().unwrap_or("off") {
        "off" => plain("Off"),
        "building" => plain("Building the phone app…"),
        "starting" => plain("Starting…"),
        "running" => {
            let url = row["url"].as_str().filter(|u| !u.is_empty()).map(str::to_owned);
            let note = row["note"].as_str().filter(|n| !n.is_empty()).map(str::to_owned);
            let text = url.clone().unwrap_or_else(|| "Running".to_owned());
            PwaStatus { text, url, note, failed: false }
        }
        "failed" => PwaStatus {
            text: row["error"].as_str().filter(|e| !e.is_empty()).unwrap_or("Could not start the phone app.").to_owned(),
            url: None,
            note: None,
            failed: true,
        },
        other => plain(other),
    }
}

/// Replace the `pwa` row in the loaded `/api/services` list, or append the first one.
fn merge_pwa_row(services: &mut Value, row: &Value) -> bool {
    let Some(list) = services["services"].as_array_mut() else { return false; };
    if let Some(existing) = list.iter_mut().find(|x| x["id"] == "pwa") { *existing = row.clone(); }
    else { list.push(row.clone()); }
    true
}

/// A live `pwa.changed` carries the row `/api/services` would return; apply it where it is shown.
pub fn pwa_event(s: &mut State, event: &Value) {
    let row = event.get("data").unwrap_or(event);
    if !row.is_object() { return; }
    let services = s.settings_data.entry("services".into()).or_insert_with(|| json!({"services":[]}));
    if !services["services"].is_array() { services["services"] = json!([]); }
    merge_pwa_row(services, row);
}

/// The Nexus Chromium row's value, as the TUI's `browser_chromium_line` says it. The install's
/// `version` is a Chromium build id, so it is only meaningful once the browser is installed.
fn browser_chromium_line(install: &Value) -> String {
    let mb = |bytes: u64| (bytes as f64 / 1_000_000.0).round() as u64;
    match install["state"].as_str() {
        Some("downloading") => {
            let bytes = install["bytes"].as_u64().unwrap_or(0);
            let total = install["total"].as_u64().unwrap_or(0);
            match bytes.checked_mul(100).and_then(|n| n.checked_div(total)) {
                Some(percent) => format!("Downloading {}% · {} of {} MB", percent.min(100), mb(bytes), mb(total)),
                None => format!("Downloading · {} MB", mb(bytes)),
            }
        }
        Some("ready") => format!("Installed {}", install["version"].as_str().unwrap_or_default()).trim().to_owned(),
        Some("broken") => format!("Broken: {}", install["error"].as_str().filter(|e| !e.is_empty()).unwrap_or("unknown error")),
        _ => "Not installed".into(),
    }
}

/// `/api/info` reports `{"major":1,"minor":8}`; About shows it the way the TUI does (`1.8`).
fn api_version(v: &Value) -> String {
    match (v["major"].as_u64(), v["minor"].as_u64()) {
        (Some(major), Some(minor)) => format!("{major}.{minor}"),
        _ => v.to_string(),
    }
}

fn display_option(raw: &str) -> String {
    match raw {
        "system" => "System", "light" => "Light", "dark" => "Dark",
        "off" => "Off", "on" => "On", "allow" => "Allow", "ask" => "Ask",
        "automatic" => "Automatic", "low" => "Low", "medium" => "Medium", "high" => "High", "xhigh" => "Extra high",
        "this project" => "This project", "all projects" => "All projects",
        other => return crate::rows::capitalise(other),
    }.to_owned()
}

/// A bordered field with a chevron that opens the kit's listbox, for lists too long to segment.
fn picker(s: &State, id: &str, label: &str, options: &[String], default: Option<&str>, k: &Kit, t: &Tokens, layer: &mut Vec<El>) -> El {
    let current_raw = current(s, id, options);
    let pairs: Vec<(String, String)> = options.iter().map(|o| (display_option(o), o.clone())).collect();
    let displays: Vec<String> = pairs.iter().map(|(d, _)| d.clone()).collect();
    let shown = current_raw.as_deref().or(default);
    let current_display = shown.and_then(|c| pairs.iter().find(|(_, r)| r == c).map(|(d, _)| d.clone()));
    let open = s.settings_select.as_deref() == Some(id);
    let toggle_id = id.to_owned();
    let choose_id = id.to_owned();
    let choose_pairs = pairs.clone();
    let _ = t;
    Select::new(id, &displays).label(label.to_owned()).current(current_display.as_deref()).open(open)
        .appearance(SelectAppearance::Field).width(200.0).menu_width(200.0)
        .on_toggle(move |s: &mut State| s.settings_select = Some(toggle_id.clone()))
        .on_close(|s: &mut State| s.settings_select = None)
        .on_choose(move |s: &mut State, value: &str, _: &mut Tx| {
            let raw = choose_pairs.iter().find(|(d, _)| d == value).map(|(_, r)| r.as_str()).unwrap_or(value).to_owned();
            s.settings_select = None;
            set(s, &choose_id, &raw);
        })
        .build(k, layer)
}

fn manifest_row(id: &str) -> Option<&'static Value> {
    manifest()["settings"]["section"].as_array()?.iter()
        .flat_map(|sec| sec["row"].as_array().into_iter().flatten())
        .find(|r| r["id"] == id)
}

fn format_chars(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 { out.push(','); }
        out.push(ch);
    }
    out
}

fn manager_doc_key(doc: &str) -> &'static str {
    if doc == "soul" { "manager.soul" } else { "manager.memory" }
}

fn manager_doc_id(doc: &str) -> &'static str {
    if doc == "soul" { "manager.soul" } else { "manager.memory" }
}

fn manager_doc_title(doc: &str) -> &'static str { if doc == "soul" { "Soul" } else { "Memory" } }

fn manager_doc_summary(s: &State, id: &str) -> String {
    let Some(v) = s.settings_data.get(id) else { return "Loading…".into(); };
    let text = v["text"].as_str().unwrap_or("");
    let n = text.chars().count();
    if n == 0 { "Empty".into() } else { format!("{} character{}", format_chars(n), if n == 1 { "" } else { "s" }) }
}

fn manager_editor_doc(s: &State) -> Option<&'static str> {
    let doc = s.settings_data.get("manager_edit")?.get("doc")?.as_str()?;
    Some(if doc == "soul" { "soul" } else { "memory" })
}

fn open_manager_editor(s: &mut State, doc: &'static str) {
    let key = manager_doc_key(doc);
    let text = s.settings_data.get(key).and_then(|v| v["text"].as_str()).unwrap_or("").to_owned();
    s.settings_text.insert("manager.draft".into(), rune::TextEdit::new(text));
    s.settings_data.insert("manager_edit", json!({"doc": doc, "conflict": Value::Null, "error": Value::Null, "saving": false}));
    s.model.bump();
}

fn manager_doc_dirty(s: &State, doc: &str) -> bool {
    let loaded = s.settings_data.get(manager_doc_key(doc)).and_then(|v| v["text"].as_str()).unwrap_or("");
    s.settings_text.get("manager.draft").is_some_and(|e| e.text != loaded)
}

pub fn discard_manager_edit(s: &mut State) {
    s.settings_data.remove("manager_edit");
    s.settings_text.remove("manager.draft");
    s.model.bump();
}

fn request_manager_back(s: &mut State) {
    let Some(doc) = manager_editor_doc(s) else { return };
    if manager_doc_dirty(s, doc) {
        s.confirm = Some(crate::commands::Confirm::new(
            "Discard changes?",
            format!("Your changes to {} will not be saved.", manager_doc_title(doc)),
            "Discard",
            crate::commands::ConfirmRun::DiscardManagerEdit,
        ));
    } else {
        discard_manager_edit(s);
    }
}

fn manager_doc_limit(s: &State, doc: &str) -> usize {
    s.settings_data.get(manager_doc_key(doc)).and_then(|v| v["limit"].as_u64()).unwrap_or(8000) as usize
}

fn manager_doc_over(s: &State, doc: &str) -> bool {
    let count = s.settings_text.get("manager.draft").map(|e| e.text.chars().count()).unwrap_or(0);
    count > manager_doc_limit(s, doc)
}

fn manager_doc_can_save(s: &State, doc: &str) -> bool {
    let edit = s.settings_data.get("manager_edit");
    let saving = edit.is_some_and(|e| e["saving"] == true);
    let conflict = edit.is_some_and(|e| e["conflict"].is_object());
    manager_doc_dirty(s, doc) && !manager_doc_over(s, doc) && !conflict && !saving
}

fn put_manager_doc(s: &mut State, doc: &'static str, revision: Value) {
    let draft = s.settings_text.get("manager.draft").map(|e| e.text.clone()).unwrap_or_default();
    if let Some(edit) = s.settings_data.get_mut("manager_edit") {
        edit["saving"] = json!(true);
        edit["error"] = Value::Null;
    }
    s.model.bump();
    let key = manager_doc_key(doc);
    net::send_detailed(&s.handle, "PUT", format!("/api/manager/{doc}"), Some(json!({"text": draft, "revision": revision})), move |s: &mut State, r, _| {
        if s.settings_data.get("manager_edit").is_none() { return; }
        match r {
            Ok(v) => {
                s.settings_data.insert(key, v);
                s.settings_text.remove("manager.draft");
                s.settings_data.remove("manager_edit");
                s.settings_section = "manager".into();
                s.notice = Some("Saved".into());
                s.model.bump();
            }
            Err(e) => {
                let conflict = e.status == Some(409) || e.body.as_ref().and_then(|b| b.get("error")).and_then(Value::as_str) == Some("conflict");
                if let Some(edit) = s.settings_data.get_mut("manager_edit") {
                    edit["saving"] = json!(false);
                    if conflict {
                        let body = e.body.as_ref();
                        let text = body.and_then(|b| b.get("text")).and_then(Value::as_str).unwrap_or("").to_owned();
                        let rev = body.and_then(|b| b.get("revision")).cloned().unwrap_or(Value::Null);
                        edit["conflict"] = json!({"text": text, "revision": rev});
                        edit["error"] = Value::Null;
                    } else {
                        edit["error"] = json!(e.message);
                    }
                }
                s.model.bump();
            }
        }
    });
}

fn save_manager_doc(s: &mut State) {
    let Some(doc) = manager_editor_doc(s) else { return };
    if !manager_doc_can_save(s, doc) { return; }
    let rev = s.settings_data.get(manager_doc_key(doc)).and_then(|v| v.get("revision")).cloned().unwrap_or(Value::Null);
    put_manager_doc(s, doc, rev);
}

fn overwrite_manager_doc(s: &mut State) {
    let Some(doc) = manager_editor_doc(s) else { return };
    let rev = s.settings_data.get("manager_edit")
        .and_then(|e| e.get("conflict"))
        .and_then(|c| c.get("revision")).cloned()
        .unwrap_or(Value::Null);
    put_manager_doc(s, doc, rev);
}

fn reload_manager_doc(s: &mut State) {
    let Some(doc) = manager_editor_doc(s) else { return };
    let key = manager_doc_key(doc);
    net::send_detailed(&s.handle, "GET", format!("/api/manager/{doc}"), None, move |s: &mut State, r, _| {
        match r {
            Ok(v) => {
                let text = v["text"].as_str().unwrap_or("").to_owned();
                s.settings_data.insert(key, v);
                s.settings_text.insert("manager.draft".into(), rune::TextEdit::new(text));
                if let Some(edit) = s.settings_data.get_mut("manager_edit") {
                    edit["conflict"] = Value::Null;
                    edit["error"] = Value::Null;
                }
            }
            Err(e) => {
                if let Some(edit) = s.settings_data.get_mut("manager_edit") {
                    edit["error"] = json!(e.message);
                }
            }
        }
        s.model.bump();
    });
}

fn save_shortcut(ev: &rune::KeyEvent) -> bool {
    let s = matches!(&ev.key, rune::Key::Command('s' | 'S'))
        || matches!(&ev.key, rune::Key::Text(t) if t.eq_ignore_ascii_case("s"));
    s && (ev.mods.cmd || ev.mods.ctrl) && !ev.mods.alt && !ev.mods.shift
}

fn manager_doc_control(s: &State, id: &str, t: &Tokens) -> El {
    let doc = if id == "manager.soul" { "soul" } else { "memory" };
    row().gap(12.0).center_y()
        .child(text(manager_doc_summary(s, id)).font(META).color(t.muted).key(format!("{id}-value")))
        .child(secondary_button("Edit".into(), format!("{id}-edit"), t, move |s: &mut State| open_manager_editor(s, doc)))
}

fn manager_doc_row(s: &State, r: &Value, t: &Tokens) -> El {
    let id = r["id"].as_str().unwrap_or_default();
    let doc = if id == "manager.soul" { "soul" } else { "memory" };
    let label = r["label"].as_str().unwrap_or_default().to_owned();
    let mut label_col = col().grow(1.0).shrink().min_w(0.0).gap(3.0)
        .child(text(label.clone()).font(BASE_MED).color(t.text));
    if let Some(note) = r["note"].as_str() { label_col = label_col.child(text(note.to_owned()).font(META).color(t.muted).wrap()); }
    let press_doc = doc;
    row().key(id.to_owned()).w_full().min_h(ROW_MIN_H).px(16.0).py(12.0).gap(24.0).center_y().role("button").label(label)
        .hover_fill(t.hover)
        .child(label_col)
        .child(manager_doc_control(s, id, t))
        .on_press(move |s: &mut State| open_manager_editor(s, press_doc))
}

fn manager_editor_page(s: &State, t: &Tokens) -> El {
    let Some(doc) = manager_editor_doc(s) else { return el(); };
    let id = manager_doc_id(doc);
    let key = manager_doc_key(doc);
    let data = s.settings_data.get(key);
    let empty = rune::TextEdit::new("");
    let draft = s.settings_text.get("manager.draft").unwrap_or(&empty);
    let text_len = draft.text.chars().count();
    let limit = manager_doc_limit(s, doc);
    let over = text_len > limit;
    let edit = s.settings_data.get("manager_edit");
    let conflict = edit.is_some_and(|e| e["conflict"].is_object());
    let error = edit.and_then(|e| e["error"].as_str()).map(str::to_owned);
    let can_save = manager_doc_can_save(s, doc);
    let applies = data.and_then(|v| v["applies"].as_str()).unwrap_or(if doc == "soul" { "next_voice_call" } else { "next_episode" });
    let applies_phrase = match applies {
        "next_episode" => "the next episode",
        "next_voice_call" => "the next voice call",
        other => other,
    };
    let editor_kit = settings_editor_kit(s.resolved_dark.get());
    let area = TextArea::new(draft).plain().label(format!("{} text", manager_doc_title(doc)))
        .width(None).auto_grow(20, 60).reveal_caret_on_focus(true)
        .scroll_bar_styled(crate::theme::scroll_style(t))
        .on_edit(|s: &mut State| s.settings_text.get_mut("manager.draft").expect("manager draft initialized"))
        .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
            if save_shortcut(ev) { save_manager_doc(s); true } else { false }
        })
        .build(editor_kit).key("manager-editor-input").w_full();
    let mut card_inner = col().w_full();
    if conflict {
        card_inner = card_inner.child(row().key("manager-editor-conflict").w_full().px(16.0).py(12.0).gap(12.0).center_y()
            .child(text("Changed elsewhere since you opened it.").font(BASE).color(t.text).grow(1.0).shrink().min_w(0.0))
            .child(secondary_button("Reload".into(), "manager-conflict-reload".into(), t, reload_manager_doc))
            .child(secondary_button("Overwrite".into(), "manager-conflict-overwrite".into(), t, overwrite_manager_doc)))
            .child(divider(t));
    }
    card_inner = card_inner.child(area);
    let card = group(t).key("manager-editor-card").child(card_inner);
    let note = manifest_row(id).and_then(|r| r["note"].as_str()).unwrap_or("");
    let counter = format!("{} / {} · Applies from {}", format_chars(text_len), format_chars(limit), applies_phrase);
    let footer = row().w_full().gap(12.0).center_y()
        .child(text(counter).font(META).color(if over { t.warning } else { t.muted }).grow(1.0).shrink().min_w(0.0).key("manager-editor-counter"))
        .child(secondary_button("Cancel".into(), "manager-editor-cancel".into(), t, request_manager_back))
        .child(primary_button_state("Save".into(), "manager-editor-save".into(), t, can_save, |s| save_manager_doc(s)));
    let mut c = col().w_full().gap(12.0)
        .child(row().key("manager-editor-back").w_fit().h(32.0).pr(10.0).gap(6.0).center_y().radius(metrics::RADIUS_CONTROL)
            .role("button").label("Back to Manager").hover_fill(t.hover)
            .child(icon(&crate::icons::CHEVRON_LEFT, 16.0).color(t.muted))
            .child(text("Manager").font(BASE).color(t.secondary))
            .on_press(request_manager_back))
        .child(col().w_full().gap(4.0)
            .child(text(manager_doc_title(doc)).font(PAGE_TITLE).color(t.text).key("title"))
            .child(text(note.to_owned()).font(META).color(t.muted).wrap()))
        .child(card);
    if let Some(err) = error {
        c = c.child(text(format!("Could not save: {err}")).font(META).color(t.error).wrap().key("manager-editor-error"));
    }
    c = c.child(footer);
    c
}

fn control(s: &State, r: &Value, k: &Kit, t: &Tokens, popups: Option<&mut Vec<El>>) -> El {
    let id = r["id"].as_str().unwrap_or_default();
    let kind = r["kind"].as_str().unwrap_or_default();
    let field_kit = settings_kit(s.resolved_dark.get());
    let mut options: Vec<String> = r["options"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    match (id, kind) {
        ("mcp.max_listed_tools", _) => {
            let Some(edit) = s.settings_text.get(id) else { return loading_status(s, t) };
            let saved = saved_text(s, id);
            let dirty = edit.text.trim() != saved;
            let field = TextInput::new(edit).label("Tools listed by name (limit)").placeholder("1–1000").text_style(BASE).height(CONTROL_H)
                .on_edit(|s: &mut State| s.settings_text.get_mut("mcp.max_listed_tools").expect("MCP limit initialized"))
                .on_submit(|s: &mut State, _| save_mcp_limit(s))
                .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
                    if ev.key != rune::Key::Escape { return false; }
                    let saved = saved_text(s, "mcp.max_listed_tools");
                    let differs = s.settings_text.get("mcp.max_listed_tools").is_some_and(|e| e.text.trim() != saved);
                    if differs { revert_text(s, "mcp.max_listed_tools"); true } else { false }
                })
                .build(field_kit).key("mcp-max-listed-tools").w(260.0);
            let mut r = row().gap(8.0).center_y().child(field);
            if dirty { r = r.child(secondary_button("Save".into(), "mcp-max-listed-tools-save".into(), t, |s: &mut State| save_mcp_limit(s))); }
            r
        }
        ("manager.memory" | "manager.soul", _) => manager_doc_control(s, id, t),
        ("tools.defaults", _) => {
            let off: Vec<String> = config_value(s, "tools.disabled").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
            let mut wrap = row().w_full().gap(6.0).flex_wrap().justify_start();
            for name in ["read", "grep", "glob", "bash", "edit", "patch", "write", "web_search", "web_fetch", "firecrawl", "ask", "code"] {
                let is_off = off.iter().any(|x| x == name);
                let list = off.clone();
                wrap = wrap.child(toggle_chip(name, !is_off, t).on_press(move |s: &mut State| {
                    let next: Vec<String> = if is_off { list.iter().filter(|x| *x != name).cloned().collect() } else { list.iter().cloned().chain([name.to_owned()]).collect() };
                    app::set_config(s, "tools.disabled", json!(next));
                }));
            }
            wrap
        }
        ("keybindings.list", _) => keymap_table(t, &s.settings_search.text.trim().to_lowercase()),
        (_, "action") => {
            let label = match id {
                "dictation.stt_download" | "dictation.tts_download" => "Download",
                "dictation.stt_remove" | "dictation.tts_remove" => "Remove",
                "dictation.tts_test" => "Test",
                _ => r["label"].as_str().unwrap_or_default(),
            };
            if action_request(id).is_some() {
                let rid = id.to_owned();
                if s.is_phone() {
                    if s.settings_confirm.as_deref() != Some(id) {
                        return phone_button(label, &format!("{id}-action"), phone_style::Kind::Outlined, t, s)
                            .on_press(move |s: &mut State| s.settings_confirm = Some(rid.clone()));
                    }
                    let question = if id.ends_with("remove") { "Remove this model from Core's Hugging Face cache?" } else { "Download this model to Core's Hugging Face cache?" };
                    return col().gap(10.0).child(text(question).font(crate::phone_ui::s_note()).color(t.secondary).wrap())
                        .child(row().gap(10.0)
                            .child(phone_button("Cancel", "settings-cancel", phone_style::Kind::Outlined, t, s).on_press(|s: &mut State| s.settings_confirm = None))
                            .child(phone_button("Confirm", "settings-confirm", phone_style::Kind::Filled, t, s).on_press(move |s: &mut State| perform_action(s, &rid, None))));
                }
                if s.settings_confirm.as_deref() == Some(id) {
                    let confirm_id = rid.clone();
                    let confirm_label = if id == "browser.clear" { "Delete the Nexus browser's sign-ins, cookies and history?" } else if id == "browser.download" { "Download about 200 MB to Core's machine?" } else if id.ends_with("remove") { "Remove this model from Core's Hugging Face cache?" } else { "Download this model to Core's Hugging Face cache?" };
                    return col().gap(10.0).child(text(confirm_label).font(META).color(t.secondary).wrap())
                        .child(row().gap(8.0)
                            .child(secondary_button("Cancel".into(), "settings-cancel".into(), t, |s: &mut State| s.settings_confirm = None))
                            .child(primary_button("Confirm".into(), "settings-confirm".into(), t, move |s: &mut State| perform_action(s, &confirm_id, None))));
                }
                return secondary_button(label.to_owned(), format!("{id}-action"), t,
                    move |s: &mut State| s.settings_confirm = Some(rid.clone()));
            }
            let cmd = r["command"].as_str().unwrap_or_default().to_owned();
            let ok = commands::implemented(&cmd);
            secondary_action(label.to_owned(), format!("{id}-action"), t, ok,
                move |s: &mut State, tx: &mut Tx| commands::run(s, &cmd, tx))
        }
        (_, "number") => stepper(s, id, t),
        (_, "text") if matches!(id, "context.title_models" | "dictation.wake_acknowledgements" | "manager.model" | "manager.fallback_model" | "manager.duplex_url" | "browser.user_browser_path" | "browser.user_browser_profile") => {
            let Some(edit) = s.settings_text.get(id) else { return loading_status(s, t) };
            let field = text_row(edit, id, r["label"].as_str().unwrap_or_default(), s, t, field_kit);
            match crate::accounts::ref_account(s, &edit.text).filter(|_| id == "manager.model") {
                Some(account) => col().gap(4.0).child(field).child(text(format!("Account: {account}")).font(META).color(t.muted).key("manager-model-account")),
                None => field,
            }
        }
        ("tools.pwa_status", _) => {
            let Some(services) = s.settings_data.get("services") else { return loading_status(s, t) };
            let pwa_row = services["services"].as_array().and_then(|rows| rows.iter().find(|x| x["id"] == "pwa"));
            let status = pwa_status(pwa_row);
            let tone = if status.failed { t.error } else if status.text == "Off" { t.muted } else { t.success };
            let mut c = col().w_full().gap(4.0);
            if let Some(url) = status.url {
                let open = url.clone();
                c = c.child(row().gap(8.0).center_y().items_start()
                    .child(el().pt(6.0).child(status_dot(Some(tone), 7.0)))
                    .child(el().key("tools.pwa_status-url").role("button").label(url.clone())
                        .child(text(url).font(BASE).color(t.secondary).wrap()).grow(1.0).shrink().min_w(0.0)
                        .on_press(move |s: &mut State, tx: &mut Tx| { if let Err(e) = tx.open_url(&open) { s.notice = Some(e.to_string()); } })));
            } else {
                c = c.child(status_line(status.text, Some(tone), t));
            }
            if let Some(note) = status.note { c = c.child(text(note).font(META).color(t.muted).wrap()); }
            c
        }
        ("manager.privacy", _) => el(),
        (_, "info" | "text") => {
            let value = info(s, id);
            if value.eq_ignore_ascii_case("reading…") { loading_status(s, t) }
            else if let Some(tone) = info_tone(id, &value, s) { status_line(value, Some(tone), t) }
            else { text(value).font(BASE).color(t.muted).wrap() }
        }
        (_, "toggle") => switch_control(s, id, r["label"].as_str().unwrap_or_default(), r["default"].as_bool(), k),
        (_, "choice") => {
            if id == "browser.user_browser" {
                options = s.settings_data.get("browser").and_then(|v| v["user_browsers"].as_array()).into_iter().flatten().filter_map(|v| v["name"].as_str().map(str::to_owned)).chain(["Custom".to_owned()]).collect();
            } else if id == "agents.default_root" {
                options = std::iter::once("automatic".to_owned()).chain(s.settings_data.get("agents").map(|v| v["agents"].as_array().into_iter().flatten()
                    .filter(|a| a["mode"] != "subagent").filter_map(|a| a["name"].as_str().map(str::to_owned)).collect::<Vec<_>>()).unwrap_or_default()).collect();
            } else if id == "agents.default_effort" {
                options = ["automatic", "low", "medium", "high", "xhigh"].map(str::to_owned).to_vec();
            }
            if options.len() > 3 {
                match popups {
                    Some(layer) => picker(s, id, r["label"].as_str().unwrap_or_default(), &options, r["default"].as_str(), field_kit, t, layer),
                    None => segmented(s, id, &options, t),
                }
            } else {
                segmented(s, id, &options, t)
            }
        }
        _ => el(),
    }
}

#[derive(Clone, Debug, PartialEq)]
enum FallbackState {
    Consent { provider: Value, version: Value, notice: String },
    Unusable(String),
}

fn fallback_state(s: &State) -> Option<FallbackState> {
    let fallback = s.manager.as_ref()?.get("fallback")?.as_object()?;
    if let Some(consent) = fallback.get("consent").filter(|c| c.is_object())
        && consent.get("required").and_then(Value::as_bool) == Some(true)
    {
        return Some(FallbackState::Consent {
            provider: consent.get("provider").cloned().unwrap_or(Value::Null),
            version: consent.get("version").cloned().unwrap_or(Value::Null),
            notice: consent.get("notice").and_then(Value::as_str).unwrap_or_default().to_owned(),
        });
    }
    if fallback.get("usable").and_then(Value::as_bool) == Some(false) {
        let reason = fallback.get("reason").and_then(Value::as_str).unwrap_or_default().trim();
        if !reason.is_empty() { return Some(FallbackState::Unusable(reason.to_owned())); }
    }
    None
}

fn fallback_consent_body(state: &FallbackState) -> Option<Value> {
    let FallbackState::Consent { provider, version, .. } = state else { return None };
    let mut body = json!({"accept": true, "version": version});
    if !provider.is_null() { body["provider"] = provider.clone(); }
    Some(body)
}

fn accept_fallback_consent(s: &mut State) {
    let Some(state) = fallback_state(s) else { return };
    let Some(body) = fallback_consent_body(&state) else { return };
    net::send(&s.handle, "POST", "/api/manager/consent", Some(body), |s: &mut State, r, _| match r {
        Ok(_) => app::load_manager(s),
        Err(e) => { s.notice = Some(e); s.model.bump(); }
    });
}

fn fallback_extra(s: &State, t: &Tokens) -> Option<El> {
    match fallback_state(s)? {
        FallbackState::Consent { notice, .. } => Some(row().key("manager.fallback_model-notice").w_full().gap(12.0).center_y()
            .child(text(notice).font(META).color(t.muted).wrap().grow(1.0).shrink().min_w(0.0))
            .child(secondary_button("Accept".into(), "manager.fallback_model-accept".into(), t, accept_fallback_consent))),
        FallbackState::Unusable(reason) => Some(text(reason).font(META).color(t.muted).wrap().key("manager.fallback_model-reason")),
    }
}

fn fallback_row(s: &State, r: &Value, label: String, note: Option<String>, k: &Kit, t: &Tokens) -> El {
    let id = r["id"].as_str().unwrap_or_default();
    let row = settings_row(id, label, note, control(s, r, k, t, None), false, t);
    match fallback_extra(s, t) {
        Some(extra) => col().w_full().child(row).child(el().w_full().px(16.0).pb(12.0).child(extra)),
        None => row,
    }
}

fn keymap_commands() -> impl Iterator<Item = &'static commands::Cmd> {
    all().iter().filter(|c| c.key.is_some())
}

fn keycap(label: &str, t: &Tokens) -> El {
    el().h(20.0).px(5.0).center().radius(4.0).fill(t.panel).border(1.0, t.border)
        .child(text(label.to_owned()).font(MONO).color(t.text))
}

fn key_chips(chord: &str, t: &Tokens) -> El {
    let mut r = row().gap(3.0).center_y();
    for part in chord.split('+').filter(|p| !p.is_empty()) {
        r = r.child(keycap(&key_label(part), t));
    }
    r
}

fn keymap_row(cmd: &commands::Cmd, inset: bool, t: &Tokens) -> El {
    let row_el = row().key(cmd.id.clone()).w_full().min_h(32.0).gap(12.0).center_y()
        .child(text(cmd.title.clone()).font(BASE).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
        .child(text(context_label(&cmd.context)).font(META).color(t.faint))
        .child(key_chips(cmd.key.as_deref().unwrap_or_default(), t));
    if inset { row_el.px(16.0).py(6.0) } else { row_el.py(4.0) }
}

/// Matching keyed commands grouped by the manifest's category, in first-seen order.
fn keymap_groups(query: &str) -> (Vec<(String, Vec<&'static commands::Cmd>)>, usize) {
    let mut matched: Vec<&'static commands::Cmd> = keymap_commands().filter(|cmd| query.is_empty()
        || contains(query, &cmd.id) || contains(query, &cmd.title) || contains(query, &cmd.context)
        || contains(query, &cmd.category) || contains(query, &context_label(&cmd.context))
        || contains(query, &display_option(&cmd.category).to_lowercase())).collect();
    let total = matched.len();
    if !query.is_empty() { matched.truncate(12); }
    let mut groups: Vec<(String, Vec<&'static commands::Cmd>)> = Vec::new();
    for cmd in matched {
        let cat = display_option(&cmd.category);
        if let Some((_, list)) = groups.iter_mut().find(|(c, _)| *c == cat) { list.push(cmd); }
        else { groups.push((cat, vec![cmd])); }
    }
    (groups, total)
}

fn keymap_table(t: &Tokens, query: &str) -> El {
    let (groups, total) = keymap_groups(query);
    let mut c = col().w_full().gap(10.0);
    for (cat, cmds) in &groups {
        let mut list = col().w_full().gap(2.0).child(text(cat.clone()).font(META).color(t.muted));
        for cmd in cmds { list = list.child(keymap_row(cmd, false, t)); }
        c = c.child(list);
    }
    if total > 12 && !query.is_empty() {
        c = c.child(text(format!("{} more matching command{}", total - 12, if total - 12 == 1 { "" } else { "s" }))
            .font(META).color(t.muted).pt(4.0).key("keymap-more"));
    }
    c
}

fn keymap_page(t: &Tokens, query: &str) -> El {
    let (groups, total) = keymap_groups(query);
    let mut c = col().w_full().gap(16.0);
    for (cat, cmds) in groups {
        let mut card = group(t).key(format!("keymap-group-{}", cat.to_lowercase().replace(' ', "-")));
        for (i, cmd) in cmds.iter().enumerate() {
            if i > 0 { card = card.child(divider(t)); }
            card = card.child(keymap_row(cmd, true, t));
        }
        c = c.child(col().w_full().gap(8.0)
            .child(section_head(&cat, None, t))
            .child(card));
    }
    if total > 12 && !query.is_empty() {
        c = c.child(text(format!("{} more matching command{}", total - 12, if total - 12 == 1 { "" } else { "s" }))
            .font(META).color(t.muted).pt(4.0).key("keymap-more"));
    }
    c
}

/// The manifest's key contexts, in the words a person reads. The raw id stays searchable.
fn context_label(context: &str) -> String {
    match context {
        "global" => "Anywhere",
        "composer" | "composer_busy" => "Message box",
        "timeline" | "turn" | "tool" => "Timeline",
        "card" => "Card",
        "waiting" => "Waiting prompt",
        "sidebar" => "Sidebar",
        "sidebar.sessions" => "Sessions",
        "sidebar.files" => "Files",
        "sidebar.projects" => "Projects",
        "sidebar.git" => "Git",
        "editor" => "Editor",
        "drawer" => "Drawer",
        "dialog" => "Dialog",
        "manager.listening" | "manager.field" | "manager.card" | "manager.focused" => "Manager",
        "inspector" => "Inspector",
        "terminal" => "Terminal",
        "escape_chain" => "Escape",
        other => return other.to_owned(),
    }.to_owned()
}

/// The union of the agents a person manages here: built-ins in their list order, then any other
/// subagent-capable agent the workspace defines.
fn agent_list(s: &State) -> Vec<Value> {
    let all = s.settings_data.get("agents").and_then(|v| v["agents"].as_array()).cloned().unwrap_or_default();
    let mut out: Vec<Value> = Vec::new();
    for a in &all {
        if a["builtin"] == true { out.push(a.clone()); }
    }
    for a in all {
        if a["builtin"] == true || !matches!(a["mode"].as_str(), Some("all" | "subagent")) { continue; }
        let name = a["name"].as_str().unwrap_or_default();
        if out.iter().any(|x| x["name"].as_str() == Some(name)) { continue; }
        out.push(a);
    }
    out
}

fn agent_summary(s: &State, name: &str) -> String {
    let pool = agent_refs(s, "models", name);
    let fallbacks = agent_refs(s, "fallbacks", name);
    let skipped = pool.iter().chain(&fallbacks).filter(|m| !agent_connected(s, m)).count();
    let mut summary = match pool.len() {
        0 => "Uses the parent's model".to_owned(),
        1 => crate::accounts::ref_text(s, &pool[0]),
        n => format!("{n} models"),
    };
    if !fallbacks.is_empty() {
        summary.push_str(&format!(" · {} fallback{}", fallbacks.len(), if fallbacks.len() == 1 { "" } else { "s" }));
    }
    if skipped > 0 { summary.push_str(&format!(" · {skipped} skipped")); }
    summary
}

fn agent_badge(customized: bool, builtin: bool, t: &Tokens) -> El {
    let label = if customized { "Customized" } else if builtin { "Built-in" } else { "Custom" };
    el().h(16.0).px(5.0).center().radius(4.0).fill(t.panel).border(1.0, t.border)
        .child(text(label).font(META).color(t.muted))
}

fn page(s: &State, id: &str, k: &Kit, t: &Tokens) -> El {
    let mut c = col().w_full().gap(16.0);
    match id {
        "providers" => {
            if matches!(s.connection_status(), Some(("offline", _))) && !s.settings_data.contains_key("provider") {
                c = c.child(group(t).key("providers-offline").child(col().w_full().px(20.0).py(20.0).gap(6.0)
                    .child(text("Core isn't running").font(BASE_MED).color(t.text))
                    .child(text("Start Core to see providers and connect accounts.").font(META).color(t.muted).wrap())));
            }
            let source = if s.catalog_source.is_empty() { "models.dev".to_owned() } else { s.catalog_source.clone() };
            let source = if source.starts_with("cache") { display_option(&source) } else { source };
            // The phone's groups are plain rows on the page, under a small head.
            let phone = s.is_phone();
            let surface = || if phone { col().w_full() } else { self::group(t) };
            let head = |title: &str| if phone { row().w_full().px(16.0).pt(8.0).child(text(title.to_owned()).font(phone_style::small(500.0)).color(t.muted)) } else { section_head(title, None, t) };
            let mut group = surface().key("providers-connected-card");
            let providers = providers_in(s, true);
            let mut first = true;
            if s.settings_data.contains_key("provider") && providers.is_empty() {
                group = group.child(row().w_full().px(16.0).py(12.0)
                    .child(text("No providers connected").font(META).color(t.muted)));
                first = false;
            }
            for p in providers {
                let id = p["id"].as_str().unwrap_or_default().to_owned();
                let status = provider_row_status(s, &p);
                if !first { group = group.child(divider(t)); }
                first = false;
                group = group.child(row().key(id.clone()).w_full().min_h(52.0).px(16.0).py(12.0).gap(12.0).center_y().role("button").label(format!("{} connection", p["label"].as_str().unwrap_or_default()))
                    .hover_fill(t.hover)
                    .child(status_dot(Some(if crate::accounts::is_pending(&p) { t.warning } else { t.success }), 8.0))
                    .child(col().grow(1.0).shrink().min_w(0.0).gap(3.0)
                        .child(text(p["label"].as_str().unwrap_or_default().to_owned()).font(BASE_MED).color(t.text))
                        .child(text(status).font(META).color(t.muted).truncate()))
                    .child(icon(&crate::icons::CHEVRON_RIGHT, 14.0).color(t.faint))
                    .on_press(move |s: &mut State| open_provider(s, id.clone())));
            }
            if !first { group = group.child(divider(t)); }
            group = group.child(row().key("provider-connect-row").w_full().px(16.0).py(10.0)
                .child(if s.is_phone() {
                    phone_button("+ Connect provider", "provider-connect", phone_style::Kind::Outlined, t, s).on_press(|s: &mut State| { s.provider_connect_picker = true; })
                } else {
                    secondary_button("+ Connect provider".into(), "provider-connect".into(), t, |s: &mut State| { s.provider_connect_picker = true; })
                }));
            c = c.child(col().w_full().gap(if phone { 0.0 } else { 8.0 }).child(head("Connected")).child(group));
            let catalog = surface()
                .child(row().key("model-catalog").w_full().min_h(52.0).px(16.0).py(12.0).gap(12.0).center_y()
                    .child(col().grow(1.0).shrink().min_w(0.0).gap(3.0)
                        .child(text("Model catalog").font(BASE_MED).color(t.text))
                        .child(text(source).font(META).color(t.muted).key("model-catalog-source")))
                    .child(if s.is_phone() {
                        phone_button("Refresh", "setting-model-refresh", phone_style::Kind::Outlined, t, s).label("Refresh models").on_press(crate::app::refresh_catalog)
                    } else {
                        secondary_button("Refresh models".into(), "setting-model-refresh".into(), t, crate::app::refresh_catalog)
                    }));
            c = c.child(col().w_full().gap(if phone { 0.0 } else { 8.0 }).child(head("Catalog")).child(catalog));
        }
        "agents" => {
            let selected = s.settings_data.get("agent_detail").and_then(Value::as_str);
            if selected.is_none() {
                let mut list = col().w_full();
                for (i, a) in agent_list(s).into_iter().enumerate() {
                    if i > 0 { list = list.child(divider(t)); }
                    let name = a["name"].as_str().unwrap_or_default();
                    let summary = agent_summary(s, name);
                    let customized = a["customized"] == true;
                    let builtin = a["builtin"] == true;
                    let n = name.to_owned();
                    list = list.child(row().key(format!("agent-row-{name}")).w_full().min_h(83.0).px(16.0).py(14.0).gap(12.0).center_y().role("button")
                        .hover_fill(t.hover)
                        .child(col().grow(1.0).shrink().min_w(0.0).gap(3.0)
                            .child(text(name.to_owned()).font(BASE_MED).color(t.text))
                            .child(row().h(16.0).gap(8.0).center_y()
                                .child(text(summary).font(META).color(t.muted).truncate().shrink().min_w(0.0))
                                .child(agent_badge(customized, builtin, t))))
                        .child(icon(&crate::icons::CHEVRON_RIGHT, 14.0).color(t.faint))
                        .on_press(move |s: &mut State| { s.settings_data.insert("agent_detail", json!(n)); }));
                }
                return list;
            }
            for a in agent_list(s) {
                let name = a["name"].as_str().unwrap_or_default();
                if selected == Some(name) {
                    c = c.child(row().key("agent-back").w_fit().h(32.0).pr(10.0).gap(6.0).center_y().radius(metrics::RADIUS_CONTROL)
                        .role("button").label("Back to Agents").hover_fill(t.hover)
                        .child(icon(&crate::icons::CHEVRON_LEFT, 16.0).color(t.muted))
                        .child(text("Agents").font(BASE).color(t.secondary))
                        .on_press(|s: &mut State| { s.settings_data.remove("agent_detail"); }));
                    let mut head = col().w_full().gap(4.0)
                        .child(text(name.to_owned()).font(PAGE_TITLE).color(t.text));
                    if let Some(description) = a["description"].as_str().filter(|x| !x.is_empty()) {
                        head = head.child(text(description.to_owned()).font(META).color(t.muted).wrap());
                    }
                    c = c.child(head)
                        .child(agent_pool(s, name, "models", t))
                        .child(agent_pool(s, name, "fallbacks", t));
                    if let Some(def) = agent_definition(&a, name, t) { c = c.child(def); }
                }
            }
        }
        "mcp" => return mcp_page(s, k, t),
        "keybindings" => return keymap_page(t, &s.settings_search.text.trim().to_lowercase()),
        _ => {}
    }
    c
}

/// A section's label, from the manifest.
pub fn section_label(id: &str) -> String {
    manifest()["settings"]["section"].as_array().into_iter().flatten().find(|x| x["id"] == id)
        .and_then(|x| x["label"].as_str()).unwrap_or(id).to_owned()
}

/// The current value a phone's Settings list shows beside a section, only where the client already holds it.
pub fn phone_value(s: &State, id: &str) -> Option<String> {
    match id {
        "appearance" => current(s, "appearance.theme", &[]).map(|v| display_option(&v)),
        "providers" => s.settings_data.get("provider").map(|_| format!("{} connected", providers_in(s, true).iter().filter(|p| !crate::accounts::is_pending(p)).count())),
        "manager" => s.manager.as_ref().and_then(|v| v["enabled"].as_bool()).map(|on| display_option(&on_off(on))),
        "notifications" if s.phone.push.pwa => match s.phone.push.phase() { "on" => Some("On".into()), "off" => Some("Off".into()), _ => None },
        // Core's version is the one Nexus is known by; the client crate's own number would read as it.
        "about" => s.settings_data.get("info").and_then(|v| v["version"].as_str()).map(str::to_owned),
        _ => None,
    }
}

fn phone_button(label: &str, key: &str, kind: phone_style::Kind, t: &Tokens, _s: &State) -> El {
    phone_style::button(key, label, kind, t, t.canvas).min_h(44.0).px(16.0).w_fit()
}

/// One section as a phone's pushed page: raised cards of the rows the manifest's mobile scope keeps (a page
/// section such as Providers shows whole).
pub fn phone_section(s: &State, id: &str, t: &Tokens) -> El {
    let k = crate::theme::settings_kit(s.resolved_dark.get());
    let sec = manifest()["settings"]["section"].as_array().into_iter().flatten().find(|x| x["id"] == id);
    let mut pane = col().w_full().pb(24.0).gap(12.0);
    let Some(sec) = sec else { return pane };
    let (body, note_style) = (phone_style::list(500.0), phone_style::meta(400.0));
    let inset = |e: El| e.pl(phone_style::EDGE).pr(phone_style::RIGHT);
    if let Some(note) = sec["note"].as_str() { pane = pane.child(inset(text(note.to_owned()).font(note_style).color(t.secondary).wrap().w_full().key("note"))); }
    // A page section keeps its own cards; their text sits on the page's text edge.
    if sec["page"].as_bool() == Some(true) { pane = pane.child(col().w_full().pl(phone_style::EDGE - 16.0).pr(phone_style::RIGHT - 16.0).child(page(s, id, k, t).key("page"))); }
    let mut card = col().key("settings-card").w_full();
    let mut listed = 0;
    for r in sec["row"].as_array().into_iter().flatten().filter(|r| r["clients"] != "tui" && row_visible(s, r) && crate::phone::mobile_row(r["id"].as_str().unwrap_or_default())) {
        let rid = r["id"].as_str().unwrap_or_default();
        // The phone's session list is the one place the scope applies.
        let ok = wired(rid) || rid == "appearance.session_scope";
        let mut words = col().shrink().min_w(0.0).gap(3.0)
            .child(text(r["label"].as_str().unwrap_or_default().to_owned()).font(body).color(if ok { t.text } else { t.muted }).wrap());
        if let Some(note) = r["note"].as_str() { words = words.child(text(note.to_owned()).font(note_style).color(t.secondary).wrap()); }
        if !ok { words = words.child(text("Not editable in the Rune client yet.").font(note_style).color(t.muted)); }
        let dim = if ok { 1.0 } else { 0.6 };
        let base = |b: El| b.key(rid.to_owned()).w_full().min_h(56.0).pl(phone_style::EDGE).pr(phone_style::RIGHT).pt(12.0).pb(14.0);
        // A switch sits at the trailing edge and the whole row flips it; other controls take their own line.
        let row_el = if r["kind"] == "toggle" {
            let on = current(s, rid, &["off".into(), "on".into()]).or_else(|| r["default"].as_bool().map(on_off)).as_deref() == Some("on");
            let label = r["label"].as_str().unwrap_or_default().to_owned();
            let knob = el().absolute(if on { 22.0 } else { 2.0 }, 2.0).size(27.0, 27.0).radius(13.5).fill(if on { t.canvas } else { t.raised });
            let mut switch = el().key(format!("{rid}-switch")).size(51.0, 31.0).radius(15.5).fill(if on { t.text } else { t.scrollbar })
                .role("switch").label(label).opacity(dim).child(knob);
            if ok {
                let flip = rid.to_owned();
                switch = switch.on_press(move |s: &mut State| set(s, &flip, if on { "off" } else { "on" }));
            }
            let b = base(row()).gap(12.0).center_y().child(words.grow(1.0)).child(switch);
            if ok {
                let flip = rid.to_owned();
                b.press_fill(t.hover)
                    .on_press(move |s: &mut State| set(s, &flip, if on { "off" } else { "on" }))
            } else { b }
        } else {
            let mut b = base(col()).gap(10.0).child(words.w_full());
            if rid != "manager.privacy" { b = b.child(row().w_full().opacity(dim).child(control(s, r, k, t, None))); }
            b
        };
        if listed > 0 { card = card.child(crate::phone_parts::hairline(t.border)); }
        listed += 1;
        card = card.child(row_el);
    }
    if listed > 0 { pane = pane.child(card); }
    if id == "providers" {
        let mut layer = Vec::new();
        provider_dialog(s, k, t, &mut layer);
        provider_connect_dialog(s, k, t, &mut layer);
        rune_kit::root(pane, layer).min_w(0.0)
    } else { pane }
}

/// A section's line icon in the navigation rail.
fn section_icon(id: &str) -> &'static Icon {
    match id {
        "appearance" => &crate::icons::PALETTE,
        "editor" => &crate::icons::FILES,
        "providers" => &crate::icons::SERVER,
        "agents" => &crate::icons::SPARKLES,
        "tools" => &crate::icons::WRENCH,
        "workers" => &crate::icons::CPU,
        "browser" => &crate::icons::WEB,
        "mcp" => &crate::icons::PLUG,
        "context" => &crate::icons::LAYERS,
        "manager" => &crate::icons::MANAGER,
        "dictation" => &crate::icons::MIC,
        "keybindings" => &crate::icons::KEYBOARD,
        "notifications" => &crate::icons::BELL,
        "about" => &crate::icons::INFO,
        _ => &crate::icons::SETTINGS,
    }
}

/// Rows whose control needs the panel's whole width: a wrapping chip set reads as a sentence,
/// not as one word per line beside its note, and status values and the keymap table are full-width.
fn wide_control(id: &str) -> bool {
    matches!(id,
        "tools.defaults" | "keybindings.list" | "tools.ripgrep_status" | "tools.search_status" | "tools.pwa_status"
        | "browser.chromium" | "browser.status" | "dictation.stt_model" | "dictation.tts_model"
        | "about.versions" | "about.daemon")
}

fn settings_row(key: &str, title: String, note: Option<String>, right: El, wide: bool, t: &Tokens) -> El {
    let mut label = col().gap(3.0).child(text(title).font(BASE_MED).color(t.text));
    if let Some(note) = note { label = label.child(text(note).font(META).color(t.muted).wrap()); }
    if wide {
        col().key(key.to_owned()).w_full().min_h(ROW_MIN_H).px(16.0).py(12.0).gap(10.0)
            .child(label.grow(1.0).shrink().min_w(0.0))
            .child(right)
    } else {
        row().key(key.to_owned()).w_full().min_h(ROW_MIN_H).px(16.0).py(14.0).gap(24.0).center_y()
            .child(label.grow(1.0).shrink().min_w(0.0))
            .child(col().shrink().min_w(0.0).items_end().child(right))
    }
}

/// A subtly raised settings card with a hairline border.
fn group(t: &Tokens) -> El {
    col().key("settings-card").w_full().radius(GROUP_RADIUS).fill(t.settings_card).border(1.0, t.border).clip_rounded(GROUP_RADIUS)
}

fn divider(t: &Tokens) -> El {
    row().w_full().px(16.0).child(el().h(1.0).grow(1.0).fill(t.border))
}

fn add_row(card: El, first: &mut bool, key: &str, title: String, note: Option<String>, right: El, t: &Tokens) -> El {
    let card = if *first { card } else { card.child(divider(t)) };
    *first = false;
    card.child(settings_row(key, title, note, right, wide_control(key), t))
}

fn contains(q: &str, text: &str) -> bool { !q.is_empty() && text.to_lowercase().contains(q) }

fn section_matches(q: &str, sec: &Value) -> bool {
    contains(q, sec["label"].as_str().unwrap_or_default()) || contains(q, sec["note"].as_str().unwrap_or_default())
}

fn row_available(row: &Value) -> bool {
    let id = row["id"].as_str().unwrap_or_default();
    !id.starts_with("dictation.wake") || crate::wake::AVAILABLE
}

pub(crate) fn row_visible(s: &State, row: &Value) -> bool {
    let id = row["id"].as_str().unwrap_or_default();
    row_available(row) && (id != "tools.ripgrep_copy" || ripgrep_missing(s))
        && (id != "tools.lsp_servers" || crate::lsp_settings::rows_shown(s))
        && (id != "lsp.enabled" || !crate::lsp_settings::missing(s))
}

fn row_matches(q: &str, row: &Value) -> bool {
    contains(q, row["label"].as_str().unwrap_or_default()) || contains(q, row["note"].as_str().unwrap_or_default())
        || contains(q, row["id"].as_str().unwrap_or_default())
        || (row["id"] == "keybindings.list" && keymap_commands().any(|c| {
            contains(q, &c.id) || contains(q, &c.title) || contains(q, &c.context) || contains(q, &context_label(&c.context))
        }))
}

/// The Settings page: the manifest's section rail beside a centred content column.
fn body(s: &State, k: &Kit, t: &Tokens, popups: &mut Vec<El>) -> El {
    let m = manifest();
    let sections: HashMap<&str, &Value> = m["settings"]["section"].as_array().into_iter().flatten()
        .filter_map(|x| Some((x["id"].as_str()?, x))).collect();
    let current_id = s.settings_section.clone();
    let query = s.settings_search.text.trim().to_lowercase();
    // Rows across every section that the search keeps; empty when the field is empty.
    let mut results: Vec<(&Value, &Value)> = Vec::new();
    if !query.is_empty() {
        for sec in m["settings"]["section"].as_array().into_iter().flatten() {
            let all = section_matches(&query, sec);
            for r in sec["row"].as_array().into_iter().flatten().filter(|r| r["clients"] != "tui" && row_visible(s, r)) {
                if all || row_matches(&query, r) { results.push((sec, r)); }
            }
        }
    }
    let filtering = !query.is_empty() && !results.is_empty();

    let field = settings_kit(s.resolved_dark.get());
    let mut rail = col().w(RAIL_W).h_full().py(14.0).px(12.0).gap(4.0);
    rail = rail.child(el().key("settings-back").w_full().h(32.0).px(8.0).gap(8.0).center_y().radius(metrics::RADIUS_CONTROL)
        .role("button").label("Back to app").hover_fill(t.hover)
        .child(icon(&crate::icons::CHEVRON_LEFT, 16.0).color(t.muted))
        .child(text("Back to app").font(BASE).color(t.secondary))
        .on_press(|s: &mut State| close(s)));
    rail = rail.child(TextInput::new(&s.settings_search).label("Search settings").placeholder("Search settings")
        .leading_icon(&crate::icons::SEARCH).leading_icon_size(14.0).height(34.0)
        .text_style(BASE).on_edit(|s: &mut State| &mut s.settings_search)
        .build(field).key("settings-search").w_full().mt(4.0));
    let mut list = col().w_full().gap(2.0).pt(4.0);
    for (gi, g) in m["settings"]["rail"].as_array().into_iter().flatten().enumerate() {
        let label = g["label"].as_str().unwrap_or_default();
        let mut group = col().w_full().gap(2.0);
        let mut any = false;
        for sid in g["sections"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let Some(sec) = sections.get(sid) else { continue };
            if filtering && !section_matches(&query, sec) && !results.iter().any(|(s, _)| s["id"].as_str() == Some(sid)) { continue; }
            any = true;
            let on = sid == current_id && query.is_empty();
            let id = sid.to_owned();
            let r = row().key(sid.to_owned()).w_full().h(32.0).px(8.0).gap(10.0).center_y().radius(metrics::RADIUS_CONTROL)
                .role("tab").focusable(true).label(sec["label"].as_str().unwrap_or_default().to_owned())
                .child(icon(section_icon(sid), 16.0).color(if on { t.text } else { t.muted }))
                .child(text(sec["label"].as_str().unwrap_or_default().to_owned()).font(if on { BASE_MED } else { BASE })
                    .color(if on { t.text } else { t.secondary }).grow(1.0))
                .on_press(move |s: &mut State| { s.settings_section = id.clone(); s.settings_search = rune::TextEdit::new(""); });
            group = group.child(if on { r.fill(t.raised) } else { r.hover_fill(t.hover) });
        }
        if !any { continue; }
        if !label.is_empty() { list = list.child(col().w_full().pt(if gi == 0 { 6.0 } else { 14.0 }).pb(4.0)
            .child(col().px(8.0).child(text(label.to_owned()).font(META).color(t.muted)))); }
        list = list.child(group);
    }
    rail = rail.child(col().key("rail").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
        .child(list).scroll_bar_styled(crate::theme::scroll_style(t)));

    // A provider's detail is a page in Settings, not a dialog over it: Back returns to the list.
    if let Some(id) = s.provider_detail.clone() {
        if let Some(p) = s.settings_data.get("provider").and_then(Value::as_array).into_iter().flatten().find(|p| p["id"] == id.as_str()) {
            let detail = col().w_full().gap(12.0)
                .child(row().child(link_button("‹ Back to Providers".into(), "provider-back".into(), t, |s| {
                    s.provider_detail = None; s.provider_keying = false; s.provider_key = rune::TextEdit::new(""); s.settings_confirm = None;
                })))
                .child(text(p["label"].as_str().unwrap_or(&id).to_owned()).font(PAGE_TITLE).color(t.text).key("title"))
                .child(group(t).child(provider_detail(s, p, k, t)));
            let pane = col().key("settings-content").w_full().max_w(PAGE_W).px(32.0).pt(32.0).pb(48.0).gap(12.0).child(detail);
            return page_body(rail, pane, t);
        }
    }

    let mut pane = col().key("settings-content").w_full().max_w(PAGE_W).px(32.0).pt(32.0).pb(48.0).gap(8.0);

    if !query.is_empty() {
        let subtitle = if results.is_empty() { "No settings match.".to_owned() }
            else if results.len() > 24 { format!("24 of {} matching settings", results.len()) }
            else { format!("{} matching settings", results.len()) };
        pane = pane.child(text("Search results").font(PAGE_TITLE).color(t.text).key("title"));
        pane = pane.child(text(subtitle).font(META).color(t.muted).wrap().key("note"));
        let mut card = group(t);
        let mut first = true;
        for (sec, r) in results.iter().take(24) {
            let id = r["id"].as_str().unwrap_or_default();
            let ok = wired(id);
            let note = r["note"].as_str().map(|n| format!("{} · {n}", sec["label"].as_str().unwrap_or_default()));
            if id == "tools.lsp_servers" {
                card = crate::lsp_settings::rows(s, card, &mut first, k, t);
                continue;
            }
            if id == "manager.fallback_model" {
                if !first { card = card.child(divider(t)); }
                first = false;
                card = card.child(fallback_row(s, r, r["label"].as_str().unwrap_or_default().to_owned(), note, k, t));
                continue;
            }
            let mut right = control(s, r, k, t, Some(&mut *popups));
            if !ok { right = col().gap(3.0).opacity(0.6).child(right)
                .child(text("Not editable in the Rune client yet.").font(META).color(t.faint)); }
            card = add_row(card, &mut first, id, r["label"].as_str().unwrap_or_default().to_owned(), note, right, t);
        }
        if results.is_empty() { card = card.child(text("No settings match.").font(BASE).color(t.muted).px(16.0).py(18.0)); }
        pane = pane.child(card);
    } else if let Some(sec) = sections.get(current_id.as_str()).copied() {
        let manager_edit = current_id == "manager" && s.settings_data.contains_key("manager_edit");
        let agent_detail = current_id == "agents" && s.settings_data.contains_key("agent_detail");
        let detail = manager_edit || agent_detail;
        if !detail {
            pane = pane.child(text(sec["label"].as_str().unwrap_or_default().to_owned()).font(PAGE_TITLE).color(t.text).key("title"));
            if let Some(note) = sec["note"].as_str() {
                pane = pane.child(text(note.to_owned()).font(META).color(t.muted).wrap().key("note"));
            }
        }
        if manager_edit {
            pane = pane.child(manager_editor_page(s, t).key("page"));
        } else if detail {
            pane = pane.child(page(s, "agents", k, t).key("page"));
        } else {
            if sec["page"].as_bool() == Some(true) && current_id != "agents" {
                pane = pane.child(page(s, &current_id, k, t).key("page"));
            }
            if current_id == "keybindings" {
                pane = pane.child(page(s, &current_id, k, t).key("page"));
            }
            if current_id == "agents" {
                pane = pane.child(col().w_full().gap(8.0).pt(8.0)
                    .child(section_head("Defaults", Some("Defaults for new sessions."), t)));
            }
            let rows: Vec<&Value> = if current_id == "keybindings" { Vec::new() } else {
                sec["row"].as_array().into_iter().flatten().filter(|r| r["clients"] != "tui" && row_visible(s, r)).collect()
            };
            let mut card = group(t);
            let mut first = true;
            let mut last_group: Option<String> = None;
            for r in &rows {
                let id = r["id"].as_str().unwrap_or_default();
                let heading = r["group"].as_str();
                if heading != last_group.as_deref() {
                    if !first {
                        pane = pane.child(card);
                        card = group(t).key(format!("settings-group-{id}"));
                        first = true;
                    }
                    if let Some(heading) = heading {
                        pane = pane.child(section_head(heading, None, t).pt(24.0));
                    }
                    last_group = heading.map(str::to_owned);
                }
                if matches!(id, "manager.memory" | "manager.soul") {
                    if !first { card = card.child(divider(t)); }
                    first = false;
                    card = card.child(manager_doc_row(s, r, t));
                    continue;
                }
                let ok = wired(id);
                let note = r["note"].as_str().map(str::to_owned);
                if id == "tools.lsp_servers" {
                    card = crate::lsp_settings::rows(s, card, &mut first, k, t);
                    continue;
                }
                if id == "manager.fallback_model" {
                    if !first { card = card.child(divider(t)); }
                    first = false;
                    card = card.child(fallback_row(s, r, r["label"].as_str().unwrap_or_default().to_owned(), note, k, t));
                    continue;
                }
                let right = control(s, r, k, t, Some(&mut *popups));
                let right = if ok { right } else { col().gap(3.0).opacity(0.6).child(right)
                    .child(text("Not editable in the Rune client yet.").font(META).color(t.faint)) };
                card = add_row(card, &mut first, id, r["label"].as_str().unwrap_or_default().to_owned(), note, right, t);
            }
            // The header's "Core" button moved here: About is the settings page for the app and the Core
            // it talks to, and the native Connect screen is where the address can be changed.
            #[cfg(not(target_arch = "wasm32"))]
            if current_id == "about" {
                let core = crate::net::current_core_url().unwrap_or_else(|| "No address configured".into());
                let right = secondary_button("Change…".into(), "core-connect".into(), t, |s| { close(s); crate::connect_ui::open(s); });
                card = add_row(card, &mut first, "core-connect-row", "Core connection".into(), Some(core), right, t);
            }
            if !rows.is_empty() || current_id == "about" { pane = pane.child(card); }
            if current_id == "agents" {
                pane = pane
                    .child(col().w_full().gap(8.0).pt(16.0)
                        .child(section_head("Agents", Some("Models, fallbacks and definitions for each agent."), t)))
                    .child(group(t).key("agents-card").child(page(s, "agents", k, t).key("page")));
            }
        }
    }
    page_body(rail, pane, t)
}

/// The page's two regions: the rail and the independently scrolling content column.
fn page_body(rail: El, pane: El, t: &Tokens) -> El {
    row().key("settings-body").w_full().grow(1.0).min_w(0.0).min_h(0.0)
        .child(rail.key("rail"))
        .child(col().grow(1.0).min_w(0.0).h_full().py(8.0).pr(8.0)
            .child(col().key("settings-pane").focusable(true).grow(1.0).min_w(0.0).w_full().radius(metrics::RADIUS_CARD)
                .fill(t.settings_panel).border(1.0, t.border).clip_rounded(12.0).items_center().scroll(ScrollSpec::default())
                .child(pane).scroll_bar_styled(crate::theme::scroll_style(t))))
}

/// Settings as the window's page (not a dialog): the rail sits where the sessions sidebar does,
/// the timeline is not built at all, and Escape closes the innermost layer before the page itself.
pub fn page_view(s: &State, k: &Kit, t: &Tokens, window: (f32, f32), inset: f32, layer: &mut Vec<El>) -> El {
    if s.centre != crate::app::Centre::Settings { return el(); }
    let mut popups = Vec::new();
    let content = body(s, k, t, &mut popups).on_escape(|s: &mut State, _: &mut Tx| escape(s))
        .on_key_preview(|_s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            // `settings.navigation.search_key` ("/") focuses Search while no field has the caret.
            if !tx.text_focused() && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt
                && matches!(&ev.key, rune::Key::Text(x) if x == "/") {
                tx.focus("settings-search", false);
                return true;
            }
            false
        });
    layer.append(&mut popups);
    mcp_dialogs(s, k, t, layer);
    provider_connect_dialog(s, k, t, layer);
    agent_picker_dialog(s, k, t, layer);
    el().key("settings-page").w(window.0).h(window.1)
        .pl(if inset > 0.0 { inset } else { 0.0 })
        .fill(t.canvas).child(content)
}

/// The sections the manifest's rail lists, in order.
fn nav_sections() -> Vec<String> {
    manifest()["settings"]["rail"].as_array().into_iter().flatten()
        .flat_map(|g| g["sections"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned))
        .collect()
}

/// `settings.navigation`: `/` focuses Search, Left hands the keys to the section rail, Up/Down/Home/End
/// step the rail (as the TUI/NSH do), and Right or Enter enters the pane.
pub fn nav_key(s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if s.centre != crate::app::Centre::Settings { return false; }
    if manager_editor_doc(s).is_some() && save_shortcut(ev) { save_manager_doc(s); return true; }
    if tx.text_focused() { return false; }
    if s.provider_detail.is_some() || s.provider_connect_picker || s.settings_confirm.is_some() || s.settings_select.is_some()
        || s.settings_data.contains_key("agent_detail") || s.settings_data.contains_key("agent_picker")
        || s.settings_data.contains_key("manager_edit") { return false; }
    let ids = nav_sections();
    if ids.is_empty() { return false; }
    let focused = tx.focused().map(str::to_owned);
    let on_rail = focused.as_deref().is_some_and(|k| ids.iter().any(|id| id == k));
    let plain = !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift;
    match (&ev.key, plain, on_rail) {
        (rune::Key::Text(t), true, _) if t == "/" => { tx.focus("settings-search", false); true }
        (rune::Key::Left, true, _) => { tx.focus(s.settings_section.clone(), false); true }
        (rune::Key::Right | rune::Key::Enter, true, true) => { tx.focus("settings-pane", false); true }
        (rune::Key::Up | rune::Key::Down | rune::Key::Home | rune::Key::End, true, true) => {
            let at = ids.iter().position(|id| *id == s.settings_section).unwrap_or(0);
            let next = match ev.key {
                rune::Key::Up => at.saturating_sub(1),
                rune::Key::Down => (at + 1).min(ids.len() - 1),
                rune::Key::Home => 0,
                _ => ids.len() - 1,
            };
            s.settings_section = ids[next].clone();
            tx.focus(ids[next].clone(), false);
            true
        }
        _ => false,
    }
}

/// Escape inside the Settings modal: close the innermost layer first, then the modal.
pub fn escape(s: &mut State) {
    if s.confirm.is_some() { return; }
    if !s.settings_search.text.is_empty() { s.settings_search = rune::TextEdit::new(""); return; }
    if s.settings_select.take().is_some() { return; }
    if s.settings_confirm.take().is_some() { return; }
    if s.provider_keying { s.provider_keying = false; s.provider_key = rune::TextEdit::new(""); return; }
    if s.provider_connect_picker { s.provider_connect_picker = false; return; }
    if crate::accounts::cancel_rename(s) { return; }
    if s.provider_detail.take().is_some() { s.provider_keying = false; s.provider_key = rune::TextEdit::new(""); return; }
    if manager_editor_doc(s).is_some() { request_manager_back(s); return; }
    if s.settings_data.remove("agent_detail").is_some() { return; }
    close(s);
}

fn close(s: &mut State) {
    s.centre = crate::app::Centre::Session;
    s.settings_search = rune::TextEdit::new("");
    s.settings_select = None;
    s.settings_confirm = None;
    s.settings_data.remove("agent_detail");
    s.settings_data.remove("agent_picker");
    s.settings_data.remove("manager_edit");
    s.settings_text.remove("manager.draft");
    s.provider_detail = None;
    s.provider_connect_picker = false;
    s.provider_keying = false;
    s.provider_key = rune::TextEdit::new("");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_settings_have_shared_group_boundaries() {
        let sections = manifest()["settings"]["section"].as_array().unwrap();
        let rows = sections.iter().find(|s| s["id"] == "appearance").unwrap()["row"].as_array().unwrap();
        let groups: Vec<_> = rows.iter().filter_map(|r| Some((r["id"].as_str()?, r["group"].as_str()?))).collect();
        assert_eq!(groups, [
            ("appearance.theme", "Display"),
            ("appearance.sidebar", "Workspace and timeline"),
            ("appearance.session_scope", "Sessions"),
        ]);
    }

    #[test]
    fn mcp_limit_validates_rounds_and_bounds() {
        assert_eq!(mcp_limit(""), None);
        assert_eq!(mcp_limit("NaN"), None);
        assert_eq!(mcp_limit("12.6"), Some(13));
        assert_eq!(mcp_limit("-5"), Some(1));
        assert_eq!(mcp_limit("1001"), Some(1000));
    }

    #[test]
    fn core_rows_map_to_the_config_paths_they_read_and_write() {
        assert_eq!(config_path("appearance.animations"), Some("ui.reduced_motion"));
        assert_eq!(config_path("appearance.timeline_detail"), Some("ui.detail"));
        assert_eq!(config_path("tools.default_permission"), Some("defaults.permission"));
        assert_eq!(config_path("context.handoff_percent"), Some("context.handoff_percent"));
        assert_eq!(config_path("manager.enabled"), Some("manager.enabled"));
        assert_eq!(config_path("browser.engine"), Some("browser.engine"));
        assert_eq!(config_path("browser.open_links"), Some("links.open_in"));
        assert_eq!(config_path("appearance.theme"), None);
        assert_eq!(config_path("not.a.row"), None);
    }

    #[test]
    fn the_browser_engine_row_is_a_wired_core_choice_from_the_manifest() {
        let row = manifest()["settings"]["section"].as_array().into_iter().flatten()
            .flat_map(|sec| sec["row"].as_array().into_iter().flatten())
            .find(|r| r["id"] == "browser.engine").expect("the manifest has browser.engine");
        assert_eq!(row["kind"], "choice");
        assert_eq!(row["default"], "auto");
        assert_eq!(row["options"], json!(["auto", "cef", "chrome-for-testing", "system"]));
        assert!(wired("browser.engine"));
        assert_eq!(config_path("browser.engine"), Some("browser.engine"));
    }

    #[test]
    fn manager_voice_settings_offer_duplex_live_and_cascade() {
        let rows: Vec<Value> = manifest()["settings"]["section"].as_array().into_iter().flatten()
            .filter(|sec| sec["id"] == "manager")
            .flat_map(|sec| sec["row"].as_array().into_iter().flatten()).cloned().collect();
        let row = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(row("manager.mode")["kind"], "choice");
        assert_eq!(row("manager.mode")["default"], "duplex");
        assert_eq!(row("manager.mode")["options"], json!(["duplex", "live", "cascade"]));
        assert_eq!(row("manager.duplex_url")["kind"], "text");
        assert_eq!(row("manager.duplex_url")["label"], "Nexus Full Duplex URL");
        assert_eq!(row("manager.duplex_url")["default"], "ws://127.0.0.1:8765/voice");
        assert!(rows.iter().all(|r| r["id"] != "manager.lfm_warm"));
        assert!(rows.iter().any(|r| r["id"] == "manager.live_warm"));
        assert!(wired("manager.mode") && wired("manager.duplex_url") && wired("manager.live_warm"));
        assert_eq!(config_path("manager.duplex_url"), Some("manager.duplex_url"));
        assert_eq!(config_path("manager.live_warm"), Some("manager.live_warm"));
        assert_eq!(text_value("manager.duplex_url", " ws://10.0.0.2:9000/voice "), json!("ws://10.0.0.2:9000/voice"));
        assert_eq!(text_value("manager.duplex_url", "  "), json!("ws://127.0.0.1:8765/voice"));
    }

    #[test]
    fn the_browser_link_row_names_the_two_destinations() {
        let row = manifest()["settings"]["section"].as_array().into_iter().flatten()
            .flat_map(|sec| sec["row"].as_array().into_iter().flatten())
            .find(|r| r["id"] == "browser.open_links").expect("the manifest has browser.open_links");
        assert_eq!(row["kind"], "choice");
        assert_eq!(row["default"], "Nexus browser");
        assert_eq!(row["options"], json!(["Nexus browser", "System browser"]));
        assert!(wired("browser.open_links"));
    }

    #[test]
    fn editor_settings_rows_are_client_local_and_wired() {
        let rows: Vec<Value> = manifest()["settings"]["section"].as_array().into_iter().flatten()
            .filter(|sec| sec["id"] == "editor")
            .flat_map(|sec| sec["row"].as_array().into_iter().flatten()).cloned().collect();
        let row = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap_or_else(|| panic!("missing {id}"));
        for (id, kind) in [
            ("editor.auto_save", "choice"),
            ("editor.trim_trailing_whitespace", "toggle"),
            ("editor.final_newline", "toggle"),
            ("editor.indent_guides", "toggle"),
            ("editor.default_markdown_view", "choice"),
            ("editor.auto_reveal", "toggle"),
            ("editor.blame", "toggle"),
        ] {
            let r = row(id);
            assert_eq!(r["kind"], kind, "{id}");
            assert_eq!(r["clients"], if matches!(id, "editor.auto_reveal" | "editor.blame") { "rune" } else { "nsh" }, "{id}");
            assert_eq!(r["scope"], "client", "{id}");
            assert!(wired(id), "{id} is not wired");
        }
        assert_eq!(row("editor.auto_reveal")["default"], false);
        assert_eq!(row("editor.trim_trailing_whitespace")["default"], false);
        assert_eq!(row("editor.final_newline")["default"], false);
        assert_eq!(row("editor.indent_guides")["default"], true);
        assert_eq!(row("editor.default_markdown_view")["default"], "rich");
        assert_eq!(row("editor.default_markdown_view")["options"], json!(["live", "rich"]));
    }

    #[test]
    fn client_prefs_round_trip_and_accept_missing_fields() {
        let p = ClientPrefs {
            dark: Some(true), left_open: Some(false), right_open: Some(true), right_section: Some("inspector".into()),
            show_archived: Some(true), show_automation_runs: Some(true), all_projects: Some(true),
            option_key: Some(false), notification_sounds: Some(false),
            wake: Some(true), wake_nexus: Some(false), wake_hey_nexus: Some(true), wake_sensitivity: Some("high".into()),
            turn_rail: Some(false), scrollbar: Some(true), anchor_prompt: Some(true), zoom: Some(1.25),
            auto_save: Some("after delay".into()),
            general: Some(true), project: Some("p1".into()),
            board_open: Some(true),
        };
        assert_eq!(serde_json::from_str::<ClientPrefs>(&serde_json::to_string(&p).unwrap()).unwrap(), p);
        assert_eq!(serde_json::from_str::<ClientPrefs>("{}").unwrap(), ClientPrefs::default());
        let restored: ClientPrefs = serde_json::from_str(r#"{"show_automation_runs":true}"#).unwrap();
        assert_eq!(restored.show_automation_runs, Some(true));
        assert_eq!(restored.wake, None);
    }

    #[test]
    fn wake_settings_defaults_match_the_manifest_rows_and_persist() {
        let wake = crate::wake::WakeSettings::default();
        assert_eq!((wake.enabled(), wake.nexus(), wake.hey_nexus(), wake.sensitivity()), (false, true, true, "normal"));
        let rows: Vec<&Value> = manifest()["settings"]["section"].as_array().into_iter().flatten()
            .filter(|sec| sec["id"] == "dictation")
            .flat_map(|sec| sec["row"].as_array().into_iter().flatten()).collect();
        let row = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(row("dictation.wake")["kind"], "toggle");
        assert_eq!(row("dictation.wake")["default"], false);
        assert_eq!(row("dictation.wake_nexus")["kind"], "toggle");
        assert_eq!(row("dictation.wake_nexus")["default"], true);
        assert_eq!(row("dictation.wake_hey_nexus")["kind"], "toggle");
        assert_eq!(row("dictation.wake_hey_nexus")["default"], true);
        assert_eq!(row("dictation.wake_sensitivity")["kind"], "choice");
        assert_eq!(row("dictation.wake_sensitivity")["default"], "normal");
        assert_eq!(row("dictation.wake_sensitivity")["options"], json!(["low", "normal", "high"]));
        for id in ["dictation.wake", "dictation.wake_nexus", "dictation.wake_hey_nexus", "dictation.wake_sensitivity"] {
            assert!(wired(id), "{id} is not wired");
        }
        let prefs: ClientPrefs = serde_json::from_str(r#"{"wake":true,"wake_nexus":false,"wake_hey_nexus":true,"wake_sensitivity":"high"}"#).unwrap();
        assert_eq!((prefs.wake, prefs.wake_nexus, prefs.wake_hey_nexus, prefs.wake_sensitivity.as_deref()), (Some(true), Some(false), Some(true), Some("high")));
        let json = serde_json::to_string(&prefs).unwrap();
        let again: ClientPrefs = serde_json::from_str(&json).unwrap();
        assert_eq!(again, prefs);
        assert_eq!(row_available(&json!({"id":"dictation.wake"})), crate::wake::AVAILABLE);
        assert!(row_available(&json!({"id":"dictation.option_key"})));
    }

    #[test]
    fn the_chromium_row_names_the_install_state_not_its_build_id() {
        assert_eq!(browser_chromium_line(&json!({"state": "missing", "version": "158.8127107"})), "Not installed");
        assert_eq!(browser_chromium_line(&json!({"state": "ready", "version": "158.8127107"})), "Installed 158.8127107");
        assert_eq!(browser_chromium_line(&json!({"state": "downloading", "bytes": 50_000_000, "total": 200_000_000})), "Downloading 25% · 50 of 200 MB");
        assert_eq!(browser_chromium_line(&json!({"state": "broken", "error": "checksum failed"})), "Broken: checksum failed");
        assert_eq!(browser_chromium_line(&json!({})), "Not installed");
    }

    #[test]
    fn number_rows_use_the_manifest_bounds() {
        assert_eq!(number_bounds("mcp.max_listed_tools"), (1, 1000, 1));
        assert_eq!(number_bounds("context.handoff_percent"), (50, 95, 5));
    }

    #[test]
    fn editable_text_maps_to_core_types() {
        assert_eq!(text_value("context.title_models", "a/b, c/d, ,"), json!(["a/b", "c/d"]));
        assert_eq!(text_value("dictation.wake_acknowledgements", " On it,  Yes? , ,"), json!(["On it", "Yes?"]));
        assert_eq!(text_value("manager.model", " a/b "), json!("a/b"));
    }

    #[test]
    fn wake_acknowledgements_row_round_trips_the_config_array() {
        assert_eq!(config_path("dictation.wake_acknowledgements"), Some("wake.acknowledgements"));
        assert!(wired("dictation.wake_acknowledgements"));
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        s.config = Some(json!({"values": {"wake": {"acknowledgements": ["On it", "Listening"]}}}));
        assert_eq!(info(&s, "dictation.wake_acknowledgements"), "On it, Listening");
        let value = text_value("dictation.wake_acknowledgements", &info(&s, "dictation.wake_acknowledgements"));
        assert_eq!(value, json!(["On it", "Listening"]));
        s.config = Some(json!({"values": {"wake": {"acknowledgements": value}}}));
        assert_eq!(info(&s, "dictation.wake_acknowledgements"), "On it, Listening");
        init_text(&mut s);
        assert_eq!(s.settings_text.get("dictation.wake_acknowledgements").map(|e| e.text.as_str()), Some("On it, Listening"));
        s.config = Some(json!({"values": {"wake": {"acknowledgements": []}}}));
        assert_eq!(info(&s, "dictation.wake_acknowledgements"), "");
        assert_eq!(text_value("dictation.wake_acknowledgements", ""), json!([]));
    }

    #[test]
    fn pwa_status_text_maps_each_core_state() {
        assert_eq!(pwa_status(Some(&json!({"id":"pwa","state":"off"}))).text, "Off");
        assert_eq!(pwa_status(Some(&json!({"id":"pwa","state":"building"}))).text, "Building the phone app…");
        assert_eq!(pwa_status(Some(&json!({"id":"pwa","state":"starting"}))).text, "Starting…");
        let running = pwa_status(Some(&json!({"id":"pwa","state":"running","url":"https://nexus.example.ts.net/","note":"Open it in Safari."})));
        assert_eq!(running.text, "https://nexus.example.ts.net/");
        assert_eq!(running.url.as_deref(), Some("https://nexus.example.ts.net/"));
        assert_eq!(running.note.as_deref(), Some("Open it in Safari."));
        assert!(!running.failed);
        let failed = pwa_status(Some(&json!({"id":"pwa","state":"failed","error":"Tailscale is not running."})));
        assert_eq!(failed.text, "Tailscale is not running.");
        assert!(failed.failed && failed.url.is_none());
    }

    #[test]
    fn pwa_changed_replaces_the_services_row() {
        let mut services = json!({"services":[{"id":"search","state":"running"},{"id":"pwa","state":"off","url":null}]});
        let row = json!({"id":"pwa","label":"Phone app (PWA)","state":"running","url":"https://nexus.example.ts.net/","error":null,"note":null});
        assert!(merge_pwa_row(&mut services, &row));
        assert_eq!(services["services"].as_array().unwrap().len(), 2);
        assert_eq!(services["services"][1]["state"], "running");
        assert_eq!(services["services"][1]["url"], "https://nexus.example.ts.net/");
        assert_eq!(services["services"][0]["id"], "search");
    }

    #[test]
    fn pwa_status_row_is_wired_and_reads_the_core_toggle_path() {
        let row = manifest()["settings"]["section"].as_array().into_iter().flatten()
            .flat_map(|sec| sec["row"].as_array().into_iter().flatten())
            .find(|r| r["id"] == "tools.pwa").expect("the manifest has tools.pwa");
        assert_eq!(row["kind"], "toggle");
        assert_eq!(row["default"], false);
        assert_eq!(config_path("tools.pwa"), Some("pwa.enabled"));
        assert!(wired("tools.pwa") && wired("tools.pwa_status"));
    }

    #[test]
    fn ripgrep_setting_shows_status_copy_only_when_missing_and_copies_the_install_command() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        let status_row = json!({"id":"tools.ripgrep_status","kind":"info","clients":"both"});
        let copy_row = json!({"id":"tools.ripgrep_copy","kind":"action","clients":"both"});
        assert!(row_visible(&s, &status_row) && !row_visible(&s, &copy_row));
        assert_eq!(info(&s, "tools.ripgrep_status"), "reading…");
        s.settings_data.insert("services", json!({"services":[
            {"id":"ripgrep","found":true,"path":"/opt/homebrew/bin/rg","version":"16.0.0","install_command":"brew install ripgrep"}
        ]}));
        assert_eq!(info(&s, "tools.ripgrep_status"), "ripgrep 16.0.0 · /opt/homebrew/bin/rg");
        assert!(!row_visible(&s, &copy_row));
        assert!(ripgrep_install_command(&s).is_none());
        assert!(ripgrep_copy_reason(&s).is_some());
        s.settings_data.insert("services", json!({"services":[
            {"id":"ripgrep","found":false,"path":null,"version":null,"install_command":"brew install ripgrep"}
        ]}));
        assert_eq!(info(&s, "tools.ripgrep_status"), "Not installed · using the slower built-in search");
        assert!(row_visible(&s, &copy_row));
        assert!(ripgrep_copy_reason(&s).is_none());
        assert_eq!(ripgrep_install_command(&s).as_deref(), Some("brew install ripgrep"));
        assert!(wired("tools.ripgrep_status") && wired("tools.ripgrep_copy"));
    }

    #[test]
    fn settings_actions_use_core_endpoints() {
        assert_eq!(action_request("browser.clear"), Some(("POST", "/api/browser/clear")));
        assert_eq!(action_request("dictation.tts_remove"), Some(("DELETE", "/api/voice/tts")));
        assert_eq!(action_request("unknown"), None);
    }

    #[test]
    fn mcp_header_request_preserves_values_and_rejects_invalid_input() {
        assert_eq!(mcp_header_body(" Authorization: Bearer a:b "), Some(json!({"entry":{"headers":{"Authorization":"Bearer a:b"}}})));
        for input in ["missing colon", ": value", "name: "] { assert_eq!(mcp_header_body(input), None); }
        assert_eq!(mcp_base("global"), "/api/mcp");
        assert_eq!(mcp_base("project-id"), "/api/project/project-id/mcp");
        assert_eq!(mcp_add_body(" https://example.com/mcp "), Some(json!({"entry":{"url":"https://example.com/mcp"}})));
        assert_eq!(mcp_add_body("example.com"), None);
        assert_eq!(mcp_toggle_body(true), json!({"entry":{"enabled":false}}));
        assert_eq!(mcp_toggle_body(false), json!({"entry":{"enabled":null}}));
    }

    #[test]
    fn about_shows_the_api_version_as_major_minor() {
        assert_eq!(api_version(&json!({"major":1,"minor":7})), "1.7");
        assert_eq!(api_version(&json!({"major":0,"minor":12})), "0.12");
        assert_eq!(api_version(&json!({"major":1})), "{\"major\":1}");
    }

    #[test]
    fn key_contexts_read_as_the_places_they_name() {
        assert_eq!(context_label("global"), "Anywhere");
        assert_eq!(context_label("composer_busy"), "Message box");
        assert_eq!(context_label("sidebar.sessions"), "Sessions");
        assert_eq!(context_label("timeline"), "Timeline");
        assert_eq!(context_label("manager.field"), "Manager");
        assert_eq!(context_label("inspector"), "Inspector");
        assert_eq!(context_label("escape_chain"), "Escape");
        assert_eq!(context_label("future.context"), "future.context");
    }

    #[test]
    fn keybinding_search_matches_command_ids_contexts_and_labels() {
        let row = json!({"id":"keybindings.list","label":"Command keys","note":"Every command."});
        let cmd = keymap_commands().next().expect("the manifest has a keyed command");
        assert!(row_matches(&cmd.id.to_lowercase(), &row));
        assert!(row_matches("escape_chain", &row));
        assert!(row_matches("anywhere", &row));
        assert!(!row_matches("zzz-no-command", &row));
    }

    #[test]
    fn keymap_lists_every_manifest_binding_including_unimplemented_contexts() {
        let listed: Vec<_> = keymap_commands().collect();
        assert_eq!(listed.len(), all().iter().filter(|cmd| cmd.key.is_some()).count());
        assert!(listed.iter().any(|cmd| cmd.context == "inspector"));
        assert!(listed.iter().any(|cmd| cmd.context.starts_with("manager")));
    }

    #[test]
    fn only_wrapping_controls_take_the_whole_row() {
        assert!(wide_control("tools.defaults"));
        assert!(wide_control("keybindings.list"));
        assert!(wide_control("about.versions"));
        assert!(wide_control("tools.pwa_status"));
        assert!(!wide_control("manager.model"));
        assert!(!wide_control("tools.pwa"));
    }
    #[test]
    fn the_agent_model_picker_finds_an_account_by_its_label() {
        let mut s = State::new(rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el())).handle());
        for id in ["claude", "claude-2"] {
            let r = format!("{id}/sonnet");
            s.catalog.insert(r.clone(), crate::app::CatalogModel { name: "Sonnet".into(), provider: id.into(), context: 0, efforts: Vec::new(),
                zmx: false, input_cost: None, output_cost: None, cache_read_cost: None, tiers: Vec::new() });
            s.catalog_order.push(r);
        }
        s.account_ui.models.insert("claude-2".into(), ("claude".into(), "Work".into()));
        s.settings_text.insert("agent.query".into(), rune::TextEdit::new("work"));
        assert_eq!(agent_pick_matches(&s, "models", "build"), ["claude-2/sonnet"]);
    }

    #[test]
    fn manager_fallback_model_is_a_wired_rune_text_row_below_model() {
        let rows = manifest()["settings"]["section"].as_array().unwrap().iter()
            .find(|s| s["id"] == "manager").unwrap()["row"].as_array().unwrap();
        let ids: Vec<&str> = rows.iter().filter_map(|r| r["id"].as_str()).collect();
        let model = ids.iter().position(|id| *id == "manager.model").unwrap();
        assert_eq!(ids.get(model + 1), Some(&"manager.fallback_model"));
        let row = rows.iter().find(|r| r["id"] == "manager.fallback_model").unwrap();
        assert_eq!(row["label"], "Fallback model");
        assert_eq!(row["group"], "Manager");
        assert_eq!(row["kind"], "text");
        assert_eq!(row["scope"], "core");
        assert_eq!(row["clients"], "rune");
        assert_eq!(row["default"], "codex/gpt-6-luna");
        assert_eq!(manifest_row("manager.model").unwrap()["note"], "Manager model written as provider/model.");
        assert_eq!(config_path("manager.fallback_model"), Some("manager.fallback_model"));
        assert!(wired("manager.fallback_model"));
        assert_eq!(text_value("manager.fallback_model", " codex/gpt-6-luna "), json!("codex/gpt-6-luna"));
        assert_eq!(text_value("manager.fallback_model", ""), json!(""));
    }

    #[test]
    fn manager_fallback_consent_notice_and_unusable_reason_follow_the_manager_status() {
        let app = rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        let mut s = State::new(app.handle());
        assert_eq!(fallback_state(&s), None, "a Core without the field is tolerated");
        s.manager = Some(json!({"enabled": true}));
        assert_eq!(fallback_state(&s), None);
        s.manager = Some(json!({"fallback": {"model": "codex/gpt-6-luna", "usable": true, "reason": "", "consent": {"required": false}}}));
        assert_eq!(fallback_state(&s), None);
        s.manager = Some(json!({"fallback": {"model": "codex/gpt-6-luna", "usable": false, "reason": "not connected", "consent": {"required": false}}}));
        assert_eq!(fallback_state(&s), Some(FallbackState::Unusable("not connected".into())));
        s.manager = Some(json!({"fallback": {"model": "codex/gpt-6-luna", "usable": false, "reason": "acknowledge the notice",
            "consent": {"provider": "codex", "version": 1, "required": true, "accepted_at": null, "notice": "Session text goes to OpenAI."}}}));
        let state = fallback_state(&s).expect("the fallback consent notice");
        assert_eq!(state, FallbackState::Consent { provider: json!("codex"), version: json!(1), notice: "Session text goes to OpenAI.".into() });
        assert_eq!(fallback_consent_body(&state), Some(json!({"accept": true, "provider": "codex", "version": 1})));
        assert_eq!(fallback_consent_body(&FallbackState::Unusable("x".into())), None);
    }

    #[test]
    fn providers_in_separates_connected_from_connectable_and_skips_mock() {
        let mut s = State::new(rune::App::new(rune::AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el())).handle());
        s.settings_data.insert("provider", json!([
            {"id":"mock","label":"Mock","connected":true,"methods":[]},
            {"id":"copilot","label":"GitHub Copilot","connected":true,"methods":["api_key"]},
            {"id":"local","label":"Local","connected":false,"verified":false,"methods":["api_key"]},
            {"id":"claude","label":"Claude","connected":false,"verified":true,"methods":["browser"]}
        ]));
        let ids = |connected| providers_in(&s, connected).iter().map(|p| p["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(ids(true), ["copilot"]);
        assert_eq!(ids(false), ["local", "claude"]);
        s.settings_data.insert("provider", json!([
            {"id":"mock","label":"Mock","connected":true,"methods":[]},
            {"id":"claude","label":"Claude","connected":false,"methods":["browser"]}
        ]));
        assert!(providers_in(&s, true).is_empty(), "no connected providers");
        assert_eq!(providers_in(&s, false).len(), 1, "the entry's picker still lists claude");
    }

}
