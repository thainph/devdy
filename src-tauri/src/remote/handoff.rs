//! Remote Control cross-engine handoff: `handoff_run`.
//!
//! Only reached for a Controller that advertised
//! [`FEATURE_HANDOFF`](crate::remote::protocol::FEATURE_HANDOFF).
//!
//! Desktop parity (`RunView.doHandoff`): the transcript comes from the whole
//! run log here on the Host — a Controller may only hold a page of it (history
//! paging) — `create_handoff_run_inner` writes it next to the new run, and the
//! new run is started on the target engine with the seed message telling it to
//! read that file. Like the desktop, which disables the switch while a run is
//! running, a running run is refused rather than cancelled.

use std::collections::HashMap;
use std::io::BufRead;
use std::sync::LazyLock;

use regex::Regex;
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::remote::command::RejectReason;
use crate::remote::handler::{accept, command_ack_for, reject, HandlerCtx};
use crate::remote::protocol::CmdPayload;

/// Dispatch the single handoff action.
pub(crate) async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "handoff_run" => handle_handoff_run(ctx, cmd).await,
        _ => {
            reject(
                ctx,
                &cmd.action,
                cmd.run_id.as_deref(),
                RejectReason::NotAllowed,
            )
            .await
        }
    }
}

/// The seed when the Controller sent none (an older one).
const DEFAULT_SEED: &str =
    "Continue the unfinished work from the previous session (engine: {engine}).\n\n\
The full prior context/conversation is saved in this file:\n{path}\n\n\
Read that file first to understand the situation, then continue from exactly where it left off. \
Do not repeat work that is already done.";

async fn refuse(ctx: &HandlerCtx, cmd: &CmdPayload, run_id: Option<&str>, reason: RejectReason) {
    reject(ctx, "handoff_run", run_id, reason).await;
    command_ack_for(ctx, cmd, false, Some(reason.as_str()), None).await;
}

/// `handoff_run` — `run_id` (source), `engine` (target: "claude" | "codex"),
/// optional `model`, and `text`: the seed message in the Controller's language
/// with `{path}` where the context file goes. Acks with the new run's id.
async fn handle_handoff_run(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "handoff_run";
    let Some(run_id) = cmd.run_id.as_deref().filter(|r| !r.is_empty()) else {
        return refuse(ctx, cmd, None, RejectReason::Malformed).await;
    };
    let Some(engine) = cmd
        .engine
        .as_deref()
        .filter(|e| *e == "claude" || *e == "codex")
    else {
        return refuse(ctx, cmd, Some(run_id), RejectReason::Malformed).await;
    };
    let source: Option<(String, String)> =
        sqlx::query_as("SELECT status, engine FROM runs WHERE id = ?")
            .bind(run_id)
            .fetch_optional(&ctx.db)
            .await
            .ok()
            .flatten();
    let Some((status, source_engine)) = source else {
        return refuse(ctx, cmd, Some(run_id), RejectReason::NotFound).await;
    };
    let live = ctx.registry.lock().await.contains_key(run_id);
    if status == "running" || live {
        return refuse(ctx, cmd, Some(run_id), RejectReason::RunActive).await;
    }

    // Transcript building now happens inside create_handoff_run_inner (from the
    // full run log on disk), so we no longer pre-build it here.
    let res = match crate::commands::runs::create_handoff_run_inner(
        &ctx.db,
        run_id.to_string(),
        engine.to_string(),
    )
    .await
    {
        Ok(res) => res,
        Err(e) => {
            tracing::debug!(event = "remote_handoff_failed", error = %e);
            return refuse(ctx, cmd, Some(run_id), RejectReason::ActionFailed).await;
        }
    };
    let new_run_id = res.run.id.clone();
    crate::remote::live_lists::emit_runs_changed(&ctx.app);

    let seed = cmd
        .text
        .as_deref()
        .filter(|s| s.contains("{path}"))
        .unwrap_or(DEFAULT_SEED)
        .replace("{engine}", &source_engine)
        .replace("{path}", &res.context_path);
    let payload = crate::commands::runs::StartRunPayload {
        run_id: new_run_id.clone(),
        // The engine is the handed-off run's own (the target); the model
        // follows Settings for it.
        permission_mode_override: cmd.permission_mode.clone().filter(|s| !s.trim().is_empty()),
        prompt_override: Some(seed),
        images: Vec::new(),
        // The Controller asked (the desktop's budget confirm on the target engine).
        override_budget: cmd.override_budget == Some(true),
        append_system_prompt: None,
        conductor_token: None,
    };
    if let Err(e) = crate::commands::runs::start_run_inner(
        ctx.app.clone(),
        ctx.db.clone(),
        ctx.registry.clone(),
        payload,
    )
    .await
    {
        // The handed-off run stays (fetched), as on the desktop when its launch fails.
        tracing::debug!(event = "remote_handoff_start_failed", error = %e);
        let reason = match crate::remote::handler::turn_failure_reason(&e) {
            RejectReason::OverBudget => RejectReason::OverBudget,
            _ => RejectReason::ActionFailed,
        };
        return refuse(ctx, cmd, Some(run_id), reason).await;
    }
    accept(ctx, action, Some(run_id), None).await;
    command_ack_for(ctx, cmd, true, None, Some(new_run_id)).await;
}

// ── Transcript ───────────────────────────────────────────────────────────────
// A port of the desktop's history pipeline in src/lib/streamEvents.ts:
// `parseStreamLogWindow` over the log's records → `applyStreamEvent` entries →
// `entriesToPlainText`. Function names below follow the TS ones; keep the two
// in sync (src-tauri/src/remote/testdata/handoff_fixture.* pins both sides to
// the same expected text). Records are parsed into `J`, which keeps JSON key
// order and numbers as f64 like `JSON.parse`, so a tool input prints exactly as
// `JSON.stringify` prints it.

/// Records up to this size are parsed as they are.
const MAX_PLAIN_LINE: usize = 1024 * 1024;
/// A string at least this long made only of base64 (or a `data:…;base64,`
/// URL) inside an oversize record is an inline image payload: it is emptied.
const BASE64_RUN: usize = 1024;
/// What is left of an oversize record once its base64 is emptied must fit in
/// this, else the record is skipped. The stream is never held whole, so a
/// record costs at most about this much memory however large its images are.
const MAX_STRIPPED_LINE: usize = 16 * 1024 * 1024;

