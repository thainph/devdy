//! Pure policy engine for the credential broker (GĐ2, AC1/AC5).
//!
//! This module is deliberately **I/O-free**: no `Db`, no socket, no tokio.
//! `evaluate_policy` is a synchronous pure function so it can be unit-tested
//! without any runtime, which is the core requirement of AC5.
//!
//! Decision priority (see plan §4.2):
//!   1. Denylist  -> Deny   (credential-printing / auth-mutating commands)
//!   2. Read allowlist -> Allow (safe read-only subcommands)
//!   3. Ask list  -> Ask    (write ops + api/graphql backdoors)
//!   4. Default   -> Ask    (any unknown / unlisted subcommand; NEVER silent-Allow)

/// Outcome of policy evaluation for a single `gh`/`glab`/`git` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    Deny { reason: String },
    Ask { reason: String },
}

/// Split argv into positional tokens (dropping leading-dash flags) plus a flag
/// set for lookups like `--show-token`.
///
/// Positionals (subcommand/group/action) are lowercased so denylist/allowlist
/// matching is case-insensitive: `gh AUTH TOKEN` must resolve to the same Deny
/// as `gh auth token`. Flags are kept verbatim to preserve exact-flag semantics
/// such as `--show-token`.
fn split_argv(argv: &[String]) -> (Vec<String>, Vec<&str>) {
    let mut positionals = Vec::new();
    let mut flags = Vec::new();
    for a in argv {
        if a.starts_with('-') {
            flags.push(a.as_str());
        } else {
            positionals.push(a.to_ascii_lowercase());
        }
    }
    (positionals, flags)
}

fn deny(reason: &str) -> PolicyDecision {
    PolicyDecision::Deny {
        reason: reason.to_string(),
    }
}

fn ask(reason: &str) -> PolicyDecision {
    PolicyDecision::Ask {
        reason: reason.to_string(),
    }
}

/// Evaluate the broker policy for a tool + argv. Pure, synchronous, no I/O.
///
/// `tool` is one of `gh`, `glab`, `git`, `aws`, `terraform`, `az`, `wrangler`
/// (also accepts provider aliases for defensiveness). `argv` is the argument
/// vector AFTER the tool name.
pub fn evaluate_policy(tool: &str, argv: &[String]) -> PolicyDecision {
    match tool {
        "wrangler" => evaluate_wrangler(argv),
        "git" => evaluate_git(argv),
        "gh" | "github" => evaluate_gh_like(argv, false),
        "glab" | "gitlab" => evaluate_gh_like(argv, true),
        "aws" => evaluate_aws(argv),
        "terraform" => evaluate_terraform(argv),
        "az" => evaluate_az(argv),
        _ => ask("unknown tool — needs confirmation"),
    }
}

/// git: subcommand is the first positional token.
fn evaluate_git(argv: &[String]) -> PolicyDecision {
    let (pos, _flags) = split_argv(argv);
    let sub = match pos.first() {
        Some(s) => s.as_str(),
        None => return ask("empty git command — needs confirmation"),
    };
    match sub {
        // Read-only / safe transport.
        "fetch" | "pull" | "clone" | "status" | "log" | "diff" => PolicyDecision::Allow,
        // Credential helper protocol (`git credential get/store/erase`). Allowed at
        // the policy layer so the helper is never gated by a modal mid-`git fetch`;
        // the REAL security gate is the host allowlist in `token::resolve_git`.
        "credential" => PolicyDecision::Allow,
        // Write transport — needs confirmation.
        "push" => ask("git push writes to remote — needs confirmation"),
        _ => ask("unknown or unlisted git subcommand — needs confirmation"),
    }
}

/// gh / glab share the same (group, action) shape. `is_glab` only tweaks a few
/// group aliases (`mr` vs `pr`, `project` vs `repo`).
fn evaluate_gh_like(argv: &[String], is_glab: bool) -> PolicyDecision {
    let (pos, flags) = split_argv(argv);
    let group = match pos.first() {
        Some(g) => g.as_str(),
        None => return ask("empty command — needs confirmation"),
    };
    let action = pos.get(1).map(|s| s.as_str());
    let has_show_token = flags.iter().any(|f| *f == "--show-token");

    // ---- 1. DENYLIST / SENSITIVE (highest priority) ----
    // The run's login is Devdy-managed: mutating it can't work (the config dir
    // is a sandbox) → Deny. Credential-printing and secret / key management are
    // legitimate but sensitive → Ask, checked before the read allowlist so no
    // shape can slip through as a read.
    if group == "auth" {
        match action {
            Some("setup-git") => return deny("`auth setup-git` writes a global credential helper"),
            Some("login") => return deny("`auth login` — the account login is managed by Devdy"),
            Some("logout") => return deny("`auth logout` — the account login is managed by Devdy"),
            Some("token") => {
                return ask("`auth token` prints the account token into the session — needs confirmation")
            }
            Some("status") if has_show_token => {
                return ask("`auth status --show-token` prints the account token into the session — needs confirmation")
            }
            // Bare `auth status` (and any other auth action) is sensitive: fall
            // through to default Ask (NOT allowed as a read).
            _ => return ask("auth subcommand is sensitive — needs confirmation"),
        }
    }
    // `secret` and `ssh-key` groups (gh). For glab, `variable` and `ssh-key`
    // are the credential-adjacent equivalents (plan §4.3).
    if group == "secret" || group == "ssh-key" {
        return ask("secret/ssh-key management — needs confirmation");
    }
    if is_glab && group == "variable" {
        return ask("CI/CD variable management — needs confirmation");
    }

    // ---- 2. READ ALLOWLIST ----
    // `pr diff` / `mr diff` are pure reads (they only print the patch) and are
    // the main thing an in-session agent needs when the user pastes a PR link,
    // so they belong here rather than falling through to the default Ask.
    // `pr view --comments` needs no extra entry: flags don't affect the match.
    let is_read = if is_glab {
        matches!(
            (group, action),
            ("mr", Some("list"))
                | ("mr", Some("view"))
                | ("mr", Some("diff"))
                | ("issue", Some("list"))
                | ("issue", Some("view"))
                | ("repo", Some("view"))
                | ("project", Some("view"))
                | ("ci", Some("list"))
                | ("ci", Some("view"))
                | ("ci", Some("status"))
        )
    } else {
        matches!(
            (group, action),
            ("pr", Some("list"))
                | ("pr", Some("view"))
                | ("pr", Some("diff"))
                | ("pr", Some("status"))
                | ("pr", Some("checks"))
                | ("issue", Some("list"))
                | ("issue", Some("view"))
                | ("repo", Some("view"))
                | ("run", Some("list"))
                | ("run", Some("view"))
                | ("ci", Some("list"))
                | ("ci", Some("view"))
        )
    };
    if is_read {
        return PolicyDecision::Allow;
    }

    // ---- 3. ASK LIST (write ops + api/graphql backdoors) ----
    // api / graphql are universal backdoors → always Ask.
    if group == "api" || group == "graphql" {
        return ask("api/graphql is an unrestricted backdoor — needs confirmation");
    }
    let write_group = if is_glab {
        matches!(group, "mr" | "issue" | "release" | "repo" | "project")
    } else {
        matches!(group, "pr" | "issue" | "release" | "repo")
    };
    if write_group {
        if let Some(act) = action {
            let is_write_action = matches!(
                act,
                "create"
                    | "merge"
                    | "close"
                    | "delete"
                    | "edit"
                    | "ready"
                    | "review"
                    | "upload"
                    | "clone"
                    | "fork"
                    | "archive"
            );
            if is_write_action {
                return ask("write operation — needs confirmation");
            }
        }
    }

    // ---- 4. DEFAULT: fail-closed Ask ----
    ask("unknown or unlisted subcommand — needs confirmation")
}

/// AWS CLI policy. Shape is usually `aws <service> <operation> ...`, except
/// global commands such as `configure`. The policy is intentionally
/// conservative: credential/auth mutation denies, obvious reads allow, writes
/// ask, unknowns ask.
fn evaluate_aws(argv: &[String]) -> PolicyDecision {
    let (pos, _flags) = split_argv(argv);
    let service = match pos.first() {
        Some(s) => s.as_str(),
        None => return ask("empty aws command — needs confirmation"),
    };
    let op = pos.get(1).map(|s| s.as_str()).unwrap_or("");

    if service == "configure" {
        return match op {
            // Reads of the (sandboxed) config / the injected credentials.
            "list" | "get" | "list-profiles" => {
                ask("`aws configure` read may show credential details — needs confirmation")
            }
            "export-credentials" => {
                ask("`aws configure export-credentials` prints the account credentials into the session — needs confirmation")
            }
            _ => deny("`aws configure` — the AWS config is managed by Devdy for this run"),
        };
    }
    if service == "iam"
        && matches!(
            op,
            "create-access-key"
                | "delete-access-key"
                | "update-access-key"
                | "create-login-profile"
                | "update-login-profile"
                | "delete-login-profile"
                | "create-user"
                | "delete-user"
        )
    {
        return ask("AWS IAM credential/user management — needs confirmation");
    }
    if service == "sts" && matches!(op, "get-session-token" | "assume-role") {
        return ask("AWS STS mints credentials into the session — needs confirmation");
    }

    if service == "sts" && op == "get-caller-identity" {
        return PolicyDecision::Allow;
    }
    if service == "credential" && op == "get" {
        return PolicyDecision::Allow;
    }
    if op.starts_with("describe-")
        || op.starts_with("list-")
        || op.starts_with("get-")
        || op.starts_with("lookup-")
    {
        return PolicyDecision::Allow;
    }

    if service == "s3" {
        return match op {
            "ls" => PolicyDecision::Allow,
            "cp" | "sync" | "rm" | "mv" | "mb" | "rb" => {
                ask("aws s3 write operation — needs confirmation")
            }
            _ => ask("unknown or unlisted aws s3 command — needs confirmation"),
        };
    }

    let write_prefixes = [
        "create-",
        "update-",
        "delete-",
        "put-",
        "run-",
        "start-",
        "stop-",
        "terminate-",
        "reboot-",
        "attach-",
        "detach-",
        "authorize-",
        "revoke-",
        "modify-",
        "enable-",
        "disable-",
        "register-",
        "deregister-",
        "deploy",
        "publish",
    ];
    if write_prefixes.iter().any(|prefix| op.starts_with(prefix)) {
        return ask("AWS write operation — needs confirmation");
    }

    ask("unknown or unlisted aws command — needs confirmation")
}

/// Terraform policy. Shape is `terraform [global flags] <command> [sub] ...`;
/// global flags such as `-chdir=...` are dropped by `split_argv`. Anything that
/// can change real infrastructure or remote state asks; read/plan commands
/// allow so an agent can iterate on `plan` without a modal per call.
fn evaluate_terraform(argv: &[String]) -> PolicyDecision {
    let (pos, flags) = split_argv(argv);
    let command = match pos.first() {
        Some(c) => c.as_str(),
        // Bare `terraform` / `terraform -help` / `terraform -version`.
        None => return PolicyDecision::Allow,
    };
    let sub = pos.get(1).map(|s| s.as_str()).unwrap_or("");

    match command {
        // `init -migrate-state` / `-force-copy` rewrite the remote state backend.
        "init" => {
            if flags
                .iter()
                .any(|f| f.starts_with("-migrate-state") || f.starts_with("-force-copy"))
            {
                ask("terraform init state migration rewrites remote state — needs confirmation")
            } else {
                PolicyDecision::Allow
            }
        }
        // `output -json/-raw` and `show -json` print sensitive values in clear
        // (the human format redacts them as `<sensitive>`).
        "output"
            if flags
                .iter()
                .any(|f| tf_flag_is(f, "json") || tf_flag_is(f, "raw")) =>
        {
            ask("terraform output -json/-raw prints sensitive values — needs confirmation")
        }
        "show" if flags.iter().any(|f| tf_flag_is(f, "json")) => {
            ask("terraform show -json prints sensitive values — needs confirmation")
        }
        // `test` run blocks default to `command = apply` (real resources).
        "test" => ask("terraform test may apply real infrastructure — needs confirmation"),
        "plan" | "validate" | "fmt" | "show" | "output" | "providers" | "version" | "graph"
        | "get" | "modules" | "metadata" => PolicyDecision::Allow,
        "state" => match sub {
            "list" | "show" => PolicyDecision::Allow,
            // `state pull` dumps the raw state, secrets included.
            "pull" => {
                ask("terraform state pull prints the raw state (secrets) — needs confirmation")
            }
            _ => ask("terraform state mutation — needs confirmation"),
        },
        "workspace" => match sub {
            "list" | "show" | "select" => PolicyDecision::Allow,
            _ => ask("terraform workspace change — needs confirmation"),
        },
        "apply" | "destroy" | "import" | "refresh" | "taint" | "untaint" | "force-unlock" => {
            ask("terraform operation changes infrastructure or state — needs confirmation")
        }
        _ => ask("unknown or unlisted terraform command — needs confirmation"),
    }
}

/// Escalate an `Allow` for a config-evaluating terraform command (`plan`,
/// `validate`, `console`) to `Ask` when the shim found code in the config that
/// runs outside Terraform (`data "external"`, `local-exec`, `data "http"`): it
/// would execute with the linked cloud credentials. Pure; `hits` are short
/// `file:kind` labels from the shim, used only in the reason.
pub fn escalate_terraform_external_code(
    decision: PolicyDecision,
    argv: &[String],
    external_code: bool,
    hits: &[String],
) -> PolicyDecision {
    if !external_code || decision != PolicyDecision::Allow {
        return decision;
    }
    let (pos, _flags) = split_argv(argv);
    if !matches!(
        pos.first().map(String::as_str),
        Some("plan" | "validate" | "console")
    ) {
        return decision;
    }
    let detail: Vec<String> = hits
        .iter()
        .take(5)
        .map(|h| {
            // `file:kind` → `kind in file`; keep labels short and printable.
            let h: String = h.chars().filter(|c| !c.is_control()).take(120).collect();
            match h.rsplit_once(':') {
                Some((file, kind)) if !file.is_empty() => format!("{kind} in {file}"),
                _ => h,
            }
        })
        .collect();
    let detail = if detail.is_empty() {
        String::new()
    } else {
        format!(" ({})", detail.join(", "))
    };
    ask(&format!(
        "terraform config runs external code{detail} with the linked cloud credentials — needs confirmation"
    ))
}

