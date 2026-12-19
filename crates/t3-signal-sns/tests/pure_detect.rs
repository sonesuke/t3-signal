//! Pure unit/integration tests on values (no I/O, no network, no clock, no environment).

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::env::VarError;
use std::ffi::OsString;
use std::time::Duration;

use common::{
    CERT_URL, NOW_ISO, NOW_SECS, SUBSCRIBE_URL, TOPIC_A, UNSUBSCRIBED_TOPIC, expired_identity,
    make_notification, make_subscription_confirmation, make_unsubscribe_confirmation,
    message_to_json, now_timestamp, primary_identity, secondary_identity, sign_message,
    topic_target, wrong_subject_identity,
};
use t3_signal_core::{
    MAX_MESSAGE_LEN, Source, SourceState, Subscription, Subscriptions, ThreadId, UtcTimestamp,
};
use t3_signal_sns::{
    CONFIRMATION_TOKEN_TTL_SECS, ConfigError, DELIVERY_RESPONSE_DEADLINE, LISTEN_ADDR_ENV,
    MAX_NOTIFICATION_PAYLOAD_BYTES, MessageAttribute, NotificationOutcome, SignatureVersion,
    SnsConfig, SnsError, SnsHeaders, SnsMessage, SnsState, build_string_to_sign,
    check_confirmation_freshness, check_headers, check_topic_subscribed, is_amazon_sns_host,
    listen_addr_from_env_with, notification_payload_bytes, notification_summary,
    notification_to_change, parse_listen_addr, parse_sns_timestamp, subscribed_sns_topics,
    validate_signing_cert_url, validate_subscribe_url, verify_signature_with_pem,
};

#[test]
fn req_sns_01_string_to_sign_notification_with_and_without_subject() {
    let with_subject = make_notification(
        TOPIC_A,
        "msg-1",
        Some("Alarm triggered"),
        "line 1\n\"quoted\"",
        BTreeMap::new(),
    );
    let expected_with_subject = format!(
        "Message\nline 1\n\"quoted\"\n\
         MessageId\nmsg-1\n\
         Subject\nAlarm triggered\n\
         Timestamp\n{NOW_ISO}\n\
         TopicArn\n{TOPIC_A}\n\
         Type\nNotification\n"
    );
    assert_eq!(build_string_to_sign(&with_subject), expected_with_subject);

    let without_subject = make_notification(TOPIC_A, "msg-2", None, "hello", BTreeMap::new());
    let expected_without_subject = format!(
        "Message\nhello\n\
         MessageId\nmsg-2\n\
         Timestamp\n{NOW_ISO}\n\
         TopicArn\n{TOPIC_A}\n\
         Type\nNotification\n"
    );
    assert_eq!(
        build_string_to_sign(&without_subject),
        expected_without_subject
    );
}

#[test]
fn req_sns_01_string_to_sign_confirmation_and_unsubscribe() {
    let sub = make_subscription_confirmation(TOPIC_A, "sub-1", NOW_ISO, SUBSCRIBE_URL);
    let expected_sub = format!(
        "Message\nYou have chosen to subscribe to the topic {TOPIC_A}.\nTo confirm the subscription, visit the SubscribeURL included in this message.\n\
         MessageId\nsub-1\n\
         SubscribeURL\n{SUBSCRIBE_URL}\n\
         Timestamp\n{NOW_ISO}\n\
         Token\ntest-token-123\n\
         TopicArn\n{TOPIC_A}\n\
         Type\nSubscriptionConfirmation\n"
    );
    assert_eq!(build_string_to_sign(&sub), expected_sub);

    let unsub = make_unsubscribe_confirmation(TOPIC_A, "unsub-1", NOW_ISO);
    assert!(build_string_to_sign(&unsub).ends_with("Type\nUnsubscribeConfirmation\n"));
}

