//! Discord markdown and rich content as Slack mrkdwn (pure).
//!
//! Everything in a Discord message is untrusted text. The input is parsed once
//! into a list of atoms (`Doc`), never into a string with placeholders, so text
//! cannot pose as converter output: only `Doc::link`, `Doc::code` and user
//! mentions create `<…>` / backtick syntax, and every other character goes
//! through `escape_into`.
//!
//! The result targets `src/lib/slackMrkdwnCore.ts`, which only formats
//! `*bold*`, `_italic_` and `~strike~` at its own word boundaries. Emphasis is
//! written only where that renderer accepts it (dropped otherwise), and markers
//! Discord shows as text get a zero-width space in front so they stay text.

use serde_json::Value;
use std::collections::HashMap;

/// Display names for mentions, keyed by raw snowflake.
#[derive(Debug, Default, Clone)]
pub struct MdNames {
    pub users: HashMap<String, String>,
    pub channels: HashMap<String, String>,
    pub roles: HashMap<String, String>,
}

/// Discord markdown → Slack mrkdwn. Broken syntax stays as text. (`message_text`
/// is what a fetch uses.)
#[cfg(test)]
fn to_mrkdwn(content: &str, names: &MdNames) -> String {
    let mut doc = Doc::default();
    doc.markdown(content, names);
    doc.finish()
}

/// Text of a whole message: content, embeds, forwards, stickers and poll.
/// Empty when the message really has none of them.
pub fn message_text(msg: &Value, names: &MdNames) -> String {
    let mut doc = Doc::default();
    doc.message(msg, names);
    if let Some(snapshots) = msg["message_snapshots"].as_array() {
        for m in snapshots.iter().map(|s| &s["message"]) {
            if m.is_object() {
                doc.new_line();
                doc.text("[forwarded]");
                doc.message(m, names);
            }
        }
    }
    doc.finish().trim().to_string()
}

const ZWSP: char = '\u{200B}';
/// Stand-in for a backtick that would otherwise open or close a code span.
const FAKE_TICK: char = '\u{02CB}';
/// Discord caps names at 100 characters; keeps the output linear regardless.
const MAX_NAME_CHARS: usize = 100;
/// Component types: a button, a markdown text block.
const BUTTON: u64 = 2;
const TEXT_DISPLAY: u64 = 10;
/// Discord itself nests three levels.
const MAX_COMPONENT_DEPTH: usize = 8;
/// Longest `（…）` / `"…"` kept in a bare URL. An unclosed one is given back and
/// read again, so this also bounds the work.
const MAX_URL_GROUP: usize = 200;
const NONE: usize = usize::MAX;

// ── Characters ───────────────────────────────────────────────────────────────

/// Normalized line breaks, without control characters and without the
/// placeholder delimiters of the renderer (two private-use characters).
fn clean(s: &str) -> impl Iterator<Item = char> + '_ {
    let mut after_cr = false;
    s.chars().filter_map(move |c| {
        let lf_of_crlf = after_cr && c == '\n';
        after_cr = c == '\r';
        match c {
            '\n' if lf_of_crlf => None,
            '\r' | '\u{2028}' | '\u{2029}' => Some('\n'),
            '\n' | '\t' => Some(c),
            '\u{E000}' | '\u{E001}' => None,
            // Placeholder delimiters of the translation step.
            '⟦' => Some('〚'),
            '⟧' => Some('〛'),
            c if c.is_control() => None,
            c => Some(c),
        }
    })
}

/// The only way text gets into the output.
fn escape_into(out: &mut String, c: char) {
    match c {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        c => out.push(c),
    }
}

fn escape(chars: impl IntoIterator<Item = char>) -> String {
    let mut out = String::new();
    chars.into_iter().for_each(|c| escape_into(&mut out, c));
    out
}

/// JavaScript's `\s`.
fn is_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}'
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `OPEN_BEFORE` of the renderer (`& < > "` are entities there).
fn opens_after(c: char) -> bool {
    is_space(c) || "([{\"'“‘&<>".contains(c)
}

/// `CLOSE_AFTER` of the renderer.
fn closes_before(c: char) -> bool {
    is_space(c) || ".,!?;:)]}\"'”’-&<>".contains(c)
}

/// Invisible or direction-changing: can make a text read as something else.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{AD}' | '\u{34F}' | '\u{61C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
        | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{2800}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}'
        | '\u{FFF9}'..='\u{FFFB}')
}

/// Must be percent-encoded inside `<url|label>`.
fn is_unsafe_in_url(c: char) -> bool {
    is_space(c) || c.is_control() || is_invisible(c) || "<>|`\"\\".contains(c)
}

/// `host[:port]` with optional userinfo, when it needs no encoding. Stops at
/// the first bad character, so it is cheap on hostile input.
fn authority(after_scheme: &[char]) -> Option<&[char]> {
    let len = after_scheme
        .iter()
        .take_while(|c| !"/?#".contains(**c) && !is_unsafe_in_url(**c))
        .count();
    let ended = after_scheme.get(len).is_none_or(|c| "/?#".contains(*c));
    (len > 0 && ended).then(|| &after_scheme[..len])
}

fn scheme_len(url: &[char]) -> Option<usize> {
    ["https://", "http://"].iter().find_map(|s| {
        let matches =
            url.len() >= s.len() && s.chars().zip(url).all(|(a, b)| a == b.to_ascii_lowercase());
        matches.then_some(s.len())
    })
}

fn is_link_target(url: &[char]) -> bool {
    scheme_len(url).is_some_and(|n| authority(&url[n..]).is_some())
}

