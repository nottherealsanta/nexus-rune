//! A closed ``` fence with no language whose content is a Mermaid diagram draws like ```mermaid. It is
//! tagged by a pre-parse transform, so the kit still copies and maps offsets to the original source.
//! The TUI applies the same rule: do not widen it here alone.

use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
use rune_kit::{InputEdit, InputTransform};

const KINDS: [&str; 11] = ["sequenceDiagram", "classDiagram", "classDiagram-v2", "stateDiagram", "stateDiagram-v2", "erDiagram", "gantt",
    "mindmap", "timeline", "gitGraph", "journey"];

fn is_header(line: &str) -> bool {
    let line = line.strip_suffix(';').unwrap_or(line).trim_end();
    if KINDS.contains(&line) || line == "quadrantChart" { return true; }
    if let Some((kind, direction)) = line.split_once(char::is_whitespace)
        && matches!(kind, "flowchart" | "graph") { return matches!(direction.trim_start(), "TB" | "TD" | "BT" | "RL" | "LR"); }
    let Some(rest) = line.strip_prefix("pie") else { return false };
    let rest = rest.strip_prefix(" showData").unwrap_or(rest);
    rest.is_empty() || rest.strip_prefix(" title ").is_some_and(|title| !title.trim().is_empty())
}

fn is_diagram(content: &str) -> bool {
    let mut lines = content.lines().map(str::trim).filter(|l| !l.is_empty());
    lines.by_ref().find(|l| !l.starts_with("%%")).is_some_and(is_header) && lines.next().is_some()
}

/// Where `mermaid` goes after each qualifying fence's opening backticks, if `drawable` accepts it.
fn tags(source: &str, drawable: impl Fn(&str) -> bool) -> Vec<InputEdit> {
    let mut edits = Vec::new();
    if !source.contains("```") { return edits; }
    let mut open = None;
    let mut content = String::new();
    for (event, range) in Parser::new(source).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) if info.trim().is_empty() && source[range.start..].starts_with("```") => {
                open = Some(range);
                content.clear();
            }
            Event::Text(text) if open.is_some() => content.push_str(&text),
            Event::End(TagEnd::CodeBlock) => {
                let Some(range) = open.take() else { continue };
                // A closed fence has one line more than its opening line and content.
                let closed = source[range.clone()].trim_end_matches(['\r', '\n']).lines().count() == content.lines().count() + 2;
                if closed && is_diagram(&content) && drawable(&content) {
                    let ticks = source[range.start..].bytes().take_while(|b| *b == b'`').count();
                    edits.push(InputEdit::insert(range.start + ticks, "mermaid"));
                }
            }
            _ => {}
        }
    }
    edits
}

pub fn transform() -> InputTransform {
    // Keyed by the web build's late-loading renderer, so a fence kept as code is looked at again.
    InputTransform::new(|source| tags(source, rune_kit::mermaid::supported)).key(rune_kit::mermaid::web_ready_generation())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tagged(source: &str) -> usize { tags(source, |_| true).len() }
    fn fence(header: &str) -> String { format!("```\n{header}\n  A --> B\n```\n") }

    #[test]
    fn every_header_kind_is_tagged() {
        let mut headers: Vec<String> = KINDS.iter().map(|k| (*k).to_owned()).collect();
        for d in ["TB", "TD", "BT", "RL", "LR"] { headers.push(format!("flowchart {d}")); headers.push(format!("graph  {d};")); }
        headers.extend(["quadrantChart", "pie", "pie showData", "pie title Pets", "pie showData title Pets", "%% note\n\nflowchart LR"].map(str::to_owned));
        for header in headers { assert_eq!(tagged(&fence(&header)), 1, "{header}"); }
    }

    #[test]
    fn everything_else_is_left_alone() {
        for header in ["graph of results", "flowchart", "flowchart lr", "flowchart LR extra", "Timeline", "pies", "pie chart", "pie title", "%% only"] {
            assert_eq!(tagged(&fence(header)), 0, "{header}");
        }
        for source in [
            "timeline\n",
            "```\ntimeline\n```\n",
            "```text\nflowchart LR\n A-->B\n```\n",
            "```mermaid\nflowchart LR\n A-->B\n```\n",
            "```\nflowchart LR\n A-->B\n",
            "````\n```\nflowchart LR\n A-->B\n```\n",
            "````md\n```\nflowchart LR\n A-->B\n```\n````\n",
            "~~~\nflowchart LR\n A-->B\n~~~\n",
            "    ```\n    flowchart LR\n     A-->B\n    ```\n",
        ] {
            assert_eq!(tagged(source), 0, "{source}");
        }
    }

    #[test]
    fn fences_in_lists_quotes_and_longer_fences_are_tagged_in_place() {
        for source in ["- item\n\n  ```\n  flowchart LR\n  A-->B\n  ```\n", "> ```\n> flowchart LR\n> A-->B\n> ```\n", "````\nflowchart LR\nA-->B\n````"] {
            let edits = tags(source, |_| true);
            assert_eq!(edits.len(), 1, "{source}");
            assert_eq!(&source[edits[0].range.start - 3..edits[0].range.start], "```");
        }
    }

    #[test]
    fn a_diagram_that_cannot_be_drawn_stays_a_code_block() {
        assert!(tags(&fence("flowchart LR"), |_| false).is_empty());
        assert!(tags("```\nflowchart LR\n  A --> B\n```\n", rune_kit::mermaid::supported).len() == 1);
    }
}
