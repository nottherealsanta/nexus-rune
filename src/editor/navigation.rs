//! Source navigation. Rune stores byte offsets; display one-based Unicode scalar columns.
use super::*;

#[cfg(test)]
fn position(edit: &TextEdit) -> String {
    let before = &edit.text[..edit.focus];
    let line = 1 + before.bytes().filter(|&b| b == b'\n').count();
    let column = 1 + before.rsplit('\n').next().unwrap_or_default().chars().count();
    format!("Ln {line}, Col {column}")
}

fn target(input: &str) -> Option<(usize, usize)> {
    let (line, col) = input.trim().split_once(':').unwrap_or((input.trim(), "1"));
    let positive = |s: &str| s.parse::<usize>().ok().filter(|n| *n > 0);
    Some((positive(line)?, positive(col)?))
}

pub fn open(s: &mut State, tx: &mut Tx) {
    let Some(file) = active_file(s) else { return };
    let id = file.id();
    if !s.editor.bufs.contains_key(&id) { return; }
    source(s, &file);
    s.editor.find = None;
    s.editor.goto = Some((id, TextEdit::new("")));
    tx.focus("file-line", true);
}

pub(super) fn source(s: &mut State, file: &FileRef) {
    let id = file.id();
    s.toggled.remove(&format!("diff:{id}"));
    if is_markdown(&file.path) { s.toggled.insert(format!("source:{id}")); }
}

fn submit(s: &mut State, tx: &mut Tx) {
    let Some((id, input)) = &s.editor.goto else { return };
    let Some((line, col)) = target(&input.text) else { return };
    let Some(buf) = s.editor.bufs.get_mut(id) else { return };
    apply_line(buf, line, Some(col));
    buf.edit.anchor = buf.edit.focus;
    reveal_line(tx, &buf.file.path);
    s.editor.goto = None;
}

fn status_item(label: String, key: &'static str, role: &'static str, t: &Tokens) -> El {
    el().key(key).role(role).label(label.clone()).hover_fill(t.hover)
        .px(6.0).h(24.0).center().child(text(label).font(META).color(t.secondary))
}

pub(super) fn footer(s: &State, buf: &FileBuf, k: &Kit, t: &Tokens) -> El {
    let mut bar = row().key("source-status").w_full().center_y().gap(8.0).px(12.0).py(4.0).fill(t.sidebar);
    if let Some((_, input)) = s.editor.goto.as_ref().filter(|(id, _)| *id == buf.file.id()) {
        let valid = target(&input.text).is_some();
        bar = bar.child(rune_kit::TextInput::new(input).label("Go to line").placeholder("Line or line:column").text_style(BASE)
            .on_edit(|s: &mut State| &mut s.editor.goto.as_mut().expect("go to line open").1)
            .on_submit(submit).build(k).key("file-line").grow(1.0).min_w(0.0))
            .child(button("Go", valid, t).key("go-line").on_press(submit))
            .child(button("Cancel", true, t).key("cancel-line").on_press(|s: &mut State| s.editor.goto = None));
    } else {
        let id = buf.file.id();
        let lang = language_for(s, &id, &buf.file.path);
        let model = status::status_model(&buf.edit.text, &buf.edit.carets(), lang.as_deref(), indent_choice(s, &id));
        bar = bar.child(button("Find / Replace", true, t).key("find-source").on_press(open_find))
            .child(el().grow(1.0))
            .child(el().key("source-position").role("button").label("Go to line").hover_fill(t.hover)
                .px(8.0).h(24.0).center().on_press(open)
                .child(text(format!("Ln {}, Col {}", model.line, model.col)).font(META).color(t.secondary)));
        if model.selected > 0 {
            bar = bar.child(text(format!("{} selected", model.selected)).font(META).color(t.secondary).key("source-selection"));
        }
        if model.carets > 1 {
            bar = bar.child(text(format!("{} carets", model.carets)).font(META).color(t.secondary).key("source-caret-count"));
        }
        bar = bar
            .child(status_item(model.language, "source-language", "button", t)
                .on_press(|s: &mut State| { s.editor.status_picker = if s.editor.status_picker == Some(status::Picker::Language) { None } else { Some(status::Picker::Language) }; s.model.bump(); }))
            .child(status_item(model.indent, "source-indent", "button", t)
                .on_press(|s: &mut State| { s.editor.status_picker = if s.editor.status_picker == Some(status::Picker::Indent) { None } else { Some(status::Picker::Indent) }; s.model.bump(); }))
            .child(text(model.encoding).font(META).color(t.muted).px(6.0).key("source-encoding"))
            .child(text(model.eol).font(META).color(t.muted).px(6.0).key("source-eol"));
    }
    bar
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_position_round_trip() {
        let mut edit = TextEdit::new("a\n😀éz");
        (edit.anchor, edit.focus) = line_selection(&edit.text, 2, Some(3));
        assert_eq!(position(&edit), "Ln 2, Col 3");
        let m = status::status_model(&edit.text, &edit.carets(), Some("rust"), status::IndentChoice::Detect);
        assert_eq!((m.line, m.col, m.selected, m.language.as_str(), m.eol), (2, 3, 2, "Rust", "LF"));
    }
    #[test]
    fn positive_line_and_optional_column() {
        assert_eq!(target(" 8 "), Some((8, 1)));
        assert_eq!(target("2:7"), Some((2, 7)));
        for bad in ["", "0", "1:0", "-3", "2:", "3:4:5"] { assert_eq!(target(bad), None); }
    }
}
