//! The phone client's view (plans/05 "Mobile scope"): three tabs, a conversation with a compact header, the
//! cut-down timeline, a compact approval and question card, the phone composer, a read-only Files browser and
//! a typed Manager chat. Shown instead of the desktop shell when the window is phone-width (`phone.rs`).

use rune::{Cx, Drag, El, Icon, Phase, ScrollSpec, SwipeEdge, TextStyle, Tx, col, el, icon, memo, row, text};
use rune_kit::{Kit, Markdown, Spinner, TextArea, TextInput};

use crate::alerts::{Level, Toast};
use crate::app::{self, State};
use crate::fmt;
use crate::icons as ic;
use crate::model::{Approval, Question, View};
use crate::phone::{self, Page, Route, Tone};
use crate::rows::{self, ChildState, Row};
use crate::theme::{Tokens, agent_color, composer_kit, kit, prose, tokens};
use crate::ui::MONO;
use crate::phone_parts::{self as parts, Grid, glyph};
use crate::phone_style::{self as style, BUTTON_RADIUS, CARD, GUTTER, INSET, Kind, LEAD, TARGET, scaled};

const BODY: TextStyle = TextStyle::new(15.0, 400.0).lh(21.0);
const LABEL: TextStyle = TextStyle::new(15.0, 500.0).lh(21.0);
const SECONDARY: TextStyle = TextStyle::new(13.0, 400.0).lh(18.0);
const NOTE: TextStyle = TextStyle::new(13.0, 400.0).lh(18.0).features("'tnum' 1");
pub(crate) fn s_body() -> TextStyle { scaled(BODY) }
pub(crate) fn s_label() -> TextStyle { scaled(LABEL) }
fn s_secondary() -> TextStyle { scaled(SECONDARY) }
pub(crate) fn s_note() -> TextStyle { scaled(NOTE) }

fn wt(mut s: TextStyle, weight: f32) -> TextStyle { s.weight = weight; scaled(s) }
fn sz(mut s: TextStyle, size: f32) -> TextStyle { s.size = size; scaled(s) }

/// Which token set `t` is: the helpers that only receive tokens derive their surfaces from it.
fn dark_of(t: &Tokens) -> bool { std::ptr::eq(t, tokens(true)) }

/// Debug builds only: `NEXUS_RUNE_SAFE_AREA=top,right,bottom,left` gives headless screenshots a phone's insets.
fn snapshot_insets() -> Option<[f32; 4]> {
    #[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
    if let Ok(value) = std::env::var("NEXUS_RUNE_SAFE_AREA") {
        let v: Vec<f32> = value.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        return v.try_into().ok();
    }
    None
}

/// The keyboard inset the phone shell pads with. Rune's web host leaves `Cx::keyboard_inset` at zero (it shifts the
/// canvas instead), so the web client measures the visual viewport in `web_shell`; native keeps the host's value.
fn phone_keyboard(s: &State, cx: &Cx<State>) -> f32 {
    #[cfg(target_arch = "wasm32")]
    { let _ = cx; phone::keyboard_inset(s.phone.web_keyboard, s.phone.ios_standalone) }
    #[cfg(not(target_arch = "wasm32"))]
    { let _ = s; cx.keyboard_inset() }
}

pub fn view(s: &State, cx: &mut Cx<State>, dark: bool) -> El {
    let k = kit(dark);
    let t = tokens(dark);
    let [top, right, bottom, left] = snapshot_insets().unwrap_or_else(|| cx.safe_area());
    let keyboard = phone_keyboard(s, cx);
    let (w, h) = cx.window_size();
    if s.phone.connect.open {
        let connect = crate::phone_connect::view(s, t, top, bottom + keyboard);
        let base = col().key("phone").w_full().h_full().fill(style::page(t, dark)).pl(left).pr(right).child(connect);
        return rune_kit::root(base, Vec::new());
    }
    let m = &s.phone.motion;
    m.width.set(w - left - right);
    m.left.set(left);
    let back = phone::back_route(s);
    let shell = Shell { k, t, dark, top, bottom, w, h };
    let mut top_layer = el().key("phone-top").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .live_offset(m.x.smooth(phone::PUSH).rest_within(0.5)).live_opacity(m.fade.smooth(phone::PUSH).rest_within(0.01))
        .drawn_rect_into(&m.rect)
        .child(page_layer(s, &phone::route(s), keyboard, &shell));
    let mut stage = el().key("phone-stage").w_full().grow(1.0).min_h(0.0);
    if let Some(moving) = m.moving {
        if let Some(under) = &back {
            stage = stage.child(el().key("phone-under").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .live_offset(m.under.smooth(phone::PUSH).rest_within(0.5)).a11y_hidden()
                    .child(page_layer(s, under, 0.0, &shell)))
                .child(el().key("phone-dim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .fill(rune::Color::BLACK).live_opacity(m.dim.smooth(phone::PUSH).rest_within(0.01)).a11y_hidden());
        }
        let watch = |s: &mut State, [x, ..]: [f32; 4], tx: &mut Tx| { let left = s.phone.motion.left.get(); phone::drawn(s, x - left, tx) };
        if moving.reduced {
            stage = stage.child(el().key("phone-probe").absolute(0.0, 0.0).size(1.0, 1.0).live_offset(m.probe.smooth(phone::PUSH).rest_within(0.5)).on_drawn_layout_tx(watch));
        } else {
            top_layer = top_layer.on_drawn_layout_tx(watch);
        }
    }
    stage = stage.child(top_layer);
    // While the page moves it takes no taps; a touch takes it over.
    if m.moving.is_some() {
        stage = stage.child(el().key("phone-shield").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .on_drag(phone::drag));
    }
    let mut base = col().key("phone").w_full().h_full().fill(style::page(t, dark)).pl(left).pr(right).child(stage);
    if back.is_some() || m.moving.is_some() { base = base.on_edge_drag(SwipeEdge::Left, 20.0, phone::drag); }
    let mut layer = Vec::new();
    crate::timeline_images::dialog(s, k, &mut layer);
    crate::btw::dialog(s, k, t, &mut layer);
    crate::row_menu::view(s, t, (w, bottom), &mut layer);
    crate::commands::dialogs(s, k, t, &mut layer);
    crate::alerts::blocking(s, k, t, &mut layer);
    rune_kit::root(base, layer)
}

struct Shell<'a> { k: &'a Kit, t: &'a Tokens, dark: bool, top: f32, bottom: f32, w: f32, h: f32 }

/// One whole page: its body, the tab bar on the sections' pages and the bottom inset.
fn page_layer(s: &State, route: &Route, keyboard: f32, shell: &Shell) -> El {
    let &Shell { k, t, dark, top, bottom, w, h } = shell;
    let mut update = crate::alerts::phone_update_line(s, t);
    let (page, body) = match route {
        Route::Root(page @ Page::Manager) => (*page, manager_page(s, t, dark, top, (w, h))),
        Route::Root(page @ Page::Settings) => (*page, settings_page(s, t, top, None)),
        Route::Root(_) => (Page::Sessions, sessions_page(s, k, t, top, w)),
        Route::Settings(id) => (Page::Settings, settings_page(s, t, top, Some(id))),
        Route::Files { dir, path } => (Page::Conversation, files_page(s, k, t, top, bottom, dir, path.as_deref())),
        Route::Conversation(id) => {
            // A subagent's parent is not loaded any more: it is drawn from the copy taken when the child opened.
            let selected = s.model.selected() == id.as_deref();
            let view = if selected { s.model.view.as_ref() } else { s.phone.parent_view.as_ref().filter(|v| Some(v.session_id.as_str()) == id.as_deref()) };
            let mut home = if keyboard > 0.0 { 0.0 } else { bottom };
            // A sheet covers the screen to its edge, so the update waits for it to close.
            if s.picker.is_some() { update = None; }
            // The update line sits under the composer, so it takes the home inset in its place.
            if home > 0.0 && let Some(line) = update.take() {
                update = Some(col().key("update-line").w_full().pb(home).child(line));
                home = 0.0;
            }
            (Page::Conversation, conversation_page(s, k, t, dark, top, home, (w, h), view, selected))
        }
    };
    // A conversation's composer surface reaches the screen's edge, so it takes the home inset itself.
    let inset = if keyboard > 0.0 { keyboard } else if matches!(route, Route::Conversation(_)) { 0.0 } else { phone::shell_bottom_inset(page, keyboard, bottom) };
    let mut layer = col().w_full().h_full().fill(style::page(t, dark)).pb(inset).child(body.grow(1.0).min_h(0.0).w_full());
    if let Some(line) = update { layer = layer.child(line); }
    if phone::tab_bar_visible(page) && keyboard <= 0.0 { layer = layer.child(tab_bar(s, t, bottom, page)); }
    layer
}

fn tone_color(t: &Tokens, tone: Tone) -> rune::Color {
    match tone { Tone::Warning => t.warning, Tone::Info => t.info, Tone::Muted => t.muted }
}

// -------------------------------------------------------------------------------------------- tab bar

fn tab_bar(s: &State, t: &Tokens, safe_bottom: f32, shown: Page) -> El {
    let waiting = phone::waiting_count(s);
    let manager_dot = s.phone.page != Page::Manager
        && (s.manager_ui.card.is_some() || !s.phone.manager.card.is_empty() || s.phone.manager.consent.is_some());
    let mut bar = row().key("tabs").w_full().pb((safe_bottom - 3.0).max(4.0)).fill(t.canvas)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border);
    for (page, label) in phone::TABS {
        let on = shown == page;
        let ic_ = match page { Page::Sessions => &ic::SESSIONS, Page::Manager => &ic::MANAGER, _ => &ic::SETTINGS };
        let c = if on { t.text } else { t.muted };
        let mut icons = el().size(24.0, 24.0).child(el().absolute(0.0, 0.0).child(glyph(ic_, 24.0, c)));
        // The selected tab's mark is drawn heavier, by laying it over itself a little to the side.
        if on { icons = icons.child(el().absolute(0.6, 0.0).child(glyph(ic_, 24.0, c).a11y_hidden())).child(el().absolute(0.0, 0.5).child(glyph(ic_, 24.0, c).a11y_hidden())); }
        if page == Page::Sessions && waiting > 0 {
            icons = icons.child(el().key("badge").absolute(19.0, -2.0).child(parts::diamond(t, 8.0)));
        }
        if page == Page::Manager && manager_dot {
            icons = icons.child(el().key("manager-dot").absolute(20.0, -1.0).child(parts::diamond(t, 8.0)));
        }
        let name = if page == Page::Sessions && waiting > 0 { format!("{label}, {waiting} waiting on you") } else { label.to_owned() };
        bar = bar.child(col().key(label.to_owned()).grow(1.0).flex_basis(0.0).min_h(52.0).items_center().justify_center().gap(2.0)
            .role("tab").label(name).focus_selected(on).press_fill(style::pressed(t, t.canvas))
            .child(icons).child(text(label).font(scaled(TextStyle::new(12.0, if on { 700.0 } else { 500.0 }).lh(15.0))).color(c))
            .on_press(move |s: &mut State, tx: &mut Tx| phone::tab(s, page, tx)));
    }
    bar
}

// ------------------------------------------------------------------------------------------- sessions

/// The current connection banner, while Core cannot be reached: its own words and actions, in place.
fn lost_block(s: &State, t: &Tokens) -> Option<El> {
    let banner = crate::alerts::banners(s).into_iter().find(|b| b.key == "conn" && !b.loading)?;
    let color = banner.level.color(t);
    let mut actions = row().w_full().pl(style::EDGE).pr(style::RIGHT).pt(12.0).gap(8.0);
    for (i, (label, command, key)) in banner.actions.into_iter().enumerate() {
        let kind = if i == 0 { Kind::Filled } else { Kind::Outlined };
        actions = actions.child(style::button(key, label, kind, t, t.canvas).grow(1.0).flex_basis(0.0)
            .on_press(move |s: &mut State, tx: &mut Tx| crate::commands::run(s, command, tx)));
    }
    let words = col().w_full().pl(style::EDGE).pr(style::RIGHT).gap(6.0)
        .child(text(banner.text).font(style::heading()).color(t.text).wrap())
        .child(text(banner.sub).font(style::meta(400.0)).color(t.secondary).wrap())
        .child(parts::lead(glyph(&ic::WARNING, 24.0, color), 0.0, 0.0, style::heading().line_height));
    Some(col().key("lost").w_full().pt(16.0).pb(14.0).role("status").child(words).child(actions)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border))
}

fn sessions_page(s: &State, k: &Kit, t: &Tokens, top: f32, w: f32) -> El {
    let m = &s.model;
    let dark = dark_of(t);
    let lost = lost_block(s, t);
    let offline = lost.is_some();
    let add = |key: &str| parts::icon_target(&ic::PLUS, "New session", 28.0, t).key(key.to_owned()).disabled(offline)
        .opacity(if offline { 0.4 } else { 1.0 })
        .on_press(|s: &mut State, tx: &mut Tx| phone::push(s, tx, phone::new_session));
    let proj_name = if s.general { "General".to_owned() } else if s.phone.all_projects { "All projects".to_owned() } else {
        s.project.as_ref().and_then(|p| m.projects.get(p)).map_or("Projects".to_owned(), |p| p.name.clone())
    };
    let searching = s.phone.search_open || !s.phone.query.text.is_empty();
    let filter = if searching {
        row().key("search").w_full().min_h(TARGET).pl(style::EDGE).pr(4.0).center_y()
            .child(row().grow(1.0).shrink().min_w(0.0).min_h(40.0).px(12.0).gap(8.0).center_y().radius(BUTTON_RADIUS).fill(t.panel)
                .child(TextInput::new(&s.phone.query).plain().placeholder("Search").label("Search sessions").text_style(style::meta(400.0))
                    .on_edit(|s: &mut State| &mut s.phone.query).build(k).key("search-input").grow(1.0).shrink().min_w(0.0)))
            .child(parts::icon_target(&ic::X, "Close search", 20.0, t).key("search-close")
                .on_press(|s: &mut State| { s.phone.search_open = false; s.phone.query.clear(); }))
    } else {
        row().key("filter").w_full().h(40.0).pl(style::EDGE).pr(style::RIGHT).center_y()
            .child(row().key("project").min_h(TARGET).gap(4.0).center_y().shrink().min_w(0.0).role("button").press_scale(0.98)
                .label(format!("Project: {proj_name}. Switch project"))
                .child(text(proj_name).font(style::meta(400.0)).color(t.secondary).truncate().shrink().min_w(0.0))
                .child(glyph(&ic::CHEVRON_DOWN, 16.0, t.secondary))
                .on_press(|s: &mut State| s.phone.project_menu = !s.phone.project_menu))
    };
    let search = parts::icon_target(&ic::SEARCH, "Search sessions", 22.0, t).key("search-open")
        .on_press(|s: &mut State, tx: &mut Tx| { s.phone.search_open = true; tx.focus_when_shown("search-input", false); });
    let head = parts::large_title("Sessions", t, crate::app::saved_list_note(s, t), vec![search, add("phone-new")])
        .live_opacity(&s.phone.titles[0].large);
    let mut list = col().w_full().pb(16.0).child(head).child(filter);
    if s.phone.project_menu {
        let mut menu = style::card(t, dark).key("project-menu").py(4.0);
        let mut listed = 0;
        let mut opt = |key: String, label: String, on: bool, all: bool, general: bool, pid: Option<String>| {
            let mut card = std::mem::replace(&mut menu, col());
            if listed > 0 { card = card.child(row().key(format!("divider-{key}")).w_full().pl(16.0).child(el().grow(1.0).h(1.0).fill(t.border))); }
            listed += 1;
            menu = card.child(row().key(key).w_full().min_h(56.0).px(16.0).gap(10.0).center_y().role("button").label(label.clone())
                .child(text(label).font(style::list(400.0)).color(t.text).truncate().grow(1.0).shrink().min_w(0.0))
                .child(text(if on { "✓" } else { " " }).font(style::list(500.0)).color(t.accent).w(18.0))
                .press_fill(style::pressed(t, style::raised(t, dark)))
                .on_press(move |s: &mut State| {
                    s.general = general;
                    if !general { s.phone.all_projects = all; }
                    if let Some(p) = &pid { s.project = Some(p.clone()); }
                    s.phone.project_menu = false;
                }));
        };
        opt("general".into(), "General".into(), s.general, false, true, None);
        opt("all".into(), "All projects".into(), !s.general && s.phone.all_projects, true, false, None);
        for p in m.ordered_projects() {
            opt(p.id.clone(), p.name.clone(), !s.general && !s.phone.all_projects && s.project.as_deref() == Some(p.id.as_str()), false, false, Some(p.id.clone()));
        }
        list = list.child(col().w_full().px(8.0).pb(8.0).child(menu));
    }
    if let Some(lost) = lost { list = list.child(lost); }
    let ids = phone::listed(s, &s.phone.query.text);
    let groups = phone::sections(ids, |id| m.needs_you(id), |id| m.busy(id));
    if groups.is_empty() {
        let (title, body) = if s.general { ("No Manager sessions yet", "") } else if m.projects.is_empty() { ("No projects yet", "Add a project on a computer, then it shows here.") }
            else if !s.phone.query.text.trim().is_empty() { ("No matching sessions", "Try another search.") }
            else { ("No sessions yet", "Start one with the + button.") };
        list = list.child(col().key("empty").w_full().mt(200.0).pl(style::EDGE).pr(style::RIGHT).gap(4.0)
            .child(text(title).font(style::heading()).color(t.text).wrap())
            .child(text(body).font(style::meta(400.0)).color(t.muted).wrap())
            .child(parts::lead(glyph(&ic::SESSIONS, 30.0, t.muted), 0.0, 0.0, style::heading().line_height)));
    }
    let mut after_card = false;
    for g in &groups {
        let needs = g.id == "needs";
        // A request is a card that names itself; offline it is an ordinary row under "Waiting".
        let (waiting, mut rest): (Vec<&String>, Vec<&String>) = g.items.iter().partition(|id| needs && m.attention(id));
        let mut sections = Vec::new();
        if needs {
            // Core's order: failed, then finished, each newest first.
            let since = |id: &str| m.sessions.get(id).and_then(|x| x.need.as_ref()).map_or(0.0, |n| n.since);
            rest.sort_by(|a, b| m.is_failed(b).cmp(&m.is_failed(a)).then_with(|| since(b).total_cmp(&since(a))));
            if offline { sections.push(("needs", "Waiting", waiting)); } else {
                for id in &waiting { list = list.child(waiting_card(s, id, t, w)); }
                after_card |= !waiting.is_empty();
            }
            sections.push(("results", "New results", rest));
        } else {
            sections.push((g.id, g.title, rest));
        }
        for (key, title, ids) in sections {
            if ids.is_empty() { continue; }
            list = list.child(parts::section_head(format!("h-{key}"), title, ids.len(), if after_card { 40.0 } else { 20.0 }, t));
            after_card = true;
            let mut rows = col().key(format!("c-{key}")).w_full();
            for id in ids { rows = rows.child(session_row(s, id, t, offline)); }
            list = list.child(rows);
        }
    }
    let mut body = col().w_full().grow(1.0).min_h(0.0);
    if s.frame_clock < s.phone.refreshing_until {
        body = body.child(row().key("refreshing").w_full().h(24.0).items_center().justify_center()
            .child(text("Refreshing…").font(style::meta(400.0)).color(t.muted)));
    }
    body = body.child(col().key("list").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut State, pos, tx: &mut Tx| phone::root_scrolled(s, Page::Sessions, pos.offset[1], tx))
        .child(list));
    // A pull that starts on the list's top edge; the scroll viewport otherwise claims vertical drags.
    body = body.child(el().key("refresh-pull").pin(Some(0.0), Some(0.0), Some(100.0), None).h(20.0)
        .on_drag(|s: &mut State, d: &mut Drag, tx: &mut Tx| {
            if d.phase == Phase::Up && !d.cancelled() && d.dy > 60.0 && d.dx.abs() < d.dy.abs() {
                phone::refresh_sessions(s, tx.clock());
            }
        }));
    let mut page = col().w_full().h_full().child(el().w_full().h(top)).child(body)
        .children(crate::status::phone_disk_line(s, t))
        // An approval answered from this list fails here, above the tab bar.
        .children(failure_line(s, t));
    // The compact bar takes over from the large title once the list has scrolled under it.
    if s.phone.under.sessions {
        page = page.child(el().key("compact-title").pin(Some(0.0), Some(0.0), Some(0.0), None).live_opacity(&s.phone.titles[0].compact)
            .on_press(|s: &mut State, tx: &mut Tx| phone::scroll_to_top(s, tx))
            .child(parts::compact_bar(t, top, None, Some("Sessions".into()), None, vec![add("phone-new-compact")], true).w_full()));
    }
    page
}

