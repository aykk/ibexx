//! The web: search it, and read a page.
//!
//! A search is handed to the model's provider. A page is fetched here, on the
//! person's own machine, so it is the page as their browser would get it: the
//! provider's own fetcher handed back old copies of some pages, one time in
//! three for one address. Either way a model reads the material in a request
//! of its own and only its answer, with the pages it rests on, comes back
//! into the conversation. The gate asks before anything goes out, as for any
//! call that reaches the network.

use crate::effects::Effect;
use crate::model::{Found, Lookup, Model, Page, PageBody};
use crate::tools::{base64, Registry, Returned, Spent, Tool, ToolCtx};
use anyhow::{anyhow, bail, Result};
use regex::{Captures, Regex};
use serde_json::{json, Value};
use std::io::Read;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use url::Url;

/// The most of a page that is downloaded.
pub const MAX_PAGE_BYTES: usize = 5_000_000;
/// The most of a page's text that a model is given, about 40,000 tokens. A
/// longer page is cut here and the model is told.
pub const MAX_PAGE_CHARS: usize = 160_000;
const USER_AGENT: &str = "Mozilla/5.0 (compatible; ibexx)";
const ACCEPT: &str = "text/html,application/xhtml+xml,text/plain,application/pdf;q=0.9,*/*;q=0.5";

/// Offer the web tools, when the model's provider can look things up.
pub fn register(tools: &mut Registry, model: &Arc<dyn Model>) {
    if !model.can_look_up() {
        return;
    }
    tools.register(Arc::new(WebSearch {
        model: model.clone(),
    }));
    tools.register(Arc::new(WebFetch {
        model: model.clone(),
    }));
}

pub struct WebSearch {
    pub model: Arc<dyn Model>,
}

pub struct WebFetch {
    pub model: Arc<dyn Model>,
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    let text = args
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if text.is_empty() {
        bail!("`{key}` is missing");
    }
    Ok(text)
}

/// The answer, then the pages it rests on.
fn returned(found: Found) -> Returned {
    let mut text = found.text;
    if !found.failed && !found.sources.is_empty() {
        text.push_str("\n\nSources:");
        for (url, title) in &found.sources {
            if title.is_empty() {
                text.push_str(&format!("\n- {url}"));
            } else {
                text.push_str(&format!("\n- {title}: {url}"));
            }
        }
    }
    Returned {
        text,
        image: None,
        spent: Some(Spent {
            usage: found.usage,
            searches: found.searches,
            model: found.model,
        }),
        failed: found.failed,
    }
}

impl Tool for WebSearch {
    fn name(&self) -> &str {
        "web_search"
    }
    fn description(&self) -> &str {
        "Search the web and get back what the pages say, with their addresses. Use it for what you do not know or what may have changed since you were trained: versions, prices, news, documentation. Ask one clear question per call, in full words. In your reply to the person, give the addresses you relied on."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "What to find out, as a question or a few clear words."}
            },
            "required": ["query"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Network
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        self.run_full(ctx, args).map(|returned| returned.text)
    }
    fn run_full(&self, _ctx: &ToolCtx, args: &Value) -> Result<Returned> {
        let query = text_arg(args, "query")?;
        self.model
            .look_up(Lookup::Search { query })?
            .map(returned)
            .ok_or_else(|| anyhow!("this model's provider cannot search the web"))
    }
}

impl Tool for WebFetch {
    fn name(&self) -> &str {
        "web_fetch"
    }
    fn description(&self) -> &str {
        "Read one web page or PDF and get the answer to a question about it. The page is fetched from this machine, as it is now, so an address on this machine or its network works too. Give the full address and say what you want to know from the page. A page that is drawn by JavaScript may come back nearly empty. In your reply to the person, give the address."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": {"type": "string", "description": "The full address, starting with https:// or http://."},
                "question": {"type": "string", "description": "What you want to know from the page."}
            },
            "required": ["url", "question"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Network
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        self.run_full(ctx, args).map(|returned| returned.text)
    }
    fn run_full(&self, _ctx: &ToolCtx, args: &Value) -> Result<Returned> {
        let url = text_arg(args, "url")?;
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            bail!("`url` has to start with https:// or http://");
        }
        let question = text_arg(args, "question")?;
        let page = match fetch(url) {
            Ok(page) => page,
            Err(error) => {
                // not a failure: the agent is told where the page went, and
                // a call for that address is asked about under its own name
                let elsewhere = error.downcast::<Elsewhere>()?;
                return Ok(Returned {
                    text: elsewhere.to_string(),
                    image: None,
                    spent: None,
                    failed: false,
                });
            }
        };
        self.model
            .look_up(Lookup::Read {
                page: &page,
                question,
            })?
            .map(returned)
            .ok_or_else(|| anyhow!("this model's provider cannot read web pages"))
    }
}

