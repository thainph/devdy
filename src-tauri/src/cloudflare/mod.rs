//! Cloudflare (wrangler) integration: the shared env source, the managed
//! wrangler and the broker's access-token resolve. Account dirs live in
//! `crate::cloudflare_sandbox`; account commands in
//! `commands::cloudflare_accounts`.

pub mod env;
pub mod token;
pub mod wrangler;

use std::path::Path;

/// Startup: record the account root / empty sandbox and the managed install dir.
pub fn sync_all(app_data_dir: &Path) {
    crate::cloudflare_sandbox::sync_all(app_data_dir);
    wrangler::init_tools_dir(app_data_dir);
}

#[cfg(test)]
mod sentinel_tests;
