//! The host side of sandboxed code: the broker that serves its requests on
//! the caller's connection, and the services it can call. Rhai scripts use
//! it today; JS plugins will use the same broker and services.

pub mod broker;
pub mod docs;

pub use broker::{
    channel, check_depth, serve_calls, DbClient, DbRequest, HostCall, HostEnv, Reply,
};