/// How many times a page may send the reader on, within its own site.
const MAX_REDIRECTS: usize = 8;

/// A page that sent the reader on to another site. It is not followed: the
/// person agreed to the address they were shown, and the gate never saw the
/// new one. A call for it is asked about like any other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elsewhere {
    pub from: String,
    pub to: String,
}

impl std::fmt::Display for Elsewhere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} redirects to another site: {}\nIt was not followed. To read that page, call web_fetch with its address.",
            self.from, self.to
        )
    }
}

impl std::error::Error for Elsewhere {}

/// Whether two addresses are on one site: the same host, a leading `www.`
/// aside, and the same port unless both leave it to their scheme, as a move
/// from http to https does.
pub fn same_site(a: &str, b: &str) -> bool {
    match (Url::parse(a), Url::parse(b)) {
        (Ok(a), Ok(b)) => on_one_site(&a, &b),
        _ => false,
    }
}

fn on_one_site(a: &Url, b: &Url) -> bool {
    let host = |url: &Url| {
        url.host_str().map(|host| {
            let host = host.trim_end_matches('.');
            host.strip_prefix("www.").unwrap_or(host).to_string()
        })
    };
    let ports = (a.port().is_none() && b.port().is_none())
        || a.port_or_known_default() == b.port_or_known_default();
    host(a).is_some() && host(a) == host(b) && ports
}

/// Get a page from where it lives and make it into something a model can
/// read: text for a web page or a text file, the file itself for a PDF. A
/// redirect is followed within the site that was asked; one that leaves it
/// comes back as [`Elsewhere`].
pub fn fetch(url: &str) -> Result<Page> {
    // redirects are followed here, one at a time, so each can be looked at
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30))
        .redirects(0)
        .user_agent(USER_AGENT)
        .build();
    // parsed once, by the parser the request is made with: an address read
    // one way here and another way there could be judged to stay and then leave
    let mut at = Url::parse(url).map_err(|error| anyhow!("{url} is not an address: {error}"))?;
    let mut hops = 0;
    let response = loop {
        let response = match agent.request_url("GET", &at).set("accept", ACCEPT).call() {
            Ok(response) => response,
            Err(ureq::Error::Status(code, _)) => bail!("{at} answered HTTP {code}"),
            Err(other) => bail!("could not reach {at}: {other}"),
        };
        let moved = matches!(response.status(), 301 | 302 | 303 | 307 | 308);
        let Some(location) = response.header("location").filter(|_| moved) else {
            break response;
        };
        let next = at
            .join(location.trim())
            .ok()
            .filter(|next| matches!(next.scheme(), "http" | "https"))
            .ok_or_else(|| anyhow!("{at} redirects to `{location}`, which is not a web address"))?;
        if !on_one_site(&at, &next) {
            return Err(anyhow::Error::new(Elsewhere {
                from: url.to_string(),
                to: next.to_string(),
            }));
        }
        hops += 1;
        if hops > MAX_REDIRECTS {
            bail!("{url} redirected more than {MAX_REDIRECTS} times and never arrived");
        }
        at = next;
    };
    let url = at.as_str();
    let landed = response.get_url().to_string();
    let kind = response.content_type().to_ascii_lowercase();
    let mut charset = response.header("content-type").and_then(named_charset);
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_PAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| anyhow!("{url} broke off while it was read: {error}"))?;
    let too_long = bytes.len() > MAX_PAGE_BYTES;
    bytes.truncate(MAX_PAGE_BYTES);

    if kind == "application/pdf" || bytes.starts_with(b"%PDF-") {
        if too_long {
            bail!(
                "{url} is a PDF of more than {} MB, which is too large to read",
                MAX_PAGE_BYTES / 1_000_000
            );
        }
        return Ok(Page {
            url: landed,
            title: String::new(),
            body: PageBody::Pdf(base64(&bytes)),
        });
    }
    let texty = kind.starts_with("text/")
        || ["json", "xml", "yaml", "toml", "javascript", "x-sh"]
            .iter()
            .any(|word| kind.contains(word));
    if !texty && (bytes.contains(&0) || std::str::from_utf8(&bytes).is_err()) {
        bail!("{url} is {kind}, which cannot be read as text");
    }
    let html = kind == "text/html" || kind == "application/xhtml+xml";
    if html && charset.is_none() {
        // the server did not say. the page may, near its top.
        let top = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
        static META: OnceLock<Regex> = OnceLock::new();
        charset = pattern(&META, r"(?is)<meta\b[^>]*>")
            .find_iter(&top)
            .find_map(|meta| named_charset(meta.as_str()));
    }
    let (raw, undecoded) = decoded(&bytes, charset.as_deref());
    let (title, mut text) = if html {
        html_to_text(&raw, &landed)
    } else {
        (String::new(), raw)
    };
    if let Some(name) = undecoded {
        // garbled letters with no word about why would be taken for the page's own
        text = format!(
            "[This page is written in the encoding {name}, which is not decoded here. Letters outside plain English may be wrong.]\n\n{text}"
        );
    }
    let all = text.chars().count();
    if all > MAX_PAGE_CHARS || too_long {
        let kept: String = text.chars().take(MAX_PAGE_CHARS).collect();
        text = format!(
            "{kept}\n\n[The page goes on. It was cut here, after {} of its {}{} characters.]",
            MAX_PAGE_CHARS.min(all),
            if too_long { "more than " } else { "" },
            all
        );
    }
    if text.trim().is_empty() {
        bail!("{url} came back with no text. A page drawn by JavaScript reads like that.");
    }
    Ok(Page {
        url: landed,
        title,
        body: PageBody::Text(text),
    })
}

