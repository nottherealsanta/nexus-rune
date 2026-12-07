//! The terminal pane's cell grid: memoized `rune::GridRow`s, vector box drawing, cursor shapes,
//! selection fills and a draggable scrollbar. Ported by hand from opencode-rune
//! `features/terminal-surface/src/grid/{mod,cell,edge,rows}.rs` (Rune `08c30955`, MIT) against
//! our pin, with Nexus theme tokens instead of the OpenCode palette.

mod draw;
pub mod links;
pub mod paste;
mod rows;

use nexus_vt::{CursorShape, ScrollbarSnapshot, TerminalSnapshot};
use rune::{El, LineCap, Phase, Shape, Tx, canvas, col, el, grid, row};

use crate::app::State;
use crate::terminal::terminal_vt::color;
use crate::theme::Tokens;

pub(super) const SCROLLBAR_W: f32 = 8.0;

/// The pane's screen: the cell grid, its cursor overlay and the scrollbar. The enclosing pane owns
/// keys, wheel and text selection (terminal_ui / terminal).
pub fn screen(s: &State, id: &str, t: &Tokens, focused: bool, dark: bool, cell_h: f32) -> El {
    let Some(term) = s.terms.items.get(id) else { return col() };
    let snap = term.screen.snapshot();
    let cell_w = s.terms.cell_w.max(1.0);
    rows::prune(|id| s.terms.items.contains_key(id));
    let shaped = rows::build(id, snap, cell_w, cell_h, dark, t.selection);
    let cols = snap.cols.max(1);
    let clip_w = f32::from(cols) * cell_w;
    let grid_h = shaped.len() as f32 * cell_h;

    // The screen is a terminal for accessibility; the pane around it is the Tab stop, so keys
    // keep going to the one element that handles them.
    let gid = id.to_owned();
    let cells = grid(cols, cell_w, cell_h, shaped)
        .key("terminal-grid")
        .w(clip_w)
        .h(grid_h)
        .label("Terminal screen")
        .on_pointer_move_local(move |s: &mut State, p: rune::PointerEvent, tx: &mut Tx| {
            crate::terminal::on_hover(s, &gid, p.x, p.y, (0.0, 0.0), (cell_w, cell_h), tx);
        });
    let mut layer = el()
        .key("terminal-canvas")
        .w(clip_w)
        .h(grid_h)
        .clip_soft(0.0)
        .child(cells);

    if let Some(find) = &snap.find {
        for hit in &find.hits {
            let x = f32::from(hit.start) * cell_w;
            let w = (f32::from(hit.end.saturating_sub(hit.start)) + 1.0) * cell_w;
            let y = f32::from(hit.row) * cell_h;
            let tint = if hit.selected { t.accent.alpha(0.55) } else { t.accent.alpha(0.22) };
            layer = layer.child(
                el().key(format!("terminal-find-hit-{}-{}", hit.row, hit.start))
                    .absolute(x, y)
                    .size(w.min(clip_w - x), cell_h)
                    .fill(tint)
                    .inert(),
            );
        }
    }
    if let Some((row, start, end)) = term.hover_link {
        let x = f32::from(start) * cell_w;
        let w = f32::from(end.saturating_sub(start)) * cell_w;
        let y = f32::from(row) * cell_h + (cell_h - 1.5).max(0.0);
        layer = layer.child(
            el().key("terminal-link-underline")
                .absolute(x, y)
                .size(w.min(clip_w - x), 1.5)
                .fill(t.accent)
                .inert(),
        );
    }

    if let Some(cursor) = cursor(snap, t, cell_w, cell_h, focused) {
        layer = layer.child(cursor);
    }
    row()
        .key("terminal-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(layer)
        .child(scrollbar(id, snap, t, grid_h))
}

/// The cursor's overlay: block, bar or underline when focused, a hollow outline when unfocused or
/// when the program asks for a hollow block. A scrolled-back screen hides it, as before.
fn cursor(snap: &TerminalSnapshot, t: &Tokens, cell_w: f32, cell_h: f32, focused: bool) -> Option<El> {
    if !(snap.cursor.visible && snap.cursor.in_viewport && snap.scrollbar.at_bottom) {
        return None;
    }
    let x = f32::from(snap.cursor.col) * cell_w;
    let y = f32::from(snap.cursor.row) * cell_h;
    let cur_w = if snap.cursor.wide_tail { cell_w * 2.0 } else { cell_w };
    let ink = color(snap.cursor_color);
    let mut shape = Shape::new();
    if !focused || snap.cursor.shape == CursorShape::HollowBlock {
        let stroke = t.text.alpha(0.75);
        shape = shape.stroke_with(
            vec![
                [0.5, 0.5],
                [cur_w - 0.5, 0.5],
                [cur_w - 0.5, cell_h - 0.5],
                [0.5, cell_h - 0.5],
            ],
            true,
            1.0,
            LineCap::Butt,
            stroke,
        );
    } else {
        match snap.cursor.shape {
            CursorShape::Bar => shape = shape.fill(vec![[0.0, 0.0], [2.0, 0.0], [2.0, cell_h], [0.0, cell_h]], ink),
            CursorShape::Underline => {
                let uy = (cell_h - 2.0).max(0.0);
                shape = shape.fill(vec![[0.0, uy], [cur_w, uy], [cur_w, cell_h], [0.0, cell_h]], ink);
            }
            CursorShape::Block | CursorShape::HollowBlock => {
                // Translucent, as opencode-rune draws it, so the cell's glyph stays readable.
                shape = shape.fill(vec![[0.0, 0.0], [cur_w, 0.0], [cur_w, cell_h], [0.0, cell_h]], ink.alpha(0.42));
            }
        }
    }
    Some(canvas(shape).key("terminal-cursor").a11y_hidden().absolute(x, y).size(cur_w, cell_h).inert())
}

/// Where the thumb is: its top and height, the travel it can move and the last row offset. `None`
/// while the whole screen fits.
fn scrollbar_geometry(sb: &ScrollbarSnapshot, track_h: f32) -> Option<(f32, f32, f32, usize)> {
    if sb.total == 0 || sb.total <= sb.len {
        return None;
    }
    let total = (sb.total as f32).max(1.0);
    let len = (sb.len as f32).min(total);
    let thumb_h = ((len / total) * track_h).clamp(20.0, track_h);
    let max_row = sb.total.saturating_sub(sb.len);
    let travel = (track_h - thumb_h).max(0.0);
    let thumb_y = ((sb.offset as f32 / max_row.max(1) as f32) * travel).clamp(0.0, travel);
    Some((thumb_y, thumb_h, travel, max_row as usize))
}

/// A thin scrollbar beside the grid: drag the thumb (or anywhere on the track) to move through
/// scrollback. It is drawn only while there is more than the screen's rows.
fn scrollbar(id: &str, snap: &TerminalSnapshot, t: &Tokens, track_h: f32) -> El {
    let Some((thumb_y, thumb_h, travel, max_row)) = scrollbar_geometry(&snap.scrollbar, track_h) else {
        return el().w(SCROLLBAR_W).h(track_h);
    };
    let tid = id.to_owned();
    el().key("terminal-scrollbar")
        .w(SCROLLBAR_W)
        .h(track_h)
        .fill(t.hover.alpha(0.35))
        .cursor(rune::Cursor::Default)
        .child(
            el().key("terminal-scrollbar-thumb")
                .absolute(2.0, thumb_y)
                .size(4.0, thumb_h)
                .radius(2.0)
                .fill(t.muted.alpha(0.85))
                .hover_fill(t.secondary),
        )
        .on_drag(move |s: &mut State, d: &mut rune::Drag, _: &mut Tx| {
            if d.phase == Phase::Up {
                return;
            }
            let frac = ((d.y - thumb_h * 0.5) / travel.max(1.0)).clamp(0.0, 1.0);
            let target = (frac * max_row as f32).round() as usize;
            if let Some(t) = s.terms.items.get_mut(&tid) {
                t.screen.scroll_to_row(target);
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Color;

    #[test]
    fn a_fitting_screen_has_no_scrollbar_and_scrollback_maps_to_the_track() {
        let fits = ScrollbarSnapshot { total: 24, offset: 24, len: 24, at_bottom: true };
        assert_eq!(scrollbar_geometry(&fits, 432.0), None);
        let sb = ScrollbarSnapshot { total: 124, offset: 100, len: 24, at_bottom: true };
        let (_, thumb_h, travel, max_row) = scrollbar_geometry(&sb, 432.0).unwrap();
        assert_eq!(max_row, 100);
        assert!((20.0..432.0).contains(&thumb_h));
        assert!(travel > 0.0);
        let top = ScrollbarSnapshot { offset: 0, ..sb };
        assert_eq!(scrollbar_geometry(&top, 432.0).unwrap().0, 0.0, "offset 0 is the top");
        let bottom = scrollbar_geometry(&sb, 432.0).unwrap();
        assert!((bottom.0 - travel).abs() < 1e-4, "the bottom row sits at the end of the track");
    }

    #[test]
    fn box_drawing_and_braille_are_geometry_but_letters_are_not() {
        for ch in ['─', '│', '┌', '┐', '└', '┘', '┼', '╔', '═', '█', '░', '⠿', '\u{e0b0}'] {
            let mut shape = Shape::new();
            assert!(draw::draw_cell_art(&mut shape, ch, 0.0, 8.0, 18.0, 2.0, Color::WHITE), "{ch:?}");
            assert!(!shape.is_empty(), "{ch:?}");
        }
        let mut shape = Shape::new();
        assert!(!draw::draw_cell_art(&mut shape, 'A', 0.0, 8.0, 18.0, 2.0, Color::WHITE));
        assert!(shape.is_empty());
    }

    #[test]
    fn adjacent_full_blocks_share_an_edge_so_a_bar_has_no_seams() {
        use rune::shape::Op;
        let spans = |s: &Shape| -> Vec<(f32, f32)> {
            s.ops.iter().filter_map(|op| match op {
                Op::Fill { points, .. } => {
                    let xs = points.iter().map(|p| p[0]);
                    Some((xs.clone().fold(f32::INFINITY, f32::min), xs.fold(f32::NEG_INFINITY, f32::max)))
                }
                _ => None,
            }).collect()
        };
        for s in [1.0, 2.0, 1.5] {
            let mut shape = Shape::new();
            assert!(draw::draw_cell_art(&mut shape, '█', 0.0, 11.28, 18.0, s, Color::WHITE));
            assert!(draw::draw_cell_art(&mut shape, '█', 11.28, 11.28, 18.0, s, Color::WHITE));
            let runs = spans(&shape);
            assert_eq!(runs.len(), 2, "two block rectangles at {s}x");
            assert_eq!(runs[0].1, runs[1].0, "the second block starts exactly where the first ends at {s}x");
        }
    }

    #[test]
    fn every_underline_style_draws_except_none_and_single() {
        let base = Shape::new();
        for kind in [nexus_vt::UnderlineKind::Double, nexus_vt::UnderlineKind::Curly, nexus_vt::UnderlineKind::Dotted, nexus_vt::UnderlineKind::Dashed] {
            assert!(!draw::draw_special_underline(base.clone(), kind, 0.0, 8.0, 18.0, Color::WHITE).is_empty(), "{kind:?}");
        }
        for kind in [nexus_vt::UnderlineKind::None, nexus_vt::UnderlineKind::Single] {
            assert!(draw::draw_special_underline(base.clone(), kind, 0.0, 8.0, 18.0, Color::WHITE).is_empty());
        }
    }

    #[test]
    fn scrollback_rows_above_an_overwritten_screen_are_still_rendered() {
        use nexus_vt::{ScrollOp, VtCore};
        let theme = crate::terminal::terminal_vt::theme(crate::theme::tokens(true), true);
        let mut vt = VtCore::new(40, 6, 5000, theme).unwrap();
        let hist: String = (0..20).map(|i| format!("history line {i}\r\n")).collect();
        vt.feed(hist.as_bytes());
        vt.feed(b"\x1b[H\x1b[2Kscene");
        let snap = vt.snapshot();
        assert!(snap.scrollbar.total > snap.scrollbar.len, "history is in the scrollback: {:?}", snap.scrollbar);
        vt.scroll(ScrollOp::Row(0));
        let top = vt.snapshot();
        assert!(top.screen_rows.iter().any(|r| r.text.contains("history line 0")), "{:?}", top.screen_rows.iter().map(|r| r.text.trim()).collect::<Vec<_>>());
    }

    /// Rough row-build cost for a full 200×60 screen: a first frame, a frame with nothing changed    /// (every row reused by id + content hash), and a frame where one row changed. Paint is Rune's:
    /// an unchanged `GridRow` Rc also reuses its shaped layout and painted instances.
    #[test]
    #[ignore = "grid row-build benchmark; run with --ignored --nocapture"]
    fn bench_grid_rows_200x60() {
        use nexus_vt::VtCore;
        use std::time::Instant;
        let theme = crate::terminal::terminal_vt::theme(crate::theme::tokens(true), true);
        let mut vt = VtCore::new(200, 60, 5000, theme).unwrap();
        let mut feed = String::new();
        for r in 0..60 {
            feed.push_str(&format!("\x1b[{};1H", r + 1));
            for c in 0..200 {
                feed.push(if (r + c) % 7 == 0 { '┼' } else if (r + c) % 3 == 0 { '│' } else { (b'a' + ((r + c) % 26) as u8) as char });
            }
        }
        vt.feed(feed.as_bytes());
        let snap = vt.snapshot();
        let first = {
            let t0 = Instant::now();
            let rows = rows::build("bench", &snap, 8.0, 18.0, true, Color::WHITE);
            assert_eq!(rows.len(), 60);
            t0.elapsed()
        };
        let same = {
            let t0 = Instant::now();
            for _ in 0..100 { rows::build("bench", &snap, 8.0, 18.0, true, Color::WHITE); }
            t0.elapsed() / 100
        };
        let mut changed = std::time::Duration::ZERO;
        let mut snap_cost = std::time::Duration::ZERO;
        for i in 0..100 {
            vt.feed(format!("\x1b[1;1H{}", (b'0' + (i % 10) as u8) as char).as_bytes());
            let t0 = Instant::now();
            let snap = vt.snapshot();
            snap_cost += t0.elapsed();
            let t1 = Instant::now();
            rows::build("bench", &snap, 8.0, 18.0, true, Color::WHITE);
            changed += t1.elapsed();
        }
        eprintln!(
            "grid 200x60: first frame {:.2} ms; unchanged frame {:.2} µs; one-row frame {:.2} ms + snapshot {:.2} ms",
            first.as_secs_f64() * 1e3,
            same.as_secs_f64() * 1e6,
            changed.as_secs_f64() * 1e3 / 100.0,
            snap_cost.as_secs_f64() * 1e3 / 100.0,
        );
    }
}
