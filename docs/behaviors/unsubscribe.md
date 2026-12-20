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

The state is read for one key: a T3 Code thread id, a source (`github`, `aws-sns`, or `microsoft-teams`), and a non-empty target, called the key's `thread`, the key's `source`, and the key's `target`. The key's record is the record with the key's `thread`, `source`, and `target`. The levels of the state factors are their levels for the key, and every row and every requirement holds for every key.

A T3 Code thread manages its subscriptions with the `subscribe`, `unsubscribe`, and `list` commands. The commands talk to the daemon; if the daemon is unreachable the command ends with an operational error. The exit status is `0` for success, `1` when the request is well-formed but cannot be honored (for example no such subscription), and `2` for a usage error or operational error. Standard output and standard error are one short line each.

## Factors and Levels

`unsubscribe` takes the state factors `daemon`, `subscriptions`, `source state`, and `post acceptance`, and the argument factors `source`, `target`, and `thread`.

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

### Argument factor: `source`

| Level             | Meaning                                          |
| ----------------- | ------------------------------------------------ |
| `github`          | The subscription's source is GitHub.             |
| `aws-sns`         | The subscription's source is AWS SNS.            |
| `microsoft-teams` | The subscription's source is Microsoft Teams.    |
| `unknown`         | Any other value; the daemon refuses the request. |

### Argument factor: `target`

| Level       | Meaning                                                                                                            |
| ----------- | ------------------------------------------------------------------------------------------------------------------ |
| `non-empty` | A non-empty string identifying what is watched, for example `owner/repo`, an SNS topic ARN, or a team and channel. |
| `empty`     | The empty string; the daemon refuses the request.                                                                  |

### Argument factor: `thread`

| Level       | Meaning                                                                                                                         |
| ----------- | ------------------------------------------------------------------------------------------------------------------------------- |
| `thread id` | The T3 Code thread id that receives notifications, given explicitly.                                                            |
| `omitted`   | The calling T3 Code thread, resolved from the T3 Code environment. An omitted `thread` that cannot be resolved fails the guard. |

## Guard

### Operation: `unsubscribe`

| Condition         | Must hold                                                                                                                                                                                    |
| ----------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `daemon`          | `reachable` or `unreachable`                                                                                                                                                                 |
| `subscriptions`   | any of its eight levels                                                                                                                                                                      |
| `source state`    | `unchanged` or `changed`                                                                                                                                                                     |
| `post acceptance` | `accepts posts` or `rejects posts`                                                                                                                                                           |
| `source`          | `github`, `aws-sns`, `microsoft-teams`, or `unknown`                                                                                                                                         |
| `target`          | `non-empty` or `empty`                                                                                                                                                                       |
| `thread`          | `thread id`; or `omitted` and resolved to a T3 Code thread id from the T3 Code environment                                                                                                   |
| the key           | when `source` is `github`, `aws-sns`, or `microsoft-teams` and `target` is `non-empty`: the resolved `thread`, the `source`, and the `target` are the key's `thread`, `source`, and `target` |

- `unsubscribe` runs under these conditions. An `omitted` `thread` that cannot be resolved fails the guard, and `unsubscribe` has no expected value for it.
- A request whose resolved `thread`, `source`, and `target` are not the key's is read for the key made of them.

## Expected Values

### Operation: `unsubscribe`

| `daemon`      | `subscriptions`  | `source state` | `post acceptance` | `source`                                  | `target`               | `thread`                 | `exit status` | `standard output`                | `standard error`                    | `state after`                                                                                                  |
| ------------- | ---------------- | -------------- | ----------------- | ----------------------------------------- | ---------------------- | ------------------------ | ------------- | -------------------------------- | ----------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| `reachable`   | `subscribed`     | any level      | any level         | `github`, `aws-sns`, or `microsoft-teams` | `non-empty`            | `thread id` or `omitted` | `0`           | `unsubscribed <source> <target>` | empty                               | `subscriptions` becomes the level with `not subscribed` in place of `subscribed`; every other factor unchanged |
| `reachable`   | `not subscribed` | any level      | any level         | `github`, `aws-sns`, or `microsoft-teams` | `non-empty`            | `thread id` or `omitted` | `1`           | empty                            | `no subscription <source> <target>` | every factor unchanged                                                                                         |
| `reachable`   | any level        | any level      | any level         | `unknown`                                 | `non-empty` or `empty` | `thread id` or `omitted` | `2`           | empty                            | `refused diagnostic`                | every factor unchanged                                                                                         |
| `reachable`   | any level        | any level      | any level         | `github`, `aws-sns`, or `microsoft-teams` | `empty`                | `thread id` or `omitted` | `2`           | empty                            | `refused diagnostic`                | every factor unchanged                                                                                         |
| `unreachable` | any level        | any level      | any level         | any level                                 | any level              | `thread id` or `omitted` | `2`           | empty                            | `operational error diagnostic`      | every factor unchanged                                                                                         |

- A cell that lists several levels stands for one combination per listed level, with the same expected value for each. A cell that says any level stands for every level of that factor.
- `omitted` in a `thread` cell is `omitted` and resolved. `<source>` and `<target>` are the values of `source` and `target`.
- `unchanged` in `state after` means the factor keeps its level; every factor unchanged means every factor keeps its level.
- `refused diagnostic`: one line that names the refused `source` or `target`.
- `operational error diagnostic`: one line that names the daemon as unreachable.

## Requirements

- **`REQ-UNSUB-01` (removed subscription):** When `daemon` is `reachable`, `subscriptions` is `subscribed`, `source` is `github`, `aws-sns`, or `microsoft-teams`, `target` is `non-empty`, and `thread` is resolved, `unsubscribe` ends with exit status `0`, writes `unsubscribed <source> <target>` on standard output, writes nothing on standard error, and `subscriptions` becomes the level with `not subscribed` in place of `subscribed`.
- **`REQ-UNSUB-02` (no such subscription):** When `daemon` is `reachable`, `subscriptions` is `not subscribed`, `source` is `github`, `aws-sns`, or `microsoft-teams`, `target` is `non-empty`, and `thread` is resolved, `unsubscribe` ends with exit status `1`, writes nothing on standard output, writes `no subscription <source> <target>` on standard error, and leaves `subscriptions` unchanged.
- **`REQ-UNSUB-03` (refused source):** When `daemon` is `reachable`, `subscriptions` is at any level, `source` is `unknown`, `target` is `non-empty` or `empty`, and `thread` is resolved, `unsubscribe` ends with exit status `2`, writes nothing on standard output, writes one `refused diagnostic` on standard error, and leaves `subscriptions` unchanged.
- **`REQ-UNSUB-04` (refused target):** When `daemon` is `reachable`, `subscriptions` is at any level, `source` is `github`, `aws-sns`, or `microsoft-teams`, `target` is `empty`, and `thread` is resolved, `unsubscribe` ends with exit status `2`, writes nothing on standard output, writes one `refused diagnostic` on standard error, and leaves `subscriptions` unchanged.
- **`REQ-UNSUB-05` (daemon unreachable):** When `daemon` is `unreachable`, `subscriptions` is at any level, `source` is at any level, `target` is at any level, and `thread` is resolved, `unsubscribe` ends with exit status `2`, writes nothing on standard output, writes one `operational error diagnostic` on standard error, and leaves `subscriptions` unchanged.
- **`REQ-UNSUB-06` (unresolved thread):** When `thread` is `omitted` and cannot be resolved from the T3 Code environment, `unsubscribe` does not run.