#[test]
fn req_sns_01_verify_signature_v1_and_v2_with_test_key() {
    let primary = primary_identity();
    let secondary = secondary_identity();
    let expired = expired_identity();
    let now = now_timestamp();

    for version in [SignatureVersion::V1, SignatureVersion::V2] {
        let signed = sign_message(
            primary,
            version,
            make_notification(
                TOPIC_A,
                "msg-sig-test",
                Some("Deployment complete"),
                "body with \"quotes\" and\nnewline",
                BTreeMap::new(),
            ),
        );
        // Round-trip through JSON to verify unescaped fields match the signed string.
        let json = message_to_json(&signed);
        let parsed = SnsMessage::from_json_bytes(json.as_bytes()).expect("parse signed JSON");
        assert!(verify_signature_with_pem(&parsed, &primary.cert_pem, now).is_ok());

        // Wrong certificate / public key is rejected.
        assert_eq!(
            verify_signature_with_pem(&parsed, &secondary.cert_pem, now),
            Err(SnsError::InvalidSignature)
        );

        // Tampered payload is rejected.
        let mut tampered = parsed.clone();
        if let SnsMessage::Notification(ref mut n) = tampered {
            n.message.push('!');
        }
        assert_eq!(
            verify_signature_with_pem(&tampered, &primary.cert_pem, now),
            Err(SnsError::InvalidSignature)
        );
    }

    // Expired certificate is rejected.
    let signed_by_expired = sign_message(
        expired,
        SignatureVersion::V2,
        make_notification(TOPIC_A, "msg-exp", None, "hello", BTreeMap::new()),
    );
    assert!(matches!(
        verify_signature_with_pem(&signed_by_expired, &expired.cert_pem, now),
        Err(SnsError::CertificateNotValidAt { .. })
    ));

    // Certificate whose subject CN is not issued for Amazon SNS is rejected.
    let wrong_subject = wrong_subject_identity();
    let signed_by_wrong_subject = sign_message(
        wrong_subject,
        SignatureVersion::V2,
        make_notification(TOPIC_A, "msg-wrong-cn", None, "hello", BTreeMap::new()),
    );
    assert!(matches!(
        verify_signature_with_pem(&signed_by_wrong_subject, &wrong_subject.cert_pem, now),
        Err(SnsError::InvalidCertificate(_))
    ));

    // Unsupported signature version and invalid Base64 signature are rejected.
    let mut bad_ver = make_notification(TOPIC_A, "msg-bad-ver", None, "hi", BTreeMap::new());
    if let SnsMessage::Notification(ref mut n) = bad_ver {
        n.signature_version = "3".to_string();
        n.signature = "AAAA".to_string();
    }
    assert_eq!(
        verify_signature_with_pem(&bad_ver, &primary.cert_pem, now),
        Err(SnsError::UnsupportedSignatureVersion("3".to_string()))
    );

    let mut bad_b64 = make_notification(TOPIC_A, "msg-bad-b64", None, "hi", BTreeMap::new());
    if let SnsMessage::Notification(ref mut n) = bad_b64 {
        n.signature = "not-valid-base64!!!".to_string();
    }
    assert_eq!(
        verify_signature_with_pem(&bad_b64, &primary.cert_pem, now),
        Err(SnsError::InvalidSignatureEncoding)
    );
}

#[test]
fn req_sns_01_validate_signing_cert_url_accepts_only_amazon_sns_hosts() {
    let valid_urls = [
        CERT_URL,
        "https://sns.ap-northeast-1.amazonaws.com/SimpleNotificationService-abc.pem",
        "https://sns.us-gov-west-1.amazonaws.com/SimpleNotificationService-gov.pem",
        "https://sns.us-iso-east-1.amazonaws.com/SimpleNotificationService-iso.pem",
        "https://sns.cn-north-1.amazonaws.com.cn/SimpleNotificationService-cn.pem",
    ];
    for url in valid_urls {
        assert!(
            validate_signing_cert_url(url).is_ok(),
            "expected valid: {url}"
        );
    }

    let invalid_urls = [
        "http://sns.us-east-1.amazonaws.com/SimpleNotificationService-test.pem",
        "https://evil.example.com/SimpleNotificationService-test.pem",
        "https://sns.us-east-1.amazonaws.com.evil.com/cert.pem",
        "https://sns.evil.us-east-1.amazonaws.com/cert.pem",
        "https://sns.s3-us-west-2.amazonaws.com/cert.pem",
        "https://sns.s3.amazonaws.com/cert.pem",
        "https://sns.s3-website-us-east-1.amazonaws.com/cert.pem",
        "https://sns.my-bucket.amazonaws.com/cert.pem",
        "https://sns..amazonaws.com/cert.pem",
        "https://sns.-us-east-1.amazonaws.com/cert.pem",
        "https://sns.us-east-1-.amazonaws.com/cert.pem",
        "https://user:pass@sns.us-east-1.amazonaws.com/cert.pem",
        "https://sns.us-east-1.amazonaws.com:8443/cert.pem",
        "https://sns.us-east-1.amazonaws.com/not-a-pem.txt",
        "https://sns.us-east-1.amazonaws.com/cert.pem?x=1",
        "https://sns.us-east-1.amazonaws.com/cert.pem#frag",
        "https://127.0.0.1/cert.pem",
        "not a url",
    ];
    for url in invalid_urls {
        assert!(
            matches!(
                validate_signing_cert_url(url),
                Err(SnsError::UntrustedSigningCertUrl { .. })
            ),
            "expected invalid: {url}"
        );
    }

    assert!(is_amazon_sns_host("sns.eu-central-1.amazonaws.com"));
    assert!(!is_amazon_sns_host("sqs.eu-central-1.amazonaws.com"));
    assert!(!is_amazon_sns_host("sns.s3-us-west-2.amazonaws.com"));
}

