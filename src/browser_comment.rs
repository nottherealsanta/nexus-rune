//! Point and comment in the live browser pane and window (plan 67 §4.5, step 6).
//!
//! Core's injected script draws the page's hover box, pins and drag rectangle; Rune draws the
//! native overlay bar, pin badges, comment popover and push-to-talk UI, and sends picks,
//! removals, mode changes, comments and (native) microphone transcripts.

use std::collections::HashMap;

use rune::{El, Key, KeyEvent, PointerButton, PointerEvent, TextEdit, Tx, col, el, row, text};
use serde_json::{Value, json};

use crate::app::State;
use crate::net;
use crate::theme::Tokens;
use crate::ui::{BASE, BASE_MED, META};

pub const MAX_PINS: usize = 20;
const POPOVER_W: f32 = 340.0;
const POPOVER_H: f32 = 214.0;
const BAR_TOP: f32 = 8.0;
const HOLD: f64 = 0.25;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
const PARTIAL_EVERY: f64 = 0.4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Off,
    Element,
    Region,
}

impl Mode {
    fn wire(self) -> &'static str {
        match self { Mode::Off => "off", Mode::Element => "element", Mode::Region => "region" }
    }
}

/// A pin as Core's injected script reported it, plus the user's comment draft.
#[derive(Clone, Debug, PartialEq)]
pub struct Pin {
    pub n: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub selector: String,
    pub role: String,
    pub name: String,
    pub html: String,
    pub region: bool,
    pub comment: String,
    pub kind: String,
    pub elements: Vec<Value>,
    pub text: String,
    pub rects: Vec<Value>,
}

impl Pin {
    fn label(&self) -> String {
        if self.kind == "group" { return format!("{} elements", self.elements.len()); }
        if self.kind == "text" { return "Text".to_owned(); }
        if self.region { return "Region".to_owned(); }
        if self.name.is_empty() { return if self.role.is_empty() { "element".to_owned() } else { self.role.clone() }; }
        format!("{} · {}", if self.role.is_empty() { "element" } else { &self.role }, self.name)
    }
}

struct SpaceHold {
    at: f64,
    started: bool,
}

struct VoiceNote {
    pin: u32,
    base: String,
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    rec: Option<crate::voice::Recorder>,
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    transcribing: bool,
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    last_partial: f64,
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    partial_busy: bool,
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    pending_final: Option<Vec<u8>>,
}

#[derive(Default)]
pub struct TabComments {
    pub mode: Mode,
    pub pins: Vec<Pin>,
    pub active: Option<u32>,
    pub popover: TextEdit,
    /// The live surface's laid-out size in points; pin coordinates are viewport CSS px.
    pub surface: (f32, f32),
    hover: Option<Value>,
    hover_at: f64,
    hover_serial: u64,
    pointer_down: Option<(f32, f32)>,
    drag_to: Option<(f32, f32)>,
    drag_alt: bool,
    drag_cmd: bool,
    pending: Vec<Value>,
    pending_requests: usize,
    command_held: bool,
    voice: Option<VoiceNote>,
    pub voice_status: Option<String>,
    space: Option<SpaceHold>,
    last_input: f64,
}

#[derive(Default)]
pub struct Comments {
    pub tabs: HashMap<String, TabComments>,
    pub notice: Option<String>,
}

impl Comments {
    pub fn tab(&self, id: &str) -> Option<&TabComments> { self.tabs.get(id) }
    pub fn tab_mut(&mut self, id: &str) -> &mut TabComments { self.tabs.entry(id.to_owned()).or_default() }
}

// --------------------------------------------------------------------------------------------------- geometry

/// Map a pin's viewport CSS box into the live surface's points. The live surface is sized to the
/// page viewport by `Viewer::resize`, so CSS px and Rune points are 1:1; only exposure is clamped.
pub fn map_pin(pin: &Pin, surface: (f32, f32)) -> [f32; 4] {
    let (sw, sh) = (surface.0.max(1.0), surface.1.max(1.0));
    let x = pin.x.clamp(0.0, sw);
    let y = pin.y.clamp(0.0, sh);
    let w = pin.w.max(0.0).min(sw - x);
    let h = pin.h.max(0.0).min(sh - y);
    [x, y, w, h]
}

/// Put the popover below the pin when it fits, else above, else clamp beside/below.
pub fn popover_position(pin: &Pin, surface: (f32, f32), size: (f32, f32)) -> (f32, f32, &'static str) {
    let (sw, sh) = (surface.0.max(1.0), surface.1.max(1.0));
    let [x, y, w, h] = map_pin(pin, surface);
    let margin = 8.0;
    let gap = 10.0;
    let top_bound = BAR_TOP + 34.0;
    let bottom_bound = sh - margin;
    let left_bound = margin;
    let right_bound = sw - margin;
    let below = bottom_bound - (y + h) - gap;
    let above = y - top_bound - gap;
    let (mut left, mut top, side);
    if below >= size.1 {
        side = "bottom"; left = x; top = y + h + gap;
    } else if above >= size.1 {
        side = "top"; left = x; top = y - size.1 - gap;
    } else {
        let right = right_bound - (x + w) - gap;
        let left_space = x - left_bound - gap;
        if right >= size.0 {
            side = "right"; left = x + w + gap; top = y + h / 2.0 - size.1 / 2.0;
        } else if left_space >= size.0 {
            side = "left"; left = x - size.0 - gap; top = y + h / 2.0 - size.1 / 2.0;
        } else {
            side = if below >= above { "bottom" } else { "top" };
            top = if side == "bottom" { y + h + gap } else { y - size.1 - gap };
            left = x;
        }
    }
    left = left.clamp(left_bound, (right_bound - size.0).max(left_bound));
    top = top.clamp(top_bound, (bottom_bound - size.1).max(top_bound));
    (left, top, side)
}

/// The `POST …/comment` body: every pin passes its received fields through unchanged, plus its
/// final comment text.
pub fn payload(pins: &[Pin]) -> Value {
    json!({"pins": pins.iter().map(|pin| { let mut value = json!({
        "n": pin.n,
        "x": pin.x, "y": pin.y, "w": pin.w, "h": pin.h,
        "selector": pin.selector,
        "role": pin.role,
        "name": pin.name,
        "html": pin.html,
        "region": pin.region,
        "comment": pin.comment,
    });
        if !pin.kind.is_empty() { value["kind"] = json!(pin.kind); }
        if pin.kind == "group" { value["elements"] = json!(pin.elements); }
        if pin.kind == "text" { value["text"] = json!(pin.text); }
        value
    }).collect::<Vec<_>>()})
}

