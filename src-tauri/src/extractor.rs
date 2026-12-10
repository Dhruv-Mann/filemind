use std::fs::File;
use std::io::Read;
use std::path::Path;
use tracing::{info, warn};

use crate::error::{AppError, AppResult};

const MAX_CHAR_LIMIT: usize = 2000;
/// Plain-text files: only the head of the file is needed for a 2,000 char snippet.
const MAX_TEXT_READ_BYTES: u64 = 64 * 1024;
/// PDFs are parsed fully in memory; skip text extraction for very large ones.
const MAX_PDF_BYTES: u64 = 50 * 1024 * 1024;
/// Upper bound for the decompressed word/document.xml we are willing to read.
const MAX_DOCX_XML_BYTES: u64 = 8 * 1024 * 1024;

/// Extract raw text (up to 2,000 characters) or metadata based on extension.
/// Parser failures (corrupt, encrypted or oversized documents) fall back to metadata so the
/// file can still be classified instead of being silently skipped.
pub fn extract_content(path: &Path) -> AppResult<String> {
    if !path.is_file() {
        return Err(AppError::Extraction(format!(
            "File does not exist: {}",
            path.display()
        )));
    }

    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    let parsed = match extension.as_str() {
        "txt" | "md" | "json" | "csv" | "log" | "yaml" | "yml" | "xml" | "html" | "htm" | "rtf" => {
            Some(extract_text_file(path))
        }
        "pdf" => Some(extract_pdf_file(path)),
        "docx" => Some(extract_docx_file(path)),
        "png" | "jpg" | "jpeg" | "webp" | "gif" => Some(extract_image_metadata(path)),
        _ => None,
    };

    let raw_text = match parsed {
        Some(Ok(text)) if !text.trim().is_empty() => text,
        Some(Ok(_)) => extract_fallback_metadata(path)?,
        Some(Err(e)) => {
            warn!(path = %path.display(), error = %e, "Content parser failed, falling back to metadata");
            extract_fallback_metadata(path)?
        }
        None => extract_fallback_metadata(path)?,
    };

    // Truncate to first 2,000 characters safely (respecting UTF-8 char boundaries)
    let truncated: String = raw_text.chars().take(MAX_CHAR_LIMIT).collect();
    info!(
        path = %path.display(),
        extracted_len = raw_text.len(),
        truncated_len = truncated.len(),
        "Extracted content successfully"
    );

    Ok(truncated)
}

/// Extract plain text from the beginning of a text-like file
fn extract_text_file(path: &Path) -> AppResult<String> {
    let mut buffer = Vec::new();
    File::open(path)?
        .take(MAX_TEXT_READ_BYTES)
        .read_to_end(&mut buffer)?;
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

/// Extract text from PDF files using pdf-extract.
/// pdf-extract is known to panic on some malformed PDFs, so the call is isolated.
fn extract_pdf_file(path: &Path) -> AppResult<String> {
    let size = std::fs::metadata(path)?.len();
    if size > MAX_PDF_BYTES {
        return Err(AppError::Extraction(format!(
            "PDF too large for text extraction ({} MB)",
            size / (1024 * 1024)
        )));
    }

    let bytes = std::fs::read(path)?;
    match std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&bytes)) {
        Ok(Ok(text)) => Ok(text),
        Ok(Err(e)) => Err(AppError::Extraction(format!(
            "Failed to parse PDF {}: {}",
            path.display(),
            e
        ))),
        Err(_) => Err(AppError::Extraction(format!(
            "PDF parser crashed on {}",
            path.display()
        ))),
    }
}

