use super::{Mode, TabComments, BAR_TOP, open_pin, remove_pin, send, small_button};
use crate::{app::State, net, theme::Tokens, ui::META};
use rune::{El, Icon, Tx, col, el, icon, row, text};
use serde_json::json;

static CHEVRON_UP: Icon = Icon::svg("browser-comment-chevron-up", r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="m6 15 6-6 6 6"/></svg>"#);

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
    tab.expanded = fixture == "expanded";
    tab.mode = Mode::Element;
    for (index, comment) in ["Make this heading clearer", "The spacing feels too tight", "Can we use a softer colour?"].iter().enumerate() {
        tab.pins.push(super::Pin { n: index as u32 + 1, x: 0.0, y: 0.0, w: 0.0, h: 0.0,
            selector: String::new(), role: String::new(), name: String::new(), html: String::new(),
            region: false, comment: (*comment).into(), kind: String::new(), elements: Vec::new(),
            text: String::new(), rects: Vec::new() });
    }
}

#[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
pub(crate) fn fixture(s: &State, cx: &mut rune::Cx<State>, _fixture: &str) -> El {
    let t = crate::theme::tokens(cx.system_dark());
    let tab = s.browser_comment.tab("fixture").expect("fixture tab");
    col().w_full().h_full().fill(t.canvas).child(bar(s, "fixture", tab, t))
}

pub(super) fn bar(_s: &State, id: &str, tab: &TabComments, t: &Tokens) -> El {
    let count = tab.pins.len();
    let owner = id.to_owned();
    let mut shell = col().key("browser-comment-bar").radius(10.0).fill(t.raised).border(1.0, t.border_strong);
    if !tab.expanded {
        let button = row().key(format!("browser-comment-expand-{id}")).h(32.0).px(10.0).gap(8.0).center_y()
            .role("button").label("Open comment toolbar").hover_fill(t.hover)
            .on_press_tx(move |s: &mut State, _| {
                s.browser_comment.tab_mut(&owner).expanded = true;
                s.model.bump();
                animations(s, &owner, "state");
            })
            .child(text("✦").font(META).color(t.text))
            .child(el().px(6.0).h(20.0).center().radius(10.0).fill(t.panel)
                .child(text(count.to_string()).font(META).color(t.secondary)));
        shell = shell.child(button);
    } else {
        let toggle_id = id.to_owned();
        let pause_id = id.to_owned();
        let collapse_id = id.to_owned();
        let on = tab.mode != Mode::Off;
        let mut controls = row().w_full().h(44.0).px(10.0).gap(6.0).center_y()
            .child(small_button(if on { "● Comment on" } else { "○ Comment off" }, format!("browser-comment-toggle-{id}"), true, t,
                move |s, tx| {
                    let mode = if s.browser_comment.tab_mut(&toggle_id).mode == Mode::Off { Mode::Element } else { Mode::Off };
                    super::save_active(s.browser_comment.tab_mut(&toggle_id));
                    let pins = std::mem::take(&mut s.browser_comment.tab_mut(&toggle_id).pins);
                    super::set_mode(s, &toggle_id, mode);
                    s.browser_comment.tab_mut(&toggle_id).pins = pins;
                    if mode != Mode::Off { tx.focus("browser-comment-input-layer", false); }
                }))
            .child(small_button(if tab.paused { "Resume" } else { "Pause" }, format!("browser-comment-animations-{id}"), true, t,
                move |s, _| {
                    let action = if s.browser_comment.tab_mut(&pause_id).paused { "resume" } else { "pause" };
                    animations(s, &pause_id, action);
                }));
        let send_id = id.to_owned();
        controls = controls.child(small_button("Send all", format!("browser-comment-send-all-{id}"), count > 0, t,
            move |s, _| send(s, &send_id)))
            .child(el().grow(1.0))
            .child(row().key(format!("browser-comment-collapse-{id}")).h(24.0).px(8.0).gap(4.0).center_y()
                .radius(5.0).role("button").label("Collapse").hover_fill(t.hover)
                .on_press_tx(move |s: &mut State, _: &mut Tx| { s.browser_comment.tab_mut(&collapse_id).expanded = false; s.model.bump(); })
                .child(text("Collapse").font(META).color(t.secondary))
                .child(icon(&CHEVRON_UP, 14.0).color(t.secondary)));
        shell = shell.w(340.0).child(controls);
        if count > 0 {
            let mut list = col().w_full().px(10.0).gap(4.0);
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
            let clear_id = id.to_owned();
            list = list.child(row().w_full().h(36.0).center().child(small_button("Clear all", format!("browser-comment-clear-{id}"), true, t, move |s, _| {
                let tab = s.browser_comment.tab_mut(&clear_id);
                let mode = tab.mode;
                super::reset_local(tab);
                tab.mode = mode;
                s.model.bump();
            })));
            shell = shell.child(list);
        }
    }
    col().key("browser-comment-bar-wrap").absolute(0.0, BAR_TOP).w_full().items_center().child(shell)
}
