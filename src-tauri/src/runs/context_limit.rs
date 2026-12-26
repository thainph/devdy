//! Per-model context-window limits, mirroring the webview's
//! `src/lib/contextLimits.ts` (`resolveContextLimit` / `mergeContextModel`) so
//! the Remote Control Dashboard shows the same context gauge as the desktop.
//! Keep both in step.

const DEFAULT_LIMIT: u64 = 200_000;

/// The context-window limit of a model id; a positive `override_limit` (the
/// `context_limit_override` setting) wins.
pub fn resolve_context_limit(model: Option<&str>, override_limit: Option<u64>) -> u64 {
    if let Some(o) = override_limit.filter(|o| *o > 0) {
        return o;
    }
    let m = model.unwrap_or("").to_lowercase();
    if m.is_empty() {
        return DEFAULT_LIMIT;
    }
    if m.contains("1m]") {
        return 1_000_000;
    }
    if m.contains("fable") || m.contains("mythos") {
        return 1_000_000;
    }
    if ["opus", "sonnet", "haiku", "claude"]
        .iter()
        .any(|k| m.contains(k))
    {
        return 200_000;
    }
    if m.contains("gpt-5") || m.contains("gpt5") || m.contains("codex") {
        return 272_000;
    }
    if m.contains("o3") || m.contains("o4") {
        return 200_000;
    }
    DEFAULT_LIMIT
}

/// The effective context model: the model the stream reported, with the
/// selection's `[1m]` variant re-attached (the stream drops it).
pub fn merge_context_model(reported: Option<&str>, selected: Option<&str>) -> Option<String> {
    let has_1m = |s: &str| s.to_lowercase().contains("1m]");
    let reported = reported.filter(|s| !s.is_empty());
    let selected = selected.filter(|s| !s.is_empty());
    match (reported, selected) {
        (Some(r), Some(s)) if has_1m(s) && !has_1m(r) => Some(format!("{r}[1m]")),
        (Some(r), _) => Some(r.to_string()),
        (None, s) => s.map(str::to_string),
    }
}

/// The `context_limit_override` setting as a limit (None when unset / not positive).
pub fn parse_override(value: &str) -> Option<u64> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_match_the_webview_table() {
        assert_eq!(resolve_context_limit(None, None), 200_000);
        assert_eq!(
            resolve_context_limit(Some("claude-opus-4-8"), None),
            200_000
        );
        assert_eq!(
            resolve_context_limit(Some("claude-opus-4-8[1m]"), None),
            1_000_000
        );
        assert_eq!(
            resolve_context_limit(Some("claude-fable-5-1"), None),
            1_000_000
        );
        assert_eq!(resolve_context_limit(Some("gpt-5-codex"), None), 272_000);
        assert_eq!(resolve_context_limit(Some("o3"), None), 200_000);
        assert_eq!(resolve_context_limit(Some("something"), None), 200_000);
        assert_eq!(
            resolve_context_limit(Some("claude-opus-4-8"), Some(500_000)),
            500_000
        );
        assert_eq!(
            resolve_context_limit(Some("claude-opus-4-8"), Some(0)),
            200_000
        );
    }

    #[test]
    fn merge_reattaches_the_selected_1m_variant() {
        assert_eq!(
            merge_context_model(Some("claude-opus-4-8"), Some("opus[1m]")).as_deref(),
            Some("claude-opus-4-8[1m]")
        );
        assert_eq!(
            merge_context_model(Some("claude-opus-4-8"), Some("opus")).as_deref(),
            Some("claude-opus-4-8")
        );
        assert_eq!(
            merge_context_model(None, Some("gpt-5-codex")).as_deref(),
            Some("gpt-5-codex")
        );
        assert_eq!(merge_context_model(Some(""), None), None);
    }

    #[test]
    fn override_parses_positive_numbers_only() {
        assert_eq!(parse_override(""), None);
        assert_eq!(parse_override("0"), None);
        assert_eq!(parse_override("-5"), None);
        assert_eq!(parse_override("abc"), None);
        assert_eq!(parse_override(" 300000 "), Some(300_000));
    }
}
