//! Editor status-bar model and its language/indentation pickers. Pure data so the footer and the
//! picker share one source of truth and can be tested without a runtime.

use rune::Caret;

use super::ops::{detect_indentation, Indent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picker { Language, Indent }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IndentChoice {
    #[default]
    Detect,
    Spaces(usize),
    Tabs,
}

impl IndentChoice {
    pub fn key(self) -> String {
        match self {
            IndentChoice::Detect => "detect".into(),
            IndentChoice::Spaces(n) => format!("spaces{n}"),
            IndentChoice::Tabs => "tabs".into(),
        }
    }
    pub fn label(self) -> String {
        match self {
            IndentChoice::Detect => "Detect from content".into(),
            IndentChoice::Spaces(n) => format!("Spaces: {n}"),
            IndentChoice::Tabs => "Tabs".into(),
        }
    }
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "detect" => Some(IndentChoice::Detect),
            "tabs" => Some(IndentChoice::Tabs),
            other => other.strip_prefix("spaces").and_then(|n| n.parse::<usize>().ok()).filter(|n| (1..=16).contains(n)).map(IndentChoice::Spaces),
        }
    }
    pub fn options() -> &'static [IndentChoice] {
        &[IndentChoice::Detect, IndentChoice::Spaces(2), IndentChoice::Spaces(4), IndentChoice::Spaces(8), IndentChoice::Tabs]
    }
    pub fn effective(self, text: &str) -> Indent {
        match self {
            IndentChoice::Spaces(n) => Indent::Spaces(n),
            IndentChoice::Tabs => Indent::Tabs,
            IndentChoice::Detect => detect_indentation(text).unwrap_or(Indent::Spaces(4)),
        }
    }
    pub fn indent_label(self, text: &str) -> String {
        match self.effective(text) {
            Indent::Spaces(n) => format!("Spaces: {n}"),
            Indent::Tabs => "Tabs".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding { Lf, Crlf, Mixed }

impl LineEnding {
    pub fn label(self) -> &'static str {
        match self { LineEnding::Lf => "LF", LineEnding::Crlf => "CRLF", LineEnding::Mixed => "Mixed" }
    }
}

pub fn detect_eol(text: &str) -> LineEnding {
    let bytes = text.as_bytes();
    let mut crlf = 0usize;
    let mut lf = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            if i > 0 && bytes[i - 1] == b'\r' { crlf += 1; } else { lf += 1; }
        }
    }
    match (crlf > 0, lf > 0) {
        (true, true) => LineEnding::Mixed,
        (true, false) => LineEnding::Crlf,
        _ => LineEnding::Lf,
    }
}

pub fn line_col(text: &str, focus: usize) -> (usize, usize) {
    let focus = focus.min(text.len());
    let before = &text[..focus];
    let line = 1 + before.bytes().filter(|&b| b == b'\n').count();
    let col = 1 + before.rsplit('\n').next().unwrap_or_default().chars().count();
    (line, col)
}

pub const COMMON_LANGUAGES: &[(&str, &str)] = &[
    ("plain", "Plain Text"), ("rust", "Rust"), ("python", "Python"), ("typescript", "TypeScript"),
    ("tsx", "TypeScript React"), ("javascript", "JavaScript"), ("jsx", "JavaScript React"), ("json", "JSON"),
    ("toml", "TOML"), ("yaml", "YAML"), ("markdown", "Markdown"), ("html", "HTML"), ("css", "CSS"),
    ("bash", "Shell"), ("zsh", "Shell (zsh)"), ("sql", "SQL"), ("swift", "Swift"), ("kotlin", "Kotlin"),
    ("go", "Go"), ("c", "C"), ("cpp", "C++"), ("java", "Java"), ("ruby", "Ruby"),
    ("dockerfile", "Dockerfile"), ("makefile", "Makefile"), ("php", "PHP"), ("csharp", "C#"), ("xml", "XML"),
];

