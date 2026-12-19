---
type: Constraint
title: AWS SNS Interface
description: The message delivery AWS SNS exposes to an external program, its protocols, message format, and authentication, as stated in AWS documentation.
tags:
  - t3-signal
  - constraint
  - aws-sns
---

# AWS SNS Interface

## Constraint

Amazon SNS delivers a message published to a topic to an HTTP or HTTPS endpoint as an HTTP POST request whose body is a JSON document with a fixed set of name-value pairs, signed by Amazon SNS. Amazon SNS defines the protocols, the subscription confirmation, the message format, the retries, the message size, and the authentication; the repository chooses none of them.

- **Protocols.** A subscription is made with the `Subscribe` action. For the `http` protocol, the endpoint is a public URL beginning with `http://`; for the `https` protocol, a public URL beginning with `https://`; both deliver the JSON-encoded message via an HTTP or HTTPS POST request. Amazon SNS does not support private HTTP(S) endpoints. An HTTPS endpoint must have a server certificate signed by a certificate authority trusted by Amazon SNS; Amazon SNS supports Server Name Indication, and Basic and Digest Access Authentication through a username and password in the HTTPS URL (`Subscribe` API; Fanout Amazon SNS notifications to HTTPS endpoints; Make sure your endpoint is ready to process Amazon SNS messages).
- **Subscription confirmation.** If the endpoint type is HTTP/S, the endpoint owner must confirm the subscription. Amazon SNS sends a `SubscriptionConfirmation` message to the endpoint when the subscription is created, and does not send `Notification` messages to the endpoint until the subscription is confirmed. The subscription is confirmed by visiting the `SubscribeURL` of the message, for example with an HTTP GET request, or by calling the `ConfirmSubscription` action with the `Token` of the message. Confirmation tokens are valid for two days, and an unconfirmed subscription is `pending confirmation` (`Subscribe` API; Make sure your endpoint is ready to process Amazon SNS messages; Confirm your Amazon SNS subscription).
- **Message envelope.** Every message is a POST request with the headers `x-amz-sns-message-type` (`SubscriptionConfirmation`, `Notification`, or `UnsubscribeConfirmation`), `x-amz-sns-message-id` (a UUID, unique for each message published; a `Notification` resent during a retry carries the message ID of the original), `x-amz-sns-topic-arn`, and `x-amz-sns-subscription-arn` for a `Notification` and an `UnsubscribeConfirmation`; by default the `Content-Type` is `text/plain; charset=UTF-8`. The JSON document of a `Notification` has `Type`, `MessageId`, `TopicArn`, `Subject` (only if one was specified when publishing), `Message`, `Timestamp`, `SignatureVersion`, `Signature`, `SigningCertURL`, `UnsubscribeURL`, and `MessageAttributes` (only if the message has attributes). A `SubscriptionConfirmation` and an `UnsubscribeConfirmation` have `Type`, `MessageId`, `Token`, `TopicArn`, `Message`, `SubscribeURL`, `Timestamp`, `SignatureVersion`, `Signature`, and `SigningCertURL`. With the `RawMessageDelivery` subscription attribute set to `true`, the raw `Message` is delivered without the JSON envelope (HTTP/HTTPS headers; HTTP/HTTPS notification JSON format; HTTP/HTTPS subscription confirmation JSON format; HTTP/HTTPS unsubscribe confirmation JSON format; `Subscribe` API).
- **Signature.** `Signature` is a Base64-encoded `SHA1withRSA` (`SignatureVersion` 1) or `SHA256withRSA` (`SignatureVersion` 2) signature over a string to sign built from the message's fields in a fixed order, each as the key name, a newline, the value, and a newline: `Message`, `MessageId`, `Subject` (if present), `Timestamp`, `TopicArn`, and `Type` for a `Notification`; `Message`, `MessageId`, `SubscribeURL`, `Timestamp`, `Token`, `TopicArn`, and `Type` for a confirmation. The string to sign ends with a single trailing newline, and escaped characters in the fields are converted back to their original form. Topics default to `SignatureVersion` 1, and the version is set with `SetTopicAttributes`; `SignatureVersion` 2 is the recommended option. The public key is in the X.509 certificate at `SigningCertURL`, which must be from a trusted AWS domain, for example `https://sns.us-east-1.amazonaws.com`, retrieved over HTTPS, issued by Amazon SNS, and with a valid chain of trust (Configuring the message signature version on Amazon SNS topics; Verifying the signatures of Amazon SNS messages; Verifying the signature of an Amazon SNS message when using HTTP query-based requests).
- **Response and retries.** The endpoint must respond to the POST request with a status code in the range 200–4xx; the connection times out in about 15 seconds, and a timeout or a status code outside that range is a failed attempt. Amazon SNS considers all 5XX errors and 429 errors retryable and all other errors permanent failures, which are not retried. For HTTP/S, if the initial delivery fails, Amazon SNS by default attempts up to three retries with a delay of 20 seconds between failed attempts; the delivery policy of a topic or a subscription sets the number of retries (0 to 100) and the delays, and the total policy retry time for an HTTP/S endpoint cannot be greater than 3,600 seconds. Retries apply to every message, including the subscription confirmation. When the delivery policy is exhausted, Amazon SNS stops retrying and discards the message, unless a dead-letter queue is attached to the subscription (Amazon SNS message delivery retries; Make sure your endpoint is ready to process Amazon SNS messages).
- **Message size.** A topic accepts messages up to its `MaximumMessageSize`, 262,144 bytes (256 KiB) by default and at most 1,048,576 bytes. The combined size of the message body and the message attributes is validated against it on publish. HTTP/HTTPS endpoints are supported only by topics with `MaximumMessageSize` at 256 KiB or below (Large message payloads).
- **Authentication.** The AWS API actions (`Subscribe`, `ConfirmSubscription`, `Unsubscribe`, `Publish`) are called over HTTPS and signed with AWS Signature Version 4 (SigV4): a signature calculated with AWS credentials and added to the request as an `Authorization` header, with a signing key scoped to a single AWS service, in a single AWS region, on a particular day. A request whose credential signature is not valid is rejected with `InvalidSecurity` (HTTP 403) (`Subscribe` API; AWS Signature Version 4 for API requests).