#[cfg(any(test, not(any(target_arch = "wasm32", target_os = "ios"))))]
fn merge_text(base: &str, text: &str) -> String {
    let left = base.trim_end();
    let right = text.trim_start();
    if left.is_empty() { text.to_owned() } else if right.is_empty() { base.to_owned() } else { format!("{left} {right}") }
}

// ------------------------------------------------------------------------------------------------ Core events

fn parse_pin(value: &Value) -> Option<Pin> {
    let num = value.get("n").and_then(Value::as_u64)? as u32;
    let f = |k: &str| value.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32;
    let s = |k: &str| value.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    Some(Pin {
        n: num, x: f("x"), y: f("y"), w: f("w"), h: f("h"),
        selector: s("selector"), role: s("role"), name: s("name"), html: s("html"),
        region: value.get("region").and_then(Value::as_bool).unwrap_or(false), comment: String::new(),
        kind: s("kind"), elements: value.get("elements").and_then(Value::as_array).cloned().unwrap_or_default(),
        text: s("text"), rects: value.get("rects").and_then(Value::as_array).cloned().unwrap_or_default(),
    })
}

fn input_key(id: &str) -> String { format!("browser-comment-input-{id}") }

/// Fold `browser.pick` into the tab's comment state. Core's in-page overlay owns the drawing;
/// Rune only mirrors picks and moves its native editor.
pub fn event(s: &mut State, data: &Value, tx: &mut Tx) {
    let Some(tab) = data.get("tab").and_then(Value::as_str).filter(|id| !id.is_empty()) else { return };
    match data.get("kind").and_then(Value::as_str).unwrap_or("") {
        "pick" => {
            let Some(pin) = data.get("pin").and_then(parse_pin) else { return };
            let n = pin.n;
            let region = pin.region;
            let existing = s.browser_comment.tabs.get(tab).and_then(|t| t.pins.iter().find(|p| p.n == n)).cloned();
            let full = s.browser_comment.tabs.get(tab).is_some_and(|t| t.pins.len() >= MAX_PINS) && existing.is_none();
            if full {
                s.notice = Some(format!("Up to {MAX_PINS} pins per comment. Send or remove one to keep going."));
                return;
            }
            let t = s.browser_comment.tab_mut(tab);
            if existing.is_some() {
                if let Some(slot) = t.pins.iter_mut().find(|p| p.n == n) {
                    let comment = std::mem::take(&mut slot.comment);
                    *slot = Pin { comment, ..pin };
                }
            } else {
                t.pins.push(pin);
            }
            t.mode = if region { Mode::Region } else { Mode::Element };
            t.active = Some(n);
            let comment = t.pins.iter().find(|p| p.n == n).map(|p| p.comment.clone()).unwrap_or_default();
            t.popover = TextEdit::new(comment);
            t.voice_status = None;
            s.model.bump();
            tx.focus(input_key(tab), false);
        }
        "pin_moved" => {
            let moved = data.get("pin").unwrap_or(data);
            let Some(n) = moved.get("n").and_then(Value::as_u64).map(|n| n as u32) else { return };
            let t = s.browser_comment.tab_mut(tab);
            if let Some(pin) = t.pins.iter_mut().find(|p| p.n == n) {
                if let Some(x) = moved.get("x").and_then(Value::as_f64) { pin.x = x as f32; }
                if let Some(y) = moved.get("y").and_then(Value::as_f64) { pin.y = y as f32; }
                if let Some(w) = moved.get("w").and_then(Value::as_f64) { pin.w = w as f32; }
                if let Some(h) = moved.get("h").and_then(Value::as_f64) { pin.h = h as f32; }
                s.model.bump();
            }
        }
        "cancel" => {
            if let Some(t) = s.browser_comment.tabs.get_mut(tab) {
                t.mode = Mode::Off;
                t.pins.clear();
                t.active = None;
                t.voice = None;
                t.space = None;
                t.voice_status = None;
                t.popover = TextEdit::new("");
                s.model.bump();
            }
        }
        _ => {}
    }
}

// -------------------------------------------------------------------------------------------------- requests

fn save_active(t: &mut TabComments) {
    let Some(n) = t.active else { return };
    let text = t.popover.text.clone();
    if let Some(pin) = t.pins.iter_mut().find(|p| p.n == n) { pin.comment = text; }
}

fn post(s: &mut State, path: String, body: Value, what: &'static str) {
    net::send(&s.handle, "POST", path, Some(body), move |s: &mut State, result, _| {
        if let Err(error) = result { s.notice = Some(format!("{what}: {error}")); }
        s.model.bump();
    });
}

fn reset_local(t: &mut TabComments) {
    t.mode = Mode::Off;
    t.pins.clear();
    t.active = None;
    t.voice = None;
    t.space = None;
    t.voice_status = None;
    t.popover = TextEdit::new("");
    t.hover = None;
    t.pointer_down = None;
    t.drag_to = None;
    t.pending.clear();
    t.pending_requests = 0;
    t.command_held = false;
    t.hover_serial = t.hover_serial.wrapping_add(1);
}

fn drag_rect(a: (f32, f32), b: (f32, f32)) -> Option<[f32; 4]> {
    if (a.0 - b.0).hypot(a.1 - b.1) <= 6.0 { return None; }
    Some([a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs()])
}

fn add_native_pin(s: &mut State, id: &str, mut value: Value, tx: &mut Tx) {
    let t = s.browser_comment.tab_mut(id);
    if t.mode == Mode::Off || t.pins.len() >= MAX_PINS { return; }
    let n = t.pins.len() as u32 + 1;
    value["n"] = json!(n);
    let Some(pin) = parse_pin(&value) else { return };
    save_active(t);
    t.pins.push(pin);
    t.active = Some(n);
    t.popover = TextEdit::new("");
    s.model.bump();
    tx.focus(input_key(id), false);
}

