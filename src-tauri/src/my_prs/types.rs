//! Shape of the "My PRs" list (open PRs the user authored), shared by the
//! desktop commands, the notifier and Remote Control. Mirrored by
//! `src/lib/myPrs.ts`.

use serde::{Deserialize, Serialize};

/// Where a PR stands, from its author's point of view. First match wins:
/// draft, then action, then ready, then waiting.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MyPrGroup {
    /// Changes requested, an unresolved human thread, failing CI or a conflict.
    Action,
    /// Approved and nothing blocks the merge.
    Ready,
    Waiting,
    Draft,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MyPrReviewState {
    Approved,
    /// Approved, but commits were pushed after the approval.
    ApprovedStale,
    ChangesRequested,
    Commented,
    /// Asked (or asked again) and not answered yet.
    Pending,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct MyPrReviewer {
    /// Login, or `org/slug` for a team.
    pub login: String,
    /// `user` / `team`.
    pub kind: String,
    pub avatar_url: Option<String>,
    pub is_bot: bool,
    pub state: MyPrReviewState,
    /// None while pending.
    pub submitted_at: Option<String>,
}

/// An unresolved review thread.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct MyPrThread {
    pub author: String,
    /// Only bots took part.
    pub is_bot: bool,
    pub path: Option<String>,
    pub line: Option<u64>,
    /// First comment, shortened to [`MAX_BODY_CHARS`].
    pub body: String,
    pub created_at: String,
    pub url: Option<String>,
}

/// The latest response from another person (never a bot or the user).
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct MyPrActivity {
    pub author: String,
    /// `approved` / `changes_requested` / `commented`.
    pub kind: String,
    /// Shortened; empty for a review without text.
    pub body: String,
    pub at: String,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct MyPrItem {
    /// `owner/repo#number`, lowercased.
    pub key: String,
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub html_url: String,
    pub draft: bool,
    pub created_at: Option<String>,
    pub updated_at: String,
    /// Label of the GitHub account that authored the PR.
    pub account_label: String,
    /// Id of the GitHub account the PR was read with (runs on the PR are
    /// pinned to it). Not a secret: a key of the `github_accounts` table.
    #[serde(default)]
    pub account_id: Option<String>,
    /// The devdy project tracking the repo, when there is one.
    pub project_name: Option<String>,
    pub group: MyPrGroup,
    /// `APPROVED` / `CHANGES_REQUESTED` / `REVIEW_REQUIRED`.
    pub review_decision: Option<String>,
    /// `SUCCESS` / `FAILURE` / `ERROR` / `PENDING` / `EXPECTED`.
    pub ci_state: Option<String>,
    pub conflict: bool,
    pub reviewers: Vec<MyPrReviewer>,
    /// Unresolved threads, newest first, at most [`MAX_THREADS`].
    pub threads: Vec<MyPrThread>,
    /// Unresolved threads a person took part in and the user did not answer last (may exceed `threads`).
    pub unresolved_count: u32,
    /// Comments, reviews and threads left by bots.
    pub bot_comment_count: u32,
    pub last_activity: Option<MyPrActivity>,
    /// The PR's head branch.
    #[serde(default)]
    pub head_ref: Option<String>,
    /// One simple review status for the row chip.
    #[serde(default)]
    pub review_state: MyPrReviewStatus,
    /// Changes-requested reviews of other people that have a text (latest
    /// opinion per person), newest first.
    #[serde(default)]
    pub change_requests: Vec<MyPrActivity>,
    /// The devdy project tracking the repo, when there is one.
    #[serde(default)]
    pub project_id: Option<String>,
    /// The most relevant session linked to the PR. Filled when the list is
    /// handed out (desktop commands), never cached.
    #[serde(default)]
    pub session: Option<MyPrSession>,
}

/// Simple review status of a PR, for its chip.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MyPrReviewStatus {
    /// Nobody reviewed yet.
    #[default]
    Waiting,
    ChangesRequested,
    /// Only comments.
    Commented,
    Approved,
}

/// A session linked to a PR (`run_pr_links`).
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct MyPrSession {
    pub run_id: String,
    pub project_id: String,
    /// Effective status: `running` while live in the registry, else the DB's.
    pub status: String,
    /// `created` / `branch` / `manual`.
    pub source: String,
    pub title: Option<String>,
    /// Last activity (or creation) time of the run.
    pub at: String,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct MyPrsError {
    pub account_label: String,
    pub message: String,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct CachedMyPrs {
    /// Newest `updated_at` first.
    pub items: Vec<MyPrItem>,
    /// Accounts whose fetch failed.
    pub errors: Vec<MyPrsError>,
    pub fetched_at: String,
}

pub const MAX_THREADS: usize = 20;
pub const MAX_BODY_CHARS: usize = 400;
