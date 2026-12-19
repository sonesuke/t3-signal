---
type: Use Case
title: Unsubscribe from a source
description: The `T3 Code thread` unsubscribes from a source with `unsubscribe`, so that the daemon stops notifying it about changes of that source.
tags:
  - t3-signal
  - use-case
  - unsubscribe
---

# Unsubscribe from a source

## Scenario

### Unsubscribe from a source to stop being told about its changes

- Subject: the `T3 Code thread`.
- Purpose: to stop being told about the changes of a source.
- Starting state:
  - `daemon` is `reachable`.
  - `subscriptions` is `subscription for (thread, source, target) exists`.
  - The `T3 Code thread` runs in T3 Code, so an `omitted` `thread` resolves to its own thread id.
- Steps:
  1. The `T3 Code thread` runs `unsubscribe` with `source` = `github`, `target` = `non-empty`, and `thread` = `omitted`.
- Expected end state:
  - `subscriptions` is `no subscription for (thread, source, target)`.
  - `daemon` is `reachable`.