fn rect_value(rect: [f32; 4], elements: Vec<Value>) -> Value {
    let [x, y, w, h] = rect;
    if elements.is_empty() { json!({"x":x,"y":y,"w":w,"h":h,"region":true}) }
    else {
        let f = |e: &Value, k: &str| e.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let left = elements.iter().map(|e| f(e, "x")).fold(f64::INFINITY, f64::min);
        let top = elements.iter().map(|e| f(e, "y")).fold(f64::INFINITY, f64::min);
        let right = elements.iter().map(|e| f(e, "x") + f(e, "w")).fold(f64::NEG_INFINITY, f64::max);
        let bottom = elements.iter().map(|e| f(e, "y") + f(e, "h")).fold(f64::NEG_INFINITY, f64::max);
        json!({"kind":"group","x":left,"y":top,"w":right-left,"h":bottom-top,"elements":elements})
    }
}

fn rect_pin(s: &mut State, id: &str, rect: [f32; 4]) {
    let owner = id.to_owned();
    let [x, y, w, h] = rect;
    net::send(&s.handle, "POST", format!("/api/browser/tabs/{}/hit-test/rect", crate::panes::encode(id)),
        Some(json!({"x":x,"y":y,"w":w,"h":h})), move |s: &mut State, result, tx| {
            match result {
                Ok(value) => add_native_pin(s, &owner, rect_value(rect, value["elements"].as_array().cloned().unwrap_or_default()), tx),
                Err(error) => { s.notice = Some(format!("Could not inspect area: {error}")); s.model.bump(); }
            }
        });
}

fn text_value(mut value: Value) -> Option<Value> {
    if value.get("text").and_then(Value::as_str).unwrap_or("").trim().is_empty() { return None; }
    if let Some(element) = value.get("element").filter(|v| v.is_object()).cloned() {
        for key in ["selector", "role", "name"] { value[key] = element.get(key).cloned().unwrap_or(json!("")); }
    }
    value["kind"] = json!("text");
    Some(value)
}

fn text_pin(s: &mut State, id: &str, start: (f32, f32), end: (f32, f32)) {
    let owner = id.to_owned();
    net::send(&s.handle, "POST", format!("/api/browser/tabs/{}/selection", crate::panes::encode(id)),
        Some(json!({"start":{"x":start.0,"y":start.1},"end":{"x":end.0,"y":end.1}})),
        move |s: &mut State, result, tx| match result {
            Ok(value) => { if let Some(value) = text_value(value) { add_native_pin(s, &owner, value, tx); } }
            Err(error) => { s.notice = Some(format!("Could not select text: {error}")); s.model.bump(); }
        });
}

fn toggle_element(elements: &mut Vec<Value>, element: Value) {
    let selector = element.get("selector").and_then(Value::as_str).unwrap_or("");
    if let Some(i) = elements.iter().position(|e| e.get("selector").and_then(Value::as_str).unwrap_or("") == selector) {
        elements.remove(i);
    } else if !selector.is_empty() && elements.len() < MAX_PINS { elements.push(element); }
}

// Hold Cmd while clicking to toggle elements; releasing it commits one group and opens its editor.
// Wait for outstanding hit tests so a quick release cannot lose the final click.
fn finish_selection(s: &mut State, id: &str, tx: &mut Tx) {
    let t = s.browser_comment.tab_mut(id);
    if t.command_held || t.pending_requests != 0 || t.pending.is_empty() { return; }
    let elements = std::mem::take(&mut t.pending);
    add_native_pin(s, id, rect_value([0.0; 4], elements), tx);
}

pub fn modifiers(s: &mut State, mods: rune::Mods, tx: &mut Tx) {
    if mods.cmd { return; }
    let ids: Vec<String> = s.browser_comment.tabs.iter().filter(|(_, t)| t.command_held).map(|(id, _)| id.clone()).collect();
    for id in ids {
        s.browser_comment.tab_mut(&id).command_held = false;
        finish_selection(s, &id, tx);
        s.model.bump();
    }
}

fn toggle_at(s: &mut State, id: &str, x: f32, y: f32) {
    s.browser_comment.tab_mut(id).pending_requests += 1;
    let owner = id.to_owned();
    net::send(&s.handle, "POST", format!("/api/browser/tabs/{}/hit-test/point", crate::panes::encode(id)),
        Some(json!({"x":x,"y":y})), move |s: &mut State, result, tx| {
            let t = s.browser_comment.tab_mut(&owner);
            if t.mode == Mode::Off { return; }
            t.pending_requests = t.pending_requests.saturating_sub(1);
            if let Ok(value) = result {
                if let Some(element) = value.get("element").filter(|v| v.is_object()) { toggle_element(&mut t.pending, element.clone()); }
            }
            finish_selection(s, &owner, tx);
            s.model.bump();
        });
}

fn point_pin(s: &mut State, id: &str, x: f32, y: f32) {
    let owner = id.to_owned();
    net::send(&s.handle, "POST", format!("/api/browser/tabs/{}/hit-test/point", crate::panes::encode(id)),
        Some(json!({"x": x, "y": y})), move |s: &mut State, result, tx| {
            let Some(mut element) = result.ok().and_then(|v| v.get("element").filter(|e| e.is_object()).cloned()) else { return };
            let t = s.browser_comment.tab_mut(&owner);
            if t.mode == Mode::Off || t.pins.len() >= MAX_PINS { return; }
            let n = t.pins.len() as u32 + 1;
            element["n"] = json!(n);
            let Some(pin) = parse_pin(&element) else { return };
            save_active(t);
            t.pins.push(pin);
            t.active = Some(n);
            t.popover = TextEdit::new("");
            s.model.bump();
            tx.focus(input_key(&owner), false);
        });
}

fn hover(s: &mut State, id: &str, x: f32, y: f32) {
    let now = crate::fmt::now();
    let t = s.browser_comment.tab_mut(id);
    if now - t.hover_at < 0.08 { return; }
    t.hover_at = now;
    t.hover_serial = t.hover_serial.wrapping_add(1);
    let serial = t.hover_serial;
    let owner = id.to_owned();
    net::send(&s.handle, "POST", format!("/api/browser/tabs/{}/hit-test/point", crate::panes::encode(id)),
        Some(json!({"x": x, "y": y})), move |s: &mut State, result, _| {
            let Some(t) = s.browser_comment.tabs.get_mut(&owner) else { return };
            if t.mode == Mode::Off || t.hover_serial != serial { return; }
            t.hover = result.ok().and_then(|v| v.get("element").filter(|e| e.is_object()).cloned());
            s.model.bump();
        });
}

