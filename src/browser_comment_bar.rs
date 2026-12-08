use super::{Mode, open_pin, remove_pin, send, small_button};
use crate::{app::State, net, theme::Tokens, ui::META};
use rune::{El, Tx, col, el, row, text};
use serde_json::json;

fn animations(s: &mut State, id: &str, action: &'static str) {
    let owner = id.to_owned();
    net::send(&s.handle, "POST", format!("/api/browser/tabs/{}/animations", crate::panes::encode(id)),
        Some(json!({"action": action})), move |s: &mut State, result, _| {
            match result {
                Ok(value) => if let Some(paused) = value.get("paused").and_then(|v| v.as_bool()) {
                    s.browser_comment.tab_mut(&owner).paused = paused;
                },
                Err(error) => s.notice = Some(format!("Could not change animations: {error}")),
            }
            s.model.bump();
        });
}

#[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
pub(crate) fn init_fixture(s: &mut State, fixture: &str) {
    let tab = s.browser_comment.tab_mut("fixture");
    tab.mode = Mode::Element;
    for (index, comment) in ["Make this heading clearer", "The spacing feels too tight", "Can we use a softer colour?"].iter().enumerate() {
        tab.pins.push(super::Pin { n: index as u32 + 1, x: 0.0, y: 0.0, w: 0.0, h: 0.0,
            selector: String::new(), role: String::new(), name: String::new(), html: String::new(),
            region: false, comment: (*comment).into(), kind: String::new(), elements: Vec::new(),
            text: String::new(), rects: Vec::new() });
    }
    if fixture == "expanded" { s.browser_comment.popup = Some("fixture".into()); }
}

#[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
pub(crate) fn fixture(s: &State, cx: &mut rune::Cx<State>, _fixture: &str) -> El {
    let t = crate::theme::tokens(cx.system_dark());
    let mut layers = Vec::new();
    popup(s, t, cx.window_size(), &mut layers);
    let mut root = col().w_full().h_full().fill(t.canvas).child(controls(s, "fixture", true, t));
    for layer in layers { root = root.child(layer); }
    root
}

pub(crate) fn controls(s: &State, id: &str, live: bool, t: &Tokens) -> El {
    let tab = s.browser_comment.tab(id);
    let count = tab.map_or(0, |t| t.pins.len());
    let on = tab.is_some_and(|t| t.mode != Mode::Off);
    let paused = tab.is_some_and(|t| t.paused);
    let toggle_id = id.to_owned();
    let pause_id = id.to_owned();
    let send_id = id.to_owned();
    let popup_id = id.to_owned();
    let layout_id = id.to_owned();
    let mut pins = el().key(format!("browser-comment-pins-{id}")).h(24.0).px(6.0).center().radius(5.0)
        .role("button").label(format!("{count} comment pins")).help("Comment pins")
        .opacity(if live { 1.0 } else { 0.5 })
        .on_layout_tx(move |s: &mut State, [x, y, w, h], tx: &mut Tx| {
            let anchor = (x, y + h, w);
            if s.browser_comment.tab_mut(&layout_id).anchor != anchor {
                s.browser_comment.tab_mut(&layout_id).anchor = anchor;
                tx.live_only();
            }
        }).child(text(format!("Pins {count}")).font(META).color(t.secondary));
    if live { pins = pins.hover_fill(t.hover).on_press(move |s: &mut State| {
        s.browser_comment.popup = if s.browser_comment.popup.as_deref() == Some(&popup_id) { None } else { Some(popup_id.clone()) };
        s.model.bump();
    }); }
    row().key("browser-comment-controls").center_y()
        .child(small_button(if on { "● Comment on" } else { "○ Comment off" }, format!("browser-comment-toggle-{id}"), live, t,
            move |s, tx| {
                let mode = if s.browser_comment.tab_mut(&toggle_id).mode == Mode::Off { Mode::Element } else { Mode::Off };
                super::save_active(s.browser_comment.tab_mut(&toggle_id));
                let pins = std::mem::take(&mut s.browser_comment.tab_mut(&toggle_id).pins);
                super::set_mode(s, &toggle_id, mode);
                s.browser_comment.tab_mut(&toggle_id).pins = pins;
                if mode != Mode::Off { animations(s, &toggle_id, "state"); tx.focus("browser-comment-input-layer", false); }
            }))
        .child(small_button(if paused { "Resume" } else { "Pause" }, format!("browser-comment-animations-{id}"), live, t,
            move |s, _| {
                let action = if s.browser_comment.tab_mut(&pause_id).paused { "resume" } else { "pause" };
                animations(s, &pause_id, action);
            }).help("Pause or resume page animations"))
        .child(small_button("Send all", format!("browser-comment-send-all-{id}"), live && count > 0, t,
            move |s, _| send(s, &send_id)))
        .child(pins)
}