/// The request that is waiting, whole: what wants to run, where, and the two ways on.
fn waiting_card(s: &State, id: &str, t: &Tokens, w: f32) -> El {
    let m = &s.model;
    let Some(ses) = m.sessions.get(id) else { return el().key(id.to_owned()) };
    let ask = phone::pending_approval(s, id);
    let title = if ses.title.is_empty() { "Untitled".to_owned() } else { ses.title.clone() };
    let project = if s.phone.all_projects { m.projects.get(&ses.project_id).map(|p| p.name.clone()) } else { None };
    let branch = s.branch_of(&ses.project_id, &ses.directory).map(|b| format!("⌥ {b}"));
    let detail = [project, branch].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let word = match ask { Some(a) => format!("Wants to run {}", a.tool), None => "Needs your input".to_owned() };
    let mut what = row().w_full().gap(5.0).center_y()
        .child(text(word).font(style::meta(500.0)).color(t.warning).truncate().shrink().min_w(0.0));
    if !detail.is_empty() {
        what = what.child(text(format!("· {detail}")).font(style::meta(400.0)).color(t.secondary).truncate().shrink().min_w(0.0));
    }
    // The card starts 8 in, so its own text edge is 40.
    let edge = style::EDGE - 8.0;
    let oid = id.to_owned();
    let header = col().key("open").w_full().min_h(TARGET).gap(4.0).role("button").label(format!("{title}, needs your input"))
        .child(row().w_full().gap(12.0).items_center()
            .child(text("Needs you").font(style::meta(700.0)).color(t.warning).grow(1.0))
            .child(text(fmt::rel_time(ses.updated, s.now)).font(style::time()).color(t.muted).key("time")))
        .child(text(title.clone()).font(style::heading()).color(t.text).wrap().max_lines(3))
        .child(what)
        .child(el().absolute(LEAD - 8.0 - edge - 5.5, 4.5).child(parts::diamond(t, 11.0)))
        .on_press(move |s: &mut State, tx: &mut Tx| phone::push(s, tx, |s, _| phone::open(s, oid.clone())))
        .on_secondary_press({ let mid = id.to_owned(); move |s: &mut State, _, _: &mut Tx| crate::row_menu::open_session(s, mid.clone(), (0.0, 0.0)) });
    let mut card = col().w_full().radius(20.0).fill(t.panel).pt(12.0).pb(16.0).pr(12.0).pl(edge).child(header);
    if let Some(a) = ask {
        let open_id = id.to_owned();
        let a2 = a.clone();
        let mut asked = col().key("ask").w_full().pt(8.0).pb(12.0).gap(8.0);
        if let Some(reason) = phone::approval_reason(a).filter(|r| r != &title) {
            asked = asked.child(text(reason).font(style::meta(400.0)).color(t.text).wrap_anywhere().max_lines(3).key("reason"));
        }
        let literal = phone::approval_literal(a);
        if !literal.is_empty() {
            let mono = style::mono();
            // The card's margin and padding and the well's own.
            let cols = ((w - 16.0 - 40.0) / (mono.size * 0.62)).max(8.0) as usize;
            let (shown, hidden) = phone::clip_lines(&literal, cols, 3);
            let mut well = col().key("command").ml(-12.0).px(12.0).py(8.0).gap(4.0).radius(10.0).fill(t.canvas)
                .child(text(shown).font(mono).color(t.text).wrap_anywhere().w_full());
            if hidden > 0 { well = well.child(text(more_lines(hidden)).font(style::meta(400.0)).color(t.secondary).key("clipped")); }
            asked = asked.child(well);
        }
        card = card.child(asked)
            .child(row().w_full().gap(8.0)
                .child(style::button("open-btn", "Open", Kind::Filled, t, t.panel).label(format!("Open {title}")).grow(1.0).flex_basis(0.0)
                    .on_press(move |s: &mut State, tx: &mut Tx| phone::push(s, tx, |s, _| phone::open(s, open_id.clone()))))
                .child(style::button("allow-btn", "Allow once", Kind::Outlined, t, t.panel)
                    .label(format!("Allow once: {}", phone::compact_approval(a))).grow(1.0).flex_basis(0.0)
                    .on_press(move |s: &mut State| app::reply_approval(s, &a2, "allow", None))));
    }
    col().key(id.to_owned()).w_full().px(8.0).pt(8.0).child(card)
}

fn session_row(s: &State, id: &str, t: &Tokens, offline: bool) -> El {
    let m = &s.model;
    let Some(ses) = m.sessions.get(id) else { return el().key(id.to_owned()) };
    let light = !dark_of(t);
    let waiting = m.attention(id);
    let busy = m.busy(id);
    let failed = m.is_failed(id) && !busy && !waiting;
    let title = if ses.title.is_empty() { "Untitled".to_owned() } else { ses.title.clone() };
    let kids = phone::tree(s, id);
    let project = if s.phone.all_projects { m.projects.get(&ses.project_id).map(|p| p.name.clone()) } else { None };
    let branch = s.branch_of(&ses.project_id, &ses.directory).map(|b| format!("⌥ {b}"));
    let count = kids.len().saturating_sub(1);
    let agents = (count > 0).then(|| format!("{count} agent{}", if count == 1 { "" } else { "s" }));
    let detail = [project, branch, agents].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let state = if waiting { "needs your input" } else if failed { "failed" }
        else if busy { "running" } else if m.is_unread(id) { "finished" } else { "idle" };
    let line = style::list(500.0).line_height;
    // The matrix's first dots sit on the title's cap top, at any text size.
    let cap = 9.0 + 5.4 * (crate::phone_device::text_scale() - 1.0);
    let mark = el().key(format!("row-status-{id}"));
    let mark = if waiting {
        mark.absolute(LEAD - 5.5, 8.0 + (line - 11.0) / 2.0).child(parts::diamond(t, 11.0))
    } else if busy {
        let still = offline || reduced(s);
        let mut mark = mark.absolute(LEAD - 16.0, cap)
            .child(parts::matrix(Grid::Row, agent_color(t, &ses.agent), id, light, !still));
        let child = kids.iter().skip(1).find(|c| m.busy(c)).and_then(|c| m.sessions.get(c));
        if let Some(child) = child {
            mark = mark.child(el().absolute(9.0, 29.5).child(parts::matrix(Grid::Below, agent_color(t, &child.agent), id, light, !still)));
        }
        mark
    } else if failed {
        mark.absolute(LEAD - 9.0, 8.0 + (line - 18.0) / 2.0).child(glyph(&ic::WARNING, 18.0, t.error))
    } else if m.is_unread(id) {
        mark.absolute(LEAD - 4.0, 8.0 + (line - 8.0) / 2.0).size(8.0, 8.0).radius(4.0).fill(t.agents[1])
    } else {
        mark.absolute(0.0, 0.0)
    };
    let mut words = col().grow(1.0).shrink().min_w(0.0).gap(2.0)
        .child(row().w_full().gap(12.0).items_start()
            .child(text(title.clone()).font(style::list(if busy { 500.0 } else { 400.0 })).color(if offline { t.secondary } else { t.text })
                .wrap().max_lines(2).grow(1.0).shrink().min_w(0.0))
            .child(text(fmt::rel_time(ses.updated, s.now)).font(style::time()).color(t.muted).key("time")));
    if failed || !detail.is_empty() {
        let mut meta = row().w_full().gap(5.0).center_y();
        if failed { meta = meta.child(text("Failed").font(style::meta(500.0)).color(t.error)); }
        if failed && !detail.is_empty() { meta = meta.child(text("·").font(style::meta(400.0)).color(t.muted)); }
        if !detail.is_empty() { meta = meta.child(text(detail).font(style::meta(400.0)).color(t.muted).truncate().shrink().min_w(0.0)); }
        words = words.child(meta);
    }
    let oid = id.to_owned();
    let hair = el().pin(Some(style::EDGE), None, Some(style::RIGHT), Some(0.0)).h(1.0).fill(t.border);
    col().key(id.to_owned()).w_full().child(row().key("open").w_full().min_h(64.0).pl(style::EDGE).pr(style::RIGHT).py(8.0).items_start()
        .role("button").label(format!("{title}, {state}"))
        .press_fill(t.hover)
        .child(words)
        .child(mark)
        .child(hair)
        .on_press(move |s: &mut State, tx: &mut Tx| phone::push(s, tx, |s, _| phone::open(s, oid.clone())))
        .on_secondary_press({ let mid = id.to_owned(); move |s: &mut State, _, _: &mut Tx| crate::row_menu::open_session(s, mid.clone(), (0.0, 0.0)) }))
}

pub(crate) fn reduced(s: &State) -> bool { s.system_reduced_motion.get() || crate::activity::config_reduced_motion(s.config.as_ref()) }

fn more_lines(n: usize) -> String { format!("+{n} more line{}", if n == 1 { "" } else { "s" }) }

// -------------------------------------------------------------------------------------------- settings

fn settings_page(s: &State, t: &Tokens, top: f32, section: Option<&str>) -> El {
    let under = s.phone.under.settings;
    let watch = |s: &mut State, pos: rune::ScrollPos, tx: &mut Tx| phone::root_scrolled(s, Page::Settings, pos.offset[1], tx);
    let section_key = section.map(|id| format!("body-{id}")).unwrap_or_default();
    let section_watch = move |s: &mut State, pos: rune::ScrollPos, tx: &mut Tx| {
        phone::page_scrolled(s, section_key.clone(), pos.offset[1]);
        let under = pos.offset[1] > 1.0;
        if s.phone.under.settings != under { s.phone.under.settings = under } else { tx.live_only() }
    };
    if let Some(id) = section {
        let back = parts::icon_target(&ic::CHEVRON_LEFT, "Back to Settings", 26.0, t).key("back").on_press(phone::pop);
        let title = if id == crate::phone_usage::PAGE { "Usage".to_owned() } else { crate::settings::section_label(id) };
        let head = parts::compact_bar(t, top, Some(back), Some(title), None, Vec::new(), under).key("head")
            .on_press(|s: &mut State, tx: &mut Tx| phone::scroll_to_top(s, tx));
        let mut body = col().key(format!("body-{id}")).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
            .on_scroll_offset_state(section_watch).pt(8.0)
            .child(if id == crate::phone_usage::PAGE { crate::phone_usage::view(s, t) } else { crate::settings::phone_section(s, id, t) });
        if id == "notifications" {
            body = body.child(col().w_full().pl(style::EDGE - 16.0).pr(style::RIGHT - 16.0).pb(24.0).child(crate::phone_push::view(s, t)));
        }
        return col().w_full().h_full().child(head).child(body);
    }
    let press = t.hover;
    let core = crate::net::current_core_url().unwrap_or_else(|| "No address configured".into());
    let core_name = crate::phone_connect::host_label(&core);
    let transport = crate::phone_connect::transport_of(&core).label();
    // A mark and a word, so the state never rests on colour.
    let (mark, word, tone) = match s.connection_status() {
        None => ("●", "Connected", t.success),
        Some(("connecting", _)) => ("○", "Connecting", t.warning),
        Some(("reconnecting", _)) => ("○", "Reconnecting", t.warning),
        Some(("incompatible", _)) => ("✕", "Incompatible", t.error),
        Some(_) => ("✕", "Offline", t.error),
    };
    let state_line = row().w_full().gap(6.0).center_y().flex_wrap()
        .child(text(word).font(style::meta(400.0)).color(tone).key("core-state"))
        .child(text(format!("· {transport}")).font(style::meta(400.0)).color(t.muted));
    let connection = row().key("core-connect").w_full().min_h(64.0).pl(style::EDGE).pr(style::RIGHT).py(8.0).gap(10.0).center_y().role("button")
        .label(format!("Change Core address. {core_name}, {word}")).press_fill(press)
        .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0)
            .child(text(core_name).font(style::list(500.0)).color(t.text).truncate())
            .child(state_line)
            .child(el().absolute(LEAD - style::EDGE - 6.0, style::list(500.0).line_height + 2.0).size(12.0, style::meta(400.0).line_height).center()
                .child(text(mark).font(style::small(400.0)).color(tone))))
        .child(text("Change").font(style::meta(700.0)).color(t.accent))
        .on_press(|s: &mut State| crate::phone_connect::open(s, true));
    let mut list = col().key("list").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
        .on_scroll_offset_state(watch)
        .pb(16.0)
        .child(parts::large_title("Settings", t, None, Vec::new()).live_opacity(&s.phone.titles[1].large))
        .child(connection);
    // Grouped by what they are about; a section the manifest adds later joins the last group.
    let ids = phone::mobile_sections();
    let groups: [&[&str]; 3] = [&["appearance", "notifications"], &["providers", "dictation", "manager"], &["about"]];
    let place = |id: &str| groups.iter().position(|g| g.contains(&id)).unwrap_or(2);
    for (n, group) in groups.iter().enumerate() {
        let mut members: Vec<&String> = ids.iter().filter(|id| place(id) == n).collect();
        members.sort_by_key(|id| group.iter().position(|x| x == id).unwrap_or(group.len()));
        if members.is_empty() { continue; }
        let mut rows = col().key(format!("group-{n}")).w_full()
            .child(col().w_full().pt(6.0).pb(6.0).child(parts::hairline(t.border)));
        if n == 0 { rows = rows.child(crate::phone_usage::settings_row(s, t, press)); }
        for (i, id) in members.into_iter().enumerate() {
            let sid = id.clone();
            let label = crate::settings::section_label(id);
            if i > 0 || n == 0 { rows = rows.child(col().key(format!("divider-{id}")).w_full().child(parts::hairline(t.border))); }
            let mut r = row().key(id.clone()).w_full().min_h(56.0).pl(style::EDGE).pr(style::RIGHT).gap(8.0).center_y().role("button").label(label.clone()).press_fill(press)
                .child(text(label).font(style::list(400.0)).color(t.text).truncate().grow(1.0).shrink().min_w(0.0));
            if let Some(value) = crate::settings::phone_value(s, id) {
                r = r.child(text(value).font(style::meta(400.0)).color(t.muted).key(format!("value-{id}")));
            }
            rows = rows.child(r.child(glyph(&ic::CHEVRON_RIGHT, 18.0, t.muted)).on_press(move |s: &mut State, tx: &mut Tx| phone::push(s, tx, |s, _| {
                s.phone.settings_page = Some(sid.clone());
                s.phone.under.settings = false;
            })));
        }
        list = list.child(rows);
    }
    let mut page = col().w_full().h_full().child(el().w_full().h(top)).child(list);
    if under {
        page = page.child(el().key("compact-title").pin(Some(0.0), Some(0.0), Some(0.0), None).live_opacity(&s.phone.titles[1].compact)
            .on_press(|s: &mut State, tx: &mut Tx| phone::scroll_to_top(s, tx))
            .child(parts::compact_bar(t, top, None, Some("Settings".into()), None, Vec::new(), true).w_full()));
    }
    page
}

// --------------------------------------------------------------------------------------------- Manager

