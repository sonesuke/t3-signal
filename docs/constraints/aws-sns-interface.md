---
type: Constraint
title: AWS SNS Interface
description: The message delivery AWS SNS exposes to an external program through an Amazon SQS queue, its subscription, message format, signature, retries, message size, and authentication, as stated in AWS documentation.
tags:
  - t3-signal
  - constraint
  - aws-sns
---

# AWS SNS Interface

## Constraint

Amazon SNS delivers a message published to a topic to a subscribed Amazon SQS queue as a queue message whose body is a JSON document with a fixed set of name-value pairs, signed by Amazon SNS. Amazon SNS defines the subscription, the subscription confirmation, the message format, the signature, the retries, the message size, and the authentication; the repository chooses none of them.

- **Subscription.** A subscription is made with the `Subscribe` action. The `sqs` protocol is the delivery of a JSON-encoded message to an Amazon SQS queue, and its endpoint is the ARN of an Amazon SQS queue. Amazon SNS sends to the queue only as the queue's access policy allows (`Subscribe` API; Fanout Amazon SNS notifications to Amazon SQS queues for asynchronous processing; Subscribing an Amazon SQS queue to an Amazon SNS topic).
- **Subscription confirmation.** If the owner of the queue creates the subscription, the subscription is automatically confirmed, for a queue in the same AWS account as the topic and for a queue in another account; for a queue in another account, the topic owner first grants `sns:Subscribe` to the queue owner's account. Any user who creates a subscription but is not the owner of the queue must confirm the subscription: Amazon SNS sends a `SubscriptionConfirmation` message to the queue, and until the subscription is confirmed, no notifications published to the topic are sent to the queue. The subscription is confirmed with the `SubscribeURL` of the message, or by calling the `ConfirmSubscription` action with the `Token` of the message. Confirmation tokens are valid for two days (`Subscribe` API; Subscribing an Amazon SQS queue to an Amazon SNS topic; Sending Amazon SNS messages to an Amazon SQS queue in a different account).
- **Message envelope.** Unless the `RawMessageDelivery` subscription attribute is `true`, the body of the queue message is the JSON document of the message. The JSON document of a `Notification` has `Type`, `MessageId` (a UUID, unique for each message published; a `Notification` resent during a retry carries the message ID of the original), `TopicArn`, `Subject` (only if one was specified when publishing), `Message`, `Timestamp`, `SignatureVersion`, `Signature`, `SigningCertURL`, `UnsubscribeURL`, and `MessageAttributes` (only if the message has attributes). A `SubscriptionConfirmation` has `Type`, `MessageId`, `Token`, `TopicArn`, `Message`, `SubscribeURL`, `Timestamp`, `SignatureVersion`, `Signature`, and `SigningCertURL`. With `RawMessageDelivery` set to `true`, any Amazon SNS metadata is stripped from the published message and the message is sent as is, so the body of the queue message is the raw `Message` without the JSON document, and at most 10 message attributes can be sent (Fanout Amazon SNS notifications to Amazon SQS queues for asynchronous processing; HTTP/HTTPS notification JSON format; HTTP/HTTPS subscription confirmation JSON format; Amazon SNS raw message delivery).
- **Signature.** `Signature` is a Base64-encoded `SHA1withRSA` (`SignatureVersion` 1) or `SHA256withRSA` (`SignatureVersion` 2) signature over a string to sign built from the message's fields in a fixed order, each as the key name, a newline, the value, and a newline: `Message`, `MessageId`, `Subject` (if present), `Timestamp`, `TopicArn`, and `Type` for a `Notification`; `Message`, `MessageId`, `SubscribeURL`, `Timestamp`, `Token`, `TopicArn`, and `Type` for a confirmation. The string to sign ends with a single trailing newline, and escaped characters in the fields are converted back to their original form. Topics default to `SignatureVersion` 1, and the version is set with `SetTopicAttributes`; `SignatureVersion` 2 is the recommended option. The public key is in the X.509 certificate at `SigningCertURL`, which must be from a trusted AWS domain, for example `https://sns.us-east-1.amazonaws.com`, retrieved over HTTPS, issued by Amazon SNS, and with a valid chain of trust. The signature is verified before any Amazon SNS message is processed (Configuring the message signature version on Amazon SNS topics; Verifying the signatures of Amazon SNS messages; Verifying the signature of an Amazon SNS message when using HTTP query-based requests).
- **Retries.** For an Amazon SQS endpoint, Amazon SNS makes 3 immediate retries, 2 pre-backoff retries 1 second apart, 10 backoff retries with exponential backoff from 1 to 20 seconds, and 100,000 post-backoff retries 20 seconds apart: 100,015 attempts over 23 days. Except for HTTP/S, the Amazon SNS-defined delivery policies cannot be changed. When the delivery policy is exhausted, Amazon SNS stops retrying and discards the message, unless a dead-letter queue is attached to the subscription (Amazon SNS message delivery retries).
- **Message size.** A topic accepts messages up to its `MaximumMessageSize`, 262,144 bytes (256 KiB) by default and from 1,024 to 1,048,576 bytes. The combined size of the message body and the message attributes is validated against it on publish. Amazon SQS endpoints are supported by topics with `MaximumMessageSize` above 256 KiB, and Amazon SNS delivers a message to a subscribed Amazon SQS queue up to the Amazon SQS maximum supported message size; the queue's own `MaximumMessageSize` does not apply to messages from Amazon SNS (Publishing large messages with Amazon SNS).
- **Authentication.** The AWS API actions (`Subscribe`, `ConfirmSubscription`, `Unsubscribe`, `Publish`) are called over HTTPS and signed with AWS Signature Version 4 (SigV4): a signature calculated with AWS credentials and added to the request as an `Authorization` header, with a signing key scoped to a single AWS service, in a single AWS region, on a particular day. A request whose credential signature is not valid is rejected with `InvalidSecurity` (HTTP 403) (`Subscribe` API; AWS Signature Version 4 for API requests).

