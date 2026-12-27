use std::collections::HashMap;

use base64::Engine;
use mail_parser::{HeaderValue, Message, MessageParser, MimeHeaders, PartType};

use super::sanitize::sanitize_html;
use super::visible::visible_html;
use crate::model::{Address, AttachmentInfo};
use crate::unsubscribe::{self, Unsubscribe};

/// Header data of a message, parsed from `BODY[HEADER]` plus the first bytes of `BODY[TEXT]`.
#[derive(Debug, Clone, Default)]
pub struct ParsedHeader {
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub from: Option<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub subject: String,
    pub date: Option<i64>,
    pub preview: String,
    pub has_attachments: bool,
    pub unsubscribe: Option<Unsubscribe>,
}

const PREVIEW_CHARS: usize = 200;

pub fn parse_header(header: &[u8], partial_text: Option<&[u8]>) -> ParsedHeader {
    let mut raw = Vec::with_capacity(header.len() + partial_text.map_or(0, |t| t.len()));
    raw.extend_from_slice(header);
    if let Some(t) = partial_text {
        raw.extend_from_slice(t);
        close_parts(&mut raw);
    }
    let Some(msg) = MessageParser::default().parse(&raw) else {
        return ParsedHeader::default();
    };
    let preview = if partial_text.is_some() {
        first_preview(&msg)
    } else {
        String::new()
    };
    ParsedHeader {
        message_id: msg.message_id().map(str::to_string),
        in_reply_to: ids(msg.in_reply_to()).into_iter().next(),
        references: ids(msg.references()),
        from: msg.from().and_then(|a| addresses(Some(a)).into_iter().next()),
        to: addresses(msg.to()),
        cc: addresses(msg.cc()),
        reply_to: addresses(msg.reply_to()),
        subject: msg.subject().unwrap_or_default().trim().to_string(),
        date: msg.date().map(|d| d.to_timestamp()),
        preview,
        has_attachments: has_attachments(&msg),
        unsubscribe: unsubscribe::from_header(header),
    }
}

/// Ends the parts of a message of which only the start was read. `mail_parser` does not decode a
/// part without an end, so its text would come out as it was sent: `=20` or base64.
fn close_parts(raw: &mut Vec<u8>) {
    let text = String::from_utf8_lossy(raw);
    let lower = text.to_ascii_lowercase();
    let mut open: Vec<&str> = Vec::new();
    for (at, key) in lower.match_indices("boundary=").take(MAX_BOUNDARIES) {
        // Lowercasing ASCII keeps every position.
        let rest = &text[at + key.len()..];
        let boundary = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next(),
            None => rest.split([';', '\r', '\n', ' ', '\t']).next(),
        }
        .unwrap_or_default();
        if !boundary.is_empty() && !open.contains(&boundary) && !text.contains(&format!("--{boundary}--")) {
            open.push(boundary);
        }
    }
    let ends: String = open.iter().rev().map(|b| format!("\r\n--{b}--")).collect();
    raw.extend_from_slice(ends.as_bytes());
    raw.extend_from_slice(b"\r\n");
}

/// Real mails nest a handful of parts.
const MAX_BOUNDARIES: usize = 16;

/// The preview from the start of a message. Often that ends before the HTML shows any text, then
/// the plain part has to do until the whole text is read.
fn first_preview(msg: &Message) -> String {
    let preview = message_text(msg).map(|t| clean_preview(&t)).unwrap_or_default();
    if !preview.is_empty() {
        return preview;
    }
    msg.text_body
        .first()
        .and_then(|i| msg.parts.get(*i as usize))
        .and_then(|p| match &p.body {
            PartType::Text(text) => Some(clean_preview(text)),
            _ => None,
        })
        .unwrap_or_default()
}

fn has_attachments(msg: &Message) -> bool {
    let root_mixed = msg.root_part().content_type().is_some_and(|ct| {
        ct.ctype().eq_ignore_ascii_case("multipart")
            && ct.subtype().is_some_and(|s| s.eq_ignore_ascii_case("mixed"))
    });
    root_mixed || msg.attachments().any(|p| !is_inline(p))
}

fn is_inline(part: &mail_parser::MessagePart) -> bool {
    part.content_disposition()
        .is_some_and(|d| d.ctype().eq_ignore_ascii_case("inline"))
        && part.content_id().is_some()
}

