//! Bounded, read-only extraction from a user-selected file's bytes.

use std::{io::Cursor, path::Path, sync::OnceLock};

use image::{ImageDecoder, ImageFormat, ImageReader, Limits};
use lunima_attachment_api::{DocumentReaders, TextExcerpt, decode_unicode};

pub(crate) use lunima_attachment_api::MAX_ATTACHMENT_BYTES;

#[derive(Debug)]
pub(crate) enum AttachmentContent {
    Text {
        text: String,
        truncated: bool,
        mime_type: &'static str,
    },
    Image {
        mime_type: &'static str,
    },
}

pub(crate) fn read_attachment(name: &str, bytes: &[u8]) -> Result<AttachmentContent, String> {
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err("Attachment exceeds the 8 MiB file limit".into());
    }
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "png" => read_image(bytes, ImageFormat::Png, "image/png"),
        "jpg" | "jpeg" => read_image(bytes, ImageFormat::Jpeg, "image/jpeg"),
        "doc" | "docm" | "xls" | "xlsb" | "xlsm" => {
            Err("Unsupported Office format. Supported formats are DOCX and XLSX".into())
        }
        "ppt" | "pptx" | "odt" | "ods" | "gif" | "webp" | "bmp" | "heic" | "avif" | "svg"
        | "tif" | "tiff" => {
            Err("Unsupported attachment format. Use DOCX, XLSX, PNG, JPEG, or plain text".into())
        }
        _ => {
            if let Some(reader) = document_readers().resolve(&extension) {
                reader
                    .read(bytes)
                    .map(|excerpt| text_attachment(excerpt, reader.media_type()))
            } else if matches!(extension.as_str(), "docx" | "xlsx" | "pdf") {
                Err("Enable the document plugin to read PDF, DOCX, or XLSX files".into())
            } else {
                read_lines(bytes)
            }
        }
    }
}

fn document_readers() -> &'static DocumentReaders {
    static READERS: OnceLock<DocumentReaders> = OnceLock::new();
    READERS.get_or_init(|| {
        let readers = DocumentReaders::default();
        #[cfg(feature = "document-plugins")]
        let readers = {
            let mut readers = readers;
            lunima_document_plugin::register(&mut readers)
                .expect("bundled document readers have distinct extensions");
            readers
        };
        readers
    })
}

fn read_image(
    bytes: &[u8],
    format: ImageFormat,
    mime_type: &'static str,
) -> Result<AttachmentContent, String> {
    if image::guess_format(bytes).ok() != Some(format) {
        return Err("Image data does not match the PNG or JPEG filename".into());
    }
    // Some decoders can read pixels from a file with a missing end marker.
    // Require a complete PNG or JPEG before relaying the original bytes.
    let end_marker: &[u8] = match format {
        ImageFormat::Png => b"\x00\x00\x00\x00IEND\xaeB\x60\x82",
        ImageFormat::Jpeg => b"\xff\xd9",
        _ => unreachable!(),
    };
    if !bytes.ends_with(end_marker) {
        return Err("Image data is truncated or malformed".into());
    }

    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader
        .into_decoder()
        .map_err(|error| format!("Could not read image: {error}"))?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > 16_777_216 {
        return Err("Image exceeds the 16 megapixel limit".into());
    }
    let mut pixels = vec![0; decoder.total_bytes() as usize];
    decoder
        .read_image(&mut pixels)
        .map_err(|error| format!("Could not read image: {error}"))?;
    Ok(AttachmentContent::Image { mime_type })
}

