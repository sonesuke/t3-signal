---
type: Behavior
title: unsubscribe
description: Expected behavior of `unsubscribe`, the operation by which a T3 Code thread makes the daemon stop notifying it about a source.
tags:
  - t3-signal
  - behavior
  - unsubscribe
---

# unsubscribe

The daemon holds `subscriptions`: a set of records, each with `source`, `target`, and `thread`. `source` is the source that is watched: GitHub, AWS SNS, or Microsoft Teams. `target` is a non-empty string identifying what is watched, for example `owner/repo`, an SNS topic ARN, or a team and channel. `thread` is the T3 Code thread id that receives notifications.

A T3 Code thread manages its subscriptions with the `subscribe`, `unsubscribe`, and `list` commands. The commands talk to the daemon; if the daemon is unreachable the command ends with an operational error. The exit status is `0` for success, `1` when the request is well-formed but cannot be honored (for example no such subscription), and `2` for a usage error or operational error. Standard output and standard error are one short line each.

## Factors and Levels

`unsubscribe` takes the state factors `daemon` and `subscriptions`, and the argument factors `source`, `target`, and `thread`.

### State factor: `daemon`

| Level | Meaning |
| --- | --- |
| `reachable` | The command can send the request to the daemon. |
| `unreachable` | The command cannot send the request to the daemon; the command ends with an operational error. |

### State factor: `subscriptions`

| Level | Meaning |
| --- | --- |
| `no subscription for (thread, source, target)` | No record in `subscriptions` has the resolved `thread`, the `source`, and the `target` of the request. |
| `subscription for (thread, source, target) exists` | A record in `subscriptions` has the resolved `thread`, the `source`, and the `target` of the request. |

### Argument factor: `source`

| Level | Meaning |
| --- | --- |
| `github` | The subscription's source is GitHub. |
| `aws-sns` | The subscription's source is AWS SNS. |
| `microsoft-teams` | The subscription's source is Microsoft Teams. |
| `unknown` | Any other value; the daemon refuses the request. |

### Argument factor: `target`

| Level | Meaning |
| --- | --- |
| `non-empty` | A non-empty string identifying what is watched, for example `owner/repo`, an SNS topic ARN, or a team and channel. |
| `empty` | The empty string; the daemon refuses the request. |

### Argument factor: `thread`

| Level | Meaning |
| --- | --- |
| `thread id` | The T3 Code thread id that receives notifications, given explicitly. |
| `omitted` | The calling T3 Code thread, resolved from the T3 Code environment. An omitted `thread` that cannot be resolved fails the guard. |

## Guard

### Operation: `unsubscribe`

| Condition | Must hold |
| --- | --- |
| `daemon` | `reachable` or `unreachable` |
| `subscriptions` | `no subscription for (thread, source, target)` or `subscription for (thread, source, target) exists` |
| `source` | `github`, `aws-sns`, `microsoft-teams`, or `unknown` |
| `target` | `non-empty` or `empty` |
| `thread` | `thread id`; or `omitted` and resolved to a T3 Code thread id from the T3 Code environment |

- `unsubscribe` runs under these conditions. An `omitted` `thread` that cannot be resolved fails the guard, and `unsubscribe` has no expected value for it.

## Expected Values

### Operation: `unsubscribe`

| `daemon` | `subscriptions` | `source` | `target` | `thread` | `exit status` | `standard output` | `standard error` | `state after` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `reachable` | `subscription for (thread, source, target) exists` | `github`, `aws-sns`, or `microsoft-teams` | `non-empty` | `thread id` or `omitted` | `0` | `unsubscribed <source> <target>` | empty | `subscriptions` becomes `no subscription for (thread, source, target)`; `daemon` unchanged |
| `reachable` | `no subscription for (thread, source, target)` | `github`, `aws-sns`, or `microsoft-teams` | `non-empty` | `thread id` or `omitted` | `1` | empty | `no subscription <source> <target>` | `subscriptions` unchanged; `daemon` unchanged |
| `reachable` | any level | `unknown` | `non-empty` or `empty` | `thread id` or `omitted` | `2` | empty | `refused diagnostic` | `subscriptions` unchanged; `daemon` unchanged |
| `reachable` | any level | `github`, `aws-sns`, or `microsoft-teams` | `empty` | `thread id` or `omitted` | `2` | empty | `refused diagnostic` | `subscriptions` unchanged; `daemon` unchanged |
| `unreachable` | any level | any level | any level | `thread id` or `omitted` | `2` | empty | `operational error diagnostic` | `subscriptions` unchanged; `daemon` unchanged |

- A cell that lists several levels stands for one combination per listed level, with the same expected value for each. A cell that says any level stands for every level of that factor.
- `omitted` in a `thread` cell is `omitted` and resolved. `<source>` and `<target>` are the values of `source` and `target`.
- `unchanged` in `state after` means the factor keeps its level.
- `refused diagnostic`: one line that names the refused `source` or `target`.
- `operational error diagnostic`: one line that names the daemon as unreachable.

## Requirements

- **`REQ-UNSUB-01` (removed subscription):** When `daemon` is `reachable`, `subscriptions` is `subscription for (thread, source, target) exists`, `source` is `github`, `aws-sns`, or `microsoft-teams`, `target` is `non-empty`, and `thread` is resolved, `unsubscribe` ends with exit status `0`, writes `unsubscribed <source> <target>` on standard output, writes nothing on standard error, and `subscriptions` becomes `no subscription for (thread, source, target)`.
- **`REQ-UNSUB-02` (no such subscription):** When `daemon` is `reachable`, `subscriptions` is `no subscription for (thread, source, target)`, `source` is `github`, `aws-sns`, or `microsoft-teams`, `target` is `non-empty`, and `thread` is resolved, `unsubscribe` ends with exit status `1`, writes nothing on standard output, writes `no subscription <source> <target>` on standard error, and leaves `subscriptions` unchanged.
- **`REQ-UNSUB-03` (refused source):** When `daemon` is `reachable`, `subscriptions` is at any level, `source` is `unknown`, `target` is `non-empty` or `empty`, and `thread` is resolved, `unsubscribe` ends with exit status `2`, writes nothing on standard output, writes one `refused diagnostic` on standard error, and leaves `subscriptions` unchanged.
- **`REQ-UNSUB-04` (refused target):** When `daemon` is `reachable`, `subscriptions` is at any level, `source` is `github`, `aws-sns`, or `microsoft-teams`, `target` is `empty`, and `thread` is resolved, `unsubscribe` ends with exit status `2`, writes nothing on standard output, writes one `refused diagnostic` on standard error, and leaves `subscriptions` unchanged.
- **`REQ-UNSUB-05` (daemon unreachable):** When `daemon` is `unreachable`, `subscriptions` is at any level, `source` is at any level, `target` is at any level, and `thread` is resolved, `unsubscribe` ends with exit status `2`, writes nothing on standard output, writes one `operational error diagnostic` on standard error, and leaves `subscriptions` unchanged.
- **`REQ-UNSUB-06` (unresolved thread):** When `thread` is `omitted` and cannot be resolved from the T3 Code environment, `unsubscribe` does not run.