/// `-backend-config` keys that point terraform at the user's local AWS config
/// or carry static credentials. A `-backend-config` (k=v or file) naming one of
/// them makes any evaluating terraform command ask (plan §3.5 / §4.4).
pub const TF_AWS_LOCAL_CONFIG_KEYS: [&str; 6] = [
    "shared_config_files",
    "shared_credentials_files",
    "shared_credentials_file",
    "access_key",
    "secret_key",
    "token",
];

/// The `k` of every `init -backend-config[=| ]k=v` whose key is one of
/// [`TF_AWS_LOCAL_CONFIG_KEYS`], as `backend-config:<k>` labels. Parsed here
/// independently of the shim (an old or bypassed shim still escalates), and
/// without [`split_argv`] so a split `-backend-config k=v` token is seen. Pure.
pub fn terraform_backend_config_kv_hits(argv: &[String]) -> Vec<String> {
    // Global options (`-chdir=…`) come before the subcommand.
    let Some(cmd_at) = argv.iter().position(|a| !a.starts_with('-')) else {
        return Vec::new();
    };
    if !argv[cmd_at].eq_ignore_ascii_case("init") {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let mut i = cmd_at + 1;
    while i < argv.len() {
        let a = argv[i].as_str();
        let value = if a == "-backend-config" || a == "--backend-config" {
            i += 1;
            argv.get(i).map(String::as_str)
        } else {
            a.strip_prefix("-backend-config=")
                .or_else(|| a.strip_prefix("--backend-config="))
        };
        if let Some((key, _)) = value.and_then(|v| v.split_once('=')) {
            let ident = key
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if ident && TF_AWS_LOCAL_CONFIG_KEYS.contains(&key) {
                let label = format!("backend-config:{key}");
                if !hits.contains(&label) {
                    hits.push(label);
                }
            }
        }
        i += 1;
    }
    hits
}

/// Escalate an `Allow` for a terraform command to `Ask` when its config can
/// read the user's local AWS config / static credentials instead of the
/// Devdy-provided ones: the shim found `shared_*_file(s)` in the `.tf` files or
/// any hit in a `-backend-config` (`shim_flag`, labels in `hits`), or the argv
/// itself carries such a `-backend-config k=v`. `fmt` / `version` / bare
/// `-help` never touch credentials and stay as they are. This guards against
/// mistakes; it is not a boundary (plan §8). Pure.
pub fn escalate_terraform_aws_local_config(
    decision: PolicyDecision,
    argv: &[String],
    shim_flag: bool,
    hits: &[String],
) -> PolicyDecision {
    if decision != PolicyDecision::Allow {
        return decision;
    }
    let (pos, _flags) = split_argv(argv);
    match pos.first().map(String::as_str) {
        None | Some("fmt" | "version") => return decision,
        Some(_) => {}
    }
    let argv_hits = terraform_backend_config_kv_hits(argv);
    if !shim_flag && argv_hits.is_empty() {
        return decision;
    }
    let mut detail: Vec<String> = Vec::new();
    for h in hits.iter().chain(argv_hits.iter()) {
        let h: String = h.chars().filter(|c| !c.is_control()).take(120).collect();
        if !h.is_empty() && !detail.contains(&h) && detail.len() < 5 {
            detail.push(h);
        }
    }
    let detail = if detail.is_empty() {
        String::new()
    } else {
        format!(" ({})", detail.join(", "))
    };
    ask(&format!(
        "terraform config/backend-config points at local AWS config or static credentials{detail} — needs confirmation"
    ))
}

/// Deny a gh / glab call whose posted text (titles, bodies, `api` fields, body
/// files, stdin) carries AI signatures — the shim scans it (`ai-trace.mjs`) and
/// sends one label per hit, or a "cannot read" label when it could not check a
/// file (fail-closed). Pure; an already-denied call keeps its own reason.
pub fn deny_ai_traces(decision: PolicyDecision, hits: &[String]) -> PolicyDecision {
    if hits.is_empty() || matches!(decision, PolicyDecision::Deny { .. }) {
        return decision;
    }
    let detail: Vec<String> = hits
        .iter()
        .take(5)
        .map(|h| h.chars().filter(|c| !c.is_control()).take(160).collect())
        .collect();
    let more = if hits.len() > 5 {
        format!(" (+{} more)", hits.len() - 5)
    } else {
        String::new()
    };
    deny(&format!(
        "blocked: the text to post carries AI traces — {}{more}. Remove those lines (no AI co-author trailers, \"Generated with …\" footers or AI tool links) and run the command again",
        detail.join("; ")
    ))
}

/// `-name`, `--name`, or `-name=...` (terraform accepts single or double dash).
fn tf_flag_is(flag: &str, name: &str) -> bool {
    let f = flag.trim_start_matches('-');
    f == name || f.starts_with(&format!("{name}="))
}

/// az global flags that take a value (`--output json`).
const AZ_GLOBAL_VALUE_FLAGS: &[&str] = &["--output", "-o", "--query", "--subscription"];
/// az global flags without a value.
const AZ_GLOBAL_BOOL_FLAGS: &[&str] =
    &["--debug", "--verbose", "--only-show-errors", "--help", "-h"];

/// Extract the az command path: positionals from the start of argv, skipping
/// global flags (and the VALUE of value-taking ones, incl. `--flag=value`), up
/// to the first command-specific flag. Flag values after the command therefore
/// never count as commands. Returns `(path, interleaved)` where `interleaved`
/// means a positional followed a global flag (e.g. `az -o json account show`).
fn az_command_path(argv: &[String]) -> (Vec<String>, bool) {
    let mut path = Vec::new();
    let mut seen_global = false;
    let mut interleaved = false;
    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        if a.starts_with('-') {
            let name = a.split('=').next().unwrap_or(a);
            if AZ_GLOBAL_VALUE_FLAGS.contains(&name) {
                seen_global = true;
                // `--flag value` consumes the next token; `--flag=value` does not.
                i += if a.contains('=') { 1 } else { 2 };
                continue;
            }
            if AZ_GLOBAL_BOOL_FLAGS.contains(&name) {
                seen_global = true;
                i += 1;
                continue;
            }
            // First command-specific flag ends the command path.
            break;
        }
        if seen_global {
            interleaved = true;
        }
        path.push(a.to_ascii_lowercase());
        i += 1;
    }
    (path, interleaved)
}

/// The `--subscription` value of an az invocation (`--subscription X` or
/// `--subscription=X`), if any. Used by the broker to compare against the
/// linked account's subscription.
pub fn az_subscription_arg(argv: &[String]) -> Option<String> {
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if a == "--subscription" {
            return it.next().cloned();
        }
        if let Some(v) = a.strip_prefix("--subscription=") {
            return Some(v.to_string());
        }
    }
    None
}

/// Azure CLI policy. Shape is `az <group> [subgroup...] <command> --flag value`.
/// The command path is ONLY the leading positionals before the first
/// `-`-prefixed token, so a flag value (`--resource-group show`) can never be
/// mistaken for a command. Credential/session mutation denies, secret-revealing
/// reads ask, plain reads allow, everything else asks (never silent-allow).
fn evaluate_az(argv: &[String]) -> PolicyDecision {
    let (path, interleaved) = az_command_path(argv);
    let p: Vec<&str> = path.iter().map(String::as_str).collect();

    // ---- 1. DENYLIST (Devdy-managed session) + sensitive Asks ----
    // Checked first so no flag placement can soften a Deny into an Ask/Allow.
    match p.as_slice() {
        ["login", ..] | ["logout", ..] => {
            return deny("`az login`/`az logout` — the Azure session is managed by Devdy")
        }
        ["account", "set", ..] | ["account", "clear", ..] => {
            return deny("the Azure default subscription is managed by Devdy for this project")
        }
        // Sensitive but legitimate: Ask, still ahead of every Allow path.
        ["account", "get-access-token", ..] => {
            return ask("`az account get-access-token` prints an access token into the session — needs confirmation")
        }
        ["ad", "sp", "credential", "reset", ..] | ["ad", "app", "credential", "reset", ..] => {
            return ask("Azure AD credential reset mints a secret — needs confirmation")
        }
        ["ad", "sp", "create-for-rbac", ..] => {
            return ask("`az ad sp create-for-rbac` mints a service principal secret — needs confirmation")
        }
        ["keyvault", "secret", "show", ..] | ["keyvault", "secret", "download", ..] => {
            return ask("reading a Key Vault secret value — needs confirmation")
        }
        _ => {}
    }

    // Help never executes the command.
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        return PolicyDecision::Allow;
    }
    if p.is_empty() {
        // Bare `az` / `az --version`; any other leading flag is not a valid az
        // invocation — do not guess.
        return if argv.is_empty() || argv.iter().all(|a| a == "--version") {
            PolicyDecision::Allow
        } else {
            ask("unrecognized az invocation — needs confirmation")
        };
    }
    // Global flags in front of / between command words: az itself rejects most
    // of these shapes, and the trailing word could be a disguised verb
    // (`az vm delete -o json list`), so never auto-allow them.
    if interleaved {
        return ask("az global flags before the command — needs confirmation");
    }

    // ---- 2. ASK: unrestricted backdoor / secret-revealing reads ----
    if p[0] == "rest" {
        return ask("`az rest` is an unrestricted backdoor — needs confirmation");
    }
    let command = *p.last().unwrap_or(&"");
    // Key Vault key/certificate metadata and secret NAMES carry no secret value.
    let keyvault_meta = p[0] == "keyvault"
        && matches!(p.get(1).copied(), Some("key" | "certificate" | "secret"))
        && p.len() == 3
        && matches!(command, "list" | "show" | "list-versions" | "list-deleted");
    if !keyvault_meta {
        const SECRET_WORDS: &[&str] = &[
            "key",
            "secret",
            "credential",
            "password",
            "token",
            "connection",
            "sas",
            "policy",
        ];
        let secret_path = p.iter().any(|seg| {
            // The `keyvault` group name itself is not a secret read.
            *seg != "keyvault" && SECRET_WORDS.iter().any(|w| seg.contains(w))
        });
        let secret_command = matches!(command, "list-publishing-profiles" | "get-credentials")
            || p.contains(&"appsettings")
            || p.contains(&"kubeconfig");
        // Application Insights `component show` includes the connection string.
        let app_insights = p.contains(&"app-insights") && command == "show";
        if secret_path || secret_command || app_insights {
            return ask("command may reveal a secret (keys/credentials) — needs confirmation");
        }
    }

    // ---- 3. READ ALLOWLIST ----
    if matches!(
        p.as_slice(),
        ["version"] | ["account", "show"] | ["account", "list"]
    ) {
        return PolicyDecision::Allow;
    }
    if p.len() >= 2
        && (matches!(command, "list" | "show" | "exists" | "version" | "query")
            || command.starts_with("list-")
            || command.starts_with("show-"))
    {
        return PolicyDecision::Allow;
    }

    // ---- 4. DEFAULT: writes (create/update/delete/set/start/deploy/...) and
    // anything unknown ask.
    ask("Azure write or unlisted az command — needs confirmation")
}

// ===================================================================
// wrangler (Cloudflare) — plan `cloudflare-integration-plan.md` §4.7,
// canonical command table `cloudflare-s0/source.md` §4.4 (wrangler 4.177.0).
// ===================================================================

/// Whether an allowed / approved wrangler command needs a Cloudflare token.
/// Computed from the same command table as [`evaluate_wrangler`], before any
/// approval, and never changed by it. `None` keeps the sentinel token (no
/// account is resolved); a Deny is always `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialNeed {
    None,
    Required,
}

/// The wrangler config the command selects (`--config/-c`, `--cwd`,
/// `--env/-e`), first occurrence of each; the shim reads `account_id` from it.
#[allow(dead_code)] // called by the broker once Cloudflare is wired (plan §4.7)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WranglerConfigSel {
    pub config: Option<String>,
    pub cwd: Option<String>,
    pub env: Option<String>,
}

