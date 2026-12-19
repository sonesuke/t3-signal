//! Pure AWS SNS change-detection module (design rule **Pure Core and I/O Separation**).
//!
//! Every function in this module is a pure function of its arguments and performs no I/O: it
//! does not touch the file system, the network, the environment, the clock, or shared mutable
//! state. The receipt time is passed in as a [`UtcTimestamp`].

use std::collections::{BTreeSet, VecDeque};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use rsa::RsaPublicKey;
use rsa::pkcs1v15::{Signature as Pkcs1v15Signature, VerifyingKey};
use rsa::pkcs8::DecodePublicKey as _;
use rsa::signature::Verifier as _;
use sha1::Sha1;
use sha2::Sha256;
use t3_signal_core::{Change, Source, SourceState, Subscriptions, Target, UtcTimestamp};
use url::{Host, Url};
use x509_cert::Certificate;
use x509_cert::der::{DecodePem as _, Encode as _};

use crate::error::SnsError;
use crate::message::{NotificationMessage, SignatureVersion, SnsMessage};

/// Lifetime of an Amazon SNS subscription confirmation token: two days (`REQ-SNS-07`).
pub const CONFIRMATION_TOKEN_TTL_SECS: u64 = 2 * 24 * 60 * 60;

/// Maximum combined byte size of `Message` and `MessageAttributes` supported by Amazon SNS
/// HTTP/HTTPS endpoints: 256 KiB (`REQ-SNS-09`).
///
/// This constant documents the accept-side payload requirement and is used by tests and callers
/// inspecting payload size; the HTTP endpoint enforces [`crate::config::MAX_HTTP_BODY_BYTES`]
/// (2 MiB) on the wire JSON body so any payload up to 256 KiB is accepted even with JSON escaping
/// and envelope overhead.
pub const MAX_NOTIFICATION_PAYLOAD_BYTES: usize = 262_144;

/// Default upper bound on remembered accepted `MessageId`s for deduplication (`REQ-SNS-05`).
pub const DEFAULT_MAX_REMEMBERED_MESSAGE_IDS: usize = 100_000;

/// Returns whether `host` is an Amazon SNS hostname on an AWS domain
/// (`sns.<region>.amazonaws.com` or `sns.<region>.amazonaws.com.cn`), where `<region>` has the
/// shape of an AWS region identifier (e.g. `us-east-1`, `ap-northeast-1`, `us-gov-west-1`,
/// `cn-north-1`), rejecting non-region service labels such as `s3-us-west-2`.
#[must_use]
pub fn is_amazon_sns_host(host: &str) -> bool {
    let Some(without_prefix) = host.strip_prefix("sns.") else {
        return false;
    };
    let region = without_prefix
        .strip_suffix(".amazonaws.com")
        .or_else(|| without_prefix.strip_suffix(".amazonaws.com.cn"));
    let Some(region) = region else {
        return false;
    };
    is_aws_region(region)
}

/// Checks whether `region` matches the hyphen-delimited AWS region shape
/// `<geo>-[<partition>-]<direction>-<number>` (3 or 4 segments: alphabetic prefix and middle
/// segments, numeric trailing segment).
fn is_aws_region(region: &str) -> bool {
    let mut parts = region.split('-');
    let (Some(first), Some(second), Some(third)) = (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let fourth = parts.next();
    if parts.next().is_some() {
        return false;
    }

    let is_alpha = |s: &str, min_len: usize, max_len: usize| {
        (min_len..=max_len).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase())
    };
    let is_digits = |s: &str| (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());

    match fourth {
        None => is_alpha(first, 2, 4) && is_alpha(second, 2, 12) && is_digits(third),
        Some(num) => {
            is_alpha(first, 2, 4)
                && is_alpha(second, 2, 10)
                && is_alpha(third, 2, 12)
                && is_digits(num)
        }
    }
}

/// Returns whether an X.509 certificate subject Common Name (`CN`) belongs to Amazon SNS
/// (`sns.amazonaws.com`, `sns.amazonaws.com.cn`, or `sns.<region>.amazonaws.com(.cn)`).
fn is_amazon_sns_cert_subject(cn: &str) -> bool {
    cn == "sns.amazonaws.com" || cn == "sns.amazonaws.com.cn" || is_amazon_sns_host(cn)
}

