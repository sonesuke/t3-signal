---
type: Actor
title: T3 Code thread
description: An agent thread in T3 Code that uses t3-signal to be told about changes in the sources it is subscribed to.
tags:
  - t3-signal
  - actor
  - t3-code
---

# T3 Code thread

## Actor

The `T3 Code thread` is an agent thread running in T3 Code, identified by its thread id. It is the one who uses `t3-signal`, and it is the primary user.

- It decides which sources it wants to be told about and which it no longer wants to be told about.
- It reads the notifications that the daemon posts into it.
- It acts on its own: no person types commands on its behalf.
