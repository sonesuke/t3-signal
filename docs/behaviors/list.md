---
type: Behavior
title: list
description: Expected behavior of `list`, the operation by which a T3 Code thread sees its current subscriptions.
tags:
  - t3-signal
  - behavior
  - list
---

# list

The daemon holds `subscriptions`: a set of records, each with `source`, `target`, and `thread`. `source` is the source that is watched: GitHub, AWS SNS, or Microsoft Teams. `target` is a non-empty string identifying what is watched, for example `owner/repo`, an SNS topic ARN, or a team and channel. `thread` is the T3 Code thread id that receives notifications.

The state is read for one key: a T3 Code thread id, a source (`github`, `aws-sns`, or `microsoft-teams`), and a non-empty target, called the key's `thread`, the key's `source`, and the key's `target`. The key's record is the record with the key's `thread`, `source`, and `target`. The levels of the state factors are their levels for the key, and every row and every requirement holds for every key.

A T3 Code thread manages its subscriptions with the `subscribe`, `unsubscribe`, and `list` commands. The commands talk to the daemon; if the daemon is unreachable the command ends with an operational error. The exit status is `0` for success, `1` when the request is well-formed but cannot be honored (for example no such subscription), and `2` for a usage error or operational error. Standard output and standard error are one short line each, except that the `standard output` of `list` has one line per subscription, or one JSON array.

## Factors and Levels

`list` takes the state factors `daemon`, `subscriptions`, `source state`, and `post acceptance`, and the argument factors `thread` and `--format`.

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

### Argument factor: `thread`

| Level       | Meaning                                                                                                                         |
| ----------- | ------------------------------------------------------------------------------------------------------------------------------- |
| `thread id` | The T3 Code thread id that receives notifications, given explicitly.                                                            |
| `omitted`   | The calling T3 Code thread, resolved from the T3 Code environment. An omitted `thread` that cannot be resolved fails the guard. |

### Argument factor: `--format`

| Level     | Meaning                                                     |
| --------- | ----------------------------------------------------------- |
| `text`    | `--format` omitted, or `--format text`.                     |
| `json`    | `--format json`.                                            |
| `unknown` | Any other `--format` value; `list` ends with a usage error. |

## Guard

### Operation: `list`

| Condition         | Must hold                                                                                  |
| ----------------- | ------------------------------------------------------------------------------------------ |
| `daemon`          | `reachable` or `unreachable`                                                               |
| `subscriptions`   | any of its eight levels                                                                    |
| `source state`    | `unchanged` or `changed`                                                                   |
| `post acceptance` | `accepts posts` or `rejects posts`                                                         |
| `thread`          | `thread id`; or `omitted` and resolved to a T3 Code thread id from the T3 Code environment |
| `--format`        | `text`, `json`, or `unknown`                                                               |
| the key           | the resolved `thread` is the key's `thread`                                                |

- `list` runs under these conditions. An `omitted` `thread` that cannot be resolved fails the guard, and `list` has no expected value for it.
- A request whose resolved `thread` is not the key's `thread` is read for a key with that `thread`.

## Expected Values

### Operation: `list`

| `daemon`      | `subscriptions`                        | `source state` | `post acceptance` | `thread`                 | `--format`       | `exit status` | `standard output`                                         | `standard error`               | `state after`          |
| ------------- | -------------------------------------- | -------------- | ----------------- | ------------------------ | ---------------- | ------------- | --------------------------------------------------------- | ------------------------------ | ---------------------- |
| `reachable`   | `not subscribed, thread has no others` | any level      | any level         | `thread id` or `omitted` | `text`           | `0`           | empty                                                     | empty                          | every factor unchanged |
| `reachable`   | `not subscribed, thread has no others` | any level      | any level         | `thread id` or `omitted` | `json`           | `0`           | `[]`                                                      | empty                          | every factor unchanged |
| `reachable`   | `subscribed` or `thread has others`    | any level      | any level         | `thread id` or `omitted` | `text`           | `0`           | one line per subscription: `<source>\t<target>\t<thread>` | empty                          | every factor unchanged |
| `reachable`   | `subscribed` or `thread has others`    | any level      | any level         | `thread id` or `omitted` | `json`           | `0`           | one JSON array with one object per subscription           | empty                          | every factor unchanged |
| any level     | any level                              | any level      | any level         | `thread id` or `omitted` | `unknown`        | `2`           | empty                                                     | `usage error diagnostic`       | every factor unchanged |
| `unreachable` | any level                              | any level      | any level         | `thread id` or `omitted` | `text` or `json` | `2`           | empty                                                     | `operational error diagnostic` | every factor unchanged |

- A cell that lists several levels stands for one combination per listed level, with the same expected value for each. A cell that says any level stands for every level of that factor.
- `omitted` in a `thread` cell is `omitted` and resolved. `list` lists the subscriptions of that `thread`, the records with the key's `thread`.
- `unchanged` in `state after` means the factor keeps its level; every factor unchanged means every factor keeps its level.
- `<source>`, `<target>`, and `<thread>` are the `source`, `target`, and `thread` of the subscription's record.
- The JSON array has one object per subscription with the keys `source`, `target`, and `thread` and the record's values; it is `[]` when `subscriptions` is `not subscribed, thread has no others`.
- Lines and objects are ordered by `source`, then `target`, then `thread`.
- `list` checks `--format` before it talks to the daemon.
- `usage error diagnostic`: one line that names the unknown `--format` value.
- `operational error diagnostic`: one line that names the daemon as unreachable.

## Requirements

- **`REQ-LIST-01` (none):** When `daemon` is `reachable`, `subscriptions` is `not subscribed, thread has no others`, `thread` is resolved, and `--format` is `text`, `list` ends with exit status `0`, writes nothing on standard output, writes nothing on standard error, and leaves `subscriptions` unchanged.
- **`REQ-LIST-02` (text output):** When `daemon` is `reachable`, `subscriptions` is `subscribed` or `thread has others`, `thread` is resolved, and `--format` is `text`, `list` ends with exit status `0`, writes one line per subscription `<source>\t<target>\t<thread>` ordered by `source`, then `target`, then `thread`, writes nothing on standard error, and leaves `subscriptions` unchanged.
- **`REQ-LIST-03` (JSON output):** When `daemon` is `reachable`, `subscriptions` is at any level, `thread` is resolved, and `--format` is `json`, `list` ends with exit status `0`, writes one JSON array with one object per subscription with the keys `source`, `target`, and `thread`, in the order of the `text` lines, and `[]` when `subscriptions` is `not subscribed, thread has no others`, writes nothing on standard error, and leaves `subscriptions` unchanged.
- **`REQ-LIST-04` (unknown format):** When `--format` is `unknown` and `thread` is resolved, `list` ends with exit status `2`, writes nothing on standard output, writes one `usage error diagnostic` on standard error, and leaves `subscriptions` unchanged.
- **`REQ-LIST-05` (daemon unreachable):** When `daemon` is `unreachable`, `subscriptions` is at any level, `--format` is `text` or `json`, and `thread` is resolved, `list` ends with exit status `2`, writes nothing on standard output, writes one `operational error diagnostic` on standard error, and leaves `subscriptions` unchanged.
- **`REQ-LIST-06` (unresolved thread):** When `thread` is `omitted` and cannot be resolved from the T3 Code environment, `list` does not run.
