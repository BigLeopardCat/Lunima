//! Document plugins consume bytes already authorized and read by the host.

use std::borrow::Cow;

pub const MAX_ATTACHMENT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_EXCERPT_BYTES: usize = 32 * 1024;

#[derive(Debug, Default)]
pub struct TextExcerpt {
    text: String,
    truncated: bool,
}

impl TextExcerpt {
    pub fn push(&mut self, text: &str) {
        if self.truncated {
            return;
        }
        let remaining = MAX_EXCERPT_BYTES - self.text.len();
        self.truncated = remaining < text.len();
        self.text
            .push_str(&text[..text.floor_char_boundary(remaining.min(text.len()))]);
    }

    pub fn is_truncated(&self) -> bool {
        self.truncated
    }

    pub fn mark_truncated(&mut self) {
        self.truncated = true;
    }

    pub fn into_parts(self) -> (String, bool) {
        (self.text, self.truncated)
    }
}

/// Extracts text from a document supplied as authorized bytes by the host.
pub trait DocumentReader: Send + Sync {
    fn extensions(&self) -> &'static [&'static str];
    fn media_type(&self) -> &'static str;
    fn read(&self, bytes: &[u8]) -> Result<TextExcerpt, String>;
}

pub fn decode_unicode(bytes: &[u8]) -> Option<Cow<'_, str>> {
    match bytes {
        [0xff, 0xfe, utf16 @ ..] | [0xfe, 0xff, utf16 @ ..] => {
            let words = utf16.chunks_exact(2);
            if !words.remainder().is_empty() {
                return None;
            }
            let little_endian = bytes[0] == 0xff;
            char::decode_utf16(words.map(|word| {
                let pair = [word[0], word[1]];
                if little_endian {
                    u16::from_le_bytes(pair)
                } else {
                    u16::from_be_bytes(pair)
                }
            }))
            .collect::<Result<String, _>>()
            .ok()
            .map(Cow::Owned)
        }
        _ => std::str::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
            .ok()
            .map(Cow::Borrowed),
    }
}

#[derive(Default)]
pub struct DocumentReaders {
    readers: Vec<Box<dyn DocumentReader>>,
}

impl DocumentReaders {
    /// Registers extension names without their leading dot.
    pub fn register(&mut self, reader: impl DocumentReader + 'static) -> Result<(), String> {
        for extension in reader.extensions() {
            if self.resolve(extension).is_some() {
                return Err(format!(
                    "A document reader is already registered for {extension}"
                ));
            }
        }
        self.readers.push(Box::new(reader));
        Ok(())
    }

    pub fn extensions(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.readers
            .iter()
            .flat_map(|reader| reader.extensions().iter().copied())
    }

    pub fn resolve(&self, extension: &str) -> Option<&dyn DocumentReader> {
        self.readers
            .iter()
            .find(|reader| {
                reader
                    .extensions()
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(extension))
            })
            .map(Box::as_ref)
    }
}
