---
type: Behavior
title: watch-and-notify
description: Expected behavior of `watch-and-notify`, the daemon's own operation that posts a notification in the fixed format to the T3 Code threads subscribed to a source when a change occurs.
tags:
  - t3-signal
  - behavior
  - watch-and-notify
---

# watch-and-notify

`watch-and-notify` is the daemon's own operation: no T3 Code thread runs it, and it takes no arguments. The daemon watches each `source`; when a change occurs, it posts a `notification` in the fixed format to the T3 Code threads subscribed to that source.

The daemon holds `subscriptions`: a set of records, each with `source`, `target`, and `thread`. `source` is the source that is watched: GitHub, AWS SNS, or Microsoft Teams. `target` is a non-empty string identifying what is watched, for example `owner/repo`, an SNS topic ARN, or a team and channel. `thread` is the T3 Code thread id that receives notifications.

## Factors and Levels

`watch-and-notify` takes the state factors `subscriptions`, `source`, `source state`, and `thread`. It has no argument factors.

### State factor: `subscriptions`

| Level | Meaning |
| --- | --- |
| `none` | No record in `subscriptions` is for the `source` and the changed `target`. |
| `one or more` | At least one record in `subscriptions` is for the `source` and the changed `target`. |

### State factor: `source`

| Level | Meaning |
| --- | --- |
| `github` | The source whose `source state` the daemon checks is GitHub. |
| `aws-sns` | The source whose `source state` the daemon checks is AWS SNS. |
| `microsoft-teams` | The source whose `source state` the daemon checks is Microsoft Teams. |

### State factor: `source state`

| Level | Meaning |
| --- | --- |
| `unchanged` | The `source` did not change since the daemon last ran `watch-and-notify`. |
| `changed` | The `source` changed at a `target` since the daemon last ran `watch-and-notify`. |

### State factor: `thread`

| Level | Meaning |
| --- | --- |
| `accepts posts` | The T3 Code thread of a subscription for the `source` and the changed `target` accepts a posted `notification`. |
| `rejects posts` | The T3 Code thread of a subscription for the `source` and the changed `target` rejects a posted `notification`. |
| `not applicable` | `subscriptions` is `none`: there is no T3 Code thread to notify. |

## Guard

### Operation: `watch-and-notify`

| Condition | Must hold |
| --- | --- |
| `subscriptions` | `none` or `one or more` |
| `source` | `github`, `aws-sns`, or `microsoft-teams` |
| `source state` | `unchanged` or `changed` |
| `thread` | `accepts posts` or `rejects posts` when `subscriptions` is `one or more`; `not applicable` when `subscriptions` is `none` |

- The daemon runs `watch-and-notify` on its own for each `source`. It has no exit status.

## Expected Values

### Operation: `watch-and-notify`

| `subscriptions` | `source` | `source state` | `thread` | `standard output` | `standard error` | `state after` |
| --- | --- | --- | --- | --- | --- | --- |
| `none` | any level | `unchanged` | `not applicable` | empty | empty | every factor unchanged |
| `none` | any level | `changed` | `not applicable` | empty | empty | `source state` becomes `unchanged`; `subscriptions`, `source`, and `thread` unchanged |
| `one or more` | any level | `unchanged` | `accepts posts` or `rejects posts` | empty | empty | every factor unchanged |
| `one or more` | any level | `changed` | `accepts posts` | empty | empty | one `notification` per subscription delivered in the fixed format; `source state` becomes `unchanged`; `subscriptions`, `source`, and `thread` unchanged |
| `one or more` | any level | `changed` | `rejects posts` | empty | `delivery failure line` | delivery retried up to 3 times with exponential backoff, then the failure recorded; the subscription kept; `source state` becomes `unchanged`; `subscriptions`, `source`, and `thread` unchanged |

- A cell that lists several levels stands for one combination per listed level, with the same expected value for each. A cell that says any level stands for every level of that factor.
- `unchanged` in `state after` means the factor keeps its level.
- Each subscription is treated with the `thread` level of its own T3 Code thread; when the threads of several subscriptions differ in acceptance, each subscription gets the expected value of its own level.
- Exponential backoff: the wait before each retry is twice the one before.
- `delivery failure line`: one line that names the `source`, the `target`, and the `thread` of the failed delivery.

`notification` is a Markdown block of six lines:

```
### t3-signal: <source> change
- source: <source>
- target: <target>
- change: <one line>
- at: <ISO-8601 UTC timestamp>
- link: <URL or none>
```

- `<source>` is the `source` level.
- `<target>` is the changed `target`.
- `<one line>` is one line that names the change, with no line break.
- `<ISO-8601 UTC timestamp>` is the time the daemon noticed the change, for example `2026-01-01T00:00:00Z`.
- `<URL or none>` is the URL of the change, or `none` when the change has no URL.

## Requirements

- **`REQ-WATCH-01` (no change):** When `source state` is `unchanged`, `watch-and-notify` posts no `notification`, writes nothing on standard output or standard error, and leaves every factor unchanged.
- **`REQ-WATCH-02` (no subscription):** When `source state` is `changed` and `subscriptions` is `none`, `watch-and-notify` posts no `notification`, writes nothing on standard output or standard error, sets `source state` to `unchanged`, and leaves `subscriptions` unchanged.
- **`REQ-WATCH-03` (delivered):** When `source state` is `changed`, `subscriptions` is `one or more`, and `thread` is `accepts posts`, `watch-and-notify` posts one `notification` in the fixed format to the T3 Code thread of each subscription for the `source` and the changed `target`, writes nothing on standard output or standard error, sets `source state` to `unchanged`, and leaves `subscriptions` unchanged.
- **`REQ-WATCH-04` (fixed format):** Every `notification` is a Markdown block of exactly six lines: `### t3-signal: <source> change`, `- source: <source>`, `- target: <target>`, `- change: <one line>`, `- at: <ISO-8601 UTC timestamp>`, and `- link: <URL or none>`, with the values stated under Expected Values.
- **`REQ-WATCH-05` (failed delivery):** When `source state` is `changed`, `subscriptions` is `one or more`, and `thread` is `rejects posts`, `watch-and-notify` retries the delivery up to 3 times with exponential backoff, then writes one `delivery failure line` on standard error, keeps the subscription, sets `source state` to `unchanged`, and writes nothing on standard output.