/// The phone Manager's dot-field state, mapped from the phone's own Manager chat/voice state to the
/// same desktop HeaderMode states and colours.
fn phone_manager_mode(s: &State, enabled: bool) -> (crate::manager_ui::HeaderMode, f32, f32, bool) {
    let m = &s.phone.manager;
    let wake = crate::manager_ui::wake_on(s);
    let starting = m.voice_connecting || m.busy;
    let working = matches!(m.phase.as_str(), "thinking" | "replying");
    let active = enabled && (m.call.is_some() || m.live || m.audio_requested || m.voice_connecting || m.busy || working);
    let (mic, speech) = if m.live { crate::manager::live_levels() } else { (0.0, 0.0) };
    let user = if !m.muted && mic > 0.03 { mic } else { 0.0 };
    let mgr = if speech > 0.03 { speech } else if m.speaking { 0.55 } else { 0.0 };
    let mode = crate::manager_ui::select_header_mode(active, wake, active && starting, user.max(mgr), mgr > 0.0, active && working);
    (mode, user, mgr, working)
}

fn manager_page(s: &State, t: &Tokens, dark: bool, top: f32, (w, h): (f32, f32)) -> El {
    let m = &s.phone.manager;
    let blocker = phone::manager_blocker(s.manager.as_ref());
    let enabled = blocker.is_none();
    let end = m.call.as_ref().map(|_| el().key("end").min_h(TARGET).min_w(72.0).px(18.0).radius(22.0).center().border(1.5, t.border_strong)
        .role("button").label("End the Manager call").press_fill(style::pressed(t, t.canvas))
        .child(text("End").font(style::meta(700.0)).color(t.text))
        .on_press(|s: &mut State| phone::manager_stop(s)));
    let (mode, user_level, mgr_level, working) = phone_manager_mode(s, enabled);
    let state_line = if blocker.is_some() {
        "Off in Settings"
    } else if m.voice_connecting {
        "Connecting…"
    } else if m.live && m.muted {
        "Muted"
    } else if m.live && m.speaking {
        "Speaking"
    } else if working {
        if m.phase == "replying" { "Replying…" } else { "Thinking…" }
    } else if m.live {
        "Listening"
    } else if m.call.is_some() {
        "In a call"
    } else {
        "Ready"
    };
    let state_color = if blocker.is_some() { t.warning }
        else if m.voice_connecting { t.info }
        else if m.live && m.muted { t.muted }
        else if m.live && m.speaking { style::speaking(t) }
        else if working { style::working(t) }
        else if m.live { t.agents[1] }
        else { t.muted };
    let under = enabled && !m.lines.is_empty() && s.phone.under.manager;
    // A fixed-height row, so End overhangs it rather than move the title.
    let mut title = row().key("large-title").w_full().h(64.0_f32.max(style::display().line_height + 4.0)).pt(4.0).gap(12.0).center_y()
        .child(row().grow(1.0).shrink().min_w(0.0).child(text("Manager").font(style::display()).color(t.text).truncate()));

    // The wave across the screen: where it sits (on an 844 pt screen) and its shape follow the state.
    use crate::manager_ui::HeaderMode as Mode;
    let shape = match mode {
        Mode::WakeOff | Mode::WakeOn | Mode::Ending => Wave::Idle,
        Mode::Listening | Mode::UserSpeaking => Wave::Listening,
        Mode::ManagerSpeaking => Wave::Speaking,
        Mode::Starting | Mode::Thinking | Mode::Interrupt => Wave::Working,
    };
    let level = user_level.max(mgr_level);
    let time = if crate::manager_ui::reduced_motion(s) { 0.0 } else { s.manager_ui.wave_t as f32 };
    let hero = |shape: Wave, from: f32, to: f32| {
        let k = h / 844.0;
        row().key("manager-hero").pin(Some(0.0), Some(from * k), Some(0.0), None).justify_center()
            .child(wave(t, shape, level, time, w, (to - from) * k))
    };
    // With no transcript the wave and what there is to say sit together; after the first message the wave
    // moves into the header, and only while it has something to show.
    let quiet = enabled && m.lines.is_empty() && m.consent.is_none() && m.card.is_empty() && m.error.is_none();
    let compact = enabled && !m.lines.is_empty();
    if let Some(x) = end { title = title.child(x); }
    let idle_intro = blocker.is_none() && m.lines.is_empty() && m.consent.is_none() && !m.live && !m.voice_connecting && !m.audio_requested && m.call.is_none();
    // With a transcript the wave is a strip above it, and only while there is something to show.
    let strip = compact && (m.live || m.voice_connecting || m.call.is_some() || working);

    let mut log = col().w_full().pl(style::EDGE).pr(style::RIGHT).pt(12.0).pb(16.0).gap(4.0);
    if let Some(_why) = blocker {
        log = col().key("blocked").w_full().grow(1.0).justify_end().pl(style::EDGE).pr(style::RIGHT).pb(24.0).gap(12.0)
            .child(col().w_full().gap(6.0)
                .child(text("Manager is off").font(style::heading()).color(t.text).wrap())
                .child(text("Turn it on in Settings to talk to it here.").font(style::body(400.0)).color(t.muted).wrap()))
            .child(style::button("open-manager-settings", "Manager settings", Kind::Filled, t, t.canvas).w_full()
                .label("Open Manager settings")
                .on_press(|s: &mut State| {
                    phone::goto(s, Page::Settings);
                    s.phone.settings_page = Some("manager".to_owned());
                }));
    } else if quiet || idle_intro {
        // The intro is only the resting state: once a call or the voice is open, the live caption/state takes over.
        log = col().key(if idle_intro { "hint" } else { "wave-only" }).w_full().grow(1.0).justify_end().pl(style::EDGE).pr(style::RIGHT).pb(24.0).gap(6.0);
        if idle_intro {
            log = log.child(text("Talk to the Manager").font(style::heading()).color(t.text).wrap())
                .child(text("Ask what is going on. Nothing starts until you send.").font(style::body(400.0)).color(t.muted).wrap());
        }
    } else {
        // The same user block and answer text as a conversation.
        for (i, (user, line)) in m.lines.iter().enumerate() {
            log = log.child(if *user {
                let said = text(line.clone()).font(style::body(500.0)).color(t.text).wrap().selectable(true);
                col().key(format!("l{i}")).w_full().pt(if i == 0 { 0.0 } else { 16.0 }).pb(16.0).child(parts::voice_rule(said, t.text))
            } else {
                col().key(format!("l{i}")).w_full().pb(4.0).child(text(line.clone()).font(style::body(400.0)).color(t.text).wrap().selectable(true))
            });
        }
        if !m.card.is_empty() {
            let mut c = style::card(t, dark).key("card").padding(14.0).gap(4.0);
            for (i, l) in m.card.iter().enumerate() { c = c.child(text(l.clone()).font(s_secondary()).color(t.secondary).wrap().key(format!("cl{i}"))); }
            log = log.child(c);
        }
        if let Some(c) = &m.consent {
            log = log.child(style::card(t, dark).key("consent").padding(16.0).gap(10.0)
                .child(text("Before the Manager starts").font(wt(LABEL, 600.0)).color(t.text))
                .child(text(c.notice.clone()).font(s_secondary()).color(t.secondary).wrap())
                .child(row().w_full().gap(10.0)
                    .child(style::button("decline", "Not now", Kind::Outlined, t, style::raised(t, dark)).grow(1.0).flex_basis(0.0)
                        .on_press(|s: &mut State| phone::manager_consent_answer(s, false)))
                    .child(style::button("accept", "Accept", Kind::Filled, t, t.canvas).grow(1.0).flex_basis(0.0)
                        .label("Accept and continue").on_press(|s: &mut State| phone::manager_consent_answer(s, true)))));
        }
    }
    if let Some(e) = &m.error { log = log.child(callout(t, t.error, e.clone()).key("error")); }
    let can = enabled && !m.input.text.trim().is_empty() && !m.busy;
    let circle = |fill: rune::Color, mark: El| el().size(TARGET, TARGET).radius(22.0).center().fill(fill).child(mark);
    let send = if working && m.input.text.trim().is_empty() {
        circle(t.text, el().size(13.0, 13.0).radius(3.0).fill(t.canvas)).key("stop").role("button").label("Stop the Manager's turn").press_scale(0.98)
            .on_press(|s: &mut State| phone::manager_cancel(s))
    } else {
        circle(if can { t.text } else { t.row_selected }, glyph(&ic::ARROW_UP, 20.0, if can { t.canvas } else { t.muted }))
            .key("send").role("button").label("Send to the Manager").disabled(!can).press_scale(0.98)
            .on_press(|s: &mut State| phone::manager_say(s))
    };
    let voice_connected = phone::manager_voice_connected(s) || m.voice_connecting;
    let round = |key: &'static str, label: &'static str, glyph_icon: &'static Icon, on: bool, cmd: fn(&mut State)| {
        el().key(key).size(TARGET, TARGET).radius(22.0).center().role("button").label(label).opacity(if on { 1.0 } else { 0.4 }).disabled(!on).press_scale(0.98)
            .child(glyph(glyph_icon, 20.0, t.secondary))
            .on_press(move |s: &mut State| cmd(s))
    };
    let mic = &ic::MIC;
    let connect_glyph = if voice_connected { &ic::X } else { &ic::MANAGER };
    // The conversation composer's surface: the text on top, the actions under it at the right.
    let mut composer = col().key("manager-composer").w_full().pt(8.0).pb(8.0).corners([style::SHEET, style::SHEET, 0.0, 0.0]).fill(t.panel);
    if !dark { composer = composer.border_sides([1.0, 0.0, 0.0, 0.0], t.border); }
    let mut field = composer_kit(dark).clone();
    field.metrics.text_area = Some(rune_kit::TextAreaMetrics { style: scaled(TextStyle::new(17.0, 400.0).lh(24.0)), padding: 0.0 });
    let composer = composer
        .child(col().w_full().pl(style::EDGE).pr(style::RIGHT).min_h(TARGET).justify_center().py(10.0)
            .child(TextArea::new(&m.input).plain().placeholder(if enabled { "Message the Manager" } else { "Manager is off" }).read_only(!enabled).auto_grow(1, 5).label("Message the Manager")
                .on_edit(|s: &mut State| &mut s.phone.manager.input).build(&field).key("manager-field").w_full()))
        .child(row().w_full().min_h(48.0).pr(style::RIGHT).gap(4.0).justify_end().center_y()
            .child(round("manager-voice-mute", if m.muted { "Unmute" } else { "Mute" }, mic, enabled && m.live, phone::manager_voice_mute))
            .child(round("manager-voice-connect", if voice_connected { "Disconnect" } else { "Connect" }, connect_glyph, enabled, phone::manager_voice_toggle))
            .child(send));
    let input = col().key("input-row").w_full().child(composer);
    let scroll_body = if blocker.is_some() || quiet {
        col().key("manager-log").w_full().grow(1.0).min_h(0.0).child(log)
    } else {
        col().key("manager-log").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: true })
            .on_scroll_offset_state(|s: &mut State, pos, tx: &mut Tx| {
                let under = pos.offset[1] > 1.0;
                if s.phone.under.manager != under { s.phone.under.manager = under } else { tx.live_only() }
            })
            .child(log)
    };
    // The bar the other roots leave empty, so all three large titles sit on one line.
    let head = col().key("title").w_full().pt(top).pb(8.0).gap(2.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], if under { t.border } else { rune::Color::TRANSPARENT })
        .child(col().w_full().pl(style::EDGE).pr(style::RIGHT).child(title))
        .child(row().key("manager-state").w_full().pl(style::EDGE).pr(style::RIGHT).center_y()
            .child(text(state_line).font(style::meta(400.0)).color(t.secondary).key("manager-status-line"))
            .child(el().absolute(LEAD - 4.0, (style::meta(400.0).line_height - 8.0) / 2.0).size(8.0, 8.0).radius(4.0).fill(state_color)));
    let mut page = col().key("manager").w_full().h_full();
    // Behind the words, so a long title or hint is never covered.
    if enabled && !compact {
        let (from, to) = match shape {
            Wave::Idle => (300.0, 500.0),
            Wave::Listening => (150.0, 590.0),
            Wave::Speaking => (110.0, 630.0),
            Wave::Working | Wave::Strip => (170.0, 590.0),
        };
        page = page.child(hero(shape, from, to));
    }
    page = page.child(head);
    if strip {
        let k = h / 844.0;
        page = page.child(row().key("manager-hero").w_full().justify_center().child(wave(t, Wave::Strip, level, time, w, 92.0 * k)));
    }
    page.child(scroll_body).child(input)
}

#[derive(Clone, Copy, PartialEq)]
enum Wave { Idle, Listening, Speaking, Working, Strip }

/// The Manager's dot field (docs/phone-design.md, section 3.1): round dots at pitch 10, lit inside the
/// state's envelope; outside it every other row and column stays as a faint grid.
fn wave(t: &Tokens, shape: Wave, level: f32, time: f32, width: f32, height: f32) -> El {
    const PITCH: f32 = 10.0;
    let cols = (width / PITCH).floor().max(1.0) as usize;
    let rows = (height / PITCH).floor().max(1.0) as usize;
    let mid = (rows as f32 - 1.0) / 2.0;
    let half = rows as f32 / 2.0;
    let color = match shape {
        Wave::Idle => t.muted,
        Wave::Listening | Wave::Strip => t.agents[1],
        Wave::Speaking => style::speaking(t),
        Wave::Working => style::working(t),
    };
    // Live audio levels, where there are any, scale the envelope.
    let gain = if level > 0.0 { 0.5 + 0.5 * level.min(1.0) } else { 0.75 };
    let mut field = el().key("manager-dots").w(cols as f32 * PITCH).h(rows as f32 * PITCH);
    for c in 0..cols {
        let u = (c as f32 + 0.5) / cols as f32;
        let arch = (std::f32::consts::PI * u).sin().max(0.0);
        let amp = match shape {
            Wave::Idle => 0.2 + [(0.24_f32, 0.05_f32, 0.5_f32), (0.37, 0.04, 0.75), (0.62, 0.04, 0.45), (0.75, 0.05, 0.85), (0.86, 0.035, 0.4)]
                .iter().map(|&(m, sd, a)| a * (-(u - m).powi(2) / (2.0 * sd * sd)).exp() * 3.8_f32.min(0.3 * rows as f32)).sum::<f32>(),
            Wave::Listening => gain * arch.powf(0.55) * mid * 0.72 * (0.58 + 0.42 * (5.2 * u - 3.0 * time + 0.4).sin()) * (0.62 + 0.38 * (13.0 * u + 2.1 * time).sin().abs()),
            Wave::Speaking => gain * arch.powf(0.75) * mid * (0.3 + 0.7 * (0.62 * (8.5 * u - 4.2 * time).sin() + 0.38 * (19.0 * u + 2.6 * time).sin()).abs()),
            Wave::Working => arch.powf(0.6) * mid * (0.34 + 0.46 * (0.5 + 0.5 * (15.0 * u - 5.0 * time).sin())),
            Wave::Strip => arch.powf(0.6) * half * 0.84 * (0.55 + 0.45 * (6.5 * u + 0.4).sin()),
        };
        let edge = (u.min(1.0 - u) * 7.0 + 0.22).min(1.0);
        for r in 0..rows {
            let d = (r as f32 - mid).abs();
            let (fill, radius) = if d <= amp { (color.alpha(edge * (1.0 - 0.55 * d / (amp + 0.8))), 3.3) }
                else if c % 2 == 0 && r % 2 == 0 { (t.border.alpha(edge), 2.4) }
                else { continue };
            field = field.child(el().key(format!("manager-dot-{c}-{r}")).absolute(c as f32 * PITCH + PITCH / 2.0 - radius, r as f32 * PITCH + PITCH / 2.0 - radius)
                .size(radius * 2.0, radius * 2.0).radius(radius).fill(fill));
        }
    }
    field
}

fn callout(t: &Tokens, color: rune::Color, msg: String) -> El {
    row().w_full().gap(10.0).padding(12.0).radius(INSET).fill(t.panel).border(1.0, color.alpha(0.5))
        .child(el().w(3.0).h(16.0).radius(2.0).fill(color))
        .child(text(msg).font(s_secondary()).color(t.text).wrap().shrink().min_w(0.0))
}

// ---------------------------------------------------------------------------------------- conversation

#[allow(clippy::too_many_arguments)]
fn conversation_page(s: &State, k: &Kit, t: &Tokens, dark: bool, top: f32, home: f32, (w, h): (f32, f32), view: Option<&View>, selected: bool) -> El {
    let page = col().key("conversation").w_full().h_full()
        .child(conversation_header(s, t, top, view))
        .child(timeline(s, k, t, dark, w, view));
    if !selected { return page; }
    let mut page = page.child(dock(s, k, t, dark, home, w, h));
    // A picker is a sheet over the page, on a scrim.
    if let Some(p) = crate::pickers::picker_view(s, k, t) {
        let card = col().key("picker").w_full().pb(home).fill(t.raised).corners([style::SHEET, style::SHEET, 0.0, 0.0]).child(p);
        // The picker closes itself on a press outside its card.
        page = page.child(crate::phone_sheet::modal(s, "picker-scrim", dark, card, |_| {}));
    }
    page
}

