---
type: Constraint
title: T3 Code Interface
description: The way T3 Code lets an external program post into a thread, and how a thread is identified, as stated in the T3 Code MCP server tool definitions.
tags:
  - t3-signal
  - constraint
  - t3-code
---

# T3 Code Interface

## Constraint

The T3 Code interface this document states is the T3 Code MCP server: a thread is identified by its `threadId`, and a post into it is a call of the MCP tool `t3_thread_send`. The tool definitions named under `## Origin` define no other way to post into a thread.

- **`t3_thread_send`.** The tool is described as: "Message a thread whose modes are within yours; if `readOnly`, message its parent. `mode:'auto'` starts an idle thread, steers a running turn, or queues. `queue`: new turn. `steer`: read between tool calls. `restart`: interrupt, restart. A send to a finished child thread starts a new task; returns its `taskId`." Its inputs are `threadId` (required), `message` (required; at most 120,000 characters), `mode` (`auto`, `queue`, `steer`, or `restart`), `environmentId` (optional), `clientRequestId` (the retry key), `freshContext` (start a new provider session without the thread's earlier context; never steers), and `outputSchema` (a JSON Schema for a result the turn must return as data).
- **`t3_thread_send_attachments`.** Attachments are sent with the tool described as: "Send attachments to a thread within your mode limits. Retry with the same `clientRequestId`. Success confirms T3 accepted it." Its inputs are `threadId` (required), `attachments` (one to eight; each an image of at most 10 MiB or a file of at most 50 MiB), `clientRequestId`, and `message` (at most 120,000 characters).
- **Modes.** A send reaches a thread whose modes are within the sender's modes; a `readOnly` thread is not messaged, and its parent is messaged instead. `mode: 'auto'` starts an idle thread, steers a running turn, or queues; `queue` adds a new turn; `steer` is read between the tool calls of a running turn; `restart` interrupts and restarts. A send to a finished child thread starts a new task and returns its `taskId`.
- **Access.** A tool call runs with the modes of its caller ("Message a thread whose modes are within yours"). The tool definitions define no way to call `t3_thread_send` except as a call of the T3 Code MCP server; a program that cannot call that MCP server has no way, as defined there, to post into a thread.

## Origin

- T3 Code MCP server, tool definition `t3_thread_send`, whose description is quoted verbatim in this document.
- T3 Code MCP server, tool definition `t3_thread_send_attachments`, whose description is quoted verbatim in this document.

## Requirements

- REQ-T3-01: A T3 Code thread is addressed by its `threadId`.
- REQ-T3-02: A notification is one `t3_thread_send` call whose `message` is the fixed format.
- REQ-T3-03: Every post into a T3 Code thread is a call of the T3 Code MCP server; no post is made through another channel.
- REQ-T3-04: A `t3_thread_send` call that is retried carries the same `clientRequestId` as the first call.
- REQ-T3-05: A T3 Code thread whose modes are not within the daemon's modes is not messaged; a `readOnly` thread is messaged through its parent.
- REQ-T3-06: A `message` is at most 120,000 characters.