pub fn language_display(id: Option<&str>) -> String {
    let Some(id) = id.filter(|s| !s.is_empty()) else { return "Plain Text".into() };
    if let Some((_, label)) = COMMON_LANGUAGES.iter().find(|(key, _)| *key == id) { return (*label).into(); }
    // Toolkit aliases: yml/yml is YAML, shellscript is Shell, make is Makefile.
    let alias = match id { "yml" => Some("yaml"), "shellscript" | "shell" => Some("bash"), "make" => Some("makefile"), "docker" => Some("dockerfile"), _ => None };
    if let Some(alias) = alias {
        if let Some((_, label)) = COMMON_LANGUAGES.iter().find(|(key, _)| *key == alias) { return (*label).into(); }
    }
    let mut chars = id.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Plain Text".into(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusModel {
    pub line: usize,
    pub col: usize,
    pub selected: usize,
    pub carets: usize,
    pub language: String,
    pub indent: String,
    pub encoding: &'static str,
    pub eol: &'static str,
}

pub fn status_model(text: &str, carets: &[Caret], language: Option<&str>, indent: IndentChoice) -> StatusModel {
    let primary_focus = carets.first().map_or(0, |c| c.focus);
    let (line, col) = line_col(text, primary_focus);
    let selected = carets.iter().map(|c| {
        let (a, b) = c.range();
        text.get(a..b).map_or(0, |s| s.chars().count())
    }).sum();
    StatusModel {
        line,
        col,
        selected,
        carets: carets.len().max(1),
        language: language_display(language),
        indent: indent.indent_label(text),
        encoding: "UTF-8",
        eol: detect_eol(text).label(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caret(a: usize, b: usize) -> Caret { Caret::selection(a, b) }

    #[test]
    fn status_model_reports_position_selection_carets_language_indent_and_endings() {
        let text = "a\n😀éz\r\nthird\r\n";
        let m = status_model(text, &[caret(2, 8), caret(0, 0)], Some("rust"), IndentChoice::Spaces(2));
        assert_eq!((m.line, m.col), (2, 3), "focus at 8 is line 2 col 3 after 😀é");
        assert_eq!(m.selected, 2);
        assert_eq!(m.carets, 2);
        assert_eq!(m.language, "Rust");
        assert_eq!(m.indent, "Spaces: 2");
        assert_eq!(m.encoding, "UTF-8");
        assert_eq!(m.eol, "Mixed");
        let plain = status_model("x", &[caret(1, 1)], None, IndentChoice::Detect);
        assert_eq!((plain.line, plain.col, plain.selected), (1, 2, 0));
        assert_eq!(plain.language, "Plain Text");
        assert_eq!(plain.eol, "LF");
    }

    #[test]
    fn indent_detect_shows_the_effective_indent_and_overrides_win() {
        let text = "if x {\n  a();\n}";
        assert_eq!(IndentChoice::Detect.indent_label(text), "Spaces: 2");
        assert_eq!(IndentChoice::Spaces(4).indent_label(text), "Spaces: 4");
        assert_eq!(IndentChoice::Tabs.indent_label(text), "Tabs");
        assert_eq!(IndentChoice::Spaces(4).effective(text), Indent::Spaces(4));
        assert_eq!(IndentChoice::Tabs.effective(text), Indent::Tabs);
        for choice in IndentChoice::options() {
            assert_eq!(IndentChoice::from_key(&choice.key()), Some(*choice));
            assert!(!choice.label().is_empty());
        }
    }

    #[test]
    fn language_names_cover_the_common_pickers_and_aliases() {
        assert_eq!(language_display(Some("tsx")), "TypeScript React");
        assert_eq!(language_display(Some("yml")), "YAML");
        assert_eq!(language_display(Some("shellscript")), "Shell");
        assert_eq!(language_display(Some("dockerfile")), "Dockerfile");
        assert_eq!(language_display(Some("plain")), "Plain Text");
        assert_eq!(COMMON_LANGUAGES.len() >= 25, true);
        for id in ["rust", "typescript", "tsx", "toml", "yaml", "dockerfile", "makefile", "bash", "sql", "swift", "kotlin"] {
            assert!(COMMON_LANGUAGES.iter().any(|(key, _)| *key == id), "{id} is offered");
        }
    }
}
