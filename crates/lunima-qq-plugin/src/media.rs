use crate::{
    MAX_TEXT_CHARS, QqClient, QqError, QqReceipt, QqReply, QqTarget,
    api::redact_upload_urls,
    operation,
    operations::{PreparedRequest, ReceiptKind, valid_path_id},
};
use md5::{Digest, Md5};
use ring::{
    digest::{Context, SHA1_FOR_LEGACY_USE_ONLY},
    rand::{SecureRandom, SystemRandom},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Seek, SeekFrom, Write},
    time::Duration,
};
use url::Url;

const MAX_CHUNKED_SIZE: u64 = 100 * 1024 * 1024;
const FIRST_HASH_BYTES: usize = 10 * 1024 * 1024;
const MAX_PART_BYTES: u64 = 20 * 1024 * 1024;
const MAX_MARKDOWN_IMAGE_BYTES: usize = 10_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MediaFileType {
    Image = 1,
    Video = 2,
    Voice = 3,
    File = 4,
}

impl QqClient {
    /// Send a host-provided image to a guild's text channel as multipart data.
    pub fn send_channel_image(
        &self,
        channel_id: &str,
        filename: &str,
        bytes: &[u8],
        content: &str,
        reply: QqReply,
    ) -> Result<QqReceipt, QqError> {
        let path = operation("channel.send")
            .expect("internal QQ channel operation")
            .endpoint;
        if !valid_path_id(channel_id)
            || bytes.len() > MAX_MARKDOWN_IMAGE_BYTES
            || content.chars().count() > MAX_TEXT_CHARS
        {
            return Err(QqError::InvalidInput(
                "Invalid QQ channel image size, recipient, or content",
            ));
        }
        check_filename(filename)?;
        let content_type = image_type(filename, bytes).ok_or(QqError::InvalidInput(
            "QQ image extension must match its contents",
        ))?;
        let extension = content_type
            .split_once('/')
            .expect("internal image media type")
            .1;
        let mut entropy = [0; 24];
        SystemRandom::new()
            .fill(&mut entropy)
            .map_err(|_| QqError::Unavailable("Could not create a QQ multipart boundary"))?;
        let boundary = entropy
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let mut body = Vec::with_capacity(bytes.len() + content.len() + 1024);
        if !content.is_empty() {
            write_multipart_field(&mut body, &boundary, "content", content);
        }
        let field = match &reply {
            QqReply::Proactive => None,
            QqReply::Message { id, .. } => Some(("msg_id", id)),
            QqReply::Event { id } => Some(("event_id", id)),
        };
        if let Some((key, id)) = field {
            if id.is_empty() || id.len() > 512 || id.chars().any(char::is_control) {
                return Err(QqError::InvalidInput("Invalid QQ reply identifier"));
            }
            write_multipart_field(&mut body, &boundary, key, id);
        }
        write!(body, "--{boundary}\r\nContent-Disposition: form-data; name=\"file_image\"; filename=\"attachment.{extension}\"\r\nContent-Type: {content_type}\r\n\r\n").expect("writing to memory");
        body.extend_from_slice(bytes);
        write!(body, "\r\n--{boundary}--\r\n").expect("writing to memory");
        self.send_multipart(&path.replace("{channel_id}", channel_id), &boundary, &body)
    }