/// The run's conversation as plain text, from its stream-json log — the Host
/// side of the desktop's `entriesToPlainText` (what its handoff writes).
///
/// Records over [`MAX_PLAIN_LINE`] are streamed through [`Base64Stripper`],
/// which drops inline image data but keeps every text and tool result; what
/// remains is parsed when it fits in [`MAX_STRIPPED_LINE`]. An emptied image
/// still renders as the desktop renders it (`[image image/png]`, a bare image
/// turn); only a non-image base64 string over 1 KiB in such a record differs.
pub(crate) fn transcript_from_log(path: &std::path::Path) -> String {
    let Ok(file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut reader = std::io::BufReader::new(file);
    let mut t = Transcript::default();
    let mut line = Vec::new();
    while let Some(complete) = read_record(&mut reader, &mut line) {
        if complete {
            t.apply_line(&String::from_utf8_lossy(&line));
        }
    }
    entries_to_plain_text(&t.entries)
}

/// Read one `\n`-terminated record into `out`. `None` at EOF; `Some(false)`
/// when it was oversize even without its base64 (skipped).
fn read_record<R: BufRead>(r: &mut R, out: &mut Vec<u8>) -> Option<bool> {
    out.clear();
    let mut strip: Option<Base64Stripper> = None;
    let mut any = false;
    loop {
        let buf = match r.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if buf.is_empty() {
            break;
        }
        any = true;
        let (chunk, done) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (&buf[..i], true),
            None => (buf, false),
        };
        let used = chunk.len() + usize::from(done);
        match strip.as_mut() {
            Some(s) => s.feed(chunk),
            None => {
                out.extend_from_slice(chunk);
                if out.len() > MAX_PLAIN_LINE {
                    let mut s = Base64Stripper::default();
                    s.feed(out);
                    out.clear();
                    strip = Some(s);
                }
            }
        }
        r.consume(used);
        if done {
            break;
        }
    }
    if !any {
        return None;
    }
    match strip {
        None => Some(true),
        Some(s) => match s.finish() {
            Some(v) => {
                *out = v;
                Some(true)
            }
            None => Some(false),
        },
    }
}

#[derive(Default, PartialEq)]
enum StrMode {
    /// The string's first `BASE64_RUN` bytes, not yet judged.
    #[default]
    Buffer,
    /// Not base64: copied through.
    Pass,
    /// Base64 payload: dropped up to the closing quote.
    Drop,
}

/// Copies a JSON record byte by byte, emptying long base64 string literals.
#[derive(Default)]
struct Base64Stripper {
    out: Vec<u8>,
    in_str: bool,
    esc: bool,
    pending: Vec<u8>,
    mode: StrMode,
    overflow: bool,
}

impl Base64Stripper {
    fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.overflow {
                return;
            }
            self.byte(b);
            self.overflow = self.out.len() > MAX_STRIPPED_LINE;
        }
    }

    fn byte(&mut self, b: u8) {
        if !self.in_str {
            self.out.push(b);
            if b == b'"' {
                self.in_str = true;
                self.esc = false;
                self.mode = StrMode::Buffer;
                self.pending.clear();
            }
            return;
        }
        if !self.esc && b == b'"' {
            if self.mode == StrMode::Buffer {
                self.out.append(&mut self.pending);
            }
            self.out.push(b);
            self.in_str = false;
            return;
        }
        self.esc = !self.esc && b == b'\\';
        match self.mode {
            StrMode::Buffer => {
                self.pending.push(b);
                if self.pending.len() >= BASE64_RUN {
                    match base64_payload_start(&self.pending) {
                        Some(keep) => {
                            self.out.extend_from_slice(&self.pending[..keep]);
                            self.mode = StrMode::Drop;
                        }
                        None => {
                            self.out.extend_from_slice(&self.pending);
                            self.mode = StrMode::Pass;
                        }
                    }
                    self.pending.clear();
                }
            }
            StrMode::Pass => self.out.push(b),
            StrMode::Drop => {}
        }
    }

    fn finish(mut self) -> Option<Vec<u8>> {
        if self.overflow {
            return None;
        }
        self.out.append(&mut self.pending);
        Some(self.out)
    }
}

/// Where a string's base64 payload starts (0, or just past a data URL's
/// `;base64,`), when the string is one.
fn base64_payload_start(s: &[u8]) -> Option<usize> {
    let b64 = |x: &[u8]| {
        x.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='))
    };
    if b64(s) {
        return Some(0);
    }
    if !s.starts_with(b"data:") {
        return None;
    }
    let p = s.windows(8).position(|w| w == b";base64,")? + 8;
    b64(&s[p..]).then_some(p)
}

/// A JSON value as `JSON.parse` sees it: object keys in source order (a
/// repeated key keeps its first position, last value), numbers as f64.
#[derive(Debug, Clone, PartialEq)]
enum J {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl<'de> Deserialize<'de> for J {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(JVisitor)
    }
}

struct JVisitor;