fn read_lines(bytes: &[u8]) -> Result<AttachmentContent, String> {
    let invalid = || "Unrecognized binary data or unsupported text encoding".to_owned();
    let text = decode_unicode(bytes).ok_or_else(invalid)?;
    if text.chars().any(|character| {
        character.is_control() && !matches!(character, '\r' | '\n' | '\t' | '\u{000c}')
    }) {
        return Err(invalid());
    }
    let mut excerpt = TextExcerpt::default();
    let mut remaining = text.as_ref();
    let mut line = 1;
    while !remaining.is_empty() && !excerpt.is_truncated() {
        let end = remaining
            .find(['\r', '\n'])
            .map_or(remaining.len(), |index| {
                if remaining[index..].starts_with("\r\n") {
                    index + 2
                } else {
                    index + 1
                }
            });
        excerpt.push(&format!("{line} | "));
        excerpt.push(&remaining[..end]);
        remaining = &remaining[end..];
        line += 1;
    }
    Ok(text_attachment(excerpt, "text/plain"))
}

fn text_attachment(excerpt: TextExcerpt, mime_type: &'static str) -> AttachmentContent {
    let (text, truncated) = excerpt.into_parts();
    AttachmentContent::Text {
        text,
        truncated,
        mime_type,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, Rgb, RgbImage};
    use lunima_attachment_api::MAX_EXCERPT_BYTES;

    #[test]
    fn reads_source_with_original_newline_boundaries() {
        let bytes = "fn main() {\r\n\t// 中文\n}\r// end".as_bytes();
        let result = read_attachment("main.RS", bytes).unwrap();
        assert!(matches!(
            result,
            AttachmentContent::Text { text, truncated: false, mime_type: "text/plain" }
                if text == "1 | fn main() {\r\n2 | \t// 中文\n3 | }\r4 | // end"
        ));
    }

    #[test]
    fn decodes_utf16_and_caps_excerpt_at_a_unicode_boundary() {
        let mut utf16_bom = vec![0xff, 0xfe];
        utf16_bom.extend("中文\r\n✓".encode_utf16().flat_map(u16::to_le_bytes));
        let result = read_attachment("notes.txt", &utf16_bom).unwrap();
        assert!(matches!(
            result,
            AttachmentContent::Text { text, truncated: false, .. }
                if text == "1 | 中文\r\n2 | ✓"
        ));

        let text = "中".repeat(MAX_EXCERPT_BYTES);
        let result = read_attachment("notes.txt", text.as_bytes()).unwrap();
        assert!(matches!(
            result,
            AttachmentContent::Text { text, truncated: true, .. }
                if text.len() <= MAX_EXCERPT_BYTES && text.ends_with('中')
        ));
    }

    #[test]
    fn rejects_binary_unsupported_and_oversized_files() {
        assert!(
            read_attachment("renamed.txt", b"\x00hello")
                .unwrap_err()
                .contains("binary")
        );
        assert!(
            read_attachment("legacy.xls", b"hello")
                .unwrap_err()
                .contains("Unsupported Office format")
        );
        assert!(
            read_attachment("notes.txt", &vec![0; MAX_ATTACHMENT_BYTES + 1])
                .unwrap_err()
                .contains("8 MiB")
        );
    }

    #[cfg(not(feature = "document-plugins"))]
    #[test]
    fn host_without_document_plugin_reports_unavailable_formats() {
        for name in ["shipment.pdf", "schedule.docx", "inventory.xlsx"] {
            assert!(
                read_attachment(name, b"placeholder")
                    .unwrap_err()
                    .contains("Enable the document plugin")
            );
        }
    }

    #[test]
    fn verifies_native_images_before_the_original_bytes_can_be_sent() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(2, 3, Rgb([200, 40, 90])));
        for (name, format, mime_type) in [
            ("photo.PNG", ImageFormat::Png, "image/png"),
            ("photo.JPEG", ImageFormat::Jpeg, "image/jpeg"),
        ] {
            let mut bytes = Cursor::new(Vec::new());
            image.write_to(&mut bytes, format).unwrap();
            let bytes = bytes.into_inner();
            let result = read_attachment(name, &bytes).unwrap();
            assert!(matches!(
                result,
                AttachmentContent::Image { mime_type: actual } if actual == mime_type
            ));
            assert!(read_attachment(name, &bytes[..bytes.len() - 1]).is_err());
            assert!(read_attachment(name, b"plain text").is_err());
        }
    }
}
