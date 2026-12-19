---
type: Rule
title: Rust Formatting and Linting
description: Design rule fixing that the Rust source code and automated tests of t3-signal are formatted as `cargo fmt --all --check` accepts and that `cargo clippy --workspace --all-targets -- -D warnings` exits 0 on them, with `clippy::all` at `warn` and `unsafe_code` at `deny` in the workspace lint configuration.
tags:
  - t3-signal
  - design-rule
  - rust
  - rustfmt
  - clippy
---

# Rust Formatting and Linting

## Rule

This is a design rule. The Rust source code and automated tests of `t3-signal` are formatted as `cargo fmt --all --check` accepts, and `cargo clippy --workspace --all-targets -- -D warnings` exits 0 on them. The rule states what the source follows.

- **Formatting.** `cargo fmt --all --check` exits 0 on the Rust source code and the automated tests of `t3-signal`.
- **Lints.** `cargo clippy --workspace --all-targets -- -D warnings` exits 0 on them: the workspace lint configuration (`[workspace.lints]`) enables at least `clippy::all` at `warn` and `unsafe_code` at `deny`, and every warning is an error.
- **Toolchain.** Both commands are run with the `rustfmt` and the `clippy` of the toolchain that `cargo` belongs to.

## Judgment

This rule stands on judgment alone: no requirement or constraint fixes the formatting or the lints of the source.

- **A mechanical check, and not a rule to be read.** Conformance is decided by running a command, so the Approver's reading is spent on the properties of the source that must be read.
- **The floor of the lint set is `clippy::all` with `unsafe_code = "deny"`, and not `clippy::pedantic` or `clippy::restriction`.** `clippy::all` does not flag `unwrap`, `expect`, `panic!`, or indexing; the restriction lints (`unwrap_used`, `expect_used`, `panic`, `indexing_slicing`) forbid every one of them, also where only a programming error reaches them, which no requirement forbids. Whether an input the daemon does not control can reach a panic is therefore checked by reading, not by this lint set. No requirement fixes the lints of `clippy::pedantic`, so the rule does not make them a floor. The rule fixes a floor: more lints may be enabled.
- **`unsafe_code` at `deny`** because the daemon parses input from four external systems and no requirement needs `unsafe`.
- **The `rustfmt` and the `clippy` of the toolchain that `cargo` belongs to,** so that the outcome of the two commands does not depend on which `rustfmt` or `clippy` comes first in `PATH`.
