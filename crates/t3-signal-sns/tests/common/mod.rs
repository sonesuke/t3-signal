//! Shared test keypair, X.509 certificate generator, and AWS SNS message builders.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::str::FromStr as _;
use std::sync::OnceLock;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use rand::rngs::OsRng;
use rsa::RsaPrivateKey;
use rsa::pkcs1v15::SigningKey;
use rsa::signature::{SignatureEncoding as _, Signer as _};
use serde_json::{Map, Value};
use sha1::Sha1;
use sha2::Sha256;
use t3_signal_core::{Source, Target, UtcTimestamp};
use t3_signal_sns::{
    ConfirmationMessage, MessageAttribute, NotificationMessage, SignatureVersion, SnsMessage,
    build_string_to_sign,
};
use x509_cert::builder::{Builder as _, CertificateBuilder, Profile};
use x509_cert::der::EncodePem as _;
use x509_cert::der::asn1::UtcTime;
use x509_cert::der::pem::LineEnding;
use x509_cert::name::Name;
use x509_cert::serial_number::SerialNumber;
use x509_cert::spki::SubjectPublicKeyInfoOwned;
use x509_cert::time::{Time, Validity};

pub const TOPIC_A: &str = "arn:aws:sns:us-east-1:123456789012:t3-signal-alerts";
pub const TOPIC_B: &str = "arn:aws:sns:us-east-1:123456789012:t3-signal-deploys";
pub const UNSUBSCRIBED_TOPIC: &str = "arn:aws:sns:us-east-1:123456789012:other-topic";
pub const CERT_URL: &str =
    "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-test-key.pem";
pub const SUBSCRIBE_URL: &str = "https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&TopicArn=arn%3Aaws%3Asns%3Aus-east-1%3A123456789012%3At3-signal-alerts&Token=test-token-123";
pub const UNSUBSCRIBE_URL: &str = "https://sns.us-east-1.amazonaws.com/?Action=Unsubscribe&SubscriptionArn=arn:aws:sns:us-east-1:123456789012:t3-signal-alerts:sub-1";

/// 2026-01-01T00:00:00Z
pub const NOW_SECS: u64 = 1_767_225_600;
pub const NOW_ISO: &str = "2026-01-01T00:00:00.000Z";

pub struct TestIdentity {
    pub private_key: RsaPrivateKey,
    pub cert_pem: Vec<u8>,
}

pub fn primary_identity() -> &'static TestIdentity {
    static PRIMARY: OnceLock<TestIdentity> = OnceLock::new();
    PRIMARY.get_or_init(|| {
        generate_identity(
            "CN=sns.amazonaws.com",
            NOW_SECS - 3_600,
            NOW_SECS + 10 * 86_400,
        )
    })
}

pub fn secondary_identity() -> &'static TestIdentity {
    static SECONDARY: OnceLock<TestIdentity> = OnceLock::new();
    SECONDARY.get_or_init(|| {
        generate_identity(
            "CN=sns.us-west-2.amazonaws.com",
            NOW_SECS - 3_600,
            NOW_SECS + 10 * 86_400,
        )
    })
}

pub fn expired_identity() -> &'static TestIdentity {
    static EXPIRED: OnceLock<TestIdentity> = OnceLock::new();
    EXPIRED.get_or_init(|| {
        build_identity_with_key(
            primary_identity().private_key.clone(),
            "CN=sns.amazonaws.com",
            NOW_SECS - 10 * 86_400,
            NOW_SECS - 3_600,
        )
    })
}

pub fn wrong_subject_identity() -> &'static TestIdentity {
    static WRONG_SUBJECT: OnceLock<TestIdentity> = OnceLock::new();
    WRONG_SUBJECT.get_or_init(|| {
        build_identity_with_key(
            primary_identity().private_key.clone(),
            "CN=evil.example.com",
            NOW_SECS - 3_600,
            NOW_SECS + 10 * 86_400,
        )
    })
}

