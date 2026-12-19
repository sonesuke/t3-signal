---
type: Actor
title: daemon
description: The process of t3-signal that runs on its own, watches the sources, and posts the notifications into the T3 Code threads subscribed to them.
tags:
  - t3-signal
  - actor
  - daemon
---

# daemon

## Actor

The `daemon` is the process of `t3-signal` that runs on its own. It is the one who watches the sources and posts the notifications into each `T3 Code thread` subscribed to them.

- It acts to bring it about that each `T3 Code thread` is told about a change in a source it is subscribed to.
- It acts to bring it about that no `T3 Code thread` is told about a change in a source it is not subscribed to.
