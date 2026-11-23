use crate::{Event, QqClient, QqError};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde_json::{Value, json};

const MAX_WEBHOOK_BYTES: usize = 2 * 1024 * 1024;

pub enum WebhookRequest {
    /// Return this JSON challenge response to QQ.
    Validation(Value),
    /// Return an acknowledgment only after the host durably accepts the event.
    Event(Event),
}

impl WebhookRequest {
    pub fn acknowledgment() -> Value {
        json!({"op": 12})
    }
}

impl QqClient {
    /// Validate a QQ callback using the exact received body and HTTP headers.
    /// The host owns HTTPS, access throttling, and deduplication of signed events.
    pub fn parse_webhook(
        &self,
        app_id: &str,
        timestamp: Option<&str>,
        signature: Option<&str>,
        body: &[u8],
    ) -> Result<WebhookRequest, QqError> {
        if app_id != self.app_id() || body.len() > MAX_WEBHOOK_BYTES {
            return Err(QqError::InvalidInput(
                "QQ webhook account or request size did not match",
            ));
        }
        let frame: Value = serde_json::from_slice(body)
            .map_err(|_| QqError::InvalidInput("Invalid QQ webhook body"))?;
        let key = qq_key(&self.secret)?;
        match frame["op"].as_u64() {
            Some(13) => {
                let token = frame["d"]["plain_token"]
                    .as_str()
                    .filter(|token| {
                        !token.is_empty()
                            && token.len() <= 256
                            && token.bytes().all(|byte| byte.is_ascii_alphanumeric())
                    })
                    .ok_or(QqError::InvalidInput(
                        "QQ webhook challenge token is invalid",
                    ))?;
                let timestamp = valid_timestamp(frame["d"]["event_ts"].as_str())?;
                let payload = format!("{timestamp}{token}");
                let signature = key.sign(payload.as_bytes());
                Ok(WebhookRequest::Validation(
                    json!({"plain_token": token, "signature": encode_hex(signature.as_ref())}),
                ))
            }
            Some(0) => {
                let timestamp = valid_timestamp(timestamp)?;
                let signature = signature
                    .and_then(decode_signature)
                    .ok_or(QqError::InvalidInput("QQ webhook signature is invalid"))?;
                let mut payload = Vec::with_capacity(timestamp.len() + body.len());
                payload.extend_from_slice(timestamp.as_bytes());
                payload.extend_from_slice(body);
                UnparsedPublicKey::new(&ED25519, key.public_key())
                    .verify(&payload, &signature)
                    .map_err(|_| {
                        QqError::InvalidInput("QQ webhook signature verification failed")
                    })?;
                Ok(WebhookRequest::Event(Event::parse(&frame)?))
            }
            _ => Err(QqError::InvalidInput("Unknown QQ webhook opcode")),
        }
    }
}

fn qq_key(secret: &str) -> Result<Ed25519KeyPair, QqError> {
    let mut seed = [0u8; 32];
    for (output, input) in seed.iter_mut().zip(secret.bytes().cycle()) {
        *output = input;
    }
    Ed25519KeyPair::from_seed_unchecked(&seed)
        .map_err(|_| QqError::Unavailable("QQ webhook signing key is unavailable"))
}

fn valid_timestamp(value: Option<&str>) -> Result<&str, QqError> {
    value
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 20
                && value.bytes().all(|byte| byte.is_ascii_digit())
        })
        .ok_or(QqError::InvalidInput(
            "QQ webhook timestamp is missing or invalid",
        ))
}

fn decode_signature(value: &str) -> Option<[u8; 64]> {
    if value.len() != 128 {
        return None;
    }
    let mut output = [0; 64];
    for (byte, pair) in output.iter_mut().zip(value.as_bytes().chunks_exact(2)) {
        let high = (pair[0] as char).to_digit(16)? as u8;
        let low = (pair[1] as char).to_digit(16)? as u8;
        *byte = (high << 4) | low;
    }
    Some(output)
}

fn encode_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        result.push(DIGITS[(byte >> 4) as usize] as char);
        result.push(DIGITS[(byte & 15) as usize] as char);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_tencent_validation_vector_and_rejects_tampering() {
        let client = QqClient::new("11111111", "DG5g3B4j9X2KOErG").unwrap();
        let challenge =
            br#"{"d":{"plain_token":"Arq0D5A61EgUu4OxUvOp","event_ts":"1725442341"},"op":13}"#;
        let WebhookRequest::Validation(response) = client
            .parse_webhook("11111111", None, None, challenge)
            .unwrap()
        else {
            panic!("expected a challenge response");
        };
        assert_eq!(
            response["signature"],
            "87befc99c42c651b3aac0278e71ada338433ae26fcb24307bdc5ad38c1adc2d01bcfcadc0842edac85e85205028a1132afe09280305f13aa6909ffc2d652c706"
        );

        let body = br#"{"op":0,"id":"qq-event","t":"INTERACTION_CREATE","d":{}}"#;
        let timestamp = "1725442341";
        let data = [timestamp.as_bytes(), body.as_slice()].concat();
        let signature = encode_hex(qq_key(&client.secret).unwrap().sign(&data).as_ref());
        let WebhookRequest::Event(event) = client
            .parse_webhook("11111111", Some(timestamp), Some(&signature), body)
            .unwrap()
        else {
            panic!("expected an event");
        };
        assert_eq!(event.id.as_deref(), Some("qq-event"));
        assert!(
            client
                .parse_webhook("222", Some(timestamp), Some(&signature), body)
                .is_err()
        );
        assert!(
            client
                .parse_webhook("11111111", Some("1725442342"), Some(&signature), body)
                .is_err()
        );
        let altered = br#"{"op":0,"id":"altered","t":"INTERACTION_CREATE","d":{}}"#;
        assert!(
            client
                .parse_webhook("11111111", Some(timestamp), Some(&signature), altered)
                .is_err()
        );
    }
}
