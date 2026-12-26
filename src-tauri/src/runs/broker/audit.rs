//! Audit logging for the broker (GĐ2, AC4).
//!
//! SECURITY (Hard Rule 1): this API **cannot** log a token — by design it takes
//! no token parameter. Every broker request is audited with only
//! tool/argv/decision/reason. Token values live in `ResolvedToken`/`BrokerResponse`
//! and never reach this module.

/// Build the audit line as a plain string (separated from I/O so it can be
/// asserted in tests). Never contains a token — the signature has no token arg —
/// and secrets carried in argv (wrangler `--var K:V`, `kv key put` value,
/// `--command`/`--sql`) are redacted via `policy::redacted_argv`.
pub fn format_audit_line(
    run_id: &str,
    tool: &str,
    argv: &[String],
    decision: &str,
    reason: Option<&str>,
) -> String {
    // argv may carry secrets (`wrangler --var K:V`, `kv key put <k> <value>`…):
    // only the redacted form is ever logged.
    let argv_joined = super::policy::redacted_argv(tool, argv).join(" ");
    match reason {
        Some(r) => format!(
            "broker run={run_id} tool={tool} argv=[{argv_joined}] decision={decision} reason={r}"
        ),
        None => format!("broker run={run_id} tool={tool} argv=[{argv_joined}] decision={decision}"),
    }
}

/// Emit an audit record for a broker request. Token is NEVER passed in.
pub fn audit_request(
    run_id: &str,
    tool: &str,
    argv: &[String],
    decision: &str,
    reason: Option<&str>,
) {
    let line = format_audit_line(run_id, tool, argv, decision, reason);
    #[cfg(test)]
    test_sink::record(&line);
    tracing::info!(target: "devdy::broker::audit", "{line}");
}

/// Every audit line emitted in this test process, so a test can check the real
/// audit path (a thread-local tracing subscriber misses events whose callsite
/// interest another test thread already cached).
#[cfg(test)]
pub(crate) mod test_sink {
    use std::sync::Mutex;

    static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

    pub(super) fn record(line: &str) {
        LINES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(line.to_string());
    }

    /// The lines of one run (`run=<run_id>`).
    pub(crate) fn lines_of(run_id: &str) -> Vec<String> {
        let tag = format!("run={run_id} ");
        LINES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|l| l.contains(&tag))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_line_never_contains_token_word() {
        // Even if argv were to contain a token-looking value, the function has no
        // way to receive the resolved token; assert the formatted line only holds
        // what we passed and no "token=" field is produced.
        let argv = vec!["pr".to_string(), "create".to_string()];
        let line = format_audit_line("run-1", "gh", &argv, "ask", Some("write op"));
        assert!(line.contains("decision=ask"));
        assert!(line.contains("tool=gh"));
        assert!(
            !line.contains("token="),
            "audit line must not carry a token field"
        );
    }

    #[test]
    fn audit_line_redacts_wrangler_secrets() {
        let secret = "s3cr3t-VALUE";
        let cases: Vec<Vec<String>> = [
            vec!["deploy", "--var", &format!("API_KEY:{secret}")],
            vec!["deploy", &format!("--var=API_KEY:{secret}")],
            vec!["kv", "key", "put", "--binding", "KV", "k1", secret],
            vec!["d1", "execute", "DB", "--remote", "--command", secret],
            vec!["d1", "execute", "DB", &format!("--sql={secret}")],
        ]
        .iter()
        .map(|v| v.iter().map(|s| s.to_string()).collect())
        .collect();
        for (argv, decision) in cases.iter().zip(["allow", "ask", "deny", "ask", "allow"]) {
            let line = format_audit_line("run-1", "wrangler", argv, decision, Some("r"));
            assert!(!line.contains(secret), "{line}");
            assert!(line.contains("***"), "{line}");
        }
        let line = format_audit_line("run-1", "wrangler", &cases[0], "ask", None);
        assert!(line.contains("API_KEY:***"), "{line}");
        // Other tools are logged verbatim.
        let argv = vec!["--var".to_string(), "A:B".to_string()];
        assert!(format_audit_line("run-1", "gh", &argv, "ask", None).contains("A:B"));
    }

    #[test]
    fn audit_line_uses_the_redacted_argv() {
        let argv: Vec<String> = ["deploy", "--var", "API_KEY:s3cret-value"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let line = format_audit_line("run-1", "wrangler", &argv, "ask", None);
        let redacted = super::super::policy::redacted_argv("wrangler", &argv).join(" ");
        assert!(line.contains(&format!("argv=[{redacted}]")), "{line}");
    }

    #[test]
    fn audit_line_without_reason() {
        let argv = vec!["pr".to_string(), "list".to_string()];
        let line = format_audit_line("run-1", "gh", &argv, "allow", None);
        assert!(line.contains("decision=allow"));
        assert!(!line.contains("reason="));
        assert!(!line.contains("token="));
    }
}
