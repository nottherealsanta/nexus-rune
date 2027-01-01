//! The sidebar row menu (manifest `sidebar.row_menu`, placement `row_menu`): right-click (or Shift+F10 / the Menu
//! key, which Rune turns into the same press) on a session row or a project-rail tile, and the phone's
//! long-press on a session row. Sessions: rename, archive, delete, export, copy id, inspector. Projects: move,
//! status, remove. The row is selected first, as NSH does, so the commands act on it.

use rune::{El, Tx, col, el, row, text};

use crate::app::{self, State};
use crate::commands::{self, Cmd};
use crate::metrics as m;
use crate::phone_style as style;
use crate::theme::Tokens;
use crate::ui::BASE;

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Session(String),
    Project(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowMenu {
    pub target: Target,
    /// The pointer in window points.
    pub at: (f32, f32),
}

/// A project tile being dragged in the rail (the payload of Rune's in-app drag).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectDrag(pub String);

/// The `POST /api/project/{id}/move` body after dragging `id` onto position `target` of `ids` (NSH `dropMove`):
/// before that neighbour when moving up, after it when moving down; `None` when nothing moves.
pub fn drop_move(ids: &[String], id: &str, target: usize) -> Option<serde_json::Value> {
    let from = ids.iter().position(|x| x == id)?;
    let to = target.min(ids.len().saturating_sub(1));
    if to == from { return None; }
    Some(if to < from { serde_json::json!({"before": ids[to]}) } else { serde_json::json!({"after": ids[to]}) })
}

const WIDTH: f32 = 220.0;

/// The phone sheet's bottom padding: NSH uses `max(safeArea.bottom, 12)` so a home-indicator inset never
/// crowds the last action.
pub fn sheet_bottom(inset: f32) -> f32 { inset.max(12.0) }

/// Open the menu on a session row: select it, then show its commands at `at`.
pub fn open_session(s: &mut State, id: String, at: (f32, f32)) {
    // Its actions decide things, so a stored row offers none.
    if s.saved_list.showing { return; }
    // The desktop shows the session in a tab, as a click does. A long press on the phone is not a read:
    // the menu names the row and nothing is opened or marked seen.
    if !s.is_phone() { app::open_session(s, id.clone()); }
    s.phone.sheet.reset();
    s.row_menu = Some(RowMenu { target: Target::Session(id), at });
}

/// Open the menu on a project tile: make it the current project without toggling the sidebar.
pub fn open_project(s: &mut State, id: String, at: (f32, f32)) {
    if (s.general && !s.is_phone()) || s.project.as_deref() != Some(id.as_str()) { app::press_project(s, id.clone()); }
    s.phone.sheet.reset();
    s.row_menu = Some(RowMenu { target: Target::Project(id), at });
}

/// The commands the menu lists, in manifest order, each with whether it can run now.
pub fn items(s: &State, target: &Target) -> Vec<(&'static Cmd, Result<(), String>)> {
    let prefix = match target { Target::Session(_) => "session.", Target::Project(_) => "project." };
    commands::all().iter()
        .filter(|c| c.placement.iter().any(|p| p == "row_menu") && c.id.starts_with(prefix))
        // The phone menu offers what the phone can do (rename, archive, delete).
        .filter(|c| !(s.is_phone() && crate::phone::desktop_only(&c.id)))
        .map(|c| (c, commands::availability(s, c)))
        .collect()
}

/// The menu as an overlay: a click-away backdrop and the popup (a sheet from the bottom on the phone).
/// `window.1` is the bottom safe-area inset on the phone.
pub fn view(s: &State, t: &Tokens, window: (f32, f32), layer: &mut Vec<El>) {
    let Some(menu) = &s.row_menu else { return };
    let rows = items(s, &menu.target);
    if rows.is_empty() { return; }
    let phone = s.is_phone();
    if phone {
        let dark = std::ptr::eq(t, crate::theme::tokens(true));
        // Inside a conversation the menu also holds its Files.
        let files = matches!(menu.target, Target::Session(_)) && s.phone.page == crate::phone::Page::Conversation;
        let sheet = phone_sheet(&caption(s, &menu.target), &rows, files, t, window.1);
        layer.push(crate::phone_sheet::modal(s, "row-menu-layer", dark, sheet, |s| s.row_menu = None)
            .on_secondary_press(|s: &mut State, _, _| s.row_menu = None));
        return;
    }
    let item_h = m::HEIGHT_ROW;
    let mut list = col().key("row-menu").gap(1.0).padding(m::POPOVER_PADDING).radius(m::RADIUS_CARD).fill(t.raised).border(1.0, t.border);
    for (c, avail) in &rows {
        let id = c.id.clone();
        let ok = avail.is_ok();
        let mut item = el().key(c.id.clone()).w_full().h(item_h).px(m::SPACE_2).gap(m::SPACE_1).center_y().radius(m::RADIUS_CONTROL).role("button").label(c.title.clone())
            .opacity(if ok { 1.0 } else { 0.45 })
            .child(text(c.title.clone()).font(BASE).color(if c.id.ends_with("delete") || c.id.ends_with("remove") { t.error } else { t.text }));
        if ok { item = item.hover_fill(t.hover); } else if let Err(why) = avail { item = item.help(why.clone()); }
        list = list.child(item.on_press(move |s: &mut State, tx: &mut Tx| {
            s.row_menu = None;
            if ok { commands::run(s, &id, tx); }
        }));
    }
    let height = rows.len() as f32 * (item_h + 1.0) + m::POPOVER_PADDING * 2.0;
    let x = menu.at.0.min(window.0 - WIDTH - 8.0).max(8.0);
    let y = menu.at.1.min(window.1 - height - 8.0).max(8.0);
    let popup = list.w(WIDTH).absolute(x, y);
    layer.push(el().key("row-menu-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut State| s.row_menu = None)
        .on_secondary_press(|s: &mut State, _, _| s.row_menu = None)
        .child(popup));
}

/// What the phone's menu is about, as its caption.
fn caption(s: &State, target: &Target) -> String {
    match target {
        Target::Session(id) => s.model.sessions.get(id).map(|x| x.title.clone()).unwrap_or_default(),
        Target::Project(id) => s.model.projects.get(id).map(|p| p.name.clone()).unwrap_or_default(),
    }
}

/// The phone's menu: a raised sheet from the bottom with 48 pt rows.
fn phone_sheet(caption: &str, rows: &[(&'static Cmd, Result<(), String>)], files: bool, t: &Tokens, inset: f32) -> El {
    let mut list = col().key("row-menu").w_full().corners([style::SHEET, style::SHEET, 0.0, 0.0]).fill(style::raised(t))
        .pb(sheet_bottom(inset))
        .child(crate::phone_parts::grabber(t));
    if !caption.is_empty() {
        list = list.child(text(caption.to_owned()).font(style::meta(400.0)).color(t.muted).truncate().w_full().pl(style::EDGE).pr(style::RIGHT).py(4.0).key("caption"));
    }
    if files {
        list = list.child(row().key("files").w_full().min_h(48.0).pl(style::TEXT).pr(style::RIGHT).center_y().role("button").label("Files")
            .press_fill(style::pressed(t, style::raised(t)))
            .child(text("Files").font(style::list(400.0)).color(t.text))
            .child(el().absolute(style::EDGE, 15.0).child(crate::phone_parts::glyph(&crate::icons::FILES, 18.0, t.secondary)))
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.row_menu = None;
                if s.model.selected().is_some() { crate::phone::push(s, tx, |s, _| crate::phone::open_files(s)) }
            }));
    }
    for (c, avail) in rows.iter() {
        let id = c.id.clone();
        let ok = avail.is_ok();
        let danger = c.id.ends_with("delete") || c.id.ends_with("remove");
        if danger {
            list = list.child(col().key(format!("divider-{id}")).w_full().pb(8.0).child(crate::phone_parts::hairline(t.border)));
        }
        let mark = if danger { &crate::icons::X } else if c.id.contains("archive") { &crate::icons::ARCHIVE } else { &crate::icons::EDIT };
        let ink = if !ok { t.faint } else if danger { t.error } else { t.text };
        let mut item = row().key(c.id.clone()).w_full().min_h(48.0).pl(style::TEXT).pr(style::RIGHT).center_y().role("button").label(c.title.clone())
            .child(text(c.title.clone()).font(style::list(400.0)).color(ink))
            .child(el().absolute(style::EDGE, 15.0).child(crate::phone_parts::glyph(mark, 18.0, if ok && !danger { t.secondary } else { ink })));
        if ok { item = item.press_fill(style::pressed(t, style::raised(t))); } else if let Err(why) = avail { item = item.help(why.clone()); }
        list = list.child(item.on_press(move |s: &mut State, tx: &mut Tx| {
            // The command reads its row from the open menu.
            if ok { commands::run(s, &id, tx); }
            s.row_menu = None;
        }));
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids() -> Vec<String> { ["a", "b", "c", "d"].map(str::to_owned).to_vec() }

    #[test]
    fn a_phone_sheet_keeps_the_home_indicator_inset() {
        assert_eq!(sheet_bottom(0.0), 12.0);
        assert_eq!(sheet_bottom(34.0), 34.0);
    }

    #[test]
    fn a_dropped_project_moves_before_or_after_the_tile_it_lands_on() {
        assert_eq!(drop_move(&ids(), "d", 1), Some(json!({"before": "b"})));
        assert_eq!(drop_move(&ids(), "a", 2), Some(json!({"after": "c"})));
        assert_eq!(drop_move(&ids(), "b", 1), None);
        assert_eq!(drop_move(&ids(), "a", 99), Some(json!({"after": "d"})));
        assert_eq!(drop_move(&ids(), "zz", 0), None);
    }
}
