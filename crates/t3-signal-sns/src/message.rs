//! Pure AWS SNS HTTP/HTTPS JSON envelope types and parser
//! (`docs/constraints/aws-sns-interface.md`).
//!
//! This module performs no I/O.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::SnsError;

/// The supported Amazon SNS signature versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignatureVersion {
    /// `SignatureVersion` `"1"`: `SHA1withRSA`.
    V1,
    /// `SignatureVersion` `"2"`: `SHA256withRSA`.
    V2,
}

impl SignatureVersion {
    /// Parses the `SignatureVersion` field of an SNS message.
    ///
    /// # Errors
    ///
    /// [`SnsError::UnsupportedSignatureVersion`] when `raw` is neither `"1"` nor `"2"`.
    pub fn parse(raw: &str) -> Result<Self, SnsError> {
        match raw {
            "1" => Ok(Self::V1),
            "2" => Ok(Self::V2),
            other => Err(SnsError::UnsupportedSignatureVersion(other.to_string())),
        }
    }

    /// The wire representation (`"1"` or `"2"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::V1 => "1",
            Self::V2 => "2",
        }
    }
}

/// One entry in the `MessageAttributes` map of an SNS `Notification`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageAttribute {
    /// Attribute data type (`String`, `String.Array`, `Number`, `Binary`).
    #[serde(rename = "Type")]
    pub data_type: String,
    /// Attribute value as encoded in the JSON notification envelope.
    #[serde(rename = "Value")]
    pub value: String,
}

/// An SNS `Notification` JSON envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationMessage {
    /// Unique identifier for the published message.
    #[serde(rename = "MessageId")]
    pub message_id: String,
    /// ARN of the topic the message was published to.
    #[serde(rename = "TopicArn")]
    pub topic_arn: String,
    /// Optional subject specified when publishing.
    #[serde(rename = "Subject", default)]
    pub subject: Option<String>,
    /// Message payload published to the topic.
    #[serde(rename = "Message")]
    pub message: String,
    /// ISO-8601 UTC timestamp when Amazon SNS published the message.
    #[serde(rename = "Timestamp")]
    pub timestamp: String,
    /// Signature version (`"1"` or `"2"`).
    #[serde(rename = "SignatureVersion")]
    pub signature_version: String,
    /// Base64-encoded RSA signature over the string to sign.
    #[serde(rename = "Signature")]
    pub signature: String,
    /// URL of the X.509 certificate used to sign the message.
    #[serde(rename = "SigningCertURL")]
    pub signing_cert_url: String,
    /// Optional URL to unsubscribe the endpoint from the topic.
    #[serde(rename = "UnsubscribeURL", default)]
    pub unsubscribe_url: Option<String>,
    /// Optional message attributes attached to the notification.
    #[serde(rename = "MessageAttributes", default)]
    pub message_attributes: BTreeMap<String, MessageAttribute>,
}

/// An SNS `SubscriptionConfirmation` or `UnsubscribeConfirmation` JSON envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmationMessage {
    /// Unique identifier for the confirmation message.
    #[serde(rename = "MessageId")]
    pub message_id: String,
    /// Confirmation token valid for two days (`REQ-SNS-07`).
    #[serde(rename = "Token")]
    pub token: String,
    /// ARN of the topic being confirmed or unsubscribed.
    #[serde(rename = "TopicArn")]
    pub topic_arn: String,
    /// Human-readable message describing the confirmation.
    #[serde(rename = "Message")]
    pub message: String,
    /// URL to fetch via HTTP GET to confirm (or re-confirm) the subscription.
    #[serde(rename = "SubscribeURL")]
    pub subscribe_url: String,
    /// ISO-8601 UTC timestamp when Amazon SNS created the confirmation message.
    #[serde(rename = "Timestamp")]
    pub timestamp: String,
    /// Signature version (`"1"` or `"2"`).
    #[serde(rename = "SignatureVersion")]
    pub signature_version: String,
    /// Base64-encoded RSA signature over the string to sign.
    #[serde(rename = "Signature")]
    pub signature: String,
    /// URL of the X.509 certificate used to sign the message.
    #[serde(rename = "SigningCertURL")]
    pub signing_cert_url: String,
}

/// A parsed Amazon SNS HTTP/HTTPS message envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnsMessage {
    /// A `Notification` published to a topic.
    Notification(NotificationMessage),
    /// A `SubscriptionConfirmation` sent when a subscription is created.
    SubscriptionConfirmation(ConfirmationMessage),
    /// An `UnsubscribeConfirmation` sent when a subscription is removed.
    UnsubscribeConfirmation(ConfirmationMessage),
}

#[derive(Deserialize)]
struct TypeProbe {
    #[serde(rename = "Type")]
    message_type: String,
}