fn generate_identity(subject_dn: &str, not_before_secs: u64, not_after_secs: u64) -> TestIdentity {
    let mut rng = OsRng;
    let private_key = RsaPrivateKey::new(&mut rng, 1024).expect("generate 1024-bit RSA test key");
    build_identity_with_key(private_key, subject_dn, not_before_secs, not_after_secs)
}

fn build_identity_with_key(
    private_key: RsaPrivateKey,
    subject_dn: &str,
    not_before_secs: u64,
    not_after_secs: u64,
) -> TestIdentity {
    let signing_key = SigningKey::<Sha256>::new(private_key.clone());
    let spki = SubjectPublicKeyInfoOwned::from_key(private_key.to_public_key())
        .expect("encode test public key SPKI");
    let subject = Name::from_str(subject_dn).expect("parse test subject DN");
    let validity = Validity {
        not_before: Time::UtcTime(
            UtcTime::from_unix_duration(Duration::from_secs(not_before_secs))
                .expect("valid not_before"),
        ),
        not_after: Time::UtcTime(
            UtcTime::from_unix_duration(Duration::from_secs(not_after_secs))
                .expect("valid not_after"),
        ),
    };
    let serial = SerialNumber::from(1u32);
    let builder =
        CertificateBuilder::new(Profile::Root, serial, validity, subject, spki, &signing_key)
            .expect("create certificate builder");
    let cert = builder.build().expect("sign self-signed test X.509 cert");
    let cert_pem = cert
        .to_pem(LineEnding::LF)
        .expect("encode test cert PEM")
        .into_bytes();
    TestIdentity {
        private_key,
        cert_pem,
    }
}

pub fn topic_target(arn: &str) -> Target {
    Target::new(Source::AwsSns, arn).expect("non-empty test topic ARN")
}

pub fn now_timestamp() -> UtcTimestamp {
    UtcTimestamp::from_unix_seconds(NOW_SECS)
}

pub fn sign_string(identity: &TestIdentity, version: SignatureVersion, data: &str) -> String {
    let bytes = match version {
        SignatureVersion::V1 => {
            let key = SigningKey::<Sha1>::new(identity.private_key.clone());
            key.sign(data.as_bytes()).to_bytes()
        }
        SignatureVersion::V2 => {
            let key = SigningKey::<Sha256>::new(identity.private_key.clone());
            key.sign(data.as_bytes()).to_bytes()
        }
    };
    BASE64_STANDARD.encode(bytes.as_ref())
}

pub fn sign_message(
    identity: &TestIdentity,
    version: SignatureVersion,
    mut message: SnsMessage,
) -> SnsMessage {
    let version_str = version.as_str().to_string();
    match &mut message {
        SnsMessage::Notification(msg) => msg.signature_version = version_str,
        SnsMessage::SubscriptionConfirmation(msg) | SnsMessage::UnsubscribeConfirmation(msg) => {
            msg.signature_version = version_str;
        }
    }
    let string_to_sign = build_string_to_sign(&message);
    let sig = sign_string(identity, version, &string_to_sign);
    match &mut message {
        SnsMessage::Notification(msg) => msg.signature = sig,
        SnsMessage::SubscriptionConfirmation(msg) | SnsMessage::UnsubscribeConfirmation(msg) => {
            msg.signature = sig;
        }
    }
    message
}

pub fn make_notification(
    topic_arn: &str,
    message_id: &str,
    subject: Option<&str>,
    body: &str,
    attributes: BTreeMap<String, MessageAttribute>,
) -> SnsMessage {
    SnsMessage::Notification(NotificationMessage {
        message_id: message_id.to_string(),
        topic_arn: topic_arn.to_string(),
        subject: subject.map(ToString::to_string),
        message: body.to_string(),
        timestamp: NOW_ISO.to_string(),
        signature_version: "2".to_string(),
        signature: String::new(),
        signing_cert_url: CERT_URL.to_string(),
        unsubscribe_url: Some(UNSUBSCRIBE_URL.to_string()),
        message_attributes: attributes,
    })
}

