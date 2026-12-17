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
    /// All unresolved threads a person took part in (may exceed `threads`).
    pub unresolved_count: u32,
    /// Comments, reviews and threads left by bots.
    pub bot_comment_count: u32,
    pub last_activity: Option<MyPrActivity>,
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