#[test]
fn req_sns_02_check_topic_subscribed_accepts_only_subscribed_aws_sns_topics() {
    let mut subs = Subscriptions::new();
    subs.insert(Subscription {
        source: Source::AwsSns,
        target: topic_target(TOPIC_A),
        thread: ThreadId::new("T1").expect("thread"),
    });
    subs.insert(Subscription {
        source: Source::Github,
        target: t3_signal_core::Target::new(Source::Github, UNSUBSCRIBED_TOPIC).expect("target"),
        thread: ThreadId::new("T1").expect("thread"),
    });

    let sns_topics = subscribed_sns_topics(&subs);
    assert_eq!(sns_topics.len(), 1);
    assert_eq!(
        check_topic_subscribed(TOPIC_A, &sns_topics),
        Ok(topic_target(TOPIC_A))
    );
    assert_eq!(
        check_topic_subscribed(UNSUBSCRIBED_TOPIC, &sns_topics),
        Err(SnsError::UnsubscribedTopic(UNSUBSCRIBED_TOPIC.to_string()))
    );
    assert_eq!(
        check_topic_subscribed("", &sns_topics),
        Err(SnsError::EmptyTopicArn)
    );
}

#[test]
fn req_sns_03_subscribe_url_validation_and_verified_notification_acceptance() {
    assert!(validate_subscribe_url(SUBSCRIBE_URL).is_ok());
    assert!(matches!(
        validate_subscribe_url("https://evil.example.com/?Action=ConfirmSubscription"),
        Err(SnsError::UntrustedSubscribeUrl { .. })
    ));
    assert!(matches!(
        validate_subscribe_url("http://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription"),
        Err(SnsError::UntrustedSubscribeUrl { .. })
    ));
    assert!(matches!(
        validate_subscribe_url(
            "https://sns.s3-us-west-2.amazonaws.com/?Action=ConfirmSubscription"
        ),
        Err(SnsError::UntrustedSubscribeUrl { .. })
    ));

    // A fresh state (e.g. after daemon restart or out-of-band confirmation) accepts a verified
    // Notification for a subscribed topic without requiring a local confirmation record.
    let subscribed = BTreeSet::from([topic_target(TOPIC_A)]);
    let SnsMessage::Notification(notif) = make_notification(
        TOPIC_A,
        "msg-after-restart",
        Some("Hi"),
        "body",
        BTreeMap::new(),
    ) else {
        unreachable!();
    };
    let mut state = SnsState::new();
    assert!(matches!(
        state.accept_notification(&notif, &subscribed, now_timestamp()),
        Ok(NotificationOutcome::Accepted(_))
    ));
    assert!(state.is_message_id_accepted("msg-after-restart"));
}

#[test]
fn req_sns_05_duplicate_message_id_is_not_processed_twice() {
    let subscribed = BTreeSet::from([topic_target(TOPIC_A)]);
    let mut state = SnsState::new();

    // Unsubscribed rejection must not pollute MessageId deduplication state.
    let SnsMessage::Notification(unsub_notif) = make_notification(
        UNSUBSCRIBED_TOPIC,
        "dup-id-1",
        Some("Rejected"),
        "body",
        BTreeMap::new(),
    ) else {
        unreachable!();
    };
    assert_eq!(
        state.accept_notification(&unsub_notif, &subscribed, now_timestamp()),
        Err(SnsError::UnsubscribedTopic(UNSUBSCRIBED_TOPIC.to_string()))
    );
    assert!(!state.is_message_id_accepted("dup-id-1"));

    let SnsMessage::Notification(notif) = make_notification(
        TOPIC_A,
        "dup-id-1",
        Some("Release v1.0"),
        "deployed",
        BTreeMap::new(),
    ) else {
        unreachable!();
    };

    let first = state
        .accept_notification(&notif, &subscribed, now_timestamp())
        .expect("first notification accepted");
    assert!(matches!(first, NotificationOutcome::Accepted(_)));
    assert!(matches!(first.into_source_state(), SourceState::Changed(_)));

    let second = state
        .accept_notification(&notif, &subscribed, now_timestamp())
        .expect("retry handled as duplicate");
    assert_eq!(
        second,
        NotificationOutcome::Duplicate {
            message_id: "dup-id-1".to_string()
        }
    );
    assert_eq!(second.into_source_state(), SourceState::Unchanged);
}