/// What a command does once it talks to Cloudflare (needs the token).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CfTier {
    /// Metadata / list — Allow with the token.
    Metadata,
    /// Reads application data, logs or keys into the session — Ask.
    Sensitive,
    /// Changes Cloudflare resources — Ask.
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WClass {
    /// Login / credential commands and commands that print a secret.
    Deny(&'static str),
    /// Help, version, docs, completion, telemetry — Allow, no token.
    Meta,
    /// Purely local — Allow, no token.
    Local,
    /// Opens a local service to the Internet or runs external code — Ask, no token.
    Open,
    /// Always talks to Cloudflare.
    Cf(CfTier),
    /// Local by default (v4); `--remote` / `--local=false` / `--no-local` → the tier.
    LocalDefault(CfTier),
    /// Remote by default; `--local` / `--remote=false` → Local.
    RemoteDefault(CfTier),
    /// `dev`: no flag / `--local` → Allow no token (fails closed if the config
    /// needs remote bindings); `--remote` → Ask + token; `--tunnel` → Ask, no token.
    Dev,
    /// `deploy`: `--dry-run` → Local, otherwise Write.
    Deploy,
    /// `init`: Open; `--from-dash` → Ask + token.
    Init,
    /// `containers build`: Open; `--push` → Ask + token.
    ContainersBuild,
}

const DENY_LOGIN: &str =
    "`wrangler login`/`logout`/`auth` — the Cloudflare login is managed by Devdy";
const DENY_PRINTS_SECRET: &str =
    "this wrangler command prints a secret (token, password or key) into the session — blocked";
const DENY_PREVIEW_SECRETS: &str =
    "`wrangler preview secret list` may print secret values (not yet verified as masked) — blocked";

/// THE wrangler command table: the single source for both the decision and
/// the credential need. Each entry is a space-separated command path where a
/// word may list alternatives with `|`; the longest matching prefix of the
/// command's positional words wins, extra words are the command's arguments.
/// Unmatched → Ask + token.
const WRANGLER_COMMANDS: &[(&str, WClass)] = {
    use CfTier::{Metadata as M, Sensitive as S, Write as W};
    use WClass::*;
    &[
        // ---- Credential / prints a secret → Deny (plan §4.7 step 2, invariant 9) ----
        ("login", Deny(DENY_LOGIN)),
        ("logout", Deny(DENY_LOGIN)),
        ("auth", Deny(DENY_LOGIN)),
        ("containers|cloudchamber registries credentials", Deny(DENY_PRINTS_SECRET)),
        ("artifacts repos issue-token", Deny(DENY_PRINTS_SECRET)),
        ("turnstile widget create|get", Deny(DENY_PRINTS_SECRET)),
        ("preview secret list", Deny(DENY_PREVIEW_SECRETS)),
        // ---- Meta ----
        ("docs", Meta),
        ("complete", Meta),
        ("telemetry status|enable|disable", Meta),
        ("metrics", Meta),
        // ---- Local ----
        ("types", Local),
        ("build", Local),
        ("check startup", Local),
        ("pages dev", Local),
        ("pages functions build|build-env|optimize-routes", Local),
        ("d1 migrations create", Local),
        ("d1 execute|export", LocalDefault(S)),
        ("d1 migrations list", LocalDefault(M)),
        ("d1 migrations apply", LocalDefault(W)),
        ("kv key", LocalDefault(W)),
        ("kv key list", LocalDefault(M)),
        ("kv key get", LocalDefault(S)),
        ("kv key put|delete", LocalDefault(W)),
        ("kv bulk", LocalDefault(W)),
        ("kv bulk get", LocalDefault(S)),
        ("kv bulk put|delete", LocalDefault(W)),
        ("r2 object", LocalDefault(W)),
        ("r2 object get", LocalDefault(S)),
        ("r2 object put|delete", LocalDefault(W)),
        ("secrets-store store|secret", LocalDefault(W)),
        ("secrets-store store list", LocalDefault(M)),
        ("secrets-store store create|delete", LocalDefault(W)),
        ("secrets-store secret list|get", LocalDefault(M)),
        ("secrets-store secret create|update|delete|duplicate", LocalDefault(W)),
        ("workflows", RemoteDefault(W)),
        ("workflows list|describe", RemoteDefault(M)),
        ("workflows delete|trigger", RemoteDefault(W)),
        ("workflows instances list", RemoteDefault(M)),
        ("workflows instances describe", RemoteDefault(S)),
        (
            "workflows instances send-event|terminate|terminate-all|restart|pause|resume|delete",
            RemoteDefault(W),
        ),
        ("flagship flags", RemoteDefault(W)),
        ("flagship flags list|ls|get|inspect|changelog|history", RemoteDefault(M)),
        ("flagship flags evaluate|eval", RemoteDefault(S)),
        (
            "flagship flags create|update|set|split|rollout|enable|disable|delete|rm|pull",
            RemoteDefault(W),
        ),
        ("flagship flags rules update|delete|reorder", RemoteDefault(W)),
        ("dev", Dev),
        ("deploy", Deploy),
        // ---- Opens to the Internet / runs external code ----
        ("tunnel quick-start", Open),
        ("init", Init),
        ("setup", Open),
        ("containers build", ContainersBuild),
        // ---- Metadata / list (Allow + token) ----
        ("whoami", Cf(M)),
        ("deployments list|status|view", Cf(M)),
        ("versions list|view", Cf(M)),
        ("secret list", Cf(M)),
        ("versions secret list", Cf(M)),
        ("pages secret list", Cf(M)),
        ("preview base-config secret list", Cf(M)),
        ("kv namespace list", Cf(M)),
        ("d1 list|info|insights", Cf(M)),
        ("d1 time-travel info", Cf(M)),
        ("r2 bucket list|info", Cf(M)),
        ("r2 bucket cors|lifecycle|lock|domain|notification list", Cf(M)),
        ("r2 bucket domain|dev-url|sippy|notification|local-uploads|catalog get", Cf(M)),
        ("queues list|info", Cf(M)),
        ("queues consumer list", Cf(M)),
        ("queues consumer http|worker list", Cf(M)),
        ("queues subscription list|get", Cf(M)),
        ("pages project list", Cf(M)),
        ("pages deployment list", Cf(M)),
        ("pages download config", Cf(M)),
        ("dispatch-namespace list|get", Cf(M)),
        ("hyperdrive list", Cf(M)),
        ("vectorize list|get|info|list-metadata-index", Cf(M)),
        ("ai models list|schema", Cf(M)),
        ("ai finetune list", Cf(M)),
        ("ai-search list|get|stats", Cf(M)),
        ("ai-search namespace list|get", Cf(M)),
        ("ai-search jobs list|get", Cf(M)),
        ("containers list|info|instances", Cf(M)),
        ("containers images|registries list", Cf(M)),
        ("cloudchamber list", Cf(M)),
        ("cloudchamber images|registries|ssh list", Cf(M)),
        ("mtls-certificate list", Cf(M)),
        ("cert list", Cf(M)),
        ("tunnel list|info", Cf(M)),
        ("turnstile widget list", Cf(M)),
        ("email routing list|settings", Cf(M)),
        ("email routing dns get", Cf(M)),
        ("email routing rules|addresses list|get", Cf(M)),
        ("email sending list|settings", Cf(M)),
        ("email sending dns get", Cf(M)),
        ("agent-memory namespace list|get", Cf(M)),
        ("artifacts namespaces|repos list|get", Cf(M)),
        // `pipelines` is an alias of `basin`; `pipelines <x>` is also accepted
        // for `basin pipelines <x>` (source.md lists both spellings).
        ("basin|pipelines catalog get", Cf(M)),
        ("basin|pipelines pipelines list|get", Cf(M)),
        ("basin|pipelines pipelines streams|sinks list|get", Cf(M)),
        ("pipelines list|get", Cf(M)),
        ("pipelines streams|sinks list|get", Cf(M)),
        ("k2 streams list|get", Cf(M)),
        ("flagship apps list|ls|get", Cf(M)),
        ("vpc service list|get", Cf(M)),
        ("browser list", Cf(M)),
        ("hello-world get", Cf(M)),
        // ---- Reads sensitive data (Ask + token) ----
        ("tail", Cf(S)),
        ("pages deployment tail", Cf(S)),
        ("r2 sql query", Cf(S)),
        ("basin|pipelines sql query", Cf(S)),
        ("vectorize query|get-vectors|list-vectors", Cf(S)),
        ("hyperdrive get", Cf(S)),
        ("ai-search search", Cf(S)),
        ("ai-search jobs logs", Cf(S)),
        ("browser view", Cf(S)),
        ("containers ssh", Cf(S)),
        ("cloudchamber ssh|curl", Cf(S)),
        // ---- Writes / prod (Ask + token) ----
        ("versions upload|deploy", Cf(W)),
        ("rollback", Cf(W)),
        ("delete", Cf(W)),
        ("triggers deploy", Cf(W)),
        ("preview", Cf(W)),
        ("secret put|delete|bulk", Cf(W)),
        ("versions secret put|bulk|delete", Cf(W)),
        ("pages deploy|publish", Cf(W)),
        ("pages deployment create|delete", Cf(W)),
        ("pages project create|delete|upload|validate", Cf(W)),
        ("pages secret put|bulk|delete", Cf(W)),
        ("kv namespace create|delete|rename", Cf(W)),
        ("d1 create|delete", Cf(W)),
        ("d1 time-travel restore", Cf(W)),
        ("r2 bulk put", Cf(W)),
        ("r2 bucket", Cf(W)),
        ("queues create|update|delete|purge|pause-delivery|resume-delivery", Cf(W)),
        ("queues consumer add|remove", Cf(W)),
        ("queues consumer http|worker add|remove", Cf(W)),
        ("queues subscription create|update|delete", Cf(W)),
        ("hyperdrive create|update|delete", Cf(W)),
        ("hyperdrive planetscale signature", Cf(W)),
        (
            "vectorize create|delete|insert|upsert|delete-vectors|create-metadata-index|delete-metadata-index",
            Cf(W),
        ),
        ("ai finetune create", Cf(W)),
        ("ai-search create|update|delete", Cf(W)),
        ("ai-search namespace create|update|delete", Cf(W)),
        ("ai-search jobs create|cancel", Cf(W)),
        ("containers delete|push", Cf(W)),
        ("containers images delete", Cf(W)),
        ("containers registries configure|delete", Cf(W)),
        ("cloudchamber", Cf(W)),
        ("dispatch-namespace create|delete", Cf(W)),
        ("mtls-certificate upload|delete", Cf(W)),
        ("cert upload|delete", Cf(W)),
        ("tunnel create|delete|run", Cf(W)),
        ("turnstile widget update|delete", Cf(W)),
        ("email routing enable|disable", Cf(W)),
        ("email routing dns unlock", Cf(W)),
        ("email routing rules create|update|delete", Cf(W)),
        ("email routing addresses create|delete", Cf(W)),
        ("email sending enable|disable|send|send-raw", Cf(W)),
        ("agent-memory namespace create|delete", Cf(W)),
        ("artifacts repos create|delete", Cf(W)),
        ("basin|pipelines catalog enable|disable|compaction|snapshot-expiration", Cf(W)),
        ("basin|pipelines pipelines setup|create|update|delete", Cf(W)),
        ("basin|pipelines pipelines streams|sinks create|delete", Cf(W)),
        ("pipelines setup|create|update|delete", Cf(W)),
        ("pipelines streams|sinks create|delete", Cf(W)),
        ("k2 streams create|delete", Cf(W)),
        ("flagship apps create|update|delete|rm", Cf(W)),
        ("vpc service create|update|delete", Cf(W)),
        ("browser create|close", Cf(W)),
        ("hello-world set", Cf(W)),
    ]
};

/// Flags refused on any wrangler command (normalized names): `--temporary`
/// creates a throwaway Cloudflare account and deploys publicly, `--event-code`
/// goes with it, `--install-skills` writes into the agents' skill folders,
/// `--profile` picks a wrangler auth profile (Devdy manages credentials), and
/// `--env-file` is inserted by the shim itself (filtered `.env`, plan §4.3).
/// Every spelling is refused, including `--no-<flag>`.
const WRANGLER_FORBIDDEN_FLAGS: &[&str] = &[
    "temporary",
    "event-code",
    "install-skills",
    "profile",
    "env-file",
];
/// Flags (global or forbidden) that always take a value.
const WRANGLER_VALUE_FLAGS: &[&str] =
    &["cwd", "config", "env", "env-file", "profile", "event-code"];
/// Known boolean flags: they never take the next word as a value (except a
/// literal `true` / `false`, which yargs reads as the boolean).
const WRANGLER_BOOL_FLAGS: &[&str] = &[
    "remote",
    "local",
    "dry-run",
    "tunnel",
    "push",
    "help",
    "version",
    "json",
    "yes",
    "force",
    "preview",
    "install-skills",
    "temporary",
    "experimental-provision",
    "x-provision",
    "experimental-auto-create",
    "x-auto-create",
];

#[derive(Debug)]
struct WFlag {
    /// Normalized: kebab-case, lowercase, without `no-`; short aliases mapped
    /// (`-c` config, `-e` env, `-v` version, `-h` help, `-r` remote, `-l`
    /// local); other short flags keep their dash (`-x`).
    name: String,
    value: Option<String>,
    negated: bool,
}

impl WFlag {
    fn truthy(&self) -> bool {
        let v = match &self.value {
            None => true,
            Some(v) => !v.eq_ignore_ascii_case("false"),
        };
        v != self.negated
    }
}

#[derive(Debug)]
struct WWord {
    text: String,
    /// Directly follows a flag whose arity is unknown: yargs may have taken
    /// it as that flag's value, or it may be a command word.
    maybe_value: bool,
}

#[derive(Debug, Default)]
struct WParsed {
    flags: Vec<WFlag>,
    words: Vec<WWord>,
    /// Shapes the parser cannot settle → Ask (no token by themselves).
    problems: Vec<&'static str>,
}

impl WParsed {
    fn any(&self, name: &str, pred: impl Fn(&WFlag) -> bool) -> bool {
        self.flags.iter().any(|f| f.name == name && pred(f))
    }
    fn is_true(&self, name: &str) -> bool {
        self.any(name, |f| f.truthy())
    }
    fn is_false(&self, name: &str) -> bool {
        self.any(name, |f| !f.truthy())
    }
    fn remote_requested(&self) -> bool {
        self.is_true("remote") || self.is_false("local")
    }
    fn local_requested(&self) -> bool {
        (self.is_true("local") || self.is_false("remote")) && !self.remote_requested()
    }
    #[allow(dead_code)] // called by the broker once Cloudflare is wired (plan §4.7)
    fn first_value(&self, name: &str) -> Option<String> {
        self.flags
            .iter()
            .find(|f| f.name == name && f.value.is_some())
            .and_then(|f| f.value.clone())
    }
    fn count(&self, name: &str) -> usize {
        self.flags.iter().filter(|f| f.name == name).count()
    }
}

/// `envFile` → `env-file`, `ENV-FILE` → `env-file` (yargs camel-case expansion;
/// case-folded so no spelling slips past a check).
fn kebab_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    let mut prev_lower = false;
    for c in s.chars() {
        if c.is_ascii_uppercase() {
            if prev_lower {
                out.push('-');
            }
            out.push(c.to_ascii_lowercase());
            prev_lower = false;
        } else {
            out.push(c);
            prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        }
    }
    out
}

fn short_flag_name(c: char) -> String {
    match c {
        'c' => "config".into(),
        'e' => "env".into(),
        'v' => "version".into(),
        'h' => "help".into(),
        'r' => "remote".into(),
        'l' => "local".into(),
        _ => format!("-{c}"),
    }
}

