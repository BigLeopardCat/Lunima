use lopdf::{DecompressError, Document, Error, LoadOptions};
use lunima_attachment_api::TextExcerpt;

const MAX_STREAM_BYTES: usize = 4 * 1024 * 1024;
const MAX_PAGES: usize = 64;

pub(super) fn read_pdf(bytes: &[u8]) -> Result<TextExcerpt, String> {
    if !bytes[..bytes.len().min(1024)]
        .windows(5)
        .any(|prefix| prefix == b"%PDF-")
    {
        return Err("Attachment is not a PDF document".into());
    }
    let document = Document::load_mem_with_options(
        bytes,
        LoadOptions {
            strict: true,
            ..LoadOptions::with_max_decompressed_size(MAX_STREAM_BYTES)
        },
    )
    .map_err(|error| format!("Could not read PDF: {}", error_message(error)))?;
    if document.trailer.has(b"Encrypt") || document.was_encrypted() {
        return Err("Encrypted PDF files are unsupported".into());
    }
    let pages = document.page_iter().take(MAX_PAGES + 1).count();
    if pages == 0 {
        return Err("PDF has no readable pages".into());
    }

    let mut excerpt = TextExcerpt::default();
    let mut has_text = false;
    for page in 1..=pages.min(MAX_PAGES) as u32 {
        let text = document
            .extract_text_with_limit(&[page], MAX_STREAM_BYTES)
            .map_err(|error| format!("Could not read PDF page {page}: {}", error_message(error)))?;
        excerpt.push(&format!("Page {page}\n"));
        if text.trim().is_empty() {
            excerpt.push("[No extractable text on this page]\n");
        } else {
            has_text = true;
            excerpt.push(text.trim_end_matches(['\r', '\n']));
            excerpt.push("\n");
        }
        if excerpt.is_truncated() {
            break;
        }
    }
    if !has_text {
        return Err(
            "PDF has no extractable text in the inspected pages. It may be scanned or image-only"
                .into(),
        );
    }
    if pages > MAX_PAGES {
        excerpt.mark_truncated();
    }
    Ok(excerpt)
}

fn error_message(error: Error) -> String {
    match error {
        Error::Decompress(DecompressError::MemoryLimitExceeded { .. }) => {
            "PDF exceeds the 4 MiB decoded data limit".into()
        }
        _ => error.to_string(),
    }
}