#[test]
fn req_sns_07_confirmation_token_freshness_two_day_window() {
    assert_eq!(
        parse_sns_timestamp("2026-01-01T00:00:00.000Z"),
        Ok(UtcTimestamp::from_unix_seconds(NOW_SECS))
    );
    assert_eq!(
        parse_sns_timestamp("2026-01-01T00:00:00Z"),
        Ok(UtcTimestamp::from_unix_seconds(NOW_SECS))
    );
    assert_eq!(
        parse_sns_timestamp("2024-02-29T23:59:59Z"),
        Ok(UtcTimestamp::from_unix_seconds(1_709_251_199))
    );
    assert!(matches!(
        parse_sns_timestamp("2025-02-29T00:00:00Z"),
        Err(SnsError::InvalidTimestamp(_))
    ));

    // Exactly two days (172,800s) is valid.
    let at_exact_limit = UtcTimestamp::from_unix_seconds(NOW_SECS + CONFIRMATION_TOKEN_TTL_SECS);
    assert!(check_confirmation_freshness(NOW_ISO, at_exact_limit).is_ok());

    // One second past two days is expired.
    let past_limit = UtcTimestamp::from_unix_seconds(NOW_SECS + CONFIRMATION_TOKEN_TTL_SECS + 1);
    assert_eq!(
        check_confirmation_freshness(NOW_ISO, past_limit),
        Err(SnsError::ConfirmationTokenExpired {
            sent_at: UtcTimestamp::from_unix_seconds(NOW_SECS),
            now: past_limit,
        })
    );

    // Small clock skew where `now` is slightly before `Timestamp` is accepted.
    let slight_skew = UtcTimestamp::from_unix_seconds(NOW_SECS - 5);
    assert!(check_confirmation_freshness(NOW_ISO, slight_skew).is_ok());
}

#[test]
fn req_sns_09_notification_256_kib_payload_size_and_change_construction() {
    let mut attrs = BTreeMap::new();
    let attr_name = "origin".to_string();
    let attr = MessageAttribute {
        data_type: "String".to_string(),
        value: "monitoring-pipeline".to_string(),
    };
    let attr_bytes = attr_name.len() + attr.data_type.len() + attr.value.len();
    attrs.insert(attr_name, attr);

    let msg_body = "x".repeat(MAX_NOTIFICATION_PAYLOAD_BYTES - attr_bytes);
    let SnsMessage::Notification(notif) =
        make_notification(TOPIC_A, "msg-256k", None, &msg_body, attrs)
    else {
        unreachable!();
    };
    assert_eq!(
        notification_payload_bytes(&notif),
        MAX_NOTIFICATION_PAYLOAD_BYTES
    );

    let change = notification_to_change(&notif, topic_target(TOPIC_A), now_timestamp());
    assert_eq!(change.source, Source::AwsSns);
    assert_eq!(change.target, topic_target(TOPIC_A));
    assert_eq!(change.link, None);
    assert_eq!(change.noticed_at, now_timestamp());
    assert!(!change.summary.contains('\n'));

    // Pure core rendering keeps the 256 KiB notification within REQ-T3-06.
    let rendered = change.notification().render();
    let utf16_len: usize = rendered.chars().map(char::len_utf16).sum();
    assert!(utf16_len <= MAX_MESSAGE_LEN);
    assert!(rendered.ends_with("\n- link: none"));

    // Summary precedence: Subject > first non-empty Message line > fallback MessageId.
    let SnsMessage::Notification(with_subj) = make_notification(
        TOPIC_A,
        "id-1",
        Some("  High CPU\r\nAlert  "),
        "ignored body line",
        BTreeMap::new(),
    ) else {
        unreachable!();
    };
    assert_eq!(notification_summary(&with_subj), "High CPU Alert");

    let SnsMessage::Notification(from_body) = make_notification(
        TOPIC_A,
        "id-2",
        Some("   \n  "),
        "\n\n  First real line  \nSecond line",
        BTreeMap::new(),
    ) else {
        unreachable!();
    };
    assert_eq!(notification_summary(&from_body), "First real line");

    let SnsMessage::Notification(fallback) =
        make_notification(TOPIC_A, "id-3", None, "  \n  ", BTreeMap::new())
    else {
        unreachable!();
    };
    assert_eq!(notification_summary(&fallback), "notification id-3");
}