impl<'de> Visitor<'de> for JVisitor {
    type Value = J;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("JSON")
    }
    fn visit_bool<E>(self, v: bool) -> Result<J, E> {
        Ok(J::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<J, E> {
        Ok(J::Num(v as f64))
    }
    fn visit_u64<E>(self, v: u64) -> Result<J, E> {
        Ok(J::Num(v as f64))
    }
    fn visit_f64<E>(self, v: f64) -> Result<J, E> {
        Ok(J::Num(v))
    }
    fn visit_str<E>(self, v: &str) -> Result<J, E> {
        Ok(J::Str(v.to_owned()))
    }
    fn visit_string<E>(self, v: String) -> Result<J, E> {
        Ok(J::Str(v))
    }
    fn visit_unit<E>(self) -> Result<J, E> {
        Ok(J::Null)
    }
    fn visit_none<E>(self) -> Result<J, E> {
        Ok(J::Null)
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<J, D::Error> {
        J::deserialize(d)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<J, A::Error> {
        let mut out = Vec::new();
        while let Some(v) = seq.next_element()? {
            out.push(v);
        }
        Ok(J::Arr(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<J, A::Error> {
        let mut out: Vec<(String, J)> = Vec::new();
        while let Some((k, v)) = map.next_entry::<String, J>()? {
            match out.iter_mut().find(|(key, _)| *key == k) {
                Some(slot) => slot.1 = v,
                None => out.push((k, v)),
            }
        }
        Ok(J::Obj(out))
    }
}

impl J {
    fn get(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn str(&self) -> Option<&str> {
        match self {
            J::Str(s) => Some(s),
            _ => None,
        }
    }
    fn num(&self) -> Option<f64> {
        match self {
            J::Num(n) => Some(*n),
            _ => None,
        }
    }
    fn is_obj(&self) -> bool {
        matches!(self, J::Obj(_))
    }
    fn truthy(&self) -> bool {
        match self {
            J::Null => false,
            J::Bool(b) => *b,
            J::Num(n) => *n != 0.0 && !n.is_nan(),
            J::Str(s) => !s.is_empty(),
            J::Arr(_) | J::Obj(_) => true,
        }
    }
}

/// `obj.key` as a string field, when it is one.
fn str_field<'a>(v: &'a J, key: &str) -> Option<&'a str> {
    v.get(key).and_then(J::str)
}

/// `String(v ?? fallback)`.
fn js_string_or(v: Option<&J>, fallback: &str) -> String {
    match v {
        None | Some(J::Null) => fallback.to_string(),
        Some(v) => js_string(v),
    }
}

/// `String(v)`.
fn js_string(v: &J) -> String {
    match v {
        J::Null => "null".to_string(),
        J::Bool(b) => b.to_string(),
        J::Num(n) => js_number(*n),
        J::Str(s) => s.clone(),
        J::Arr(items) => items
            .iter()
            .map(|x| {
                if *x == J::Null {
                    String::new()
                } else {
                    js_string(x)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        J::Obj(_) => "[object Object]".to_string(),
    }
}

/// `Number.prototype.toString()`.
fn js_number(n: f64) -> String {
    if n == 0.0 {
        return "0".to_string();
    }
    if !n.is_finite() {
        return if n.is_nan() {
            "NaN"
        } else if n > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_string();
    }
    if n.abs() >= 1e21 || n.abs() < 1e-6 {
        let s = format!("{n:e}");
        return match s.split_once('e') {
            Some((m, e)) if !e.starts_with('-') => format!("{m}e+{e}"),
            _ => s,
        };
    }
    format!("{n}")
}

/// `JSON.stringify(v)`.
fn js_stringify(v: &J, out: &mut String) {
    match v {
        J::Null => out.push_str("null"),
        J::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        J::Num(n) if n.is_finite() => out.push_str(&js_number(*n)),
        J::Num(_) => out.push_str("null"),
        J::Str(s) => js_quote(s, out),
        J::Arr(items) => {
            out.push('[');
            for (i, x) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                js_stringify(x, out);
            }
            out.push(']');
        }
        J::Obj(fields) => {
            out.push('{');
            for (i, (k, x)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                js_quote(k, out);
                out.push(':');
                js_stringify(x, out);
            }
            out.push('}');
        }
    }
}

fn js_quote(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `Number.prototype.toFixed(digits)`: rounds half away from zero on the
/// double's exact value (Rust's `{:.N}` rounds a tie to even: 1.25 → "1.2").
fn js_to_fixed(x: f64, digits: usize) -> String {
    if x < 0.0 {
        return format!("-{}", js_to_fixed(-x, digits));
    }
    let exact = format!("{:.*}", digits + 30, x);
    let (int, frac) = exact.split_once('.').unwrap_or((&exact, ""));
    let mut ds: Vec<u8> = int.bytes().chain(frac.bytes().take(digits)).collect();
    if frac.as_bytes().get(digits).is_some_and(|d| *d >= b'5') {
        let mut i = ds.len();
        loop {
            if i == 0 {
                ds.insert(0, b'1');
                break;
            }
            i -= 1;
            if ds[i] == b'9' {
                ds[i] = b'0';
            } else {
                ds[i] += 1;
                break;
            }
        }
    }
    let split = ds.len() - digits;
    let s = String::from_utf8(ds).unwrap_or_default();
    if digits == 0 {
        s
    } else {
        format!("{}.{}", &s[..split], &s[split..])
    }
}

/// `\s` / `String.prototype.trim` whitespace.
fn is_js_ws(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_ws)
}

/// `s.length > n ? s.slice(0, n) + '…' : s` — lengths in UTF-16 units.
fn js_clip(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.len() > n {
        format!("{}…", String::from_utf16_lossy(&units[..n]))
    } else {
        s.to_string()
    }
}

/// `s.slice(0, n)` in UTF-16 units.
fn js_slice(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

/// JS `\s`, and `.` (no line terminators), for the ported regexes.
const WS: &str = r"[\t\n\x0B\x0C\r \u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000\uFEFF]";
const DOT: &str = r"[^\n\r\u2028\u2029]";

static IDE_OPENED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?i)opened the file ({DOT}+?) in the IDE")).expect("regex")
});
static IDE_RANGE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)lines?{WS}+([0-9]+){WS}+to{WS}+([0-9]+){WS}+from{WS}+({DOT}+?){WS}*[:.]"
    ))
    .expect("regex")
});
static IDE_FROM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)from{WS}+({DOT}+?){WS}*[:.]")).expect("regex"));

#[derive(Debug, Clone, PartialEq)]
struct IdeItem {
    kind: &'static str,
    path: Option<String>,
    detail: Option<String>,
}

/// `interpretIdeTag`.
fn interpret_ide_tag(tag: &str, inner: &str) -> IdeItem {
    let body = js_trim(inner);
    let cap = |re: &Regex, i: usize| {
        re.captures(body)
            .and_then(|c| c.get(i).map(|m| js_trim(m.as_str()).to_string()))
    };
    match tag {
        "ide_opened_file" => IdeItem {
            kind: "opened",
            path: cap(&IDE_OPENED_RE, 1),
            detail: None,
        },
        "ide_selection" => match IDE_RANGE_RE.captures(body) {
            Some(c) => IdeItem {
                kind: "selection",
                path: Some(js_trim(&c[3]).to_string()),
                detail: Some(format!("L{}–{}", &c[1], &c[2])),
            },
            None => IdeItem {
                kind: "selection",
                path: cap(&IDE_FROM_RE, 1),
                detail: None,
            },
        },
        _ => IdeItem {
            kind: "other",
            path: None,
            detail: Some(js_slice(body, 80)),
        },
    }
}

/// `parseIdeContext`: `/<(ide_[a-z_]+)>([\s\S]*?)<\/\1>/g` lifted out.
fn parse_ide_context(text: &str) -> (Vec<IdeItem>, String) {
    if !text.contains("<ide_") {
        return (Vec::new(), text.to_string());
    }
    let mut items = Vec::new();
    let mut rest = String::new();
    let mut copied = 0;
    let mut from = 0;
    while let Some(off) = text[from..].find("<ide_") {
        let start = from + off;
        let name_end = start
            + 5
            + text[start + 5..]
                .bytes()
                .take_while(|b| b.is_ascii_lowercase() || *b == b'_')
                .count();
        let matched = (name_end > start + 5 && text[name_end..].starts_with('>'))
            .then(|| {
                let tag = &text[start + 1..name_end];
                let inner_start = name_end + 1;
                let close = format!("</{tag}>");
                text[inner_start..].find(&close).map(|i| {
                    (
                        tag,
                        inner_start,
                        inner_start + i,
                        inner_start + i + close.len(),
                    )
                })
            })
            .flatten();
        match matched {
            Some((tag, inner_start, inner_end, end)) => {
                items.push(interpret_ide_tag(tag, &text[inner_start..inner_end]));
                rest.push_str(&text[copied..start]);
                copied = end;
                from = end;
            }
            None => from = start + 1,
        }
    }
    rest.push_str(&text[copied..]);
    (items, js_trim(&rest).to_string())
}

/// First `<name>…</name>` in `text`: (match start, inner start, inner end, match end).
fn tag_span(text: &str, name: &str) -> Option<(usize, usize, usize, usize)> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = text.find(&open)?;
    let inner = start + open.len();
    let inner_end = inner + text[inner..].find(&close)?;
    Some((start, inner, inner_end, inner_end + close.len()))
}

