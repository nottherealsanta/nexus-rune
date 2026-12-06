//! Locate GFM tables and extract the plain text copied by the table action.

use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

#[derive(Debug, PartialEq)]
pub struct Table {
    pub range: Range<usize>,
    pub tsv: String,
}

pub fn tables(source: &str) -> Vec<Table> {
    let parser = Parser::new_ext(source, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH);
    let mut tables = Vec::new();
    let mut current: Option<Table> = None;
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut cell: Option<String> = None;
    for (event, range) in parser.into_offset_iter() {
        match event {
            Event::Start(Tag::Table(_)) => {
                current = Some(Table { range: range.clone(), tsv: String::new() });
                rows.clear();
            }
            Event::End(TagEnd::Table) if current.is_some() => {
                let mut table = current.take().unwrap();
                table.range.end = range.end;
                table.tsv = rows.iter().map(|row| row.join("\t")).collect::<Vec<_>>().join("\n");
                tables.push(table);
            }
            Event::Start(Tag::TableHead | Tag::TableRow) if current.is_some() => rows.push(Vec::new()),
            Event::Start(Tag::TableCell) if current.is_some() => cell = Some(String::new()),
            Event::End(TagEnd::TableCell) if current.is_some() => {
                if let (Some(row), Some(value)) = (rows.last_mut(), cell.take()) { row.push(value); }
            }
            Event::Text(value) | Event::Code(value) | Event::InlineMath(value) | Event::DisplayMath(value) if cell.is_some() => {
                cell.as_mut().unwrap().push_str(&value.replace(['\t', '\r', '\n'], " "));
            }
            Event::SoftBreak | Event::HardBreak if cell.is_some() => cell.as_mut().unwrap().push(' '),
            Event::FootnoteReference(value) if cell.is_some() => cell.as_mut().unwrap().push_str(&value),
            _ => {}
        }
    }
    tables
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_plain_cells_and_ignores_fenced_tables() {
        let source = "before\n\n| **Name** | Link |\n| --- | --- |\n| a\\|b | [x](https://example.com) |\n\n```\n| no | table |\n| --- | --- |\n```";
        let found = tables(source);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].tsv, "Name\tLink\na|b\tx");
        assert!(source[found[0].range.clone()].starts_with("| **Name**"));
    }
}
