---
type: Constraint
title: Amazon SQS Interface
description: The interface Amazon SQS exposes to a program that reads a standard queue, its receiving, visibility timeout, deletion, retention, delivery guarantee, message size, access policy, and authentication, as stated in AWS documentation.
tags:
  - t3-signal
  - constraint
  - aws-sqs
---

# Amazon SQS Interface

## Constraint

Amazon SQS keeps a message sent to a standard queue until a program receives it with `ReceiveMessage` and deletes it with `DeleteMessage`, or until its retention period expires. Amazon SQS defines the receiving, the visibility timeout, the deletion, the retention, the delivery guarantee, the message size, the access policy, and the authentication; the repository chooses none of them.

- **Receiving.** `ReceiveMessage` retrieves one or more messages from the queue. `MaxNumberOfMessages` is the maximum number of messages to return, with valid values 1 to 10 and a default of 1. `WaitTimeSeconds` is the duration (in seconds) for which the call waits for a message to arrive in the queue before returning; if a message arrives, the call returns sooner. Each returned message carries its `MessageId`, its `ReceiptHandle`, its `Body`, the MD5 digest of the body, and, when requested with `MessageSystemAttributeNames`, system attributes such as `ApproximateReceiveCount` (the number of times the message has been received but not deleted) and `SentTimestamp` (`ReceiveMessage` API).
- **Short and long polling.** Short polling, the default, occurs when the `ReceiveMessage` call sets `WaitTimeSeconds` to 0, or when the call does not set `WaitTimeSeconds` and the queue attribute `ReceiveMessageWaitTimeSeconds` (an integer from 0 to 20 seconds, 0 by default) is 0; the queue attribute applies only to a call that does not set `WaitTimeSeconds`. With short polling, `ReceiveMessage` queries a subset of servers based on a weighted random distribution and responds immediately, even if no messages are found, so a particular request might not return all of the messages. With long polling, `ReceiveMessage` queries all servers and sends an empty response only if the polling wait time expires; the maximum long polling wait time is 20 seconds. In rare cases, an empty response is received even when the queue still contains messages (Amazon SQS short and long polling; `ReceiveMessage` API; `SetQueueAttributes` API).
- **Visibility timeout.** A received message remains in the queue but becomes temporarily invisible to other consumers for the visibility timeout. The default visibility timeout for a queue is 30 seconds, the minimum is 0 seconds, and the maximum is 12 hours; the `VisibilityTimeout` parameter of `ReceiveMessage` sets it for the returned messages, and `ChangeMessageVisibility` extends or shortens it. If the message is not deleted before the timeout expires, it becomes visible again in the queue and can be retrieved by another consumer (Amazon SQS visibility timeout; Amazon SQS message quotas; `ReceiveMessage` API).
- **Deletion.** `DeleteMessage` deletes a message with its `ReceiptHandle`, not its `MessageId`. A message received more than once gets a different `ReceiptHandle` each time, and the `ReceiptHandle` from the most recent receipt must be used: with an old `ReceiptHandle`, the request succeeds, but the message might not be deleted. A `ReceiptHandle` that is not valid is rejected with `ReceiptHandleIsInvalid` (`DeleteMessage` API).
- **Retention.** Amazon SQS automatically deletes messages left in a queue longer than the retention period configured for the queue, `MessageRetentionPeriod`: 4 days (345,600 seconds) by default, from 60 seconds to 1,209,600 seconds (14 days). A message is deleted at the end of its retention period whether or not it was received (`DeleteMessage` API; What is Amazon Simple Queue Service?; Amazon SQS message quotas; `SetQueueAttributes` API).
- **Delivery guarantee.** A standard queue ensures at-least-once message delivery: more than one copy of a message might be delivered, and messages may occasionally arrive out of order. For a standard queue, it is possible to receive a message even after it is deleted, and applications are designed to be idempotent (Amazon SQS standard queues; Amazon SQS at-least-once delivery; `DeleteMessage` API).
- **Message size.** The minimum message size is 1 byte (1 character) and the maximum is 1,048,576 bytes (1 MiB) (Amazon SQS message quotas).
- **Access policy.** Amazon SNS sends a message of a topic to a queue only if the queue's access policy allows the Amazon SNS service principal the action `sqs:SendMessage` on the queue. For example, the service principal is `sns.amazonaws.com` for a topic and a queue in the same Region. When one of the Regions is an opt-in Region, the policy specifies a different, Regional service principal: `sns.<topic-region>.amazonaws.com` for a topic in an opt-in Region delivering to a queue in a default-enabled Region (for example `sns.ap-east-1.amazonaws.com` for a topic in Asia Pacific (Hong Kong) and a queue in US East (N. Virginia)), and `sns.<queue-region>.amazonaws.com` for a queue in an opt-in Region. The `aws:SourceArn` or `aws:SourceAccount` global condition key protects against the confused deputy scenario: for example, the condition `ArnEquals` on `aws:SourceArn` equal to the ARN of the topic, with one `Statement` element for each topic when the queue is subscribed to multiple topics; for a queue subscribed to multiple topics, `aws:SourceAccount` can be used instead (Subscribing an Amazon SQS queue to an Amazon SNS topic; Sending Amazon SNS messages to an Amazon SQS queue or AWS Lambda function in a different Region).
- **Authentication.** The Amazon SQS API actions (`ReceiveMessage`, `DeleteMessage`, `ChangeMessageVisibility`) are requests made over HTTPS and signed with AWS Signature Version 4 (SigV4), the AWS signing protocol for adding authentication information to AWS API requests; a request that was not made over HTTPS or did not use SigV4 is rejected with `InvalidSecurity`. The default protocol of a request is the AWS JSON protocol, with the header `X-Amz-Target` naming the action (for example `AmazonSQS.ReceiveMessage`) and the `Content-Type` `application/x-amz-json-1.0` (`ReceiveMessage` API; `DeleteMessage` API; AWS Signature Version 4 for API requests).