fn is_bool_word(s: &str) -> bool {
    s.eq_ignore_ascii_case("true") || s.eq_ignore_ascii_case("false")
}

/// Normalize wrangler argv the way yargs reads it: `--flag=value`, `--no-flag`,
/// camelCase, `--` (everything after is positional), global flags anywhere,
/// short aliases and short clusters. Pure.
fn parse_wrangler(argv: &[String]) -> WParsed {
    let mut p = WParsed::default();
    let mut i = 0;
    let mut after_dd = false;
    let mut consumer = false;
    while i < argv.len() {
        let tok = argv[i].as_str();
        i += 1;
        if after_dd || tok == "-" || !tok.starts_with('-') {
            p.words.push(WWord {
                text: tok.to_ascii_lowercase(),
                maybe_value: consumer,
            });
            consumer = false;
            continue;
        }
        consumer = false;
        if tok == "--" {
            after_dd = true;
            continue;
        }
        // (name, `=value`, negated, may take the next word, is the last of the token)
        let mut occ: Vec<(String, Option<String>, bool, bool)> = Vec::new();
        if let Some(body) = tok.strip_prefix("--") {
            let (n, v) = match body.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (body, None),
            };
            let n = kebab_lower(n);
            match n.strip_prefix("no-") {
                Some(rest) if !rest.is_empty() => occ.push((rest.to_string(), v, true, false)),
                _ => occ.push((n, v, false, false)),
            }
        } else {
            let body = &tok[1..];
            let (letters, v) = match body.split_once('=') {
                Some((l, v)) => (l, Some(v.to_string())),
                None => (body, None),
            };
            if letters.is_empty() || !letters.chars().all(|c| c.is_ascii_alphabetic()) {
                // `-1`, `-n5`, `-=x`: not a flag shape we model; it never takes
                // the next word.
                p.flags.push(WFlag {
                    name: tok.to_ascii_lowercase(),
                    value: None,
                    negated: false,
                });
                continue;
            }
            let chars: Vec<char> = letters.chars().collect();
            if chars.len() == 1 {
                let c = chars[0];
                occ.push((short_flag_name(c), v, false, matches!(c, 'r' | 'l')));
            } else {
                if v.is_some() || chars.iter().any(|c| matches!(c, 'c' | 'e')) {
                    p.problems
                        .push("ambiguous short-flag cluster — needs confirmation");
                }
                for c in chars.iter().filter(|c| !matches!(c, 'c' | 'e')) {
                    occ.push((short_flag_name(*c), None, false, true));
                }
            }
        }
        let n_occ = occ.len();
        for (k, (name, eq_value, negated, short_ambiguous)) in occ.into_iter().enumerate() {
            let last = k + 1 == n_occ;
            let next = argv.get(i).map(String::as_str);
            let mut value = eq_value;
            if WRANGLER_VALUE_FLAGS.contains(&name.as_str()) {
                if value.is_none() && last && !negated {
                    match next {
                        Some(n) if n == "-" || !n.starts_with('-') => {
                            value = Some(n.to_string());
                            i += 1;
                        }
                        _ => p
                            .problems
                            .push("a wrangler flag is missing its value — needs confirmation"),
                    }
                }
            } else if value.is_none() && last && next.is_some_and(is_bool_word) {
                // yargs reads `--remote false` as the boolean; for an unknown
                // flag it is its value either way — never a command word.
                value = next.map(str::to_string);
                i += 1;
            } else if value.is_none()
                && last
                && (short_ambiguous || !WRANGLER_BOOL_FLAGS.contains(&name.as_str()))
            {
                consumer = true;
            }
            p.flags.push(WFlag {
                name,
                value,
                negated,
            });
        }
    }
    p
}

/// `--cwd` must stay inside the project. A pure function does not know the
/// project root, so only the shape is checked: an absolute / home path or a
/// relative one whose `..` climbs above its start → Ask. Symlinks are not
/// resolved here (the broker may check the real path in addition).
fn wrangler_cwd_escapes(cwd: &str) -> bool {
    if cwd.is_empty() || cwd.starts_with('/') || cwd.starts_with('~') || cwd.starts_with('\\') {
        return true;
    }
    if cwd.contains('\0') || cwd.contains('\\') {
        return true;
    }
    let mut depth: i32 = 0;
    for seg in cwd.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                depth -= 1;
                if depth < 0 {
                    return true;
                }
            }
            _ => depth += 1,
        }
    }
    false
}

fn wrangler_lookup(path: &[&str]) -> Option<WClass> {
    let mut best: Option<(usize, WClass)> = None;
    for (pattern, class) in WRANGLER_COMMANDS {
        let words: Vec<&str> = pattern.split(' ').collect();
        if words.len() > path.len() || best.is_some_and(|(n, _)| n >= words.len()) {
            continue;
        }
        let hit = words
            .iter()
            .zip(path)
            .all(|(w, p)| w.split('|').any(|alt| alt == *p));
        if hit {
            best = Some((words.len(), *class));
        }
    }
    best.map(|(_, c)| c)
}

fn cf_tier(t: CfTier) -> (PolicyDecision, CredentialNeed) {
    match t {
        CfTier::Metadata => (PolicyDecision::Allow, CredentialNeed::Required),
        CfTier::Sensitive => (
            ask("wrangler command reads Cloudflare data (logs, rows, keys) into the session — needs confirmation"),
            CredentialNeed::Required,
        ),
        CfTier::Write => (
            ask("wrangler command changes Cloudflare resources — needs confirmation"),
            CredentialNeed::Required,
        ),
    }
}

const ALLOW_LOCAL: (PolicyDecision, CredentialNeed) = (PolicyDecision::Allow, CredentialNeed::None);

fn wrangler_open() -> (PolicyDecision, CredentialNeed) {
    (
        ask("wrangler command opens a local service to the Internet or runs external code — needs confirmation"),
        CredentialNeed::None,
    )
}

/// Classify one reading of the command path.
fn classify_wrangler_path(path: &[&str], p: &WParsed) -> (PolicyDecision, CredentialNeed) {
    let class = wrangler_lookup(path);
    // Credential / secret-printing commands stay denied even with `--help`.
    if let Some(WClass::Deny(r)) = class {
        return (deny(r), CredentialNeed::None);
    }
    if p.is_true("help") || p.is_true("version") || path.is_empty() {
        return ALLOW_LOCAL;
    }
    let out = match class {
        None => (
            ask("unknown or unlisted wrangler command — needs confirmation"),
            CredentialNeed::Required,
        ),
        Some(WClass::Deny(_)) => unreachable!("handled above"),
        Some(WClass::Meta | WClass::Local) => ALLOW_LOCAL,
        Some(WClass::Open) => wrangler_open(),
        Some(WClass::Cf(t)) => cf_tier(t),
        Some(WClass::LocalDefault(t)) => {
            if p.remote_requested() {
                cf_tier(t)
            } else {
                ALLOW_LOCAL
            }
        }
        Some(WClass::RemoteDefault(t)) => {
            if p.local_requested() {
                ALLOW_LOCAL
            } else {
                cf_tier(t)
            }
        }
        Some(WClass::Dev) => {
            if p.is_true("remote") {
                cf_tier(CfTier::Write)
            } else if p.is_true("tunnel") {
                wrangler_open()
            } else {
                ALLOW_LOCAL
            }
        }
        Some(WClass::Deploy) => {
            if p.is_true("dry-run") && !p.is_false("dry-run") {
                ALLOW_LOCAL
            } else {
                cf_tier(CfTier::Write)
            }
        }
        Some(WClass::Init) => {
            if p.count("from-dash") > 0 {
                (wrangler_open().0, CredentialNeed::Required)
            } else {
                wrangler_open()
            }
        }
        Some(WClass::ContainersBuild) => {
            if p.is_true("push") {
                (wrangler_open().0, CredentialNeed::Required)
            } else {
                wrangler_open()
            }
        }
    };
    // Several `--config` are only meaningful for multi-worker dev/types.
    let multi_config_ok = matches!(path, ["dev", ..] | ["types", ..] | ["pages", "dev", ..]);
    if p.count("config") > 1 && !multi_config_ok {
        return merge_wrangler(
            out,
            (
                ask("repeated --config — needs confirmation"),
                CredentialNeed::None,
            ),
        );
    }
    out
}

fn decision_rank(d: &PolicyDecision) -> u8 {
    match d {
        PolicyDecision::Allow => 0,
        PolicyDecision::Ask { .. } => 1,
        PolicyDecision::Deny { .. } => 2,
    }
}

/// The stricter of two outcomes (Deny > Ask > Allow; Required > None).
fn merge_wrangler(
    a: (PolicyDecision, CredentialNeed),
    b: (PolicyDecision, CredentialNeed),
) -> (PolicyDecision, CredentialNeed) {
    let need = if a.1 == CredentialNeed::Required || b.1 == CredentialNeed::Required {
        CredentialNeed::Required
    } else {
        CredentialNeed::None
    };
    let decision = if decision_rank(&b.0) > decision_rank(&a.0) {
        b.0
    } else {
        a.0
    };
    (decision, need)
}

/// Above this many words of uncertain role, do not enumerate readings.
const WRANGLER_MAX_AMBIGUOUS: usize = 8;

fn forbidden_flag_reason(name: &str) -> &'static str {
    match name {
        "temporary" | "event-code" => {
            "`--temporary`/`--event-code` create a throwaway Cloudflare account and deploy publicly — blocked"
        }
        "install-skills" => "`--install-skills` writes into the agents' skill folders — blocked",
        "profile" => "`--profile` picks a wrangler auth profile; Cloudflare credentials are managed by Devdy — blocked",
        _ => "`--env-file` is set by Devdy (filtered .env); do not pass it — blocked",
    }
}

/// Decision + credential need from the one command table. Flag values whose
/// role yargs decides from the subcommand's own option types (unknown here)
/// are tried both ways — as a value and as a command word — and the strictest
/// outcome wins, so no flag placement can turn a Deny into an Ask or an Ask
/// into an Allow.
fn classify_wrangler(argv: &[String]) -> (PolicyDecision, CredentialNeed) {
    let p = parse_wrangler(argv);
    // (1) forbidden flags, any position / spelling.
    if let Some(f) = p
        .flags
        .iter()
        .find(|f| WRANGLER_FORBIDDEN_FLAGS.contains(&f.name.as_str()))
    {
        return (deny(forbidden_flag_reason(&f.name)), CredentialNeed::None);
    }
    // (2)-(4) table, over every reading of the ambiguous words.
    let ambiguous: Vec<usize> = p
        .words
        .iter()
        .enumerate()
        .filter(|(_, w)| w.maybe_value)
        .map(|(i, _)| i)
        .collect();
    let mut out = if ambiguous.len() > WRANGLER_MAX_AMBIGUOUS {
        (
            ask("too many wrangler flags of unknown arity to classify — needs confirmation"),
            CredentialNeed::Required,
        )
    } else {
        let mut acc: Option<(PolicyDecision, CredentialNeed)> = None;
        for mask in 0u32..(1u32 << ambiguous.len()) {
            let path: Vec<&str> = p
                .words
                .iter()
                .enumerate()
                .filter(|(i, _)| match ambiguous.iter().position(|a| a == i) {
                    Some(bit) => mask & (1 << bit) == 0,
                    None => true,
                })
                .map(|(_, w)| w.text.as_str())
                .collect();
            let r = classify_wrangler_path(&path, &p);
            acc = Some(match acc {
                None => r,
                Some(a) => merge_wrangler(a, r),
            });
        }
        acc.unwrap_or(ALLOW_LOCAL)
    };
    // Shapes the parser could not settle.
    let mut problems = p.problems.clone();
    // Plan §4.7 / invariant 9: wrangler only works inside the project (its
    // config, `.env*` filtering and account guard are read from there).
    if p.flags
        .iter()
        .any(|f| f.name == "cwd" && f.value.as_deref().is_some_and(wrangler_cwd_escapes))
    {
        out = merge_wrangler(
            out,
            (
                deny("wrangler `--cwd` points outside the project (absolute path, `~` or `..`) — `cd` into that folder inside the project and run wrangler there instead"),
                CredentialNeed::None,
            ),
        );
    }
    if p.count("cwd") > 1 || p.count("env") > 1 {
        problems.push("repeated --cwd/--env — needs confirmation");
    }
    for prob in problems {
        out = merge_wrangler(out, (ask(prob), CredentialNeed::None));
    }
    if matches!(out.0, PolicyDecision::Deny { .. }) {
        out.1 = CredentialNeed::None;
    }
    out
}

/// wrangler policy (plan §4.7, source.md §4.4). Order: forbidden flags → Deny;
/// credential / secret-printing commands → Deny; help/version/no command →
/// Allow; longest command prefix in [`WRANGLER_COMMANDS`]; local/remote
/// commands by `--remote` / `--local=false` (v4 default local; `workflows`,
/// `flagship flags` default remote); unmatched → Ask.
pub fn evaluate_wrangler(argv: &[String]) -> PolicyDecision {
    classify_wrangler(argv).0
}

/// Whether the wrangler command, once allowed / approved, needs a Cloudflare
/// token. Same table and argv normalization as [`evaluate_wrangler`].
#[allow(dead_code)] // called by the broker once Cloudflare is wired (plan §4.7)
pub fn wrangler_credential_need(argv: &[String]) -> CredentialNeed {
    classify_wrangler(argv).1
}

/// `--config/-c`, `--cwd`, `--env/-e` of a wrangler command (first value of
/// each, any position and spelling before `--`).
#[allow(dead_code)] // called by the broker once Cloudflare is wired (plan §4.7)
pub fn wrangler_config_selection(argv: &[String]) -> WranglerConfigSel {
    let p = parse_wrangler(argv);
    WranglerConfigSel {
        config: p.first_value("config"),
        cwd: p.first_value("cwd"),
        env: p.first_value("env"),
    }
}

