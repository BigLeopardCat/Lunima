mod excel;
mod word;

use std::{
    collections::HashMap,
    io::{Cursor, Read},
};

use lunima_attachment_api::decode_unicode;
use quick_xml::{
    Reader, XmlVersion,
    escape::resolve_predefined_entity,
    events::{BytesStart, Event},
};
use zip::{ZipArchive, result::ZipError};

pub(super) use excel::read_excel;
pub(super) use word::read_word;

const MAX_PART_BYTES: usize = 16 * 1024 * 1024;
const MAX_EXPANDED_BYTES: usize = 32 * 1024 * 1024;
const MAX_PACKAGE_PARTS: usize = 2048;
const MAX_XML_DEPTH: usize = 96;

struct Package<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    remaining: usize,
}

impl<'a> Package<'a> {
    fn open(bytes: &'a [u8]) -> Result<Self, String> {
        if bytes.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") {
            return Err("Office file is encrypted or uses an older binary format".into());
        }
        let zip = ZipArchive::new(Cursor::new(bytes)).map_err(office_zip_error)?;
        if zip.len() > MAX_PACKAGE_PARTS {
            return Err("Office archive has too many parts".into());
        }
        Ok(Self {
            zip,
            remaining: MAX_EXPANDED_BYTES,
        })
    }

    fn read(&mut self, path: &str) -> Result<Vec<u8>, String> {
        let mut file = self.zip.by_name(path).map_err(office_zip_error)?;
        if file.encrypted() {
            return Err("Office archive contains an encrypted part".into());
        }
        let limit = self.remaining.min(MAX_PART_BYTES);
        if file.size() > limit as u64 {
            return Err("Office file exceeds the expanded data limit".into());
        }
        let mut data = Vec::with_capacity(file.size() as usize);
        file.by_ref()
            .take(limit as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|_| "Office archive contains a damaged part")?;
        if data.len() > limit {
            return Err("Office file exceeds the expanded data limit".into());
        }
        if data.len() as u64 != file.size() {
            return Err("Office archive contains a truncated part".into());
        }
        self.remaining -= data.len();
        Ok(data)
    }

    fn main_part(&mut self, expected_content_type: &str) -> Result<String, String> {
        let relationships = self.relationships(None)?;
        let document = unique_relationship(&relationships, "officeDocument")?
            .ok_or("Office archive has no main document")?;
        let path = document.path(None)?;
        let mut content_type_matches = false;
        visit_xml(
            &self.read("[Content_Types].xml")?,
            b"Types",
            |tags, event| {
                if let Element::Start(tag) = event
                    && tags.len() == 2
                    && tags[1] == b"Override"
                    && let Some(part_name) = attribute(tag, b"PartName")?
                    && part_name.strip_prefix('/') == Some(path.as_str())
                {
                    content_type_matches =
                        attribute(tag, b"ContentType")?.as_deref() == Some(expected_content_type);
                }
                Ok(())
            },
        )?;
        if !content_type_matches {
            return Err("Office document does not match its expected DOCX or XLSX format".into());
        }
        Ok(path)
    }

    fn relationships(
        &mut self,
        owner: Option<&str>,
    ) -> Result<HashMap<String, Relationship>, String> {
        let path = match owner {
            Some(owner) => {
                let (directory, basename) = owner.rsplit_once('/').unwrap_or(("", owner));
                if directory.is_empty() {
                    format!("_rels/{basename}.rels")
                } else {
                    format!("{directory}/_rels/{basename}.rels")
                }
            }
            None => "_rels/.rels".into(),
        };
        let mut relationships = HashMap::new();
        visit_xml(&self.read(&path)?, b"Relationships", |tags, event| {
            if let Element::Start(tag) = event
                && tags.len() == 2
                && tags[1] == b"Relationship"
            {
                let id = required_attribute(tag, b"Id")?;
                let relationship = Relationship {
                    kind: required_attribute(tag, b"Type")?,
                    target: required_attribute(tag, b"Target")?,
                    external: attribute(tag, b"TargetMode")?.as_deref() == Some("External"),
                };
                if relationships.insert(id, relationship).is_some() {
                    return Err("Office archive contains duplicate relationship IDs".into());
                }
                if relationships.len() > MAX_PACKAGE_PARTS {
                    return Err("Office archive has too many relationships".into());
                }
            }
            Ok(())
        })?;
        Ok(relationships)
    }
}

fn office_zip_error(error: ZipError) -> String {
    match error {
        ZipError::UnsupportedArchive(ZipError::PASSWORD_REQUIRED) => {
            "Office archive contains an encrypted part".into()
        }
        _ => format!("Could not read Office archive: {error}"),
    }
}

struct Relationship {
    kind: String,
    target: String,
    external: bool,
}