fn tag_inner(text: &str, name: &str) -> Option<String> {
    tag_span(text, name)
        .map(|(_, a, b, _)| js_trim(&text[a..b]).to_string())
        .filter(|s| !s.is_empty())
}

fn remove_tag(text: String, name: &str) -> String {
    match tag_span(&text, name) {
        Some((s, _, _, e)) => format!("{}{}", &text[..s], &text[e..]),
        None => text,
    }
}

/// `classifyInjected`'s skill-body pattern: `^Base directory for this skill:\s*(\S+)`.
fn skill_name(text: &str) -> Option<String> {
    let rest = text
        .strip_prefix("Base directory for this skill:")?
        .trim_start_matches(is_js_ws);
    let dir: String = rest.chars().take_while(|c| !is_js_ws(*c)).collect();
    if dir.is_empty() {
        return None;
    }
    let name = dir.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    Some(if name.is_empty() {
        dir.clone()
    } else {
        name.to_string()
    })
}

/// Per-model running totals (`ModelUsageMap`), in the record's key order.
type ModelUsageMap = Vec<(String, f64, f64)>;

/// `parseModelUsage` (src/lib/modelUsage.ts).
fn parse_model_usage(e: &J) -> Option<ModelUsageMap> {
    let J::Obj(models) = e.get("modelUsage")? else {
        return None;
    };
    let mut out = ModelUsageMap::new();
    let mut any = false;
    for (model, m) in models {
        if !m.is_obj() {
            continue;
        }
        let num = |k: &str| m.get(k).and_then(J::num).unwrap_or(0.0);
        let tokens = num("inputTokens")
            + num("outputTokens")
            + num("cacheReadInputTokens")
            + num("cacheCreationInputTokens");
        let cost = num("costUSD");
        any |= tokens != 0.0 || cost != 0.0;
        out.push((model.clone(), tokens, cost));
    }
    any.then_some(out)
}

/// `turnTotals(...).cost`.
fn turn_cost(cur: &ModelUsageMap, prev: Option<&ModelUsageMap>) -> f64 {
    let mut cost = 0.0;
    for (model, _, c) in cur {
        match prev.and_then(|p| p.iter().find(|(m, _, _)| m == model)) {
            Some((_, _, pc)) if *c >= pc - 1e-9 => cost += (c - pc).max(0.0),
            _ => cost += c,
        }
    }
    cost
}

/// `StreamEntry`, reduced to what `entriesToPlainText` prints (plus what the
/// reducer reads back: streaming flags, tool results, usage baselines).
#[derive(Debug, Clone)]
enum Entry {
    System {
        model: Option<String>,
        cli_version: Option<String>,
    },
    Text {
        text: String,
        streaming: bool,
    },
    Thinking {
        text: String,
        streaming: bool,
    },
    User {
        text: String,
        ide: Vec<IdeItem>,
    },
    IdeContext(Vec<IdeItem>),
    Compact,
    Command {
        name: String,
        args: Option<String>,
        stdout: Option<String>,
    },
    Injected {
        source: &'static str,
        label: Option<String>,
    },
    Tool {
        name: String,
        input: String,
        display_name: Option<String>,
        server_display_name: Option<String>,
        result: Option<(String, bool)>,
    },
    Result {
        text: String,
        cost_usd: Option<f64>,
        model_usage: Option<ModelUsageMap>,
        cli_version: Option<String>,
        duration_ms: Option<f64>,
        num_turns: Option<f64>,
        is_error: bool,
    },
    Error(String),
    Log {
        level: String,
        text: String,
        lines: usize,
    },
}

impl Entry {
    fn chat(thinking: bool, text: String, streaming: bool) -> Entry {
        if thinking {
            Entry::Thinking { text, streaming }
        } else {
            Entry::Text { text, streaming }
        }
    }
    /// `(isThinking, text, streaming)` for a text/thinking entry.
    fn as_chat(&self) -> Option<(bool, &str, bool)> {
        match self {
            Entry::Text { text, streaming } => Some((false, text, *streaming)),
            Entry::Thinking { text, streaming } => Some((true, text, *streaming)),
            _ => None,
        }
    }
}

/// `LOG_FOLD_LINES`.
const LOG_FOLD_LINES: usize = 50;
/// `PARTIAL_LOOKBACK`.
const PARTIAL_LOOKBACK: usize = 50;
/// `COMPACT_PRELUDE`.
const COMPACT_PRELUDE: &str = "This session is being continued from a previous conversation";

/// The reducer state (`StreamState`'s `entries` + `toolIndex`).
#[derive(Default)]
struct Transcript {
    entries: Vec<Entry>,
    tool_index: HashMap<String, usize>,
}

