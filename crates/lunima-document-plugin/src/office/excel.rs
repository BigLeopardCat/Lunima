use super::{Element, Package, attribute, required_attribute, unique_relationship, visit_xml};
use lunima_attachment_api::TextExcerpt;

const EXCEL_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml";
const MAX_ROWS: u32 = 1_048_576;
const MAX_COLUMNS: u32 = 16_384;
const MAX_SHARED_STRINGS: usize = 250_000;

pub(in super::super) fn read_excel(bytes: &[u8]) -> Result<TextExcerpt, String> {
    let mut package = Package::open(bytes)?;
    let workbook = package.main_part(EXCEL_CONTENT_TYPE)?;
    let workbook_relationships = package.relationships(Some(&workbook))?;
    let mut sheets = Vec::new();
    visit_xml(&package.read(&workbook)?, b"workbook", |tags, event| {
        if let Element::Start(tag) = event
            && tags.len() == 3
            && tags[1] == b"sheets"
            && tags[2] == b"sheet"
        {
            sheets.push((
                required_attribute(tag, b"name")?,
                required_attribute(tag, b"id")?,
            ));
            if sheets.len() > super::MAX_PACKAGE_PARTS {
                return Err("Excel workbook has too many sheets".into());
            }
        }
        Ok(())
    })?;
    if sheets.is_empty() {
        return Err("Excel workbook has no sheets".into());
    }
    let shared_strings = match unique_relationship(&workbook_relationships, "sharedStrings")? {
        Some(part) => read_shared_strings(&package.read(&part.path(Some(&workbook))?)?)?,
        None => Vec::new(),
    };
    let mut excerpt = TextExcerpt::default();
    for (name, id) in sheets {
        if excerpt.is_truncated() {
            break;
        }
        excerpt.push(&format!("Sheet {name:?}\n"));
        let sheet = workbook_relationships
            .get(&id)
            .ok_or("Excel worksheet is missing a relationship")?;
        if sheet.has_type("worksheet") {
            let data = package.read(&sheet.path(Some(&workbook))?)?;
            read_worksheet(&data, &shared_strings, &mut excerpt)?;
        } else if sheet.has_type("chartsheet") {
            excerpt.push("[Chart sheet has no worksheet cells]\n");
        } else {
            return Err("Excel workbook contains an unsupported sheet type".into());
        }
    }
    Ok(excerpt)
}

fn read_shared_strings(data: &[u8]) -> Result<Vec<String>, String> {
    let mut strings = Vec::new();
    let mut current = String::new();
    visit_xml(data, b"sst", |tags, event| {
        if tags.get(1).is_some_and(|tag| tag == b"si") {
            match (tags.len(), event) {
                (2, Element::End) => {
                    strings.push(std::mem::take(&mut current));
                    if strings.len() > MAX_SHARED_STRINGS {
                        return Err("Excel workbook has too many shared strings".into());
                    }
                }
                (_, Element::Text(text)) if rich_text(&tags[2..]) => current.push_str(text),
                _ => {}
            }
        }
        Ok(())
    })?;
    Ok(strings)
}

