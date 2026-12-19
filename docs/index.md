---
okf_version: "0.3"
title: t3-signal Specification
description: Specification bundle for t3-signal defining its actors, expected behaviors with their requirements, external constraints, use cases, and design and operations rules; use it to learn what the daemon and its commands must do and under which constraints.
license: MIT
---

# t3-signal Specification

* [Actors](actors/) - The actors of t3-signal: the `T3 Code thread` that uses it and the `daemon` that posts the notifications.
* [Behaviors](behaviors/) - Expected behaviors of `subscribe`, `unsubscribe`, `list`, and `watch-and-notify`, with their REQ-* requirements.
* [Constraints](constraints/) - External specifications that t3-signal obeys (OKF v0.3 and the interfaces of GitHub, AWS SNS, Microsoft Teams, and T3 Code), with their REQ-* requirements.
* [Rules](rules/) - Design rules for the Rust source code of t3-signal and the operations rule for the sonesuke/t3-signal repository.
* [Use Cases](use-cases/) - Scenarios in which the `T3 Code thread` subscribes to a source, unsubscribes from it, lists its current subscriptions, and is notified of a change.