/// An http(s) URL that is safe inside `<…>` (not yet entity-escaped).
fn safe_url(url: &str) -> Option<String> {
    let url: Vec<char> = clean(url.trim()).collect();
    if !is_link_target(&url) {
        return None;
    }
    let mut out = String::with_capacity(url.len());
    for c in url {
        if is_unsafe_in_url(c) {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// Lowercase host of a `safe_url`.
fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    host.split(':').next().unwrap_or("").to_lowercase()
}

/// True when `label` contains a URL other than `url`, or something that reads
/// as an address on another host. Errs on the side of true: the real URL is
/// then shown.
fn misleads(label: &str, url: &str) -> bool {
    let mut foreign_slash = false;
    let plain: String = label
        .chars()
        // Variation selectors and tag characters.
        .filter(|c| !matches!(c, '\u{FE00}'..='\u{FE0F}' | '\u{E0000}'..='\u{E01EF}'))
        .map(|c| match c {
            '⁄' | '∕' | '／' | '⧸' | '╱' | '⟋' | '᜵' => {
                foreign_slash = true;
                '/'
            }
            '\\' | '＼' | '∖' | '⧵' | '﹨' => '/',
            '：' | '꞉' | '∶' | '︰' | '﹕' | 'ː' | '˸' | '։' | '׃' => ':',
            '．' | '․' | '﹒' | '·' | '‧' | '∙' | '⋅' | '•' | 'ꓸ' | '܁' | '܂' | '꘎' => {
                '.'
            }
            // Usual in running text too: a domain dot only before ASCII.
            '｡' | '︒' | '・' | '･' | '۔' | '٠' | '۰' => '。',
            '！'..='～' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            c => c,
        })
        .collect::<String>()
        .to_lowercase();
    if foreign_slash {
        return true;
    }
    if plain.contains("http:") || plain.contains("https:") {
        return label.trim_end_matches('/') != url.trim_end_matches('/');
    }
    let host = host_of(url);
    let punctuation = |c: char| c.is_ascii_punctuation();
    plain
        .split(|c: char| is_space(c) || "()[]{}<>\"'“”‘’「」『』（）,;、，|¦".contains(c))
        .any(|word| {
            let word = word.trim_start_matches(punctuation);
            if !word
                .split(|c: char| punctuation(c) && !".-_".contains(c))
                .any(looks_like_host)
            {
                return false;
            }
            let authority = word.split(['/', '?', '#']).next().unwrap_or("");
            let shown = authority.split(':').next().unwrap_or("");
            let shown = shown.trim_matches(punctuation);
            let bare = |h: &str| h.strip_prefix("www.").unwrap_or(h).to_string();
            // With a path, the label has to be the whole URL.
            let other_page = authority.len() < word.len() && {
                let url = url.split_once("://").map_or(url, |(_, rest)| rest);
                bare(label).trim_end_matches('/') != bare(url).trim_end_matches('/')
            };
            authority.contains('@') || bare(shown) != bare(&host) || other_page
        })
}

/// `www.…`, an IPv4 address, or labels ending in something like a TLD.
fn looks_like_host(word: &str) -> bool {
    let word = word.trim_matches(|c: char| c.is_ascii_punctuation() || c == '。');
    if word.starts_with("www.") || word.starts_with("www。") {
        return true;
    }
    let Some((at, dot)) = word.char_indices().rfind(|(_, c)| ".。".contains(*c)) else {
        return false;
    };
    let (head, tld) = (&word[..at], &word[at + dot.len_utf8()..]);
    if !head.ends_with(|c: char| !".。".contains(c)) {
        return false;
    }
    let ascii_only = dot == '。';
    let is_tld = tld.starts_with("xn--")
        || tld.chars().count() >= 2
            && tld
                .chars()
                .all(|c| c.is_ascii_alphabetic() || !ascii_only && !c.is_ascii());
    let parts: Vec<&str> = word.split(['.', '。']).collect();
    let is_ipv4 = parts.len() == 4 && parts.iter().all(|p| p.parse::<u8>().is_ok());
    is_tld || is_ipv4
}

// ── Document ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
enum Atom {
    /// Delimiter that turned out to be formatting.
    Dead,
    Char(char),
    /// Finished `<…>` token.
    Token(String),
    Code(String),
    Block(String),
    /// `> ` at a line start.
    Quote,
    Spoiler,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Bold,
    Italic,
    Strike,
}

const STYLES: [(Style, char); 3] = [
    (Style::Bold, '*'),
    (Style::Italic, '_'),
    (Style::Strike, '~'),
];

#[derive(Debug, Clone, Copy)]
struct Span {
    style: Style,
    start: usize,
    end: usize,
}

/// Output piece: an atom, or an emphasis marker written by the converter.
#[derive(Debug, PartialEq)]
enum Piece {
    Atom(Atom),
    Mark(char),
}

#[derive(Default)]
struct Doc {
    atoms: Vec<Atom>,
    spans: Vec<Span>,
}

impl Doc {
    fn push(&mut self, c: char) {
        self.atoms.push(Atom::Char(c));
    }

    fn text(&mut self, s: &str) {
        self.atoms.extend(clean(s).map(Atom::Char));
    }

    /// Start a new line unless the document is still empty.
    fn new_line(&mut self) {
        if !self.atoms.is_empty() {
            self.push('\n');
        }
    }

    fn bold(&mut self, f: impl FnOnce(&mut Doc)) {
        let start = self.atoms.len();
        f(self);
        self.spans.push(Span {
            style: Style::Bold,
            start,
            end: self.atoms.len(),
        });
    }

    fn markdown(&mut self, s: &str, names: &MdNames) {
        let chars: Vec<char> = clean(s).collect();
        let tables = Tables::new(&chars);
        Parser::new(self, &chars, &tables, names, false).run(0, chars.len());
    }

    /// The only way a link gets into the output. False (nothing written) when
    /// the URL is not a safe http(s) one. A label that reads as another address
    /// is written as text next to the real URL.
    fn link(&mut self, url: &str, label: &str) -> bool {
        let Some(url) = safe_url(url) else {
            return false;
        };
        let target = escape(url.chars());
        let label: String = clean(label)
            .filter(|c| !is_invisible(*c))
            .map(|c| match c {
                '\n' => ' ',
                '|' => '¦',
                '`' => FAKE_TICK,
                c => c,
            })
            .collect();
        let label = label.trim();
        if label.is_empty() || label == url {
            self.atoms.push(Atom::Token(format!("<{target}>")));
        } else if misleads(label, &url) {
            self.text(label);
            self.text(" (");
            self.atoms.push(Atom::Token(format!("<{target}>")));
            self.push(')');
        } else {
            let label = escape(label.chars());
            self.atoms.push(Atom::Token(format!("<{target}|{label}>")));
        }
        true
    }

    fn code(&mut self, body: &[char], block: bool) {
        if block {
            let triple = body.windows(3).any(|w| w == ['`'; 3]);
            let body = escape(body.iter().map(|&c| match c {
                '`' if triple => FAKE_TICK,
                c => c,
            }));
            self.atoms.push(Atom::Block(format!("```\n{body}\n```")));
        } else {
            let body = escape(body.iter().map(|&c| match c {
                '`' => FAKE_TICK,
                '\n' => ' ',
                c => c,
            }));
            self.atoms.push(Atom::Code(format!("`{body}`")));
        }
    }

    // ── Rich content ──

    fn message(&mut self, msg: &Value, names: &MdNames) {
        let before = self.atoms.len();
        let content = msg["content"].as_str().unwrap_or("").trim();
        if !content.is_empty() {
            self.new_line();
            self.markdown(content, names);
        }
        for embed in items(&msg["embeds"]) {
            if !is_preview(embed, content) {
                self.embed(embed, names);
            }
        }
        let stickers = match &msg["sticker_items"] {
            Value::Array(a) => a.as_slice(),
            _ => items(&msg["stickers"]),
        };
        for name in stickers.iter().filter_map(|s| s["name"].as_str()) {
            self.new_line();
            self.text("[sticker: ");
            self.text(name);
            self.push(']');
        }
        if msg["poll"].is_object() {
            self.poll(&msg["poll"]);
        }
        let components = items(&msg["components"]);
        self.components(components, names, 0);
        if self.atoms.len() == before && !components.is_empty() {
            self.new_line();
            self.text("[embed]");
        }
    }

    /// Text displays and link buttons, in containers and sections too.
    fn components(&mut self, components: &[Value], names: &MdNames, depth: usize) {
        for c in components {
            let content = field(c, "content");
            if c["type"] == TEXT_DISPLAY && !content.is_empty() {
                self.new_line();
                self.markdown(content, names);
            }
            let url = field(c, "url");
            if c["type"] == BUTTON && !url.is_empty() {
                self.new_line();
                let label = field(c, "label");
                if !self.link(url, label) {
                    self.text(label);
                }
            }
            if depth < MAX_COMPONENT_DEPTH {
                self.components(items(&c["components"]), names, depth + 1);
                self.components(std::slice::from_ref(&c["accessory"]), names, depth + 1);
            }
        }
    }

    fn embed(&mut self, embed: &Value, names: &MdNames) {
        let title = field(embed, "title");
        let url = field(embed, "url");
        let description = field(embed, "description");
        let before = self.atoms.len();
        if !title.is_empty() {
            self.new_line();
            let label = visible_text(title, names);
            self.bold(|d| {
                if !d.link(url, &label) {
                    d.text(&label);
                }
            });
        }
        if !description.is_empty() {
            self.new_line();
            self.markdown(description, names);
        }
        for f in items(&embed["fields"]) {
            let name = field(f, "name").trim_end_matches(':');
            let value = field(f, "value");
            if name.is_empty() && value.is_empty() {
                continue;
            }
            self.new_line();
            if !name.is_empty() {
                let name = visible_text(name, names);
                self.bold(|d| d.text(&name));
                let block = value.contains('\n') || value.starts_with(['>', '#', '`']);
                self.text(match value {
                    "" => "",
                    _ if block => "\n",
                    _ => ": ",
                });
            }
            self.markdown(value, names);
        }
        if self.atoms.len() > before {
            return;
        }
        // Nothing but decoration: still show that something was sent.
        let author = field(&embed["author"], "name");
        let footer = field(&embed["footer"], "text");
        for (text, link) in [(author, field(&embed["author"], "url")), (footer, "")] {
            if !text.is_empty() {
                self.new_line();
                if !self.link(link, text) {
                    self.text(text);
                }
            }
        }
        if self.atoms.len() == before {
            self.new_line();
            if !self.link(url, "") {
                self.text("[embed]");
            }
        }
    }

    fn poll(&mut self, poll: &Value) {
        self.new_line();
        self.text("[poll] ");
        self.text(field(&poll["question"], "text"));
        for media in items(&poll["answers"]).iter().map(|a| &a["poll_media"]) {
            self.text("\n- ");
            let emoji = field(&media["emoji"], "name");
            if !emoji.is_empty() {
                let custom = !media["emoji"]["id"].is_null();
                self.text(&if custom {
                    format!(":{emoji}: ")
                } else {
                    format!("{emoji} ")
                });
            }
            self.text(field(media, "text"));
        }
    }

    // ── Output ──

    fn finish(self) -> String {
        let pieces = self.layout();
        // Right to left: whether a literal marker would open emphasis depends
        // on a later one that closes it, including any space inserted there.
        let mut guard = vec![false; pieces.len()];
        let mut closable = [false; 3];
        for i in (0..pieces.len()).rev() {
            let prev = i.checked_sub(1).map(|p| &pieces[p]);
            let next = pieces.get(i + 1);
            let (c, literal) = match &pieces[i] {
                Piece::Atom(Atom::Char('\n')) => {
                    closable = [false; 3];
                    continue;
                }
                // The renderer also takes an escaped `>` as a quote.
                Piece::Atom(Atom::Char('>')) => {
                    guard[i] = matches!(prev, None | Some(Piece::Atom(Atom::Char('\n'))));
                    continue;
                }
                Piece::Atom(Atom::Char(c)) => (*c, true),
                Piece::Mark(c) => (*c, false),
                _ => continue,
            };
            let Some(m) = STYLES.iter().position(|s| s.1 == c) else {
                continue;
            };
            let solid = |p: Option<&Piece>| match p {
                None | Some(Piece::Atom(Atom::Quote)) => false,
                Some(Piece::Atom(Atom::Char(x))) => !is_space(*x) && *x != c,
                Some(Piece::Mark(x)) => *x != c,
                Some(_) => true,
            };
            guard[i] = literal && closable[m] && solid(next) && opens(prev);
            closable[m] |= (guard[i] || solid(prev)) && closes(next);
        }
        let mut out = String::new();
        for (piece, guarded) in pieces.iter().zip(guard) {
            if guarded {
                out.push(ZWSP);
            }
            match piece {
                Piece::Mark(c) => out.push(*c),
                Piece::Atom(Atom::Char(c)) => escape_into(&mut out, *c),
                Piece::Atom(Atom::Token(s) | Atom::Code(s) | Atom::Block(s)) => out.push_str(s),
                Piece::Atom(Atom::Quote) => out.push_str("> "),
                Piece::Atom(Atom::Dead | Atom::Spoiler) => {}
            }
        }
        out
    }

    /// Final atoms with the emphasis markers the renderer will accept.
    fn layout(self) -> Vec<Piece> {
        let (mut atoms, spans) = self.compact();
        hide_stray_ticks(&mut atoms);
        let n = atoms.len();
        let blank = |a: &Atom| match a {
            Atom::Char(c) => is_space(*c),
            Atom::Quote => true,
            _ => false,
        };
        // Nearest non-blank atom at or after i; end of the last one before i.
        let mut solid_from = vec![n; n + 1];
        let mut solid_to = vec![0; n + 1];
        let mut line_end = vec![n; n + 1];
        for i in (0..n).rev() {
            solid_from[i] = if blank(&atoms[i]) {
                solid_from[i + 1]
            } else {
                i
            };
            line_end[i] = if atoms[i] == Atom::Char('\n') {
                i
            } else {
                line_end[i + 1]
            };
        }
        for i in 0..n {
            solid_to[i + 1] = if blank(&atoms[i]) { solid_to[i] } else { i + 1 };
        }

        let mut marks: Vec<Option<char>> = vec![None; n + 1];
        for (style, marker) in STYLES {
            let mut literal = vec![0usize; n + 1];
            for i in 0..n {
                literal[i + 1] = literal[i] + usize::from(atoms[i] == Atom::Char(marker));
            }
            // The renderer works line by line.
            let mut parts = Vec::new();
            for span in spans.iter().filter(|s| s.style == style) {
                let mut from = span.start;
                while from < span.end {
                    let to = line_end[from].min(span.end);
                    let (start, end) = (solid_from[from], solid_to[to]);
                    if start < end {
                        parts.push((start, end));
                    }
                    from = to + 1;
                }
            }
            parts.sort_by_key(|&(start, end)| (start, std::cmp::Reverse(end)));
            let mut done = 0;
            for (start, end) in parts {
                let before = start.checked_sub(1).map(|i| &atoms[i]);
                if start >= done
                    && literal[start] == literal[end]
                    && marks[start].is_none()
                    && marks[end].is_none()
                    && atom_opens(before)
                    && atom_closes(atoms.get(end))
                    && !starts_emoji(&atoms[end..])
                {
                    marks[start] = Some(marker);
                    marks[end] = Some(marker);
                    done = end;
                }
            }
        }

        let mut out = Vec::with_capacity(n);
        for (i, atom) in atoms.into_iter().enumerate() {
            out.extend(marks[i].map(Piece::Mark));
            out.push(Piece::Atom(atom));
        }
        out.extend(marks[n].map(Piece::Mark));
        out
    }

    fn compact(self) -> (Vec<Atom>, Vec<Span>) {
        let mut at = Vec::with_capacity(self.atoms.len() + 1);
        let mut atoms = Vec::with_capacity(self.atoms.len());
        for a in self.atoms {
            at.push(atoms.len());
            match a {
                Atom::Dead => {}
                Atom::Spoiler => atoms.extend("[spoiler] ".chars().map(Atom::Char)),
                a => atoms.push(a),
            }
        }
        at.push(atoms.len());
        let spans = self.spans.into_iter().map(|s| Span {
            start: at[s.start],
            end: at[s.end],
            ..s
        });
        (atoms, spans.collect())
    }
}

fn atom_opens(prev: Option<&Atom>) -> bool {
    match prev {
        Some(Atom::Char(c)) => opens_after(*c),
        _ => true,
    }
}

fn atom_closes(next: Option<&Atom>) -> bool {
    match next {
        Some(Atom::Char(c)) => closes_before(*c),
        _ => true,
    }
}

fn opens(prev: Option<&Piece>) -> bool {
    match prev {
        Some(Piece::Mark(_)) => false,
        Some(Piece::Atom(a)) => atom_opens(Some(a)),
        None => true,
    }
}

fn closes(next: Option<&Piece>) -> bool {
    match next {
        Some(Piece::Mark(_)) => false,
        Some(Piece::Atom(a)) => atom_closes(Some(a)),
        None => true,
    }
}

/// `:name…` may become an emoji before emphasis is applied, and an emoji is
/// not a boundary.
fn starts_emoji(atoms: &[Atom]) -> bool {
    matches!(atoms, [Atom::Char(':'), Atom::Char(c), ..]
        if c.is_ascii_lowercase() || c.is_ascii_digit() || "_+-'".contains(*c))
}

/// Replace literal backticks that would pair up with any other backtick.
fn hide_stray_ticks(atoms: &mut [Atom]) {
    // (start, length) of literal runs, grouped per line.
    let mut lines: Vec<(usize, Vec<(usize, usize)>)> = vec![(0, Vec::new())];
    let mut fences = 0;
    let mut i = 0;
    while i < atoms.len() {
        let line = lines.last_mut().expect("never empty");
        match atoms[i] {
            Atom::Char('\n') => lines.push((0, Vec::new())),
            Atom::Code(_) => line.0 += 1,
            Atom::Block(_) => {
                line.0 += 1;
                fences += 1;
            }
            Atom::Char('`') => {
                let len = atoms[i..]
                    .iter()
                    .take_while(|a| **a == Atom::Char('`'))
                    .count();
                line.0 += 1;
                line.1.push((i, len));
                fences += usize::from(len >= 3);
                i += len;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    for (on_line, runs) in lines {
        for (start, len) in runs {
            let alone = on_line == 1 && (len < 3 || (len < 6 && fences == 1));
            if !alone {
                atoms[start..start + len].fill(Atom::Char(FAKE_TICK));
            }
        }
    }
}

// ── Rich content helpers ─────────────────────────────────────────────────────

fn items(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// Trimmed string field; bots use zero-width spaces for "empty".
fn field<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key]
        .as_str()
        .unwrap_or("")
        .trim_matches(|c: char| is_space(c) || c == ZWSP)
}

/// One-line markdown reduced to the text a reader sees.
fn visible_text(s: &str, names: &MdNames) -> String {
    let chars: Vec<char> = clean(s).collect();
    let tables = Tables::new(&chars);
    label_text(&chars, &tables, names, 0, chars.len())
}

fn label_text(c: &[char], t: &Tables, names: &MdNames, from: usize, to: usize) -> String {
    let mut doc = Doc::default();
    Parser::new(&mut doc, c, t, names, true).run(from, to);
    let (atoms, _) = doc.compact();
    atoms
        .into_iter()
        .filter_map(|a| match a {
            Atom::Char(c) => Some(c),
            _ => None,
        })
        .collect()
}

/// Only a preview of a link that is already in the content. Bots and webhooks
/// send `rich` embeds, so one of those also has to add no text of its own.
fn is_preview(embed: &Value, content: &str) -> bool {
    let url = field(embed, "url").trim_end_matches('/');
    let linked = !url.is_empty()
        && content.match_indices(url).any(|(i, _)| {
            let rest = &content[i + url.len()..];
            let rest = rest.strip_prefix('/').unwrap_or(rest);
            !rest.starts_with(|c: char| c.is_alphanumeric() || "/?#&=%_-.".contains(c))
                || rest
                    .strip_prefix('.')
                    .is_some_and(|r| !r.starts_with(char::is_alphanumeric))
        });
    if !linked {
        return false;
    }
    match embed["type"].as_str() {
        Some("link" | "image" | "video" | "gifv" | "article") => true,
        Some("rich") => {
            items(&embed["fields"]).is_empty()
                && content.contains(field(embed, "title"))
                && content.contains(field(embed, "description"))
        }
        _ => false,
    }
}

// ── Parser ───────────────────────────────────────────────────────────────────

/// Matching positions computed once, so no construct scans ahead repeatedly.
struct Tables {
    /// `<` → its `>` (same line, no other `<` between).
    angle: Vec<usize>,
    /// `[` → its `]` (same line, nested).
    bracket: Vec<usize>,
    /// `(` → its `)` (no whitespace between, nested).
    paren: Vec<usize>,
    /// Start of a backtick run → start of the next run of the same length.
    tick: Vec<usize>,
    /// First "```" at or after each position.
    fence: Vec<usize>,
    /// First whitespace at or after each position (or the end).
    space: Vec<usize>,
    /// First character other than ` ` at or after each position (or the end).
    after_blanks: Vec<usize>,
    /// An odd number of `"` comes before this position on its line.
    in_quotes: Vec<bool>,
    /// First `")` / `')` at or after each position, on the same line.
    double_quote: Vec<usize>,
    single_quote: Vec<usize>,
}

impl Tables {
    fn new(c: &[char]) -> Tables {
        let n = c.len();
        let mut t = Tables {
            angle: vec![NONE; n],
            bracket: vec![NONE; n],
            paren: vec![NONE; n],
            tick: vec![NONE; n],
            fence: vec![NONE; n + 2],
            space: vec![n; n + 1],
            after_blanks: vec![n; n + 1],
            in_quotes: vec![false; n + 1],
            double_quote: vec![NONE; n + 1],
            single_quote: vec![NONE; n + 1],
        };
        let (mut open_angle, mut brackets, mut parens) = (None, Vec::new(), Vec::new());
        let mut last_run: HashMap<usize, usize> = HashMap::new();
        let mut escaped = false;
        let mut i = 0;
        while i < n {
            let was_escaped = std::mem::take(&mut escaped);
            if is_space(c[i]) {
                parens.clear();
            }
            match c[i] {
                '\\' => escaped = !was_escaped,
                '\n' => {
                    open_angle = None;
                    brackets.clear();
                }
                '<' => open_angle = Some(i),
                '>' => {
                    if let Some(o) = open_angle.take() {
                        t.angle[o] = i;
                    }
                }
                '[' if !was_escaped => brackets.push(i),
                ']' if !was_escaped => {
                    if let Some(o) = brackets.pop() {
                        t.bracket[o] = i;
                    }
                }
                '(' => parens.push(i),
                ')' => {
                    if let Some(o) = parens.pop() {
                        t.paren[o] = i;
                    }
                }
                '`' => {
                    let len = run_len(c, i, n);
                    if let Some(prev) = last_run.insert(len, i) {
                        t.tick[prev] = i;
                    }
                    i += len;
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
        for (i, &x) in c.iter().enumerate() {
            t.in_quotes[i + 1] = x != '\n' && (t.in_quotes[i] != (x == '"'));
        }
        for i in (0..n).rev() {
            t.space[i] = if is_space(c[i]) { i } else { t.space[i + 1] };
            t.after_blanks[i] = if c[i] == ' ' {
                t.after_blanks[i + 1]
            } else {
                i
            };
            let before_paren = c.get(i + 1) == Some(&')');
            for (table, quote) in [(&mut t.double_quote, '"'), (&mut t.single_quote, '\'')] {
                table[i] = match c[i] {
                    '\n' => NONE,
                    x if x == quote && before_paren => i,
                    _ => table[i + 1],
                };
            }
        }
        for i in (0..n.saturating_sub(2)).rev() {
            t.fence[i] = if c[i..i + 3] == ['`'; 3] {
                i
            } else {
                t.fence[i + 1]
            };
        }
        t
    }
}

fn bracket_step(c: char, open: char, close: char) -> isize {
    isize::from(c == open) - isize::from(c == close)
}

fn run_len(c: &[char], i: usize, end: usize) -> usize {
    c[i..end].iter().take_while(|x| **x == c[i]).count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Strong,
    Star,
    Underline,
    Underscore,
    Strike,
    Spoiler,
}

/// Open delimiter: its atoms are `at..start`.
#[derive(Debug, Clone, Copy)]
struct Open {
    kind: Kind,
    at: usize,
    start: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuoteMode {
    Off,
    Line,
    Rest,
}

struct Parser<'a> {
    doc: &'a mut Doc,
    c: &'a [char],
    t: &'a Tables,
    names: &'a MdNames,
    /// Parsing a link label: plain characters only, no tokens or line syntax.
    label: bool,
    /// At most one entry per kind, so it never grows past six.
    stack: Vec<Open>,
    heading: Option<usize>,
    quote: QuoteMode,
    end: usize,
}

impl<'a> Parser<'a> {
    fn new(
        doc: &'a mut Doc,
        c: &'a [char],
        t: &'a Tables,
        names: &'a MdNames,
        label: bool,
    ) -> Self {
        Parser {
            doc,
            c,
            t,
            names,
            label,
            stack: Vec::new(),
            heading: None,
            quote: QuoteMode::Off,
            end: 0,
        }
    }

    fn get(&self, i: usize) -> Option<char> {
        (i < self.end).then(|| self.c[i])
    }

    fn starts_with(&self, i: usize, s: &str) -> bool {
        s.chars()
            .enumerate()
            .all(|(k, x)| self.get(i + k) == Some(x))
    }

    fn run(&mut self, from: usize, to: usize) {
        self.end = to;
        let mut i = from;
        let mut line_start = !self.label;
        while i < to {
            if std::mem::take(&mut line_start) {
                i = self.line_start(i);
                continue;
            }
            let c = self.c[i];
            i = match c {
                '\n' => {
                    self.end_heading();
                    self.doc.push(if self.label { ' ' } else { '\n' });
                    line_start = !self.label;
                    i + 1
                }
                '\\' => match self.get(i + 1) {
                    Some(x) if !x.is_ascii_alphanumeric() && !is_space(x) => {
                        self.doc.push(x);
                        i + 2
                    }
                    _ => self.literal(i, 1),
                },
                '`' => self.code(i),
                '<' => self.angle(i),
                '[' if !self.label => self.masked_link(i),
                'h' | 'H' => self.bare_url(i),
                '*' | '_' | '~' | '|' => self.delimiter(i),
                _ => self.literal(i, 1),
            };
        }
        self.end_heading();
    }

    fn literal(&mut self, i: usize, len: usize) -> usize {
        for k in i..i + len {
            self.doc.push(self.c[k]);
        }
        i + len
    }

    fn end_heading(&mut self) {
        if let Some(start) = self.heading.take() {
            self.stack.clear();
            self.doc.spans.push(Span {
                style: Style::Bold,
                start,
                end: self.doc.atoms.len(),
            });
        }
    }

    fn line_start(&mut self, mut i: usize) -> usize {
        let mode = if self.quote == QuoteMode::Rest {
            QuoteMode::Rest
        } else if self.starts_with(i, ">>> ") {
            i += 4;
            QuoteMode::Rest
        } else if self.starts_with(i, "> ") {
            i += 2;
            QuoteMode::Line
        } else {
            QuoteMode::Off
        };
        if mode != self.quote {
            self.stack.clear();
            self.quote = mode;
        }
        if mode != QuoteMode::Off {
            self.doc.atoms.push(Atom::Quote);
        }
        if self.starts_with(i, "-# ") {
            self.stack.clear();
            return i + 3;
        }
        if self.get(i) == Some('#') {
            let level = run_len(self.c, i, self.end);
            if level <= 3 && self.get(i + level) == Some(' ') {
                self.stack.clear();
                self.heading = Some(self.doc.atoms.len());
                return i + level + 1;
            }
        }
        i
    }

    fn code(&mut self, i: usize) -> usize {
        // Before measuring the run: one long run can hold many blocks.
        if self.starts_with(i, "```") {
            if let Some((from, to)) = self.block(i) {
                self.put_code(from, to, true);
                return to + 3;
            }
        }
        let len = run_len(self.c, i, self.end);
        let close = self.t.tick[i];
        if close != NONE && close + len <= self.end {
            self.put_code(i + len, close, false);
            return close + len;
        }
        self.literal(i, len)
    }

    /// Body range of the code block opening at `i`; the range ends at the
    /// closing fence.
    fn block(&self, i: usize) -> Option<(usize, usize)> {
        let mut from = i + 3;
        let lang = self.c[from..self.end]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || "_+-.#".contains(**c))
            .count();
        if lang > 0 && self.get(from + lang) == Some('\n') {
            from += lang;
        }
        while self.get(from) == Some('\n') {
            from += 1;
        }
        self.get(from)?;
        let close = self.t.fence[from + 1];
        (close != NONE && close + 3 <= self.end).then_some((from, close))
    }

    fn put_code(&mut self, from: usize, to: usize, block: bool) {
        let mut body: Vec<char> = self.c[from..to].to_vec();
        if self.quote == QuoteMode::Line {
            // The `> ` of the following lines belongs to the quote.
            let text: String = body.iter().collect();
            let text = text.replace("\n> ", "\n");
            let first = if block { text.strip_prefix("> ") } else { None };
            body = first.unwrap_or(&text).chars().collect();
        }
        if block {
            while body.last() == Some(&'\n') {
                body.pop();
            }
        } else if body.contains(&'`') {
            body = String::from_iter(body).trim().chars().collect();
        }
        if self.label {
            self.doc.atoms.extend(body.into_iter().map(Atom::Char));
        } else {
            self.doc.code(&body, block);
        }
    }

    fn angle(&mut self, i: usize) -> usize {
        let close = self.t.angle[i];
        if close != NONE && close < self.end {
            let inner: String = self.c[i + 1..close].iter().collect();
            if self.token(&inner) {
                return close + 1;
            }
        }
        self.literal(i, 1)
    }

    fn named(&mut self, sigil: char, id: &str, name: Option<&String>) {
        let name: String = match name {
            Some(n) => clean(n)
                .filter(|c| *c != '\n')
                .take(MAX_NAME_CHARS)
                .collect(),
            None => id.to_string(),
        };
        self.doc.push(sigil);
        self.doc.text(&name);
    }

    /// Known `<…>` token; false leaves it to be shown as typed.
    fn token(&mut self, inner: &str) -> bool {
        let is_id = |s: &str| (1..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
        let names = self.names;
        if let Some(id) = inner.strip_prefix("@&").filter(|s| is_id(s)) {
            self.named('@', id, names.roles.get(id));
        } else if let Some(id) = inner.strip_prefix('#').filter(|s| is_id(s)) {
            self.named('#', id, names.channels.get(id));
        } else if let Some(id) = inner
            .strip_prefix("@!")
            .or_else(|| inner.strip_prefix('@'))
            .filter(|s| is_id(s))
        {
            if self.label {
                self.named('@', id, names.users.get(id));
            } else {
                self.doc.atoms.push(Atom::Token(format!("<@U{id}>")));
            }
        } else if let Some(rest) = inner.strip_prefix("t:") {
            let (secs, style) = rest.split_once(':').unwrap_or((rest, "f"));
            let at = secs
                .parse()
                .ok()
                .filter(|_| style.len() == 1)
                .and_then(|s| chrono::DateTime::from_timestamp(s, 0));
            let Some(at) = at else { return false };
            self.doc.text(&at.format("%Y-%m-%d %H:%M UTC").to_string());
        } else if scheme_len(&inner.chars().take(8).collect::<Vec<_>>()).is_some() {
            if inner.contains(is_space) {
                return false;
            }
            if self.label {
                self.doc.text(inner);
            } else {
                return self.doc.link(inner, "");
            }
        } else {
            let emoji = inner.strip_prefix('a').unwrap_or(inner).strip_prefix(':');
            match emoji.and_then(|s| s.split_once(':')) {
                Some((name, id)) if is_id(id) && !name.is_empty() && name.chars().all(is_word) => {
                    self.doc.text(&format!(":{name}:"));
                }
                _ => return false,
            }
        }
        true
    }

    /// `[label](url)`, `[label](<url>)`, each with an optional `"title"`.
    fn masked_link(&mut self, i: usize) -> usize {
        self.try_masked_link(i)
            .unwrap_or_else(|| self.literal(i, 1))
    }

    /// Cheap checks come first: a failed attempt must not cost more than the
    /// characters it can never look at again.
    fn try_masked_link(&mut self, i: usize) -> Option<usize> {
        let close = self.t.bracket[i];
        if close == NONE || close >= self.end || self.get(close + 1) != Some('(') {
            return None;
        }
        let open = close + 1;
        let (from, to, next) = if self.get(open + 1) == Some('<') {
            let gt = self.t.angle[open + 1];
            if gt == NONE || gt >= self.end {
                return None;
            }
            (open + 2, gt, self.after_target(gt + 1)?)
        } else {
            match self.t.paren[open] {
                NONE => {
                    let space = self.t.space[open];
                    (open + 1, space, self.after_target(space)?)
                }
                paren => (open + 1, paren, paren + 1),
            }
        };
        if next > self.end
            || self.c[i + 1..close].iter().all(|c| is_space(*c))
            || !is_link_target(&self.c[from..to])
        {
            return None;
        }
        let url: String = self.c[from..to].iter().collect();
        if url.contains(is_space) {
            return None;
        }
        let label = label_text(self.c, self.t, self.names, i + 1, close);
        self.doc.link(&url, &label).then_some(next)
    }

    /// End of `)` or ` "title")` at `i`.
    fn after_target(&self, i: usize) -> Option<usize> {
        if self.get(i) == Some(')') {
            return Some(i + 1);
        }
        if !self.get(i).is_some_and(|c| c == ' ') {
            return None;
        }
        let i = self.t.after_blanks[i];
        let ends = match self.get(i)? {
            '"' => &self.t.double_quote,
            '\'' => &self.t.single_quote,
            _ => return None,
        };
        let end = ends[i + 1];
        (end != NONE).then(|| end + 2)
    }

    fn bare_url(&mut self, i: usize) -> usize {
        let Some(scheme) = scheme_len(&self.c[i..self.end]) else {
            return self.literal(i, 1);
        };
        if i > 0 && self.c[i - 1].is_ascii_alphanumeric() {
            return self.literal(i, 1);
        }
        let url = self.scan_url(i, i + scheme);
        let end = url.last().map_or(i + scheme, |c| c.1);
        let mut text: String = self.c[i..i + scheme].iter().collect();
        text.extend(url.iter().map(|c| c.0));
        if self.label || !self.doc.link(&text, "") {
            self.doc.text(&text);
        }
        end
    }

    /// Characters of a bare URL after its scheme, each with the position behind
    /// it in the source (escapes are resolved).
    fn scan_url(&self, start: usize, first: usize) -> Vec<(char, usize)> {
        let quoted = self.t.in_quotes[start];
        let mut url: Vec<(char, usize)> = Vec::new();
        let mut in_path = false;
        // Unclosed `（` / `"`: the URL ends in front of them.
        let (mut wide, mut wide_at, mut quote_at) = (0usize, 0, None);
        let mut at = first;
        while let Some(mut c) = self.get(at) {
            let open = if wide > 0 { Some(wide_at) } else { quote_at };
            if open.is_some_and(|o| url.len() - o > MAX_URL_GROUP) {
                break;
            }
            let mut next = at + 1;
            if c == '\\' {
                match self
                    .get(next)
                    .filter(|x| in_path && x.is_ascii_punctuation())
                {
                    Some(x) => (c, next) = (x, next + 1),
                    None => break,
                }
            } else if self.closes_open(at) {
                break;
            }
            let joins = |x: Option<char>| x.is_some_and(|x| !x.is_ascii());
            match c {
                '"' if in_path && !quoted => {
                    quote_at = if quote_at.is_none() {
                        Some(url.len())
                    } else {
                        None
                    };
                }
                // Part of an emoji or of a word, not hiding anything.
                '\u{200C}' | '\u{200D}'
                    if in_path && joins(url.last().map(|u| u.0)) && joins(self.get(next)) => {}
                '（' if in_path => {
                    if wide == 0 {
                        wide_at = url.len();
                    }
                    wide += 1;
                }
                '）' if wide > 0 => wide -= 1,
                c if is_unsafe_in_url(c) => break,
                // CJK punctuation ends a URL in running text.
                c if wide == 0 && "、。，．！？：；「」『』（）【】《》〈〉“”…".contains(c) => {
                    break
                }
                _ => {}
            }
            in_path |= "/?#".contains(c);
            url.push((c, next));
            at = next;
        }
        if wide > 0 {
            url.truncate(wide_at);
        }
        url.truncate(quote_at.unwrap_or(usize::MAX));
        // Trailing punctuation and unbalanced brackets belong to the sentence.
        let balance =
            |open, close| -> isize { url.iter().map(|u| bracket_step(u.0, open, close)).sum() };
        let (mut round, mut square) = (balance('(', ')'), balance('[', ']'));
        while let Some((c, _)) = url.last() {
            match c {
                ')' if round < 0 => round += 1,
                ']' if square < 0 => square += 1,
                '.' | ',' | ':' | ';' | '!' | '?' | '\'' | '’' => {}
                _ => break,
            }
            url.pop();
        }
        url
    }

    /// A delimiter at `i` ends formatting that was opened before this URL.
    fn closes_open(&self, i: usize) -> bool {
        let c = self.c[i];
        let double = self.get(i + 1) == Some(c);
        self.stack.iter().any(|o| match o.kind {
            Kind::Strong => c == '*' && double,
            Kind::Star => c == '*' && !double,
            Kind::Underline => c == '_' && double,
            Kind::Underscore => c == '_' && !self.get(i + 1).is_some_and(is_word),
            Kind::Strike => c == '~' && double,
            Kind::Spoiler => c == '|' && double,
        })
    }

    fn delimiter(&mut self, i: usize) -> usize {
        let len = run_len(self.c, i, self.end);
        let (one, two) = match self.c[i] {
            '*' => (Some(Kind::Star), Kind::Strong),
            '_' => (Some(Kind::Underscore), Kind::Underline),
            '~' => (None, Kind::Strike),
            _ => (None, Kind::Spoiler),
        };
        let position = |p: &Self, k| p.stack.iter().position(|o| o.kind == k);
        let run = (i, i + len);
        match (len, one) {
            (1, Some(one)) => self.apply(one, 1, run),
            (2, _) => self.apply(two, 2, run),
            (3, Some(one)) => {
                // Innermost first when closing; bold outermost when opening.
                if position(self, one) > position(self, two) {
                    self.apply(one, 1, run);
                    self.apply(two, 2, run);
                } else {
                    self.apply(two, 2, run);
                    self.apply(one, 1, run);
                }
            }
            (4, _) if position(self, two).is_some() => {
                self.apply(two, 2, run);
                self.apply(two, 2, run);
            }
            _ => {
                self.literal(i, len);
            }
        }
        i + len
    }

    /// Close `kind`, else open it, else keep the delimiter as text.
    fn apply(&mut self, kind: Kind, width: usize, run: (usize, usize)) {
        let prev = run.0.checked_sub(1).map(|p| self.c[p]);
        let next = self.get(run.1);
        let here = self.doc.atoms.len();
        let existing = self.stack.iter().position(|o| o.kind == kind);
        if let Some(k) = existing.filter(|k| here > self.stack[*k].start) {
            let can_close = match kind {
                Kind::Star | Kind::Strike => !prev.is_some_and(is_space),
                Kind::Underscore => !next.is_some_and(is_word),
                _ => true,
            };
            if can_close {
                self.close(k);
                return;
            }
        }
        let can_open = match kind {
            Kind::Star | Kind::Strike => next.is_some_and(|c| !is_space(c)),
            Kind::Underscore => !prev.is_some_and(is_word) && next.is_some_and(|c| !is_space(c)),
            _ => next.is_some(),
        };
        if can_open {
            if let Some(k) = existing {
                self.stack.remove(k);
            }
            self.stack.push(Open {
                kind,
                at: here,
                start: here + width,
            });
        }
        let c = self.c[run.0];
        (0..width).for_each(|_| self.doc.push(c));
    }

    fn close(&mut self, k: usize) {
        let open = self.stack[k];
        self.doc.atoms[open.at..open.start].fill(Atom::Dead);
        // Delimiters opened inside are unmatched, except those of the same run
        // (`***a** b*`), which go on around this one.
        let mut edge = open.start;
        let mut kept: Vec<Open> = self.stack.drain(k..).skip(1).collect();
        kept.retain(|o| {
            let same_run = o.at == edge;
            if same_run {
                edge = o.start;
            }
            same_run
        });
        self.stack.extend(kept);
        let style = match open.kind {
            Kind::Strong => Style::Bold,
            Kind::Star | Kind::Underscore => Style::Italic,
            Kind::Strike => Style::Strike,
            Kind::Underline => return,
            Kind::Spoiler => {
                self.doc.atoms[open.at] = Atom::Spoiler;
                return;
            }
        };
        self.doc.spans.push(Span {
            style,
            start: open.start,
            end: self.doc.atoms.len(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{Duration, Instant};

    fn names() -> MdNames {
        let one = |id: &str, name: &str| HashMap::from([(id.to_string(), name.to_string())]);
        let mut n = MdNames {
            users: one("123456789012345", "Alice"),
            channels: one("987654321098765", "general"),
            roles: one("111111111111111", "Admin"),
        };
        n.channels
            .insert("1".into(), "<!channel>\u{E000}0\u{E001}".into());
        n.roles.insert("1".into(), "<!channel>".into());
        n
    }

    /// `markdown_vectors.json`: every `mrkdwn` was checked against the real
    /// renderer (`mrkdwnToHtml`).
    #[test]
    fn shared_vectors() {
        let vectors: Vec<Value> =
            serde_json::from_str(include_str!("markdown_vectors.json")).unwrap();
        assert!(vectors.len() > 60);
        for v in vectors {
            let input = v["discord"].as_str().unwrap();
            assert_eq!(to_mrkdwn(input, &names()), v["mrkdwn"], "{input:?}");
        }
    }

    #[test]
    fn typed_placeholders_never_reach_the_output() {
        let pua = "\u{E000}0\u{E001}";
        let code = format!("`{}`", "x".repeat(1_200));
        let input = format!("{code}{}", pua.repeat(1_000));
        let out = to_mrkdwn(&input, &names());
        assert!(out.len() <= input.len());
        let msg = json!({
            "content": pua,
            "embeds": [{
                "title": pua, "url": format!("https://x.test/{pua}"), "description": pua,
                "fields": [{ "name": pua, "value": pua }]
            }],
            "sticker_items": [{ "name": pua }],
            "poll": {
                "question": { "text": pua },
                "answers": [{ "poll_media": { "text": pua, "emoji": { "name": pua } } }]
            },
            "message_snapshots": [{ "message": { "content": format!("<#1> {pua}") } }]
        });
        for out in [out, message_text(&msg, &names())] {
            assert!(!out.contains(['\u{E000}', '\u{E001}']), "{out:?}");
        }
    }

    #[test]
    fn secondary_fields_are_escaped() {
        let text = |v: Value| message_text(&v, &names());
        assert_eq!(
            text(json!({ "embeds": [{ "title": "x> <!channel>", "url": "https://safe.test" }] })),
            "*<https://safe.test|x&gt; &lt;!channel&gt;>*"
        );
        assert_eq!(
            text(json!({ "embeds": [{ "title": "a|b", "url": "https://safe.test/?a=1&b=<c>" }] })),
            "*<https://safe.test/?a=1&amp;b=%3Cc%3E|a¦b>*"
        );
        for url in [
            "javascript:alert(1)",
            "https://",
            "https://a b.test",
            "https://evil.test|https://safe.test",
            "https://x.test\\@evil.test",
        ] {
            let out = text(json!({ "embeds": [{ "title": "bad", "url": url }] }));
            assert_eq!(out, "*bad*", "{url}");
        }
        assert_eq!(
            text(json!({ "embeds": [{ "fields": [
                { "name": "<!here>", "value": "<@U1>" },
                { "name": "Log:", "value": "> a" },
                { "name": "\u{200B}", "value": "v" },
            ] }] })),
            "*&lt;!here&gt;*: &lt;@U1&gt;\n*Log*\n> a\nv"
        );
        assert_eq!(
            text(json!({ "sticker_items": [{ "name": "<@U123>" }] })),
            "[sticker: &lt;@U123&gt;]"
        );
        assert_eq!(
            text(json!({ "poll": {
                "question": { "text": "<!channel>" },
                "answers": [
                    { "poll_media": { "text": "*a*", "emoji": { "id": null, "name": "🍵" } } },
                    { "poll_media": { "text": "b", "emoji": { "id": "1", "name": "cat" } } },
                ]
            } })),
            "[poll] &lt;!channel&gt;\n- 🍵 \u{200B}*a*\n- :cat: b"
        );
    }

    #[test]
    fn only_real_previews_are_dropped() {
        let with = |content: &str, embed: Value| {
            message_text(&json!({ "content": content, "embeds": [embed] }), &names())
        };
        let url = "https://x.test";
        for kind in ["link", "image", "video", "gifv", "article"] {
            let embed = json!({ "type": kind, "url": "https://x.test/", "title": "T" });
            assert_eq!(with(url, embed), "<https://x.test>", "{kind}");
        }
        assert_eq!(
            with(url, json!({ "type": "rich", "url": url })),
            "<https://x.test>"
        );
        assert_eq!(
            with(
                url,
                json!({
                    "type": "rich", "url": url, "title": "Important",
                    "fields": [{ "name": "A", "value": "B" }]
                })
            ),
            "<https://x.test>\n*<https://x.test|Important>*\n*A*: B"
        );
        // Another page of the same site is not the linked one.
        assert_eq!(
            with(
                "https://x.test/other",
                json!({ "type": "link", "url": url, "title": "T" })
            ),
            "<https://x.test/other>\n*<https://x.test|T>*"
        );
    }

    #[test]
    fn forwards_and_empty_messages() {
        let text = |v: Value| message_text(&v, &names());
        assert_eq!(
            text(json!({
                "content": "hi",
                "message_snapshots": [{ "message": {
                    "content": "> q\n**b**",
                    "embeds": [{ "description": "d" }]
                } }]
            })),
            "hi\n[forwarded]\n> q\n*b*\nd"
        );
        for empty in [
            json!({}),
            json!(null),
            json!({ "content": " \n", "embeds": [], "components": [], "poll": null }),
            json!({ "content": 1, "embeds": "x", "message_snapshots": [{}] }),
        ] {
            assert_eq!(text(empty), "");
        }
        // Backticks of separate parts must not pair up.
        assert_eq!(
            text(json!({ "content": "```a", "embeds": [{ "description": "```b" }] })),
            "ˋˋˋa\nˋˋˋb"
        );
    }

    #[test]
    fn messages_with_content_are_never_empty() {
        let text = |v: Value| message_text(&v, &names());
        let embed = |e: Value| text(json!({ "embeds": [e] }));
        assert_eq!(
            embed(json!({ "author": { "name": "Bot <1>", "url": "https://x.test" } })),
            "<https://x.test|Bot &lt;1&gt;>"
        );
        assert_eq!(
            embed(json!({
                "author": { "name": "A", "url": "javascript:x" },
                "footer": { "text": "<!here>" }
            })),
            "A\n&lt;!here&gt;"
        );
        assert_eq!(
            embed(json!({ "image": { "url": "https://x.test/a.png" } })),
            "[embed]"
        );
        assert_eq!(
            embed(json!({ "url": "https://x.test" })),
            "<https://x.test>"
        );
        // Decoration is left out when there is real text.
        assert_eq!(
            embed(json!({ "description": "d", "footer": { "text": "f" } })),
            "d"
        );

        let display = |s: &str| json!({ "type": 10, "content": s });
        assert_eq!(
            text(json!({ "components": [
                display("# T"),
                { "type": 17, "components": [
                    { "type": 9, "components": [display("<!channel> **b**")], "accessory": {} },
                    { "type": 14 }
                ] }
            ] })),
            "*T*\n&lt;!channel&gt; *b*"
        );
        assert_eq!(
            text(json!({ "content": "a", "components": [
                { "type": 1, "components": [
                    { "type": 2, "label": "Open", "url": "https://x.test/a" },
                    { "type": 2, "label": "bank.com", "url": "https://evil.test" },
                    { "type": 2, "label": "Run", "custom_id": "1" }
                ] },
                { "type": 9, "components": [display("t")],
                  "accessory": { "type": 2, "label": "<b>", "url": "discord://x" } }
            ] })),
            "a\n<https://x.test/a|Open>\nbank.com (<https://evil.test>)\nt\n&lt;b&gt;"
        );
        let only_media = json!([{ "type": 12, "items": [] }]);
        assert_eq!(text(json!({ "components": only_media })), "[embed]");
        assert_eq!(
            text(json!({ "content": "a", "components": only_media })),
            "a"
        );
        let mut deep = display("deep");
        for _ in 0..50 {
            deep = json!({ "type": 17, "components": [deep] });
        }
        assert_eq!(text(json!({ "components": [deep] })), "[embed]");
    }

    #[test]
    fn embed_titles_cannot_hide_the_target() {
        for title in [
            "https:\u{200B}//safe.test",
            "https:⁄⁄safe.test",
            "www.bank.com",
            "safe.test/login",
        ] {
            let msg = json!({ "embeds": [{ "title": title, "url": "https://evil.test" }] });
            let out = message_text(&msg, &names());
            assert!(out.ends_with(" (<https://evil.test>)*"), "{out:?}");
        }
        let msg = json!({ "embeds": [{ "title": "\u{2800}", "url": "https://evil.test" }] });
        assert_eq!(message_text(&msg, &names()), "*<https://evil.test>*");
    }

    #[test]
    fn nested_link_brackets_stay_linear() {
        for (open, close) in [
            ("[a](", ")"),
            ("[", "](https://x.test)"),
            ("[ ](https://x/", ")"),
            ("[a](", " "),
        ] {
            // The fastest of a few runs, so a busy machine does not matter.
            let fastest = |n: usize| {
                let input = open.repeat(n) + &close.repeat(n);
                let run = || {
                    let started = Instant::now();
                    to_mrkdwn(&input, &names());
                    started.elapsed()
                };
                (0..5).map(|_| run()).min().unwrap()
            };
            let (small, large) = (fastest(2_500), fastest(20_000));
            // 8 times the input: about 8 times the work, 64 if quadratic.
            assert!(large < small * 24, "{open:?}: {small:?} -> {large:?}");
        }
    }

    #[test]
    fn hostile_input_stays_linear() {
        for unit in [
            "[",
            "*",
            "<",
            "`",
            "_",
            "~",
            "|",
            "(",
            "](",
            "[a](",
            "*a ",
            "**a",
            "_a ",
            "`a",
            "``a`",
            "<h",
            ">",
            "\\",
            "[[a](https://x/",
            "***a* ",
            "# *a\n",
            ">>> \n",
            "||a||",
            "```",
            "```a\n",
            "[a](https://x \"",
            "[a](https://x/ \"t ",
            "[a](https://|",
            "[ ](https://x/",
            "[a](<https://x.",
            "https://|",
            "https://x.test/（",
            "https://x.test/\"",
            "https://x.test/\"a\" （",
            "https://x.test/a ",
            "<@1>",
            "é*",
            "語`",
        ] {
            let input = unit.repeat(32_000 / unit.len() + 1);
            let started = Instant::now();
            let out = to_mrkdwn(&input, &names());
            assert!(started.elapsed() < Duration::from_secs(1), "{unit:?}");
            assert!(out.len() <= input.len() * 5, "{unit:?}: {}", out.len());
        }
    }
}
