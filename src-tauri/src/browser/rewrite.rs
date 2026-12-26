//! Pure MCP config rewrite for `@playwright/mcp` (plan §4.4).
//!
//! A user's playwright server is pointed at the Devdy Browser gateway
//! (`--cdp-endpoint` + `--cdp-header=X-Devdy-Browser: <token>`) only when its
//! config is known to be safe under a CDP attach: every arg is on an allowlist,
//! no `PLAYWRIGHT_MCP_*` env (plain or secret) can override the endpoint, and the
//! package resolves to the exact tested version. Floating specs (`@latest`, no
//! version, a range or dist-tag, a bare `playwright-mcp` bin, `node …/cli.js`)
//! are replaced by [`TESTED_PW_MCP`]; another exact version is skipped.

use std::path::Path;

/// The exact `@playwright/mcp` Devdy has tested its gateway against. Bumped only
/// with the real-Chrome integration job green.
pub const TESTED_PW_MCP: &str = "@playwright/mcp@0.0.88";
pub const PW_MCP_NAME: &str = "@playwright/mcp";
/// Header carrying the per-run token (never in a URL).
pub const TOKEN_HEADER: &str = "X-Devdy-Browser";

/// Where a run's playwright server attaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserEndpoint {
    /// `http://127.0.0.1:<port>/cdp`
    pub url: String,
    /// Per-run token (see `gateway::derive_token`).
    pub token: String,
}

/// Options that don't depend on launch/context options (ignored by a CDP
/// attach). Anything else skips the rewrite.
const ALLOWED_FLAGS: &[&str] = &[
    "--caps",
    "--console-level",
    "--image-responses",
    "--snapshot-mode",
    "--output-dir",
    "--output-max-size",
    "--timeout-action",
    "--timeout-navigation",
    "--timeout-settle",
    "--codegen",
    "--file-paths",
    "--save-session",
    "--secrets",
    "--test-id-attribute",
    "--no-webmcp",
    "--redact-url-params",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// An argument outside the allowlist (the flag name only, never a value).
    UnsupportedArg(String),
    /// An env var named `PLAYWRIGHT_MCP_*` (name only).
    PlaywrightEnv(String),
    /// The user pinned another exact version.
    UnsupportedVersion(String),
    /// The tested version isn't installed yet (install started in background).
    NotInstalled,
    /// Installing the tested version failed (retried when Devdy Browser is
    /// switched on again).
    InstallFailed,
}

