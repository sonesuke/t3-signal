---
type: Use Case
title: Subscribe to a source and be notified of a change in it
description: The `T3 Code thread` subscribes to a source with `subscribe`, and the daemon then runs `watch-and-notify` and notifies it about a change in that source.
tags:
  - t3-signal
  - use-case
  - subscribe
  - watch-and-notify
---

# Subscribe to a source and be notified of a change in it

## Scenario

### Subscribe to a source and be told about a change in it

- Subject: the `T3 Code thread`.
- Purpose: to be told about the changes of a source.
- Starting state:
  - `daemon` is `reachable`.
  - `subscriptions` is `not subscribed, thread has no others, target has no others`.
  - `source state` is `changed`.
  - `post acceptance` is `accepts posts`.
  - The `T3 Code thread` runs in T3 Code, so an `omitted` `thread` resolves to its own thread id.
  - The key is the `T3 Code thread`'s own thread id, `github`, and the non-empty target that the first step names.
- Steps:
  1. The `T3 Code thread` runs `subscribe` with `source` = `github`, `target` = `non-empty`, and `thread` = `omitted`.
  2. The daemon runs `watch-and-notify`; it takes no arguments.
- Expected end state:
  - `daemon` is `reachable`.
  - `subscriptions` is `subscribed, thread has no others, target has no others`.
  - `source state` is `unchanged`.
  - `post acceptance` is `accepts posts`.
