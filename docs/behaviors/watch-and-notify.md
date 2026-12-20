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

The state is read for one key: a T3 Code thread id, a source (`github`, `aws-sns`, or `microsoft-teams`), and a non-empty target, called the key's `thread`, the key's `source`, and the key's `target`. The key's record is the record with the key's `thread`, `source`, and `target`. The levels of the state factors are their levels for the key, and every row and every requirement holds for every key.

## Factors and Levels

`watch-and-notify` takes the state factors `daemon`, `subscriptions`, `source state`, and `post acceptance`. It has no argument factors.

### State factor: `daemon`

| Level         | Meaning                                                                                        |
| ------------- | ---------------------------------------------------------------------------------------------- |
| `reachable`   | The command can send the request to the daemon.                                                |
| `unreachable` | The command cannot send the request to the daemon; the command ends with an operational error. |

### State factor: `subscriptions`

A level of `subscriptions` has three parts, separated by commas:

- `subscribed` when the key's record is in `subscriptions`; `not subscribed` when it is not.
- `thread has others` when a record other than the key's record has the key's `thread`; `thread has no others` when none has.
- `target has others` when a record with the key's `source` and `target` has a `thread` other than the key's `thread`; `target has no others` when none has.

| Level                                                        | Meaning                                                                                                                            |
| ------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------- |
| `not subscribed, thread has no others, target has no others` | No record has the key's `thread`, and no record has the key's `source` and `target`.                                               |
| `not subscribed, thread has no others, target has others`    | No record has the key's `thread`; a record of another `thread` has the key's `source` and `target`.                                |
| `not subscribed, thread has others, target has no others`    | The key's `thread` has records, none of them the key's record; no record has the key's `source` and `target`.                      |
| `not subscribed, thread has others, target has others`       | The key's `thread` has records, none of them the key's record; a record of another `thread` has the key's `source` and `target`.   |
| `subscribed, thread has no others, target has no others`     | The key's record is the only record of the key's `thread` and the only record with the key's `source` and `target`.                |
| `subscribed, thread has no others, target has others`        | The key's record is the only record of the key's `thread`; a record of another `thread` also has the key's `source` and `target`.  |
| `subscribed, thread has others, target has no others`        | The key's `thread` has records besides the key's record; the key's record is the only record with the key's `source` and `target`. |
| `subscribed, thread has others, target has others`           | The key's `thread` has records besides the key's record; a record of another `thread` also has the key's `source` and `target`.    |

- A cell or a requirement that names some parts of a level, such as `not subscribed` or `not subscribed, thread has no others`, stands for every level of `subscriptions` that has those parts.

### State factor: `source state`

| Level       | Meaning                                                                                               |
| ----------- | ----------------------------------------------------------------------------------------------------- |
| `unchanged` | The key's `source` did not change at the key's `target` since the daemon last ran `watch-and-notify`. |
| `changed`   | The key's `source` changed at the key's `target` since the daemon last ran `watch-and-notify`.        |

### State factor: `post acceptance`

| Level           | Meaning                                             |
| --------------- | --------------------------------------------------- |
| `accepts posts` | The key's `thread` accepts a posted `notification`. |
| `rejects posts` | The key's `thread` rejects a posted `notification`. |

## Guard

### Operation: `watch-and-notify`

| Condition         | Must hold                          |
| ----------------- | ---------------------------------- |
| `daemon`          | `reachable` or `unreachable`       |
| `subscriptions`   | any of its eight levels            |
| `source state`    | `unchanged` or `changed`           |
| `post acceptance` | `accepts posts` or `rejects posts` |

- The daemon runs `watch-and-notify` on its own for each key. It has no exit status.

## Expected Values

### Operation: `watch-and-notify`