/// Turn a pick mode on or off. Starting a mode clears the previous local pins, as the extension
/// starts every inspect session empty; Core clears the page's pins on `off`.
pub fn set_mode(s: &mut State, id: &str, mode: Mode) {
    let t = s.browser_comment.tab_mut(id);
    let was = t.mode;
    if mode != Mode::Off && mode != was {
        t.pins.clear();
        t.active = None;
        t.popover = TextEdit::new("");
    }
    if mode == Mode::Off { reset_local(t); }
    t.mode = mode;
    s.model.bump();
    post(s, format!("/api/browser/tabs/{}/pick", crate::panes::encode(id)),
         json!({"mode": mode.wire()}), "Could not change comment mode");
}

pub fn toggle_mode(s: &mut State, id: &str, mode: Mode) {
    let current = s.browser_comment.tabs.get(id).map(|t| t.mode).unwrap_or_default();
    set_mode(s, id, if current == mode { Mode::Off } else { mode });
}

pub fn exit(s: &mut State, id: &str) {
    let t = s.browser_comment.tab_mut(id);
    reset_local(t);
    s.model.bump();
    post(s, format!("/api/browser/tabs/{}/pick", crate::panes::encode(id)),
         json!({"mode": "off"}), "Could not close comment mode");
}

pub fn remove_pin(s: &mut State, id: &str, n: u32) {
    {
        let t = s.browser_comment.tab_mut(id);
        t.pins.retain(|p| p.n != n);
        for (i, pin) in t.pins.iter_mut().enumerate() { pin.n = i as u32 + 1; }
        if t.active == Some(n) {
            t.active = None;
            t.popover = TextEdit::new("");
        } else if let Some(active) = t.active
            && let Some(pin) = t.pins.iter().find(|p| p.n == active)
        {
            t.popover = TextEdit::new(pin.comment.clone());
        }
        if t.pins.len() < MAX_PINS { s.notice = None; }
        s.model.bump();
    }
    post(s, format!("/api/browser/tabs/{}/pick", crate::panes::encode(id)),
         json!({"action": "remove", "pin": n}), "Could not remove the pin");
}

pub fn open_pin(s: &mut State, id: &str, n: u32) -> String {
    let key = input_key(id);
    let t = s.browser_comment.tab_mut(id);
    save_active(t);
    if let Some(pin) = t.pins.iter().find(|p| p.n == n) { t.popover = TextEdit::new(pin.comment.clone()); }
    t.active = Some(n);
    s.model.bump();
    key
}

/// The user's real input in an owned page feeds Core's soft yield. At most once a second.
pub fn report_input(s: &mut State, id: &str) {
    if !s.resources.tabs.iter().any(|tab| tab.id == id) { return; }
    let now = crate::fmt::now();
    let t = s.browser_comment.tab_mut(id);
    if now - t.last_input < 1.0 { return; }
    t.last_input = now;
    net::send(&s.handle, "POST", format!("/api/browser/tabs/{}/input", crate::panes::encode(id)),
        Some(json!({})), |_, _, _| {});
}

/// Save the active pin's draft and close its editor, staying in pick mode for the next pin.
pub fn stack(s: &mut State, id: &str) {
    let t = s.browser_comment.tab_mut(id);
    save_active(t);
    t.active = None;
    s.model.bump();
}

pub fn send(s: &mut State, id: &str) {
    let (body, any) = {
        let t = s.browser_comment.tab_mut(id);
        save_active(t);
        (payload(&t.pins), t.pins.iter().any(|p| !p.comment.trim().is_empty()))
    };
    if !any { return; }
    let sid = id.to_owned();
    net::send(&s.handle, "POST", format!("/api/browser/tabs/{}/comment", crate::panes::encode(id)), Some(body),
        move |s: &mut State, result, _| {
            match result {
                Ok(_) => {
                    if let Some(t) = s.browser_comment.tabs.get_mut(&sid) { reset_local(t); }
                    s.notice = Some("Sent".into());
                }
                Err(error) => s.notice = Some(format!("Could not send the comment: {error}")),
            }
            s.model.bump();
        });
}

/// Enter in the popover sends; Cmd/Ctrl+Enter is the extension's Stack shortcut.
pub fn submit(s: &mut State, id: &str) {
    stack_or_send(s, id, false);
}

fn stack_or_send(s: &mut State, id: &str, stack_current: bool) {
    if stack_current {
        let enabled = s.browser_comment.tabs.get(id).is_some_and(|t| t.active.is_some() && !t.popover.text.trim().is_empty());
        if enabled { stack(s, id); }
    } else {
        send(s, id);
    }
}

/// Esc: cancel voice, close the popover and leave pick mode. True when the comment UI owned it.
pub fn escape(s: &mut State) -> bool {
    let ids: Vec<String> = s.browser_comment.tabs.iter()
        .filter(|(_, t)| t.mode != Mode::Off || t.active.is_some() || t.voice.is_some() || t.space.is_some())
        .map(|(id, _)| id.clone()).collect();
    let Some(id) = ids.first().cloned() else { return false };
    if let Some(t) = s.browser_comment.tabs.get_mut(&id) {
        cancel_voice(t);
        reset_local(t);
    }
    s.model.bump();
    post(s, format!("/api/browser/tabs/{}/pick", crate::panes::encode(&id)),
         json!({"mode": "off"}), "Could not close comment mode");
    true
}

/// The browser window has no full app key map; it only needs Esc for comment mode.
pub fn window_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if ev.key == Key::Escape { escape(s) } else { false }
}

// ----------------------------------------------------------------------------------------------------- voice

fn chat_key(id: &str) -> String { input_key(id) }

fn insert_space(t: &mut TabComments) {
    let at = t.popover.focus.min(t.popover.text.len());
    t.popover.set_selection(at, at);
    t.popover.insert(" ");
}

