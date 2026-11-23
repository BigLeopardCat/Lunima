//! Independently selectable document readers for PDF, DOCX and XLSX files.

mod office;
mod pdf;

use lunima_attachment_api::{DocumentReader, DocumentReaders, MAX_ATTACHMENT_BYTES, TextExcerpt};

pub fn register(readers: &mut DocumentReaders) -> Result<(), String> {
    let bundled = [
        Reader {
            extensions: &["docx"],
            media_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            extract: office::read_word,
        },
        Reader {
            extensions: &["xlsx"],
            media_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            extract: office::read_excel,
        },
        Reader {
            extensions: &["pdf"],
            media_type: "application/pdf",
            extract: pdf::read_pdf,
        },
    ];
    for extension in bundled.iter().flat_map(|reader| reader.extensions) {
        if readers.resolve(extension).is_some() {
            return Err(format!(
                "A document reader is already registered for {extension}"
            ));
        }
    }
    for reader in bundled {
        readers.register(reader)?;
    }
    Ok(())
}

struct Reader {
    extensions: &'static [&'static str],
    media_type: &'static str,
    extract: fn(&[u8]) -> Result<TextExcerpt, String>,
}

impl DocumentReader for Reader {
    fn extensions(&self) -> &'static [&'static str] {
        self.extensions
    }

    fn media_type(&self) -> &'static str {
        self.media_type
    }

    fn read(&self, bytes: &[u8]) -> Result<TextExcerpt, String> {
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err("Attachment exceeds the 8 MiB file limit".into());
        }
        (self.extract)(bytes)
    }
}
