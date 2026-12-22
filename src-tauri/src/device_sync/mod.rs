//! Device pull sync: one device pulls a sealed bundle from another over the relay, compares it
//! item by item with its own data and applies only what changed (see `plan`).

pub mod apply;
pub mod bundle;
pub mod commands;
pub mod host;
pub(crate) mod items;
pub mod plan;
pub mod project_match;
pub mod transport;
pub(crate) mod versioning;