pub(crate) fn popup(s: &State, t: &Tokens, window: (f32, f32), layers: &mut Vec<El>) {
    let Some(id) = s.browser_comment.popup.as_deref() else { return };
    let Some(tab) = s.browser_comment.tab(id) else { return };
    let mut list = col().key("browser-comment-pin-list").w(300.0).padding(8.0).gap(4.0)
        .radius(5.0).fill(t.raised).border(1.0, t.border_strong);
    if tab.pins.is_empty() { list = list.child(text("No comments yet").font(META).color(t.muted)); }
    for pin in &tab.pins {
        let edit_id = id.to_owned();
        let remove_id = id.to_owned();
        let n = pin.n;
        let preview = if tab.active == Some(n) { &tab.popover.text } else { &pin.comment };
        let preview = if preview.trim().is_empty() { "No comment yet".to_owned() } else { preview.split_whitespace().collect::<Vec<_>>().join(" ") };
        list = list.child(row().w_full().h(30.0).center_y().gap(6.0)
            .child(row().key(format!("browser-comment-list-open-{id}-{n}")).grow(1.0).shrink().min_w(0.0).h(30.0).gap(8.0).center_y()
                .role("button").label(format!("Edit comment {n}")).hover_fill(t.hover)
                .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                    s.browser_comment.popup = None;
                    if s.browser_comment.tab_mut(&edit_id).mode == Mode::Off {
                        let pins = std::mem::take(&mut s.browser_comment.tab_mut(&edit_id).pins);
                        super::set_mode(s, &edit_id, Mode::Element);
                        s.browser_comment.tab_mut(&edit_id).pins = pins;
                    }
                    let key = open_pin(s, &edit_id, n); tx.focus(&key, false);
                })
                .child(el().w(20.0).h(20.0).center().radius(10.0).fill(t.info).child(text(n.to_string()).font(META).color(t.canvas)))
                .child(text(preview).font(META).color(t.secondary).truncate().grow(1.0).shrink().min_w(0.0)))
            .child(small_button("×", format!("browser-comment-list-remove-{id}-{n}"), true, t, move |s, _| remove_pin(s, &remove_id, n))));
    }
    if !tab.pins.is_empty() {
        let clear_id = id.to_owned();
        list = list.child(row().w_full().h(36.0).center().child(small_button("Clear all", format!("browser-comment-clear-{id}"), true, t, move |s, _| {
            let tab = s.browser_comment.tab_mut(&clear_id);
            let mode = tab.mode;
            super::reset_local(tab);
            tab.mode = mode;
            s.browser_comment.popup = None;
            s.model.bump();
        })));
    }
    let (x, y, w) = tab.anchor;
    let height = (tab.pins.len() as f32 * 34.0 + 60.0).min(window.1 - 16.0);
    let x = (x + w - 300.0).clamp(8.0, (window.0 - 308.0).max(8.0));
    let y = y.min((window.1 - height - 8.0).max(8.0));
    let list = list.max_h(height).scroll(rune::ScrollSpec::default()).absolute(x, y);
    layers.push(el().key("browser-comment-popup-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut State| { s.browser_comment.popup = None; s.model.bump(); })
        .on_secondary_press(|s: &mut State, _, _| { s.browser_comment.popup = None; s.model.bump(); })
        .child(list));
}
