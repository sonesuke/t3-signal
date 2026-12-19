---
type: Use Case
title: Subscribe to a source
description: The `T3 Code thread` subscribes to a source with `subscribe`, so that the daemon notifies it about changes of that source.
tags:
  - t3-signal
  - use-case
  - subscribe
---

# Subscribe to a source

## Scenario

### Subscribe to a source to be told about its changes

- Subject: the `T3 Code thread`.
- Purpose: to be told about the changes of a source.
- Starting state:
  - `daemon` is `reachable`.
  - `subscriptions` is `not subscribed, thread has no others, target has no others`.
  - The `T3 Code thread` runs in T3 Code, so an `omitted` `thread` resolves to its own thread id.
  - The key is the `T3 Code thread`'s own thread id, `github`, and the non-empty target that the step names.
- Steps:
  1. The `T3 Code thread` runs `subscribe` with `source` = `github`, `target` = `non-empty`, and `thread` = `omitted`.
- Expected end state:
  - `subscriptions` is `subscribed, thread has no others, target has no others`.
  - `daemon` is `reachable`.