fn read_worksheet(
    data: &[u8],
    strings: &[String],
    excerpt: &mut TextExcerpt,
) -> Result<(), String> {
    let mut row = 0;
    let mut column = 0;
    let mut cell = Cell::default();
    visit_xml(data, b"worksheet", |tags, event| {
        if excerpt.is_truncated() || tags.get(1).is_none_or(|tag| tag != b"sheetData") {
            return Ok(());
        }
        match (&tags[2..], event) {
            ([row_tag], Element::Start(tag)) if row_tag == b"row" => {
                row = match attribute(tag, b"r")? {
                    Some(number) => row_number(&number)?,
                    None if row < MAX_ROWS => row + 1,
                    None => return Err("Excel worksheet exceeds the row limit".into()),
                };
                column = 0;
            }
            ([row_tag, cell_tag], Element::Start(tag)) if row_tag == b"row" && cell_tag == b"c" => {
                let reference = match attribute(tag, b"r")? {
                    Some(reference) => {
                        column = cell_column(&reference, row)?;
                        reference
                    }
                    None if column < MAX_COLUMNS => {
                        column += 1;
                        cell_reference(column, row)
                    }
                    None => return Err("Excel worksheet exceeds the column limit".into()),
                };
                cell = Cell {
                    reference,
                    kind: attribute(tag, b"t")?.unwrap_or_default(),
                    ..Cell::default()
                };
            }
            ([row_tag, cell_tag], Element::End) if row_tag == b"row" && cell_tag == b"c" => {
                cell.write(strings, excerpt)?;
                cell = Cell::default();
            }
            ([row_tag, cell_tag, field], Element::Start(_))
                if row_tag == b"row" && cell_tag == b"c" && field == b"f" =>
            {
                cell.formula = Some(String::new());
            }
            ([row_tag, cell_tag, field, tail @ ..], Element::Text(text))
                if row_tag == b"row" && cell_tag == b"c" =>
            {
                match field.as_slice() {
                    b"v" if tail.is_empty() => cell.value.push_str(text),
                    b"f" if tail.is_empty() => {
                        cell.formula.get_or_insert_with(String::new).push_str(text)
                    }
                    b"is" if rich_text(tail) => cell.value.push_str(text),
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    })
}

fn rich_text(tags: &[Vec<u8>]) -> bool {
    matches!(tags, [tag] if tag == b"t") || matches!(tags, [run, tag] if run == b"r" && tag == b"t")
}

#[derive(Default)]
struct Cell {
    reference: String,
    kind: String,
    value: String,
    formula: Option<String>,
}

impl Cell {
    fn write(&self, strings: &[String], excerpt: &mut TextExcerpt) -> Result<(), String> {
        if self.value.is_empty() && self.formula.is_none() && self.kind != "inlineStr" {
            return Ok(());
        }
        excerpt.push(&self.reference);
        excerpt.push(" | ");
        match self.kind.as_str() {
            "s" => {
                let value = self
                    .value
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| strings.get(index))
                    .ok_or("Excel cell references a missing shared string")?;
                excerpt.push(&format!("{:?}", unescape_excel_text(value)));
            }
            "inlineStr" | "str" => excerpt.push(&format!("{:?}", unescape_excel_text(&self.value))),
            "b" => excerpt.push(match self.value.as_str() {
                "0" => "FALSE",
                "1" => "TRUE",
                _ => return Err("Excel cell contains an invalid boolean".into()),
            }),
            "" | "n" | "d" | "e" => excerpt.push(&self.value),
            _ => return Err("Excel cell uses an unsupported value type".into()),
        }
        if let Some(formula) = &self.formula {
            if !self.value.is_empty() {
                excerpt.push(" ");
            }
            if formula.is_empty() {
                excerpt.push("[formula references another cell's expression]");
            } else {
                excerpt.push("[formula =");
                excerpt.push(formula);
                excerpt.push("]");
            }
        }
        excerpt.push("\n");
        Ok(())
    }
}

fn row_number(text: &str) -> Result<u32, String> {
    text.parse::<u32>()
        .ok()
        .filter(|number| (1..=MAX_ROWS).contains(number))
        .ok_or_else(|| "Excel worksheet contains an invalid row number".into())
}

fn cell_column(reference: &str, row: u32) -> Result<u32, String> {
    let invalid = || "Excel worksheet contains an invalid cell reference".to_owned();
    let (column, reference_row) = reference.split_at(
        reference
            .find(|character: char| !character.is_ascii_uppercase())
            .ok_or_else(invalid)?,
    );
    if !(1..=3).contains(&column.len()) || row_number(reference_row)? != row {
        return Err(invalid());
    }
    let number = column.bytes().fold(0, |number, letter| {
        number * 26 + u32::from(letter - b'A' + 1)
    });
    if number > MAX_COLUMNS {
        return Err(invalid());
    }
    Ok(number)
}

fn cell_reference(mut column: u32, row: u32) -> String {
    let mut letters = [b'A'; 3];
    let mut start = letters.len();
    while column > 0 {
        column -= 1;
        start -= 1;
        letters[start] += (column % 26) as u8;
        column /= 26;
    }
    let letters = std::str::from_utf8(&letters[start..]).expect("column letters are ASCII");
    format!("{letters}{row}")
}

fn unescape_excel_text(text: &str) -> std::borrow::Cow<'_, str> {
    let Some(mut first) = text.find("_x") else {
        return text.into();
    };
    let mut result = String::with_capacity(text.len());
    let mut remaining = text;
    loop {
        result.push_str(&remaining[..first]);
        remaining = &remaining[first..];
        match excel_code_unit(remaining).and_then(|first| {
            let mut after_code = &remaining[7..];
            let tail = (0xd800..=0xdbff)
                .contains(&first)
                .then(|| {
                    excel_code_unit(after_code).filter(|tail| (0xdc00..=0xdfff).contains(tail))
                })
                .flatten();
            let codepoint = if let Some(tail) = tail {
                after_code = &after_code[7..];
                0x10000 + (u32::from(first - 0xd800) << 10) + u32::from(tail - 0xdc00)
            } else {
                u32::from(first)
            };
            char::from_u32(codepoint).map(|character| (character, after_code))
        }) {
            Some((character, after_code)) => {
                result.push(character);
                remaining = after_code;
            }
            None => {
                result.push_str("_x");
                remaining = &remaining[2..];
            }
        }
        let Some(next) = remaining.find("_x") else {
            result.push_str(remaining);
            return result.into();
        };
        first = next;
    }
}

fn excel_code_unit(text: &str) -> Option<u16> {
    let body = text.strip_prefix("_x")?.get(..5)?.strip_suffix('_')?;
    u16::from_str_radix(body, 16).ok()
}
