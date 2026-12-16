//! Discord source of the saved threads: link parsing, REST client and the
//! conversion of Discord messages to the Slack shape the `slack_*` tables hold.

pub mod api;
pub mod link;
pub mod markdown;