/// Extracts all Common Name (`CN`, OID `2.5.4.3`) values from `cert`'s subject DN and verifies
/// that at least one matches Amazon SNS and none is non-SNS.
fn verify_certificate_subject(cert: &Certificate) -> Result<(), SnsError> {
    let mut found_cn = false;
    for rdn in &cert.tbs_certificate.subject.0 {
        for atv in rdn.0.iter() {
            if atv.oid.as_bytes() == [0x55, 0x04, 0x03] {
                let cn = std::str::from_utf8(atv.value.value()).map_err(|_| {
                    SnsError::InvalidCertificate(
                        "certificate subject CN is not valid UTF-8".to_string(),
                    )
                })?;
                if !is_amazon_sns_cert_subject(cn) {
                    return Err(SnsError::InvalidCertificate(format!(
                        "certificate subject CN {cn:?} is not issued for Amazon SNS"
                    )));
                }
                found_cn = true;
            }
        }
    }
    if !found_cn {
        return Err(SnsError::InvalidCertificate(
            "certificate subject is missing an Amazon SNS CN".to_string(),
        ));
    }
    Ok(())
}

/// Validates that `raw` is an HTTPS URL on an Amazon SNS host pointing to a `.pem` certificate
/// (`REQ-SNS-01`).
///
/// # Errors
///
/// [`SnsError::UntrustedSigningCertUrl`] if the URL fails parsing, scheme, host, port, credential,
/// path, query, or fragment checks.
pub fn validate_signing_cert_url(raw: &str) -> Result<Url, SnsError> {
    let url = validate_sns_https_url(raw, |reason| SnsError::UntrustedSigningCertUrl {
        url: raw.to_string(),
        reason,
    })?;
    if !url.path().ends_with(".pem") {
        return Err(SnsError::UntrustedSigningCertUrl {
            url: raw.to_string(),
            reason: "certificate path must end with .pem",
        });
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(SnsError::UntrustedSigningCertUrl {
            url: raw.to_string(),
            reason: "certificate URL must not contain a query or fragment",
        });
    }
    Ok(url)
}

/// Validates that `raw` is an HTTPS URL on an Amazon SNS host suitable for subscription
/// confirmation (`REQ-SNS-03`).
///
/// # Errors
///
/// [`SnsError::UntrustedSubscribeUrl`] if the URL fails parsing, scheme, host, port, credential,
/// path, or fragment checks.
pub fn validate_subscribe_url(raw: &str) -> Result<Url, SnsError> {
    let url = validate_sns_https_url(raw, |reason| SnsError::UntrustedSubscribeUrl {
        url: raw.to_string(),
        reason,
    })?;
    if url.fragment().is_some() {
        return Err(SnsError::UntrustedSubscribeUrl {
            url: raw.to_string(),
            reason: "SubscribeURL must not contain a fragment",
        });
    }
    Ok(url)
}

