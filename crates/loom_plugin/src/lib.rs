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

pub mod bindings;
mod error;
pub mod helpers;
pub mod hook_runner;
pub mod jobs;
mod limits;
pub mod manager;
pub mod manifest;
pub mod package;
pub mod permission;
mod pool;
pub mod registry;
mod runtime;
pub mod secrets;
pub mod serve;

pub use error::{HostError, PluginError};
pub use limits::{InvocationLimits, RuntimeLimits};
pub use pool::{
    Event, HostConfig, Invocation, Lane, PluginHost, PluginPool, PoolConfig, PoolStats, Running,
};
pub use runtime::{Bindings, HostCall, HostRequest, PluginSpec};