    /// Upload the host-authorized byte stream to a direct chat or group. The
    /// host supplies a stable reader and explicitly selects the destination.
    /// The only external upload URLs used come from QQ's prepare response.
    pub fn upload_chunked(
        &self,
        target: &QqTarget,
        file_type: MediaFileType,
        filename: &str,
        mut source: impl Read + Seek,
    ) -> Result<QqReceipt, QqError> {
        let (prepare, finish, complete, key) = match target {
            QqTarget::C2c(_) => (
                "c2c.upload_prepare",
                "c2c.upload_part_finish",
                "c2c.upload",
                "user_openid",
            ),
            QqTarget::Group(_) => (
                "group.upload_prepare",
                "group.upload_part_finish",
                "group.upload",
                "group_openid",
            ),
            _ => {
                return Err(QqError::InvalidInput(
                    "QQ chunked upload supports direct chats and groups",
                ));
            }
        };
        check_filename(filename)?;
        let source_error = |_| QqError::InvalidInput("The QQ upload source could not be read");
        let start = source.stream_position().map_err(source_error)?;
        let size = source
            .seek(SeekFrom::End(0))
            .map_err(source_error)?
            .saturating_sub(start);
        if !(1..=MAX_CHUNKED_SIZE).contains(&size) {
            return Err(QqError::InvalidInput(
                "QQ chunked file exceeds the 100 MiB local limit or is empty",
            ));
        }
        source.seek(SeekFrom::Start(start)).map_err(source_error)?;
        let (md5, sha1, md5_10m) = hashes(&mut source, size)?;
        let path = json!({(key):target.id()});
        let prepared = operation(prepare).expect("internal QQ upload operation").prepare(json!({"path":path,"body":{
            "file_type":file_type as u8,"file_name":filename,"file_size":size,"md5":md5,"sha1":sha1,"md5_10m":md5_10m
        }}))?;
        let result = self.request(&prepared)?;
        let invalid_result = || QqError::UnknownOutcome {
            trace_id: result.trace_id.clone(),
        };
        let upload_id = result.data["upload_id"]
            .as_str()
            .ok_or_else(invalid_result)?;
        let part_size = result.data["block_size"]
            .as_u64()
            .filter(|size| (1..=MAX_PART_BYTES).contains(size))
            .ok_or_else(invalid_result)?;
        let parts = upload_parts(&result.data["parts"], size.div_ceil(part_size))
            .ok_or_else(invalid_result)?;
        source.seek(SeekFrom::Start(start)).map_err(source_error)?;
        for (index, url) in parts {
            let offset = (index - 1) * part_size;
            let mut part = vec![0; (size - offset).min(part_size) as usize];
            source.read_exact(&mut part).map_err(source_error)?;
            let checksum = format!("{:x}", Md5::digest(&part));
            let block_size = part.len();
            self.put_presigned(url, "application/octet-stream", part)?;
            self.execute(
                finish,
                json!({"path":path,"body":{
                    "upload_id":upload_id,"part_index":index,"block_size":block_size,"md5":checksum
                }}),
            )?;
        }
        self.execute(
            complete,
            json!({"path":path,"body":{"upload_id":upload_id}}),
        )
    }

