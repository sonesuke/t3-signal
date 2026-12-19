---
type: Rule
title: Explicit Error Handling
description: Design rule fixing that a failure an input the daemon does not control can cause is a value of a named error type carried in a Result and propagated to the I/O adapter that owns its outcome, and that no such input reaches a panic.
tags:
  - t3-signal
  - design-rule
  - errors
  - result
  - panic
---

# Explicit Error Handling

## Rule

This is a design rule. A failure that an input the daemon does not control can cause is a value of a named error type, carried in a `Result` and propagated to the I/O adapter that owns its outcome; no such input reaches a panic.

- **Inputs the daemon does not control** are the webhook deliveries and change notifications the daemon receives, the responses of GitHub, AWS, Microsoft Graph, and the T3 Code MCP server, and the arguments and the T3 Code environment of the commands.
- **A named error type.** Such a failure is returned as a value of a named error type: a type of the module that detects the failure, carried in a `Result`.
- **Propagation.** The failure is propagated, with `?` or an explicit `return`, to the I/O adapter that owns its outcome. No such failure ends in a panic, is discarded, or is decided outside that I/O adapter.
- **The outcome.** That I/O adapter turns the failure into the outcome the behaviors and the constraints fix: the exit status and the one diagnostic line of a command, the retry up to 3 times and the `delivery failure line` of a `notification` the daemon posts, or a webhook delivery or change notification the daemon rejects while it goes on.
- **No panic on a path such an input can reach.** On a path an input the daemon does not control can reach, the source has no `panic!`, `assert!`, `unwrap`, `expect`, `todo!`, `unimplemented!`, `unreachable!`, indexing that can be out of bounds, or arithmetic that can overflow. Where only a programming error can reach, a panic is not forbidden.

## Basis

The rule derives from these requirements, grouped by the input they concern.

- Refused or unknown command input: `REQ-SUB-03` (refused source) and `REQ-SUB-04` (refused target); `REQ-UNSUB-03` (refused source) and `REQ-UNSUB-04` (refused target); `REQ-LIST-04` (unknown format).
- An unreachable daemon: `REQ-SUB-05` (daemon unreachable), `REQ-UNSUB-05` (daemon unreachable), and `REQ-LIST-05` (daemon unreachable).
- A rejected post: `REQ-WATCH-05` (failed delivery); `REQ-T3-05` of the T3 Code Interface.
- An untrusted or repeated delivery: `REQ-GH-01` and `REQ-GH-04` of the GitHub Interface; `REQ-SNS-01`, `REQ-SNS-02`, and `REQ-SNS-05` of the AWS SNS Interface; `REQ-TEAMS-03` of the Microsoft Teams Interface.

## Judgment

The behaviors fix an outcome for every refused, unknown, unreachable, untrusted, repeated, or rejected case: exit status `2` with one diagnostic line and `subscriptions` unchanged; a `notification` retried and then recorded with the subscription kept; a webhook delivery or change notification not processed. They state that standard output and standard error are one short line each. A panic on such an input replaces that outcome: a command ends with exit status 101 and a multi-line message, and `watch-and-notify` loses the retry and the `delivery failure line`.

- **A value of a named error type carried in a `Result`, and not a panic or a discarded failure.** `Result` is the means Rust offers to make each failure a value the caller must face and the handling of it a `match` the Approver can check is exhaustive. A panic replaces the fixed outcome with an abort; a discarded failure replaces it with silence.
- **A named error type, and not an `Option` or a `bool`.** The diagnostic lines name what was refused, the `source`, the `target`, or the `--format` value, or name the daemon as unreachable; a value of a named error type carries which failure occurred, so the I/O adapter that owns the outcome writes that line.
- **Propagated to the I/O adapter that owns the outcome, and not decided where the failure is detected.** The outcome differs by I/O adapter: a command exits with status `2`; the daemon retries a `notification`, or rejects a webhook delivery or change notification and goes on. The behaviors and the constraints fix one outcome per case, and a module that exits or writes where it detects the failure takes the outcome from the I/O adapter that owns it.
- **Panics forbidden only on a path an input the daemon does not control can reach.** Only there do the requirements fix an outcome; forbidding every `unwrap` is required by no requirement. Where only a programming error can reach, a panic is not forbidden.