fn pattern(cell: &'static OnceLock<Regex>, source: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(source).expect("a pattern in web.rs"))
}

/// A web page as plain text, with its title. Menus, scripts and styling go;
/// headings, lists, table rows and the targets of links stay, since a reader
/// may be asked for an address on the page.
pub fn html_to_text(html: &str, base: &str) -> (String, String) {
    static TITLE: OnceLock<Regex> = OnceLock::new();
    static DROP: OnceLock<Regex> = OnceLock::new();
    static LINK: OnceLock<Regex> = OnceLock::new();
    static HEADING: OnceLock<Regex> = OnceLock::new();
    static ITEM: OnceLock<Regex> = OnceLock::new();
    static CELL: OnceLock<Regex> = OnceLock::new();
    static BREAK: OnceLock<Regex> = OnceLock::new();
    static TAG: OnceLock<Regex> = OnceLock::new();
    static SPACES: OnceLock<Regex> = OnceLock::new();
    static PRE: OnceLock<Regex> = OnceLock::new();
    static GAPS: OnceLock<Regex> = OnceLock::new();

    let title = pattern(&TITLE, r"(?is)<title\b[^>]*>(.*?)</title\s*>")
        .captures(html)
        .map(|found| tidy_line(&decode(&found[1])))
        .unwrap_or_default();
    // what is not the page's words: code, styling, drawings, menus, comments
    let text = pattern(
        &DROP,
        r"(?is)<script\b.*?</script\s*>|<style\b.*?</style\s*>|<noscript\b.*?</noscript\s*>|<svg\b.*?</svg\s*>|<template\b.*?</template\s*>|<head\b.*?</head\s*>|<nav\b.*?</nav\s*>|<!--.*?-->",
    )
    .replace_all(html, " ");
    // a block of code keeps its lines and its indentation: they are set
    // aside as marks here and put back at the end
    let text = pattern(&PRE, r"(?is)<pre\b[^>]*>(.*?)</pre\s*>").replace_all(
        &text,
        |found: &Captures<'_>| {
            let kept: String = found[1]
                .chars()
                .map(|c| match c {
                    '\n' => KEPT_LINE,
                    ' ' => KEPT_SPACE,
                    '\t' => KEPT_TAB,
                    '\r' => ' ',
                    other => other,
                })
                .collect();
            format!("<pre>{kept}</pre>")
        },
    );
    // everywhere else the lines of the source mean nothing, as in a browser:
    // a line break comes from a tag
    let text = pattern(&GAPS, r"\s+").replace_all(&text, " ");
    // a tag begins with a letter, a slash, `!` or `?`. a `<` before anything
    // else is a less-than sign in the words, as a browser shows it: taken for
    // a tag, it swallowed everything up to the next `>`.
    let tag = pattern(&TAG, r"(?s)</?[a-zA-Z][^>]*>|<[!?][^>]*>");
    // a link keeps its target, written out in full
    let text = pattern(
        &LINK,
        r#"(?is)<a\b[^>]*?\bhref\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))[^>]*>(.*?)</a\s*>"#,
    )
    .replace_all(&text, |found: &Captures<'_>| {
        let href = found
            .get(1)
            .or_else(|| found.get(2))
            .or_else(|| found.get(3))
            .map_or("", |m| m.as_str());
        let words = tidy_line(&tag.replace_all(&found[4], " "));
        match (words.is_empty(), absolute(base, &decode(href))) {
            (true, _) => " ".to_string(),
            (false, Some(url)) if url != words => format!("[{words}]({url})"),
            (false, _) => words,
        }
    });
    let text = pattern(&HEADING, r"(?i)<h([1-6])\b[^>]*>")
        .replace_all(&text, |found: &Captures<'_>| {
            format!("\n\n{} ", "#".repeat(found[1].parse().unwrap_or(1)))
        });
    let text = pattern(&ITEM, r"(?i)<li\b[^>]*>").replace_all(&text, "\n- ");
    let text = pattern(&CELL, r"(?i)</t[dh]\s*>").replace_all(&text, " | ");
    let text = pattern(
        &BREAK,
        r"(?i)<(?:br|hr|tr|dt|dd)\b[^>]*>|</h[1-6]\s*>|</?(?:p|div|section|article|header|footer|main|aside|ul|ol|table|pre|blockquote|dl|form|figure|figcaption|details|summary)\b[^>]*>",
    )
    .replace_all(&text, "\n");
    let text = tag.replace_all(&text, "");
    let text = decode(&text);
    // one blank line at most between two lines of words
    let spaces = pattern(&SPACES, r"[ \t\u{a0}]+");
    let mut out = String::with_capacity(text.len());
    let mut blank = true;
    for line in text.lines() {
        let line = spaces.replace_all(line, " ");
        let line = line.trim();
        if line.is_empty() {
            if !blank {
                out.push('\n');
            }
            blank = true;
        } else {
            out.push_str(line);
            out.push('\n');
            blank = false;
        }
    }
    let out = out
        .trim()
        .replace(KEPT_LINE, "\n")
        .replace(KEPT_SPACE, " ")
        .replace(KEPT_TAB, "\t");
    (title, out)
}

