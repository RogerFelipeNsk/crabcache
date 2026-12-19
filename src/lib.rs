//! CrabCache: a Redis-compatible (RESP2) in-memory cache server.

pub mod acl;
pub mod cluster;
pub mod commands;
pub mod config;
pub mod lua;
mod lua_pattern;
pub mod memory_os;
pub mod metrics_http;
pub mod persistence;
pub mod protocol;
pub mod pubsub;
pub mod replication;
pub mod server;
pub mod store;
pub mod tls;
pub mod util;

#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzz_api;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