fn cancel_voice(t: &mut TabComments) {
    if let Some(v) = t.voice.take()
        && let Some(pin) = t.pins.iter_mut().find(|p| p.n == v.pin)
    {
        pin.comment = v.base.clone();
        t.popover = TextEdit::new(v.base);
    }
    t.space = None;
    t.voice_status = None;
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn start_voice(s: &mut State, id: &str) {
    let Some(n) = s.browser_comment.tabs.get(id).and_then(|t| t.active) else { return };
    let Some(base) = s.browser_comment.tabs.get(id).map(|t| t.popover.text.clone()) else { return };
    if s.browser_comment.tabs.get(id).is_some_and(|t| t.voice.is_some()) { return; }
    let started = crate::voice::start();
    let mut notice = None;
    {
        let t = s.browser_comment.tab_mut(id);
        match started {
            Ok(rec) => {
                t.voice = Some(VoiceNote {
                    pin: n, base, rec: Some(rec), transcribing: false,
                    last_partial: crate::fmt::now(), partial_busy: false, pending_final: None,
                });
                t.voice_status = Some("Listening…".into());
            }
            Err(error) => {
                t.voice_status = Some(format!("Voice isn't available: {error}"));
                notice = Some(format!("Microphone: {error}"));
            }
        }
    }
    if notice.is_some() { s.notice = notice; }
    s.model.bump();
}

#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
fn start_voice(_s: &mut State, _id: &str) {}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn send_partial(s: &mut State, id: &str, wav: Vec<u8>) {
    let owner = id.to_owned();
    net::send_bytes(&s.handle, "POST", "/api/voice/transcribe?partial=1".to_owned(), "audio/wav", wav,
        move |s: &mut State, result, _| {
            let text = result.ok().and_then(|v| v.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned));
            let mut final_wav = None;
            if let Some(t) = s.browser_comment.tabs.get_mut(&owner) {
                if let Some(v) = &mut t.voice {
                    v.partial_busy = false;
                    if let Some(text) = text {
                        let merged = merge_text(&v.base, &text);
                        if let Some(pin) = t.pins.iter_mut().find(|p| p.n == v.pin) { pin.comment = merged.clone(); }
                        if t.active == Some(v.pin) { t.popover = TextEdit::new(merged); }
                    }
                    if v.transcribing { final_wav = v.pending_final.take(); }
                }
            }
            s.model.bump();
            if let Some(wav) = final_wav { send_final(s, &owner, wav); }
        });
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn send_final(s: &mut State, id: &str, wav: Vec<u8>) {
    let owner = id.to_owned();
    net::send_bytes(&s.handle, "POST", "/api/voice/transcribe".to_owned(), "audio/wav", wav,
        move |s: &mut State, result, _| {
            let text = match &result {
                Ok(v) => v.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned),
                Err(error) => {
                    s.notice = Some(format!("Transcription failed: {error}"));
                    None
                }
            };
            if let Some(t) = s.browser_comment.tabs.get_mut(&owner) {
                let Some(v) = t.voice.take() else { return };
                match text {
                    Some(text) => {
                        let merged = merge_text(&v.base, &text);
                        if let Some(pin) = t.pins.iter_mut().find(|p| p.n == v.pin) { pin.comment = merged.clone(); }
                        if t.active == Some(v.pin) { t.popover = TextEdit::new(merged); }
                        t.voice_status = None;
                    }
                    None => t.voice_status = Some("Didn't catch that".into()),
                }
            }
            s.model.bump();
        });
}

fn stop_voice(s: &mut State, id: &str) {
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
    {
        let mut wav = None;
        let mut send_now = false;
        if let Some(t) = s.browser_comment.tabs.get_mut(id)
            && let Some(v) = &mut t.voice
        {
            v.transcribing = true;
            if let Some(rec) = v.rec.take() { wav = Some(crate::voice::wav(&rec)); }
            if wav.as_ref().is_some_and(|w| w.len() <= 44) { wav = None; }
            send_now = !v.partial_busy;
            if !send_now { v.pending_final = wav.clone(); }
            t.voice_status = Some("Transcribing…".into());
        }
        if send_now && let Some(wav) = wav { send_final(s, id, wav); }
        s.model.bump();
    }
    #[cfg(any(target_arch = "wasm32", target_os = "ios"))]
    { let _ = (s, id); }
}

/// Space down in the popover: an empty draft begins a hold-to-talk gesture instead of typing.
pub fn space_down(s: &mut State, id: &str, ev: &KeyEvent) -> bool {
    let space = matches!(&ev.key, Key::Text(t) if t == " ") || matches!(&ev.key, Key::Command(' '));
    if !space || ev.mods.ctrl || ev.mods.alt || ev.mods.cmd { return false; }
    let Some(t) = s.browser_comment.tabs.get_mut(id) else { return false };
    if t.mode == Mode::Off || t.active.is_none() || !t.popover.text.trim().is_empty() { return false; }
    if t.voice.is_some() { return true; }
    if t.space.is_some() { return true; }
    t.space = Some(SpaceHold { at: crate::fmt::now(), started: false });
    true
}

/// Space up: a quick tap inserts a space, a hold stops recording and transcribes.
pub fn space_up(s: &mut State, id: &str, ev: &KeyEvent) -> bool {
    let space = matches!(&ev.key, Key::Text(t) if t == " ") || matches!(&ev.key, Key::Command(' '));
    if !space { return false; }
    let Some(hold) = s.browser_comment.tabs.get_mut(id).and_then(|t| t.space.take()) else { return false };
    if hold.started {
        stop_voice(s, id);
    } else {
        let t = s.browser_comment.tab_mut(id);
        insert_space(t);
        s.model.bump();
    }
    true
}

/// Poll holds and partial transcription; called from both the app and the browser window.
pub fn poll(s: &mut State, _tx: &mut Tx) -> bool {
    let now = crate::fmt::now();
    let ids: Vec<String> = s.browser_comment.tabs.keys().cloned().collect();
    let mut changed = false;
    for id in ids {
        let start = s.browser_comment.tabs.get(&id).is_some_and(|t| t.space.as_ref().is_some_and(|h| !h.started && now - h.at >= HOLD));
        if start {
            if let Some(t) = s.browser_comment.tabs.get_mut(&id)
                && let Some(h) = &mut t.space { h.started = true; }
            start_voice(s, &id);
            changed = true;
        }
        #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
        {
            let wav = s.browser_comment.tabs.get(&id).and_then(|t| {
                let v = t.voice.as_ref()?;
                if v.transcribing || v.partial_busy || now - v.last_partial < PARTIAL_EVERY { return None; }
                let rec = v.rec.as_ref()?;
                let wav = crate::voice::wav_snapshot(rec);
                (wav.len() > 44).then_some(wav)
            });
            if let Some(wav) = wav {
                if let Some(t) = s.browser_comment.tabs.get_mut(&id)
                    && let Some(v) = &mut t.voice { v.partial_busy = true; v.last_partial = now; }
                send_partial(s, &id, wav);
                changed = true;
            }
        }
    }
    changed
}