/// Who is doing what under a conversation's title: the project, the state and, while it runs, how long.
fn title_sub(s: &State, t: &Tokens, view: Option<&View>, bar: bool) -> (El, bool) {
    let m = &s.model;
    let ses = view.and_then(|v| m.sessions.get(&v.session_id));
    let id = view.map(|v| v.session_id.as_str());
    let parent = ses.and_then(|x| x.parent_id.as_ref()).and_then(|p| m.sessions.get(p));
    let waiting = id.is_some_and(|i| m.attention(i));
    let running = id.is_some_and(|i| m.busy(i));
    let (word, tone) = phone::status(waiting, running, ses.is_some_and(|x| x.archived));
    let proj = match (parent, ses) {
        (Some(p), _) => format!("Subagent of {}", if p.title.is_empty() { "the parent session" } else { &p.title }),
        (None, Some(x)) => m.projects.get(&x.project_id).map(|p| p.name.clone()).unwrap_or_default(),
        (None, None) => s.project.as_ref().and_then(|p| m.projects.get(p)).map(|p| p.name.clone()).unwrap_or_default(),
    };
    let st = |w: f32| if bar { style::small(w) } else { style::meta(w) };
    let mut sub = row().w_full().min_h(if bar { 17.0 } else { 20.0 }).gap(5.0).center_y();
    let working = tone == Tone::Info;
    // The bar of a running session leaves the project out: the mark and the clock lead.
    let has_proj = !proj.is_empty() && !(bar && working && parent.is_none());
    if has_proj { sub = sub.child(text(proj).font(st(400.0)).color(if bar { t.muted } else { t.secondary }).truncate().shrink().min_w(0.0).key("project")); }
    if let Some(ses) = ses {
        if has_proj { sub = sub.child(text("·").font(st(400.0)).color(t.muted)); }
        let ink = match tone { Tone::Warning => t.warning, Tone::Info => agent_color(t, &ses.agent), Tone::Muted => t.muted };
        if bar && working {
            sub = sub.child(el().key("mini").pr(1.0).child(parts::matrix(Grid::Mini, ink, &ses.id, !dark_of(t), !reduced(s))));
        }
        sub = sub.child(text(word).font(st(if tone == Tone::Muted { 400.0 } else { 500.0 })).color(ink).key("status"));
        if working
            && let Some(at) = view.and_then(|v| v.messages.iter().rev().find(|x| x.role == "user").map(|x| x.created))
        {
            sub = sub.child(text("·").font(st(400.0)).color(t.muted))
                .child(text(fmt::duration((s.now - at).max(0.0))).font(st(400.0).features("'tnum' 1")).color(if bar { t.muted } else { t.secondary }).key("timer"));
        }
    }
    (sub, running)
}

fn title_of(s: &State, view: Option<&View>) -> String {
    view.and_then(|v| s.model.sessions.get(&v.session_id))
        .map_or("New session".to_owned(), |x| if x.title.is_empty() { "Untitled".to_owned() } else { x.title.clone() })
}

/// A running conversation leads with its title in the page, above the messages.
fn titled_in_page(s: &State, view: Option<&View>) -> bool {
    // Waiting messages take the room the title would have, so it stays in the bar.
    view.is_some_and(|v| v.loaded && s.model.busy(&v.session_id) && !s.model.attention(&v.session_id)
        && s.inputs.by_session.get(&v.session_id).is_none_or(|(items, _)| items.is_empty()))
}

fn title_block(s: &State, t: &Tokens, view: &View) -> El {
    let agent = s.model.sessions.get(&view.session_id).map_or("build", |x| x.agent.as_str());
    let style = style::conv_title();
    let cap = 4.4 * (crate::phone_device::text_scale() - 1.0);
    col().key("title-block").w_full().pb(4.0).gap(8.0)
        .on_layout_tx(|s: &mut State, [_, _, _, h], tx: &mut Tx| { s.phone.title_h = h; tx.live_only(); })
        .child(text(title_of(s, Some(view))).font(style).color(t.text).wrap().max_lines(2).w_full().key("title"))
        .child(title_sub(s, t, Some(view), false).0)
        .child(el().absolute(LEAD - 16.0 - style::EDGE, cap).child(parts::matrix(Grid::Row, agent_color(t, agent), &view.session_id, !dark_of(t), !reduced(s))))
}

fn conversation_header(s: &State, t: &Tokens, top: f32, view: Option<&View>) -> El {
    let m = &s.model;
    let ses = view.and_then(|v| m.sessions.get(&v.session_id));
    let parent = ses.and_then(|x| x.parent_id.as_ref()).and_then(|p| m.sessions.get(p));
    let back_label = match parent { Some(p) => format!("Back to {}", if p.title.is_empty() { "parent session" } else { &p.title }), None => "Back to Sessions".to_owned() };
    let back = parts::icon_target(&ic::CHEVRON_LEFT, &back_label, 26.0, t).key("back").on_press(phone::pop);
    let files = parts::icon_target(&ic::FILES, "Files", 22.0, t).key("files").opacity(if ses.is_some() { 1.0 } else { 0.4 })
        .on_press(|s: &mut State, tx: &mut Tx| if s.model.selected().is_some() { phone::push(s, tx, |s, _| phone::open_files(s)) });
    let menu = parts::icon_target(&ic::MORE, "Session actions", 22.0, t).key("session-menu").opacity(if ses.is_some() { 1.0 } else { 0.4 })
        .on_press(|s: &mut State| {
            if let Some(id) = s.model.selected().map(str::to_owned) { crate::row_menu::open_session(s, id, (0.0, 0.0)); }
        });
    let under = s.phone.under.conversation && ses.is_some();
    let named = !titled_in_page(s, view) || s.phone.title_gone;
    let (title, sub) = if named { (Some(title_of(s, view)), Some(title_sub(s, t, view, true).0)) } else { (None, None) };
    parts::compact_bar(t, top, Some(back), title, sub, vec![files, menu], under).key("header")
}

fn timeline(s: &State, k: &Kit, t: &Tokens, dark: bool, w: f32, view: Option<&View>) -> El {
    let selected = view.is_some_and(|v| s.model.selected() == Some(v.session_id.as_str()));
    let m = &s.model;
    let (body, any) = match view {
        None => (empty_state(s, t), false),
        Some(v) if !v.loaded => (col().w_full().py(80.0).items_center().child(Spinner::new().size(16.0).build(k)), false),
        Some(v) => {
            let none = std::collections::HashSet::new();
            let titled = titled_in_page(s, view);
            let title = titled.then_some(Block::Title);
            // The top inset sits above the title, or is part of the first entry, so loading an older page
            // above never changes the content padding and the passage on screen stays put.
            let space = move |before: Option<&Row>, row: &Row| match before.map(Block::of).or(title) {
                None => 12.0,
                before => Block::of(row).gap_after(before),
            };
            let mut c = col().w_full();
            if titled { c = c.child(el().w_full().h(12.0).key("title-inset")).child(title_block(s, t, v)); }
            if let Some(e) = &v.error { c = c.child(callout(t, t.error, format!("History failed to load: {e}")).key("error")); }
            let waiting = m.waiting(&v.session_id);
            // Locally sent messages Core has not confirmed yet sit after the last confirmed row.
            let pending: Vec<Row> = s.pending_rows.get(&v.session_id).into_iter().flatten().map(rows::pending_row).collect();
            let phones = |rows: Vec<Row>| -> Vec<crate::timeline_window::Entry> {
                let mut entries: Vec<crate::timeline_window::Entry> = Vec::new();
                for r in rows.into_iter().filter(|r| phone::keeps(r)).chain(pending.iter().cloned()) {
                    let gap = space(entries.last().map(|e| &*e.row), &r);
                    let first = entries.is_empty();
                    entries.push(crate::timeline_window::Entry::new(r, gap, first));
                }
                entries
            };
            let settled_version = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                (m.version, s.now.floor() as i64, s.catalog.len(), s.catalog_order.len(), waiting, titled, s.time_format()).hash(&mut h);
                pending.iter().map(|r| r.key()).collect::<Vec<_>>().hash(&mut h);
                h.finish()
            };
            let settled = crate::timeline_window::settled(&format!("phone-timeline:{}", v.session_id), settled_version, || {
                let name = |r: &str| s.model_name(r);
                phones(rows::settled_at(m, v, &name, &none, s.time_format(), s.now))
            });
            let live = rows::live_at(m, v);
            let entries = crate::timeline_window::with_live(settled, live, space, || {
                let name = |r: &str| s.model_name(r);
                phones(rows::build_at(m, v, &name, &none, s.time_format(), s.now))
            });
            let any = !entries.is_empty();
            if any {
                let session = v.session_id.clone();
                let base = (m.version, s.ui_version, dark, w as u32, waiting, s.markdown_images.version, rune_kit::mermaid::web_ready_generation());
                let (sid, kit, tokens) = (session.clone(), k.clone(), *t);
                c = c.child(crate::timeline_window::list("timeline-rows", entries, move |s: &State, e| {
                    let r: &Row = &e.row;
                    let live = if r.live() { s.model.stream_version } else { 0 };
                    let tick = if matches!(r, Row::Child { state, stale: false, .. } if matches!(state, ChildState::Running | ChildState::Waiting)) { s.now.floor() as i64 } else { 0 };
                    let element = if let Row::Text { text, live, .. } = r {
                        memo(format!("prow:{}", r.key()), (text.clone(), *live, s.ui_version, dark, s.markdown_images.version, s.path_links.version(), rune_kit::mermaid::web_ready_generation()), || row_view(s, r, &sid, waiting, &kit, &tokens, dark))
                    } else {
                        memo(format!("prow:{}", r.key()), (base, live, tick), || row_view(s, r, &sid, waiting, &kit, &tokens, dark))
                    };
                    element.key(r.key().to_owned())
                }));
            }
            if !any && v.error.is_none() {
                c = c.child(text("No messages yet. Say what you want done.").font(s_secondary()).color(t.muted).wrap().align(rune::Align::Center).key("empty"));
            }
            (c, any)
        }
    };
    let session = view
        .filter(|v| v.loaded)
        .map(|v| v.session_id.clone());
    let identity = session.as_deref().unwrap_or("loading");
    // The page under a moving one may be another session: it keeps no scroll memory of its own here.
    let watch_session = session.clone().filter(|_| selected);
    let scrolls = s.timeline_scrolls.clone();
    let empty = !any;
    if empty {
        let c = col().key("timeline").w_full().grow(1.0).shrink().min_h(0.0);
        // A new session's page reads from the top, on the text edge.
        return if view.is_none() { c.pt(13.0).child(body) } else { c.justify_center().items_center().px(GUTTER).child(body) };
    }
    let anchored = titled_in_page(s, view);
    let height = s.rail.get("timeline").map_or(0.0, |m| m.view_h);
    let mut content = col().key(format!("phone-timeline-content:{identity}")).w_full();
    // A short running conversation sits just above the composer.
    if anchored { content = content.min_h(height).justify_end(); }
    col()
        .key("timeline")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .keyboard_dismiss_mode(rune::KeyboardDismissMode::Interactive)
        .on_scroll_offset_state(move |s: &mut State, pos, tx: &mut Tx| {
            // The page under a moving one may be another session's transcript.
            if selected { phone::timeline_scrolled(s, pos.offset[1], pos.max[1]); }
            let under = pos.offset[1] > 1.0;
            let gone = pos.offset[1] > 12.0 + s.phone.title_h * 0.8;
            if s.phone.under.conversation != under || s.phone.title_gone != gone {
                s.phone.under.conversation = under;
                s.phone.title_gone = gone;
            } else { tx.live_only() }
        })
        .on_scroll_offset(move |pos| {
            if let Some(id) = &watch_session {
                scrolls.borrow_mut().observe("timeline", id, pos);
            }
        })
        .on_layout_tx(move |s: &mut State, [_, _, _, h], tx: &mut Tx| {
            if selected { phone::timeline_resized(s, h, tx); }
            let view_h = &mut s.rail.entry("timeline".into()).or_default().view_h;
            // A short conversation rests on the composer, so it is laid out again when the room changes (keyboard).
            let resized = anchored && (*view_h - h).abs() > 0.5;
            *view_h = h;
            if !resized { tx.live_only(); }
        })
        .child(
            content
                .pl(style::EDGE)
                .pr(style::RIGHT)
                .pb(if anchored { 20.0 } else { 16.0 })
                .on_layout_tx(move |s: &mut State, [_, _, _, h], tx: &mut Tx| {
                    if selected { s.rail.entry("timeline-content".into()).or_default().view_h = h; }
                    if let Some(id) = session.as_ref().filter(|_| selected) {
                        if let Some((_, y)) = s.phone.restoring.take_if(|(r, _)| r == id) {
                            s.timeline_scrolls.borrow_mut().show("timeline", id);
                            tx.release_stick_bottom("timeline");
                            tx.scroll_to_instant("timeline", 0.0, y);
                            return tx.live_only();
                        }
                        let saved = s.timeline_scrolls.borrow_mut().show("timeline", id);
                        if let Some(saved) = saved {
                            let view_h = s.rail.get("timeline").map_or(0.0, |m| m.view_h);
                            tx.scroll_to_y(
                                "timeline",
                                if saved.follow {
                                    (h - view_h).max(0.0)
                                } else {
                                    saved.offset
                                },
                            );
                            if !saved.follow {
                                tx.release_stick_bottom("timeline");
                            }
                        }
                    }
                    tx.live_only();
                })
                .child(body),
        )
}

fn phone_markdown(s: &State, body: &str, live: bool, dark: bool, k: &Kit, t: &Tokens, pictures: &crate::timeline_images::Pictures) -> El {
    let tt = *t;
    let pictures = pictures.clone();
    let look = prose(dark).clone()
        .body_font(scaled(TextStyle::new(17.0, 400.0).lh(27.0)))
        .code_block_font(scaled(TextStyle::new(16.0, 400.0).lh(24.0).mono()))
        .code_block(tt.panel, tt.panel)
        .code_block_radius(0.0)
        .code_block_padding(12.0, 10.0)
        .inline_code_pad(3.0);
    Markdown::new(body.to_owned())
        .input_transform(crate::mermaid_fence::transform())
        .style(look)
        .selectable(true)
        .scroll_wide(true)
        .wrap_code(true)
        .wrap_anywhere(true)
        .streaming(live)
        .images(move |src| pictures.get(src).cloned())
        .on_link_tx(|s: &mut State, url, tx: &mut Tx| crate::markdown_links::open_link(s, tx, url))
        .link_style(crate::markdown_links::text_link_style(t.text))
        .code_link(t.text, crate::markdown_links::code_span_resolver(s))
        .code_frame(move |card, c| {
            let source = c.source.to_owned();
            let language = c.language.unwrap_or_default().to_owned();
            // A well that reaches 12 past the text edge, so the code inside sits on it.
            col().my(6.0).ml(-12.0).radius(14.0).clip_rounded(14.0).fill(tt.panel)
                .child(row().w_full().h(TARGET).px(12.0).gap(6.0).center_y().border_sides([0.0, 0.0, 1.0, 0.0], tt.border)
                    .child(text(language).font(style::small(400.0).mono()).color(tt.muted).grow(1.0).truncate().shrink().min_w(0.0))
                    .child(el().h(TARGET).pl(8.0).gap(6.0).center_y().press_fill(tt.row_selected)
                        .role("button").label("Copy code")
                        .child(glyph(&ic::COPY, 16.0, tt.secondary))
                        .child(text("Copy").font(style::meta(400.0)).color(tt.secondary))
                        .on_press(move |_s: &mut State, tx: &mut Tx| tx.copy(source.clone()))))
                .child(card)
        })
        .code_frame_key((dark, live))
        .build(k)
        .w_full()
}

fn empty_state(s: &State, t: &Tokens) -> El {
    let project = s.project.as_ref().and_then(|p| s.model.projects.get(p));
    let (title, hint) = match (&s.conn, project) {
        (crate::model::Conn::Live, Some(p)) => (format!("New session in {}", p.name), "Type a message to start.".to_owned()),
        (crate::model::Conn::Live, None) => ("No project".to_owned(), "Add a project on a computer.".to_owned()),
        (crate::model::Conn::Connecting, _) => ("Connecting…".to_owned(), "Waiting for Nexus Core.".to_owned()),
        (crate::model::Conn::Offline(_), _) => ("Nexus Core is not reachable".to_owned(), "Check that Core is running and reachable.".to_owned()),
        (crate::model::Conn::Incompatible { core, .. }, _) => ("Incompatible Nexus Core".to_owned(), format!("Core reports API {core}; this client speaks 1.x.")),
    };
    let mut page = col().w_full().pl(style::EDGE).pr(style::RIGHT).gap(2.0);
    page = match (&s.conn, project) {
        (crate::model::Conn::Live, Some(p)) => page
            .child(text("New session in").font(style::meta(400.0)).color(t.muted))
            .child(text(p.name.clone()).font(style::display()).color(t.text).wrap()),
        _ => page.child(text(title).font(style::heading()).color(t.text).wrap()),
    };
    page.child(text(hint).font(style::meta(400.0)).color(t.muted).wrap())
}

/// The kinds of timeline block, for the space between them.
#[derive(Clone, Copy, PartialEq)]
enum Block { Title, User, Text, Tool, Child, Other }

impl Block {
    fn of(row: &Row) -> Block {
        match row {
            Row::User { .. } | Row::Pending { .. } => Block::User,
            Row::Text { .. } => Block::Text,
            Row::Activity { .. } => Block::Tool,
            Row::Child { .. } => Block::Child,
            _ => Block::Other,
        }
    }
    fn gap_after(self, before: Option<Block>) -> f32 {
        let Some(before) = before else { return 0.0 };
        match (before, self) {
            (_, Block::User) => 20.0,
            (Block::User, Block::Text) => 20.0,
            (Block::User, _) => 8.0,
            (Block::Tool, Block::Child) => 0.0,
            (Block::Tool | Block::Child, Block::Text) => 8.0,
            (Block::Text, Block::Tool | Block::Child) => 8.0,
            (Block::Text, Block::Text) => 14.0,
            _ => 4.0,
        }
    }
}

