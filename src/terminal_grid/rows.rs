//! Per-row shaped `rune::GridRow` cache and span / vector-art builder for terminal screens.
//! Ported by hand from opencode-rune `features/terminal-surface/src/grid/rows.rs` (Rune
//! `08c30955`, MIT) against our pin, with Nexus theme colours.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use nexus_vt::{CellFlags, RenderedCell, TerminalRow, TerminalSnapshot, UnderlineKind};
use rune::{Color, GridRow, LineCap, Shape, Span, TextStyle};

use super::draw::{draw_cell_art, draw_special_underline};
use crate::terminal::terminal_vt::color;
use crate::terminal_ui::TERMINAL_FONT;

/// Rows key: the terminal row's id and content hash, the cell size and the theme.
type RowKey = (u128, u64, (u32, u32), bool);

thread_local! {
    /// Each terminal's shaped rows from its last frame, by tab: a row that is still on screen
    /// unchanged is handed back to the grid as it was. `rune::GridRow` keeps its shaped layout and
    /// painted instances, so only a changed row is shaped again.
    static GRID_ROWS: RefCell<HashMap<String, HashMap<RowKey, Rc<GridRow>>>> = RefCell::new(HashMap::new());
}

/// Drop cached rows for terminals that no longer exist.
pub(super) fn prune(alive: impl Fn(&str) -> bool) {
    GRID_ROWS.with_borrow_mut(|cache| cache.retain(|id, _| alive(id)));
}

/// The visible rows, each handed back as the same `Rc` while its id, content and style hold.
pub(super) fn build(
    tab_id: &str,
    snap: &TerminalSnapshot,
    cell_w: f32,
    cell_h: f32,
    dark: bool,
    selection: Color,
) -> Vec<Rc<GridRow>> {
    let style_key = (cell_w.to_bits(), cell_h.to_bits());
    GRID_ROWS.with_borrow_mut(|cache| {
        let cache = cache.entry(tab_id.to_owned()).or_default();
        let mut kept = HashMap::with_capacity(snap.screen_rows.len());
        let key_of = |id: u128, hash: u64| (id, hash, style_key, dark);
        let rows: Vec<Rc<GridRow>> = snap
            .screen_rows
            .iter()
            .map(|row| {
                let key = key_of(row.id, row.content_hash);
                let shaped = cache.remove(&key).or_else(|| kept.get(&key).cloned()).unwrap_or_else(|| {
                    Rc::new(grid_row(row, cell_w, cell_h, selection))
                });
                kept.insert(key, shaped.clone());
                shaped
            })
            .collect();
        *cache = kept;
        rows
    })
}

