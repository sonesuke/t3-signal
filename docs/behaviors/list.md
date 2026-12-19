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

A T3 Code thread manages its subscriptions with the `subscribe`, `unsubscribe`, and `list` commands. The commands talk to the daemon; if the daemon is unreachable the command ends with an operational error. The exit status is `0` for success, `1` when the request is well-formed but cannot be honored (for example no such subscription), and `2` for a usage error or operational error. Standard output and standard error are one short line each, except that the `standard output` of `list` has one line per subscription, or one JSON array.

## Factors and Levels

`list` takes the state factors `daemon` and `subscriptions`, and the argument factors `thread` and `--format`.

### State factor: `daemon`

| Level | Meaning |
| --- | --- |
| `reachable` | The command can send the request to the daemon. |
| `unreachable` | The command cannot send the request to the daemon; the command ends with an operational error. |

### State factor: `subscriptions`

| Level | Meaning |
| --- | --- |
| `none` | No record in `subscriptions` has the resolved `thread`. |
| `one or more` | At least one record in `subscriptions` has the resolved `thread`. |

### Argument factor: `thread`

| Level | Meaning |
| --- | --- |
| `thread id` | The T3 Code thread id that receives notifications, given explicitly. |
| `omitted` | The calling T3 Code thread, resolved from the T3 Code environment. An omitted `thread` that cannot be resolved fails the guard. |

### Argument factor: `--format`

| Level | Meaning |
| --- | --- |
| `text` | `--format` omitted, or `--format text`. |
| `json` | `--format json`. |
| `unknown` | Any other `--format` value; `list` ends with a usage error. |

## Guard

### Operation: `list`

| Condition | Must hold |
| --- | --- |
| `daemon` | `reachable` or `unreachable` |
| `subscriptions` | `none` or `one or more` |
| `thread` | `thread id`; or `omitted` and resolved to a T3 Code thread id from the T3 Code environment |
| `--format` | `text`, `json`, or `unknown` |

- `list` runs under these conditions. An `omitted` `thread` that cannot be resolved fails the guard, and `list` has no expected value for it.

## Expected Values

### Operation: `list`

| `daemon` | `subscriptions` | `thread` | `--format` | `exit status` | `standard output` | `standard error` | `state after` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `reachable` | `none` | `thread id` or `omitted` | `text` | `0` | empty | empty | `subscriptions` unchanged; `daemon` unchanged |
| `reachable` | `none` | `thread id` or `omitted` | `json` | `0` | `[]` | empty | `subscriptions` unchanged; `daemon` unchanged |
| `reachable` | `one or more` | `thread id` or `omitted` | `text` | `0` | one line per subscription: `<source>\t<target>\t<thread>` | empty | `subscriptions` unchanged; `daemon` unchanged |
| `reachable` | `one or more` | `thread id` or `omitted` | `json` | `0` | one JSON array with one object per subscription | empty | `subscriptions` unchanged; `daemon` unchanged |
| any level | any level | `thread id` or `omitted` | `unknown` | `2` | empty | `usage error diagnostic` | `subscriptions` unchanged; `daemon` unchanged |
| `unreachable` | any level | `thread id` or `omitted` | `text` or `json` | `2` | empty | `operational error diagnostic` | `subscriptions` unchanged; `daemon` unchanged |

- A cell that lists several levels stands for one combination per listed level, with the same expected value for each. A cell that says any level stands for every level of that factor.
- `omitted` in a `thread` cell is `omitted` and resolved. `list` lists the subscriptions of that `thread`.
- `unchanged` in `state after` means the factor keeps its level.
- `<source>`, `<target>`, and `<thread>` are the `source`, `target`, and `thread` of the subscription's record.
- The JSON array has one object per subscription with the keys `source`, `target`, and `thread` and the record's values; it is `[]` when `subscriptions` is `none`.
- Lines and objects are ordered by `source`, then `target`, then `thread`.
- `list` checks `--format` before it talks to the daemon.
- `usage error diagnostic`: one line that names the unknown `--format` value.
- `operational error diagnostic`: one line that names the daemon as unreachable.

## Requirements

- **`REQ-LIST-01` (none):** When `daemon` is `reachable`, `subscriptions` is `none`, `thread` is resolved, and `--format` is `text`, `list` ends with exit status `0`, writes nothing on standard output, writes nothing on standard error, and leaves `subscriptions` unchanged.
- **`REQ-LIST-02` (text output):** When `daemon` is `reachable`, `subscriptions` is `one or more`, `thread` is resolved, and `--format` is `text`, `list` ends with exit status `0`, writes one line per subscription `<source>\t<target>\t<thread>` ordered by `source`, then `target`, then `thread`, writes nothing on standard error, and leaves `subscriptions` unchanged.
- **`REQ-LIST-03` (JSON output):** When `daemon` is `reachable`, `subscriptions` is at any level, `thread` is resolved, and `--format` is `json`, `list` ends with exit status `0`, writes one JSON array with one object per subscription with the keys `source`, `target`, and `thread`, in the order of the `text` lines, and `[]` when `subscriptions` is `none`, writes nothing on standard error, and leaves `subscriptions` unchanged.
- **`REQ-LIST-04` (unknown format):** When `--format` is `unknown` and `thread` is resolved, `list` ends with exit status `2`, writes nothing on standard output, writes one `usage error diagnostic` on standard error, and leaves `subscriptions` unchanged.
- **`REQ-LIST-05` (daemon unreachable):** When `daemon` is `unreachable`, `subscriptions` is at any level, `--format` is `text` or `json`, and `thread` is resolved, `list` ends with exit status `2`, writes nothing on standard output, writes one `operational error diagnostic` on standard error, and leaves `subscriptions` unchanged.
- **`REQ-LIST-06` (unresolved thread):** When `thread` is `omitted` and cannot be resolved from the T3 Code environment, `list` does not run.