fn unique_relationship<'a>(
    relationships: &'a HashMap<String, Relationship>,
    kind: &str,
) -> Result<Option<&'a Relationship>, String> {
    let mut matched = relationships
        .values()
        .filter(|relation| relation.has_type(kind));
    let result = matched.next();
    if matched.next().is_some() {
        return Err(format!(
            "Office archive has more than one {kind} relationship"
        ));
    }
    Ok(result)
}

impl Relationship {
    fn has_type(&self, kind: &str) -> bool {
        const BASES: [&str; 2] = [
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/",
            "http://purl.oclc.org/ooxml/officeDocument/relationships/",
        ];
        BASES
            .iter()
            .any(|base| self.kind.strip_prefix(base) == Some(kind))
    }

    fn path(&self, owner: Option<&str>) -> Result<String, String> {
        if self.external || self.target.contains(['\\', ':', '?', '#']) {
            return Err("Office document links to an unsupported external or invalid part".into());
        }
        let mut parts: Vec<&str> = if self.target.starts_with('/') {
            Vec::new()
        } else {
            owner
                .and_then(|owner| owner.rsplit_once('/'))
                .map(|(directory, _)| directory.split('/').collect())
                .unwrap_or_default()
        };
        for part in self.target.trim_start_matches('/').split('/') {
            match part {
                "." => {}
                ".." if parts.pop().is_some() => {}
                "" | ".." => return Err("Office relationship has an invalid part path".into()),
                part => parts.push(part),
            }
        }
        Ok(parts.join("/"))
    }
}

enum Element<'a> {
    Start(&'a BytesStart<'a>),
    End,
    Text(&'a str),
}

fn visit_xml(
    data: &[u8],
    root: &[u8],
    mut visit: impl FnMut(&[Vec<u8>], Element<'_>) -> Result<(), String>,
) -> Result<(), String> {
    let text = decode_unicode(data).ok_or("Office part has invalid XML text encoding")?;
    if text
        .chars()
        .any(|character| character < ' ' && !matches!(character, '\r' | '\n' | '\t'))
    {
        return Err("Office part has invalid XML characters".into());
    }
    let mut xml = Reader::from_str(&text);
    xml.config_mut().expand_empty_elements = true;
    let mut tags = Vec::new();
    let mut found_root = false;
    loop {
        match xml.read_event().map_err(xml_error)? {
            Event::Start(tag) => {
                if tags.is_empty() {
                    if found_root || tag.local_name().as_ref().as_bytes() != root {
                        return Err("Office part has an unexpected XML root".into());
                    }
                    found_root = true;
                }
                if tags.len() == MAX_XML_DEPTH {
                    return Err("Office XML exceeds the nesting limit".into());
                }
                tags.push(tag.local_name().as_ref().as_bytes().to_vec());
                visit(&tags, Element::Start(&tag))?;
            }
            Event::End(_) => {
                visit(&tags, Element::End)?;
                tags.pop();
            }
            Event::Text(text) => {
                let text = text.xml10_content();
                if tags.is_empty() && !text.trim().is_empty() {
                    return Err("Office part has unexpected text outside the XML root".into());
                }
                visit(&tags, Element::Text(&text))?;
            }
            Event::CData(text) => {
                if tags.is_empty() {
                    return Err("Office part has unexpected data outside the XML root".into());
                }
                visit(&tags, Element::Text(&text.xml10_content()))?;
            }
            Event::GeneralRef(reference) => {
                if tags.is_empty() {
                    return Err(
                        "Office part has an unexpected reference outside the XML root".into(),
                    );
                }
                if let Some(character) = reference.resolve_char_ref().map_err(xml_error)? {
                    visit(&tags, Element::Text(character.encode_utf8(&mut [0; 4])))?;
                } else {
                    let entity = resolve_predefined_entity(&reference.xml10_content())
                        .ok_or("Office XML contains an unsupported entity")?;
                    visit(&tags, Element::Text(entity))?;
                }
            }
            Event::DocType(_) => return Err("Office XML document types are unsupported".into()),
            Event::Eof if found_root && tags.is_empty() => return Ok(()),
            Event::Eof => return Err("Office archive contains incomplete XML".into()),
            _ => {}
        }
    }
}

fn xml_error(error: quick_xml::Error) -> String {
    format!("Could not read Office XML: {error}")
}

fn attribute(tag: &BytesStart<'_>, name: &[u8]) -> Result<Option<String>, String> {
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(|_| "Office XML contains a malformed attribute")?;
        if attribute.key.local_name().as_ref().as_bytes() == name {
            return Ok(Some(
                attribute
                    .normalized_value(XmlVersion::Implicit1_0)
                    .map_err(xml_error)?
                    .into_owned(),
            ));
        }
    }
    Ok(None)
}

fn required_attribute(tag: &BytesStart<'_>, name: &[u8]) -> Result<String, String> {
    attribute(tag, name)?.ok_or_else(|| "Office XML is missing a required attribute".into())
}