/// Collapses whitespace, drops quoted lines and cuts the preview to a fixed length. Also drops
/// what newsletters leave in their plain text: HTML entities, invisible padding, style sheets
/// and lines of `*****` or `-----`.
pub fn clean_preview(s: &str) -> String {
    let joined = s
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('>'))
        .collect::<Vec<_>>()
        .join(" ");
    let text: String = strip_css(&decode_entities(&joined))
        .chars()
        .filter(|c| !is_invisible(*c))
        .collect();
    let collapsed = text
        .split_whitespace()
        .filter_map(drop_rules)
        .collect::<Vec<_>>()
        .join(" ");
    let mut out: String = collapsed.chars().take(PREVIEW_CHARS).collect();
    if collapsed.chars().count() > PREVIEW_CHARS {
        out.push('\u{2026}');
    }
    out
}

/// Characters that take no room or show nothing, used to pad the preview line of newsletters.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
    )
}

/// Decodes `&amp;`, `&#8203;` and the like. Unknown named entities are dropped.
fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest[1..]
            .char_indices()
            .take(32)
            .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '#'))
            .filter(|(_, c)| *c == ';')
            .map(|(i, _)| i + 1);
        let Some(end) = end.filter(|e| *e > 1) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        if let Some(num) = name.strip_prefix('#') {
            let code = match num.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => num.parse().ok(),
            };
            out.extend(code.and_then(char::from_u32));
        } else {
            out.push_str(named_entity(name));
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

fn named_entity(name: &str) -> &'static str {
    match name {
        "amp" | "AMP" => "&",
        "lt" | "LT" => "<",
        "gt" | "GT" => ">",
        "quot" | "QUOT" => "\"",
        "apos" => "'",
        "nbsp" | "ensp" | "emsp" | "thinsp" => " ",
        "hellip" => "\u{2026}",
        "ndash" => "\u{2013}",
        "mdash" => "\u{2014}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "sbquo" => "\u{201A}",
        "ldquo" => "\u{201C}",
        "rdquo" => "\u{201D}",
        "bdquo" => "\u{201E}",
        "laquo" => "\u{AB}",
        "raquo" => "\u{BB}",
        "bull" | "middot" => "\u{2022}",
        "euro" => "\u{20AC}",
        "pound" => "\u{A3}",
        "copy" => "\u{A9}",
        "reg" => "\u{AE}",
        "trade" => "\u{2122}",
        "deg" => "\u{B0}",
        "auml" => "\u{E4}",
        "ouml" => "\u{F6}",
        "uuml" => "\u{FC}",
        "Auml" => "\u{C4}",
        "Ouml" => "\u{D6}",
        "Uuml" => "\u{DC}",
        "szlig" => "\u{DF}",
        "eacute" => "\u{E9}",
        "egrave" => "\u{E8}",
        "agrave" => "\u{E0}",
        "ccedil" => "\u{E7}",
        // `&zwnj;`, `&shy;` and everything else a preview has no use for.
        _ => "",
    }
}

/// Drops style rules and comments some senders put into their plain text. Text before a rule is
/// its selector, so it goes too; a rule cut off at the end takes the rest with it.
fn strip_css(s: &str) -> String {
    let mut text = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find("/*") {
        text.push_str(&rest[..at]);
        rest = rest[at + 2..].split_once("*/").map_or("", |(_, after)| after);
    }
    text.push_str(rest);
    let bytes = text.as_bytes();
    let (mut depth, mut open, mut cut) = (0usize, 0usize, None);
    for (i, b) in bytes.iter().enumerate() {
        match b {
            b'{' => {
                if depth == 0 {
                    open = i;
                }
                depth += 1;
            }
            b'}' if depth > 0 => {
                depth -= 1;
                if depth == 0 && text[open..i].contains(':') {
                    cut = Some(i + 1);
                }
            }
            _ => {}
        }
    }
    if depth > 0 && text[open..].contains(':') {
        return String::new();
    }
    match cut {
        Some(end) => text[end..].to_string(),
        None => text,
    }
}

