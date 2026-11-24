//! TypeScript plugins on QuickJS.
//!
//! A plugin's bundle (`dist/server.js`) runs in a [`PluginPool`]: up to N
//! QuickJS runtimes per lane, each with its own heap, memory and stack
//! limits, and a CPU budget per invocation. Plugin code reaches the outside
//! world only through host calls (`ctx.<service>.<method>(...)`), which the
//! caller serves and checks on its own connection; see [`Running`].
//!
//! `setup(ctx)` runs once per runtime and may only register things. Its
//! registrations are synchronous calls served by the pool's [`Bindings`];
//! the functions it passes become handler ids that [`Invocation`]s name.

pub mod admin;
pub mod api;
pub mod bindings;
pub mod breaker;
pub mod catalog;
pub mod changeset_ops;
mod error;
pub mod harness;
pub mod helpers;
pub mod hook_runner;
pub mod http;
pub mod jobs;
mod limits;
pub mod llm;
pub mod manager;
pub mod manifest;
pub mod migrate;
pub mod notify;
pub mod outbound;
pub mod package;
pub mod permission;
mod pool;
pub mod realtime;
pub mod registry;
mod runtime;
pub mod sandbox;
pub mod sdk;
pub mod secrets;
pub mod serve;
pub mod signature;
pub mod studio;
pub mod tools;
pub mod ui;
pub mod upgrade;
pub mod usage;

pub use error::{HostError, PluginError};
pub use limits::{InvocationLimits, RuntimeLimits};
pub use pool::{
    Event, HostConfig, Invocation, Lane, PluginHost, PluginPool, PoolConfig, PoolStats, Running,
};
pub use runtime::{Bindings, HostCall, HostRequest, PluginSpec};

/// Let changesets in this process install, upgrade, enable, disable and
/// uninstall plugins. Call once at startup in every process that applies
/// changesets.
pub fn register_changeset_ops() {
    loom_core::changeset::plugins::register(std::sync::Arc::new(changeset_ops::PluginChangesetOps));
}