fn row_view(s: &State, r: &Row, session: &str, waiting: bool, k: &Kit, t: &Tokens, dark: bool) -> El {
    match r {
        Row::User { text: body, inline, images, .. } => {
            // The user's words are medium, with a rule beside them.
            let mut content = col().key("user-band").w_full().gap(6.0);
            if !images.is_empty() { content = content.child(crate::timeline_images::thumbnails(s, images, t)); }
            if inline.iter().any(|part| part.paste) {
                content = content.child(crate::ui::paste_text(inline, style::body(500.0), t));
            } else if !body.is_empty() { content = content.child(text(body.clone()).font(style::body(500.0)).color(t.text).wrap().selectable(true)); }
            parts::voice_rule(content, t.text)
        }
        Row::Pending { text: body, inline, images, note, .. } => {
            let mut content = col().w_full().gap(6.0);
            if !images.is_empty() {
                content = content.child(el().opacity(0.6).child(crate::timeline_images::thumbnails(s, images, t)));
            }
            if inline.iter().any(|part| part.paste) {
                content = content.child(crate::ui::paste_text_colored(inline, style::body(500.0), t, t.muted, t.muted));
            } else if !body.is_empty() {
                content = content.child(text(body.clone()).font(style::body(500.0)).color(t.muted).wrap().selectable(true));
            }
            content = content.child(text(note.clone()).font(style::meta(400.0)).color(t.muted));
            parts::voice_rule(content, t.muted)
        }
        Row::Text { text: body, live, .. } => {
            crate::timeline_images::watch_markdown(col().w_full(), s, session, body).child(phone_markdown(s, body, *live, dark, k, t, &s.markdown_images.session_pictures(session)))
        }
        Row::Activity { items, running, .. } => {
            let g = phone::group_summary(items, *running, waiting);
            // A static summary, not a disclosure: the row does not open on a phone.
            let mark = if items.iter().all(|i| matches!(i, rows::Item::Tool(t) if t.name == "read")) { &ic::READ }
                else if items.iter().all(|i| matches!(i, rows::Item::Tool(_))) { &ic::WRENCH } else { &ic::LAYERS };
            let mut line = row().w_full().min_h(TARGET).gap(8.0).center_y().role("group").label(format!("Tool activity: {}. {}.", g.counts, g.word))
                .child(text(g.counts.clone()).font(style::meta(400.0)).color(t.secondary).truncate().grow(1.0).shrink().min_w(0.0).key("counts"));
            if g.add + g.del > 0 {
                line = line.child(text(format!("+{}", g.add)).font(style::time()).color(t.success))
                    .child(text(format!("−{}", g.del)).font(style::time()).color(t.error));
            }
            if g.failed > 0 {
                line = line.child(text(format!("✕ {} failed", g.failed)).font(style::meta(500.0)).color(t.error));
            }
            // Success is a quiet check; anything else is said in words. The state is in the label either way.
            let word = if g.word != "Done" { Some(text(g.word).font(style::meta(500.0)).color(tone_color(t, g.tone))) }
                else if g.failed == 0 { Some(text("✓").font(style::meta(400.0)).color(t.muted)) } else { None };
            if let Some(word) = word { line = line.child(word.key("word")); }
            line.child(el().absolute(LEAD - 9.0 - style::EDGE, (style::meta(400.0).line_height.max(TARGET) - 18.0) / 2.0).child(glyph(mark, 18.0, t.muted)))
        }
        Row::Child { child, agent, title, state, background, meta, outcome, .. } => {
            let (word, tone) = phone::child_status(*state);
            let failed = *state == ChildState::Failed;
            let colour = agent_color(t, agent);
            let name = rows::capitalise(agent);
            let task = if title.is_empty() { "Sub agent".to_owned() } else { title.clone() };
            let id = child.as_deref().unwrap_or(&task);
            let mark = match state {
                ChildState::Waiting => parts::diamond(t, 11.0),
                ChildState::Failed => glyph(&ic::WARNING, 18.0, t.error),
                _ => parts::matrix(Grid::Satellite, colour, id, !dark_of(t), *state == ChildState::Running && !reduced(s)),
            };
            let head = row().w_full().gap(5.0).items_end()
                .child(text(name.clone()).font(style::list(700.0)).color(colour))
                .child(text(task.clone()).font(style::list(500.0)).color(t.text).truncate().shrink().min_w(0.0));
            let mut words = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(head);
            // Running and done are told by the mark and the line below; the other states are said in words.
            let said = matches!(state, ChildState::Waiting | ChildState::Failed).then_some(word);
            let detail = [(!meta.is_empty()).then_some(meta.as_str()), background.then_some("Background")].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            if said.is_some() || !detail.is_empty() {
                let mut line = row().w_full().gap(5.0);
                if let Some(word) = said { line = line.child(text(word).font(style::meta(500.0)).color(if failed { t.error } else { tone_color(t, tone) })); }
                if !detail.is_empty() { line = line.child(text(detail).font(style::meta(400.0)).color(t.muted).truncate().shrink().min_w(0.0)); }
                words = words.child(line);
            }
            if !outcome.is_empty() {
                words = words.child(text(outcome.clone()).font(style::meta(400.0)).color(if failed { t.error } else { t.muted }).truncate());
            }
            let mut card = row().w_full().min_h(56.0).py(6.0).gap(8.0).center_y().radius(8.0).press_fill(t.panel)
                .role("button").label(format!("Subagent {name}: {task}. {word}"))
                .child(words)
                .child(glyph(&ic::CHEVRON_RIGHT, 18.0, t.muted))
                .child(el().absolute(LEAD - 22.0 - style::EDGE, 6.0).size(44.0, style::list(500.0).line_height).center().child(mark));
            if let Some(id) = child.clone() {
                card = card.on_press(move |s: &mut State, tx: &mut Tx| phone::push(s, tx, |s, _| phone::open(s, id.clone())));
            }
            card
        }
        Row::Handoff { from, summary, .. } => {
            let name = s.model.selected().and_then(|id| s.model.sessions.get(id)).and_then(|ses| ses.continued_from.as_ref())
                .and_then(|id| s.model.sessions.get(id)).filter(|ses| !ses.title.is_empty())
                .map_or_else(|| from.clone(), |ses| format!("“{}”", ses.title));
            let preview: Vec<&str> = summary.lines().map(str::trim).filter(|l| !l.is_empty()).take(3).collect();
            col().w_full().py(6.0).gap(4.0).padding(12.0).radius(4.0).fill(t.raised)
                .child(text(format!("Continued from {name}")).font(s_label()).color(t.text).wrap())
                .child(text(preview.join("\n")).font(s_secondary()).color(t.secondary).wrap())
        }
        Row::Compacting { key: row_key, text: message, action } => row().w_full().py(6.0).gap(8.0).center_y()
            .key(if row_key.starts_with("compacting:") { "compacting-row".to_owned() } else { format!("{row_key}-row") })
            .child(if matches!(action, Some(rows::CompactionAction::Remove { .. })) {
                text("✓").font(s_note()).color(t.muted)
            } else {
                Spinner::new().size(11.0).fps(crate::activity::PHONE_FPS).color(t.accent).build(k)
            })
            .child(text(message.clone()).font(s_secondary()).color(t.secondary)),
        Row::Diag { text: d, .. } => row().w_full().py(4.0).gap(8.0).items_start()
            .child(text("Error").font(wt(NOTE, 500.0)).color(t.error))
            .child(text(d.clone()).font(s_secondary()).color(t.secondary).wrap().shrink().min_w(0.0).selectable(true)),
        Row::Older { loading, .. } => row().w_full().pb(8.0).justify_center()
            // Loading keeps the button's height, so the request starting moves nothing.
            .child(if *loading { el().h(TARGET).center().child(text("Loading older messages…").font(s_note()).color(t.muted)) } else {
                style::touch(el().key("load-older"), t, style::page(t, dark)).h(TARGET).px(16.0).center().radius(8.0).border(1.0, t.border).role("button").label("Load older messages")
                    .child(text("Load older messages").font(s_secondary()).color(t.secondary))
                    .on_press(|s: &mut State| app::load_older(s))
            }),
        Row::Divider { text: label, .. } => row().w_full().py(4.0).justify_center()
            .child(text(label.clone()).font(s_note()).color(t.muted)),
        Row::Notice { .. } | Row::Thought(_) | Row::Footer { .. } => el(),
    }
}

// ------------------------------------------------------------------------------------------------ dock

fn dock(s: &State, k: &Kit, t: &Tokens, dark: bool, home: f32, w: f32, h: f32) -> El {
    let m = &s.model;
    let id = m.selected().map(str::to_owned);
    let reduced = reduced(s);
    let mut c = col().key("dock").w_full();
    let mut strip = None;
    if let Some((oid, n)) = phone::other_waiting(s) {
        let title = m.sessions.get(&oid).map(|x| if x.title.is_empty() { "Untitled".to_owned() } else { x.title.clone() }).unwrap_or_default();
        let mut bar = row().key("other-waiting").w_full().min_h(48.0).pl(style::EDGE).pr(style::RIGHT).gap(6.0).center_y()
            .press_fill(style::pressed(t, t.panel))
            .role("button").label(format!("Open {title}, which needs you"))
            .child(text("Needs you").font(style::meta(700.0)).color(t.warning))
            .child(text(title).font(style::meta(400.0)).color(t.secondary).truncate().grow(1.0).shrink().min_w(0.0).key("waiting-title"));
        if n > 1 { bar = bar.child(text(format!("+{}", n - 1)).font(style::time()).color(t.secondary)); }
        strip = Some(style::arrive(bar
            .child(glyph(&ic::CHEVRON_RIGHT, 18.0, t.muted))
            .child(el().absolute(LEAD - 5.5, 18.5).child(parts::diamond(t, 11.0)))
            .on_press(move |s: &mut State, tx: &mut Tx| phone::push(s, tx, |s, _| phone::open(s, oid.clone()))), reduced));
    }
    if let Some(id) = &id {
        for a in m.approvals.values().filter(|a| &a.session_id == id) { c = c.child(crate::phone_sheet::rise(approval_card(a, t, w, h), reduced)); }
        for q in m.questions.values().filter(|q| m.in_tree(&q.session_id, id)) { c = c.child(crate::phone_sheet::rise(question_card(s, q, id, k, t), reduced)); }
    }
    if s.phone.send_choice { c = c.child(send_choice(t)); }
    if let Some(p) = crate::compose::pending_view(s, t) { c = c.child(p); }
    if let Some(line) = crate::status::phone_disk_line(s, t) { c = c.child(line); }
    if let Some(line) = failure_line(s, t) { c = c.child(line); }
    if id.as_deref().is_some_and(|id| m.is_archived_manager(id)) {
        if let Some(bar) = strip { c = c.child(bar.fill(t.panel)); }
        return c.child(row().key("manager-note").w_full().min_h(TARGET).pl(style::EDGE).pr(style::RIGHT).mb(home).center_y().label(crate::compose::ARCHIVED_MANAGER_NOTE)
            .child(text(crate::compose::ARCHIVED_MANAGER_NOTE).font(style::meta(400.0)).color(t.muted)));
    }
    // As on desktop, popups hang off a zero-height anchor on the composer's top edge and are clipped
    // there, so opening, filtering or closing one never moves the conversation (see `completion_overlay`).
    let mut anchor = col().key("composer-anchor").w_full().h(0.0);
    if let Some(p) = crate::compose::slash_view(s, t).map(|p| style::lift(p.radius(CARD), t, dark)) { anchor = anchor.child(crate::ui::completion_overlay(p, "slash", 8.0, reduced)); }
    // Under a request the composer is quiet: the draft and its one button on the page.
    let quiet = id.as_deref().is_some_and(|id| m.approvals.values().any(|a| a.session_id == id) || m.questions.values().any(|q| m.in_tree(&q.session_id, id)));
    let card = composer(s, id.as_deref(), t, dark, w, home, quiet, strip).key("composer-card").paint_order(1)
        .on_drawn_layout_tx(|s: &mut State, r: [f32; 4], tx: &mut Tx| { s.phone.sheet.composer_top.set(r[1]); tx.live_only(); });
    // The anchor sits directly on the composer's top edge (no gap between the two).
    if id.is_none() { c = c.child(new_session_rows(s, t)); }
    c.child(col().w_full().child(anchor).child(card))
}

/// What a new session will start with: the composer's three choices as rows above it.
fn new_session_rows(s: &State, t: &Tokens) -> El {
    let (agent, model_ref, effort) = crate::pickers::current(s);
    let model = if model_ref.is_empty() { "Choose model".to_owned() } else { s.model_name(&model_ref) };
    let choice = |key: &'static str, label: &'static str, value: String, ink: rune::Color, kind: crate::pickers::Kind| {
        row().key(key).w_full().min_h(56.0).pl(style::EDGE).pr(style::RIGHT).gap(8.0).center_y().role("button")
            .label(format!("{label}: {value}")).press_fill(t.hover)
            .child(text(label).font(style::meta(400.0)).color(t.muted).grow(1.0))
            .child(text(value).font(style::list(500.0)).color(ink).truncate().shrink().min_w(0.0))
            .child(glyph(&ic::CHEVRON_RIGHT, 18.0, t.muted))
            .on_press(move |s: &mut State, tx: &mut Tx| crate::pickers::open(s, kind, tx))
    };
    let dot = el().absolute(LEAD - 4.5, 23.5).size(9.0, 9.0).radius(4.5).fill(agent_color(t, &agent));
    let model_ink = if model_ref.is_empty() { t.accent } else { t.text };
    col().key("new-session-rows").w_full().pb(8.0)
        .child(parts::hairline(t.border))
        .child(choice("agent", "Agent", rows::capitalise(&agent), t.text, crate::pickers::Kind::Agent).child(dot))
        .child(parts::hairline(t.border))
        .child(choice("model", "Model", model, model_ink, crate::pickers::Kind::Model))
        .child(parts::hairline(t.border))
        .child(choice("effort", "Effort", if effort.is_empty() { "default".into() } else { effort }, t.text, crate::pickers::Kind::Effort))
        .child(parts::hairline(t.border))
}

/// The newest failure among the live notices, on one line. The phone draws no toasts, so this is where
/// their failures show; they expire and replace each other as the desktop's do, and a tap dismisses.
fn failure_line(s: &State, t: &Tokens) -> Option<El> {
    // Notices are levelled by their wording, which reads an unconfirmed delivery as plain information.
    let failed = |x: &&Toast| x.level == Level::Error
        || x.text.starts_with("Delivery unknown:") || x.text.starts_with("Couldn't confirm");
    let toast = s.alerts.toasts.iter().filter(failed).max_by(|a, b| a.born.total_cmp(&b.born))?;
    let level = if toast.level == Level::Error { Level::Error } else { Level::Warning };
    let id = toast.id;
    let ink = level.color(t);
    let line = style::meta(500.0);
    let glyphs = if level == Level::Error { glyph(&ic::X, 18.0, ink) } else { glyph(&ic::WARNING, 18.0, ink) };
    Some(row().key("failure").w_full().min_h(TARGET).pl(style::EDGE).pr(style::RIGHT).py(12.0).center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border).press_fill(t.panel)
        .role("status").label(toast.text.clone()).preserve_focus_on_press(true)
        .child(text(toast.text.clone()).font(line).color(ink).wrap().max_lines(3).grow(1.0).shrink().min_w(0.0))
        .child(el().absolute(LEAD - 9.0, 12.0 + (line.line_height - 18.0) / 2.0).child(glyphs))
        .on_press(move |s: &mut State| s.alerts.dismiss(id)))
}

/// A request's sheet: the composer surface's material, its text on the text edge.
fn sheet(key: String, t: &Tokens) -> El {
    col().key(key).w_full().pt(16.0).pb(16.0).pl(style::EDGE).pr(style::RIGHT).corners([style::SHEET, style::SHEET, 0.0, 0.0])
        .fill(t.panel).border_sides([1.0, 0.0, 0.0, 0.0], t.border)
}

fn approval_card(a: &Approval, t: &Tokens, w: f32, h: f32) -> El {
    let title = a.title.clone().unwrap_or_else(|| format!("Allow {}?", a.tool));
    let (a1, a2, a3) = (a.clone(), a.clone(), a.clone());
    // Deny and Allow once are an equal pair; the wider grant sits below them, quieter, with its scope.
    let buttons = row().w_full().gap(8.0)
        .child(style::button(&format!("deny-{}", a.id), "Deny", Kind::Outlined, t, t.panel).grow(1.0).flex_basis(0.0)
            .on_press(move |s: &mut State| {
                // The composer's text is "what to do instead": Deny sends it as the note.
                let note = std::mem::take(&mut s.draft.text);
                crate::phone_device::outcome(crate::phone_device::Outcome::Warning);
                if note.trim().is_empty() { app::reply_approval(s, &a3, "deny", None); } else { s.draft.clear(); app::reply_approval_note(s, &a3, &note); }
            }))
        .child(style::button(&format!("allow-{}", a.id), "Allow once", Kind::Filled, t, t.panel).grow(1.0).flex_basis(0.0)
            .on_press(move |s: &mut State| {
                crate::phone_device::outcome(crate::phone_device::Outcome::Success);
                app::reply_approval(s, &a1, "allow", None);
            }));
    let head = style::heading();
    let mut card = sheet(format!("approval-{}", a.id), t)
        .child(text(title).font(head).color(t.text).truncate())
        .child(el().absolute(LEAD - 6.0, 16.0 + (head.line_height - 12.0) / 2.0).child(parts::diamond(t, 12.0)));
    // The summary (Core's reason, or the files a patch touches) stays apart from the arguments themselves.
    let files = if a.tool == "patch" { phone::approval_literal(a) } else { String::new() };
    let count = files.lines().count();
    let listed = (count > 1).then(|| {
        let mut lines = vec![format!("Changes {count} files")];
        lines.extend(files.lines().take(3).map(str::to_owned));
        if count > 3 { lines.push(format!("+{} more", count - 3)); }
        lines.join("\n")
    });
    if let Some(summary) = phone::approval_reason(a).or(listed) {
        card = card.child(text(summary).font(style::meta(400.0)).color(t.secondary).wrap_anywhere().w_full().pt(8.0).key("summary"));
    }
    let arguments = phone::approval_arguments(a);
    let mut middle = col().w_full().pt(12.0).pb(12.0).gap(6.0);
    if !arguments.is_empty() {
        let mono = style::mono();
        // The sheet's padding; the well reaches 12 past it and pads 12.
        let cols = ((w - style::EDGE - style::RIGHT) / (mono.size * 0.62)).max(8.0) as usize;
        // The whole sheet stays within 70 % of the screen; a longer command scrolls in its well.
        let lines = (((h * 0.7 - 280.0) / mono.line_height) as usize).clamp(3, 6);
        let (_, hidden) = phone::clip_lines(&arguments, cols, lines);
        middle = middle.child(col().key("arguments").ml(-12.0).px(12.0).py(8.0).radius(12.0).fill(t.canvas)
            .child(col().key(format!("arguments-{}", a.id)).w_full().max_h(mono.line_height * lines as f32).scroll(ScrollSpec::default())
                .child(text(arguments).font(mono).color(t.text).wrap_anywhere().selectable(true).w_full())));
        if hidden > 0 { middle = middle.child(text(format!("{} · scroll to read", more_lines(hidden))).font(style::meta(400.0)).color(t.secondary).key("clipped")); }
    }
    card = card.child(middle).child(buttons);
    if a.grantable {
        card = card.child(col().w_full().pt(8.0).gap(8.0)
            .child(style::button(&format!("grant-{}", a.id), "Allow for session", Kind::Quiet, t, t.panel).w_full()
                .on_press(move |s: &mut State| {
                    crate::phone_device::outcome(crate::phone_device::Outcome::Success);
                    app::reply_approval(s, &a2, "allow", Some("session"));
                }))
            .child(text("Matching calls in this session only").font(style::meta(400.0)).color(t.muted).wrap().key("note")));
    }
    card
}