/// Drops links, which say nothing in a preview, and runs like `*****`, `-----` or `=====` that
/// plain text uses as lines.
fn drop_rules(word: &str) -> Option<String> {
    const RULES: &str = "*-=_~#+^|";
    let lower = word.to_ascii_lowercase();
    if lower.contains("://") || lower.contains("www.") || lower.contains("mailto:") {
        return None;
    }
    let mut out = String::with_capacity(word.len());
    let chars: Vec<char> = word.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let run = chars[i..].iter().take_while(|x| **x == c).count();
        if !(RULES.contains(c) && run >= 3) {
            out.extend(&chars[i..i + run]);
        }
        i += run;
    }
    (!out.is_empty()).then_some(out)
}

fn ids(v: &HeaderValue) -> Vec<String> {
    match v {
        HeaderValue::Text(t) => vec![t.trim().to_string()],
        HeaderValue::TextList(list) => list.iter().map(|t| t.trim().to_string()).collect(),
        _ => vec![],
    }
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect()
}

fn addresses(a: Option<&mail_parser::Address>) -> Vec<Address> {
    let Some(a) = a else { return vec![] };
    a.iter()
        .filter_map(|addr| {
            let email = addr.address()?.trim().to_string();
            if email.is_empty() {
                return None;
            }
            let name = addr
                .name()
                .map(|n| n.trim().trim_matches('"').trim().to_string())
                .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(&email));
            Some(Address { name, email })
        })
        .collect()
}

/// The address the mail was delivered to, as the receiving server noted it: the topmost
/// `Delivered-To`, or `Original-Recipient` (iCloud). Takes the start of a raw message.
pub fn delivered_to(raw: &[u8]) -> Option<String> {
    let fields = unsubscribe::header_fields(raw);
    ["delivered-to", "original-recipient"].iter().find_map(|wanted| {
        fields
            .iter()
            .filter(|(name, _)| name == wanted)
            .find_map(|(_, value)| {
                // `rfc822;a@b.example`, `<a@b.example>` or `GMX delivery to a@b.example`.
                value
                    .split(|c: char| c.is_whitespace() || matches!(c, ';' | '<' | '>'))
                    .rfind(|part| part.contains('@'))
                    .map(str::to_string)
            })
    })
}

/// The conversation a message belongs to: the root of its `References` chain, falling back to
/// `In-Reply-To` and then its own `Message-ID`.
pub fn thread_key(
    message_id: Option<&str>,
    in_reply_to: Option<&str>,
    references: &[String],
    fallback: &str,
) -> String {
    references
        .first()
        .map(String::as_str)
        .or(in_reply_to)
        .or(message_id)
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| fallback.to_string())
}

/// Full body of a message, ready for the reading pane.
#[derive(Debug, Clone, Default)]
pub struct ParsedBody {
    pub text: Option<String>,
    pub html: Option<String>,
    pub has_remote: bool,
    pub attachments: Vec<AttachmentInfo>,
}

/// Inline images above this size are not embedded as data URLs.
const MAX_INLINE_IMAGE: usize = 8 * 1024 * 1024;

pub fn parse_body(raw: &[u8]) -> ParsedBody {
    let Some(msg) = MessageParser::default().parse(raw) else {
        return ParsedBody {
            text: Some(String::from_utf8_lossy(raw).into_owned()),
            ..Default::default()
        };
    };

    let html_source = msg.html_part(0).and_then(|p| match &p.body {
        PartType::Html(h) => Some(h.to_string()),
        _ => None,
    });

    // Content-ID -> data URL for inline images.
    let mut cid_map = HashMap::new();
    for part in msg.attachments() {
        if let (Some(cid), Some(ct)) = (part.content_id(), part.content_type()) {
            if ct.ctype().eq_ignore_ascii_case("image") && part.contents().len() <= MAX_INLINE_IMAGE {
                let mime = format!("image/{}", ct.subtype().unwrap_or("png"));
                let data = base64::engine::general_purpose::STANDARD.encode(part.contents());
                cid_map.insert(
                    cid.trim_matches(['<', '>']).to_string(),
                    format!("data:{mime};base64,{data}"),
                );
            }
        }
    }

    let (html, has_remote) = match &html_source {
        Some(h) => {
            let s = sanitize_html(h, &cid_map);
            (Some(s.html), s.has_remote)
        }
        None => (None, false),
    };

    let referenced_cids: Vec<&String> = cid_map
        .keys()
        .filter(|cid| html_source.as_deref().is_some_and(|h| h.contains(cid.as_str())))
        .collect();

    let attachments = msg
        .attachments()
        .enumerate()
        .map(|(i, part)| {
            let mime_type = part
                .content_type()
                .map(|ct| match ct.subtype() {
                    Some(sub) => format!("{}/{}", ct.ctype(), sub),
                    None => ct.ctype().to_string(),
                })
                .unwrap_or_else(|| "application/octet-stream".into())
                .to_ascii_lowercase();
            let inline = part
                .content_id()
                .map(|cid| {
                    referenced_cids
                        .iter()
                        .any(|r| r.as_str() == cid.trim_matches(['<', '>']))
                })
                .unwrap_or(false);
            AttachmentInfo {
                index: i as u32,
                filename: attachment_name(part, i, &mime_type),
                mime_type,
                size: part.contents().len() as u64,
                inline,
            }
        })
        .collect();

    ParsedBody {
        text: message_text(&msg),
        html,
        has_remote,
        attachments,
    }
}