    /// Upload a JPEG, PNG, GIF, or WebP for use in a Markdown image reference.
    /// The short-lived COS upload and preview URLs stay inside the client.
    pub fn upload_markdown_image(
        &self,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<QqReceipt, QqError> {
        check_filename(filename)?;
        let content_type = image_type(filename, &bytes).ok_or(QqError::InvalidInput(
            "QQ Markdown image extension must match its contents",
        ))?;
        if bytes.len() > MAX_MARKDOWN_IMAGE_BYTES {
            return Err(QqError::InvalidInput(
                "QQ Markdown image exceeds the 10 MB limit",
            ));
        }
        let prepared = self.request(&media_request(
            "/v2/media-images/prepare",
            ReceiptKind::Upload,
            json!({"file_name":filename,"file_size":bytes.len(),"content_type":content_type}),
        ))?;
        let invalid_result = || QqError::UnknownOutcome {
            trace_id: prepared.trace_id.clone(),
        };
        let upload_id = prepared.data["upload_id"]
            .as_str()
            .ok_or_else(invalid_result)?;
        let url = prepared.data["presigned_url"]
            .as_str()
            .and_then(presigned_url)
            .ok_or_else(invalid_result)?;
        let expected = format!("{:x}", Md5::digest(&bytes));
        let actual = self.put_presigned(url, content_type, bytes)?;
        if !actual.is_some_and(|etag| etag.eq_ignore_ascii_case(&expected)) {
            return Err(QqError::UnknownOutcome { trace_id: None });
        }
        let mut completed = self.request(&media_request(
            "/v2/media-images/complete",
            ReceiptKind::Json,
            json!({"upload_id":upload_id,"md5":expected}),
        ))?;
        if completed.data["image_id"]
            .as_str()
            .is_none_or(str::is_empty)
            || !completed.data["url"]
                .as_str()
                .is_some_and(|url| url.starts_with("qqbot-media://image/v1/"))
        {
            return Err(QqError::UnknownOutcome {
                trace_id: completed.trace_id,
            });
        }
        redact_upload_urls(&mut completed.data);
        Ok(completed)
    }

    fn put_presigned(
        &self,
        url: Url,
        content_type: &str,
        body: Vec<u8>,
    ) -> Result<Option<String>, QqError> {
        let response = self
            .http
            .put(url)
            .header("Content-Type", content_type)
            .body(body)
            .timeout(Duration::from_secs(90))
            .send()
            .map_err(|_| QqError::UnknownOutcome { trace_id: None })?;
        let status = response.status();
        if status.is_server_error() {
            return Err(QqError::UnknownOutcome { trace_id: None });
        }
        if !status.is_success() {
            return Err(QqError::Rejected {
                status: status.as_u16(),
                code: None,
                trace_id: None,
            });
        }
        Ok(response
            .headers()
            .get("etag")
            .and_then(|etag| etag.to_str().ok())
            .map(|etag| etag.trim_matches('"').to_owned()))
    }
}

fn write_multipart_field(body: &mut Vec<u8>, boundary: &str, key: &str, value: &str) {
    write!(
        body,
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{value}\r\n"
    )
    .expect("writing to memory");
}

fn media_request(path: &str, receipt: ReceiptKind, body: Value) -> PreparedRequest {
    PreparedRequest {
        method: reqwest::Method::POST,
        path: path.into(),
        query: Vec::new(),
        body: Some(body),
        receipt,
    }
}

fn check_filename(filename: &str) -> Result<(), QqError> {
    if filename.is_empty()
        || filename.len() > 255
        || filename == "."
        || filename == ".."
        || filename
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
    {
        return Err(QqError::InvalidInput(
            "QQ upload needs a filename without a path",
        ));
    }
    Ok(())
}

fn hashes(source: &mut impl Read, size: u64) -> Result<(String, String, String), QqError> {
    let mut md5 = Md5::new();
    let mut sha1 = Context::new(&SHA1_FOR_LEGACY_USE_ONLY);
    let mut first = Md5::new();
    let mut processed = 0;
    let mut buffer = [0; 32 * 1024];
    while processed < size as usize {
        let count = (size as usize - processed).min(buffer.len());
        source
            .read_exact(&mut buffer[..count])
            .map_err(|_| QqError::InvalidInput("The QQ upload source could not be read"))?;
        md5.update(&buffer[..count]);
        sha1.update(&buffer[..count]);
        let first_remaining = FIRST_HASH_BYTES.saturating_sub(processed).min(count);
        first.update(&buffer[..first_remaining]);
        processed += count;
    }
    let sha1 = sha1
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok((
        format!("{:x}", md5.finalize()),
        sha1,
        format!("{:x}", first.finalize()),
    ))
}

fn presigned_url(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    let host = url.host_str()?;
    let tencent_cos = host.ends_with(".myqcloud.com") && host.contains(".cos.");
    (value.len() <= 8_192
        && url.scheme() == "https"
        && (tencent_cos || host.ends_with(".qq.com"))
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && url.fragment().is_none())
    .then_some(url)
}

fn upload_parts(value: &Value, count: u64) -> Option<BTreeMap<u64, Url>> {
    let items = value.as_array()?;
    if count > 10_000 || items.len() as u64 != count {
        return None;
    }
    let mut parts = BTreeMap::new();
    for part in items {
        let index = part["index"]
            .as_u64()
            .filter(|index| (1..=count).contains(index))?;
        let url = presigned_url(part["presigned_url"].as_str()?)?;
        if parts.insert(index, url).is_some() {
            return None;
        }
    }
    Some(parts)
}

fn image_type(filename: &str, bytes: &[u8]) -> Option<&'static str> {
    match filename.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "png" if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => Some("image/png"),
        "jpg" | "jpeg" if bytes.starts_with(b"\xff\xd8\xff") => Some("image/jpeg"),
        "gif" if bytes.starts_with(b"GIF89a") || bytes.starts_with(b"GIF87a") => Some("image/gif"),
        "webp" if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => {
            Some("image/webp")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_tencent_presigned_parts_and_computes_provider_checksums() {
        const URL: &str = "https://example.cos.ap-guangzhou.myqcloud.com/file?signed=1";
        let parts = upload_parts(
            &json!([{"index":2,"presigned_url":URL},{"index":1,"presigned_url":URL}]),
            2,
        )
        .unwrap();
        assert_eq!(parts.keys().copied().collect::<Vec<_>>(), [1, 2]);
        assert!(
            upload_parts(
                &json!([{"index":1,"presigned_url":URL},{"index":1,"presigned_url":URL}]),
                2
            )
            .is_none()
        );
        assert!(presigned_url("https://example.cos.ap-guangzhou.myqcloud.com.bad/file").is_none());
        assert!(presigned_url("https://someone@api.bot.qq.com/file").is_none());
        let (md5, sha1, first) = hashes(&mut b"abc".as_slice(), 3).unwrap();
        assert_eq!(md5, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(sha1, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(md5, first);
    }
}
