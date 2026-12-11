//! Front-end diagnostics written to the app log (`logs/devdy.log`), for bugs
//! that only show up now and then in real use and can't be reproduced on
//! demand. A record is UI state only (element kinds, positions, timings,
//! stack frames), never conversation text.

/// Longest record kept; anything past it is cut.
const MAX_RECORD_CHARS: usize = 16_000;

/// The run view's transcript jumped to the top without the reader scrolling.
#[tauri::command]
pub fn log_scroll_diag(record: String) {
    let record: String = record.chars().take(MAX_RECORD_CHARS).collect();
    tracing::warn!(target: "devdy::scroll_diag", "{record}");
}