const REDACTED: &str = "***";

/// `K:V` → `K:***`; a value without `:` → `***`.
fn redact_var(v: &str) -> String {
    match v.split_once(':') {
        Some((k, _)) => format!("{k}:{REDACTED}"),
        None => REDACTED.to_string(),
    }
}

/// Normalized long-flag name and `=value` of a `--flag[=value]` token.
fn long_flag(tok: &str) -> Option<(String, Option<&str>)> {
    let body = tok.strip_prefix("--").filter(|b| !b.is_empty())?;
    Some(match body.split_once('=') {
        Some((n, v)) => (kebab_lower(n), Some(v)),
        None => (kebab_lower(body), None),
    })
}

/// kv key put flags known to take a (non-secret) value.
const KV_PUT_VALUE_FLAGS: &[&str] = &[
    "binding",
    "namespace-id",
    "path",
    "metadata",
    "expiration",
    "expiration-ttl",
    "persist-to",
    "cwd",
    "config",
    "env",
];

/// Flags whose whole value is a secret (or holds one, like a connection string
/// with a password): D1 `--command` / `--sql`, secrets-store `secret
/// create|update --value`, Hyperdrive `--connection-string` /
/// `--origin-password` / `--access-client-secret`, pipelines / R2 Data Catalog
/// `--secret-access-key` / `--r2-secret-access-key`.
const WRANGLER_SECRET_VALUE_FLAGS: &[&str] = &[
    "command",
    "sql",
    "value",
    "connection-string",
    "origin-password",
    "access-client-secret",
    "secret-access-key",
    "r2-secret-access-key",
];