/// A terminal row as the grid draws it: background and selection runs, the narrow cells' text
/// in one styled line, cells that must sit exactly on their column (wide, emoji, other scripts)
/// on their own, and box drawing, curly and double underlines and strikethrough as vectors.
fn grid_row(row_data: &TerminalRow, cell_w: f32, cell_h: f32, selection: Color) -> GridRow {
    let mut shape = Shape::new();
    let mut line_text = String::with_capacity(row_data.cells.len());
    let mut line_spans: Vec<Span> = Vec::new();
    let mut pinned: Vec<(u16, u16, String, TextStyle, Color)> = Vec::new();

    for (idx, cell) in row_data.cells.iter().enumerate() {
        let col_idx = idx as u16;
        if cell.flags.contains(CellFlags::WIDE_SPACER_TAIL) || cell.flags.contains(CellFlags::INVISIBLE) {
            line_text.push(' ');
            continue;
        }
        let fg = cell_fg_color(cell);
        if cell.flags.contains(CellFlags::STRIKETHROUGH) {
            let x0 = f32::from(col_idx) * cell_w;
            let x1 = x0 + f32::from(cell.width.max(1)) * cell_w;
            let ym = (cell_h * 0.52).round();
            shape = shape.line([x0, ym], [x1, ym], 1.0, LineCap::Butt, fg);
        }
        if !matches!(cell.underline, UnderlineKind::None | UnderlineKind::Single) {
            let ul_c = cell.underline_color.map_or(fg, color);
            shape = draw_special_underline(
                shape,
                cell.underline,
                f32::from(col_idx) * cell_w,
                f32::from(cell.width.max(1)) * cell_w,
                cell_h,
                ul_c,
            );
        }
        if let Some(ch) = single_char(&cell.grapheme)
            && draw_cell_art(&mut shape, ch, f32::from(col_idx) * cell_w, cell_w, cell_h, 1.0, fg)
        {
            line_text.push(' ');
            continue;
        }
        // Wide glyphs, emoji and other scripts sit exactly on their cells, so a fallback font's
        // advances can't move the columns after them.
        if cell.width != 1 || !is_grid_safe_monospaced(&cell.grapheme) {
            line_text.push(' ');
            if !cell.grapheme.is_empty() && cell.grapheme != " " {
                let mut cell_style = TERMINAL_FONT;
                if cell.flags.contains(CellFlags::BOLD) {
                    cell_style.weight = 700.0;
                }
                if cell.flags.contains(CellFlags::ITALIC) {
                    cell_style.italic = true;
                }
                pinned.push((col_idx, u16::from(cell.width.max(1)), cell.grapheme.to_string(), cell_style, fg));
            }
            continue;
        }
        let byte_start = line_text.len();
        if cell.grapheme.is_empty() {
            line_text.push(' ');
        } else {
            line_text.push_str(&cell.grapheme);
        }
        let byte_end = line_text.len();
        let weight = cell.flags.contains(CellFlags::BOLD).then_some(700.0);
        let italic = cell.flags.contains(CellFlags::ITALIC);
        let underline = (cell.underline == UnderlineKind::Single)
            .then(|| cell.underline_color.map_or(fg, color));
        if let Some(last) = line_spans.last_mut()
            && last.end as usize == byte_start
            && last.color == Some(fg)
            && last.weight == weight
            && last.italic == italic
            && last.underline == underline
        {
            last.end = byte_end as u32;
        } else {
            let mut sp = Span::new(byte_start, byte_end).color(fg);
            sp.weight = weight;
            sp.italic = italic;
            sp.underline = underline;
            line_spans.push(sp);
        }
    }
    let trimmed_len = line_text.trim_end_matches(' ').len();
    line_text.truncate(trimmed_len);
    line_spans.retain_mut(|sp| {
        if sp.start as usize >= trimmed_len {
            return false;
        }
        sp.end = sp.end.min(trimmed_len as u32);
        sp.end > sp.start
    });

    // A line the terminal wrapped at the edge reads on into the next row as one line.
    let mut row = GridRow::new(line_text, line_spans, TERMINAL_FONT).wraps(row_data.wrapped);
    // Tint only cells the row actually has: a full-row selection must stop at the grid's right
    // edge, not paint into the scrollbar gutter.
    let cols = row_data.cells.len() as u16;
    for span in &row_data.bg_spans {
        let (start, end) = fill_range(span.start_col, span.end_col, cols);
        if let Some(bg) = span.color {
            row = row.fill(start, end, color(bg));
        }
        if span.selected {
            row = row.fill(start, end, selection);
        }
    }
    for (col, width, text, style, fg) in pinned {
        row = row.cell(col, width, text, style, fg);
    }
    row.shape(shape)
}

pub(super) fn cell_fg_color(cell: &RenderedCell) -> Color {
    let c = color(cell.fg);
    if cell.flags.contains(CellFlags::FAINT) {
        c.alpha(0.55)
    } else {
        c
    }
}

fn single_char(s: &str) -> Option<char> {
    let mut it = s.chars();
    let ch = it.next()?;
    it.next().is_none().then_some(ch)
}

fn is_grid_safe_monospaced(s: &str) -> bool {
    let Some(ch) = single_char(s) else { return false };
    ch.is_ascii_graphic() || ch == ' ' || ('\u{00A0}'..='\u{024F}').contains(&ch)
}

/// A background run's columns clamped to the row's real cells.
fn fill_range(start: u16, end: u16, cols: u16) -> (u16, u16) {
    (start.min(cols), end.min(cols))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_full_row_selection_fill_stops_at_the_last_cell() {
        assert_eq!(super::fill_range(0, 99, 4), (0, 4));
        assert_eq!(super::fill_range(3, 99, 4), (3, 4));
        assert_eq!(super::fill_range(9, 99, 4), (4, 4));
    }
}