// ------------------------------------------------------------------------------------------------------- UI

fn live(s: &State, id: &str) -> bool {
    #[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
    { return s.live_browser.surface(id).is_some(); }
    #[cfg(not(all(target_os = "macos", not(target_arch = "wasm32"))))]
    { let _ = (s, id); false }
}

/// Wrap the live preview with the native comment layer. It is a no-op unless the live surface is
/// actually showing (screenshot panes and remote clients keep no comment controls).
pub fn wrap(s: &State, id: &str, t: &Tokens, preview: El) -> El {
    if !live(s, id) {
        return preview;
    }
    let owner = id.to_owned();
    col().key("browser-comment-surface").w_full().h_full().min_h(0.0)
        .on_layout_tx(move |s: &mut State, [_, _, w, h], _| {
            let surface = s.browser_comment.tab_mut(&owner).surface;
            if (surface.0 - w).abs() > 0.5 || (surface.1 - h).abs() > 0.5 {
                s.browser_comment.tab_mut(&owner).surface = (w, h);
                s.model.bump();
            }
        })
        .child(preview)
        .child(overlay(s, id, t))
}

fn small_button(label: &'static str, key: String, enabled: bool, t: &Tokens,
                run: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let color = if enabled { t.secondary } else { t.faint };
    let mut b = el().key(key).h(24.0).px(8.0).center().radius(5.0).role("button").label(label)
        .opacity(if enabled { 1.0 } else { 0.45 });
    if enabled { b = b.hover_fill(t.hover).on_press_tx(move |s: &mut State, tx: &mut Tx| run(s, tx)); }
    b.child(text(label).font(META).color(color))
}

fn bar(s: &State, id: &str, tab: &TabComments, t: &Tokens) -> El {
    let region = s.resources.tabs.iter().find(|x| x.id == id);
    let working = region.is_some_and(|x| s.model.busy(&x.session));
    let inspecting = tab.mode != Mode::Off;
    let status = if inspecting { "Click an element or drag a region".to_owned() }
        else if working { "Nexus agent · working".to_owned() }
        else { "Nexus agent · idle".to_owned() };
    let dot = if inspecting || working { t.info } else { t.faint };
    let mut bar = row().key("browser-comment-bar").h(32.0).gap(8.0).center_y().px(10.0).radius(8.0)
        .fill(t.raised).border(1.0, t.border_strong)
        .child(el().w(6.0).h(6.0).radius(3.0).fill(dot).a11y_hidden())
        .child(text(status.clone()).font(META).color(if inspecting { t.text } else { t.secondary }));
    if inspecting {
        let sid = id.to_owned();
        bar = bar.child(small_button("Done", format!("browser-comment-done-{id}"), true, t,
            move |s, _| exit(s, &sid)));
    } else {
        let comment_id = id.to_owned();
        bar = bar.child(small_button("Comment", format!("browser-comment-element-{id}"), true, t,
            move |s, tx| { toggle_mode(s, &comment_id, Mode::Element); tx.focus("browser-comment-input-layer", false); }));
        let region_id = id.to_owned();
        bar = bar.child(small_button("Region", format!("browser-comment-region-{id}"), true, t,
            move |s, tx| { toggle_mode(s, &region_id, Mode::Region); tx.focus("browser-comment-input-layer", false); }));
        bar = bar.child(text("Esc closes").font(META).color(t.faint));
    }
    col().key("browser-comment-bar-wrap").absolute(0.0, BAR_TOP).w_full().items_center().child(bar)
}

/// The page draws the pin box and its numbered badge (Core's injected picker); Rune only lays an invisible
/// press target over the badge so clicking it reopens that pin's comment.
fn pin_box(id: &str, pin: &Pin, _active: bool, surface: (f32, f32), t: &Tokens) -> El {
    let [x, y, w, h] = map_pin(pin, surface);
    let open_id = id.to_owned();
    let n = pin.n;
    el().key(format!("browser-comment-pin-{}", pin.n)).absolute(x, y).w(w.max(2.0)).h(h.max(2.0))
        .child(el().key(format!("browser-comment-badge-{}", pin.n)).absolute(-12.0, -12.0).w(24.0).h(24.0)
            .center().radius(12.0).fill(t.info)
            .role("button").label(format!("Edit pin {n}'s comment"))
            .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                let key = open_pin(s, &open_id, n);
                tx.focus(&key, false);
            }).child(text(n.to_string()).font(META).color(t.text)))
}