/// Marks that stand for a line break, a space and a tab inside a block of
/// code while the rest of the page has its white space tidied.
const KEPT_LINE: char = '\u{1}';
const KEPT_SPACE: char = '\u{2}';
const KEPT_TAB: char = '\u{3}';

fn tidy_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The full address a link on a page points at, or nothing for a link that
/// is not an address to read: a jump within the page, a script, a mail link.
fn absolute(base: &str, href: &str) -> Option<String> {
    let href = href.trim();
    let lower = href.to_ascii_lowercase();
    if href.is_empty()
        || href.starts_with('#')
        || ["javascript:", "mailto:", "data:", "tel:"]
            .iter()
            .any(|scheme| lower.starts_with(scheme))
    {
        return None;
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(href.to_string());
    }
    let (scheme, rest) = base.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if let Some(same_scheme) = href.strip_prefix("//") {
        return Some(format!("{scheme}://{same_scheme}"));
    }
    let path = rest[host.len()..].split(['?', '#']).next().unwrap_or("");
    let path = if path.is_empty() { "/" } else { path };
    if href.starts_with('?') {
        // only the query changes: the page stays the same
        return Some(format!("{scheme}://{host}{path}{href}"));
    }
    let cut = href.find(['?', '#']).unwrap_or(href.len());
    let (target, tail) = href.split_at(cut);
    let joined = if target.starts_with('/') {
        target.to_string()
    } else {
        // beside the page it is on
        let folder = path.rfind('/').map_or("/", |at| &path[..=at]);
        format!("{folder}{target}")
    };
    Some(format!("{scheme}://{host}{}{tail}", without_dots(&joined)))
}

