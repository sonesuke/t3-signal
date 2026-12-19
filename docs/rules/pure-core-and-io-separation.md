---
type: Rule
title: Pure Core and I/O Separation
description: Design rule fixing that subscription state, change detection, and notification formatting are pure modules that perform no I/O, and that GitHub, AWS SNS, Microsoft Teams, T3 Code, and the command line are the only I/O adapters, which depend on pure modules and on which no pure module depends.
tags:
  - t3-signal
  - design-rule
  - architecture
  - purity
  - io
---

# Pure Core and I/O Separation

## Rule

This is a design rule. Subscription state, change detection, and notification formatting are pure modules, and GitHub, AWS SNS, Microsoft Teams, T3 Code, and the command line are the only I/O adapters.

- **Subscription state** is a pure module: the `subscriptions` set, its transitions for `subscribe` and `unsubscribe`, and the lines and the JSON array of `list`.
- **Change detection** is a pure module: `unchanged` or `changed` and the changed `target`, decided from the values the daemon kept and the values an I/O adapter fetched, with `<one line>` and `<URL or none>` of the change.
- **Notification formatting** is a pure module: the `notification` block from `<source>`, `<target>`, `<one line>`, the time, and `<URL or none>`, within the bound of REQ-T3-06.
- **A pure module performs no I/O.** A function of a pure module reads nothing but its arguments and the values they refer to, and returns everything it computes. It does not read or write the file system, the network, the environment, or the clock; it does not exit the process; and it uses no shared mutable state. The time in a `notification` is an argument.
- **The I/O adapters are the only I/O of `t3-signal`.** Each I/O adapter is the only module through which the source code of `t3-signal` talks to one external system: its transport, authentication, signature check, time limits, rate limits, and retries are in that I/O adapter. No other module reads or writes the file system, the network, the environment, or the clock, and no other module exits the process.
- **The command line covers both ends of the channel between the commands and the daemon:** the arguments and the T3 Code environment the commands read; the standard output, standard error, and exit status they write; and the daemon's end of that channel. The requests and responses of that channel are values of the pure modules.
- **An I/O adapter depends on pure modules; a pure module depends on no I/O adapter.**

## Basis

The rule derives from these requirements, grouped by the clause of the rule they decide.

- Notification formatting as a pure module: `REQ-WATCH-04` (fixed format); `REQ-T3-02` and `REQ-T3-06` of the T3 Code Interface.
- Subscription state as a pure module: `REQ-SUB-01` (accepted subscription) and `REQ-SUB-02` (existing subscription); `REQ-UNSUB-01` (removed subscription) and `REQ-UNSUB-02` (no such subscription); `REQ-LIST-02` (text output) and `REQ-LIST-03` (JSON output).
- Change detection as a pure module: `REQ-GH-02`, `REQ-GH-04`, and `REQ-GH-11` of the GitHub Interface; `REQ-SNS-05` of the AWS SNS Interface; `REQ-TEAMS-08` of the Microsoft Teams Interface.
- The I/O adapters as the only I/O: `REQ-WATCH-03` (delivered); `REQ-T3-03` of the T3 Code Interface; `REQ-SNS-02` of the AWS SNS Interface; `REQ-TEAMS-03` of the Microsoft Teams Interface.

## Judgment

The behaviors state every expected value as a function of `subscriptions`, `source state`, and the arguments, except for two factors that are observed only through I/O: `daemon` (`reachable` or `unreachable`) and whether a `thread` `accepts posts` or `rejects posts`. Those two belong to the command line and to T3 Code, and each document under the constraints names one external system that defines its own protocol. The requirements above therefore fix what the daemon computes as functions of values, and fix each external system as the only party of one interface.

- **One pure module per function, and not a module that computes and performs I/O.** A pure module is verified by a test on values, with no I/O: no mock server, no file, no clock. Each requirement above is checked by giving the pure module its arguments and comparing what it returns with the expected value the behaviors and the constraints fix. Subscription state holds the `subscriptions` set with the transitions of `subscribe` and `unsubscribe` and the output of `list`, because all three are functions of that one set.
- **One I/O adapter per external system, and not I/O in every module that needs it.** REQ-T3-03 is then checked as one property of the source code, that the I/O adapter for T3 Code is the only module through which the source code of `t3-signal` talks to T3 Code, instead of by reading every module for a post made through another channel.
- **An I/O adapter depends on pure modules, and a pure module depends on no I/O adapter; not the reverse and not a cycle.** The direction is what keeps a pure module free of I/O: a pure module that depended on an I/O adapter could perform I/O through it, and its test would need I/O.
- **The command line covers both ends of the channel between the commands and the daemon.** The requests and responses of that channel are values of the pure modules, so `subscribe`, `unsubscribe`, and `list` are checked with a request as an argument and a response as the return value.
- **The rule fixes these properties and not crate or module names,** so a refactoring that keeps them, such as a function moved to another file or a crate split or merged, does not deviate from it.