fn validate_sns_https_url(
    raw: &str,
    mk_err: impl Fn(&'static str) -> SnsError,
) -> Result<Url, SnsError> {
    let url = Url::parse(raw).map_err(|_| mk_err("not a valid URL"))?;
    if url.scheme() != "https" {
        return Err(mk_err("scheme must be https"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(mk_err("URL must not contain credentials"));
    }
    if url.port().is_some() {
        return Err(mk_err("URL must use the default HTTPS port"));
    }
    match url.host() {
        Some(Host::Domain(domain)) if is_amazon_sns_host(domain) => {}
        _ => return Err(mk_err("host is not an Amazon SNS host on an AWS domain")),
    }
    if let Some(segments) = url.path_segments()
        && segments.into_iter().any(|segment| segment == "..")
    {
        return Err(mk_err("path must not contain parent-directory traversal"));
    }
    Ok(url)
}

/// Builds the canonical Amazon SNS string to sign for `message` (`REQ-SNS-01`).
///
/// Each field is written in the fixed order of `docs/constraints/aws-sns-interface.md` as
/// `<Name>\n<Value>\n`, ending with a single trailing newline:
///
/// - `Notification`: `Message`, `MessageId`, `Subject` (only if present), `Timestamp`,
///   `TopicArn`, `Type`.
/// - `SubscriptionConfirmation` / `UnsubscribeConfirmation`: `Message`, `MessageId`,
///   `SubscribeURL`, `Timestamp`, `Token`, `TopicArn`, `Type`.
#[must_use]
pub fn build_string_to_sign(message: &SnsMessage) -> String {
    let mut out = String::new();
    match message {
        SnsMessage::Notification(msg) => {
            push_field(&mut out, "Message", &msg.message);
            push_field(&mut out, "MessageId", &msg.message_id);
            if let Some(subject) = &msg.subject {
                push_field(&mut out, "Subject", subject);
            }
            push_field(&mut out, "Timestamp", &msg.timestamp);
            push_field(&mut out, "TopicArn", &msg.topic_arn);
            push_field(&mut out, "Type", "Notification");
        }
        SnsMessage::SubscriptionConfirmation(msg) => {
            push_field(&mut out, "Message", &msg.message);
            push_field(&mut out, "MessageId", &msg.message_id);
            push_field(&mut out, "SubscribeURL", &msg.subscribe_url);
            push_field(&mut out, "Timestamp", &msg.timestamp);
            push_field(&mut out, "Token", &msg.token);
            push_field(&mut out, "TopicArn", &msg.topic_arn);
            push_field(&mut out, "Type", "SubscriptionConfirmation");
        }
        SnsMessage::UnsubscribeConfirmation(msg) => {
            push_field(&mut out, "Message", &msg.message);
            push_field(&mut out, "MessageId", &msg.message_id);
            push_field(&mut out, "SubscribeURL", &msg.subscribe_url);
            push_field(&mut out, "Timestamp", &msg.timestamp);
            push_field(&mut out, "Token", &msg.token);
            push_field(&mut out, "TopicArn", &msg.topic_arn);
            push_field(&mut out, "Type", "UnsubscribeConfirmation");
        }
    }
    out
}

fn push_field(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push('\n');
    out.push_str(value);
    out.push('\n');
}

/// Verifies `message`'s `Signature` against [`build_string_to_sign`] using the RSA public key in
/// the PEM-encoded X.509 certificate `cert_pem`, checking certificate validity at `now`
/// (`REQ-SNS-01`).
///
/// This function is pure: it performs no network or clock I/O. The caller must validate
/// `SigningCertURL` with [`validate_signing_cert_url`] before fetching `cert_pem`.
///
/// # Errors
///
/// - [`SnsError::UnsupportedSignatureVersion`] if `SignatureVersion` is not `"1"` or `"2"`.
/// - [`SnsError::InvalidSignatureEncoding`] if `Signature` is not valid Base64.
/// - [`SnsError::InvalidCertificate`] if `cert_pem` is not a valid X.509 PEM certificate with an
///   RSA public key.
/// - [`SnsError::CertificateNotValidAt`] if `now` is outside the certificate's validity window.
/// - [`SnsError::InvalidSignature`] if the RSA signature does not match.
pub fn verify_signature_with_pem(
    message: &SnsMessage,
    cert_pem: &[u8],
    now: UtcTimestamp,
) -> Result<(), SnsError> {
    let version = SignatureVersion::parse(message.signature_version())?;
    let sig_bytes = BASE64_STANDARD
        .decode(message.signature().trim())
        .map_err(|_| SnsError::InvalidSignatureEncoding)?;
    let signature = Pkcs1v15Signature::try_from(sig_bytes.as_slice())
        .map_err(|_| SnsError::InvalidSignature)?;

    let cert = Certificate::from_pem(cert_pem)
        .map_err(|err| SnsError::InvalidCertificate(err.to_string()))?;

    verify_certificate_subject(&cert)?;

    let not_before = cert
        .tbs_certificate
        .validity
        .not_before
        .to_unix_duration()
        .as_secs();
    let not_after = cert
        .tbs_certificate
        .validity
        .not_after
        .to_unix_duration()
        .as_secs();
    let now_secs = now.unix_seconds();
    if now_secs < not_before || now_secs > not_after {
        return Err(SnsError::CertificateNotValidAt {
            now_unix_secs: now_secs,
            not_before_unix_secs: not_before,
            not_after_unix_secs: not_after,
        });
    }

    let spki_der = cert
        .tbs_certificate
        .subject_public_key_info
        .to_der()
        .map_err(|err| SnsError::InvalidCertificate(err.to_string()))?;
    let public_key = RsaPublicKey::from_public_key_der(&spki_der)
        .map_err(|err| SnsError::InvalidCertificate(err.to_string()))?;

    let string_to_sign = build_string_to_sign(message);
    match version {
        SignatureVersion::V1 => {
            let verifier = VerifyingKey::<Sha1>::new(public_key);
            verifier
                .verify(string_to_sign.as_bytes(), &signature)
                .map_err(|_| SnsError::InvalidSignature)
        }
        SignatureVersion::V2 => {
            let verifier = VerifyingKey::<Sha256>::new(public_key);
            verifier
                .verify(string_to_sign.as_bytes(), &signature)
                .map_err(|_| SnsError::InvalidSignature)
        }
    }
}

/// Parses an ISO-8601 UTC timestamp in the format Amazon SNS emits
/// (`YYYY-MM-DDTHH:MM:SSZ` or `YYYY-MM-DDTHH:MM:SS.fffZ`, with 1–9 fractional digits) into a
/// [`UtcTimestamp`] (whole seconds since the Unix epoch).
///
/// # Errors
///
/// [`SnsError::InvalidTimestamp`] if `raw` does not match the format or names an invalid date or
/// time before the Unix epoch (`1970-01-01T00:00:00Z`).
pub fn parse_sns_timestamp(raw: &str) -> Result<UtcTimestamp, SnsError> {
    let err = || SnsError::InvalidTimestamp(raw.to_string());
    let without_z = raw.strip_suffix('Z').ok_or_else(err)?;
    let (datetime, frac) = match without_z.split_once('.') {
        Some((dt, f)) => (dt, Some(f)),
        None => (without_z, None),
    };
    if let Some(f) = frac
        && (f.is_empty() || f.len() > 9 || !f.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(err());
    }
    let (date, time) = datetime.split_once('T').ok_or_else(err)?;
    let (year_str, rest) = date.split_once('-').ok_or_else(err)?;
    let (month_str, day_str) = rest.split_once('-').ok_or_else(err)?;
    let (hour_str, rest) = time.split_once(':').ok_or_else(err)?;
    let (min_str, sec_str) = rest.split_once(':').ok_or_else(err)?;

    if year_str.len() != 4
        || month_str.len() != 2
        || day_str.len() != 2
        || hour_str.len() != 2
        || min_str.len() != 2
        || sec_str.len() != 2
    {
        return Err(err());
    }
    let parse_u64 = |s: &str| -> Result<u64, SnsError> {
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(err());
        }
        s.parse::<u64>().map_err(|_| err())
    };

    let year = parse_u64(year_str)?;
    let month = parse_u64(month_str)?;
    let day = parse_u64(day_str)?;
    let hour = parse_u64(hour_str)?;
    let minute = parse_u64(min_str)?;
    let second = parse_u64(sec_str)?;

    if year < 1970 || !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return Err(err());
    }
    let max_day = days_in_month(year, month);
    if day < 1 || day > max_day {
        return Err(err());
    }

    let days = days_from_civil(year, month, day)?;
    let secs = days
        .checked_mul(86_400)
        .and_then(|s| s.checked_add(hour.saturating_mul(3_600)))
        .and_then(|s| s.checked_add(minute.saturating_mul(60)))
        .and_then(|s| s.checked_add(second))
        .ok_or_else(err)?;
    Ok(UtcTimestamp::from_unix_seconds(secs))
}

const fn is_leap_year(year: u64) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

const fn days_in_month(year: u64, month: u64) -> u64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's `days_from_civil` for dates on or after 1970-01-01.
fn days_from_civil(year: u64, month: u64, day: u64) -> Result<u64, SnsError> {
    let y = if month <= 2 {
        year.saturating_sub(1)
    } else {
        year
    };
    let era = y / 400;
    let yoe = y % 400;
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * shifted_month + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let civil = era.saturating_mul(146_097).saturating_add(doe);
    civil
        .checked_sub(719_468)
        .ok_or_else(|| SnsError::InvalidTimestamp(format!("{year:04}-{month:02}-{day:02}")))
}

/// Checks that a `SubscriptionConfirmation` token is still within two days of its
/// `Timestamp` at `now` (`REQ-SNS-07`).
///
/// # Errors
///
/// - [`SnsError::InvalidTimestamp`] if `message_timestamp` is not a valid ISO-8601 UTC timestamp.
/// - [`SnsError::ConfirmationTokenExpired`] if `now` is more than
///   [`CONFIRMATION_TOKEN_TTL_SECS`] (two days) after `message_timestamp`.
pub fn check_confirmation_freshness(
    message_timestamp: &str,
    now: UtcTimestamp,
) -> Result<UtcTimestamp, SnsError> {
    let sent_at = parse_sns_timestamp(message_timestamp)?;
    let age_secs = now.unix_seconds().saturating_sub(sent_at.unix_seconds());
    if age_secs > CONFIRMATION_TOKEN_TTL_SECS {
        return Err(SnsError::ConfirmationTokenExpired { sent_at, now });
    }
    Ok(sent_at)
}

/// Extracts the set of subscribed `aws-sns` topic ARNs from the pure-core [`Subscriptions`].
#[must_use]
pub fn subscribed_sns_topics(subscriptions: &Subscriptions) -> BTreeSet<Target> {
    subscriptions
        .iter()
        .filter(|record| record.source == Source::AwsSns)
        .map(|record| record.target.clone())
        .collect()
}

/// Checks that `topic_arn` is in `subscribed_topics` (`REQ-SNS-02`).
///
/// # Errors
///
/// - [`SnsError::EmptyTopicArn`] if `topic_arn` is empty.
/// - [`SnsError::UnsubscribedTopic`] if `topic_arn` is not in `subscribed_topics`.
pub fn check_topic_subscribed(
    topic_arn: &str,
    subscribed_topics: &BTreeSet<Target>,
) -> Result<Target, SnsError> {
    let target = Target::new(Source::AwsSns, topic_arn).map_err(|_| SnsError::EmptyTopicArn)?;
    if subscribed_topics.contains(&target) {
        Ok(target)
    } else {
        Err(SnsError::UnsubscribedTopic(topic_arn.to_string()))
    }
}

/// Combined UTF-8 byte length of `Message` and `MessageAttributes` (`REQ-SNS-09`).
///
/// Provided as accept-side / test-side documentation and measurement for the 256 KiB payload
/// acceptance requirement.
#[must_use]
pub fn notification_payload_bytes(notification: &NotificationMessage) -> usize {
    let attrs_bytes = notification
        .message_attributes
        .iter()
        .fold(0usize, |acc, (name, attr)| {
            acc.saturating_add(name.len())
                .saturating_add(attr.data_type.len())
                .saturating_add(attr.value.len())
        });
    notification.message.len().saturating_add(attrs_bytes)
}

/// Builds the single-line `<one line>` summary for an accepted SNS `Notification`.
///
/// Uses `Subject` when present and non-empty after normalizing line breaks and trimming
/// whitespace; otherwise uses the first non-empty trimmed line of `Message`; otherwise falls back
/// to `"notification <MessageId>"`. The returned string never contains line breaks.
#[must_use]
pub fn notification_summary(notification: &NotificationMessage) -> String {
    if let Some(subject) = &notification.subject {
        let line = collapse_one_line(subject);
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    for segment in split_lines(&notification.message) {
        let trimmed = segment.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let id = collapse_one_line(&notification.message_id);
    format!("notification {}", id.trim())
}

/// Converts an accepted SNS `Notification` into a pure-core [`Change`].
///
/// - `source`: [`Source::AwsSns`] (`aws-sns`)
/// - `target`: `topic` (the `TopicArn`)
/// - `summary`: [`notification_summary`]
/// - `link`: `None` (`none`, because an SNS envelope carries no URL of the change itself and
///   `UnsubscribeURL` is an unsubscribe action URL)
/// - `noticed_at`: `received_at` (the UTC receipt timestamp passed by the adapter)
#[must_use]
pub fn notification_to_change(
    notification: &NotificationMessage,
    topic: Target,
    received_at: UtcTimestamp,
) -> Change {
    Change {
        source: Source::AwsSns,
        target: topic,
        summary: notification_summary(notification),
        link: None,
        noticed_at: received_at,
    }
}

/// The pure change-detection outcome of an authenticated `Notification`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationOutcome {
    /// A new notification was accepted and turned into a pure-core [`Change`].
    Accepted(Change),
    /// A retry carrying an already-accepted `MessageId` (`REQ-SNS-05`); no second change is
    /// emitted.
    Duplicate {
        /// The repeated `MessageId`.
        message_id: String,
    },
}

impl NotificationOutcome {
    /// Converts this outcome into the pure-core [`SourceState`] (`Changed` for a newly accepted
    /// notification, `Unchanged` for a duplicate retry).
    #[must_use]
    pub fn into_source_state(self) -> SourceState {
        match self {
            Self::Accepted(change) => SourceState::Changed(change),
            Self::Duplicate { .. } => SourceState::Unchanged,
        }
    }
}

/// Pure state held by SNS change detection: already-accepted `MessageId`s for retry
/// deduplication (`REQ-SNS-05`).
///
/// `Notification` acceptance is not gated on local confirmation state because Amazon SNS only
/// delivers `Notification`s for confirmed subscriptions; a cryptographically verified
/// `Notification` for a subscribed `TopicArn` is itself proof that the subscription is confirmed,
/// avoiding lockout after daemon restarts or out-of-band subscription confirmations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnsState {
    accepted_message_ids: BTreeSet<String>,
    accepted_order: VecDeque<String>,
    max_remembered_message_ids: usize,
}

impl Default for SnsState {
    fn default() -> Self {
        Self::new()
    }
}

impl SnsState {
    /// Creates an empty state with no accepted `MessageId`s.
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_remembered_message_ids(DEFAULT_MAX_REMEMBERED_MESSAGE_IDS)
    }

    /// Creates an empty state remembering at most `max_remembered_message_ids` accepted
    /// `MessageId`s (FIFO eviction when full; `0` disables eviction).
    #[must_use]
    pub fn with_max_remembered_message_ids(max_remembered_message_ids: usize) -> Self {
        Self {
            accepted_message_ids: BTreeSet::new(),
            accepted_order: VecDeque::new(),
            max_remembered_message_ids,
        }
    }

    /// Whether `message_id` was already accepted (`REQ-SNS-05`).
    #[must_use]
    pub fn is_message_id_accepted(&self, message_id: &str) -> bool {
        self.accepted_message_ids.contains(message_id)
    }

    /// Records `message_id` as accepted (`REQ-SNS-05`).
    pub fn record_accepted_message_id(&mut self, message_id: String) {
        if self.accepted_message_ids.contains(&message_id) {
            return;
        }
        if self.max_remembered_message_ids > 0
            && self.accepted_message_ids.len() >= self.max_remembered_message_ids
            && let Some(oldest) = self.accepted_order.pop_front()
        {
            self.accepted_message_ids.remove(&oldest);
        }
        self.accepted_order.push_back(message_id.clone());
        self.accepted_message_ids.insert(message_id);
    }

    /// Checks a verified `Notification` against `subscribed_topics` and accepted `MessageId`s
    /// without mutating `self`.
    ///
    /// # Errors
    ///
    /// - [`SnsError::EmptyTopicArn`] / [`SnsError::UnsubscribedTopic`] (`REQ-SNS-02`).
    pub fn check_notification(
        &self,
        notification: &NotificationMessage,
        subscribed_topics: &BTreeSet<Target>,
        received_at: UtcTimestamp,
    ) -> Result<NotificationOutcome, SnsError> {
        let topic = check_topic_subscribed(&notification.topic_arn, subscribed_topics)?;
        if self.is_message_id_accepted(&notification.message_id) {
            return Ok(NotificationOutcome::Duplicate {
                message_id: notification.message_id.clone(),
            });
        }
        Ok(NotificationOutcome::Accepted(notification_to_change(
            notification,
            topic,
            received_at,
        )))
    }

    /// Checks a verified `Notification` and records its `MessageId` when accepted (`REQ-SNS-02`,
    /// `REQ-SNS-05`).
    ///
    /// # Errors
    ///
    /// - [`SnsError::EmptyTopicArn`] / [`SnsError::UnsubscribedTopic`] (`REQ-SNS-02`).
    pub fn accept_notification(
        &mut self,
        notification: &NotificationMessage,
        subscribed_topics: &BTreeSet<Target>,
        received_at: UtcTimestamp,
    ) -> Result<NotificationOutcome, SnsError> {
        let outcome = self.check_notification(notification, subscribed_topics, received_at)?;
        if matches!(outcome, NotificationOutcome::Accepted(_)) {
            self.record_accepted_message_id(notification.message_id.clone());
        }
        Ok(outcome)
    }
}

const fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

fn collapse_one_line(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push(' ');
        } else if is_line_break(c) {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

fn split_lines(value: &str) -> impl Iterator<Item = &str> {
    value.split(is_line_break)
}
