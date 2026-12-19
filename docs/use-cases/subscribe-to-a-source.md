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
  - `subscriptions` is `no subscription for (thread, source, target)`.
  - The `T3 Code thread` runs in T3 Code, so an `omitted` `thread` resolves to its own thread id.
- Steps:
  1. The `T3 Code thread` runs `subscribe` with `source` = `github`, `target` = `non-empty`, and `thread` = `omitted`.
- Expected end state:
  - `subscriptions` is `subscription for (thread, source, target) exists`.
  - `daemon` is `reachable`.
