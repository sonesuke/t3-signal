---
type: Use Case
title: List the current subscriptions
description: The `T3 Code thread` runs `list` to see its current subscriptions, the sources it is told about.
tags:
  - t3-signal
  - use-case
  - list
---

# List the current subscriptions

## Scenario

### List the current subscriptions to decide which sources it wants to be told about and which it no longer wants to be told about

- Subject: the `T3 Code thread`.
- Purpose: to decide which sources it wants to be told about and which it no longer wants to be told about.
- Starting state:
  - `daemon` is `reachable`.
  - `subscriptions` is `subscribed, thread has others, target has no others`.
  - The `T3 Code thread` runs in T3 Code, so an `omitted` `thread` resolves to its own thread id.
  - The key is the `T3 Code thread`'s own thread id, `github`, and a non-empty target.
- Steps:
  1. The `T3 Code thread` runs `list` with `thread` = `omitted` and `--format` = `text`.
- Expected end state:
  - `subscriptions` is `subscribed, thread has others, target has no others`.
  - `daemon` is `reachable`.
