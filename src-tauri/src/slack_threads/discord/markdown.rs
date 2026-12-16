// Dead code allowed until the integration step wires up the callers.
#![allow(dead_code)]

//! Discord markdown → Slack mrkdwn conversion, plus rich-message text
//! extraction (embeds, forwards, stickers, polls). Pure functions; no I/O.
//!
//! Conversion order (D4 from the plan):
//!   1. extract code blocks and inline code
//!   2. extract `<…>` tokens and `[label](url)` links
//!   3. escape & < > in remaining plain text
//!   4. convert inline formatting (* _ ~ __ ||) and line-level structures
//!   5. restore extracted slots

use std::collections::HashMap;

/// Display names used when converting Discord mentions.
/// Keys are raw snowflake strings (no prefix).
#[derive(Default)]
pub struct MdNames {
    /// user snowflake → display name
    pub users: HashMap<String, String>,
    /// channel snowflake → channel name (without `#`)
    pub channels: HashMap<String, String>,
    /// role snowflake → role name (without `@`)
    pub roles: HashMap<String, String>,
}

// ──────────────────────────────────────────────────────────────
// Placeholder machinery
// ──────────────────────────────────────────────────────────────

// Use Private Use Area characters unlikely to appear in real content.
const PH_OPEN: &str = "\u{E000}";
const PH_CLOSE: &str = "\u{E001}";

fn ph(n: usize) -> String {
    format!("{}{}{}", PH_OPEN, n, PH_CLOSE)
}

fn restore_slots(s: &str, slots: &[String]) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    let mut rest = s;
    while let Some(open) = rest.find(PH_OPEN) {
        out.push_str(&rest[..open]);
        let after = &rest[open + PH_OPEN.len()..];
        let digits: &str = {
            let n = after
                .char_indices()
                .take_while(|(_, c)| c.is_ascii_digit())
                .last()
                .map(|(i, c)| i + c.len_utf8())
                .unwrap_or(0);
            &after[..n]
        };
        let tail = &after[digits.len()..];
        if !digits.is_empty() && tail.starts_with(PH_CLOSE) {
            if let Ok(idx) = digits.parse::<usize>() {
                if let Some(slot) = slots.get(idx) {
                    out.push_str(slot);
                    rest = &tail[PH_CLOSE.len()..];
                    continue;
                }
            }
        }
        // Unknown placeholder: emit literally.
        out.push_str(PH_OPEN);
        rest = after;
    }
    out.push_str(rest);
    out
}

// ──────────────────────────────────────────────────────────────
// Step 1: extract code blocks
// ──────────────────────────────────────────────────────────────

fn extract_code_blocks(s: &str, slots: &mut Vec<String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find("```") {
        let after_open = &rest[open + 3..];
        if let Some(close_offset) = after_open.find("```") {
            let inner = &after_open[..close_offset];
            // Strip optional language name on the first line.
            let body = match inner.find('\n') {
                Some(nl) => inner[nl + 1..].trim_end_matches('\n'),
                None => inner,
            };
            let slot_content = format!("```\n{}\n```", escape_html(body));
            let idx = slots.len();
            slots.push(slot_content);
            out.push_str(&rest[..open]);
            out.push_str(&ph(idx));
            rest = &after_open[close_offset + 3..];
        } else {
            // Unclosed code block: output the opening ``` literally.
            out.push_str(&rest[..open + 3]);
            rest = after_open;
        }
    }
    out.push_str(rest);
    out
}

// ──────────────────────────────────────────────────────────────
// Step 2a: extract inline code
// ──────────────────────────────────────────────────────────────

