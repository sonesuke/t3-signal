---
type: Use Case
title: Be notified of a change in a subscribed source
description: The daemon runs `watch-and-notify` and notifies the `T3 Code thread` about a change in a source it is subscribed to.
tags:
  - t3-signal
  - use-case
  - watch-and-notify
---

# Be notified of a change in a subscribed source

## Scenario

### Be notified of a change in a subscribed source

- Subject: the `T3 Code thread`.
- Purpose: to be told about a change in a source it is subscribed to.
- Starting state:
  - `subscriptions` is `subscribed, thread has no others, target has no others`.
  - `source state` is `changed`.
  - `post acceptance` is `accepts posts`.
  - The key is the `T3 Code thread`'s own thread id, `github`, and a non-empty target.
- Steps:
  1. The daemon runs `watch-and-notify`; it takes no arguments.
- Expected end state:
  - `source state` is `unchanged`.
  - `subscriptions` is `subscribed, thread has no others, target has no others`.
  - `post acceptance` is `accepts posts`.
