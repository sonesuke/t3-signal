---
type: Rule
title: Rust Toolset
description: Design rule fixing that the source code and automated tests of t3-signal are written in Rust and built, resolved, and tested with cargo.
tags:
  - t3-signal
  - design-rule
  - rust
  - cargo
---

# Rust Toolset

## Rule

This is a design rule. The source code and automated tests of `t3-signal` are written in Rust and built, resolved, and tested with cargo.

- **Written in Rust:** every file of the source code and of the automated tests of `t3-signal` is Rust source.
- **Built with cargo:** cargo builds the source code and the automated tests, and no other build tool builds a part of them.
- **Resolved with cargo:** cargo resolves every dependency of the source code and of the automated tests, and no other tool resolves or fetches a dependency.
- **Tested with cargo:** cargo (`cargo test`) runs the automated tests, and no other test runner runs a test of `t3-signal`.
- **Scope:** the rule covers the source code and the automated tests of `t3-signal`. The Nix, GitHub Actions workflow, and OpenTofu files of the repository are not source code of `t3-signal` and are not covered by it.

## Judgment

This rule stands on judgment alone: no requirement or constraint fixes the programming language or the build tool of `t3-signal`. The constraints fix the protocols of GitHub, AWS SNS, Microsoft Teams, and T3 Code, which a program in any language can speak, and the behaviors fix exit statuses, standard output, standard error, and notifications, which a program in any language can produce.

Rust, built, resolved, and tested with cargo, is chosen over another language and over a second tool beside cargo because:

- The daemon receives input it does not control from four external systems, and the behaviors fix an outcome for every refused, unreachable, or rejected case. `Result` and `match` make each failure a value the caller must face, and a `match` over the failures the compiler checks is exhaustive.
- One toolchain builds, resolves, and tests: one command, `cargo test`, runs every automated test, and one resolution, cargo's, fixes every dependency, so verifying a change needs no second tool and no second test runner.
- `rustfmt` and `clippy` belong to the same toolchain as `cargo`, so the source is checked mechanically by the tools of the toolchain that builds it.

The scope stops at the source code and the automated tests because the Nix, GitHub Actions workflow, and OpenTofu files of the repository configure the environment and the repository; they are not source code of `t3-signal`.
