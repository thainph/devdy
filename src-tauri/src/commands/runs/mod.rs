//! Run commands. Split by topic into submodules; everything is re-exported
//! here (`pub use sub::*`) so `commands::runs::*` paths — including the
//! `#[tauri::command]` macros `generate_handler!` resolves — stay unchanged.
//! Items private to the old single file are `pub(super)` in the submodules.

use crate::commands::codex_app_server::apply_codex_home;
use crate::commands::github::RunRecord;
use crate::db::Db;
use crate::runs::broker::BrokerHandle;
use crate::engines::{Engine, EngineLease};
use crate::runs::sidecar::{
    apply_claude_config_dir, apply_mcp_tool_timeout, apply_node_env, augment_command_path,
    detach_sidecar_process_group, drain_sidecar, kill_process_group, resolve_engine,
    resolve_sidecar, sdk_permission_mode,
};
use crate::runs::ssh_access::{self, SshAccessGuard};
use crate::runs::stdin_writer::SidecarInput;
use crate::runs::{BrokerRunCtx, BrokerRunGuard, BrokerRuns, RunHandles, RunRegistry};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};
use tokio::process::Command;
use tokio::sync::Mutex as TokioMutex;
use uuid::Uuid;

mod start;
mod process_env;
mod messaging;
mod history;
mod records;
mod resume;
mod delete;
mod misc;

pub use start::*;
pub(crate) use process_env::*;
pub use messaging::*;
pub use history::*;
pub use records::*;
pub use resume::*;
pub use delete::*;
pub use misc::*;