fn popover(id: &str, tab: &TabComments, pin: &Pin, t: &Tokens) -> El {
    let (x, y, _side) = popover_position(pin, tab.surface, (POPOVER_W, POPOVER_H));
    let key = chat_key(id);
    let edit_id = id.to_owned();
    let submit_id = id.to_owned();
    let stack_id = id.to_owned();
    let send_id = id.to_owned();
    let remove_id = id.to_owned();
    let remove_n = pin.n;
    let comment_count = tab.pins.iter().filter(|p| {
        if tab.active == Some(p.n) { !tab.popover.text.trim().is_empty() } else { !p.comment.trim().is_empty() }
    }).count();
    let can_send = comment_count > 0;
    let can_stack = !tab.popover.text.trim().is_empty() && tab.pins.len() < MAX_PINS;
    let send_label: &'static str = if comment_count > 1 { "Send comments" } else { "Send" };
    let mut voice = row().w_full().gap(6.0).center_y().padding(6.0).radius(6.0).fill(t.panel).border(1.0, t.border);
    voice = voice.child(text(tab.voice_status.clone().unwrap_or_default()).font(META).color(t.warning).truncate());
    let mut body = col().key("browser-comment-popover").absolute(x, y).w(POPOVER_W).padding(10.0).gap(7.0)
        .radius(10.0).fill(t.raised).border(1.0, t.border_strong)
        .child(row().w_full().gap(8.0).center_y()
            .child(text(format!("#{}", pin.n)).font(BASE_MED).color(t.text))
            .child(text(pin.label()).font(META).color(t.muted).truncate().grow(1.0).shrink().min_w(0.0))
            .child(small_button("×", format!("browser-comment-remove-{}-{}", id, pin.n), true, t,
                move |s, _| remove_pin(s, &remove_id, remove_n))));
    if tab.voice_status.is_some() || tab.voice.is_some() { body = body.child(voice); }
    let field = rune::text_input(&tab.popover, BASE).key(key).label("Comment").color(t.text).caret_color(t.text).w_full().h(74.0).radius(6.0)
        .fill(t.panel).border(1.0, t.border).placeholder("What about this?", t.faint)
        .on_edit(move |s: &mut State| &mut s.browser_comment.tab_mut(&edit_id).popover)
        .on_submit(move |s: &mut State, _tx: &mut Tx| submit(s, &submit_id));
    body = body.child(field)
        .child(row().w_full().gap(8.0).center_y()
            .child(text("Enter sends · Shift+Enter newline · Hold Space to talk").font(META).color(t.faint)
                .truncate().grow(1.0).shrink().min_w(0.0))
            .child(small_button("Stack", format!("browser-comment-stack-{}-{}", id, pin.n), can_stack, t,
                move |s, _| stack(s, &stack_id)))
            .child(small_button(send_label, format!("browser-comment-send-{}-{}", id, pin.n), can_send, t,
                move |s, _| send(s, &send_id))));
    body
}

fn overlay(s: &State, id: &str, t: &Tokens) -> El {
    let tab = s.browser_comment.tab(id);
    let mut layer = col().key("browser-comment-layer").absolute(0.0, 0.0).w_full().h_full();
    let Some(tab) = tab else { return layer };
    if tab.mode != Mode::Off {
        let hover_id = id.to_owned();
        let drag_id = id.to_owned();
        let input = el().key("browser-comment-input-layer").absolute(0.0, 0.0).w_full().h_full()
            .focusable(true).cursor(rune::Cursor::Crosshair).pointer_buttons([PointerButton::Middle])
            .on_pointer_move_local(move |s: &mut State, p: PointerEvent, _| hover(s, &hover_id, p.x, p.y))
            .on_drag(move |s: &mut State, d: &mut rune::Drag, tx| {
                match d.phase {
                    rune::Phase::Down => {
                        let tab = s.browser_comment.tab_mut(&drag_id);
                        if tx.mods().cmd { save_active(tab); tab.active = None; }
                        tab.pointer_down = Some((d.x, d.y)); tab.drag_to = Some((d.x, d.y));
                        tab.drag_alt = tx.mods().alt; tab.drag_cmd = tx.mods().cmd;
                        tab.command_held = tx.mods().cmd;
                        tx.focus("browser-comment-input-layer", false);
                    }
                    rune::Phase::Up => {
                        let tab = s.browser_comment.tab_mut(&drag_id);
                        let start = tab.pointer_down.take();
                        let alt = tab.drag_alt;
                        let cmd = tab.drag_cmd;
                        tab.drag_to = None;
                        if let Some(start) = start {
                            if let Some(rect) = drag_rect(start, (d.x, d.y)) {
                                if alt { text_pin(s, &drag_id, start, (d.x, d.y)); } else { rect_pin(s, &drag_id, rect); }
                            }
                            else if cmd { toggle_at(s, &drag_id, d.x, d.y); }
                            else { point_pin(s, &drag_id, d.x, d.y); }
                        }
                        s.model.bump();
                    }
                    rune::Phase::Move => { s.browser_comment.tab_mut(&drag_id).drag_to = Some((d.x, d.y)); s.model.bump(); }
                }
            })
            .on_secondary_press_local(|_: &mut State, _: PointerEvent, _| {})
            .on_wheel(|_: &mut State, _: rune::WheelEvent, _| true)
            .on_key(|s: &mut State, ev: &KeyEvent, _| { if ev.key == Key::Escape { escape(s); } true })
            .on_key_up(|_: &mut State, _: &KeyEvent, _| true);
        layer = layer.child(input);
        for element in &tab.pending {
            let f = |k: &str| element.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32;
            layer = layer.child(el().absolute(f("x"), f("y")).w(f("w").max(1.0)).h(f("h").max(1.0)).border(2.0, t.info));
        }
        if let (Some(start), Some(end)) = (tab.pointer_down, tab.drag_to)
            && let Some([x, y, w, h]) = drag_rect(start, end) {
            layer = layer.child(el().absolute(x, y).w(w).h(h).border(2.0, t.info));
        }
        if let Some(element) = &tab.hover {
            let f = |k: &str| element.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32;
            let label = element.get("tag").and_then(Value::as_str).unwrap_or("element");
            layer = layer.child(el().absolute(f("x"), f("y")).w(f("w").max(1.0)).h(f("h").max(1.0))
                .border(2.0, t.info)
                .child(el().absolute(0.0, -20.0).padding(3.0).radius(4.0).fill(t.raised)
                    .child(text(label.to_owned()).font(META).color(t.text))));
        }
    }
    layer = layer.child(bar(s, id, tab, t));
    if tab.mode == Mode::Off { return layer; }
    for pin in &tab.pins {
        if pin.kind == "text" {
            for rect in &pin.rects {
                let f = |k: &str| rect.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32;
                layer = layer.child(el().absolute(f("x"), f("y")).w(f("w").max(1.0)).h(f("h").max(1.0)).fill(t.info).opacity(0.3));
            }
        }
        if pin.kind == "group" {
            layer = layer.child(el().absolute(pin.x, pin.y).w(pin.w.max(1.0)).h(pin.h.max(1.0)).border(1.0, t.info));
            for element in &pin.elements {
                let f = |k: &str| element.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32;
                layer = layer.child(el().absolute(f("x"), f("y")).w(f("w").max(1.0)).h(f("h").max(1.0)).border(1.0, t.info).opacity(0.45));
            }
        }
        layer = layer.child(pin_box(id, pin, tab.active == Some(pin.n), tab.surface, t));
    }
    if let Some(active) = tab.active
        && let Some(pin) = tab.pins.iter().find(|p| p.n == active)
    {
        let pop_id = id.to_owned();
        let stack_id = id.to_owned();
        let up_id = id.to_owned();
        let pop = popover(id, tab, pin, t)
            .on_key_preview(move |s: &mut State, ev: &KeyEvent, _tx: &mut Tx| {
                command_stack(s, &stack_id, ev) || space_down(s, &pop_id, ev)
            })
            .on_key_up(move |s: &mut State, ev: &KeyEvent, _tx: &mut Tx| space_up(s, &up_id, ev));
        layer = layer.child(pop);
    }
    layer
}