/// Longest file name kept, in UTF-16 units as Windows counts them (an emoji takes two). Windows
/// allows 255, the rest is room for " (12)".
const MAX_NAME: usize = 180;

/// A file name from a mail that is safe to write on Windows, or `None` when nothing usable is
/// left. The name comes from the sender, so it never leaves the folder it is written to, never
/// names a device, and keeps the extension Windows will see: trailing dots and spaces, which
/// Windows drops, go first (with trailing whitespace and line breaks an encoded name can carry),
/// so "bill.exe." can't pass as a file without an extension. Bidi controls go too, so "bill
/// U+202E fdp.exe" can't show as "billexe.pdf".
pub fn safe_file_name(name: &str) -> Option<String> {
    let without_bidi: String = name
        .chars()
        .filter(|c| {
            !matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    let cleaned: String = without_bidi
        .trim_start()
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim_start().trim_end_matches(['.', ' ']);
    if cleaned.is_empty() {
        return None;
    }
    let (stem, ext) = match cleaned.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.chars().count() <= 16 => (stem, Some(ext)),
        _ => (cleaned, None),
    };
    let ext_len = ext.map_or(0, |e| e.encode_utf16().count() + 1);
    let mut room = MAX_NAME.saturating_sub(ext_len);
    let stem: String = stem
        .chars()
        .take_while(|c| {
            let fits = c.len_utf16() <= room;
            if fits {
                room -= c.len_utf16();
            }
            fits
        })
        .collect();
    let stem = stem.trim_end_matches(['.', ' ']);
    let stem = if stem.is_empty() { "_" } else { stem };
    // CON, NUL, COM1 and the like open a device instead of a file, whatever the extension.
    let device = stem.split('.').next().unwrap_or("").trim_end().to_uppercase();
    let numbered = |prefix: &str| {
        device.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    };
    let reserved = matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || numbered("COM")
        || numbered("LPT");
    let prefix = if reserved { "_" } else { "" };
    Some(match ext {
        Some(ext) => format!("{prefix}{stem}.{ext}"),
        None => format!("{prefix}{stem}"),
    })
}

fn attachment_name(part: &mail_parser::MessagePart, index: usize, mime: &str) -> String {
    if let Some(name) = part.attachment_name().and_then(safe_file_name) {
        return name;
    }
    if matches!(part.body, PartType::Message(_)) {
        return format!("message-{}.eml", index + 1);
    }
    let ext = mime_guess::get_mime_extensions_str(mime)
        .and_then(|e| e.first())
        .copied()
        .unwrap_or("bin");
    format!("attachment-{}.{ext}", index + 1)
}

/// Returns file name and content of attachment `index`.
pub fn attachment(raw: &[u8], index: u32) -> Option<(String, String, Vec<u8>)> {
    let msg = MessageParser::default().parse(raw)?;
    let part = msg.attachment(index)?;
    let mime = part
        .content_type()
        .map(|ct| match ct.subtype() {
            Some(sub) => format!("{}/{}", ct.ctype(), sub),
            None => ct.ctype().to_string(),
        })
        .unwrap_or_else(|| "application/octet-stream".into())
        .to_ascii_lowercase();
    let name = attachment_name(part, index as usize, &mime);
    let bytes = match &part.body {
        PartType::Message(m) => m.raw_message().to_vec(),
        _ => part.contents().to_vec(),
    };
    Some((name, mime, bytes))
}

/// The readable text of one body part fetched on its own: `bytes` still in its transfer
/// encoding and charset. HTML is turned into text.
pub fn part_text(bytes: &[u8], subtype: &str, charset: Option<&str>, encoding: &str) -> Option<String> {
    let clean = |s: &str| {
        s.chars()
            .filter(|c| !matches!(c, '"' | '\r' | '\n' | ';'))
            .collect::<String>()
    };
    let mut raw = format!(
        "Content-Type: text/{}; charset=\"{}\"\r\nContent-Transfer-Encoding: {}\r\n\r\n",
        clean(subtype),
        clean(charset.unwrap_or("utf-8")),
        clean(encoding),
    )
    .into_bytes();
    raw.extend_from_slice(bytes);
    let msg = MessageParser::default().parse(&raw)?;
    message_text(&msg)
}

/// The plain text of a whole message, without the rest [`parse_body`] does.
pub fn text_of(raw: &[u8]) -> Option<String> {
    message_text(&MessageParser::default().parse(raw)?)
}

/// The text of a message as the reader sees it: made from the HTML when there is one, since the
/// plain part senders add is often generated carelessly.
fn message_text(msg: &Message) -> Option<String> {
    let html = msg
        .html_body
        .first()
        .and_then(|i| msg.parts.get(*i as usize))
        .filter(|p| matches!(p.body, PartType::Html(_)));
    let part = match html {
        Some(part) => part,
        None => msg.parts.get(*msg.text_body.first()? as usize)?,
    };
    match &part.body {
        PartType::Text(text) => Some(text.to_string()),
        PartType::Html(html) => Some(html_to_text(html)),
        _ => None,
    }
}

/// HTML as plain text, only what a reader sees of it.
pub fn html_to_text(html: &str) -> String {
    let text = mail_parser::decoders::html::html_to_text(&visible_html(html));
    // Layout markup leaves many empty lines behind.
    text.lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Decodes RFC 2047 encoded words, as in `=?UTF-8?Q?Rechnung_M=C3=A4rz.pdf?=`.
pub fn decode_words(s: &str) -> String {
    if !s.contains("=?") {
        return s.to_string();
    }
    let raw = format!("Subject: {}\r\n\r\n", s.replace(['\r', '\n'], " "));
    MessageParser::default()
        .parse(raw.as_bytes())
        .and_then(|m| m.subject().map(str::to_string))
        .unwrap_or_else(|| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIMPLE: &[u8] = b"From: \"Anna Schmidt\" <anna@example.org>\r\n\
To: Max <max@example.com>, team@example.com\r\n\
Cc: =?UTF-8?Q?J=C3=BCrgen?= <juergen@example.com>\r\n\
Subject: =?UTF-8?B?UXVhcnRhbHNiZXJpY2h0IMOcYmVyc2ljaHQ=?=\r\n\
Message-ID: <m3@example.org>\r\n\
In-Reply-To: <m2@example.org>\r\n\
References: <m1@example.org> <m2@example.org>\r\n\
Date: Tue, 3 Mar 2026 10:42:00 +0100\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n";

    #[test]
    fn delivered_to_takes_the_topmost_delivery_address() {
        let raw =
            b"delivered-to: last@example.com\r\nReceived: by mx\r\nDelivered-To: first@example.com\r\n\r\n";
        assert_eq!(delivered_to(raw).as_deref(), Some("last@example.com"));
        let folded = b"Delivered-To:\r\n <folded+tag@example.com>\r\n\r\n";
        assert_eq!(delivered_to(folded).as_deref(), Some("folded+tag@example.com"));
        let icloud = b"Original-Recipient: rfc822;me@icloud.com\r\n\r\n";
        assert_eq!(delivered_to(icloud).as_deref(), Some("me@icloud.com"));
        let none = b"To: a@example.com\r\n\r\nDelivered-To: in-the-body@example.com\r\n";
        assert_eq!(delivered_to(none), None);
    }

    #[test]
    fn previews_drop_markup_left_in_plain_text() {
        assert_eq!(
            clean_preview("Scalable Capital &zwnj; &zwnj;&nbsp;&zwnj; Ihre Einzahlung"),
            "Scalable Capital Ihre Einzahlung"
        );
        assert_eq!(
            clean_preview("Glückwunsch zu 700&nbsp;Klicks in 28&nbsp;Tagen! Tom &amp; Jerry &#8364;5 &#x41;"),
            "Glückwunsch zu 700 Klicks in 28 Tagen! Tom & Jerry \u{20AC}5 A"
        );
        assert_eq!(
            clean_preview("Railway Logo ************ You have used $10.02 *****\n-----\nSee usage"),
            "Railway Logo You have used $10.02 See usage"
        );
        assert_eq!(
            clean_preview(
                "Vercel /* Scoped */ .ip-email .ip-cta, .ip-email a { color: #000; } \
                 @media (max-width: 600px) { .x { padding: 0 } } A new project is ready"
            ),
            "A new project is ready"
        );
        assert_eq!(clean_preview("Vercel .ip-email { color: #000; padding"), "");
        assert_eq!(
            clean_preview("A & B, x{y} and AT&T, Mehr..."),
            "A & B, x{y} and AT&T, Mehr..."
        );
        assert_eq!(clean_preview("Hallo\u{200C}\u{034F} Welt"), "Hallo Welt");
        assert_eq!(
            clean_preview("Scalable Capital https://view.mailer.example/?qs=AC7 [www.example.com] (https://x.example) Hallo <mailto:a@b.de>"),
            "Scalable Capital Hallo"
        );
    }

    #[test]
    fn text_comes_from_the_html_when_there_is_one() {
        let raw = b"Content-Type: multipart/alternative; boundary=b\r\n\r\n\
            --b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\
            This sign-in looks differentMUST GAP\r\n\
            --b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
            <h1>This sign-in looks different</h1><div>MUST GAP</div>\r\n\
            --b--\r\n";
        assert_eq!(text_of(raw).unwrap(), "This sign-in looks different\nMUST GAP");
        let plain = b"Content-Type: text/plain; charset=utf-8\r\n\r\nJust text\r\n";
        assert_eq!(text_of(plain).unwrap().trim(), "Just text");
    }

    #[test]
    fn tags_named_in_comments_hide_nothing() {
        let text = html_to_text("<!-- no <style> here --><p>Your code is 1234</p><!--><p>Bye</p>");
        assert!(
            text.contains("Your code is 1234") && text.contains("Bye"),
            "{text}"
        );
        let text = html_to_text("<style><!-- p{} --></style><p>Hi</p><styles>x</styles>");
        assert!(
            text.contains("Hi") && text.contains('x') && !text.contains("p{}"),
            "{text}"
        );
    }

    #[test]
    fn scripts_and_styles_are_no_text() {
        let text = html_to_text(
            "<p>Closed #1052.</p><STYLE>p{color:red}</style>\
             <script type=\"application/ld+json\">[{\"@context\": \"http://schema.org\"}]</script><p>Bye</p>",
        );
        assert_eq!(text, "Closed #1052.\nBye");
    }

    #[test]
    fn html_blocks_keep_apart() {
        let text = html_to_text(
            "<html><head><style>p{color:red}</style></head><body><h1>Sign in to Claude</h1>\
             <div>Click the button</div><table><tr><td>One</td><td>Two</td></tr></table>\
             <p>A <b>bold</b> word</p></body></html>",
        );
        assert_eq!(text, "Sign in to Claude\nClick the button\nOne\nTwo\nA bold word");
        assert_eq!(
            clean_preview(&text),
            "Sign in to Claude Click the button One Two A bold word"
        );
    }

    #[test]
    fn parses_headers_and_preview() {
        let h = parse_header(
            SIMPLE,
            Some(b"Hi Max,\r\n\r\nhere is the report.\r\n> quoted line\r\n"),
        );
        assert_eq!(h.subject, "Quartalsbericht \u{dc}bersicht");
        assert_eq!(h.from.as_ref().unwrap().name.as_deref(), Some("Anna Schmidt"));
        assert_eq!(h.to.len(), 2);
        assert_eq!(h.to[1].name, None);
        assert_eq!(h.cc[0].name.as_deref(), Some("J\u{fc}rgen"));
        assert_eq!(h.message_id.as_deref(), Some("m3@example.org"));
        assert_eq!(h.references, vec!["m1@example.org", "m2@example.org"]);
        assert_eq!(h.in_reply_to.as_deref(), Some("m2@example.org"));
        assert_eq!(h.preview, "Hi Max, here is the report.");
        assert_eq!(h.date, Some(1772530920));
        assert!(!h.has_attachments);
    }

    /// The start of a mail as the sync reads it, from what follows its header.
    fn preview_of_start(content_type: &str, body: &str, bytes: usize) -> String {
        let header = format!("Subject: x\r\nMIME-Version: 1.0\r\nContent-Type: {content_type}\r\n\r\n");
        parse_header(header.as_bytes(), Some(&body.as_bytes()[..bytes.min(body.len())])).preview
    }

    #[test]
    fn a_text_cut_off_in_the_middle_is_decoded() {
        let words = "Gr=C3=BC=C3=9Fe =\r\n=20\r\n=20\r\naus dem Garten.\r\n".repeat(200);
        let qp = format!(
            "--b1\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n{words}"
        );
        // Wherever the cut is, also in the middle of `=C3`.
        for bytes in 3040..3072 {
            for kind in [
                "multipart/alternative; boundary=\"b1\"",
                "multipart/alternative; charset=utf-8; boundary=b1",
            ] {
                let preview = preview_of_start(kind, &qp, bytes);
                assert!(preview.starts_with("Grüße aus dem Garten. Grüße"), "{preview}");
                assert!(!preview.contains('='), "{preview}");
            }
        }
        let base64 = base64::engine::general_purpose::STANDARD.encode("Grüße aus dem Garten. ".repeat(200));
        let lines: Vec<&str> = (0..base64.len() / 76)
            .map(|i| &base64[i * 76..(i + 1) * 76])
            .collect();
        let nested = format!(
            "--b1\r\nContent-Type: multipart/alternative; boundary=\"b2\"\r\n\r\n--b2\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}",
            lines.join("\r\n")
        );
        for bytes in 3040..3072 {
            let preview = preview_of_start("multipart/mixed; boundary=\"b1\"", &nested, bytes);
            assert!(preview.starts_with("Grüße aus dem Garten. Grüße"), "{preview}");
        }
    }

    #[test]
    fn the_start_of_the_html_wins_once_it_shows_text() {
        let mail = |html: &str| {
            format!(
                "--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n96\r\n(${{logo}})\r\nHello\r\n\
                 --b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}"
            )
        };
        let kind = "multipart/alternative; boundary=b";
        let html = "<html><head><style>p{color:red}</style></head><body><p>Hello you</p><p>and";
        assert_eq!(preview_of_start(kind, &mail(html), 3072), "Hello you and");
        // Until then the plain part has to do.
        assert_eq!(
            preview_of_start(kind, &mail("<html><head><style>p{color:"), 3072),
            "96 (${logo}) Hello"
        );
    }

    #[test]
    fn thread_key_prefers_root_reference() {
        let refs = vec!["Root@x".to_string(), "mid@x".to_string()];
        assert_eq!(thread_key(Some("c@x"), Some("mid@x"), &refs, "f"), "root@x");
        assert_eq!(thread_key(Some("c@x"), Some("p@x"), &[], "f"), "p@x");
        assert_eq!(thread_key(Some("C@x"), None, &[], "f"), "c@x");
        assert_eq!(thread_key(None, None, &[], "fallback"), "fallback");
    }

    #[test]
    fn broken_encoding_does_not_panic() {
        let raw = b"Subject: =?unknown-charset?Q?bad?=\r\nFrom: nobody\r\nContent-Type: text/plain; charset=x-unknown\r\nContent-Transfer-Encoding: base64\r\n\r\n%%%not base64%%%\r\n";
        let h = parse_header(raw, Some(&raw[..0]));
        assert!(h.from.is_none());
        let b = parse_body(raw);
        assert!(b.html.is_none());
    }

    const MULTIPART: &str = "From: a@example.org\r\n\
To: b@example.org\r\n\
Subject: Newsletter\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"outer\"\r\n\
\r\n\
--outer\r\n\
Content-Type: multipart/related; boundary=\"rel\"\r\n\
\r\n\
--rel\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<html><body onload=\"evil()\"><script>alert(1)</script><p style=\"color:red\">Hello</p>\
<img src=\"cid:logo@x\"><img src=\"https://tracker.example/pixel.gif\" width=\"1\">\
<form action=\"https://x\"><input name=\"q\"></form><a href=\"https://example.org\" onclick=\"x()\">link</a>\
<a href=\"javascript:alert(1)\">bad</a></body></html>\r\n\
--rel\r\n\
Content-Type: image/png\r\n\
Content-ID: <logo@x>\r\n\
Content-Disposition: inline\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
iVBORw0KGgo=\r\n\
--rel--\r\n\
--outer\r\n\
Content-Type: application/pdf; name=\"report.pdf\"\r\n\
Content-Disposition: attachment; filename=\"report.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
JVBERi0xLjQK\r\n\
--outer--\r\n";

    #[test]
    fn parses_multipart_with_inline_images_and_attachments() {
        let b = parse_body(MULTIPART.as_bytes());
        let html = b.html.unwrap();
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("onload"), "{html}");
        assert!(!html.contains("onclick"), "{html}");
        assert!(!html.contains("<form"), "{html}");
        assert!(!html.contains("<input"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
        assert!(html.contains("data:image/png;base64,iVBORw0KGgo="), "{html}");
        assert!(html.contains("style=\"color:red\""), "{html}");
        assert!(
            html.contains("?u=https%3A%2F%2Ftracker.example%2Fpixel.gif"),
            "{html}"
        );
        assert!(b.has_remote);

        let pdf = b.attachments.iter().find(|a| a.filename == "report.pdf").unwrap();
        assert_eq!(pdf.mime_type, "application/pdf");
        assert!(!pdf.inline);
        let logo = b.attachments.iter().find(|a| a.mime_type == "image/png").unwrap();
        assert!(logo.inline);

        let (name, mime, bytes) = attachment(MULTIPART.as_bytes(), pdf.index).unwrap();
        assert_eq!(name, "report.pdf");
        assert_eq!(mime, "application/pdf");
        assert_eq!(bytes, b"%PDF-1.4\n");

        let h = parse_header(MULTIPART.as_bytes(), None);
        assert!(h.has_attachments);
    }

    #[test]
    fn file_names_from_mail_are_safe_to_write() {
        let safe = |s: &str| safe_file_name(s);
        assert_eq!(safe("Rechnung März.pdf").as_deref(), Some("Rechnung März.pdf"));
        // Never leaves the folder.
        assert_eq!(safe("../../evil.pdf").as_deref(), Some(".._.._evil.pdf"));
        assert_eq!(
            safe(r"..\..\Startup\x.lnk").as_deref(),
            Some(".._.._Startup_x.lnk")
        );
        assert_eq!(safe("C:evil.txt").as_deref(), Some("C_evil.txt"));
        assert_eq!(safe(".."), None);
        assert_eq!(safe(" . "), None);
        // Windows drops trailing dots and spaces, so the extension it sees is the one checked.
        assert_eq!(safe("bill.exe. . ").as_deref(), Some("bill.exe"));
        assert_eq!(safe("a\u{0}b\r\n.txt").as_deref(), Some("a_b__.txt"));
        // Trailing whitespace and line breaks of an encoded name stay out of the extension.
        assert_eq!(safe("report.pdf\r\n").as_deref(), Some("report.pdf"));
        assert_eq!(safe("report.pdf\u{a0}").as_deref(), Some("report.pdf"));
        assert_eq!(safe("report.pdf\r\n.").as_deref(), Some("report.pdf"));
        // Bidi controls can't make "exe" read as "pdf".
        assert_eq!(
            safe("Rechnung\u{202E}fdp.exe").as_deref(),
            Some("Rechnungfdp.exe")
        );
        // Device names, with any extension and any case.
        assert_eq!(safe("con").as_deref(), Some("_con"));
        assert_eq!(safe("NUL.txt").as_deref(), Some("_NUL.txt"));
        assert_eq!(safe("com1.tar.gz").as_deref(), Some("_com1.tar.gz"));
        assert_eq!(safe("lpt².pdf").as_deref(), Some("_lpt².pdf"));
        assert_eq!(safe("console.txt").as_deref(), Some("console.txt"));
        assert_eq!(safe("COM10.txt").as_deref(), Some("COM10.txt"));
        // Long names keep their extension.
        let long = format!("{}.pdf", "x".repeat(400));
        let cut = safe(&long).unwrap();
        assert_eq!(cut.chars().count(), MAX_NAME);
        assert!(cut.ends_with("x.pdf"));
        // The limit counts UTF-16 units, as Windows does: an emoji takes two.
        let emoji = safe(&format!("{}.pdf", "\u{1F600}".repeat(130))).unwrap();
        assert!(emoji.encode_utf16().count() <= MAX_NAME);
        assert!(emoji.ends_with("\u{1F600}.pdf"));
    }
}