| `daemon`  | `subscriptions`                        | `source state` | `post acceptance`                  | `standard output` | `standard error`        | `state after`                                                                                                                                                               |
| --------- | -------------------------------------- | -------------- | ---------------------------------- | ----------------- | ----------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| any level | `not subscribed, target has no others` | `unchanged`    | any level                          | empty             | empty                   | every factor unchanged                                                                                                                                                      |
| any level | `not subscribed, target has no others` | `changed`      | any level                          | empty             | empty                   | `source state` becomes `unchanged`; every other factor unchanged                                                                                                            |
| any level | `subscribed` or `target has others`    | `unchanged`    | `accepts posts` or `rejects posts` | empty             | empty                   | every factor unchanged                                                                                                                                                      |
| any level | `subscribed`                           | `changed`      | `accepts posts`                    | empty             | empty                   | one `notification` delivered in the fixed format to the key's `thread`; `source state` becomes `unchanged`; every other factor unchanged                                    |
| any level | `subscribed`                           | `changed`      | `rejects posts`                    | empty             | `delivery failure line` | delivery retried up to 3 times with exponential backoff, then the failure recorded; the subscription kept; `source state` becomes `unchanged`; every other factor unchanged |
| any level | `not subscribed, target has others`    | `changed`      | any level                          | empty             | empty                   | no `notification` to the key's `thread`; `source state` becomes `unchanged`; every other factor unchanged                                                                   |

- A cell that lists several levels stands for one combination per listed level, with the same expected value for each. A cell that says any level stands for every level of that factor.
- `unchanged` in `state after` means the factor keeps its level; every factor unchanged means every factor keeps its level.
- The three rows with `changed` and `subscribed` or `not subscribed, target has others` state what one run does for the key's `thread`: its `standard output`, its `standard error`, and its `notification`. In `state after`, the subscription is the key's record. One run does this for every key with the key's `source` and `target`, so each subscription gets the row of the key made of its own `thread`, with the `post acceptance` of that `thread`; when the threads of several subscriptions differ in acceptance, each subscription gets the expected value of its own level.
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

- `<source>` is the key's `source`: `github`, `aws-sns`, or `microsoft-teams`.
- `<target>` is the key's `target`, the changed target.
- `<one line>` is one line that names the change, with no line break.
- `<ISO-8601 UTC timestamp>` is the time the daemon noticed the change, for example `2026-01-01T00:00:00Z`.
- `<URL or none>` is the URL of the change, or `none` when the change has no URL.

## Requirements

- **`REQ-WATCH-01` (no change):** When `source state` is `unchanged`, `watch-and-notify` posts no `notification`, writes nothing on standard output or standard error, and leaves every factor unchanged.
- **`REQ-WATCH-02` (no subscription):** When `source state` is `changed` and `subscriptions` is `not subscribed, target has no others`, `watch-and-notify` posts no `notification`, writes nothing on standard output or standard error, sets `source state` to `unchanged`, and leaves `subscriptions` unchanged.
- **`REQ-WATCH-03` (delivered):** When `source state` is `changed`, `subscriptions` is `subscribed`, and `post acceptance` is `accepts posts`, `watch-and-notify` posts one `notification` in the fixed format to the key's `thread`, writes nothing on standard output or standard error, sets `source state` to `unchanged`, and leaves `subscriptions` unchanged.
- **`REQ-WATCH-04` (fixed format):** Every `notification` is a Markdown block of exactly six lines: `### t3-signal: <source> change`, `- source: <source>`, `- target: <target>`, `- change: <one line>`, `- at: <ISO-8601 UTC timestamp>`, and `- link: <URL or none>`, with the values stated under Expected Values.
- **`REQ-WATCH-05` (failed delivery):** When `source state` is `changed`, `subscriptions` is `subscribed`, and `post acceptance` is `rejects posts`, `watch-and-notify` retries the delivery to the key's `thread` up to 3 times with exponential backoff, then writes one `delivery failure line` on standard error, keeps the subscription, sets `source state` to `unchanged`, and writes nothing on standard output.