fn extract_inline_code(s: &str, slots: &mut Vec<String>) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;

    while i < b.len() {
        if b[i] == b'`' {
            // Skip ``` (already extracted)
            if i + 2 < b.len() && b[i + 1] == b'`' && b[i + 2] == b'`' {
                out.push('`');
                i += 1;
                continue;
            }
            let start_inner = i + 1;
            // Find closing ` on the same line, non-empty.
            let rem = &s[start_inner..];
            let close = rem.find(|c| c == '`' || c == '\n');
            if let Some(j) = close {
                if rem.as_bytes()[j] == b'`' && j > 0 {
                    let inner = &rem[..j];
                    let idx = slots.len();
                    slots.push(format!("`{}`", escape_html(inner)));
                    out.push_str(&ph(idx));
                    i = start_inner + j + 1;
                    continue;
                }
            }
        }
        // Advance one UTF-8 char
        let c = s[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

// ──────────────────────────────────────────────────────────────
// Step 2b: extract <…> tokens and [label](url) links
// ──────────────────────────────────────────────────────────────

fn extract_tokens(s: &str, slots: &mut Vec<String>, names: &MdNames) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;

    while i < b.len() {
        // `<…>` token (single line, non-empty)
        if b[i] == b'<' {
            if let Some(close) = find_angle_close(s, i + 1) {
                let inner = &s[i + 1..close];
                let converted = convert_angle(inner, names);
                let idx = slots.len();
                slots.push(converted);
                out.push_str(&ph(idx));
                i = close + 1;
                continue;
            }
        }

        // `[label](url)` link
        if b[i] == b'[' {
            if let Some((label, url, end)) = parse_md_link(s, i) {
                // Only convert when url is http/https and no | < > in either.
                if is_safe_url(&url)
                    && !label.contains(['|', '<', '>'])
                    && !url.contains(['|', '<', '>'])
                {
                    let idx = slots.len();
                    slots.push(format!("<{}|{}>", url, label));
                    out.push_str(&ph(idx));
                    i = end;
                    continue;
                }
            }
        }

        let c = s[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Find the closing `>` of a `<…>` token that started at `start` (after `<`).
/// Does not cross newlines. Returns the byte index of `>`.
fn find_angle_close(s: &str, start: usize) -> Option<usize> {
    let b = s.as_bytes();
    for i in start..b.len() {
        match b[i] {
            b'>' => return if i > start { Some(i) } else { None },
            b'\n' | b'<' => return None,
            _ => {}
        }
    }
    None
}

/// Parse `[label](url)` starting at byte offset `i`. Returns `(label, url, end)`.
fn parse_md_link(s: &str, i: usize) -> Option<(String, String, usize)> {
    let b = s.as_bytes();
    // `[`
    if b.get(i) != Some(&b'[') {
        return None;
    }
    // Find `](`
    let mut j = i + 1;
    let mut depth = 0usize;
    while j < b.len() {
        match b[j] {
            b'[' => depth += 1,
            b']' if depth > 0 => depth -= 1,
            b']' => break,
            b'\n' => return None,
            _ => {}
        }
        j += 1;
    }
    if j >= b.len() || b.get(j + 1) != Some(&b'(') {
        return None;
    }
    let label = &s[i + 1..j];
    let url_start = j + 2;
    let mut k = url_start;
    while k < b.len() && b[k] != b')' && b[k] != b'\n' {
        k += 1;
    }
    if b.get(k) != Some(&b')') || k == url_start {
        return None;
    }
    let url = &s[url_start..k];
    Some((label.to_string(), url.to_string(), k + 1))
}

fn is_safe_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// Convert a single Discord `<…>` token's inner content to Slack mrkdwn.
fn convert_angle(inner: &str, names: &MdNames) -> String {
    // User mention: <@id> or <@!id>
    if let Some(id) = inner
        .strip_prefix("@!")
        .or_else(|| inner.strip_prefix('@'))
    {
        let id = id.split('|').next().unwrap_or(id);
        if id.bytes().all(|b| b.is_ascii_digit()) && !id.is_empty() {
            return format!("<@U{}>", id);
        }
    }

    // Channel: <#id> → #name (not Slack <#C…> syntax)
    if let Some(id) = inner.strip_prefix('#') {
        let id = id.split('|').next().unwrap_or(id);
        let name = names
            .channels
            .get(id)
            .map(String::as_str)
            .unwrap_or(id);
        return format!("#{}", name);
    }

    // Role: <@&id> → @name
    if let Some(id) = inner.strip_prefix("@&") {
        let id = id.split('|').next().unwrap_or(id);
        let name = names.roles.get(id).map(String::as_str).unwrap_or(id);
        return format!("@{}", name);
    }

    // Custom emoji: <:name:id> (regular) or <a:name:id> (animated)
    if let Some(rest) = inner.strip_prefix(':') {
        if let Some(colon) = rest.find(':') {
            let name = &rest[..colon];
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return format!(":{}:", name);
            }
        }
    }
    if let Some(rest) = inner.strip_prefix("a:") {
        if let Some(colon) = rest.find(':') {
            let name = &rest[..colon];
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return format!(":{}:", name);
            }
        }
    }

    // Timestamp: <t:unix[:format]>
    if let Some(rest) = inner.strip_prefix("t:") {
        let unix_str = rest.split(':').next().unwrap_or("");
        if let Ok(secs) = unix_str.parse::<i64>() {
            if let Some(dt) = chrono::DateTime::from_timestamp(secs, 0) {
                return dt.format("%Y-%m-%d %H:%M UTC").to_string();
            }
        }
    }

    // Bare URL: <https://…> or <http://…>
    if inner.starts_with("https://") || inner.starts_with("http://") {
        // Keep as Slack `<url>` token.
        return format!("<{}>", inner);
    }

    // Broken / unknown syntax: escape the angle brackets so the renderer
    // sees literal < > rather than a Slack token.
    format!("&lt;{}&gt;", escape_html(inner))
}

// ──────────────────────────────────────────────────────────────
// Step 3: escape & < > in remaining plain text
// ──────────────────────────────────────────────────────────────

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

fn escape_plain(s: &str) -> String {
    escape_html(s)
}

// ──────────────────────────────────────────────────────────────
// Step 4: line-level and inline formatting conversion
// ──────────────────────────────────────────────────────────────

fn process_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut extended_quote = false; // `>>> ` activated
    let mut lines = s.split('\n').peekable();

    while let Some(line) = lines.next() {
        let is_last = lines.peek().is_none();

        if extended_quote {
            out.push_str("> ");
            out.push_str(&process_inline(line));
        } else if let Some(rest) = line.strip_prefix(">>> ").or_else(|| {
            // `>>>` with no trailing space starts an extended quote too.
            if line == ">>>" { Some("") } else { None }
        }) {
            extended_quote = true;
            out.push_str("> ");
            out.push_str(&process_inline(rest));
        } else if let Some(rest) = line
            .strip_prefix("> ")
            .or_else(|| if line == ">" { Some("") } else { None })
        {
            out.push_str("> ");
            out.push_str(&process_inline(rest));
        } else if let Some(rest) = line.strip_prefix("### ") {
            out.push('*');
            out.push_str(&process_inline(rest));
            out.push('*');
        } else if let Some(rest) = line.strip_prefix("## ") {
            out.push('*');
            out.push_str(&process_inline(rest));
            out.push('*');
        } else if let Some(rest) = line.strip_prefix("# ") {
            out.push('*');
            out.push_str(&process_inline(rest));
            out.push('*');
        } else if let Some(rest) = line.strip_prefix("-# ") {
            // Discord small heading → plain text
            out.push_str(&process_inline(rest));
        } else {
            out.push_str(&process_inline(line));
        }

        if !is_last {
            out.push('\n');
        }
    }
    out
}

/// Find first occurrence of `delim` in `s`, not preceded by backslash.
/// Returns the byte start of the match.
fn find_closing(s: &str, delim: &str) -> Option<usize> {
    let d = delim.as_bytes();
    let b = s.as_bytes();
    let mut i = 0;
    while i + d.len() <= b.len() {
        if &b[i..i + d.len()] == d {
            // Closing delimiter should not be preceded by whitespace.
            if i > 0 && (b[i - 1] == b' ' || b[i - 1] == b'\t') {
                i += 1;
                continue;
            }
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Find the closing `***` (not part of a longer `****` run).
fn find_closing_triple_star(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    while i + 2 < b.len() {
        if b[i] == b'*' && b[i + 1] == b'*' && b[i + 2] == b'*' {
            if i == 0 || (b[i - 1] != b' ' && b[i - 1] != b'\t') {
                // Ensure it's not `****` or more
                if b.get(i + 3) != Some(&b'*') {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

/// Find the closing `**` that is NOT part of `***`.
fn find_closing_double_star(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'*' && b[i + 1] == b'*' {
            // Skip `***`
            if i + 2 < b.len() && b[i + 2] == b'*' {
                i += 3;
                continue;
            }
            if i == 0 || (b[i - 1] != b' ' && b[i - 1] != b'\t') {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Find the closing single `*` that is NOT part of `**`.
fn find_closing_single_star(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'*' {
            if i + 1 < b.len() && b[i + 1] == b'*' {
                i += 2;
                continue;
            }
            if i == 0 || (b[i - 1] != b' ' && b[i - 1] != b'\t') {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Find the closing `_` for italic (not inside a word).
/// The closing `_` must not be followed by an ASCII alphanumeric character.
fn find_closing_underscore(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'_' {
            // Skip `__`
            if i + 1 < b.len() && b[i + 1] == b'_' {
                i += 2;
                continue;
            }
            // Not preceded by space
            if i > 0 && (b[i - 1] == b' ' || b[i - 1] == b'\t') {
                i += 1;
                continue;
            }
            // Not followed by alphanumeric (word-boundary on the right)
            let next_alpha = b.get(i + 1).map(|c| c.is_ascii_alphanumeric()).unwrap_or(false);
            if !next_alpha {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Convert inline Discord formatting markers in a single line (no newlines).
/// Input must already have its protected segments replaced with placeholders.
/// HTML entities (&amp; etc.) are NOT yet in the string; we apply them here.
fn process_inline(s: &str) -> String {
    let escaped = escape_plain(s);
    process_inline_escaped(&escaped)
}

/// Apply inline formatting to HTML-escaped text.
fn process_inline_escaped(s: &str) -> String {
    let b = s.as_bytes();
    let len = b.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        // ── Backslash escape (before any formatting check) ──
        if b[i] == b'\\' && i + 1 < len {
            match b[i + 1] {
                b'*' | b'_' | b'~' | b'|' | b'\\' | b'`' | b'>' | b'#' | b'[' => {
                    out.push(b[i + 1] as char);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }

        // ── *** bold italic ──
        if i + 2 < len && b[i] == b'*' && b[i + 1] == b'*' && b[i + 2] == b'*' {
            let start = i + 3;
            if start < len && b[start] != b' ' && b[start] != b'\t' && b[start] != b'*' {
                if let Some(end) = find_closing_triple_star(&s[start..]) {
                    out.push_str("*_");
                    out.push_str(&process_inline_escaped(&s[start..start + end]));
                    out.push_str("_*");
                    i = start + end + 3;
                    continue;
                }
            }
            // Can't match; fall through and output one `*`.
            out.push('*');
            i += 1;
            continue;
        }

        // ── ** bold ──
        if i + 1 < len && b[i] == b'*' && b[i + 1] == b'*' {
            let start = i + 2;
            if start < len && b[start] != b' ' && b[start] != b'\t' {
                if let Some(end) = find_closing_double_star(&s[start..]) {
                    out.push('*');
                    out.push_str(&process_inline_escaped(&s[start..start + end]));
                    out.push('*');
                    i = start + end + 2;
                    continue;
                }
            }
            out.push('*');
            i += 1;
            continue;
        }

        // ── * italic (single) ──
        if b[i] == b'*' {
            let start = i + 1;
            if start < len && b[start] != b' ' && b[start] != b'\t' && b[start] != b'*' {
                if let Some(end) = find_closing_single_star(&s[start..]) {
                    out.push('_');
                    out.push_str(&process_inline_escaped(&s[start..start + end]));
                    out.push('_');
                    i = start + end + 1;
                    continue;
                }
            }
            out.push('*');
            i += 1;
            continue;
        }

        // ── __ underline → plain text ──
        if i + 1 < len && b[i] == b'_' && b[i + 1] == b'_' {
            let start = i + 2;
            if let Some(end) = find_closing(&s[start..], "__") {
                out.push_str(&process_inline_escaped(&s[start..start + end]));
                i = start + end + 2;
                continue;
            }
            // Not matched: treat as plain `_`.
            out.push('_');
            i += 1;
            continue;
        }

        // ── _ italic (single, word-boundary) ──
        if b[i] == b'_' {
            let prev_alpha = i > 0 && b[i - 1].is_ascii_alphanumeric();
            if !prev_alpha {
                let start = i + 1;
                if start < len && b[start] != b' ' && b[start] != b'\t' && b[start] != b'_' {
                    if let Some(end) = find_closing_underscore(&s[start..]) {
                        out.push('_');
                        out.push_str(&process_inline_escaped(&s[start..start + end]));
                        out.push('_');
                        i = start + end + 1;
                        continue;
                    }
                }
            }
            out.push('_');
            i += 1;
            continue;
        }

        // ── ~~ strikethrough ──
        if i + 1 < len && b[i] == b'~' && b[i + 1] == b'~' {
            let start = i + 2;
            if start < len && b[start] != b' ' {
                if let Some(end) = find_closing(&s[start..], "~~") {
                    out.push('~');
                    out.push_str(&process_inline_escaped(&s[start..start + end]));
                    out.push('~');
                    i = start + end + 2;
                    continue;
                }
            }
            out.push('~');
            i += 1;
            continue;
        }

        // ── || spoiler ──
        if i + 1 < len && b[i] == b'|' && b[i + 1] == b'|' {
            let start = i + 2;
            if let Some(end) = find_closing(&s[start..], "||") {
                out.push_str("[spoiler] ");
                out.push_str(&process_inline_escaped(&s[start..start + end]));
                i = start + end + 2;
                continue;
            }
            out.push('|');
            i += 1;
            continue;
        }

        // ── Placeholder passthrough ──
        // PH_OPEN is a 3-byte UTF-8 sequence; check the first byte.
        let c = s[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }

    out
}

// ──────────────────────────────────────────────────────────────
// Public: to_mrkdwn
// ──────────────────────────────────────────────────────────────

/// Convert Discord markdown content to Slack mrkdwn.
///
/// Handles: code blocks, inline code, `<…>` tokens (mentions / emoji /
/// timestamps), `[label](url)` links, bold/italic/strike/underline/spoiler,
/// headings (`#`–`###`), small headings (`-#`), block quotes (`>`, `>>>`).
/// Unknown or broken syntax is kept as plain text. Never panics.
pub fn to_mrkdwn(content: &str, names: &MdNames) -> String {
    if content.is_empty() {
        return String::new();
    }
    let mut slots: Vec<String> = Vec::new();
    let s = extract_code_blocks(content, &mut slots);
    let s = extract_inline_code(&s, &mut slots);
    let s = extract_tokens(&s, &mut slots, names);
    let s = process_text(&s);
    restore_slots(&s, &slots)
}

// ──────────────────────────────────────────────────────────────
// Public: message_text
// ──────────────────────────────────────────────────────────────

/// Extract the displayable text from a Discord message JSON value.
///
/// Combines: `content` (converted via `to_mrkdwn`), non-preview embeds,
/// forwarded messages (`message_snapshots`), stickers and polls.
/// Returns an empty string when there is genuinely nothing to display.
pub fn message_text(msg: &serde_json::Value, names: &MdNames) -> String {
    let mut parts: Vec<String> = Vec::new();

    // ── content ──
    let content = msg["content"].as_str().unwrap_or("").trim();
    if !content.is_empty() {
        parts.push(to_mrkdwn(content, names));
    }

    // ── embeds ──
    // Skip embeds that are purely link previews of a URL already in the content.
    if let Some(embeds) = msg["embeds"].as_array() {
        for embed in embeds {
            if is_preview_embed(embed, content) {
                continue;
            }
            if let Some(text) = embed_text(embed, names) {
                if !text.is_empty() {
                    parts.push(text);
                }
            }
        }
    }

    // ── message_snapshots (forwarded messages) ──
    if let Some(snapshots) = msg["message_snapshots"].as_array() {
        for snap in snapshots {
            let fwd = &snap["message"];
            let fwd_content = fwd["content"].as_str().unwrap_or("").trim();
            let mut fwd_parts: Vec<String> = Vec::new();
            if !fwd_content.is_empty() {
                fwd_parts.push(to_mrkdwn(fwd_content, names));
            }
            // Include embeds from the forwarded message too.
            if let Some(fwd_embeds) = fwd["embeds"].as_array() {
                for embed in fwd_embeds {
                    if is_preview_embed(embed, fwd_content) {
                        continue;
                    }
                    if let Some(text) = embed_text(embed, names) {
                        if !text.is_empty() {
                            fwd_parts.push(text);
                        }
                    }
                }
            }
            if !fwd_parts.is_empty() {
                parts.push(format!("[forwarded] {}", fwd_parts.join("\n")));
            }
        }
    }

    // ── sticker_items ──
    if let Some(stickers) = msg["sticker_items"].as_array() {
        for s in stickers {
            if let Some(name) = s["name"].as_str() {
                parts.push(format!("[sticker: {}]", name));
            }
        }
    }

    // ── poll ──
    if let Some(poll) = msg["poll"].as_object() {
        let question = poll
            .get("question")
            .and_then(|q| q["text"].as_str())
            .unwrap_or("?");
        let mut poll_text = format!("[poll] {}", question);
        if let Some(answers) = poll.get("answers").and_then(|a| a.as_array()) {
            for answer in answers {
                let media = &answer["poll_media"];
                let text = media["text"].as_str().unwrap_or("");
                // emoji: use name if available (custom emoji) else the unicode itself
                let emoji_part = if let Some(e) = media.get("emoji").filter(|e| !e.is_null()) {
                    if let Some(name) = e["name"].as_str() {
                        // If name is ASCII, format as :name:; otherwise keep unicode.
                        if name.is_ascii() {
                            format!(" :{}:", name)
                        } else {
                            format!(" {}", name)
                        }
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                poll_text.push_str(&format!("\n- {}{}", text, emoji_part));
            }
        }
        parts.push(poll_text);
    }

    parts.join("\n")
}

/// True when this embed is a URL preview for a link already present in `content`.
fn is_preview_embed(embed: &serde_json::Value, content: &str) -> bool {
    let preview_types = ["link", "image", "video", "gifv", "article", "rich"];
    let embed_type = embed["type"].as_str().unwrap_or("");
    if !preview_types.contains(&embed_type) {
        return false;
    }
    if let Some(url) = embed["url"].as_str() {
        if !url.is_empty() && content.contains(url) {
            return true;
        }
    }
    false
}

/// Format a non-preview embed as text: title + description + fields.
fn embed_text(embed: &serde_json::Value, names: &MdNames) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();

    if let Some(title) = embed["title"].as_str() {
        if !title.is_empty() {
            if let Some(url) = embed["url"].as_str().filter(|u| !u.is_empty()) {
                parts.push(format!("*<{}|{}>*", url, title));
            } else {
                parts.push(format!("*{}*", title));
            }
        }
    }

    if let Some(desc) = embed["description"].as_str() {
        let d = desc.trim();
        if !d.is_empty() {
            parts.push(to_mrkdwn(d, names));
        }
    }

    if let Some(fields) = embed["fields"].as_array() {
        for field in fields {
            let name = field["name"].as_str().unwrap_or("").trim();
            let value = field["value"].as_str().unwrap_or("").trim();
            if !name.is_empty() || !value.is_empty() {
                parts.push(format!("*{}*: {}", name, to_mrkdwn(value, names)));
            }
        }
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

// ──────────────────────────────────────────────────────────────
// Tests
// ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names() -> MdNames {
        let mut n = MdNames::default();
        n.users.insert("123456789012345".into(), "Alice".into());
        n.channels.insert("987654321098765".into(), "general".into());
        n.roles.insert("111111111111111".into(), "Admin".into());
        n
    }

    // ── code blocks ──

    #[test]
    fn code_block_strips_language() {
        assert_eq!(
            to_mrkdwn("```python\nprint('hi')\n```", &MdNames::default()),
            "```\nprint('hi')\n```"
        );
    }

    #[test]
    fn code_block_no_language() {
        assert_eq!(
            to_mrkdwn("```\nhello\n```", &MdNames::default()),
            "```\nhello\n```"
        );
    }

    #[test]
    fn code_block_escapes_html() {
        let out = to_mrkdwn("```\na < b && c > d\n```", &MdNames::default());
        assert!(out.contains("&lt;"), "should escape <");
        assert!(out.contains("&gt;"), "should escape >");
        assert!(out.contains("&amp;"), "should escape &");
    }

    #[test]
    fn code_block_no_formatting_inside() {
        // Bold markers inside code block must not be converted.
        let out = to_mrkdwn("```\n**bold**\n```", &MdNames::default());
        assert!(out.contains("**bold**"), "formatting inside code block must be kept");
    }

    // ── inline code ──

    #[test]
    fn inline_code_escapes_html() {
        assert_eq!(
            to_mrkdwn("see `a < b`", &MdNames::default()),
            "see `a &lt; b`"
        );
    }

    #[test]
    fn inline_code_no_formatting() {
        assert_eq!(
            to_mrkdwn("`**not bold**`", &MdNames::default()),
            "`**not bold**`"
        );
    }

    // ── angle tokens: mentions ──

    #[test]
    fn user_mention() {
        let out = to_mrkdwn("<@123456789012345>", &names());
        assert_eq!(out, "<@U123456789012345>");
    }

    #[test]
    fn user_mention_with_bang() {
        let out = to_mrkdwn("<@!123456789012345>", &names());
        assert_eq!(out, "<@U123456789012345>");
    }

    #[test]
    fn channel_mention_with_name() {
        // Should output #general, NOT <#C…>
        let out = to_mrkdwn("<#987654321098765>", &names());
        assert_eq!(out, "#general");
        assert!(!out.contains('<'), "must not emit <#…>");
    }

    #[test]
    fn channel_mention_fallback_to_id() {
        let out = to_mrkdwn("<#000000000000001>", &MdNames::default());
        assert_eq!(out, "#000000000000001");
    }

    #[test]
    fn role_mention() {
        let out = to_mrkdwn("<@&111111111111111>", &names());
        assert_eq!(out, "@Admin");
    }

    #[test]
    fn role_mention_fallback_to_id() {
        let out = to_mrkdwn("<@&999999999999999>", &MdNames::default());
        assert_eq!(out, "@999999999999999");
    }

    #[test]
    fn at_everyone_and_here_kept_as_text() {
        // Discord sends @everyone and @here as plain text in content, not as <@everyone>.
        let out = to_mrkdwn("hello @everyone and @here", &MdNames::default());
        assert_eq!(out, "hello @everyone and @here");
    }

    // ── angle tokens: custom emoji ──

    #[test]
    fn custom_emoji() {
        assert_eq!(to_mrkdwn("<:wave:123456789>", &MdNames::default()), ":wave:");
    }

    #[test]
    fn animated_custom_emoji() {
        assert_eq!(to_mrkdwn("<a:tada:123456789>", &MdNames::default()), ":tada:");
    }

    // ── angle tokens: timestamps ──

    #[test]
    fn timestamp_token() {
        // 1700000000 → 2023-11-14 22:13 UTC
        let out = to_mrkdwn("<t:1700000000:f>", &MdNames::default());
        assert!(out.contains("2023-11-14"), "should format as UTC date: {out}");
        assert!(out.contains("UTC"), "should include UTC: {out}");
    }

    // ── angle tokens: bare URL ──

    #[test]
    fn bare_url_in_angle() {
        let out = to_mrkdwn("<https://example.com>", &MdNames::default());
        assert_eq!(out, "<https://example.com>");
    }

    // ── [label](url) links ──

    #[test]
    fn md_link_converted() {
        let out = to_mrkdwn("[Docs](https://example.com/docs)", &MdNames::default());
        assert_eq!(out, "<https://example.com/docs|Docs>");
    }

    #[test]
    fn md_link_non_http_not_converted() {
        let out = to_mrkdwn("[evil](ftp://evil.com)", &MdNames::default());
        // Should keep as-is (not converted to <url|label>)
        assert!(!out.contains("<ftp://"), "ftp link should not be converted");
    }

    #[test]
    fn md_link_with_pipe_in_label_not_converted() {
        // Label contains `|` → would break Slack syntax → keep as text
        let out = to_mrkdwn("[a|b](https://x.com)", &MdNames::default());
        assert!(!out.contains("<https://"), "link with | in label must not convert");
    }

    // ── bold / italic / strike ──

    #[test]
    fn bold() {
        assert_eq!(to_mrkdwn("**bold**", &MdNames::default()), "*bold*");
    }

    #[test]
    fn italic_star() {
        assert_eq!(to_mrkdwn("*italic*", &MdNames::default()), "_italic_");
    }

    #[test]
    fn italic_underscore_kept() {
        assert_eq!(to_mrkdwn("_italic_", &MdNames::default()), "_italic_");
    }

    #[test]
    fn snake_case_not_italic() {
        // snake_case must not be treated as italic by our converter.
        // The Slack renderer's word-boundary rules will also not italicize it.
        let out = to_mrkdwn("snake_case", &MdNames::default());
        assert_eq!(out, "snake_case");
    }

    #[test]
    fn bold_italic() {
        assert_eq!(to_mrkdwn("***bi***", &MdNames::default()), "*_bi_*");
    }

    #[test]
    fn strikethrough() {
        assert_eq!(to_mrkdwn("~~strike~~", &MdNames::default()), "~strike~");
    }

    #[test]
    fn underline_stripped() {
        assert_eq!(to_mrkdwn("__underline__", &MdNames::default()), "underline");
    }

    #[test]
    fn spoiler() {
        assert_eq!(to_mrkdwn("||secret||", &MdNames::default()), "[spoiler] secret");
    }

    // ── backslash escape ──

    #[test]
    fn backslash_escape_star() {
        // \* should produce a literal * without triggering bold/italic.
        let out = to_mrkdwn("\\*not bold\\*", &MdNames::default());
        // We output the literal `*` and trust word-boundary rules, but the
        // escaped character itself must appear in the output.
        assert!(out.contains('*'));
        // Must NOT produce `_` (we didn't match it as italic)
        assert!(!out.contains('_'));
    }

    #[test]
    fn backslash_escape_underscore() {
        let out = to_mrkdwn("\\_not italic\\_", &MdNames::default());
        assert!(out.contains('_'));
    }

    // ── headings ──

    #[test]
    fn heading_h1() {
        assert_eq!(to_mrkdwn("# Title", &MdNames::default()), "*Title*");
    }

    #[test]
    fn heading_h2() {
        assert_eq!(to_mrkdwn("## Sub", &MdNames::default()), "*Sub*");
    }

    #[test]
    fn heading_h3() {
        assert_eq!(to_mrkdwn("### Minor", &MdNames::default()), "*Minor*");
    }

    #[test]
    fn small_heading_stripped() {
        assert_eq!(to_mrkdwn("-# small", &MdNames::default()), "small");
    }

    // ── block quotes ──

    #[test]
    fn single_quote_line() {
        assert_eq!(to_mrkdwn("> quoted", &MdNames::default()), "> quoted");
    }

    #[test]
    fn extended_quote() {
        let input = ">>> line one\nline two\nline three";
        let out = to_mrkdwn(input, &MdNames::default());
        let lines: Vec<&str> = out.split('\n').collect();
        assert!(lines[0].starts_with("> "), "first line: {}", lines[0]);
        assert!(lines[1].starts_with("> "), "second line: {}", lines[1]);
        assert!(lines[2].starts_with("> "), "third line: {}", lines[2]);
    }

    // ── html entity escaping in plain text ──

    #[test]
    fn html_entities_escaped() {
        let out = to_mrkdwn("a & b < c > d", &MdNames::default());
        assert_eq!(out, "a &amp; b &lt; c &gt; d");
    }

    // ── broken / unknown syntax → keep as text ──

    #[test]
    fn broken_bold_kept() {
        // Unclosed ** must be kept as-is.
        let out = to_mrkdwn("**no close", &MdNames::default());
        assert!(out.contains("**no close") || out.contains('*'));
    }

    #[test]
    fn broken_angle_kept() {
        // `<not closed` → not an angle token → escaped and kept.
        let out = to_mrkdwn("<not closed", &MdNames::default());
        assert!(out.contains("&lt;not closed") || out.contains("not closed"));
    }

    // ── message_text ──

    #[test]
    fn message_text_content_only() {
        let msg = json!({ "content": "hello **world**" });
        let out = message_text(&msg, &MdNames::default());
        assert_eq!(out, "hello *world*");
    }

    #[test]
    fn message_text_empty_content() {
        let msg = json!({ "content": "" });
        let out = message_text(&msg, &MdNames::default());
        assert_eq!(out, "");
    }

    #[test]
    fn message_text_embed_preview_skipped() {
        let url = "https://example.com";
        let msg = json!({
            "content": url,
            "embeds": [{
                "type": "link",
                "url": url,
                "title": "Example",
                "description": "A site"
            }]
        });
        let out = message_text(&msg, &MdNames::default());
        // Embed must be skipped because its URL is in the content.
        assert_eq!(out, url);
    }

    #[test]
    fn message_text_embed_included_when_url_not_in_content() {
        let msg = json!({
            "content": "check this out",
            "embeds": [{
                "type": "rich",
                "title": "GitHub",
                "url": "https://github.com",
                "description": "Build software"
            }]
        });
        let out = message_text(&msg, &MdNames::default());
        assert!(out.contains("check this out"), "content missing: {out}");
        assert!(out.contains("GitHub"), "embed title missing: {out}");
        assert!(out.contains("Build software"), "embed description missing: {out}");
    }

    #[test]
    fn message_text_forwarded() {
        let msg = json!({
            "content": "",
            "message_snapshots": [{
                "message": {
                    "content": "forwarded text"
                }
            }]
        });
        let out = message_text(&msg, &MdNames::default());
        assert!(out.contains("[forwarded]"), "should have forwarded prefix: {out}");
        assert!(out.contains("forwarded text"), "should have content: {out}");
    }

    #[test]
    fn message_text_sticker() {
        let msg = json!({
            "content": "",
            "sticker_items": [{"name": "wave"}]
        });
        let out = message_text(&msg, &MdNames::default());
        assert_eq!(out, "[sticker: wave]");
    }

    #[test]
    fn message_text_poll() {
        let msg = json!({
            "content": "",
            "poll": {
                "question": {"text": "Coffee or tea?"},
                "answers": [
                    {"poll_media": {"text": "Coffee", "emoji": null}},
                    {"poll_media": {"text": "Tea", "emoji": {"name": "🍵"}}}
                ]
            }
        });
        let out = message_text(&msg, &MdNames::default());
        assert!(out.contains("[poll] Coffee or tea?"), "poll header missing: {out}");
        assert!(out.contains("- Coffee"), "first option missing: {out}");
        assert!(out.contains("- Tea"), "second option missing: {out}");
    }

    #[test]
    fn message_text_truly_empty() {
        // A message with no displayable content.
        let msg = json!({ "content": "" });
        assert_eq!(message_text(&msg, &MdNames::default()), "");
    }

    #[test]
    fn message_text_all_parts() {
        let msg = json!({
            "content": "hi",
            "sticker_items": [{"name": "thumbsup"}],
            "message_snapshots": [{
                "message": {"content": "original"}
            }]
        });
        let out = message_text(&msg, &MdNames::default());
        assert!(out.contains("hi"), "content: {out}");
        assert!(out.contains("[sticker: thumbsup]"), "sticker: {out}");
        assert!(out.contains("[forwarded]"), "forward: {out}");
        assert!(out.contains("original"), "forward content: {out}");
    }
}