/// A path with its `.` and `..` steps worked out, as a browser does before
/// it asks for the page.
fn without_dots(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "." => {}
            ".." => {
                // never above the top
                if parts.len() > 1 {
                    parts.pop();
                }
            }
            other => parts.push(other),
        }
    }
    let mut out = parts.join("/");
    if !out.starts_with('/') {
        out.insert(0, '/');
    }
    // a path that ends in a step names a folder
    if (path.ends_with("/.") || path.ends_with("/..")) && !out.ends_with('/') {
        out.push('/');
    }
    out
}

/// The encoding a `content-type` line or a page's own `<meta>` names.
fn named_charset(text: &str) -> Option<String> {
    static CHARSET: OnceLock<Regex> = OnceLock::new();
    pattern(&CHARSET, r#"(?i)charset\s*=\s*["']?([a-z0-9_\-]+)"#)
        .captures(text)
        .map(|found| found[1].to_ascii_lowercase())
}

/// A page's bytes as text, and the name of its encoding when that is one
/// this does not decode. UTF-8 is taken as UTF-8 whatever the page says of
/// itself, since servers mislabel it often. Windows-1252 and Latin-1, the old
/// encodings of western pages, are decoded. The rest are read as UTF-8 with
/// the loss that brings, and the caller says so in the text.
fn decoded(bytes: &[u8], charset: Option<&str>) -> (String, Option<String>) {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return (text.to_string(), None);
    }
    match charset {
        Some("windows-1252" | "cp1252" | "iso-8859-1" | "iso8859-1" | "latin1" | "l1") => {
            // the upper range that Latin-1 leaves empty and Windows-1252 fills
            const UPPER: [char; 32] = [
                '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}',
                '\u{2021}', '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}',
                '\u{17d}', '\u{8f}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}',
                '\u{2022}', '\u{2013}', '\u{2014}', '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}',
                '\u{153}', '\u{9d}', '\u{17e}', '\u{178}',
            ];
            let text = bytes
                .iter()
                .map(|&byte| match byte {
                    0x80..=0x9f => UPPER[(byte - 0x80) as usize],
                    other => other as char,
                })
                .collect();
            (text, None)
        }
        Some("utf-8" | "utf8" | "us-ascii" | "ascii") | None => {
            (String::from_utf8_lossy(bytes).into_owned(), None)
        }
        Some(other) => (
            String::from_utf8_lossy(bytes).into_owned(),
            Some(other.to_string()),
        ),
    }
}

/// Turn the `&amp;` kind of spelling back into the character it stands for.
fn decode(text: &str) -> String {
    static ENTITY: OnceLock<Regex> = OnceLock::new();
    pattern(
        &ENTITY,
        r"&(#[xX][0-9a-fA-F]{1,6}|#[0-9]{1,7}|[a-zA-Z][a-zA-Z0-9]{1,10});",
    )
    .replace_all(text, |found: &Captures<'_>| {
        let name = &found[1];
        let numbered =
            if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(digits) = name.strip_prefix('#') {
                digits.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                None
            };
        if let Some(character) = numbered {
            return character.to_string();
        }
        let named = match name {
            "amp" => "&",
            "lt" => "<",
            "gt" => ">",
            "quot" => "\"",
            "apos" => "'",
            "nbsp" => " ",
            "mdash" => "\u{2014}",
            "ndash" => "\u{2013}",
            "hellip" => "\u{2026}",
            "lsquo" => "\u{2018}",
            "rsquo" => "\u{2019}",
            "ldquo" => "\u{201c}",
            "rdquo" => "\u{201d}",
            "laquo" => "\u{ab}",
            "raquo" => "\u{bb}",
            "middot" => "\u{b7}",
            "bull" => "\u{2022}",
            "copy" => "\u{a9}",
            "reg" => "\u{ae}",
            "trade" => "\u{2122}",
            "times" => "\u{d7}",
            "deg" => "\u{b0}",
            "rarr" => "\u{2192}",
            "larr" => "\u{2190}",
            // one this does not know stays as it was written
            _ => return found[0].to_string(),
        };
        named.to_string()
    })
    .into_owned()
}