impl SnsMessage {
    /// Parses an SNS JSON envelope from raw UTF-8 JSON bytes.
    ///
    /// # Errors
    ///
    /// - [`SnsError::InvalidJson`] if the payload is not valid SNS JSON or is missing required
    ///   fields.
    /// - [`SnsError::UnknownMessageType`] if `Type` is not `Notification`,
    ///   `SubscriptionConfirmation`, or `UnsubscribeConfirmation`.
    /// - [`SnsError::EmptyMessageId`] if `MessageId` is empty.
    /// - [`SnsError::EmptyTopicArn`] if `TopicArn` is empty.
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, SnsError> {
        let probe: TypeProbe =
            serde_json::from_slice(bytes).map_err(|err| SnsError::InvalidJson(err.to_string()))?;
        let message = match probe.message_type.as_str() {
            "Notification" => {
                let payload: NotificationMessage = serde_json::from_slice(bytes)
                    .map_err(|err| SnsError::InvalidJson(err.to_string()))?;
                Self::Notification(payload)
            }
            "SubscriptionConfirmation" => {
                let payload: ConfirmationMessage = serde_json::from_slice(bytes)
                    .map_err(|err| SnsError::InvalidJson(err.to_string()))?;
                Self::SubscriptionConfirmation(payload)
            }
            "UnsubscribeConfirmation" => {
                let payload: ConfirmationMessage = serde_json::from_slice(bytes)
                    .map_err(|err| SnsError::InvalidJson(err.to_string()))?;
                Self::UnsubscribeConfirmation(payload)
            }
            other => return Err(SnsError::UnknownMessageType(other.to_string())),
        };
        if message.message_id().is_empty() {
            return Err(SnsError::EmptyMessageId);
        }
        if message.topic_arn().is_empty() {
            return Err(SnsError::EmptyTopicArn);
        }
        Ok(message)
    }

    /// The `Type` string (`Notification`, `SubscriptionConfirmation`, or
    /// `UnsubscribeConfirmation`).
    #[must_use]
    pub const fn message_type(&self) -> &'static str {
        match self {
            Self::Notification(_) => "Notification",
            Self::SubscriptionConfirmation(_) => "SubscriptionConfirmation",
            Self::UnsubscribeConfirmation(_) => "UnsubscribeConfirmation",
        }
    }

    /// The `MessageId` field.
    #[must_use]
    pub fn message_id(&self) -> &str {
        match self {
            Self::Notification(msg) => &msg.message_id,
            Self::SubscriptionConfirmation(msg) | Self::UnsubscribeConfirmation(msg) => {
                &msg.message_id
            }
        }
    }

    /// The `TopicArn` field.
    #[must_use]
    pub fn topic_arn(&self) -> &str {
        match self {
            Self::Notification(msg) => &msg.topic_arn,
            Self::SubscriptionConfirmation(msg) | Self::UnsubscribeConfirmation(msg) => {
                &msg.topic_arn
            }
        }
    }

    /// The `Timestamp` field.
    #[must_use]
    pub fn timestamp(&self) -> &str {
        match self {
            Self::Notification(msg) => &msg.timestamp,
            Self::SubscriptionConfirmation(msg) | Self::UnsubscribeConfirmation(msg) => {
                &msg.timestamp
            }
        }
    }

    /// The `SignatureVersion` field.
    #[must_use]
    pub fn signature_version(&self) -> &str {
        match self {
            Self::Notification(msg) => &msg.signature_version,
            Self::SubscriptionConfirmation(msg) | Self::UnsubscribeConfirmation(msg) => {
                &msg.signature_version
            }
        }
    }

    /// The `Signature` field.
    #[must_use]
    pub fn signature(&self) -> &str {
        match self {
            Self::Notification(msg) => &msg.signature,
            Self::SubscriptionConfirmation(msg) | Self::UnsubscribeConfirmation(msg) => {
                &msg.signature
            }
        }
    }

    /// The `SigningCertURL` field.
    #[must_use]
    pub fn signing_cert_url(&self) -> &str {
        match self {
            Self::Notification(msg) => &msg.signing_cert_url,
            Self::SubscriptionConfirmation(msg) | Self::UnsubscribeConfirmation(msg) => {
                &msg.signing_cert_url
            }
        }
    }
}

/// Optional `x-amz-sns-*` headers extracted from an incoming HTTP POST request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SnsHeaders<'a> {
    /// Value of `x-amz-sns-message-type`, if present.
    pub message_type: Option<&'a str>,
    /// Value of `x-amz-sns-message-id`, if present.
    pub message_id: Option<&'a str>,
    /// Value of `x-amz-sns-topic-arn`, if present.
    pub topic_arn: Option<&'a str>,
    /// Value of `x-amz-sns-subscription-arn`, if present.
    pub subscription_arn: Option<&'a str>,
}

/// Verifies that any present `x-amz-sns-*` HTTP headers agree with the parsed JSON envelope.
///
/// # Errors
///
/// [`SnsError::HeaderMismatch`] when a present header disagrees with the JSON body.
pub fn check_headers(headers: &SnsHeaders<'_>, message: &SnsMessage) -> Result<(), SnsError> {
    if let Some(value) = headers.message_type
        && value != message.message_type()
    {
        return Err(SnsError::HeaderMismatch {
            header: "x-amz-sns-message-type",
            header_value: value.to_string(),
            body_value: message.message_type().to_string(),
        });
    }
    if let Some(value) = headers.message_id
        && value != message.message_id()
    {
        return Err(SnsError::HeaderMismatch {
            header: "x-amz-sns-message-id",
            header_value: value.to_string(),
            body_value: message.message_id().to_string(),
        });
    }
    if let Some(value) = headers.topic_arn
        && value != message.topic_arn()
    {
        return Err(SnsError::HeaderMismatch {
            header: "x-amz-sns-topic-arn",
            header_value: value.to_string(),
            body_value: message.topic_arn().to_string(),
        });
    }
    Ok(())
}
