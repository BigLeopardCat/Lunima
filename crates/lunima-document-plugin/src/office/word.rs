use super::{Element, Package, visit_xml};
use lunima_attachment_api::TextExcerpt;

const WORD_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";

#[derive(Default)]
struct Table {
    number: usize,
    row: usize,
    cell: usize,
}

pub(in super::super) fn read_word(bytes: &[u8]) -> Result<TextExcerpt, String> {
    let mut package = Package::open(bytes)?;
    let path = package.main_part(WORD_CONTENT_TYPE)?;
    let mut excerpt = TextExcerpt::default();
    let mut paragraph = 0;
    let mut table_number = 0;
    let mut tables = Vec::<Table>::new();
    let mut has_body = false;

    visit_xml(&package.read(&path)?, b"document", |tags, event| {
        if tags.get(1).is_none_or(|tag| tag != b"body") {
            return Ok(());
        }
        has_body = true;
        if excerpt.is_truncated() {
            return Ok(());
        }
        let tag = tags.last().expect("body is present").as_slice();
        match (tag, event) {
            (b"tbl", Element::Start(_)) => {
                table_number += 1;
                tables.push(Table {
                    number: table_number,
                    ..Table::default()
                });
            }
            (b"tr", Element::Start(_)) => {
                if let Some(table) = tables.last_mut() {
                    table.row += 1;
                    table.cell = 0;
                }
            }
            (b"tc", Element::Start(_)) => {
                if let Some(table) = tables.last_mut() {
                    table.cell += 1;
                }
            }
            (b"p", Element::Start(_)) => {
                paragraph += 1;
                if let Some(table) = tables.last() {
                    excerpt.push(&format!(
                        "Table {}, row {}, cell {}, paragraph {paragraph} | ",
                        table.number, table.row, table.cell
                    ));
                } else {
                    excerpt.push(&format!("Paragraph {paragraph} | "));
                }
            }
            (b"p", Element::End) => excerpt.push("\n"),
            (b"tbl", Element::End) => {
                tables.pop();
            }
            (b"t", Element::Text(text)) if in_run(tags) => excerpt.push(text),
            (b"tab", Element::Start(_)) if in_run(tags) => excerpt.push("\t"),
            (b"br" | b"cr", Element::Start(_)) if in_run(tags) => excerpt.push("\n"),
            (b"noBreakHyphen", Element::Start(_)) if in_run(tags) => excerpt.push("\u{2011}"),
            (b"softHyphen", Element::Start(_)) if in_run(tags) => excerpt.push("\u{00ad}"),
            _ => {}
        }
        Ok(())
    })?;
    if !has_body {
        return Err("Word document has no body".into());
    }
    Ok(excerpt)
}

fn in_run(tags: &[Vec<u8>]) -> bool {
    tags.len() >= 3 && tags[tags.len() - 2] == b"r"
}
