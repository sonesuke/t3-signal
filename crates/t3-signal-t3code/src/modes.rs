//! Thread mode comparison and `readOnly` parent-routing types (`REQ-T3-05`).
//!
//! In T3 Code's MCP schema (`t3_thread_read`, `t3_thread_list`, `orchestrator_capabilities`),
//! a thread has two mode axes:
//!
//! - `runtimeMode`, ordered from narrowest to widest: `approval-required` < `auto-accept-edits`
//!   < `auto` < `full-access`.
//! - `interactionMode`, ordered from narrowest to widest: `plan` < `default`.
//!
//! A thread's modes are within the daemon's modes when both axes are at most the daemon's.
//! A thread whose `readOnly` flag is `true` is never messaged directly; notifications are routed
//! to its `parentThreadId` (following ancestors if intermediate threads are also `readOnly`).

use std::fmt;

use serde::{Deserialize, Serialize};
use t3_signal_core::ThreadId;

/// Maximum number of `parentThreadId` hops allowed when routing a `readOnly` thread.
pub const MAX_PARENT_HOPS: usize = 16;

/// T3 Code thread `runtimeMode`, ordered from narrowest to widest privilege.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeMode {
    /// Pauses for human approval (`approval-required`).
    ApprovalRequired = 0,
    /// Automatically accepts edits (`auto-accept-edits`).
    AutoAcceptEdits = 1,
    /// Autonomous execution within sandbox/defaults (`auto`).
    Auto = 2,
    /// Full access (`full-access`).
    FullAccess = 3,
}

impl RuntimeMode {
    /// Wire name used by T3 Code's MCP server.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "approval-required",
            Self::AutoAcceptEdits => "auto-accept-edits",
            Self::Auto => "auto",
            Self::FullAccess => "full-access",
        }
    }
}

impl fmt::Display for RuntimeMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// T3 Code thread `interactionMode`, ordered from narrowest to widest privilege.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InteractionMode {
    /// Planning-only interaction mode (`plan`).
    Plan = 0,
    /// Default execution interaction mode (`default`).
    Default = 1,
}

impl InteractionMode {
    /// Wire name used by T3 Code's MCP server.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Default => "default",
        }
    }
}

impl fmt::Display for InteractionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The `(runtimeMode, interactionMode)` pair of a T3 Code thread or caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThreadModes {
    /// Runtime execution mode.
    pub runtime_mode: RuntimeMode,
    /// Interaction mode.
    pub interaction_mode: InteractionMode,
}

impl ThreadModes {
    /// Creates a [`ThreadModes`] value.
    #[must_use]
    pub const fn new(runtime_mode: RuntimeMode, interaction_mode: InteractionMode) -> Self {
        Self {
            runtime_mode,
            interaction_mode,
        }
    }

    /// Returns `true` when both `runtime_mode` and `interaction_mode` are within `limit`.
    #[must_use]
    pub const fn is_within(self, limit: Self) -> bool {
        (self.runtime_mode as u8) <= (limit.runtime_mode as u8)
            && (self.interaction_mode as u8) <= (limit.interaction_mode as u8)
    }
}

impl fmt::Display for ThreadModes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}, {}", self.runtime_mode, self.interaction_mode)
    }
}

/// Metadata discovered via `t3_thread_read` for mode checking and `readOnly` parent routing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadInfo {
    /// The thread's identifier.
    pub thread_id: ThreadId,
    /// The thread's `runtimeMode` and `interactionMode`.
    pub modes: ThreadModes,
    /// Whether T3 Code marks the thread `readOnly` (provider-owned subagent).
    pub read_only: bool,
    /// The parent thread identifier when this thread has a parent.
    pub parent_thread_id: Option<ThreadId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_modes_within_respects_both_axes() {
        let daemon = ThreadModes::new(RuntimeMode::Auto, InteractionMode::Default);
        assert!(
            ThreadModes::new(RuntimeMode::ApprovalRequired, InteractionMode::Plan)
                .is_within(daemon)
        );
        assert!(
            ThreadModes::new(RuntimeMode::AutoAcceptEdits, InteractionMode::Default)
                .is_within(daemon)
        );
        assert!(ThreadModes::new(RuntimeMode::Auto, InteractionMode::Default).is_within(daemon));
        assert!(
            !ThreadModes::new(RuntimeMode::FullAccess, InteractionMode::Plan).is_within(daemon)
        );
        assert!(
            !ThreadModes::new(RuntimeMode::FullAccess, InteractionMode::Default).is_within(daemon)
        );

        let plan_only = ThreadModes::new(RuntimeMode::FullAccess, InteractionMode::Plan);
        assert!(
            ThreadModes::new(RuntimeMode::FullAccess, InteractionMode::Plan).is_within(plan_only)
        );
        assert!(
            !ThreadModes::new(RuntimeMode::ApprovalRequired, InteractionMode::Default)
                .is_within(plan_only)
        );
    }
}