fn question_card(s: &State, q: &Question, viewed: &str, k: &Kit, t: &Tokens) -> El {
    let look = crate::ask_ui::Look { body: s_body(), med: s_label(), note: s_note(), mono: sz(MONO, 14.0), row_h: TARGET, phone: true };
    crate::ask_ui::card(s, q, viewed, k, t, &look)
}

fn send_choice(t: &Tokens) -> El {
    col().key("send-choice").w_full().gap(8.0).pt(16.0).pb(16.0).pl(style::EDGE).pr(style::RIGHT)
        .corners([style::SHEET, style::SHEET, 0.0, 0.0]).fill(t.panel).border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(text("The agent is working. Send this message:").font(style::meta(400.0)).color(t.secondary).wrap())
        .child(row().w_full().gap(8.0)
            .child(style::button("queue", "Queue", Kind::Outlined, t, t.panel).grow(1.0).on_press(|s: &mut State, tx: &mut Tx| { s.phone.send_choice = false; crate::compose::send(s, "queue", tx); }))
            .child(style::button("interrupt", "Interrupt and send", Kind::Filled, t, t.panel).grow(1.0).on_press(|s: &mut State, tx: &mut Tx| { s.phone.send_choice = false; crate::compose::send(s, "interrupt", tx); })))
        .child(style::button("cancel", "Cancel", Kind::Quiet, t, t.panel).w_full().on_press(|s: &mut State| s.phone.send_choice = false))
}

/// A rough advance-width estimate, used only to decide whether a full composer label fits.
fn text_width_guess(text: &str, size: f32) -> f32 { text.chars().count() as f32 * size * 0.56 }

#[allow(clippy::too_many_arguments)]
fn composer(s: &State, id: Option<&str>, t: &Tokens, dark: bool, w: f32, home: f32, quiet: bool, strip: Option<El>) -> El {
    let m = &s.model;
    let ses = id.and_then(|id| m.sessions.get(id));
    let busy = id.is_some_and(|id| m.busy(id));
    let empty = s.draft.text.trim().is_empty();
    let asking = id.is_some_and(|id| m.approvals.values().any(|a| a.session_id == id));
    let question_action = crate::commands::question_locked(s);
    let hint = if ses.is_none() { "Message to start a new session" } else if asking { "Or tell it what to do instead…" }
        else if question_action { "Add more details here" } else if busy { "Steer or queue…" } else { "Message" };
    // Return inserts a newline: no key handler sends, only the Send button.
    let hint = if empty && crate::compose::dictation_listening(s) { "" } else { hint };
    let display_draft = crate::compose::dictation_display(s);
    let area = TextArea::new(&display_draft).plain().placeholder(hint).auto_grow(1, 6).stick_bottom(true).label("Message")
        .on_edit(|s: &mut State| &mut s.draft)
        .on_key_preview(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| crate::compose::image_delete_key(s, ev))
        .on_change(|s: &mut State, _| { s.slash_idx = 0; crate::compose::reconcile_images(s); })
        .on_input_paste(crate::compose::on_paste);
    let mut field = composer_kit(dark).clone();
    let type_ = scaled(TextStyle::new(17.0, 400.0).lh(24.0));
    field.metrics.text_area = Some(rune_kit::TextAreaMetrics { style: type_, padding: 0.0 });
    let area = area.build(&field).key("composer").w_full();

    // The pills are words on the surface: full names when the row has room, the phone's short forms when not.
    let (agent, model_ref, effort) = crate::pickers::current(s);
    let resume = crate::ui::offers_continue(s, id);
    // Continue sits beside Send, so the pills close up to make its room.
    let pad = if resume { 6.0 } else { 10.0 };
    let pick = |kind: crate::pickers::Kind, label: &str, body: El, lead: f32| {
        let open = s.picker.as_ref().is_some_and(|p| p.kind == kind);
        let mut hit = row().h(TARGET).min_w(TARGET).pl(lead).pr(pad).center_y().radius(22.0).role("button").label(label.to_owned())
            .press_fill(t.row_selected);
        if open { hit = hit.fill(t.row_selected); }
        if kind == crate::pickers::Kind::Model { hit = hit.shrink().min_w(0.0); }
        hit.child(body)
            .on_press(move |s: &mut State, tx: &mut Tx| crate::pickers::open(s, kind, tx))
    };
    let small = style::meta(500.0);
    let model_name = if model_ref.is_empty() { "Choose model".to_owned() } else { s.model_name(&model_ref) };
    let provider = s.catalog.get(&model_ref).map(|c| c.provider.clone())
        .unwrap_or_else(|| model_ref.split('/').next().unwrap_or_default().to_owned());
    let full_agent = rows::capitalise(&agent);
    let short_agent = phone::agent_label(&agent);
    let full_effort = if effort.is_empty() { "default".to_owned() } else { effort.clone() };
    let short_effort = phone::effort_short(&effort);
    let k = crate::phone_device::text_scale();
    let chip_w = |label: &str| text_width_guess(label, 15.0 * k) * 0.9 + 2.0 * pad;
    let dot = 15.0;
    let room = (w - 36.0 - style::RIGHT - TARGET).max(0.0);
    let need_model = (chip_w(&model_name) + 36.0).min(170.0);
    // The desktop's context meter, where it fits beside a whole model name.
    let usage = id.and_then(|id| s.context.get(id).filter(|c| c.0 > 0).map(|&(used, window)|
        crate::composer_usage::meter_label(used, window, s.context_exact.get(id).copied().unwrap_or(true))));
    // Continue takes the meter's place, and unlike the meter is never dropped for room.
    let resume_w = if resume { (text_width_guess("Continue", 15.0 * k) + 8.0).max(TARGET) } else { 0.0 };
    let usage_w = if resume { resume_w } else { usage.as_ref().map_or(0.0, |label| chip_w(label)) };
    let chips = |agent: &str, effort: &str| dot + chip_w(agent) + chip_w(effort);
    // Effort is always abbreviated, so it never changes with the meter.
    // Only the model gives way; the agent is cut to its short form on the narrowest phones alone.
    let narrow = w < 360.0;
    let forms = [(full_agent.as_str(), short_effort.as_str()), (if narrow { short_agent.as_str() } else { full_agent.as_str() }, short_effort.as_str())];
    let fits = |extra: f32| forms.iter().copied().find(|(a, e)| chips(a, e) + need_model + extra <= room);
    let with_meter = (resume || usage.is_some()).then(|| fits(usage_w)).flatten();
    let meter_fits = with_meter.is_some();
    let (agent_name, effort_name) = with_meter.or_else(|| fits(0.0)).unwrap_or(forms[1]);
    let (agent_name, effort_name) = (agent_name.to_owned(), effort_name.to_owned());
    let agent_body = row().shrink().min_w(0.0).gap(6.0).center_y()
        .child(el().size(9.0, 9.0).radius(4.5).fill(agent_color(t, &agent)))
        .child(text(agent_name.clone()).font(small).color(t.secondary).truncate().shrink().min_w(0.0));
    let agent_pill = pick(crate::pickers::Kind::Agent, &format!("Agent: {full_agent}"), agent_body, 12.0).key("agent");
    // The phone drops the provider name (the mark still carries it) so the model label has room.
    let mut model_body = row().shrink().min_w(0.0).gap(6.0).center_y();
    if !provider.is_empty() { model_body = model_body.child(icon(crate::icons::provider_mark(&crate::accounts::base(s, &provider)), 16.0).color(t.secondary).key("model-logo")); }
    model_body = model_body.child(text(model_name.clone()).font(small)
        .color(if model_ref.is_empty() { t.accent } else { t.secondary }).truncate_middle().shrink().min_w(0.0));
    let model_pill = pick(crate::pickers::Kind::Model, &format!("Model: {model_name}"), model_body, pad).key("model").min_w(0.0);
    let effort_pill = pick(crate::pickers::Kind::Effort, &format!("Reasoning effort: {full_effort}"),
        text(effort_name.clone()).font(small).color(t.secondary).truncate().shrink().min_w(0.0), pad).key("effort");

    let meter = usage.filter(|_| meter_fits).map(|label| row().key("composer-meter").h(TARGET).px(pad).center_y().role("button").label(label.clone())
        .child(text(label).font(style::time()).color(t.muted).key("usage")));

    // Send and Stop are the same circle in the same place: filled when it acts, flat when it cannot.
    let circle = |fill: rune::Color, mark: El| el().size(TARGET, TARGET).radius(22.0).center().fill(fill).child(mark);
    let send = if question_action {
        // The sheet holds the answer button; this one sends what was typed beside the choice.
        let can = crate::compose::has_send_content(s) && crate::compose::can_send(s);
        circle(if can { t.text } else { t.row_selected }, glyph(&ic::ARROW_UP, 20.0, if can { t.canvas } else { t.muted }))
            .key("send-text").role("button").label(crate::ask::composer_action(s)).disabled(!can).press_scale(0.98)
            .on_press(app::send_prompt)
    } else if busy && !crate::compose::has_send_content(s) {
        circle(t.text, el().size(13.0, 13.0).radius(3.0).fill(t.canvas)).key("stop").role("button").label("Interrupt").press_scale(0.98)
            .on_press(|s: &mut State| app::interrupt(s))
    } else {
        let can = crate::compose::has_send_content(s) && !s.sending && s.send_after_dictation.is_none();
        let b = circle(if can { t.text } else { t.row_selected }, glyph(&ic::ARROW_UP, 20.0, if can { t.canvas } else { t.muted }))
            .key("send").role("button").label("Send message").disabled(!can).press_scale(0.98)
            .on_press(app::send_prompt);
        // A long press while the agent works offers Queue / Interrupt and send.
        if busy && can { b.on_secondary_press(|s: &mut State, _, _| s.phone.send_choice = true) } else { b }
    };
    let draft = |line: El| {
        let mut inner = col().w_full().pl(style::EDGE).pr(style::RIGHT);
        if let Some(field) = crate::compose::dictation_field(s, t) { inner = inner.child(field); }
        if let Some(a) = crate::compose::attachments(s, t) { inner = inner.child(a.key("attachments")); }
        inner.child(line)
    };
    let line = col().grow(1.0).shrink().min_w(0.0).min_h(TARGET).justify_center().py(10.0).child(area);
    if quiet {
        let mut card = col().w_full().pb(home).fill(t.canvas);
        if let Some(bar) = strip { card = card.child(bar); }
        return card.child(draft(row().w_full().min_h(62.0).pb(if home > 0.0 { 0.0 } else { 8.0 }).gap(8.0).center_y().child(line).child(send)));
    }
    let mut controls = row().w_full().min_h(48.0).pl(36.0).pr(style::RIGHT).center_y();
    // A new session's choices are the rows above the composer.
    if id.is_some() { controls = controls.child(agent_pill).child(model_pill).child(effort_pill); }
    let meter = if resume {
        Some(el().key("continue").h(TARGET).min_w(TARGET).pr(8.0).center().role("button").label("Continue")
            .child(text("Continue").font(style::meta(700.0)).color(t.text))
            .on_press(|s: &mut State, tx: &mut Tx| crate::commands::run(s, "session.continue", tx)))
    } else { meter };
    let mut controls = if resume { controls.child(el().grow(1.0)) } else { controls };
    if let Some(meter) = meter { controls = controls.child(meter); }
    let controls = if resume { controls } else { controls.child(el().grow(1.0)) }.child(send);
    // One surface to the screen's bottom edge: the needs-you strip, the draft and the controls.
    let mut card = col().w_full().pt(8.0).pb(8.0 + home).corners([style::SHEET, style::SHEET, 0.0, 0.0]).fill(t.panel);
    if !dark { card = card.border_sides([1.0, 0.0, 0.0, 0.0], t.border); }
    if let Some(bar) = strip { card = card.child(bar); }
    card.child(draft(line.w_full())).child(controls)
}

// ------------------------------------------------------------------------------------------------ Files

fn header_bar(title: String, sub: Option<String>, back_label: &str, action: Option<El>, under: bool, top: f32, t: &Tokens) -> El {
    let back = parts::icon_target(&ic::CHEVRON_LEFT, back_label, 26.0, t).key("back")
        .on_press(|s: &mut State, tx: &mut Tx| { s.phone.under.files = false; phone::pop(s, tx) });
    let sub = sub.map(|sub| text(sub).font(style::small(400.0)).color(t.muted).truncate());
    parts::compact_bar(t, top, Some(back), Some(title), sub, action.into_iter().collect(), under).key("files-header")
        .on_press(|s: &mut State, tx: &mut Tx| phone::scroll_to_top(s, tx))
}

fn files_page(s: &State, k: &Kit, t: &Tokens, top: f32, bottom: f32, dir: &str, path: Option<&str>) -> El {
    let f = &s.phone.files;
    let Some(sid) = s.model.selected().map(str::to_owned) else { return col() };
    if let Some(path) = path { return file_viewer(s, &sid, path, t, top, bottom); }
    let changed: Vec<phone::Touched> = s.model.view.as_ref().filter(|v| v.session_id == sid).zip(s.model.sessions.get(&sid))
        .map(|(v, x)| phone::touched_files(&v.messages, &x.directory)).unwrap_or_default()
        .into_iter().filter(|x| !x.outside && x.kind != phone::Touch::Deleted).collect();
    let marked = |path: &str| changed.iter().any(|c| c.path == path || c.path.starts_with(&format!("{path}/")));
    let q = f.query.text.trim().to_owned();
    let row_for = |name: String, path: String, dir: bool, sub: Option<String>| {
        let mark = marked(&path);
        let p = path.clone();
        let mut label = row().w_full().gap(7.0).center_y()
            .child(text(name).font(style::list(400.0)).color(t.text).truncate_middle().shrink().min_w(0.0));
        if mark { label = label.child(el().key("dot").size(6.0, 6.0).radius(3.0).fill(t.accent)); }
        let mut words = col().grow(1.0).shrink().min_w(0.0).child(label);
        if let Some(sub) = sub { words = words.child(text(sub).font(style::meta(400.0)).color(t.muted).truncate_middle()); }
        let mut r = row().key(format!("{}{path}", if dir { "d:" } else { "f:" })).w_full().min_h(56.0).pl(style::EDGE).pr(style::RIGHT).py(6.0).gap(12.0).center_y().role("button")
            .label(format!("{path}{}{}", if dir { ", folder" } else { "" }, if mark { ", changed in this session" } else { "" }))
            .press_fill(t.hover)
            .child(words)
            .child(el().absolute(LEAD - 10.0, 18.0).child(glyph(if dir { &ic::FILES } else { &ic::READ }, 20.0, t.secondary)));
        if dir { r = r.child(glyph(&ic::CHEVRON_RIGHT, 18.0, t.muted)); }
        r.on_press(move |s: &mut State, tx: &mut Tx| phone::push(s, tx, |s, _| {
            s.phone.under.files = false;
            if dir { s.phone.files.dir = p.clone(); s.phone.files.query.clear(); phone::load_dir(s, p.clone()); } else { phone::open_file(s, p.clone()); }
        }))
    };
    // Plain rows on the page, hairlines from the text edge.
    let group = |rows: Vec<El>| {
        let mut list = col().key("files-card").w_full();
        for (i, r) in rows.into_iter().enumerate() {
            if i > 0 { list = list.child(col().key(format!("divider-{i}")).w_full().child(parts::hairline(t.border))); }
            list = list.child(r);
        }
        list
    };
    let note = |words: String, color: rune::Color, key: &'static str| text(words).font(style::meta(400.0)).color(color).wrap().pl(style::EDGE).pr(style::RIGHT).pt(16.0).key(key);
    let mut list = col().w_full().pt(4.0).pb(bottom + 16.0);
    if q.is_empty() {
        match f.listing.get(&(sid.clone(), dir.to_owned())) {
            None => list = list.child(note("Loading…".into(), t.muted, "loading")),
            Some(Err(e)) => list = list.child(note(e.clone(), t.error, "error")),
            Some(Ok(entries)) if entries.is_empty() => list = list.child(note("This folder is empty.".into(), t.muted, "empty")),
            Some(Ok(entries)) => list = list.child(group(entries.iter().map(|e| row_for(e.name.clone(), phone::join(dir, &e.name), e.dir, None)).collect())),
        }
    } else {
        match f.found.get(&(sid.clone(), q.clone())) {
            None => list = list.child(note("Searching…".into(), t.muted, "loading")),
            Some(Err(e)) => list = list.child(note(e.clone(), t.error, "error")),
            Some(Ok(paths)) if paths.is_empty() => list = list.child(note("No files match.".into(), t.muted, "empty")),
            Some(Ok(paths)) => list = list.child(group(paths.iter().map(|p| {
                let name = p.rsplit('/').next().unwrap_or(p).to_owned();
                let parent = phone::parent_of(p);
                row_for(name, p.clone(), false, (!parent.is_empty()).then_some(parent))
            }).collect())),
        }
    }
    let search = row().key("files-search").w_full().min_h(52.0).pl(style::EDGE).pr(style::RIGHT).center_y()
        .child(TextInput::new(&f.query).plain().placeholder("Find a file by path").label("Find a file").text_style(style::body(400.0))
            .on_edit(|s: &mut State| &mut s.phone.files.query).on_change(|s: &mut State, _| phone::search_files(s))
            .build(k).key("files-search-input").grow(1.0).shrink().min_w(0.0))
        .child(el().absolute(LEAD - 10.0, 16.0).child(glyph(&ic::SEARCH, 20.0, t.muted)))
        .child(el().pin(Some(style::EDGE), None, Some(style::RIGHT), Some(0.0)).h(1.5).fill(t.border_strong));
    let (title, sub) = if dir.is_empty() { ("Files".to_owned(), Some("Changed files are marked with a dot".to_owned())) } else { (dir.to_owned(), Some("Files".to_owned())) };
    col().key("files").w_full().h_full().fill(style::page(t, dark_of(t)))
        .child(header_bar(title, sub, if dir.is_empty() { "Back to session" } else { "Up one folder" }, None, s.phone.under.files, top, t))
        .child(search)
        .child(col().key(format!("files-list-{dir}")).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default())
            .on_scroll_offset_state({
                let key = format!("files-list-{dir}");
                move |s: &mut State, pos, tx: &mut Tx| { phone::page_scrolled(s, key.clone(), pos.offset[1]); files_under(s, pos, tx) }
            })
            .child(list))
}