impl SkipReason {
    pub fn message(&self) -> String {
        match self {
            SkipReason::UnsupportedArg(a) => format!("unsupported argument {a}"),
            SkipReason::PlaywrightEnv(n) => format!("environment variable {n} is set"),
            SkipReason::UnsupportedVersion(v) => format!("unsupported version {v}"),
            SkipReason::NotInstalled => "tested @playwright/mcp is being installed".to_string(),
            SkipReason::InstallFailed => {
                "tested @playwright/mcp could not be installed".to_string()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evaluation {
    NotPlaywright,
    Skipped(SkipReason),
    /// Rewritable: the allowlisted pass-through args (in order).
    Rewritable {
        args: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Version {
    /// No version / dist-tag / range / unknown (bin, node cli.js).
    Floating,
    Exact(String),
}

struct Detected {
    version: Version,
    /// Args passed through to playwright-mcp.
    args: Vec<String>,
}

fn file_name(command: &str) -> Option<&str> {
    Path::new(command.trim()).file_name()?.to_str()
}

/// Detect `@playwright/mcp` in a stdio command.
fn detect(command: &str, args: &[String]) -> Option<Detected> {
    match file_name(command)? {
        "npx" => {
            let mut it = args.iter();
            let spec = loop {
                let a = it.next()?;
                match a.as_str() {
                    "-y" | "--yes" | "-q" | "--quiet" | "--" => continue,
                    s if s.starts_with('-') => return None,
                    s => break s,
                }
            };
            let version = match spec.strip_prefix(PW_MCP_NAME)? {
                "" => Version::Floating,
                rest => {
                    let v = rest.strip_prefix('@')?;
                    if is_exact_version(v) {
                        Version::Exact(v.to_string())
                    } else {
                        Version::Floating
                    }
                }
            };
            Some(Detected {
                version,
                args: it.cloned().collect(),
            })
        }
        "playwright-mcp" => Some(Detected {
            version: Version::Floating,
            args: args.to_vec(),
        }),
        "node" => {
            let (script, rest) = args.split_first()?;
            let script = script.replace('\\', "/");
            (script.contains("/@playwright/mcp/") && script.ends_with("/cli.js")).then(|| {
                Detected {
                    version: Version::Floating,
                    args: rest.to_vec(),
                }
            })
        }
        _ => None,
    }
}

fn is_exact_version(v: &str) -> bool {
    let core = v.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn tested_version() -> &'static str {
    TESTED_PW_MCP.rsplit('@').next().unwrap_or("")
}

/// Drop a trailing Devdy-added `--cdp-endpoint <url> --cdp-header=X-Devdy-Browser: …`
/// so evaluating an already rewritten config is idempotent.
fn strip_own_endpoint(args: &[String]) -> Vec<String> {
    let n = args.len();
    let ours = |h: &str| {
        h.strip_prefix("--cdp-header=")
            .and_then(|v| v.split(':').next())
            .is_some_and(|name| name.trim().eq_ignore_ascii_case(TOKEN_HEADER))
    };
    if n >= 3 && args[n - 3] == "--cdp-endpoint" && ours(&args[n - 1]) {
        return args[..n - 3].to_vec();
    }
    args.to_vec()
}

/// Check every pass-through arg against the allowlist. A non-flag token is a
/// value and must follow an allowlisted flag.
fn check_args(args: &[String]) -> Result<(), SkipReason> {
    let mut after_flag = false;
    for a in args {
        if a.starts_with('-') {
            let name = a.split('=').next().unwrap_or(a);
            if !ALLOWED_FLAGS.contains(&name) {
                return Err(SkipReason::UnsupportedArg(name.to_string()));
            }
            after_flag = !a.contains('=');
        } else if !after_flag {
            return Err(SkipReason::UnsupportedArg("(positional)".to_string()));
        } else {
            after_flag = false;
        }
    }
    Ok(())
}

/// Static evaluation (no endpoint, no install check): used for display and by
/// [`rewrite`]. `env_names` = plain env names + secret env names.
pub fn evaluate(command: &str, args: &[String], env_names: &[String]) -> Evaluation {
    let Some(det) = detect(command, args) else {
        return Evaluation::NotPlaywright;
    };
    if let Version::Exact(v) = &det.version {
        if v != tested_version() {
            return Evaluation::Skipped(SkipReason::UnsupportedVersion(v.clone()));
        }
    }
    if let Some(n) = env_names
        .iter()
        .find(|n| n.trim().to_ascii_uppercase().starts_with("PLAYWRIGHT_MCP_"))
    {
        return Evaluation::Skipped(SkipReason::PlaywrightEnv(n.clone()));
    }
    let args = strip_own_endpoint(&det.args);
    if let Err(r) = check_args(&args) {
        return Evaluation::Skipped(r);
    }
    Evaluation::Rewritable { args }
}

/// Whether a stdio command is `@playwright/mcp` at all.
pub fn is_playwright(command: &str, args: &[String]) -> bool {
    detect(command, args).is_some()
}

/// The rewritten `(command, args)`: `npx -y <TESTED> <args…> --cdp-endpoint <url>
/// --cdp-header=X-Devdy-Browser: <token>` (the header as ONE argv element — the
/// option is variadic and would swallow following args otherwise).
pub fn rewritten_argv(args: &[String], ep: &BrowserEndpoint) -> (String, Vec<String>) {
    let mut out = Vec::with_capacity(args.len() + 5);
    out.push("-y".to_string());
    out.push(TESTED_PW_MCP.to_string());
    out.extend(args.iter().cloned());
    out.push("--cdp-endpoint".to_string());
    out.push(ep.url.clone());
    out.push(format!("--cdp-header={TOKEN_HEADER}: {}", ep.token));
    ("npx".to_string(), out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    NotPlaywright,
    Skipped(SkipReason),
    Rewritten { command: String, args: Vec<String> },
}

/// Apply the rewrite for a run. The result is an `npx` call on the tested spec;
/// the caller launches it through `mcp_packages::direct_launch` and reports
/// [`SkipReason::NotInstalled`] when that install isn't there yet.
pub fn rewrite(
    command: &str,
    args: &[String],
    env_names: &[String],
    ep: &BrowserEndpoint,
) -> Outcome {
    match evaluate(command, args, env_names) {
        Evaluation::NotPlaywright => Outcome::NotPlaywright,
        Evaluation::Skipped(r) => Outcome::Skipped(r),
        Evaluation::Rewritable { args } => {
            let (command, args) = rewritten_argv(&args, ep);
            Outcome::Rewritten { command, args }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn ep() -> BrowserEndpoint {
        BrowserEndpoint {
            url: "http://127.0.0.1:5555/cdp".into(),
            token: "TOKEN".into(),
        }
    }

    fn expect_args(rest: &[&str]) -> Vec<String> {
        let mut v = s(&["-y", TESTED_PW_MCP]);
        v.extend(s(rest));
        v.extend(s(&[
            "--cdp-endpoint",
            "http://127.0.0.1:5555/cdp",
            "--cdp-header=X-Devdy-Browser: TOKEN",
        ]));
        v
    }

    #[test]
    fn detects_all_forms() {
        assert!(is_playwright("npx", &s(&["@playwright/mcp@latest"])));
        assert!(is_playwright(
            "/usr/local/bin/npx",
            &s(&["-y", "@playwright/mcp"])
        ));
        assert!(is_playwright(
            "npx",
            &s(&["--yes", "--", "@playwright/mcp@0.0.88"])
        ));
        assert!(is_playwright("playwright-mcp", &[]));
        assert!(is_playwright(
            "/opt/bin/playwright-mcp",
            &s(&["--caps", "vision"])
        ));
        assert!(is_playwright(
            "node",
            &s(&["/x/node_modules/@playwright/mcp/cli.js", "--caps=pdf"])
        ));
        assert!(!is_playwright("npx", &s(&["@playwright/mcpx"])));
        assert!(!is_playwright("npx", &s(&["chrome-devtools-mcp"])));
        assert!(!is_playwright("npx", &s(&["-p", "@playwright/mcp", "x"])));
        assert!(!is_playwright("node", &s(&["server.js"])));
        assert!(!is_playwright("uvx", &s(&["@playwright/mcp"])));
    }

    #[test]
    fn floating_specs_are_replaced_by_the_tested_pin() {
        for spec in [
            "@playwright/mcp@latest",
            "@playwright/mcp",
            "@playwright/mcp@^0.0.80",
            "@playwright/mcp@next",
        ] {
            let out = rewrite("npx", &s(&["-y", spec, "--caps", "vision"]), &[], &ep());
            assert_eq!(
                out,
                Outcome::Rewritten {
                    command: "npx".into(),
                    args: expect_args(&["--caps", "vision"])
                },
                "{spec}"
            );
        }
        let out = rewrite("playwright-mcp", &s(&["--output-dir=/tmp/o"]), &[], &ep());
        assert_eq!(
            out,
            Outcome::Rewritten {
                command: "npx".into(),
                args: expect_args(&["--output-dir=/tmp/o"])
            }
        );
        let out = rewrite(
            "node",
            &s(&["/n/@playwright/mcp/cli.js", "--no-webmcp"]),
            &[],
            &ep(),
        );
        assert!(matches!(out, Outcome::Rewritten { .. }));
    }

    #[test]
    fn exact_tested_version_is_kept_and_others_skipped() {
        let out = rewrite("npx", &s(&["@playwright/mcp@0.0.88"]), &[], &ep());
        assert_eq!(
            out,
            Outcome::Rewritten {
                command: "npx".into(),
                args: expect_args(&[])
            }
        );
        assert_eq!(
            rewrite("npx", &s(&["@playwright/mcp@0.0.70"]), &[], &ep()),
            Outcome::Skipped(SkipReason::UnsupportedVersion("0.0.70".into()))
        );
    }

    #[test]
    fn the_token_header_is_one_argv_element() {
        let Outcome::Rewritten { args, .. } = rewrite("npx", &s(&["@playwright/mcp"]), &[], &ep())
        else {
            panic!()
        };
        assert_eq!(args.last().unwrap(), "--cdp-header=X-Devdy-Browser: TOKEN");
        assert!(!args
            .iter()
            .any(|a| a.contains("127.0.0.1") && a.contains("TOKEN")));
    }

    #[test]
    fn every_non_allowlisted_arg_skips() {
        for flag in [
            "--config",
            "--cdp-endpoint",
            "--cdp-header",
            "--extension",
            "--endpoint",
            "--user-data-dir",
            "--isolated",
            "--storage-state",
            "--browser",
            "--executable-path",
            "--headless",
            "--device",
            "--mobile",
            "--proxy-server",
            "--viewport-size",
            "--user-agent",
            "--init-script",
            "--grant-permissions",
            "--block-service-workers",
            "--allowed-origins",
            "--blocked-origins",
            "--save-trace",
            "--port",
            "--idle-timeout",
            "--whatever",
        ] {
            let out = rewrite(
                "npx",
                &s(&["@playwright/mcp@latest", flag, "x"]),
                &[],
                &ep(),
            );
            assert_eq!(
                out,
                Outcome::Skipped(SkipReason::UnsupportedArg(flag.into())),
                "{flag}"
            );
            let eq = format!("{flag}=x");
            let out = rewrite("npx", &s(&["@playwright/mcp@latest", &eq]), &[], &ep());
            assert_eq!(
                out,
                Outcome::Skipped(SkipReason::UnsupportedArg(flag.into())),
                "{eq}"
            );
        }
        // A stray positional.
        assert_eq!(
            rewrite(
                "npx",
                &s(&["@playwright/mcp", "--no-webmcp=1", "foo"]),
                &[],
                &ep()
            ),
            Outcome::Skipped(SkipReason::UnsupportedArg("(positional)".into()))
        );
    }

    #[test]
    fn every_allowlisted_flag_passes() {
        for flag in ALLOWED_FLAGS {
            let out = rewrite("npx", &s(&["@playwright/mcp", flag, "v"]), &[], &ep());
            assert!(matches!(out, Outcome::Rewritten { .. }), "{flag}");
        }
    }

    #[test]
    fn playwright_env_names_skip_including_secret_ones() {
        let env = s(&["FOO", "PLAYWRIGHT_MCP_CDP_ENDPOINT"]);
        assert_eq!(
            rewrite("npx", &s(&["@playwright/mcp"]), &env, &ep()),
            Outcome::Skipped(SkipReason::PlaywrightEnv(
                "PLAYWRIGHT_MCP_CDP_ENDPOINT".into()
            ))
        );
        assert!(matches!(
            rewrite("npx", &s(&["@playwright/mcp"]), &s(&["DEBUG"]), &ep()),
            Outcome::Rewritten { .. }
        ));
    }

    #[test]
    fn rewrite_is_idempotent() {
        let Outcome::Rewritten { command, args } = rewrite(
            "npx",
            &s(&["@playwright/mcp@latest", "--caps", "vision"]),
            &[],
            &ep(),
        ) else {
            panic!()
        };
        let again = rewrite(&command, &args, &[], &ep());
        assert_eq!(again, Outcome::Rewritten { command, args });
    }

    #[test]
    fn non_playwright_servers_are_untouched() {
        assert_eq!(
            rewrite("npx", &s(&["-y", "slack-mcp-server"]), &[], &ep()),
            Outcome::NotPlaywright
        );
        assert_eq!(evaluate("uvx", &[], &[]), Evaluation::NotPlaywright);
    }

    #[test]
    fn skip_messages_never_carry_values() {
        let r = SkipReason::UnsupportedArg("--config".into());
        assert_eq!(r.message(), "unsupported argument --config");
        assert!(SkipReason::NotInstalled.message().contains("installed"));
    }
}
