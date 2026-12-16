//! Slack workspaces Devdy reads and answers threads with (Settings → Slack).

use serde::Serialize;

/// A workspace as the UI sees it; its token is never part of it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SlackAccount {
    pub id: String,
    /// The MCP server's name until verified.
    pub team_name: String,
    /// Empty until verified.
    pub host: String,
    pub user_name: Option<String>,
    pub is_bot: bool,
    /// `auth.test` has succeeded for it at least once.
    pub verified: bool,
    /// Needed scopes the token lacks; `None` = not checked since the app started.
    pub missing_scopes: Option<Vec<String>>,
}