pub fn make_subscription_confirmation(
    topic_arn: &str,
    message_id: &str,
    timestamp: &str,
    subscribe_url: &str,
) -> SnsMessage {
    SnsMessage::SubscriptionConfirmation(ConfirmationMessage {
        message_id: message_id.to_string(),
        token: "test-token-123".to_string(),
        topic_arn: topic_arn.to_string(),
        message: format!(
            "You have chosen to subscribe to the topic {topic_arn}.\nTo confirm the subscription, visit the SubscribeURL included in this message."
        ),
        subscribe_url: subscribe_url.to_string(),
        timestamp: timestamp.to_string(),
        signature_version: "2".to_string(),
        signature: String::new(),
        signing_cert_url: CERT_URL.to_string(),
    })
}

pub fn make_unsubscribe_confirmation(
    topic_arn: &str,
    message_id: &str,
    timestamp: &str,
) -> SnsMessage {
    SnsMessage::UnsubscribeConfirmation(ConfirmationMessage {
        message_id: message_id.to_string(),
        token: "unsubscribe-token-123".to_string(),
        topic_arn: topic_arn.to_string(),
        message: format!("You have chosen to deactivate subscription for topic {topic_arn}."),
        subscribe_url: SUBSCRIBE_URL.to_string(),
        timestamp: timestamp.to_string(),
        signature_version: "2".to_string(),
        signature: String::new(),
        signing_cert_url: CERT_URL.to_string(),
    })
}

pub fn message_to_json(message: &SnsMessage) -> String {
    let mut map = Map::new();
    map.insert(
        "Type".to_string(),
        Value::String(message.message_type().to_string()),
    );
    match message {
        SnsMessage::Notification(msg) => {
            map.insert(
                "MessageId".to_string(),
                Value::String(msg.message_id.clone()),
            );
            map.insert("TopicArn".to_string(), Value::String(msg.topic_arn.clone()));
            if let Some(subject) = &msg.subject {
                map.insert("Subject".to_string(), Value::String(subject.clone()));
            }
            map.insert("Message".to_string(), Value::String(msg.message.clone()));
            map.insert(
                "Timestamp".to_string(),
                Value::String(msg.timestamp.clone()),
            );
            map.insert(
                "SignatureVersion".to_string(),
                Value::String(msg.signature_version.clone()),
            );
            map.insert(
                "Signature".to_string(),
                Value::String(msg.signature.clone()),
            );
            map.insert(
                "SigningCertURL".to_string(),
                Value::String(msg.signing_cert_url.clone()),
            );
            if let Some(unsub) = &msg.unsubscribe_url {
                map.insert("UnsubscribeURL".to_string(), Value::String(unsub.clone()));
            }
            if !msg.message_attributes.is_empty() {
                map.insert(
                    "MessageAttributes".to_string(),
                    serde_json::to_value(&msg.message_attributes)
                        .expect("serialize message attributes"),
                );
            }
        }
        SnsMessage::SubscriptionConfirmation(msg) | SnsMessage::UnsubscribeConfirmation(msg) => {
            map.insert(
                "MessageId".to_string(),
                Value::String(msg.message_id.clone()),
            );
            map.insert("Token".to_string(), Value::String(msg.token.clone()));
            map.insert("TopicArn".to_string(), Value::String(msg.topic_arn.clone()));
            map.insert("Message".to_string(), Value::String(msg.message.clone()));
            map.insert(
                "SubscribeURL".to_string(),
                Value::String(msg.subscribe_url.clone()),
            );
            map.insert(
                "Timestamp".to_string(),
                Value::String(msg.timestamp.clone()),
            );
            map.insert(
                "SignatureVersion".to_string(),
                Value::String(msg.signature_version.clone()),
            );
            map.insert(
                "Signature".to_string(),
                Value::String(msg.signature.clone()),
            );
            map.insert(
                "SigningCertURL".to_string(),
                Value::String(msg.signing_cert_url.clone()),
            );
        }
    }
    serde_json::to_string(&Value::Object(map)).expect("serialize SNS JSON")
}