#[test]
fn pure_header_consistency_and_config_validation() {
    let msg = make_notification(TOPIC_A, "hdr-1", None, "hello", BTreeMap::new());
    let matching = SnsHeaders {
        message_type: Some("Notification"),
        message_id: Some("hdr-1"),
        topic_arn: Some(TOPIC_A),
        subscription_arn: Some("arn:aws:sns:us-east-1:123456789012:t3-signal-alerts:sub-1"),
    };
    assert!(check_headers(&matching, &msg).is_ok());

    let mismatch = SnsHeaders {
        message_type: Some("SubscriptionConfirmation"),
        ..matching
    };
    assert!(matches!(
        check_headers(&mismatch, &msg),
        Err(SnsError::HeaderMismatch {
            header: "x-amz-sns-message-type",
            ..
        })
    ));

    assert_eq!(
        parse_listen_addr("127.0.0.1:8080")
            .expect("valid socket addr")
            .port(),
        8080
    );
    assert!(matches!(
        parse_listen_addr("not-an-addr"),
        Err(ConfigError::InvalidListenAddr { .. })
    ));

    assert_eq!(
        listen_addr_from_env_with(|var| {
            assert_eq!(var, LISTEN_ADDR_ENV);
            Ok("127.0.0.1:9090".to_string())
        })
        .expect("valid env addr")
        .port(),
        9090
    );
    assert!(matches!(
        listen_addr_from_env_with(|_| Err(VarError::NotPresent)),
        Err(ConfigError::MissingListenAddr {
            var: LISTEN_ADDR_ENV
        })
    ));
    assert!(matches!(
        listen_addr_from_env_with(|_| Ok("   ".to_string())),
        Err(ConfigError::MissingListenAddr {
            var: LISTEN_ADDR_ENV
        })
    ));
    assert!(matches!(
        listen_addr_from_env_with(|_| Err(VarError::NotUnicode(OsString::new()))),
        Err(ConfigError::NonUnicodeListenAddr {
            var: LISTEN_ADDR_ENV
        })
    ));
    assert!(matches!(
        listen_addr_from_env_with(|_| Ok("bad-addr".to_string())),
        Err(ConfigError::InvalidListenAddr {
            var: Some(LISTEN_ADDR_ENV),
            ..
        })
    ));

    assert!(
        SnsConfig::new()
            .with_response_timeout(Duration::ZERO)
            .is_err()
    );
    assert!(
        SnsConfig::new()
            .with_response_timeout(DELIVERY_RESPONSE_DEADLINE + Duration::from_secs(1))
            .is_err()
    );
    assert!(
        SnsConfig::new()
            .with_response_timeout(DELIVERY_RESPONSE_DEADLINE)
            .is_ok()
    );
}

#[test]
fn req_sns_05_accepted_message_id_stays_duplicate_after_many_later_messages_with_default_config() {
    // The daemon builds its state from the default configuration; it must not bound the
    // number of remembered MessageIds.
    let _config = SnsConfig::default();
    let subscribed = BTreeSet::from([topic_target(TOPIC_A)]);
    let mut state = SnsState::new();
    let notification = |id: &str| {
        let SnsMessage::Notification(n) =
            make_notification(TOPIC_A, id, Some("subject"), "body", BTreeMap::new())
        else {
            unreachable!();
        };
        n
    };

    let first = notification("first-id");
    let outcome = state
        .accept_notification(&first, &subscribed, now_timestamp())
        .expect("first notification accepted");
    assert!(matches!(outcome, NotificationOutcome::Accepted(_)));

    for i in 0..100_000 {
        let later = notification(&format!("later-id-{i}"));
        let outcome = state
            .accept_notification(&later, &subscribed, now_timestamp())
            .expect("distinct notification accepted");
        assert!(matches!(outcome, NotificationOutcome::Accepted(_)));
    }

    let retry = state
        .accept_notification(&first, &subscribed, now_timestamp())
        .expect("retry handled as duplicate");
    assert_eq!(
        retry,
        NotificationOutcome::Duplicate {
            message_id: "first-id".to_string()
        }
    );

    let fresh = notification("fresh-id");
    let outcome = state
        .accept_notification(&fresh, &subscribed, now_timestamp())
        .expect("fresh notification accepted");
    assert!(matches!(outcome, NotificationOutcome::Accepted(_)));
}
