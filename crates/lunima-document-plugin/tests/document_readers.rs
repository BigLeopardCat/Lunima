use std::io::{Cursor, Write};

use lopdf::{Document, EncryptionState, EncryptionVersion, Object, Permissions};
use lunima_attachment_api::DocumentReaders;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const WORD: &[u8] = include_bytes!("fixtures/schedule.docx");
const EXCEL: &[u8] = include_bytes!("fixtures/inventory.xlsx");
const PDF: &[u8] = include_bytes!("fixtures/shipment.pdf");
const IMAGE_ONLY_PDF: &[u8] = include_bytes!("fixtures/image-only.pdf");

fn readers() -> DocumentReaders {
    let mut readers = DocumentReaders::default();
    lunima_document_plugin::register(&mut readers).unwrap();
    readers
}

fn read(extension: &str, bytes: &[u8]) -> Result<(String, bool), String> {
    readers()
        .resolve(extension)
        .unwrap()
        .read(bytes)
        .map(|excerpt| excerpt.into_parts())
}

#[test]
fn registers_only_document_formats() {
    let mut readers = readers();
    assert_eq!(
        readers.extensions().collect::<Vec<_>>(),
        ["docx", "xlsx", "pdf"]
    );
    assert!(readers.resolve("DOCX").is_some());
    assert!(readers.resolve("png").is_none());
    assert!(lunima_document_plugin::register(&mut readers).is_err());
}

#[test]
fn reads_word_paragraphs_and_table_in_document_order() {
    let (text, truncated) = read("docx", WORD).unwrap();
    assert!(!truncated);
    assert_eq!(
        text,
        "Paragraph 1 | Delivery schedule & cost\n\
         Table 1, row 1, cell 1, paragraph 2 | Material\n\
         Table 1, row 1, cell 2, paragraph 3 | Units\n\
         Table 1, row 2, cell 1, paragraph 4 | Steel\n\
         Table 1, row 2, cell 2, paragraph 5 | 7\n\
         Paragraph 6 | Closeout.\tApproved\nArchive\n"
    );
}

#[test]
fn reads_excel_values_and_cached_formula_at_sparse_coordinates() {
    let (text, truncated) = read("xlsx", EXCEL).unwrap();
    assert!(!truncated);
    assert_eq!(
        text,
        "Sheet \"Variants & costs\"\n\
         B1 | \"Unit price & cost\"\n\
         C1 | \"Tax\\nIncluded\"\n\
         B3 | 19.9\n\
         E3 | 39.8 [formula =B3*2]\n\
         G3 | TRUE\n\
         Sheet \"Archive\"\n\
         XFD1048576 | \"Far edge\"\n"
    );
}

#[test]
fn reads_pdf_pages_and_reports_image_only_pdfs() {
    let (text, truncated) = read("pdf", PDF).unwrap();
    assert!(!truncated);
    assert!(text.starts_with("Page 1\nFirst page: shipment\n"));
    assert!(text.contains("Page 2\nSecond page: confirmed\n"));
    assert!(
        read("pdf", IMAGE_ONLY_PDF)
            .unwrap_err()
            .contains("no extractable text")
    );
    assert!(read("pdf", &PDF[..PDF.len() / 2]).is_err());
}

#[test]
fn rejects_pdf_encryption_with_and_without_an_open_password() {
    for user_password in ["password", ""] {
        let mut document = Document::load_mem(PDF).unwrap();
        let id = Object::string_literal("Lunima test PDF");
        document.trailer.set("ID", vec![id.clone(), id]);
        let state = EncryptionState::try_from(EncryptionVersion::V2 {
            document: &document,
            owner_password: "owner",
            user_password,
            key_length: 128,
            permissions: Permissions::all(),
        })
        .unwrap();
        document.encrypt(&state).unwrap();
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();

        assert!(read("pdf", &bytes).unwrap_err().contains("Encrypted PDF"));
    }
}

#[test]
fn bounds_pdf_content_streams_and_word_excerpts() {
    let mut document = Document::load_mem(PDF).unwrap();
    let first_page = document.page_iter().next().unwrap();
    let stream_id = document.get_page_contents(first_page)[0];
    let stream = document
        .get_object_mut(stream_id)
        .unwrap()
        .as_stream_mut()
        .unwrap();
    stream.set_plain_content(vec![b' '; 4 * 1024 * 1024 + 1]);
    stream.compress().unwrap();
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    let error = read("pdf", &bytes).unwrap_err();
    assert!(error.contains("limit"), "{error}");

    let contents = format!(
        "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:body></w:document>",
        "中".repeat(lunima_attachment_api::MAX_EXCERPT_BYTES)
    );
    let (text, truncated) = read("docx", &replace_word_body(contents.as_bytes())).unwrap();
    assert!(truncated);
    assert!(text.starts_with("Paragraph 1 | "));
    assert!(text.len() <= lunima_attachment_api::MAX_EXCERPT_BYTES);
    assert!(text.ends_with('中'));
}

#[test]
fn rejects_damaged_mislabeled_encrypted_and_overexpanded_documents() {
    assert!(
        read("docx", EXCEL)
            .unwrap_err()
            .contains("expected DOCX or XLSX")
    );
    assert!(read("xlsx", &EXCEL[..EXCEL.len() / 2]).is_err());
    assert!(
        read("docx", b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1")
            .unwrap_err()
            .contains("encrypted")
    );
    assert!(
        read(
            "docx",
            &replace_word_body(
                b"<!DOCTYPE document [<!ENTITY a 'content'>]><document>&a;</document>"
            )
        )
        .unwrap_err()
        .contains("document types")
    );
    assert!(
        read("docx", &replace_word_body(&vec![b'A'; 17 * 1024 * 1024]))
            .unwrap_err()
            .contains("expanded data limit")
    );
}

fn replace_word_body(replacement: &[u8]) -> Vec<u8> {
    let mut docx = ZipArchive::new(Cursor::new(WORD)).unwrap();
    let mut new_docx = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for index in 0..docx.len() {
        let mut part = docx.by_index(index).unwrap();
        new_docx.start_file(part.name(), options).unwrap();
        if part.name() == "word/document.xml" {
            new_docx.write_all(replacement).unwrap();
        } else {
            std::io::copy(&mut part, &mut new_docx).unwrap();
        }
    }
    new_docx.finish().unwrap().into_inner()
}
