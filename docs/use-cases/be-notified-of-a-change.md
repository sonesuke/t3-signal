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
  - `subscriptions` is `one or more`.
  - `source` is `github`.
  - `source state` is `changed`.
  - `thread` is `accepts posts`.
- Steps:
  1. The daemon runs `watch-and-notify`; it takes no arguments.
- Expected end state:
  - `source state` is `unchanged`.
  - `subscriptions` is `one or more`.
  - `source` is `github`.
  - `thread` is `accepts posts`.