## Origin

- Amazon SQS API Reference, `ReceiveMessage` API: <https://docs.aws.amazon.com/AWSSimpleQueueService/latest/APIReference/API_ReceiveMessage.html>
- Amazon SQS API Reference, `DeleteMessage` API: <https://docs.aws.amazon.com/AWSSimpleQueueService/latest/APIReference/API_DeleteMessage.html>
- Amazon SQS Developer Guide, Amazon SQS short and long polling: <https://docs.aws.amazon.com/AWSSimpleQueueService/latest/SQSDeveloperGuide/sqs-short-and-long-polling.html>
- Amazon SQS Developer Guide, Amazon SQS visibility timeout: <https://docs.aws.amazon.com/AWSSimpleQueueService/latest/SQSDeveloperGuide/sqs-visibility-timeout.html>
- Amazon SQS Developer Guide, Amazon SQS standard queues: <https://docs.aws.amazon.com/AWSSimpleQueueService/latest/SQSDeveloperGuide/standard-queues.html>
- Amazon SQS Developer Guide, Amazon SQS at-least-once delivery: <https://docs.aws.amazon.com/AWSSimpleQueueService/latest/SQSDeveloperGuide/standard-queues-at-least-once-delivery.html>
- Amazon SQS Developer Guide, What is Amazon Simple Queue Service?: <https://docs.aws.amazon.com/AWSSimpleQueueService/latest/SQSDeveloperGuide/welcome.html>
- Amazon SQS API Reference, `SetQueueAttributes` API: <https://docs.aws.amazon.com/AWSSimpleQueueService/latest/APIReference/API_SetQueueAttributes.html>
- Amazon SQS Developer Guide, Amazon SQS message quotas: <https://docs.aws.amazon.com/AWSSimpleQueueService/latest/SQSDeveloperGuide/quotas-messages.html>
- Amazon SNS Developer Guide, Subscribing an Amazon SQS queue to an Amazon SNS topic: <https://docs.aws.amazon.com/sns/latest/dg/subscribe-sqs-queue-to-sns-topic.html>
- Amazon SNS Developer Guide, Sending Amazon SNS messages to an Amazon SQS queue or AWS Lambda function in a different Region: <https://docs.aws.amazon.com/sns/latest/dg/sns-cross-region-delivery.html>
- AWS IAM User Guide, AWS Signature Version 4 for API requests: <https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv.html>

## Requirements

- REQ-SQS-01: Messages are received with `ReceiveMessage` by long polling, with `WaitTimeSeconds` from 1 to 20 seconds set on each call, so that the queue attribute `ReceiveMessageWaitTimeSeconds` does not apply.
- REQ-SQS-02: Each `ReceiveMessage` request asks for a `MaxNumberOfMessages` from 1 to 10.
- REQ-SQS-03: A received message is deleted with `DeleteMessage` and the `ReceiptHandle` of its most recent receipt only after it is processed, and before its visibility timeout expires.
- REQ-SQS-04: A received message that is not deleted is expected to be received again after its visibility timeout expires while it remains in the queue, and is not assumed to be received again after its retention period expires.
- REQ-SQS-05: A message received more than once, including after it is deleted, is not processed twice.
- REQ-SQS-06: A message whose body is up to 1,048,576 bytes is accepted.
- REQ-SQS-07: Messages of a topic are expected in a queue only when the queue's access policy allows the Amazon SNS service principal that applies to the Regions of the topic and the queue (for example `sns.amazonaws.com` within one Region) the action `sqs:SendMessage` on the queue for that topic, for example with `aws:SourceArn` equal to the ARN of the topic or `aws:SourceAccount` equal to the topic owner's account.
- REQ-SQS-08: Every Amazon SQS API request the daemon makes is an HTTPS request signed with Signature Version 4.