## Origin

- Amazon SNS API Reference, `Subscribe` API: <https://docs.aws.amazon.com/sns/latest/api/API_Subscribe.html>
- Amazon SNS Developer Guide, Fanout Amazon SNS notifications to HTTPS endpoints: <https://docs.aws.amazon.com/sns/latest/dg/sns-http-https-endpoint-as-subscriber.html>
- Amazon SNS Developer Guide, Step 1: Make sure your endpoint is ready to process Amazon SNS messages: <https://docs.aws.amazon.com/sns/latest/dg/SendMessageToHttp.prepare.html>
- Amazon SNS Developer Guide, Step 3: Confirm your Amazon SNS subscription: <https://docs.aws.amazon.com/sns/latest/dg/SendMessageToHttp.confirm.html>
- Amazon SNS Developer Guide, HTTP/HTTPS headers: <https://docs.aws.amazon.com/sns/latest/dg/http-header.html>
- Amazon SNS Developer Guide, HTTP/HTTPS notification JSON format: <https://docs.aws.amazon.com/sns/latest/dg/http-notification-json.html>
- Amazon SNS Developer Guide, HTTP/HTTPS subscription confirmation JSON format: <https://docs.aws.amazon.com/sns/latest/dg/http-subscription-confirmation-json.html>
- Amazon SNS Developer Guide, HTTP/HTTPS unsubscribe confirmation JSON format: <https://docs.aws.amazon.com/sns/latest/dg/http-unsubscribe-confirmation-json.html>
- Amazon SNS Developer Guide, Configuring the message signature version on Amazon SNS topics: <https://docs.aws.amazon.com/sns/latest/dg/sns-verify-signature-of-message-configure-message-signature.html>
- Amazon SNS Developer Guide, Verifying the signatures of Amazon SNS messages: <https://docs.aws.amazon.com/sns/latest/dg/sns-verify-signature-of-message.html>
- Amazon SNS Developer Guide, Verifying the signature of an Amazon SNS message when using HTTP query-based requests: <https://docs.aws.amazon.com/sns/latest/dg/sns-verify-signature-of-message-verify-message-signature.html>
- Amazon SNS Developer Guide, Amazon SNS message delivery retries: <https://docs.aws.amazon.com/sns/latest/dg/sns-message-delivery-retries.html>
- Amazon SNS Developer Guide, Large message payloads: <https://docs.aws.amazon.com/sns/latest/dg/large-message-payloads.html>
- AWS IAM User Guide, AWS Signature Version 4 for API requests: <https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv.html>

## Requirements

- REQ-SNS-01: A message is treated as from Amazon SNS only if its `Signature` verifies against the string to sign built from the fields of its `Type`, with the public key of the X.509 certificate at its `SigningCertURL`, and its `SigningCertURL` is an Amazon SNS host on an AWS domain.
- REQ-SNS-02: A message whose `TopicArn` is not the ARN of a topic the daemon subscribed to is rejected.
- REQ-SNS-03: A `SubscriptionConfirmation` is confirmed, by fetching its `SubscribeURL` or by calling `ConfirmSubscription` with its `Token`, before any `Notification` of that subscription is accepted.
- REQ-SNS-04: Every delivery is answered with a status code in the range 200–4xx within 15 seconds of its receipt.
- REQ-SNS-05: A `Notification` whose `MessageId` was already accepted is a retry of that message and is not processed twice.
- REQ-SNS-06: Every AWS API request the daemon makes (`Subscribe`, `ConfirmSubscription`, `Unsubscribe`) is an HTTPS request signed with Signature Version 4.
- REQ-SNS-07: A confirmation token is used within two days of its `SubscriptionConfirmation`.
- REQ-SNS-08: A `Notification` whose delivery failed is not assumed to be delivered again once the delivery policy is exhausted.
- REQ-SNS-09: The endpoint accepts a `Notification` whose `Message` and `MessageAttributes` together are up to 256 KiB, the largest `MaximumMessageSize` that supports HTTP/HTTPS endpoints.
