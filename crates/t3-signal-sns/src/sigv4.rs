//! Pure SigV4 for the two SQS JSON actions. Both POST to / with no query.

use ring::hmac;
use sha2::{Digest, Sha256};
use t3_signal_core::UtcTimestamp;

use crate::config::SnsConfig;

pub const CONTENT_TYPE: &str = "application/x-amz-json-1.0";

fn mac(key: &[u8], data: &str) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data.as_bytes())
}

pub struct Signature {
    pub timestamp: String,
    pub authorization: String,
}

pub fn sign(config: &SnsConfig, target: &str, body: &str, now: UtcTimestamp) -> Signature {
    let timestamp = now.to_string().replace(['-', ':'], "");
    let date: String = timestamp.chars().take_while(|c| *c != 'T').collect();
    let region = &config.region;
    let scope = format!("{date}/{region}/sqs/aws4_request");
    let host = config.queue_url.authority();
    let mut headers = format!("content-type:{CONTENT_TYPE}\nhost:{host}\nx-amz-date:{timestamp}\n");
    let mut names = String::from("content-type;host;x-amz-date");
    if let Some(token) = &config.token {
        headers.push_str(&format!("x-amz-security-token:{token}\n"));
        names.push_str(";x-amz-security-token");
    }
    headers.push_str(&format!("x-amz-target:{target}\n"));
    names.push_str(";x-amz-target");
    let payload_hash = Sha256::digest(body.as_bytes());
    let canonical = format!("POST\n/\n\n{headers}\n{names}\n{payload_hash:x}");
    let hash = Sha256::digest(canonical.as_bytes());
    let to_sign = format!("AWS4-HMAC-SHA256\n{timestamp}\n{scope}\n{hash:x}");

    let day_key = mac(format!("AWS4{}", config.secret_key).as_bytes(), &date);
    let region_key = mac(day_key.as_ref(), region);
    let service_key = mac(region_key.as_ref(), "sqs");
    let signing_key = mac(service_key.as_ref(), "aws4_request");
    let signature = mac(signing_key.as_ref(), &to_sign);
    let hex: String = signature
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={hex}",
        config.access_key
    );
    Signature {
        timestamp,
        authorization,
    }
}
