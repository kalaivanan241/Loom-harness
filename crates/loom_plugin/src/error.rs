use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Why an invocation (or loading a plugin) failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PluginError {
    /// The module did not evaluate or `setup` failed.
    #[error("failed to load: {0}")]
    Load(String),
    /// An uncaught exception from plugin code.
    #[error("{name}: {message}")]
    Thrown {
        name: String,
        message: String,
        stack: Option<String>,
    },
    #[error("used more than {0:?} of CPU")]
    CpuLimit(Duration),
    #[error("ran out of memory (limit {0} MB)")]
    MemoryLimit(usize),
    #[error("exceeded the stack limit (recursion too deep)")]
    StackLimit,
    #[error("took longer than {0:?}")]
    Timeout(Duration),
    #[error("made more than {0} host calls")]
    TooManyHostCalls(u32),
    /// Every runtime is busy and the wait queue is full or timed out.
    #[error("busy, retry in {retry_after:?}")]
    Busy { retry_after: Duration },
    /// The pool was closed (the plugin was disabled or upgraded).
    #[error("the plugin is not active")]
    Closed,
    #[error("crashed: {0}")]
    Crashed(String),
}

impl PluginError {
    /// A limit was hit. Limit hits count towards the circuit breaker the same
    /// as uncaught errors, and the runtime that hit one is discarded.
    pub fn is_limit(&self) -> bool {
        matches!(
            self,
            Self::CpuLimit(_)
                | Self::MemoryLimit(_)
                | Self::StackLimit
                | Self::Timeout(_)
                | Self::TooManyHostCalls(_)
        )
    }
}

/// An error a host call returns to plugin code. In JS it is an `Error` with
/// this `name` (e.g. `PermissionDenied`) and, when a grant was missing, the
/// `permission` it needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostError {
    pub name: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<String>,
}

impl HostError {
    pub fn new(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            message: message.into(),
            permission: None,
        }
    }

    pub fn not_granted(permission: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: "PermissionDenied".into(),
            message: message.into(),
            permission: Some(permission.into()),
        }
    }
}