/// Extract text from DOCX files by reading word/document.xml inside the zip archive
fn extract_docx_file(path: &Path) -> AppResult<String> {
    let file = File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| AppError::Extraction(format!("Invalid DOCX archive {}: {}", path.display(), e)))?;

    let doc_xml = archive.by_name("word/document.xml").map_err(|e| {
        AppError::Extraction(format!("Missing word/document.xml in DOCX {}: {}", path.display(), e))
    })?;

    let mut raw = Vec::new();
    doc_xml.take(MAX_DOCX_XML_BYTES).read_to_end(&mut raw)?;
    let xml_content = String::from_utf8_lossy(&raw);

    Ok(docx_xml_to_text(&xml_content))
}

/// Collect the text of `<w:t>` runs, separating paragraphs with newlines.
fn docx_xml_to_text(xml: &str) -> String {
    let mut text_buf = String::new();
    let mut in_tag = false;
    let mut tag_buf = String::new();
    let mut capture_text = false;
    let mut run_buf = String::new();

    for c in xml.chars() {
        if c == '<' {
            in_tag = true;
            tag_buf.clear();
            continue;
        }
        if c == '>' {
            in_tag = false;
            let self_closing = tag_buf.ends_with('/');
            let (closing, name_part) = match tag_buf.strip_prefix('/') {
                Some(rest) => (true, rest),
                None => (false, tag_buf.as_str()),
            };
            let name = name_part
                .split(|ch: char| ch.is_whitespace() || ch == '/')
                .next()
                .unwrap_or("");

            match (name, closing) {
                ("w:t", false) if !self_closing => {
                    capture_text = true;
                    run_buf.clear();
                }
                ("w:t", true) => {
                    capture_text = false;
                    text_buf.push_str(&decode_xml_entities(&run_buf));
                    run_buf.clear();
                }
                ("w:tab", _) => text_buf.push('\t'),
                ("w:br", _) | ("w:cr", _) => text_buf.push('\n'),
                ("w:p", true) => text_buf.push('\n'),
                _ => {}
            }
            continue;
        }
        if in_tag {
            tag_buf.push(c);
        } else if capture_text {
            run_buf.push(c);
        }
    }

    text_buf
}

fn decode_xml_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Extract metadata for image files
fn extract_image_metadata(path: &Path) -> AppResult<String> {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown_image".to_string());

    let metadata = std::fs::metadata(path)?;
    let size_kb = metadata.len() / 1024;

    Ok(format!(
        "Image File: {}\nSize: {} KB\nType: Image Asset",
        file_name, size_kb
    ))
}

/// Fallback metadata for unrecognized or unparseable file types
fn extract_fallback_metadata(path: &Path) -> AppResult<String> {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown_file".to_string());

    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_else(|| "none".to_string());

    let metadata = std::fs::metadata(path)?;
    let size_kb = metadata.len() / 1024;

    Ok(format!(
        "Generic File: {}\nExtension: {}\nSize: {} KB",
        file_name, ext, size_kb
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_text_extraction() {
        let dir = tempdir().unwrap();
        let txt_path = dir.path().join("hello.txt");
        std::fs::write(&txt_path, "Hello, world! This is a test file.").unwrap();

        let result = extract_content(&txt_path).expect("Extract content");
        assert!(result.contains("Hello, world!"));
    }

    #[test]
    fn test_corrupt_pdf_falls_back_to_metadata() {
        let dir = tempdir().unwrap();
        let pdf = dir.path().join("broken.pdf");
        std::fs::write(&pdf, b"%PDF-1.7 this is not really a pdf").unwrap();

        let result = extract_content(&pdf).expect("Corrupt PDF must not fail the pipeline");
        assert!(result.contains("Generic File: broken.pdf"));
    }

    #[test]
    fn test_docx_xml_parsing() {
        let xml = r#"<w:document><w:body><w:tbl><w:tr><w:tc><w:p><w:r><w:t>Tom &amp; Jerry</w:t></w:r><w:r><w:tab/><w:t xml:space="preserve">Invoice</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p><w:r><w:t>Total</w:t></w:r></w:p></w:body></w:document>"#;
        assert_eq!(docx_xml_to_text(xml), "Tom & Jerry\tInvoice\nTotal\n");
    }
}