fn files_under(s: &mut State, pos: rune::ScrollPos, tx: &mut Tx) {
    let under = pos.offset[1] > 1.0;
    if s.phone.under.files != under { s.phone.under.files = under } else { tx.live_only() }
}

fn file_viewer(s: &State, sid: &str, path: &str, t: &Tokens, top: f32, bottom: f32) -> El {
    let f = &s.phone.files;
    let content = f.content.get(&(sid.to_owned(), path.to_owned()));
    let share = match content {
        Some(Ok(text_)) => {
            let (p, c) = (path.to_owned(), text_.clone());
            Some(el().key("share").h(TARGET).px(12.0).center().radius(BUTTON_RADIUS).role("button").label("Share").press_fill(style::inset(t, dark_of(t)))
                .child(text("Share").font(style::meta(700.0)).color(t.accent)).on_press(move |s: &mut State, tx: &mut Tx| phone::share_file(s, tx, &p, &c)))
        }
        _ => None,
    };
    let mut body = col().w_full().pl(style::EDGE - 12.0).pr(style::RIGHT).pt(12.0).pb(bottom + 24.0).gap(10.0);
    match content {
        None => body = body.child(text("Loading…").font(s_note()).color(t.muted).key("loading")),
        Some(Err(e)) => body = body.child(text(e.clone()).font(s_secondary()).color(t.error).wrap().key("error")),
        Some(Ok(c)) if c.is_empty() => body = body.child(text("This file is empty.").font(s_note()).color(t.muted).key("empty")),
        Some(Ok(c)) => {
            let lines: Vec<&str> = c.lines().collect();
            let shown = (f.pages.max(1) * phone::VIEW_PAGE_LINES).min(lines.len());
            body = body.child(col().key("code").w_full().radius(14.0).fill(t.panel).px(12.0).py(12.0)
                .child(text(lines[..shown].join("\n")).font(MONO).color(t.text).selectable(true).key("text")));
            if shown < lines.len() {
                body = body.child(style::button("more", &format!("Show more ({} lines left)", lines.len() - shown), Kind::Outlined, t, t.canvas)
                    .min_h(TARGET).label("Show more").on_press(|s: &mut State| s.phone.files.pages += 1));
            }
        }
    }
    col().key("file-viewer").w_full().h_full().fill(style::page(t, dark_of(t)))
        .child(header_bar(path.to_owned(), None, "Back to Files", share, s.phone.under.files, top, t))
        .child(col().key("file-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).on_scroll_offset_state(files_under).child(body))
}

#[cfg(test)]
#[path = "phone_feel_tests.rs"]
mod phone_feel_tests;

#[cfg(test)]
mod phone_popup_overlay_tests {
    use super::*;
    use serde_json::json;

    fn runtime(reduced: bool) -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.system_reduced_motion.set(reduced);
        state.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
            "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": "idle", "model": "x/m", "agent": "build"}],
            "running": [], "approvals": [], "questions": []
        }));
        state.model.select(Some("s".into()));
        state.phone.page = Page::Conversation;
        let messages: Vec<_> = (0..30).map(|i| json!({"id": format!("m{i}"), "seq": i + 1, "role": if i % 2 == 0 { "user" } else { "assistant" },
            "created": i as f64, "parts": [{"type": "text", "text": format!("message number {i}")}]})).collect();
        state.model.apply_history("s", &json!({"messages": messages, "turns": []}));
        for (r, n) in [("x/m", "Model M"), ("x/mini", "Model Mini"), ("y/other", "Other")] {
            state.catalog_order.push(r.to_owned());
            state.catalog.insert(r.to_owned(), crate::app::CatalogModel {
                name: n.to_owned(), provider: r.split('/').next().unwrap().to_owned(), context: 1000, efforts: vec![], zmx: false,
                input_cost: None, output_cost: None, cache_read_cost: None, tiers: vec![],
            });
        }
        let mut rt = rune::Runtime::new(state, |s, cx| view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.5);
        rt
    }

    fn info(rt: &rune::Runtime<State>, key: &str) -> rune::ElementInfo {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("{key} missing"))
    }

    fn timeline(rt: &rune::Runtime<State>) -> ([f32; 4], [f32; 2]) {
        let e = info(rt, "timeline");
        (e.rect, e.scrolled)
    }

    /// Steps the clock through the slide and checks no popup part is visible below the composer's top.
    fn assert_clean(rt: &mut rune::Runtime<State>, keys: &[&str], label: &str) {
        for step in 0..10 {
            let top = info(rt, "composer-card").rect[1];
            for e in rt.elements() {
                // The picker is a modal sheet over the composer; the other popups stay above it.
                if e.key.as_deref().is_some_and(|k| k != "picker" && keys.contains(&k)) || e.path.contains("composer-anchor") {
                    let v = e.visible;
                    assert!(v[3] <= 0.0 || v[1] + v[3] <= top + 0.5, "{label} frame {step}: {:?} visible {v:?} below composer top {top}", e.key);
                }
            }
            rt.frame(0.016);
        }
    }

    fn check(open: impl Fn(&mut State, &mut rune::Tx), shrink: impl Fn(&mut State), close: impl Fn(&mut State), keys: &[&str], label: &str) {
        for reduced in [false, true] {
            let mut rt = runtime(reduced);
            let before = timeline(&rt);
            rt.update(|s, tx| { open(s, tx); tx.animated(); });
            rt.frame(0.0);
            assert_eq!(timeline(&rt), before, "{label}: opening moved the timeline");
            assert_clean(&mut rt, keys, label);
            rt.frame(0.5);
            let shown = info(&rt, keys[0]);
            let below = if keys[0] == "picker" { 844.0 } else { info(&rt, "composer-card").rect[1] };
            assert!(shown.visible[3] > 20.0 && shown.rect[1] + shown.rect[3] <= below + 0.5, "{label}: popup not shown where it belongs: {:?}", shown.rect);
            assert_eq!(timeline(&rt), before, "{label}: the settled popup moved the timeline");
            rt.update(|s, _| shrink(s));
            rt.frame(0.0);
            assert_eq!(timeline(&rt), before, "{label}: filtering moved the timeline");
            assert_clean(&mut rt, keys, label);
            assert_eq!(timeline(&rt), before, "{label}: a shorter list moved the timeline");
            rt.update(|s, _| close(s));
            rt.frame(0.0);
            rt.frame(0.5);
            assert_eq!(timeline(&rt), before, "{label}: closing moved the timeline");
        }
    }

    #[test]
    fn phone_compaction_rows_show_running_stopping_and_stopped_without_buttons() {
        let mut rt = runtime(false);
        let texts = |rt: &rune::Runtime<State>| rt.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>();
        let keys = |rt: &rune::Runtime<State>| rt.elements().into_iter().filter_map(|e| e.key).collect::<Vec<_>>();
        rt.update(|s, _| {
            let ses = s.model.sessions.get_mut("s").unwrap();
            ses.handoff = Some(crate::model::Handoff { id: "hnd_1".into(), reason: "user".into(), stopping: false, started_at: 12.0 });
            ses.handing_off = true;
            s.model.bump();
        });
        rt.frame(0.0);
        assert!(texts(&rt).iter().any(|t| t == "Compacting · a new session opens soon"), "{:?}", texts(&rt));
        assert!(!keys(&rt).iter().any(|k| k.starts_with("handoff-stop") || k.starts_with("handoff-remove")));
        rt.update(|s, _| {
            s.model.sessions.get_mut("s").unwrap().mark_handoff_stopping("hnd_1", true);
            s.model.bump();
        });
        rt.frame(0.0);
        assert!(texts(&rt).iter().any(|t| t == "Stopping…"), "{:?}", texts(&rt));
        assert!(!keys(&rt).iter().any(|k| k.starts_with("handoff-stop") || k.starts_with("handoff-remove")));
        rt.update(|s, _| {
            let ses = s.model.sessions.get_mut("s").unwrap();
            ses.handoff_stopped("hnd_1", 12.0, 13.0);
            s.model.bump();
        });
        rt.frame(0.0);
        assert!(texts(&rt).iter().any(|t| t == "Compaction stopped"), "{:?}", texts(&rt));
        assert!(!keys(&rt).iter().any(|k| k.starts_with("handoff-stop") || k.starts_with("handoff-remove")));
        assert!(!texts(&rt).iter().any(|t| t == "Stop" || t == "Remove"), "{:?}", texts(&rt));
    }

    #[test]
    fn phone_slash_popup_is_an_overlay() {
        check(|s, _| s.draft = rune::TextEdit::new("/"), |s| s.draft = rune::TextEdit::new("/mo"),
            |s| s.draft = rune::TextEdit::new(""), &["slash"], "slash");
    }

    #[test]
    fn phone_model_picker_is_an_overlay() {
        check(|s, tx| crate::pickers::open(s, crate::pickers::Kind::Model, tx),
            |s| s.picker.as_mut().unwrap().query = rune::TextEdit::new("mini"), |s| s.picker = None, &["picker"], "picker");
    }

    #[test]
    fn phone_slash_popup_appears_without_sliding() {
        let mut rt = runtime(false);
        rt.update(|s, tx| { s.draft = rune::TextEdit::new("/"); tx.animated(); });
        rt.frame(0.0);
        let list = |rt: &rune::Runtime<State>| {
            rt.elements().into_iter().find(|e| e.path.ends_with("/slash/#0")).expect("slash list")
        };
        let first = list(&rt).rect[1];
        let top = info(&rt, "composer-card").rect[1];
        for _ in 0..10 { rt.frame(0.016); }
        let l = list(&rt);
        assert!((l.rect[1] - first).abs() < 0.5, "the slash popup animated: first {first}, settled {:?}", l.rect);
        assert!(l.visible[1] + l.visible[3] <= top + 0.5, "the popup does not land inside the composer edge: {:?}", l.visible);
    }
}

#[cfg(test)]
#[path = "phone_checks.rs"]
pub(crate) mod phone_checks;

#[cfg(test)]
#[path = "phone_sheet_tests.rs"]
mod phone_sheet_tests;

#[cfg(test)]
mod phone_motion_tests {
    use super::*;
    use rune::TouchPhase;
    use serde_json::json;

    fn runtime(reduced: bool, page: Page) -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.system_reduced_motion.set(reduced);
        let sessions: Vec<_> = (0..14).map(|i| json!({"id": format!("s{i}"), "project_id": "p", "title": format!("Session {i}"), "status": "idle", "model": "x/m", "agent": "build"})).collect();
        state.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
            "sessions": sessions, "running": [], "approvals": [], "questions": []
        }));
        state.project = Some("p".into());
        state.model.select(Some("s0".into()));
        state.model.apply_history("s0", &json!({"messages": [{"id": "m", "seq": 1, "role": "user", "created": 1.0, "parts": [{"type": "text", "text": "hello"}]}], "turns": []}));
        state.phone.page = page;
        let mut rt = rune::Runtime::new(state, |s, cx| view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
        rt.set_system_reduced_motion(reduced);
        rt.frame(0.0);
        rt.frame(1.0);
        rt
    }

    fn has(rt: &rune::Runtime<State>, key: &str) -> bool { rt.elements().iter().any(|e| e.key.as_deref() == Some(key)) }

    /// Steps 60 Hz frames until nothing animates; the number of frames that took, at most one second's.
    fn settle(rt: &mut rune::Runtime<State>, what: &str) -> usize {
        for n in 0..60 {
            rt.frame(1.0 / 60.0);
            if !rt.animating() { return n; }
        }
        panic!("{what} never settled");
    }

    #[test]
    fn an_idle_sessions_page_asks_for_no_frames() {
        let mut rt = runtime(false, Page::Sessions);
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        assert!(!rt.animating(), "something animates on an idle page");
        assert_eq!(rt.next_wake(), None, "an idle page asked to be woken");
    }

    /// A real finger, not a wheel: the list under it must move and collapse the title.
    #[test]
    fn the_header_collapse_settles() {
        for reduced in [false, true] {
            let mut rt = runtime(reduced, Page::Sessions);
            assert!(!has(&rt, "compact-title"));
            let mut clock = rt.clock();
            rt.touch(1, TouchPhase::Started, 200.0, 600.0, clock);
            for i in 1..=10 {
                clock += 1.0 / 60.0;
                rt.touch(1, TouchPhase::Moved, 200.0, 600.0 - 30.0 * i as f32, clock);
                rt.frame(1.0 / 60.0);
            }
            rt.touch(1, TouchPhase::Ended, 200.0, 300.0, clock);
            // Scroll momentum runs out first.
            for _ in 0..600 { rt.frame(1.0 / 60.0); }
            assert!(has(&rt, "compact-title"), "reduced={reduced}: the title did not collapse");
            assert!(!rt.animating(), "reduced={reduced}: the collapsed header keeps animating");
        }
    }

    #[test]
    fn a_finger_scrolls_the_timeline() {
        let mut rt = runtime(false, Page::Conversation);
        rt.update(|s, _| {
            let messages: Vec<_> = (0..30).map(|i| json!({"id": format!("m{i}"), "seq": i + 1, "role": if i % 2 == 0 { "user" } else { "assistant" },
                "created": i as f64, "parts": [{"type": "text", "text": format!("message number {i}")}]})).collect();
            s.model.apply_history("s0", &json!({"messages": messages, "turns": []}));
        });
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        let line = |rt: &rune::Runtime<State>| rt.elements().into_iter().find(|e| e.text.as_deref() == Some("message number 28")).expect("row").rect[1];
        let before = line(&rt);
        let mut clock = rt.clock();
        rt.touch(1, TouchPhase::Started, 200.0, 300.0, clock);
        for i in 1..=10 {
            clock += 1.0 / 60.0;
            rt.touch(1, TouchPhase::Moved, 200.0, 300.0 + 20.0 * i as f32, clock);
            rt.frame(1.0 / 60.0);
        }
        rt.touch(1, TouchPhase::Ended, 200.0, 500.0, clock);
        assert!(line(&rt) > before + 100.0, "the timeline did not follow the finger: {before} {}", line(&rt));
    }

    #[test]
    fn press_feedback_shrinks_and_settles_but_never_shrinks_under_reduced_motion() {
        for reduced in [false, true] {
            let mut rt = runtime(reduced, Page::Sessions);
            let chip = |rt: &rune::Runtime<State>| rt.elements().into_iter().find(|e| e.key.as_deref() == Some("project")).expect("project");
            let r = chip(&rt).rect;
            let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
            rt.touch(1, TouchPhase::Started, x, y, rt.clock());
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            assert_eq!(chip(&rt).scale < 1.0, !reduced, "held, reduced={reduced}");
            rt.touch(1, TouchPhase::Cancelled, x, y, rt.clock());
            settle(&mut rt, "the released press");
            assert_eq!(chip(&rt).scale, 1.0);
        }
    }

    #[test]
    fn an_approval_card_arrives_and_leaves_then_rests() {
        for reduced in [false, true] {
            let mut rt = runtime(reduced, Page::Conversation);
            let card = |rt: &rune::Runtime<State>| rt.elements().into_iter().find(|e| e.key.as_deref() == Some("approval-a"));
            rt.update(|s, tx| {
                s.model.approvals.insert("a".into(), Approval { id: "a".into(), session_id: "s0".into(), tool: "bash".into(), call_id: "c".into(), title: None, reason: None, args: json!({"command": "ls"}), grantable: true });
                s.model.bump();
                tx.animated();
            });
            rt.frame(1.0 / 60.0);
            let arriving = card(&rt).expect("card");
            assert!(arriving.opacity < 1.0, "arrival opacity {}, reduced={reduced}", arriving.opacity);
            settle(&mut rt, "the arriving card");
            let rested = card(&rt).expect("card");
            assert_eq!(rested.opacity, 1.0);
            // The sheet rises; reduced motion only fades it in where it rests.
            assert_eq!((arriving.rect[1] - rested.rect[1]).abs() < 0.5, reduced, "{:?} {:?}", arriving.rect, rested.rect);
            rt.update(|s, tx| { s.model.approvals.remove("a"); s.model.bump(); tx.animated(); });
            rt.frame(1.0 / 60.0);
            // A leaving card lingers only while it fades.
            assert!(card(&rt).is_some(), "departure, reduced={reduced}");
            settle(&mut rt, "the leaving card");
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            assert!(card(&rt).is_none());
            assert!(!rt.animating());
        }
    }
}