fn redact_wrangler(argv: &[String]) -> Vec<String> {
    let mut out: Vec<String> = argv.to_vec();
    // `--var K:V [K2:V2…]` / `--var=K:V`, and the secret-valued flags.
    let mut i = 0;
    while i < out.len() {
        if let Some((name, eq)) = long_flag(&argv[i]) {
            match (name.as_str(), eq) {
                ("var", Some(v)) => {
                    let prefix = &argv[i][..argv[i].len() - v.len()];
                    out[i] = format!("{prefix}{}", redact_var(v));
                }
                ("var", None) => {
                    let mut j = i + 1;
                    while j < argv.len() && !argv[j].starts_with('-') {
                        if j > i + 1 && !argv[j].contains(':') {
                            break;
                        }
                        out[j] = redact_var(&argv[j]);
                        j += 1;
                    }
                    i = j;
                    continue;
                }
                (n, Some(v)) if WRANGLER_SECRET_VALUE_FLAGS.contains(&n) => {
                    let prefix = &argv[i][..argv[i].len() - v.len()];
                    out[i] = format!("{prefix}{REDACTED}");
                }
                (n, None) if WRANGLER_SECRET_VALUE_FLAGS.contains(&n) => {
                    if let Some(next) = argv.get(i + 1) {
                        let is_flag = next.starts_with("--") && !next.contains(char::is_whitespace);
                        if !is_flag {
                            out[i + 1] = REDACTED.to_string();
                            i += 2;
                            continue;
                        }
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    // `kv key put <key> <value>`: keep the key, redact every other positional
    // after `put` (values of known flags kept). Over-redacts on odd shapes,
    // never under-redacts.
    let bare: Vec<usize> = (0..argv.len())
        .filter(|&k| argv[k] == "-" || !argv[k].starts_with('-'))
        .collect();
    let lower = |k: usize| argv[k].to_ascii_lowercase();
    // `kv`, `key`, `put` in order anywhere among the words (flag values in
    // front, e.g. `-c w.toml kv key put`, must not hide it).
    let put_at = bare.iter().find(|&&k| lower(k) == "kv").and_then(|kv_at| {
        let key_at = bare.iter().find(|&&k| k > *kv_at && lower(k) == "key")?;
        bare.iter()
            .find(|&&k| k > *key_at && lower(k) == "put")
            .copied()
    });
    if let Some(put_at) = put_at {
        let mut key_kept = false;
        let mut after_dd = false;
        let mut k = put_at + 1;
        while k < argv.len() {
            let tok = argv[k].as_str();
            if !after_dd && tok == "--" {
                after_dd = true;
            } else if !after_dd && tok.starts_with('-') && tok != "-" {
                let takes_value = match long_flag(tok) {
                    Some((n, None)) => KV_PUT_VALUE_FLAGS.contains(&n.as_str()),
                    Some((_, Some(_))) => false,
                    None => matches!(tok, "-c" | "-e"),
                };
                if takes_value && k + 1 < argv.len() {
                    k += 2;
                    continue;
                }
            } else if !key_kept {
                key_kept = true;
            } else {
                out[k] = REDACTED.to_string();
            }
            k += 1;
        }
    }
    out
}

/// argv safe to show / log: secrets in a wrangler command line (`--var K:V`,
/// the value of `kv key put`, `--command` / `--sql`) become `***`. Other tools
/// are returned unchanged. Used by audit, the approval prompt (and its Remote
/// copy) and deny reasons.
pub fn redacted_argv(tool: &str, argv: &[String]) -> Vec<String> {
    match tool {
        "wrangler" => redact_wrangler(argv),
        _ => argv.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn tf(a: &[&str], flag: bool) -> PolicyDecision {
        let argv = sv(a);
        let hits = if flag {
            sv(&["main.tf:aws.local_config"])
        } else {
            Vec::new()
        };
        escalate_terraform_aws_local_config(evaluate_policy("terraform", &argv), &argv, flag, &hits)
    }

    #[test]
    fn tf_aws_local_config_tf_scope() {
        // No shim flag and no -backend-config: plan stays Allow.
        assert_eq!(tf(&["plan"], false), PolicyDecision::Allow);
        assert_eq!(tf(&["init"], false), PolicyDecision::Allow);
        // `token=` etc. in the .tf files never reach Rust as a flag (the shim
        // only flags shared_*), so a plain plan with a non-AWS token is Allow.
        assert_eq!(
            tf(&["-chdir=infra", "plan", "-var", "token=x"], false),
            PolicyDecision::Allow
        );
    }

    #[test]
    fn tf_aws_local_config_shim_flag() {
        for a in [
            &["plan"][..],
            &["validate"],
            &["init"],
            &["state", "list"],
            &["-chdir=x", "plan"],
        ] {
            match tf(a, true) {
                PolicyDecision::Ask { reason } => {
                    assert!(reason.contains("local AWS config"), "{reason}");
                    assert!(reason.contains("main.tf:aws.local_config"), "{reason}");
                }
                other => panic!("{a:?}: expected ask, got {other:?}"),
            }
        }
        for a in [&["fmt"][..], &["version"], &["-help"], &[]] {
            assert_eq!(tf(a, true), PolicyDecision::Allow, "{a:?}");
        }
        // An existing Ask / Deny is unchanged.
        let a = sv(&["apply"]);
        let d = evaluate_policy("terraform", &a);
        assert_eq!(
            escalate_terraform_aws_local_config(d.clone(), &a, true, &[]),
            d
        );
    }

    #[test]
    fn tf_aws_local_config_backend_config_kv() {
        for a in [
            &[
                "init",
                "-backend-config=shared_config_files=[\"~/.aws/config\"]",
            ][..],
            &["init", "-backend-config", "shared_credentials_file=x"],
            &["-chdir=infra", "init", "--backend-config=token=x"],
            &["init", "-backend-config=access_key=x"],
            &["init", "-backend-config=secret_key=x", "-reconfigure"],
        ] {
            match tf(a, false) {
                PolicyDecision::Ask { reason } => {
                    assert!(reason.contains("backend-config:"), "{reason}")
                }
                other => panic!("{a:?}: expected ask, got {other:?}"),
            }
        }
        for a in [
            &["init", "-backend-config=profile=x"][..],
            &["init", "-backend-config=bucket=b"],
            &["init", "-backend-config", "prod.tfbackend"],
            // Only `init` takes -backend-config.
            &["plan", "-backend-config=token=x"],
        ] {
            assert_eq!(tf(a, false), PolicyDecision::Allow, "{a:?}");
        }
        assert_eq!(
            terraform_backend_config_kv_hits(&sv(&[
                "init",
                "-backend-config=token=a",
                "-backend-config",
                "token=b"
            ])),
            vec!["backend-config:token".to_string()]
        );
    }

    #[test]
    fn deny_ai_traces_blocks_on_hits_only() {
        assert_eq!(
            deny_ai_traces(PolicyDecision::Allow, &[]),
            PolicyDecision::Allow
        );
        let ask_d = ask("x");
        assert_eq!(deny_ai_traces(ask_d.clone(), &[]), ask_d);
        let hits = vec!["ai-trailer in --body: \"Co-Authored-By: Claude\"".to_string()];
        for d in [PolicyDecision::Allow, ask_d] {
            match deny_ai_traces(d, &hits) {
                PolicyDecision::Deny { reason } => {
                    assert!(reason.contains("AI traces"));
                    assert!(reason.contains("Co-Authored-By: Claude"));
                }
                other => panic!("expected deny, got {other:?}"),
            }
        }
        // An existing deny keeps its reason.
        let d = deny("nope");
        assert_eq!(deny_ai_traces(d.clone(), &hits), d);
        // Control characters are stripped and the list is capped.
        let many: Vec<String> = (0..8).map(|i| format!("hit{i}\u{1b}[31m")).collect();
        match deny_ai_traces(PolicyDecision::Allow, &many) {
            PolicyDecision::Deny { reason } => {
                assert!(!reason.contains('\u{1b}'));
                assert!(reason.contains("(+3 more)"));
                assert!(!reason.contains("hit5"));
            }
            other => panic!("expected deny, got {other:?}"),
        }
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    // ---- AC5: deny ----
    #[test]
    fn ask_gh_auth_token() {
        assert!(matches!(
            evaluate_policy("gh", &argv(&["auth", "token"])),
            PolicyDecision::Ask { .. }
        ));
    }

    #[test]
    fn ask_gh_auth_status_show_token() {
        assert!(matches!(
            evaluate_policy("gh", &argv(&["auth", "status", "--show-token"])),
            PolicyDecision::Ask { .. }
        ));
    }

    #[test]
    fn deny_gh_auth_setup_git() {
        assert!(matches!(
            evaluate_policy("gh", &argv(&["auth", "setup-git"])),
            PolicyDecision::Deny { .. }
        ));
    }

    #[test]
    fn deny_gh_auth_login_logout() {
        assert!(matches!(
            evaluate_policy("gh", &argv(&["auth", "login"])),
            PolicyDecision::Deny { .. }
        ));
        assert!(matches!(
            evaluate_policy("gh", &argv(&["auth", "logout"])),
            PolicyDecision::Deny { .. }
        ));
    }

    #[test]
    fn ask_gh_secret_and_sshkey() {
        assert!(matches!(
            evaluate_policy("gh", &argv(&["secret", "set", "FOO"])),
            PolicyDecision::Ask { .. }
        ));
        assert!(matches!(
            evaluate_policy("gh", &argv(&["ssh-key", "add"])),
            PolicyDecision::Ask { .. }
        ));
    }

    #[test]
    fn ask_glab_auth_token() {
        assert!(matches!(
            evaluate_policy("glab", &argv(&["auth", "token"])),
            PolicyDecision::Ask { .. }
        ));
    }

    // ---- AC5: allow ----
    #[test]
    fn allow_gh_pr_list() {
        assert_eq!(
            evaluate_policy("gh", &argv(&["pr", "list"])),
            PolicyDecision::Allow
        );
    }

    #[test]
    fn allow_gh_read_variants() {
        for a in [
            &["pr", "view"][..],
            &["pr", "diff"][..],
            &["pr", "status"][..],
            &["pr", "checks"][..],
            &["issue", "list"][..],
            &["issue", "view"][..],
            &["repo", "view"][..],
            &["run", "list"][..],
        ] {
            assert_eq!(
                evaluate_policy("gh", &argv(a)),
                PolicyDecision::Allow,
                "argv={:?}",
                a
            );
        }
    }

    #[test]
    fn allow_glab_mr_list() {
        assert_eq!(
            evaluate_policy("glab", &argv(&["mr", "list"])),
            PolicyDecision::Allow
        );
    }

    #[test]
    fn allow_diff_and_view_with_flags() {
        // Reading a PR/MR from a pasted link must not pop a modal.
        assert_eq!(
            evaluate_policy("gh", &argv(&["pr", "diff", "42"])),
            PolicyDecision::Allow
        );
        assert_eq!(
            evaluate_policy("glab", &argv(&["mr", "diff", "42"])),
            PolicyDecision::Allow
        );
        assert_eq!(
            evaluate_policy("gh", &argv(&["pr", "view", "42", "--comments"])),
            PolicyDecision::Allow
        );
    }

    #[test]
    fn allow_git_read_transport() {
        for s in ["fetch", "pull", "clone", "status", "log", "diff"] {
            assert_eq!(
                evaluate_policy("git", &argv(&[s])),
                PolicyDecision::Allow,
                "git {s}"
            );
        }
    }

    #[test]
    fn allow_git_credential() {
        // credential helper protocol must be Allow (not Ask) so it never pops a
        // modal mid-fetch; host allowlist is the real gate.
        for a in [
            &["credential", "get"][..],
            &["credential", "store"][..],
            &["credential", "erase"][..],
        ] {
            assert_eq!(
                evaluate_policy("git", &argv(a)),
                PolicyDecision::Allow,
                "argv={a:?}"
            );
        }
    }

    #[test]
    fn allow_aws_read_commands() {
        assert_eq!(
            evaluate_policy("aws", &argv(&["sts", "get-caller-identity"])),
            PolicyDecision::Allow
        );
        assert_eq!(
            evaluate_policy("aws", &argv(&["ec2", "describe-instances"])),
            PolicyDecision::Allow
        );
        assert_eq!(
            evaluate_policy("aws", &argv(&["credential", "get"])),
            PolicyDecision::Allow
        );
        assert_eq!(
            evaluate_policy("aws", &argv(&["s3", "ls"])),
            PolicyDecision::Allow
        );
    }

    // ---- AC5: ask ----
    #[test]
    fn ask_gh_pr_create() {
        assert!(matches!(
            evaluate_policy("gh", &argv(&["pr", "create", "--title", "x"])),
            PolicyDecision::Ask { .. }
        ));
    }

    #[test]
    fn ask_aws_write_commands() {
        assert!(matches!(
            evaluate_policy("aws", &argv(&["ec2", "terminate-instances"])),
            PolicyDecision::Ask { .. }
        ));
        assert!(matches!(
            evaluate_policy("aws", &argv(&["s3", "sync", ".", "s3://bucket"])),
            PolicyDecision::Ask { .. }
        ));
    }

    #[test]
    fn aws_credential_commands() {
        for a in [
            &["configure"][..],
            &["configure", "set", "region", "x"][..],
            &["configure", "sso"][..],
        ] {
            assert!(
                matches!(
                    evaluate_policy("aws", &argv(a)),
                    PolicyDecision::Deny { .. }
                ),
                "argv={a:?} must Deny"
            );
        }
        for a in [
            &["configure", "list"][..],
            &["configure", "get", "region"][..],
            &["configure", "export-credentials"][..],
            &["iam", "create-access-key"][..],
            &["iam", "create-user", "--user-name", "x"][..],
            &["sts", "get-session-token"][..],
            &["sts", "assume-role", "--role-arn", "x"][..],
        ] {
            assert!(
                matches!(evaluate_policy("aws", &argv(a)), PolicyDecision::Ask { .. }),
                "argv={a:?} must Ask"
            );
        }
    }

    #[test]
    fn allow_terraform_read_and_plan() {
        for a in [
            &[][..],
            &["-version"][..],
            &["init"][..],
            &["init", "-reconfigure"][..],
            &["-chdir=envs/dev", "plan", "-out=tfplan"][..],
            &["plan", "-destroy"][..],
            &["validate"][..],
            &["fmt", "-check"][..],
            &["show", "tfplan"][..],
            &["output"][..],
            &["output", "vpc_id"][..],
            &["show"][..],
            &["state", "list"][..],
            &["state", "show", "aws_s3_bucket.this"][..],
            &["workspace", "select", "dev"][..],
        ] {
            assert_eq!(
                evaluate_policy("terraform", &argv(a)),
                PolicyDecision::Allow,
                "argv={a:?}"
            );
        }
    }

    #[test]
    fn ask_terraform_mutations() {
        for a in [
            &["apply", "tfplan"][..],
            &["apply", "-auto-approve"][..],
            &["-chdir=envs/dev", "destroy"][..],
            &["import", "aws_s3_bucket.this", "bucket"][..],
            &["refresh"][..],
            &["taint", "aws_instance.web"][..],
            &["force-unlock", "abc"][..],
            &["state", "rm", "aws_s3_bucket.this"][..],
            &["state", "mv", "a", "b"][..],
            &["state", "push", "x.tfstate"][..],
            &["workspace", "delete", "dev"][..],
            &["init", "-migrate-state"][..],
            &["init", "-force-copy"][..],
            &["login"][..],
            &["test"][..],
            &["test", "-filter=tests/a.tftest.hcl"][..],
            &["state", "pull"][..],
            &["output", "-json"][..],
            &["output", "-raw", "db_password"][..],
            &["output", "--json"][..],
            &["show", "-json"][..],
            &["show", "-json", "tfplan"][..],
        ] {
            assert!(
                matches!(
                    evaluate_policy("terraform", &argv(a)),
                    PolicyDecision::Ask { .. }
                ),
                "argv={a:?} must Ask"
            );
        }
    }

    // ---- az ----

    #[test]
    fn allow_az_reads() {
        for a in [
            &[][..],
            &["--version"][..],
            &["version"][..],
            &["account", "show"][..],
            &["account", "list", "-o", "table"][..],
            &["group", "list"][..],
            &["vm", "list", "--resource-group", "show"][..],
            &["vm", "list", "--resource-group", "create"][..],
            &["vm", "show", "-g", "rg", "-n", "delete"][..],
            &["storage", "account", "show", "-n", "x"][..],
            &["group", "exists", "-n", "rg"][..],
            &["vm", "list-sizes", "-l", "japaneast"][..],
            &["webapp", "show-something"][..],
            &["keyvault", "secret", "list", "--vault-name", "kv"][..],
            &["keyvault", "key", "show", "--vault-name", "kv", "-n", "k"][..],
            &["keyvault", "list"][..],
            &["keyvault", "show", "-n", "kv"][..],
            &["vm", "list", "-o", "json", "--query", "[].name"][..],
            &["vm", "list", "--subscription", "sub-1"][..],
            &["graph", "query", "-q", "Resources"][..],
            &["vm", "create", "--help"][..],
            &["ACCOUNT", "SHOW"][..],
        ] {
            assert_eq!(
                evaluate_policy("az", &argv(a)),
                PolicyDecision::Allow,
                "argv={a:?}"
            );
        }
    }

    #[test]
    fn deny_az_credential_and_session() {
        for a in [
            &["login"][..],
            &["login", "--tenant", "contoso.onmicrosoft.com"][..],
            &["logout"][..],
            &["--subscription", "x", "login"][..],
            &["account", "set", "--subscription", "other"][..],
            &["account", "clear"][..],
        ] {
            assert!(
                matches!(evaluate_policy("az", &argv(a)), PolicyDecision::Deny { .. }),
                "argv={a:?} must Deny"
            );
        }
        // Sensitive but legitimate → Ask; no flag placement may soften it to Allow.
        for a in [
            &["account", "get-access-token"][..],
            &[
                "account",
                "get-access-token",
                "--resource",
                "https://management.azure.com",
            ][..],
            &["Account", "Get-Access-Token"][..],
            &["--only-show-errors", "account", "get-access-token"][..],
            &["-o", "json", "account", "get-access-token"][..],
            &["--output=json", "account", "get-access-token"][..],
            &["--query", "accessToken", "account", "get-access-token"][..],
            &["account", "--debug", "get-access-token"][..],
            &["account", "get-access-token", "--help"][..],
            &["ad", "sp", "credential", "reset", "--id", "x"][..],
            &["ad", "app", "credential", "reset", "--id", "x"][..],
            &["ad", "sp", "create-for-rbac", "-n", "x"][..],
            &[
                "keyvault",
                "secret",
                "show",
                "--vault-name",
                "kv",
                "-n",
                "s",
            ][..],
            &[
                "keyvault",
                "secret",
                "download",
                "--vault-name",
                "kv",
                "-n",
                "s",
                "-f",
                "o",
            ][..],
        ] {
            assert!(
                matches!(evaluate_policy("az", &argv(a)), PolicyDecision::Ask { .. }),
                "argv={a:?} must Ask"
            );
        }
    }

    #[test]
    fn ask_az_secret_reads_writes_and_unknown() {
        for a in [
            &["storage", "account", "keys", "list", "-n", "x"][..],
            &["cosmosdb", "keys", "list", "-n", "x", "-g", "rg"][..],
            &["redis", "list-keys", "-n", "x", "-g", "rg"][..],
            &["storage", "account", "show-connection-string", "-n", "x"][..],
            &["acr", "credential", "show", "-n", "x"][..],
            &[
                "webapp",
                "deployment",
                "list-publishing-profiles",
                "-n",
                "x",
            ][..],
            &[
                "webapp",
                "config",
                "appsettings",
                "list",
                "-n",
                "x",
                "-g",
                "rg",
            ][..],
            &["aks", "get-credentials", "-n", "x", "-g", "rg"][..],
            &["storage", "container", "generate-sas", "-n", "c"][..],
            &["rest", "--method", "get", "--url", "https://x"][..],
            &["group", "create", "-n", "rg", "-l", "japaneast"][..],
            &["vm", "delete", "-g", "rg", "-n", "list"][..],
            &["vm", "start", "-g", "rg", "-n", "x"][..],
            &["role", "assignment", "create"][..],
            &["deployment", "group", "create", "-g", "rg"][..],
            &["keyvault", "purge", "-n", "kv"][..],
            &["config", "set", "core.output=table"][..],
            &["extension", "add", "-n", "x"][..],
            &["find", "vm"][..],
            &["--only-show-errors", "account", "show"][..],
            &["vm", "delete", "-o", "json", "list"][..],
            &["list"][..],
            &["staticwebapp", "secrets", "list", "-n", "x"][..],
            &["communication", "list-key", "-n", "x"][..],
            &["iot", "hub", "policy", "list", "-n", "x"][..],
            &[
                "keyvault",
                "secret",
                "show-deleted",
                "--vault-name",
                "kv",
                "-n",
                "s",
            ][..],
            &["monitor", "app-insights", "component", "show", "-a", "x"][..],
            &["sql", "server", "show-connection-string", "-n", "x"][..],
            &["aks", "get-credentials", "-n", "x"][..],
            &["webapp", "config", "connection-string", "list", "-n", "x"][..],
            &["storage", "account", "generate-sas"][..],
            &["identity", "federated-credential", "list"][..],
        ] {
            assert!(
                matches!(evaluate_policy("az", &argv(a)), PolicyDecision::Ask { .. }),
                "argv={a:?} must Ask"
            );
        }
    }

    #[test]
    fn az_command_path_skips_global_flags_and_values() {
        let (p, inter) = az_command_path(&argv(&["vm", "list", "--resource-group", "show"]));
        assert_eq!(p, vec!["vm", "list"]);
        assert!(!inter);
        let (p, inter) = az_command_path(&argv(&["-o", "json", "account", "show"]));
        assert_eq!(p, vec!["account", "show"]);
        assert!(inter);
        let (p, _) = az_command_path(&argv(&["--query=[0]", "group", "list", "-g", "x"]));
        assert_eq!(p, vec!["group", "list"]);
    }

    #[test]
    fn az_subscription_arg_forms() {
        assert_eq!(
            az_subscription_arg(&argv(&["vm", "list", "--subscription", "Prod"])).as_deref(),
            Some("Prod")
        );
        assert_eq!(
            az_subscription_arg(&argv(&["vm", "list", "--subscription=abc"])).as_deref(),
            Some("abc")
        );
        assert!(az_subscription_arg(&argv(&["vm", "list"])).is_none());
    }

    #[test]
    fn terraform_external_code_escalates_evaluating_commands() {
        let hits = vec![
            "main.tf:data.external".to_string(),
            "modules/x/a.tf:local-exec".to_string(),
        ];
        for a in [
            &["plan"][..],
            &["-chdir=env", "validate"][..],
            &["plan", "-out=p"][..],
        ] {
            let d = escalate_terraform_external_code(
                evaluate_policy("terraform", &argv(a)),
                &argv(a),
                true,
                &hits,
            );
            match d {
                PolicyDecision::Ask { reason } => {
                    assert!(reason.contains("data.external in main.tf"), "{reason}");
                    assert!(reason.contains("local-exec in modules/x/a.tf"), "{reason}");
                }
                other => panic!("argv={a:?} must Ask, got {other:?}"),
            }
        }
    }

    #[test]
    fn terraform_external_code_leaves_other_cases() {
        // No external code → unchanged Allow.
        let a = argv(&["plan"]);
        assert_eq!(
            escalate_terraform_external_code(PolicyDecision::Allow, &a, false, &[]),
            PolicyDecision::Allow
        );
        // Non-evaluating commands stay Allow even with external code.
        for c in [
            &["init"][..],
            &["fmt"][..],
            &["state", "list"][..],
            &["version"][..],
        ] {
            assert_eq!(
                escalate_terraform_external_code(PolicyDecision::Allow, &argv(c), true, &[]),
                PolicyDecision::Allow,
                "argv={c:?}"
            );
        }
        // Deny/Ask are never softened or rewritten.
        let deny = PolicyDecision::Deny { reason: "x".into() };
        assert_eq!(
            escalate_terraform_external_code(deny.clone(), &a, true, &[]),
            deny
        );
        let ask_d = PolicyDecision::Ask { reason: "y".into() };
        assert_eq!(
            escalate_terraform_external_code(ask_d.clone(), &argv(&["apply"]), true, &[]),
            ask_d
        );
        // Flag without hits still asks, with a generic reason.
        assert!(matches!(
            escalate_terraform_external_code(PolicyDecision::Allow, &a, true, &[]),
            PolicyDecision::Ask { .. }
        ));
    }

    #[test]
    fn ask_gh_api() {
        assert!(matches!(
            evaluate_policy("gh", &argv(&["api", "/user"])),
            PolicyDecision::Ask { .. }
        ));
        assert!(matches!(
            evaluate_policy("gh", &argv(&["graphql", "-f", "query=x"])),
            PolicyDecision::Ask { .. }
        ));
    }

    #[test]
    fn ask_git_push() {
        assert!(matches!(
            evaluate_policy("git", &argv(&["push", "origin", "main"])),
            PolicyDecision::Ask { .. }
        ));
    }

    // ---- AC5: unknown -> Ask (never silent-Allow) ----
    #[test]
    fn ask_unknown_subcommand() {
        assert!(matches!(
            evaluate_policy("gh", &argv(&["gist", "create"])),
            PolicyDecision::Ask { .. }
        ));
        assert!(matches!(
            evaluate_policy("git", &argv(&["reflog"])),
            PolicyDecision::Ask { .. }
        ));
        // bare auth status (no --show-token) is sensitive → Ask, not Allow
        assert!(matches!(
            evaluate_policy("gh", &argv(&["auth", "status"])),
            PolicyDecision::Ask { .. }
        ));
        // unknown tool → Ask
        assert!(matches!(
            evaluate_policy("hub", &argv(&["pr", "list"])),
            PolicyDecision::Ask { .. }
        ));
    }

    // ---- SEC-2 (loop-back 1): case-insensitive subcommand/action matching ----
    #[test]
    fn ask_gh_auth_token_case_insensitive() {
        // Upper-case must resolve to the same Ask as lower-case (never Allow).
        for a in [
            &["AUTH", "TOKEN"][..],
            &["Auth", "Token"][..],
            &["auth", "TOKEN"][..],
            &["AUTH", "token"][..],
        ] {
            assert!(
                matches!(evaluate_policy("gh", &argv(a)), PolicyDecision::Ask { .. }),
                "argv={a:?} must Ask"
            );
        }
    }

    #[test]
    fn ask_auth_status_show_token_case_insensitive() {
        // Positionals uppercased, flag kept verbatim → still Ask.
        assert!(matches!(
            evaluate_policy("gh", &argv(&["AUTH", "STATUS", "--show-token"])),
            PolicyDecision::Ask { .. }
        ));
    }

    #[test]
    fn ask_glab_and_secret_groups_case_insensitive() {
        assert!(matches!(
            evaluate_policy("glab", &argv(&["AUTH", "Token"])),
            PolicyDecision::Ask { .. }
        ));
        assert!(matches!(
            evaluate_policy("gh", &argv(&["Secret", "set", "FOO"])),
            PolicyDecision::Ask { .. }
        ));
        assert!(matches!(
            evaluate_policy("gh", &argv(&["SSH-KEY", "add"])),
            PolicyDecision::Ask { .. }
        ));
    }

    #[test]
    fn allow_read_case_insensitive_still_allows() {
        // No regression for the allow path under mixed case.
        assert_eq!(
            evaluate_policy("gh", &argv(&["PR", "List"])),
            PolicyDecision::Allow
        );
    }
}

#[cfg(test)]
mod wrangler_tests {
    use super::*;

    /// Expected outcome: decision + credential need.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum E {
        /// Allow, no token.
        Allow0,
        /// Allow with token.
        AllowC,
        /// Ask, no token.
        Ask0,
        /// Ask, token after approval.
        AskC,
        Deny,
    }

    fn sv(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_string).collect()
    }

    fn outcome(argv: &[String]) -> E {
        let d = evaluate_wrangler(argv);
        let n = wrangler_credential_need(argv);
        // The dispatcher must route to the same function.
        assert_eq!(
            evaluate_policy("wrangler", argv),
            d,
            "dispatch argv={argv:?}"
        );
        match (d, n) {
            (PolicyDecision::Allow, CredentialNeed::None) => E::Allow0,
            (PolicyDecision::Allow, CredentialNeed::Required) => E::AllowC,
            (PolicyDecision::Ask { .. }, CredentialNeed::None) => E::Ask0,
            (PolicyDecision::Ask { .. }, CredentialNeed::Required) => E::AskC,
            (PolicyDecision::Deny { .. }, CredentialNeed::None) => E::Deny,
            (PolicyDecision::Deny { .. }, CredentialNeed::Required) => {
                panic!("a Deny must never need a token: argv={argv:?}")
            }
        }
    }

    fn check(rows: &[(&str, E)]) {
        for (cmd, want) in rows {
            assert_eq!(outcome(&sv(cmd)), *want, "wrangler {cmd}");
        }
    }

    #[test]
    fn meta_commands_allow_without_token() {
        use E::*;
        check(&[
            ("", Allow0),
            ("--help", Allow0),
            ("-h", Allow0),
            ("--version", Allow0),
            ("-v", Allow0),
            ("-hv", Allow0),
            ("docs", Allow0),
            ("docs kv namespaces", Allow0),
            ("complete zsh", Allow0),
            ("telemetry status", Allow0),
            ("telemetry enable", Allow0),
            ("telemetry disable", Allow0),
            ("metrics status", Allow0),
            ("deploy --help", Allow0),
            ("kv namespace create x -h", Allow0),
            ("--help=false deploy", AskC),
            // Help never softens a credential Deny.
            ("auth token --help", Deny),
            ("login -h", Deny),
        ]);
    }

    #[test]
    fn credential_and_secret_printing_commands_deny() {
        use E::*;
        check(&[
            ("login", Deny),
            ("login --scopes account:read", Deny),
            ("logout", Deny),
            ("auth token", Deny),
            ("auth token --json", Deny),
            ("auth list", Deny),
            ("auth create work", Deny),
            ("auth activate work", Deny),
            ("auth keyring disable", Deny),
            ("containers registries credentials reg.example", Deny),
            ("cloudchamber registries credentials reg.example", Deny),
            ("artifacts repos issue-token repo1", Deny),
            ("turnstile widget create site", Deny),
            ("turnstile widget get 0x4AAA", Deny),
            ("preview secret list", Deny),
            ("preview secret list --json", Deny),
            // Case, global flags in front and `--` do not hide them.
            ("LOGIN", Deny),
            ("Auth Token", Deny),
            ("-- auth token", Deny),
            ("--cwd sub auth token", Deny),
            ("-c wrangler.toml auth token", Deny),
            ("-e staging login", Deny),
            ("--json auth token", Deny),
            // An unknown flag's value placed between the words.
            ("preview --json secret --name foo list", Deny),
            ("turnstile --account x widget get w", Deny),
            ("auth --foo bar token", Deny),
        ]);
    }

    #[test]
    fn forbidden_flags_deny_in_every_position_and_spelling() {
        let forms = [
            "--temporary",
            "--temporary=true",
            "--temporary true",
            "--no-temporary",
            "--event-code X1",
            "--event-code=X1",
            "--eventCode X1",
            "--install-skills",
            "--installSkills",
            "--install-skills=false",
            "--profile work",
            "--profile=work",
            "--Profile work",
            "--env-file .env",
            "--env-file=.env.prod",
            "--envFile .env",
            "--ENV-FILE x",
            "--no-env-file",
        ];
        let bases = [
            "",
            "whoami",
            "deploy",
            "dev --local",
            "types",
            "kv key get k --binding KV",
        ];
        for form in forms {
            for base in bases {
                for cmd in [format!("{form} {base}"), format!("{base} {form}")] {
                    assert_eq!(outcome(&sv(&cmd)), E::Deny, "wrangler {cmd}");
                }
            }
            // Between command words too.
            let mid = format!("d1 {form} execute DB");
            assert_eq!(outcome(&sv(&mid)), E::Deny, "wrangler {mid}");
        }
        match evaluate_wrangler(&sv("deploy --temporary")) {
            PolicyDecision::Deny { reason } => assert!(reason.contains("--temporary"), "{reason}"),
            other => panic!("{other:?}"),
        }
        // After `--` it is a positional, not a flag (yargs does not parse it).
        assert_eq!(outcome(&sv("d1 execute DB -- --temporary")), E::Allow0);
    }

    #[test]
    fn local_and_remote_variants() {
        use E::*;
        check(&[
            ("types", Allow0),
            ("build", Allow0),
            ("check startup", Allow0),
            ("deploy", AskC),
            ("deploy --dry-run --outdir dist", Allow0),
            ("deploy --dryRun", Allow0),
            ("deploy --dry-run=false", AskC),
            ("deploy --no-dry-run", AskC),
            ("deploy --name x --dry-run", Allow0),
            // dev: no flag / --local → no token; --remote → Ask + token; --tunnel → Ask.
            ("dev", Allow0),
            ("dev src/index.ts --ip 0.0.0.0", Allow0),
            ("dev --local", Allow0),
            ("dev -l", Allow0),
            ("dev --remote", AskC),
            ("dev -r", AskC),
            ("dev --remote=true", AskC),
            ("dev --remote=false", Allow0),
            ("dev --no-remote", Allow0),
            ("dev --remote --local", AskC),
            ("dev -rl", AskC),
            ("dev --tunnel", Ask0),
            ("dev --tunnel --remote", AskC),
            ("pages dev ./dist", Allow0),
            ("pages functions build", Allow0),
            ("pages functions build-env", Allow0),
            ("pages functions optimize-routes", Allow0),
            ("d1 migrations create DB init", Allow0),
            // d1: default local, remote only with --remote / --local=false / --no-local.
            ("d1 execute DB --command select", Allow0),
            ("d1 execute DB --local", Allow0),
            ("d1 execute DB --remote --command select", AskC),
            ("d1 execute --remote DB", AskC),
            ("d1 execute DB --local=false", AskC),
            ("d1 execute DB --no-local", AskC),
            ("d1 execute DB --noLocal", AskC),
            ("d1 execute DB --local false", AskC),
            ("d1 execute DB --remote false", Allow0),
            ("d1 export DB --output x.sql", Allow0),
            ("d1 export DB --remote", AskC),
            ("d1 migrations list DB", Allow0),
            ("d1 migrations list DB --remote", AllowC),
            ("d1 migrations apply DB", Allow0),
            ("d1 migrations apply DB --remote", AskC),
            // kv / r2 object.
            ("kv key put k v --binding KV", Allow0),
            ("kv key put --binding KV k v", Allow0),
            ("kv key put k v --binding KV --remote", AskC),
            ("kv key list --binding KV", Allow0),
            ("kv key list --binding KV --remote", AllowC),
            ("kv key get k --binding KV", Allow0),
            ("kv key get k --binding KV --remote", AskC),
            ("kv key delete k --remote", AskC),
            ("kv bulk get f.json --remote", AskC),
            ("kv bulk put f.json", Allow0),
            ("kv bulk delete f.json --remote", AskC),
            ("r2 object get b/k", Allow0),
            ("r2 object get b/k --remote", AskC),
            ("r2 object put b/k --file f --remote", AskC),
            ("r2 object delete b/k", Allow0),
            // secrets-store.
            ("secrets-store secret list s1", Allow0),
            ("secrets-store secret list s1 --remote", AllowC),
            ("secrets-store secret get s1 --secret-id x --remote", AllowC),
            ("secrets-store secret create s1 --remote", AskC),
            ("secrets-store store list --remote", AllowC),
            ("secrets-store store create n --remote", AskC),
            // workflows / flagship flags: default remote.
            ("workflows list", AllowC),
            ("workflows list --local", Allow0),
            ("workflows list --remote=false", Allow0),
            ("workflows list --local true", Allow0),
            ("workflows list --local false", AllowC),
            ("workflows list --local --remote", AllowC),
            ("workflows describe wf", AllowC),
            ("workflows instances list wf", AllowC),
            ("workflows instances describe wf id", AskC),
            ("workflows trigger wf", AskC),
            ("workflows trigger wf --local", Allow0),
            ("workflows instances terminate wf id", AskC),
            ("flagship flags list", AllowC),
            ("flagship flags list --local", Allow0),
            ("flagship flags evaluate f", AskC),
            ("flagship flags create f", AskC),
            ("flagship flags rules reorder f", AskC),
        ]);
    }

    #[test]
    fn open_metadata_sensitive_write_and_unknown() {
        use E::*;
        check(&[
            // Opens to the Internet / runs external code.
            ("tunnel quick-start", Ask0),
            ("init my-app", Ask0),
            ("init --from-dash worker", AskC),
            ("init --fromDash=worker", AskC),
            ("setup", Ask0),
            ("containers build .", Ask0),
            ("containers build . --push", AskC),
            // Metadata / list.
            ("whoami", AllowC),
            ("deployments list", AllowC),
            ("deployments status", AllowC),
            ("versions view id", AllowC),
            ("secret list", AllowC),
            ("versions secret list", AllowC),
            ("pages secret list", AllowC),
            ("preview base-config secret list", AllowC),
            ("kv namespace list", AllowC),
            ("d1 list", AllowC),
            ("d1 info DB", AllowC),
            ("d1 time-travel info DB", AllowC),
            ("r2 bucket list", AllowC),
            ("r2 bucket cors list b", AllowC),
            ("r2 bucket sippy get b", AllowC),
            ("r2 bucket catalog get b", AllowC),
            ("queues list", AllowC),
            ("queues consumer http list q", AllowC),
            ("queues subscription get q s", AllowC),
            ("pages project list", AllowC),
            ("pages deployment list", AllowC),
            ("pages download config p", AllowC),
            ("dispatch-namespace get n", AllowC),
            ("hyperdrive list", AllowC),
            ("vectorize info i", AllowC),
            ("ai models list", AllowC),
            ("ai finetune list", AllowC),
            ("ai-search stats x", AllowC),
            ("ai-search jobs list", AllowC),
            ("containers instances", AllowC),
            ("containers images list", AllowC),
            ("containers registries list", AllowC),
            ("cloudchamber ssh list", AllowC),
            ("mtls-certificate list", AllowC),
            ("cert list", AllowC),
            ("tunnel info t", AllowC),
            ("turnstile widget list", AllowC),
            ("email routing rules get z r", AllowC),
            ("email routing dns get z", AllowC),
            ("email sending dns get d", AllowC),
            ("agent-memory namespace list", AllowC),
            ("artifacts repos get r", AllowC),
            ("artifacts namespaces list", AllowC),
            ("basin catalog get", AllowC),
            ("basin pipelines sinks get s", AllowC),
            ("pipelines pipelines list", AllowC),
            ("pipelines list", AllowC),
            ("pipelines streams get s", AllowC),
            ("k2 streams list", AllowC),
            ("flagship apps list", AllowC),
            ("vpc service get s", AllowC),
            ("browser list", AllowC),
            ("hello-world get", AllowC),
            // Reads sensitive data.
            ("tail my-worker", AskC),
            ("pages deployment tail", AskC),
            ("r2 sql query wh q", AskC),
            ("basin sql query x", AskC),
            ("vectorize query i --vector 1", AskC),
            ("vectorize list-vectors i", AskC),
            ("hyperdrive get id", AskC),
            ("ai-search search x", AskC),
            ("ai-search jobs logs j", AskC),
            ("browser view s", AskC),
            ("containers ssh id", AskC),
            ("cloudchamber ssh id", AskC),
            ("cloudchamber curl /x", AskC),
            // Writes / prod.
            ("versions upload", AskC),
            ("versions deploy", AskC),
            ("rollback", AskC),
            ("delete", AskC),
            ("triggers deploy", AskC),
            ("preview", AskC),
            ("preview delete", AskC),
            ("secret put K", AskC),
            ("secret bulk f.json", AskC),
            ("versions secret bulk f", AskC),
            ("pages deploy dist", AskC),
            ("pages publish dist", AskC),
            ("pages deployment create", AskC),
            ("pages project create p", AskC),
            ("pages secret put K", AskC),
            ("kv namespace create n", AskC),
            ("kv namespace rename n", AskC),
            ("d1 create db", AskC),
            ("d1 delete db", AskC),
            ("d1 time-travel restore db", AskC),
            ("r2 bulk put b", AskC),
            ("r2 bucket create b", AskC),
            ("r2 bucket catalog enable b", AskC),
            ("r2 bucket lifecycle add b", AskC),
            ("queues purge q", AskC),
            ("queues consumer worker add q w", AskC),
            ("queues subscription create q", AskC),
            ("hyperdrive create h", AskC),
            ("hyperdrive planetscale signature", AskC),
            ("vectorize upsert i", AskC),
            ("ai finetune create", AskC),
            ("ai-search namespace delete n", AskC),
            ("ai-search jobs cancel j", AskC),
            ("containers push img", AskC),
            ("containers images delete img", AskC),
            ("containers registries configure r", AskC),
            ("cloudchamber create", AskC),
            ("dispatch-namespace create n", AskC),
            ("mtls-certificate upload", AskC),
            ("cert upload mtls-ca", AskC),
            ("tunnel run t", AskC),
            ("tunnel create t", AskC),
            ("turnstile widget update w", AskC),
            ("turnstile widget delete w", AskC),
            ("email routing enable z", AskC),
            ("email routing dns unlock z", AskC),
            ("email sending send", AskC),
            ("agent-memory namespace create n", AskC),
            ("artifacts repos create r", AskC),
            ("basin catalog compaction enable", AskC),
            ("basin pipelines setup", AskC),
            ("pipelines setup", AskC),
            ("k2 streams delete s", AskC),
            ("flagship apps rm a", AskC),
            ("vpc service create s", AskC),
            ("browser close s", AskC),
            ("hello-world set k v", AskC),
            // Unknown → Ask + token (never silent-Allow).
            ("frobnicate", AskC),
            ("publish", AskC),
            ("d1", AskC),
            ("kv", AskC),
            ("telemetry frob", AskC),
        ]);
    }

    #[test]
    fn parser_normalization_and_ambiguity() {
        use E::*;
        check(&[
            // Unknown flag before a command: its "value" may be the command.
            ("--foo deploy", AskC),
            ("--foo=bar types", Allow0),
            // `--command` value in either place is still `d1 execute`.
            ("d1 execute DB --command select", Allow0),
            ("d1 execute --command select DB", Allow0),
            // An unknown flag inside the path is resolved to the strictest reading.
            ("kv --binding KV key put k v", AskC),
            ("d1 --foo x execute DB", AskC),
            // Global value flags anywhere.
            ("--config wrangler.toml types", Allow0),
            ("-c wrangler.toml whoami", AllowC),
            ("-e=staging deploy --dry-run", Allow0),
            ("--env staging d1 execute DB", Allow0),
            ("--x-provision deploy --dry-run", Allow0),
            // Short clusters carrying a value flag are ambiguous.
            ("types -ce x", Ask0),
            ("-ce x deploy", AskC),
            // Missing value of a value flag.
            ("types --cwd", Ask0),
            ("types --config", Ask0),
            // Repeated --config is fine for dev/types/pages dev only.
            ("dev -c a.toml -c b.toml", Allow0),
            ("types -c a.toml -c b.toml", Allow0),
            ("whoami -c a.toml -c b.toml", AskC),
            ("deploy --dry-run -c a.toml --config=b.toml", Ask0),
            ("types --env a --env b", Ask0),
            ("types --cwd a --cwd b", Ask0),
            // `--` ends options: what follows are positionals.
            ("-- deploy", AskC),
            ("d1 execute DB -- --remote", Allow0),
        ]);
        // More words of unknown role than we enumerate → Ask + token.
        let many = "--a 1 --b 2 --c 3 --d 4 --e2 5 --f 6 --g 7 --h2 8 --i 9 types";
        assert_eq!(outcome(&sv(many)), AskC);
    }

    #[test]
    fn cwd_outside_project_denies() {
        use E::*;
        check(&[
            ("types --cwd sub", Allow0),
            ("types --cwd ./sub/dir", Allow0),
            ("types --cwd a/../b", Allow0),
            ("types --cwd /tmp", Deny),
            ("types --cwd=/tmp", Deny),
            ("types --cwd ../x", Deny),
            ("types --cwd=a/../../b", Deny),
            ("types --cwd ~/x", Deny),
            ("--cwd .. types", Deny),
            ("whoami --cwd /tmp", Deny),
            ("deploy --cwd /tmp", Deny),
        ]);
        match evaluate_wrangler(&sv("deploy --cwd /tmp")) {
            PolicyDecision::Deny { reason } => assert!(reason.contains("`cd`"), "{reason}"),
            d => panic!("{d:?}"),
        }
        assert!(wrangler_cwd_escapes(""));
        assert!(!wrangler_cwd_escapes("."));
    }

    #[test]
    fn config_selection_forms() {
        let sel = wrangler_config_selection(&sv("-c a.toml --env=staging deploy --cwd sub"));
        assert_eq!(
            sel,
            WranglerConfigSel {
                config: Some("a.toml".into()),
                cwd: Some("sub".into()),
                env: Some("staging".into()),
            }
        );
        let sel = wrangler_config_selection(&sv("deploy --config=b.json -e prod"));
        assert_eq!(sel.config.as_deref(), Some("b.json"));
        assert_eq!(sel.env.as_deref(), Some("prod"));
        assert_eq!(sel.cwd, None);
        let sel = wrangler_config_selection(&sv("dev --config x --config y -e=dev"));
        assert_eq!(sel.config.as_deref(), Some("x"));
        assert_eq!(sel.env.as_deref(), Some("dev"));
        // camelCase / case-folded spellings; --env-file is not --env.
        let sel = wrangler_config_selection(&sv("types --Config c.toml --cwd=w --env-file f"));
        assert_eq!(sel.config.as_deref(), Some("c.toml"));
        assert_eq!(sel.cwd.as_deref(), Some("w"));
        assert_eq!(sel.env, None);
        // After `--` nothing is a flag.
        assert_eq!(
            wrangler_config_selection(&sv("d1 execute -- -c x --cwd y")),
            WranglerConfigSel::default()
        );
    }

    fn expand(pattern: &str) -> Vec<Vec<String>> {
        let mut out: Vec<Vec<String>> = vec![vec![]];
        for word in pattern.split(' ') {
            out = out
                .into_iter()
                .flat_map(|prefix| {
                    word.split('|').map(move |alt| {
                        let mut v = prefix.clone();
                        v.push(alt.to_string());
                        v
                    })
                })
                .collect();
        }
        out
    }

    fn tier_outcome(t: CfTier) -> E {
        match t {
            CfTier::Metadata => E::AllowC,
            CfTier::Sensitive | CfTier::Write => E::AskC,
        }
    }

    /// Every command of the one table: decision and credential need agree with
    /// its class (they come from the same lookup), and no command is listed twice.
    #[test]
    fn table_decision_and_need_agree_for_every_entry() {
        let mut seen = std::collections::HashSet::new();
        for (pattern, class) in WRANGLER_COMMANDS {
            for words in expand(pattern) {
                let key = words.join(" ");
                assert!(seen.insert(key.clone()), "duplicate table command `{key}`");
                let plain = outcome(&words);
                let mut remote = words.clone();
                remote.push("--remote".into());
                let mut local = words.clone();
                local.push("--local".into());
                let (want_plain, want_remote, want_local) = match class {
                    WClass::Deny(_) => (E::Deny, E::Deny, E::Deny),
                    WClass::Meta | WClass::Local => (E::Allow0, E::Allow0, E::Allow0),
                    WClass::Open | WClass::Init | WClass::ContainersBuild => {
                        (E::Ask0, E::Ask0, E::Ask0)
                    }
                    WClass::Cf(t) => (tier_outcome(*t), tier_outcome(*t), tier_outcome(*t)),
                    WClass::LocalDefault(t) => (E::Allow0, tier_outcome(*t), E::Allow0),
                    WClass::RemoteDefault(t) => (tier_outcome(*t), tier_outcome(*t), E::Allow0),
                    WClass::Dev => (E::Allow0, E::AskC, E::Allow0),
                    WClass::Deploy => (E::AskC, E::AskC, E::AskC),
                };
                assert_eq!(plain, want_plain, "wrangler {key}");
                assert_eq!(outcome(&remote), want_remote, "wrangler {key} --remote");
                assert_eq!(outcome(&local), want_local, "wrangler {key} --local");
            }
        }
    }

    #[test]
    fn redacted_argv_hides_wrangler_secrets() {
        let cases: &[(&str, &str)] = &[
            ("deploy --var API_KEY:abc", "deploy --var API_KEY:***"),
            ("deploy --var=API_KEY:abc", "deploy --var=API_KEY:***"),
            (
                "deploy --var A:1 B:2 src/index.ts",
                "deploy --var A:*** B:*** src/index.ts",
            ),
            ("deploy --var NOCOLON", "deploy --var ***"),
            ("deploy --Var A:1", "deploy --Var A:***"),
            ("kv key put k1 v1", "kv key put k1 ***"),
            (
                "kv key put k1 v1 --binding KV",
                "kv key put k1 *** --binding KV",
            ),
            (
                "kv key put --binding KV k1 v1 --metadata {}",
                "kv key put --binding KV k1 *** --metadata {}",
            ),
            (
                "kv key put k1 --path value.txt",
                "kv key put k1 --path value.txt",
            ),
            ("kv key put k1 -- v1", "kv key put k1 -- ***"),
            (
                "-c w.toml kv key put k1 v1 --remote",
                "-c w.toml kv key put k1 *** --remote",
            ),
            (
                "d1 execute DB --command select",
                "d1 execute DB --command ***",
            ),
            (
                "d1 execute DB --command=select",
                "d1 execute DB --command=***",
            ),
            ("d1 execute DB --sql=select", "d1 execute DB --sql=***"),
            (
                "d1 execute DB --COMMAND select",
                "d1 execute DB --COMMAND ***",
            ),
            (
                "d1 execute DB --command --remote",
                "d1 execute DB --command --remote",
            ),
            ("d1 execute DB --file q.sql", "d1 execute DB --file q.sql"),
            ("kv key get k1", "kv key get k1"),
            ("whoami", "whoami"),
            // secrets-store values.
            (
                "secrets-store secret create S --name n --value v1 --scopes workers",
                "secrets-store secret create S --name n --value *** --scopes workers",
            ),
            (
                "secrets-store secret update S --secret-id i --value=v1",
                "secrets-store secret update S --secret-id i --value=***",
            ),
            // Hyperdrive: the whole connection string (it carries the password).
            (
                "hyperdrive create h --connection-string postgres://u:pw@db:5432/x",
                "hyperdrive create h --connection-string ***",
            ),
            (
                "hyperdrive create h --connection-string=postgres://u:pw@db/x",
                "hyperdrive create h --connection-string=***",
            ),
            (
                "hyperdrive update h --origin-password pw",
                "hyperdrive update h --origin-password ***",
            ),
            (
                "hyperdrive update h --origin-password=pw",
                "hyperdrive update h --origin-password=***",
            ),
            (
                "hyperdrive create h --access-client-secret cs --access-client-id id",
                "hyperdrive create h --access-client-secret *** --access-client-id id",
            ),
            (
                "hyperdrive create h --accessClientSecret=cs",
                "hyperdrive create h --accessClientSecret=***",
            ),
            // Pipelines / R2 credentials.
            (
                "pipelines create p --secret-access-key sk --access-key-id ak",
                "pipelines create p --secret-access-key *** --access-key-id ak",
            ),
            (
                "pipelines create p --r2-secret-access-key=sk",
                "pipelines create p --r2-secret-access-key=***",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(
                redacted_argv("wrangler", &sv(input)).join(" "),
                *want,
                "{input}"
            );
        }
        // No secret survives any of these shapes.
        for flag in [
            "value",
            "connection-string",
            "origin-password",
            "access-client-secret",
            "secret-access-key",
            "r2-secret-access-key",
        ] {
            for argv in [
                sv(&format!("x --{flag} TOPSECRET")),
                sv(&format!("x --{flag}=TOPSECRET")),
            ] {
                let shown = redacted_argv("wrangler", &argv).join(" ");
                assert!(!shown.contains("TOPSECRET"), "{shown}");
            }
        }
        // Whitespace inside a value is one token.
        let argv = vec![
            "d1".into(),
            "execute".into(),
            "DB".into(),
            "--command".into(),
            "DROP TABLE users".into(),
        ];
        assert_eq!(redacted_argv("wrangler", &argv)[4], "***");
        // Other tools are untouched.
        for tool in ["gh", "aws", "az", "terraform", "git"] {
            let argv = sv("--var A:1 --command x kv key put k v");
            assert_eq!(redacted_argv(tool, &argv), argv, "{tool}");
        }
    }

    #[test]
    fn deny_reasons_never_echo_argv() {
        let secret = "s3cr3t-VALUE";
        for argv in [
            vec!["auth".to_string(), "token".into(), secret.into()],
            vec!["deploy".into(), "--profile".into(), secret.into()],
            vec![
                "kv".into(),
                "key".into(),
                "put".into(),
                "k".into(),
                secret.into(),
                "--temporary".into(),
            ],
            vec![
                "d1".into(),
                "execute".into(),
                "DB".into(),
                "--remote".into(),
                "--command".into(),
                secret.into(),
            ],
        ] {
            match evaluate_wrangler(&argv) {
                PolicyDecision::Deny { reason } | PolicyDecision::Ask { reason } => {
                    assert!(!reason.contains(secret), "{reason}")
                }
                PolicyDecision::Allow => {}
            }
        }
    }
}