## Origin

- Amazon SNS API Reference, `Subscribe` API: <https://docs.aws.amazon.com/sns/latest/api/API_Subscribe.html>
- Amazon SNS Developer Guide, Fanout Amazon SNS notifications to Amazon SQS queues for asynchronous processing: <https://docs.aws.amazon.com/sns/latest/dg/sns-sqs-as-subscriber.html>
- Amazon SNS Developer Guide, Subscribing an Amazon SQS queue to an Amazon SNS topic: <https://docs.aws.amazon.com/sns/latest/dg/subscribe-sqs-queue-to-sns-topic.html>
- Amazon SNS Developer Guide, Sending Amazon SNS messages to an Amazon SQS queue in a different account: <https://docs.aws.amazon.com/sns/latest/dg/sns-send-message-to-sqs-cross-account.html>
- Amazon SNS Developer Guide, HTTP/HTTPS notification JSON format: <https://docs.aws.amazon.com/sns/latest/dg/http-notification-json.html>
- Amazon SNS Developer Guide, HTTP/HTTPS subscription confirmation JSON format: <https://docs.aws.amazon.com/sns/latest/dg/http-subscription-confirmation-json.html>
- Amazon SNS Developer Guide, Amazon SNS raw message delivery: <https://docs.aws.amazon.com/sns/latest/dg/sns-large-payload-raw-message-delivery.html>
- Amazon SNS Developer Guide, Configuring the message signature version on Amazon SNS topics: <https://docs.aws.amazon.com/sns/latest/dg/sns-verify-signature-of-message-configure-message-signature.html>
- Amazon SNS Developer Guide, Verifying the signatures of Amazon SNS messages: <https://docs.aws.amazon.com/sns/latest/dg/sns-verify-signature-of-message.html>
- Amazon SNS Developer Guide, Verifying the signature of an Amazon SNS message when using HTTP query-based requests: <https://docs.aws.amazon.com/sns/latest/dg/sns-verify-signature-of-message-verify-message-signature.html>
- Amazon SNS Developer Guide, Amazon SNS message delivery retries: <https://docs.aws.amazon.com/sns/latest/dg/sns-message-delivery-retries.html>
- Amazon SNS Developer Guide, Publishing large messages with Amazon SNS: <https://docs.aws.amazon.com/sns/latest/dg/large-message-payloads.html>
- AWS IAM User Guide, AWS Signature Version 4 for API requests: <https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv.html>

## Requirements

- REQ-SNS-01: A message is treated as from Amazon SNS only if its `Signature` verifies against the string to sign built from the fields of its `Type`, with the public key of the X.509 certificate at its `SigningCertURL`, and its `SigningCertURL` is an Amazon SNS host on an AWS domain.
- REQ-SNS-02: A message whose `TopicArn` is not the ARN of a topic the daemon subscribed to is rejected.
- REQ-SNS-03: A `SubscriptionConfirmation` in the body of a queue message is confirmed, by fetching its `SubscribeURL` or by calling `ConfirmSubscription` with its `Token`, before any `Notification` of that subscription is accepted.
- REQ-SNS-05: A `Notification` whose `MessageId` was already accepted is a retry of that message and is not processed twice.
- REQ-SNS-06: Every AWS API request the daemon makes (`Subscribe`, `ConfirmSubscription`, `Unsubscribe`) is an HTTPS request signed with Signature Version 4.
- REQ-SNS-07: A confirmation token is used within two days of its `SubscriptionConfirmation`.
- REQ-SNS-08: A `Notification` whose delivery to the queue failed is not assumed to be delivered again once the delivery policy is exhausted.
- REQ-SNS-09: A queue message is accepted whose body is the JSON document of a `Notification` up to 1,048,576 bytes, the Amazon SQS maximum supported message size up to which Amazon SNS delivers to a queue.