/// The extension's Stack shortcut from a focused field: Cmd/Ctrl+Enter.
pub fn command_stack(s: &mut State, id: &str, ev: &KeyEvent) -> bool {
    if ev.key == Key::Enter && (ev.mods.cmd || ev.mods.ctrl) {
        stack_or_send(s, id, true);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(n: u32, x: f32, y: f32, w: f32, h: f32, comment: &str) -> Pin {
        Pin { n, x, y, w, h, selector: format!("#p{n}"), role: "button".into(), name: "Go".into(),
              html: "<button>Go</button>".into(), region: false, comment: comment.into(),
              kind: String::new(), elements: vec![], text: String::new(), rects: vec![] }
    }

    #[test]
    fn pin_boxes_map_css_pixels_to_points_and_clamp_to_the_surface() {
        let p = pin(1, 100.0, 50.0, 80.0, 30.0, "");
        assert_eq!(map_pin(&p, (600.0, 400.0)), [100.0, 50.0, 80.0, 30.0]);
        let edge = pin(2, 580.0, 390.0, 80.0, 30.0, "");
        assert_eq!(map_pin(&edge, (600.0, 400.0)), [580.0, 390.0, 20.0, 10.0]);
        let outside = pin(3, -10.0, -5.0, 4.0, 4.0, "");
        assert_eq!(map_pin(&outside, (600.0, 400.0)), [0.0, 0.0, 4.0, 4.0]);
    }

    #[test]
    fn popover_sits_below_then_above_then_beside_and_stays_inside() {
        let below = pin(1, 100.0, 100.0, 40.0, 40.0, "");
        let (x, y, side) = popover_position(&below, (900.0, 700.0), (340.0, 214.0));
        assert_eq!((x, y, side), (100.0, 150.0, "bottom"));
        let above = pin(2, 100.0, 600.0, 40.0, 40.0, "");
        let (_, y, side) = popover_position(&above, (900.0, 700.0), (340.0, 214.0));
        assert_eq!((y, side), (376.0, "top"));
        let right = pin(3, 100.0, 100.0, 40.0, 500.0, "");
        let (x, _, side) = popover_position(&right, (900.0, 700.0), (340.0, 214.0));
        assert_eq!((x, side), (150.0, "right"));
        let corner = pin(4, 880.0, 680.0, 10.0, 10.0, "");
        let (x, y, _) = popover_position(&corner, (900.0, 700.0), (340.0, 214.0));
        assert!(x <= 900.0 - 340.0 - 8.0 + 0.01 && y <= 700.0 - 214.0 - 8.0 + 0.01);
    }

    #[test]
    fn payload_passes_every_pin_field_through_with_its_comment() {
        let pins = vec![pin(1, 10.0, 20.0, 30.0, 40.0, "first"), pin(2, 1.5, 2.5, 3.0, 4.0, "second")];
        assert_eq!(payload(&pins), json!({"pins": [
            {"n": 1, "x": 10.0, "y": 20.0, "w": 30.0, "h": 40.0, "selector": "#p1", "role": "button",
             "name": "Go", "html": "<button>Go</button>", "region": false, "comment": "first"},
            {"n": 2, "x": 1.5, "y": 2.5, "w": 3.0, "h": 4.0, "selector": "#p2", "role": "button",
             "name": "Go", "html": "<button>Go</button>", "region": false, "comment": "second"}
        ]}));
    }

    #[test]
    fn voice_text_merges_around_a_draft_and_the_cap_is_twenty() {
        assert_eq!(merge_text("", "hello"), "hello");
        assert_eq!(merge_text("draft ", " hello"), "draft hello");
        assert_eq!(merge_text("draft", ""), "draft");
        assert_eq!(MAX_PINS, 20);
    }

    #[test]
    fn region_pins_label_as_regions() {
        let mut p = pin(1, 0.0, 0.0, 1.0, 1.0, "");
        p.region = true;
        assert_eq!(p.label(), "Region");
    }

    #[test]
    fn drag_threshold_and_area_or_group() {
        assert_eq!(drag_rect((0.0, 0.0), (6.0, 0.0)), None);
        assert_eq!(drag_rect((10.0, 20.0), (3.0, 15.0)), Some([3.0, 15.0, 7.0, 5.0]));
        assert_eq!(rect_value([1.0, 2.0, 3.0, 4.0], vec![])["region"], true);
        let group = rect_value([0.0; 4], vec![json!({"x":10,"y":20,"w":5,"h":6}), json!({"x":2,"y":4,"w":3,"h":8})]);
        assert_eq!(group["kind"], "group");
        assert_eq!((group["x"].as_f64(), group["y"].as_f64(), group["w"].as_f64(), group["h"].as_f64()), (Some(2.0), Some(4.0), Some(13.0), Some(22.0)));
    }

    #[test]
    fn command_click_toggles_by_selector() {
        let mut elements = vec![];
        toggle_element(&mut elements, json!({"selector":"#one"}));
        toggle_element(&mut elements, json!({"selector":"#two"}));
        toggle_element(&mut elements, json!({"selector":"#one"}));
        assert_eq!(elements, vec![json!({"selector":"#two"})]);
    }

    #[test]
    fn text_selection_becomes_text_payload() {
        let mut value = text_value(json!({"text":"hello", "x":1,"y":2,"w":3,"h":4,
            "element":{"selector":"#p","role":"paragraph","name":"intro"},"rects":[{"x":1,"y":2,"w":3,"h":4}]})).unwrap();
        value["n"] = json!(1);
        let mut pin = parse_pin(&value).unwrap();
        pin.comment = "note".into();
        let body = payload(&[pin]);
        assert_eq!(body["pins"][0]["kind"], "text");
        assert_eq!(body["pins"][0]["text"], "hello");
        assert_eq!(body["pins"][0]["selector"], "#p");
        assert!(text_value(json!({"text":"  "})).is_none());
    }
}