#[cfg(test)]
mod phone_header_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_new_session_subtitle_has_no_dangling_separator() {
        let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
            "sessions": [], "running": [], "approvals": [], "questions": []
        }));
        state.project = Some("p".into());
        state.phone.page = Page::Conversation;
        let mut rt = rune::Runtime::new(state, |s, cx| view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let els = rt.elements();
        let project = els.iter().find(|e| e.key.as_deref() == Some("project")).expect("project label");
        assert_eq!(project.text.as_deref(), Some("nexus"));
        assert!(!els.iter().any(|e| e.text.as_deref() == Some("·")), "a new session's subtitle has a dangling separator");
    }
}

#[cfg(test)]
mod phone_approval_scroll_tests {
    use super::*;
    use rune::TouchPhase;
    use serde_json::{Value, json};
    use super::phone_checks::fake_core;
    use std::sync::{Arc, Mutex};

    type Seen = Arc<Mutex<Vec<String>>>;

    fn replies(seen: &Seen, id: &str) -> usize {
        std::thread::sleep(std::time::Duration::from_millis(300));
        seen.lock().unwrap().iter().filter(|l| l.contains(&format!("/permission/{id}"))).count()
    }

    fn runtime(id: &str, tool: &str, args: Value) -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
            "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": "busy", "model": "x/m", "agent": "build"}],
            "running": ["s"], "questions": [],
            "approvals": [{"id": id, "session_id": "s", "tool": tool, "args": args, "grantable": true}]
        }));
        state.model.select(Some("s".into()));
        state.phone.page = Page::Conversation;
        let messages: Vec<_> = (0..30).map(|i| json!({"id": format!("m{i}"), "seq": i + 1, "role": if i % 2 == 0 { "user" } else { "assistant" },
            "created": i as f64, "parts": [{"type": "text", "text": format!("message number {i}")}]})).collect();
        state.model.apply_history("s", &json!({"messages": messages, "turns": []}));
        let mut rt = rune::Runtime::new(state, |s, cx| view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.5);
        rt
    }

    fn info(rt: &rune::Runtime<State>, key: &str) -> rune::ElementInfo {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("{key} missing"))
    }

    fn centre(r: [f32; 4]) -> (f32, f32) { (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0) }

    fn swipe(rt: &mut rune::Runtime<State>, clock: &mut f64, from: (f32, f32), by: (f32, f32), secs: f64) {
        rt.touch(1, TouchPhase::Started, from.0, from.1, *clock);
        for step in 1..=8 {
            let p = step as f32 / 8.0;
            *clock += secs / 8.0;
            rt.touch(1, TouchPhase::Moved, from.0 + by.0 * p, from.1 + by.1 * p, *clock);
            rt.frame(*clock);
        }
        rt.touch(1, TouchPhase::Ended, from.0 + by.0, from.1 + by.1, *clock);
        for _ in 0..90 { *clock += 1.0 / 60.0; rt.frame(*clock); }
    }

    fn check(id: &str, tool: &str, args: Value, last: &str) {
        let seen = fake_core();
        let mut rt = runtime(id, tool, args);
        let mut clock = 1.0;
        let key = format!("arguments-{id}");
        let text = |rt: &rune::Runtime<State>| rt.elements().into_iter()
            .find(|e| e.text.as_deref().is_some_and(|t| t.contains(last) && t.contains('\n'))).expect("arguments text").rect;
        let bottom = |r: [f32; 4]| r[1] + r[3];
        let area = info(&rt, &key).rect;
        // Where the conversation's content sits: it starts at the bottom, so it has room to move.
        let position = |rt: &rune::Runtime<State>| info(rt, "phone-timeline-content:s").rect;
        let timeline = position(&rt);
        assert!(timeline[1] < 0.0, "the conversation must be able to scroll: {timeline:?}");
        assert!(bottom(text(&rt)) > bottom(area) + 1.0, "the last line starts out of sight");

        for _ in 0..6 {
            swipe(&mut rt, &mut clock, (centre(area).0, bottom(area) - 6.0), (0.0, -(area[3] - 12.0)), 0.2);
            assert_eq!(position(&rt), timeline, "scrolling the box moved the conversation");
        }
        assert!(bottom(text(&rt)) <= bottom(area) + 0.5, "the last line is not visible: text {:?} box {area:?}", text(&rt));

        // Drags from inside the box onto each button, past both ends of the text, quick and slow.
        for button in [format!("allow-{id}"), format!("grant-{id}"), format!("deny-{id}")] {
            let target = centre(info(&rt, &button).rect);
            for from in [(centre(area).0, centre(area).1), (target.0, bottom(area) - 4.0), (target.0, area[1] + 4.0)] {
                for secs in [0.08, 0.4] {
                    swipe(&mut rt, &mut clock, from, (target.0 - from.0, target.1 - from.1), secs);
                    swipe(&mut rt, &mut clock, from, (0.0, 200.0), secs);
                    assert_eq!(position(&rt), timeline, "a drag from the box moved the conversation");
                }
            }
        }
        assert_eq!(replies(&seen, id), 0, "a drag from the box answered the approval: {:?}", seen.lock().unwrap());

        // The control: a tap on the button is seen.
        let at = centre(info(&rt, &format!("allow-{id}")).rect);
        swipe(&mut rt, &mut clock, at, (0.0, 0.0), 0.05);
        assert_eq!(replies(&seen, id), 1, "a tap on Allow once was not seen: {:?}", seen.lock().unwrap());
    }

    #[test]
    fn phone_approval_arguments_scroll_to_the_end_without_moving_or_answering() {
        let patch = "*** Begin Patch\n*** Update File: src/phone_ui.rs\n@@\n-    let gap = 8.0;\n+    let gap = 12.0;\n*** Delete File: src/legacy/phone_drawer.rs\n*** End Patch";
        check("per-patch", "patch", json!({"patch": patch}), "*** End Patch");
        let command = (1..=20).map(|i| format!("echo step {i}")).collect::<Vec<_>>().join("\n");
        check("per-command", "bash", json!({"command": command}), "echo step 20");
    }
}

#[cfg(test)]
mod phone_link_rows_tests {
    use super::*;

    #[test]
    fn phone_rows_keep_paths_as_plain_text_without_links() {
        let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
        let state = State::new(app.handle());
        let render = |s: &State, _: &mut rune::Cx<State>| {
            let row = crate::rows::Row::User {
                key: "u".into(), text: "see /tmp/a.txt and src/main.rs".into(), inline: vec![], images: vec![],
                meta: String::new(), turn: String::new(), folded: None,
            };
            row_view(s, &row, "s", false, crate::theme::kit(false), crate::theme::tokens(false), false)
        };
        let mut rt = rune::Runtime::new(state, render, (390.0, 844.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("/tmp/a.txt").is_none(), "phone rows have no path links");
        assert!(rt.find("src/main.rs").is_none(), "phone rows have no path links");
        assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some("see /tmp/a.txt and src/main.rs")));
    }
}

#[cfg(test)]
mod phone_window_tests {
    use super::*;
    use serde_json::json;

    fn long_runtime() -> rune::Runtime<State> {
        let app = rune::App::new(rune::AppSpec::new("Test", (390.0, 844.0), || unreachable!(), |_, _| rune::el()));
        let mut state = State::new(app.handle());
        state.model.apply_snapshot(&json!({
            "watermark": {"generation": "g", "head": 1},
            "projects": [{"id": "p", "name": "nexus", "created": 1.0, "path": "/tmp/nexus"}],
            "sessions": [{"id": "s", "project_id": "p", "title": "T", "status": "idle", "model": "x/m", "agent": "build"}],
            "running": [], "approvals": [], "questions": []
        }));
        state.model.select(Some("s".into()));
        state.phone.page = Page::Conversation;
        let messages: Vec<_> = (0..90).map(|i| json!({"id": format!("m{i}"), "seq": i + 1, "role": if i % 2 == 0 { "user" } else { "assistant" },
            "created": i as f64, "parts": [{"type": "text", "text": if i % 2 == 0 { format!("question {i}") } else { format!("answer {i}\n\n{}", "word ".repeat(60)) }}]})).collect();
        state.model.apply_history("s", &json!({"messages": messages, "turns": [], "messages_more": true}));
        let mut rt = rune::Runtime::new(state, |s, cx| view(s, cx, false), (390.0, 844.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        for _ in 0..40 { rt.frame(1.0 / 60.0); }
        rt
    }

    fn mounted(rt: &rune::Runtime<State>, key: &str) -> bool {
        rt.elements().iter().any(|e| e.key.as_deref() == Some(key))
    }
    fn rows(rt: &rune::Runtime<State>) -> usize {
        rt.elements().iter().filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with('m') && k[1..].trim_end_matches("-0").chars().all(|c| c.is_ascii_digit()))).count()
    }
    fn timeline(rt: &rune::Runtime<State>) -> rune::ElementInfo {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some("timeline")).expect("timeline")
    }
    fn settle(rt: &mut rune::Runtime<State>) {
        for _ in 0..40 { rt.frame(1.0 / 60.0); }
    }

    #[test]
    fn only_rows_near_the_viewport_are_mounted_and_the_top_comes_back() {
        let mut rt = long_runtime();
        assert!(mounted(&rt, "m89-0"), "the newest reply is mounted at the bottom");
        assert!(!mounted(&rt, "m0"), "the first row is far outside the window");
        assert!(!mounted(&rt, "m41-0"), "a middle row is outside the window");
        assert!(rows(&rt) < 24, "only the rows around the viewport are built, got {}", rows(&rt));
        rt.update(|_, tx| tx.scroll_to_y("timeline", 0.0));
        settle(&mut rt);
        assert!(mounted(&rt, "m0"), "scrolling to the top mounts the first row");
        assert!(!mounted(&rt, "m89-0"), "the newest reply leaves the window at the top");
        assert!(timeline(&rt).scrolled[1] < 1.0, "top reached: {:?}", timeline(&rt).scrolled);
    }

    fn extent(rt: &rune::Runtime<State>) -> f32 {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some("timeline-rows")).map(|e| e.rect[3]).unwrap_or(0.0)
    }

    #[test]
    fn the_scroll_extent_covers_rows_that_are_not_mounted() {
        let mut rt = long_runtime();
        let mut last = 0.0f32;
        for step in (0..=24).map(|i| i as f32 * 400.0) {
            rt.update(|_, tx| tx.scroll_to_y("timeline", step));
            settle(&mut rt);
            let tl = timeline(&rt);
            if let Some(info) = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("m89-0")) {
                last = last.max(info.rect[1] - tl.rect[1] + tl.scrolled[1]);
            }
        }
        rt.update(|_, tx| tx.scroll_to_y("timeline", 1.0e6));
        settle(&mut rt);
        let tl = timeline(&rt);
        let last_row = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("m89-0")).expect("the last reply");
        assert!(last_row.rect[1] + last_row.rect[3] <= tl.rect[1] + tl.rect[3] + 0.5, "the last row is in view at the bottom: {:?} vs {:?}", last_row.rect, tl.rect);
        let total = extent(&rt);
        assert!(total > 4000.0, "the extent covers the whole long conversation, got {total}");
        assert!(last <= total + 0.5, "the last row's content position {last} is inside the extent {total}");
        // Every row measured on the way keeps its height: the extent does not shrink afterwards.
        rt.update(|_, tx| tx.scroll_to_y("timeline", 800.0));
        settle(&mut rt);
        assert!((extent(&rt) - total).abs() < 2.0, "the extent changed from {total} to {} after scrolling back", extent(&rt));
    }

    #[test]
    fn jumping_to_an_unmounted_row_mounts_it_in_view() {
        let mut rt = long_runtime();
        rt.update(|_, tx| tx.scroll_to_y("timeline", 0.0));
        settle(&mut rt);
        assert!(!mounted(&rt, "m73-0"));
        rt.update(|_, tx| tx.scroll_into_view_in("timeline", "m73-0"));
        settle(&mut rt);
        let row = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("m73-0")).expect("the jumped-to row mounted");
        let tl = timeline(&rt);
        assert!(row.rect[1] >= tl.rect[1] - 0.5 && row.rect[1] + row.rect[3] <= tl.rect[1] + tl.rect[3] + 0.5, "row {:?} not in timeline {:?}", row.rect, tl.rect);
    }

    #[test]
    fn streaming_keeps_the_bottom_followed_and_the_live_row_mounted() {
        let mut rt = long_runtime();
        let live_key = "stream-t:s";
        for step in 0..30 {
            rt.update(|s, _| { s.model.apply(&json!({"id": null, "type": "text_delta", "session_id": "s", "data": {"text": format!("token{step} ")}})); });
            rt.frame(1.0 / 60.0);
            let live = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(live_key));
            if let Some(live) = live {
                let tl = timeline(&rt);
                assert!(live.rect[1] + live.rect[3] <= tl.rect[1] + tl.rect[3] + 1.0, "step {step}: the growing reply left the viewport bottom: live {:?}, timeline {:?}", live.rect, tl.rect);
            }
        }
        settle(&mut rt);
        assert!(mounted(&rt, live_key), "the live reply is mounted");
        let live = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(live_key)).unwrap();
        let tl = timeline(&rt);
        assert!(live.rect[1] + live.rect[3] <= tl.rect[1] + tl.rect[3] + 1.0, "the streamed reply is followed to its last line: live {:?}, timeline {:?}", live.rect, tl.rect);
        assert!(extent(&rt) > 3000.0, "extent {}", extent(&rt));
    }

    #[test]
    fn prepending_older_history_keeps_the_reader_still() {
        let mut rt = long_runtime();
        rt.update(|_, tx| tx.scroll_to_y("timeline", 0.0));
        settle(&mut rt);
        rt.update(|_, tx| tx.scroll_to_y("timeline", 600.0));
        settle(&mut rt);
        let tl = timeline(&rt);
        let anchor = rt.elements().into_iter().filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with('m') && k.ends_with("-0"))).find(|e| e.rect[1] > tl.rect[1] + 20.0 && e.rect[1] < tl.rect[1] + 400.0).expect("a visible reply");
        let (key, before) = (anchor.key.clone().unwrap(), anchor.rect[1]);
        let older: Vec<_> = (0..12).map(|i| json!({"id": format!("o{i}"), "seq": -(12 - i) as i64, "role": if i % 2 == 0 { "user" } else { "assistant" },
            "created": -(12 - i) as f64, "parts": [{"type": "text", "text": format!("older {i}\n\n{}", "word ".repeat(60))}]})).collect();
        rt.update(|s, _| s.model.prepend_history("s", &json!({"messages": older, "turns": [], "more": false})));
        for _ in 0..80 { rt.frame(1.0 / 60.0); }
        assert!(!rt.elements().iter().any(|e| e.key.as_deref() == Some("older:s")), "the older page loaded: no Older row");
        let after = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key.as_str())).expect("the passage is still mounted");
        assert!((after.rect[1] - before).abs() < 2.0, "{key} moved from {before} to {} when older history arrived", after.rect[1]);
    }

    #[test]
    fn a_row_that_grows_keeps_a_row_below_it_in_view() {
        let mut rt = long_runtime();
        rt.update(|_, tx| tx.scroll_to_y("timeline", 600.0));
        settle(&mut rt);
        let tl = timeline(&rt);
        let visible = rt.elements().into_iter().filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with('m') && k.ends_with("-0"))).filter(|e| e.rect[1] > tl.rect[1] + 20.0).min_by(|a, b| a.rect[1].total_cmp(&b.rect[1])).map(|e| e.key.unwrap()).expect("a visible reply");
        rt.update(|s, _| {
            let v = s.model.view.as_mut().unwrap();
            let m0 = v.messages.iter_mut().find(|m| m.id == "m1").unwrap();
            for p in &mut m0.parts { if let crate::model::Part::Text { text, .. } = p { text.push_str(&"\n\nmore line".repeat(12)); } }
            s.model.bump();
        });
        settle(&mut rt);
        let tl = timeline(&rt);
        let still = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(visible.as_str())).expect("the visible row still mounted after a row above grew");
        assert!(still.rect[1] > tl.rect[1] && still.rect[1] < tl.rect[1] + tl.rect[3], "a row below the grown one stays in view: {} in {:?}", still.rect[1], tl.rect);
    }

    #[test]
    fn going_back_to_a_conversation_shows_the_same_passage() {
        for offset in [600.0, 3000.0] {
            let mut rt = long_runtime();
            rt.update(|_, tx| tx.scroll_to_y("timeline", 0.0));
            settle(&mut rt);
            rt.update(move |_, tx| tx.scroll_to_y("timeline", offset));
            settle(&mut rt);
            let tl = timeline(&rt);
            let seen = |rt: &rune::Runtime<State>| rt.elements().into_iter()
                .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with('m') && k.ends_with("-0")))
                .find(|e| e.rect[1] > tl.rect[1] + 20.0 && e.rect[1] < tl.rect[1] + tl.rect[3]).map(|e| (e.key.unwrap(), e.rect[1]));
            let before = seen(&rt).expect("a visible reply");
            rt.update(|s, tx| phone::pop(s, tx));
            for _ in 0..90 { rt.frame(1.0 / 60.0); }
            assert!(!mounted(&rt, "timeline-rows"), "back at the list");
            rt.update(|s, tx| phone::push(s, tx, |s, _| phone::open(s, "s".into())));
            for _ in 0..90 { rt.frame(1.0 / 60.0); }
            let after = seen(&rt).expect("a visible reply");
            assert!(after.0 == before.0 && (after.1 - before.1).abs() < 2.0, "offset {offset}: {before:?} -> {after:?}");
        }
    }

    #[test]
    fn the_desktop_timeline_is_not_windowed() {
        let mut rt = long_runtime();
        rt.update(|s, _| s.phone_layout.set(false));
        let mut state = State::new(rt.state.handle.clone());
        std::mem::swap(&mut state.model, &mut rt.state.model);
        let mut desktop = rune::Runtime::new(state, |s, cx| crate::ui::view(s, cx), (1200.0, 800.0), rune::Env::new(false, 1.0));
        settle(&mut desktop);
        assert!(mounted(&desktop, "m0") && mounted(&desktop, "m89-0"), "every row is built on the desktop");
        assert!(!mounted(&desktop, "timeline-rows"));
    }
}