impl Transcript {
    /// One record of `parseStreamLogWindow`'s loop.
    fn apply_line(&mut self, line: &str) {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            return;
        }
        if let Some((level, text)) = log_line(line) {
            self.push_log_line(level, text);
            return;
        }
        if let Some(rest) = line.strip_prefix("[stderr]") {
            self.entries.push(Entry::Error(js_trim(rest).to_string()));
            return;
        }
        if let Ok(v) = serde_json::from_str::<J>(line) {
            self.apply_stream_event(&v);
        }
    }

    /// `pushLogLine`.
    fn push_log_line(&mut self, level: &str, text: &str) {
        if let Some(Entry::Log {
            level: l,
            text: t,
            lines,
        }) = self.entries.last_mut()
        {
            if l == level && *lines < LOG_FOLD_LINES {
                t.push('\n');
                t.push_str(text);
                *lines += 1;
                return;
            }
        }
        self.entries.push(Entry::Log {
            level: level.to_string(),
            text: text.to_string(),
            lines: 1,
        });
    }

    /// `applyStreamEvent`.
    fn apply_stream_event(&mut self, e: &J) {
        if !e.is_obj() {
            return;
        }
        match str_field(e, "type") {
            Some("system") if str_field(e, "subtype") == Some("init") => {
                self.entries.push(Entry::System {
                    model: str_field(e, "model").map(str::to_string),
                    cli_version: str_field(e, "claude_code_version").map(str::to_string),
                })
            }
            Some("stream_event") => self.apply_partial_event(e),
            Some("assistant") => self.apply_assistant(e),
            Some("user") => self.apply_user(e),
            Some("result") => self.apply_result(e),
            _ => {}
        }
    }

    /// `applyPartialEvent`.
    fn apply_partial_event(&mut self, e: &J) {
        if !matches!(e.get("parent_tool_use_id"), None | Some(J::Null)) {
            return;
        }
        let Some(ev) = e.get("event").filter(|v| v.truthy()) else {
            return;
        };
        match str_field(ev, "type") {
            Some("content_block_start") => {
                let Some(cb) = ev.get("content_block") else {
                    return;
                };
                match str_field(cb, "type") {
                    Some("text") => self.entries.push(Entry::chat(
                        false,
                        js_string_or(cb.get("text"), ""),
                        true,
                    )),
                    Some("thinking") => self.entries.push(Entry::chat(
                        true,
                        js_string_or(cb.get("thinking"), ""),
                        true,
                    )),
                    _ => {}
                }
            }
            Some("content_block_delta") => {
                let d = ev.get("delta");
                let (thinking, chunk) = match d.and_then(|d| str_field(d, "type")) {
                    Some("text_delta") => (false, d.and_then(|d| str_field(d, "text"))),
                    Some("thinking_delta") => (true, d.and_then(|d| str_field(d, "thinking"))),
                    _ => return,
                };
                let Some(chunk) = chunk.filter(|c| !c.is_empty()) else {
                    return;
                };
                // Deltas belong to the block opened last.
                let Some(&i) = self.streaming_indices().last() else {
                    return;
                };
                match &mut self.entries[i] {
                    Entry::Text { text, .. } if !thinking => text.push_str(chunk),
                    Entry::Thinking { text, .. } if thinking => text.push_str(chunk),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// `streamingIndices`.
    fn streaming_indices(&self) -> Vec<usize> {
        let from = self.entries.len().saturating_sub(PARTIAL_LOOKBACK);
        (from..self.entries.len())
            .filter(|&i| self.entries[i].as_chat().is_some_and(|(_, _, s)| s))
            .collect()
    }

    /// `partialSlot`.
    fn partial_slot(&self, thinking: bool) -> Option<usize> {
        self.streaming_indices().into_iter().find(|&i| {
            self.entries[i]
                .as_chat()
                .is_some_and(|(t, _, _)| t == thinking)
        })
    }

    /// `settlePartials`.
    fn settle_partials(&mut self) {
        for i in self.streaming_indices() {
            if let Entry::Text { streaming, .. } | Entry::Thinking { streaming, .. } =
                &mut self.entries[i]
            {
                *streaming = false;
            }
        }
    }

    fn apply_assistant(&mut self, e: &J) {
        let mut meta: HashMap<&str, (Option<&str>, Option<&str>)> = HashMap::new();
        if let Some(J::Arr(items)) = e.get("tool_use_meta") {
            for m in items.iter().filter(|m| m.is_obj()) {
                let id = str_field(m, "id").unwrap_or("");
                if !id.is_empty() {
                    meta.insert(
                        id,
                        (
                            str_field(m, "display_name"),
                            str_field(m, "server_display_name"),
                        ),
                    );
                }
            }
        }
        let main_thread = matches!(e.get("parent_tool_use_id"), None | Some(J::Null));
        let Some(J::Arr(content)) = e.get("message").and_then(|m| m.get("content")) else {
            return;
        };
        for b in content.iter().filter(|b| b.is_obj()) {
            match str_field(b, "type") {
                Some(kind @ ("text" | "thinking")) => {
                    let thinking = kind == "thinking";
                    let entry = Entry::chat(thinking, js_string_or(b.get(kind), ""), false);
                    // The complete block replaces the entry its deltas built, in place.
                    match main_thread.then(|| self.partial_slot(thinking)).flatten() {
                        Some(slot) => self.entries[slot] = entry,
                        None => self.entries.push(entry),
                    }
                }
                Some("tool_use") => {
                    let id = js_string_or(b.get("id"), "");
                    let (display_name, server_display_name) =
                        meta.get(id.as_str()).copied().unwrap_or_default();
                    let input = match b.get("input") {
                        Some(J::Str(s)) => s.clone(),
                        None | Some(J::Null) => "{}".to_string(),
                        Some(v) => {
                            let mut s = String::new();
                            js_stringify(v, &mut s);
                            s
                        }
                    };
                    if !id.is_empty() {
                        self.tool_index.insert(id, self.entries.len());
                    }
                    self.entries.push(Entry::Tool {
                        name: js_string_or(b.get("name"), "tool"),
                        input: js_clip(&input, 200),
                        display_name: display_name.map(str::to_string),
                        server_display_name: server_display_name.map(str::to_string),
                        result: None,
                    });
                }
                _ => {}
            }
        }
    }

    fn apply_user(&mut self, e: &J) {
        let raw = e.get("message").and_then(|m| m.get("content"));
        // Compaction summary: a divider, not a user bubble. (The preceding
        // `compact_boundary` system record renders nothing on the desktop.)
        if e.get("isCompactSummary") == Some(&J::Bool(true))
            || block_text(raw)
                .trim_start_matches(is_js_ws)
                .starts_with(COMPACT_PRELUDE)
        {
            if !js_trim(&block_text(raw)).is_empty() {
                self.entries.push(Entry::Compact);
            }
            return;
        }
        if let Some(J::Str(raw)) = raw {
            let text = js_trim(raw);
            if text.is_empty() {
                return;
            }
            if let Some(injected) = classify_injected(e, text) {
                self.entries.push(injected);
                return;
            }
            if let Some(rest) = self.handle_command_message(text) {
                if !rest.is_empty() {
                    self.finalize_user_entry(&rest, false);
                }
                return;
            }
            self.finalize_user_entry(text, false);
            return;
        }
        let Some(J::Arr(content)) = raw else {
            return;
        };
        let mut user_text = String::new();
        let mut images = false;
        for b in content.iter().filter(|b| b.is_obj()) {
            match str_field(b, "type") {
                Some("tool_result") => {
                    let use_id = js_string_or(b.get("tool_use_id"), "");
                    let text = block_text(b.get("content"));
                    let is_error = b.get("is_error").is_some_and(J::truthy);
                    if let Some(&idx) = self.tool_index.get(&use_id) {
                        if let Some(Entry::Tool { result, .. }) = self.entries.get_mut(idx) {
                            *result = Some((text, is_error));
                        }
                    }
                }
                Some("text") => {
                    let text = js_string_or(b.get("text"), "");
                    let text = js_trim(&text);
                    if !text.is_empty() {
                        if !user_text.is_empty() {
                            user_text.push('\n');
                        }
                        user_text.push_str(text);
                    }
                }
                Some("image") => images |= parse_image_block(b).is_some(),
                _ => {}
            }
        }
        if !user_text.is_empty() {
            if let Some(injected) = classify_injected(e, &user_text) {
                self.entries.push(injected);
                return;
            }
            if let Some(rest) = self.handle_command_message(&user_text) {
                user_text = rest;
            }
        }
        if !user_text.is_empty() || images {
            self.finalize_user_entry(&user_text, images);
        }
    }

    /// `handleCommandMessage`.
    fn handle_command_message(&mut self, text: &str) -> Option<String> {
        if !text.contains("<command-name>")
            && !text.contains("<local-command-stdout>")
            && !text.contains("<local-command-caveat>")
        {
            return None;
        }
        let name = tag_inner(text, "command-name");
        let args = tag_inner(text, "command-args");
        let stdout = tag_inner(text, "local-command-stdout");
        if let Some(name) = name {
            self.entries.push(Entry::Command { name, args, stdout });
        } else if let Some(out) = stdout {
            match self.entries.last_mut() {
                Some(Entry::Command {
                    stdout: slot @ None,
                    ..
                }) => *slot = Some(out),
                _ => self.entries.push(Entry::Command {
                    name: String::new(),
                    args: None,
                    stdout: Some(out),
                }),
            }
        }
        let mut rest = text.to_string();
        for tag in [
            "local-command-caveat",
            "command-name",
            "command-message",
            "command-args",
            "local-command-stdout",
        ] {
            rest = remove_tag(rest, tag);
        }
        Some(js_trim(&rest).to_string())
    }

    /// `finalizeUserEntry`.
    fn finalize_user_entry(&mut self, text: &str, images: bool) {
        let (items, rest) = parse_ide_context(text);
        let mut merged = items;
        while let Some(Entry::IdeContext(_)) = self.entries.last() {
            if let Some(Entry::IdeContext(mut earlier)) = self.entries.pop() {
                earlier.append(&mut merged);
                merged = earlier;
            }
        }
        if !rest.is_empty() || images {
            self.entries.push(Entry::User {
                text: rest,
                ide: merged,
            });
        } else if !merged.is_empty() {
            self.entries.push(Entry::IdeContext(merged));
        }
    }

    fn apply_result(&mut self, e: &J) {
        self.settle_partials();
        let result_text = js_string_or(e.get("result"), "");
        let last_text = self.entries.iter().rev().find_map(|x| match x {
            Entry::Text { text, .. } => Some(text.as_str()),
            _ => None,
        });
        let is_duplicate = !result_text.is_empty()
            && last_text.is_some_and(|t| js_trim(t) == js_trim(&result_text));

        let usage = e.get("usage");
        let tok = |k: &str| usage.and_then(|u| u.get(k)).and_then(J::num).unwrap_or(0.0);
        let (input, output, cache_create, cache_read) = (
            tok("input_tokens"),
            tok("output_tokens"),
            tok("cache_creation_input_tokens"),
            tok("cache_read_input_tokens"),
        );
        let total_tokens = input + output + cache_create + cache_read;

        let mut last_system: Option<&Entry> = None;
        let mut prev_result: Option<&Entry> = None;
        for x in self.entries.iter().rev() {
            match x {
                Entry::System { .. } if last_system.is_none() => last_system = Some(x),
                Entry::Result { .. } => {
                    prev_result = Some(x);
                    break;
                }
                _ => {}
            }
        }
        let cli_version = match last_system {
            Some(Entry::System { cli_version, .. }) => cli_version.clone(),
            _ => None,
        };
        let (prev_usage, prev_cli) = match prev_result {
            Some(Entry::Result {
                model_usage,
                cli_version,
                ..
            }) => (model_usage.as_ref(), cli_version.as_deref()),
            _ => (None, None),
        };
        let same_process = prev_result.is_some() && last_system.is_none();
        let model_usage = parse_model_usage(e);
        let mut cost_usd = e.get("total_cost_usd").and_then(J::num);
        if let Some(mu) = &model_usage {
            let cumulative = same_process
                || (crate::runs::model_usage::carries_over(cli_version.as_deref())
                    && crate::runs::model_usage::carries_over(prev_cli));
            cost_usd = Some(turn_cost(mu, if cumulative { prev_usage } else { None }));
        }
        if cost_usd.is_none() && total_tokens > 0.0 {
            let model = self.entries.iter().rev().find_map(|x| match x {
                Entry::System { model, .. } => Some(model.as_deref().unwrap_or("")),
                _ => None,
            });
            cost_usd = Some(crate::runs::pricing::estimate_cost(
                model.unwrap_or(""),
                input as i64,
                output as i64,
                cache_create as i64,
                cache_read as i64,
            ));
        }
        let model_usage = model_usage.or_else(|| prev_usage.filter(|_| same_process).cloned());
        let cli_version =
            cli_version.or_else(|| prev_cli.filter(|_| same_process).map(str::to_string));
        self.entries.push(Entry::Result {
            text: if is_duplicate {
                String::new()
            } else {
                result_text
            },
            cost_usd,
            model_usage,
            cli_version,
            duration_ms: e.get("duration_ms").and_then(J::num),
            num_turns: e.get("num_turns").and_then(J::num),
            is_error: e.get("is_error").is_some_and(J::truthy),
        });
    }
}

/// `parseStreamLogWindow`'s `^\[log:([a-z]+)\]\s?([\s\S]*)$`.
fn log_line(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix("[log:")?;
    let n = rest.bytes().take_while(u8::is_ascii_lowercase).count();
    let text = rest[n..].strip_prefix(']').filter(|_| n > 0)?;
    let text = match text.chars().next() {
        Some(c) if is_js_ws(c) => &text[c.len_utf8()..],
        _ => text,
    };
    Some((&rest[..n], text))
}

/// `classifyInjected`.
fn classify_injected(e: &J, text: &str) -> Option<Entry> {
    if text.starts_with("[session] ") {
        return Some(Entry::Injected {
            source: "session",
            label: None,
        });
    }
    let origin = e.get("origin").and_then(|o| str_field(o, "kind"));
    if crate::remote::prompt_index::is_task_notification(origin, text) {
        return Some(Entry::Injected {
            source: "task",
            label: tag_inner(text, "summary"),
        });
    }
    if e.get("isSynthetic") != Some(&J::Bool(true)) && e.get("isMeta") != Some(&J::Bool(true)) {
        return None;
    }
    if text.contains("<command-name>") || text.contains("<local-command-") {
        return None;
    }
    Some(match skill_name(text) {
        Some(name) => Entry::Injected {
            source: "skill",
            label: Some(name),
        },
        None => Entry::Injected {
            source: "system",
            label: None,
        },
    })
}

fn is_image_block(c: &J) -> bool {
    matches!(
        str_field(c, "type"),
        Some("image" | "input_image" | "image_url")
    )
}

/// `parseImageBlock`, reduced to the media type.
fn parse_image_block(b: &J) -> Option<String> {
    if let Some(source) = b.get("source").filter(|s| s.is_obj()) {
        if let (Some(J::Str(_)), Some(J::Str(media))) =
            (source.get("data"), source.get("media_type"))
        {
            return Some(media.clone());
        }
    }
    let url = str_field(b, "image_url")?.strip_prefix("data:")?;
    let semi = url.find(';')?;
    (semi > 0 && url[semi..].starts_with(";base64,")).then(|| url[..semi].to_string())
}

/// `blockText`.
fn block_text(content: Option<&J>) -> String {
    match content {
        None | Some(J::Null) => String::new(),
        Some(J::Str(s)) => s.clone(),
        Some(J::Arr(items)) => items
            .iter()
            .map(|c| match c {
                J::Obj(_) if c.get("text").is_some() => js_string_or(c.get("text"), ""),
                J::Obj(_) if is_image_block(c) => match parse_image_block(c) {
                    Some(media) => format!("[image {media}]"),
                    None => "[image]".to_string(),
                },
                _ => {
                    let mut s = String::new();
                    js_stringify(c, &mut s);
                    s
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => {
            let mut s = String::new();
            js_stringify(other, &mut s);
            s
        }
    }
}

/// `ideContextLine`.
fn ide_context_line(it: &IdeItem) -> String {
    let verb = match it.kind {
        "selection" => "Selected",
        "opened" => "Opened",
        _ => "Context",
    };
    let mut s = format!("⊕ {verb}");
    for part in [&it.path, &it.detail]
        .into_iter()
        .flatten()
        .filter(|p| !p.is_empty())
    {
        s.push(' ');
        s.push_str(part);
    }
    s.trim_end_matches(is_js_ws).to_string()
}

/// `entriesToPlainText`.
fn entries_to_plain_text(entries: &[Entry]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for e in entries {
        match e {
            Entry::System { model, .. } => {
                parts.push(match model.as_deref().filter(|m| !m.is_empty()) {
                    Some(m) => format!("▸ session started ({m})"),
                    None => "▸ session started".to_string(),
                })
            }
            Entry::Text { text, .. } => parts.push(text.clone()),
            Entry::User { text, ide } => {
                let mut lines: Vec<String> = ide.iter().map(ide_context_line).collect();
                lines.push(format!("> {text}"));
                parts.push(lines.join("\n"));
            }
            Entry::IdeContext(items) => parts.extend(items.iter().map(ide_context_line)),
            Entry::Compact => parts.push("— context compacted —".to_string()),
            Entry::Command { name, args, stdout } => {
                let head = match args {
                    Some(a) => format!("⌘ {name} {a}"),
                    None => format!("⌘ {name}"),
                };
                let head = head.trim_end_matches(is_js_ws);
                parts.push(match stdout {
                    Some(out) => format!("{head}\n  → {out}"),
                    None => head.to_string(),
                });
            }
            Entry::Injected { source, label } => {
                parts.push(match label.as_deref().filter(|l| !l.is_empty()) {
                    Some(l) => format!("⋯ {source}: {l}"),
                    None => format!("⋯ {source}"),
                })
            }
            Entry::Thinking { text, .. } => parts.push(format!("(thinking) {text}")),
            Entry::Tool {
                name,
                input,
                display_name,
                server_display_name,
                result,
            } => {
                let label = match display_name.as_deref().filter(|d| !d.is_empty()) {
                    Some(d) => format!("{d} ({name})"),
                    None => name.clone(),
                };
                let server = match server_display_name.as_deref().filter(|s| !s.is_empty()) {
                    Some(s) => format!("{s} · "),
                    None => String::new(),
                };
                parts.push(format!("◆ {server}{label}({input})"));
                if let Some((content, is_error)) = result {
                    let lines: Vec<&str> = content.split('\n').collect();
                    let head = lines.iter().take(6).copied().collect::<Vec<_>>().join("\n");
                    let more = if lines.len() > 6 { "\n  …" } else { "" };
                    parts.push(format!(
                        "  {} {head}{more}",
                        if *is_error { '✗' } else { '→' }
                    ));
                }
            }
            Entry::Result {
                text,
                cost_usd,
                duration_ms,
                num_turns,
                is_error,
                ..
            } => {
                let truthy = |n: &Option<f64>| n.filter(|v| *v != 0.0 && !v.is_nan());
                let meta: Vec<String> = [
                    truthy(duration_ms).map(|ms| format!("{}s", js_to_fixed(ms / 1000.0, 1))),
                    truthy(num_turns).map(|n| format!("{} turns", js_number(n))),
                    truthy(cost_usd).map(|c| format!("${}", js_to_fixed(c, 4))),
                ]
                .into_iter()
                .flatten()
                .collect();
                let head = if *is_error { "✗ failed" } else { "✓ done" };
                parts.push(if meta.is_empty() {
                    head.to_string()
                } else {
                    format!("{head} — {}", meta.join(" · "))
                });
                if !text.is_empty() {
                    parts.push(text.clone());
                }
            }
            Entry::Error(text) => parts.push(format!("[stderr] {text}")),
            Entry::Log { level, text, .. } => parts.push(format!("[{level}] {text}")),
        }
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("devdy-handoff-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn transcript_of(tag: &str, lines: &[&str]) -> String {
        let path = temp_dir(tag).join("run.log");
        std::fs::write(&path, lines.join("\n")).unwrap();
        transcript_from_log(&path)
    }

    #[test]
    fn transcript_follows_the_desktop_plain_text() {
        let t = transcript_of(
            "plain",
            &[
                r#"{"type":"user","message":{"role":"user","content":"Fix the bug"}}"#,
                r#"{"message":{"content":"untyped records are not rendered"}}"#,
                r#"{"type":"system","subtype":"init","model":"claude-x"}"#,
                r#"{"type":"system","subtype":"thinking_tokens","estimated_tokens":5}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"Looking."},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
                r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"a\nb\nc\nd\ne\nf\ng"}]}}"#,
                r#"{"type":"result","is_error":false,"duration_ms":1250,"num_turns":2,"total_cost_usd":0.01,"result":"Fixed."}"#,
                "not json",
            ],
        );
        assert_eq!(
            t,
            [
                "> Fix the bug",
                "▸ session started (claude-x)",
                "(thinking) hmm",
                "Looking.",
                r#"◆ Bash({"command":"ls"})"#,
                "  → a\nb\nc\nd\ne\nf\n  …",
                // toFixed rounds the 1.25 tie up, like JS.
                "✓ done — 1.3s · 2 turns · $0.0100",
                "Fixed.",
            ]
            .join("\n\n")
        );
    }

    #[test]
    fn long_tool_input_is_cut_and_missing_log_is_empty() {
        let dir = temp_dir("cut");
        let path = dir.join("run.log");
        let big = "x".repeat(500);
        std::fs::write(
            &path,
            format!(r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"Write","input":"{big}"}}]}}}}"#),
        )
        .unwrap();
        let t = transcript_from_log(&path);
        assert!(t.starts_with("◆ Write(xxx"));
        assert!(t.ends_with("…)"));
        assert_eq!(
            t.chars().count(),
            "◆ Write(".chars().count() + 200 + "…)".chars().count()
        );
        assert_eq!(transcript_from_log(&dir.join("none.log")), "");
    }

    #[test]
    fn compaction_renders_one_divider() {
        let t = transcript_of(
            "compact",
            &[
                r#"{"type":"user","message":{"role":"user","content":"Start"}}"#,
                r#"{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"auto"}}"#,
                r#"{"type":"user","isCompactSummary":true,"message":{"role":"user","content":[{"type":"text","text":"This session is being continued from a previous conversation. Summary: …"}]}}"#,
                r#"{"type":"user","message":{"role":"user","content":"This session is being continued from a previous conversation that ran out"}}"#,
                r#"{"type":"user","message":{"role":"user","content":"Go on"}}"#,
            ],
        );
        assert_eq!(
            t,
            [
                "> Start",
                "— context compacted —",
                "— context compacted —",
                "> Go on"
            ]
            .join("\n\n")
        );
    }

    #[test]
    fn injected_and_command_messages_are_markers() {
        let t = transcript_of(
            "injected",
            &[
                r#"{"type":"user","isMeta":true,"message":{"role":"user","content":[{"type":"text","text":"Base directory for this skill: /Users/me/.claude/skills/git-flow/\n\n# Git flow\nlong body"}]}}"#,
                r#"{"type":"user","isSynthetic":true,"message":{"role":"user","content":"Caveat: system note"}}"#,
                r#"{"type":"user","message":{"role":"user","content":"[session] A worker finished: abc"}}"#,
                r#"{"type":"user","message":{"role":"user","content":"<local-command-caveat>Caveat: ignore</local-command-caveat>"}}"#,
                r#"{"type":"user","message":{"role":"user","content":"<command-name>/model</command-name>\n<command-message>model</command-message>\n<command-args>opus</command-args>"}}"#,
                r#"{"type":"user","message":{"role":"user","content":"<local-command-stdout>Set model to opus</local-command-stdout>"}}"#,
                r#"{"type":"user","message":{"role":"user","content":"<command-name>/clear</command-name>"}}"#,
                r#"{"type":"user","message":{"role":"user","content":"<ide_opened_file>The user opened the file /a/b.rs in the IDE.</ide_opened_file>"}}"#,
                r#"{"type":"user","message":{"role":"user","content":"<ide_selection>The user selected the lines 3 to 9 from /a/c.rs:\nfn x()</ide_selection> explain this"}}"#,
            ],
        );
        assert_eq!(
            t,
            [
                "⋯ skill: git-flow",
                "⋯ system",
                "⋯ session",
                "⌘ /model opus\n  → Set model to opus",
                "⌘ /clear",
                // The desktop's lazy path match stops at the first `.`.
                "⊕ Opened /a/b.rs\n⊕ Selected /a/c L3–9\n> explain this",
            ]
            .join("\n\n")
        );
    }

    #[test]
    fn parallel_tool_results_attach_to_their_calls() {
        let t = transcript_of(
            "parallel",
            &[
                r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"a","name":"Read","input":{"file_path":"/x","limit":5}}]}}"#,
                r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"b","name":"mcp__devdy__notes_list","input":{}}]},"tool_use_meta":[{"id":"b","display_name":"List notes","server_display_name":"Devdy"}]}"#,
                r#"{"type":"system","subtype":"status","status":"running"}"#,
                r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"b","content":[{"type":"text","text":"note 1"}]}]}}"#,
                r#"{"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"Between."}]}}"#,
                r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"a","is_error":true,"content":"no such file"},{"type":"tool_result","tool_use_id":"zz","content":"orphan"}]}}"#,
            ],
        );
        assert_eq!(
            t,
            [
                "◆ Read({\"file_path\":\"/x\",\"limit\":5})",
                "  ✗ no such file",
                "◆ Devdy · List notes (mcp__devdy__notes_list)({})",
                "  → note 1",
                "Between.",
            ]
            .join("\n\n")
        );
    }

    #[test]
    fn oversize_line_keeps_text_and_drops_image_data() {
        let b64 = "iVBORw0KGgo".repeat(400_000); // ~4.4 MB of base64
        let tool = format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"s","content":[{{"type":"text","text":"Screenshot \"taken\""}},{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{b64}"}}}},{{"type":"image_url","image_url":"data:image/jpeg;base64,{b64}"}}]}}]}}}}"#
        );
        let typed = format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"text","text":"look at this"}},{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{b64}"}}}}]}}}}"#
        );
        let image_only = format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{b64}"}}}}]}}}}"#
        );
        // Text that is not base64 survives even in an oversize record.
        let long_text = format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{}"}}]}}}}"#,
            "word ".repeat(300_000)
        );
        // Over the stripped bound: skipped, not parsed.
        let huge = format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{}"}}]}}}}"#,
            "a b ".repeat(5_000_000)
        );
        let t = transcript_of(
            "oversize",
            &[
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"s","name":"Screenshot","input":{}}]}}"#,
                &tool,
                &typed,
                &image_only,
                &long_text,
                &huge,
                r#"{"type":"result","is_error":true}"#,
            ],
        );
        let expected = [
            "◆ Screenshot({})".to_string(),
            "  → Screenshot \"taken\"\n[image image/png]\n[image image/jpeg]".to_string(),
            "> look at this".to_string(),
            "> ".to_string(),
            "word ".repeat(300_000),
            "✗ failed".to_string(),
        ]
        .join("\n\n");
        assert!(
            t == expected,
            "transcript differs (len {} vs {})",
            t.len(),
            expected.len()
        );
    }

    #[test]
    fn partials_logs_and_stderr_follow_the_desktop() {
        let t = transcript_of(
            "partials",
            &[
                r#"{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"text","text":""}}}"#,
                r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hello"}]}}"#,
                r#"{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"text","text":""}}}"#,
                r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"cut sh"}}}"#,
                "[log:info] one",
                "[log:info]  two",
                "[log:warn] three",
                "[stderr]   oops  ",
                r#"{"type":"result","result":"cut sh","usage":{"input_tokens":1000000}}"#,
            ],
        );
        assert_eq!(
            t,
            [
                "Hello",
                "cut sh",
                "[info] one\n two",
                "[warn] three",
                "[stderr] oops",
                "✓ done — $3.0000"
            ]
            .join("\n\n")
        );
    }

    #[test]
    fn to_fixed_matches_js() {
        assert_eq!(js_to_fixed(1.25, 1), "1.3");
        assert_eq!(js_to_fixed(0.05, 1), "0.1");
        assert_eq!(js_to_fixed(9.99995, 4), "10.0000");
        assert_eq!(js_to_fixed(9.96, 1), "10.0");
        assert_eq!(js_to_fixed(0.0, 4), "0.0000");
        assert_eq!(js_number(3.0), "3");
        assert_eq!(js_number(1e-7), "1e-7");
        assert_eq!(js_number(1.5e21), "1.5e+21");
    }

    /// The same fixture the desktop pipeline renders in
    /// src/lib/__tests__/handoffParity.test.mjs: both must equal the expected file.
    #[test]
    fn fixture_matches_the_desktop_expected_text() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/remote/testdata");
        let expected = std::fs::read_to_string(dir.join("handoff_fixture.expected.txt")).unwrap();
        let t = transcript_from_log(&dir.join("handoff_fixture.log"));
        assert_eq!(t, expected.strip_suffix('\n').unwrap_or(&expected));
    }
}
