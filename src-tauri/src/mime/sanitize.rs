use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct Sanitized {
    pub html: String,
    /// The mail references remote resources (images, backgrounds). They stay in the markup but
    /// are blocked by the reading pane's CSP until the user allows them.
    pub has_remote: bool,
}

const EXTRA_TAGS: &[&str] = &[
    "center",
    "font",
    "style",
    "table",
    "tbody",
    "thead",
    "tfoot",
    "tr",
    "td",
    "th",
    "caption",
    "col",
    "colgroup",
    "span",
    "div",
    "section",
    "header",
    "footer",
    "article",
    "main",
    "nav",
    "figure",
    "figcaption",
    "picture",
    "big",
    "small",
    "u",
    "s",
    "strike",
    "hr",
];

const GENERIC_ATTRS: &[&str] = &[
    "style",
    "class",
    "id",
    "align",
    "valign",
    "bgcolor",
    "background",
    "width",
    "height",
    "border",
    "cellpadding",
    "cellspacing",
    "color",
    "face",
    "size",
    "dir",
    "lang",
    "title",
    "role",
    "colspan",
    "rowspan",
    "nowrap",
];

/// Marks the element that was the mail's `<body>`. The reading pane puts its attributes back on
/// the body of the frame.
pub const BODY_MARK: &str = "data-rp-body";

/// The parser drops a `<body>` inside a fragment and with it the mail's background, margins, class
/// and id. Turned into a marked `<div>`, they survive until the reading pane restores them.
fn keep_body(html: &str) -> Cow<'_, str> {
    let lower = html.to_ascii_lowercase();
    let Some(open) = lower.match_indices("<body").map(|(i, _)| i).find(|&i| {
        lower
            .as_bytes()
            .get(i + 5)
            .is_some_and(|c| *c == b'>' || *c == b'/' || c.is_ascii_whitespace())
    }) else {
        return Cow::Borrowed(html);
    };
    let mut out = String::with_capacity(html.len() + 16);
    out.push_str(&html[..open]);
    out.push_str("<div ");
    out.push_str(BODY_MARK);
    let rest = &html[open + 5..];
    match lower[open + 5..].rfind("</body") {
        Some(close) => {
            out.push_str(&rest[..close]);
            out.push_str("</div");
            out.push_str(&rest[close + 6..]);
        }
        None => out.push_str(rest),
    }
    Cow::Owned(out)
}

/// Cleans mail HTML: no scripts, forms, event handlers or dangerous URLs. `cid:` image
/// references are replaced with the data URLs from `cid_map`.
pub fn sanitize_html(html: &str, cid_map: &HashMap<String, String>) -> Sanitized {
    let html = keep_body(html);
    let has_remote = Arc::new(AtomicBool::new(false));
    let flag = has_remote.clone();
    let cid_map = cid_map.clone();
    let mut builder = ammonia::Builder::default();
    builder
        .rm_clean_content_tags(&["style"])
        // The document title would otherwise end up as a stray line above the mail.
        .add_clean_content_tags(&["title"])
        .add_tags(EXTRA_TAGS)
        .add_generic_attributes(GENERIC_ATTRS)
        .add_tag_attributes("img", &["src", "alt", "width", "height", "border", "align"])
        .add_tag_attributes("a", &["href", "name"])
        .add_tag_attributes("font", &["color", "face", "size"])
        .add_tag_attributes("div", &[BODY_MARK])
        .url_schemes(HashSet::from([
            "http", "https", "mailto", "data", "cid", "tel", "rpimg",
        ]))
        .link_rel(Some("noopener noreferrer"))
        .strip_comments(true)
        .attribute_filter(move |element, attribute, value| {
            filter_attribute(element, attribute, value, &cid_map, &flag)
        });
    let html = builder.clean(&html).to_string();
    Sanitized {
        html,
        has_remote: has_remote.load(Ordering::Relaxed),
    }
}

fn filter_attribute<'u>(
    element: &str,
    attribute: &str,
    value: &'u str,
    cid_map: &HashMap<String, String>,
    has_remote: &AtomicBool,
) -> Option<Cow<'u, str>> {
    let lower = value.trim().to_ascii_lowercase();
    match attribute {
        "src" | "background" => {
            if let Some(cid) = lower.strip_prefix("cid:") {
                let original = &value.trim()[4..];
                return cid_map
                    .get(original)
                    .or_else(|| cid_map.get(cid))
                    .map(|url| Cow::Owned(url.clone()));
            }
            // The filter also sees tags that are dropped later (iframe, video), so only count
            // the ones that survive sanitizing.
            let remote =
                lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("//");
            if remote && (element == "img" || attribute == "background") {
                has_remote.store(true, Ordering::Relaxed);
            }
            if lower.starts_with("data:") && !(element == "img" && lower.starts_with("data:image/")) {
                return None;
            }
            if remote {
                // Loaded through the app, see `remote_images`.
                if let Some(p) = crate::remote_images::proxied(value) {
                    return Some(Cow::Owned(p));
                }
            }
            Some(Cow::Borrowed(value))
        }
        "href" if lower.starts_with("data:") || lower.starts_with("cid:") => None,
        "href" => Some(with_scheme(value)),
        "style" => {
            if lower.contains("url(") && (lower.contains("http") || lower.contains("//")) {
                has_remote.store(true, Ordering::Relaxed);
            }
            // Old IE expressions and behaviours are the only script vectors in CSS.
            if lower.contains("expression(") || lower.contains("behavior:") || lower.contains("javascript:") {
                return None;
            }
            if lower.contains("url(") {
                return Some(Cow::Owned(crate::remote_images::rewrite_css(value)));
            }
            Some(Cow::Borrowed(value))
        }
        _ => Some(Cow::Borrowed(value)),
    }
}

/// Some senders write links as `example.com/path`. A mail has no address they could be relative
/// to, and the reading pane opens only links with a scheme, so those get `https`.
fn with_scheme(href: &str) -> Cow<'_, str> {
    let link = href.trim();
    if link.starts_with("//") {
        return Cow::Owned(format!("https:{link}"));
    }
    let host = link.split(['/', '?', '#']).next().unwrap_or_default();
    let is_domain = host.rsplit_once('.').is_some_and(|(name, tld)| {
        !name.is_empty() && tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic())
    }) && host.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '-');
    if is_domain {
        Cow::Owned(format!("https://{link}"))
    } else {
        Cow::Borrowed(href)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_scripts_and_keeps_layout() {
        let s = sanitize_html(
            "<style>p{color:red}</style><table bgcolor=\"#fff\"><tr><td style=\"padding:4px\">x</td></tr></table>\
             <script>alert(1)</script><iframe src=\"https://x\"></iframe>",
            &HashMap::new(),
        );
        assert!(s.html.contains("<style>p{color:red}</style>"), "{}", s.html);
        assert!(s.html.contains("bgcolor=\"#fff\""));
        assert!(s.html.contains("padding:4px"));
        assert!(!s.html.contains("script"));
        assert!(!s.html.contains("iframe"));
        assert!(!s.has_remote);
    }

    #[test]
    fn detects_tracking_pixels_and_css_backgrounds() {
        let s = sanitize_html("<img src=\"https://t.example/p.gif\">", &HashMap::new());
        assert!(s.has_remote);
        assert!(s.html.contains("rpimg"), "{}", s.html);
        assert!(!s.html.contains("src=\"https://"), "{}", s.html);
        let s = sanitize_html(
            "<div style=\"background:url(https://t.example/bg.png)\">x</div>",
            &HashMap::new(),
        );
        assert!(s.has_remote);
    }

    #[test]
    fn rejects_css_expressions_and_html_data_urls() {
        let s = sanitize_html(
            "<div style=\"width:expression(alert(1))\">a</div><a href=\"data:text/html,<script>\">b</a>\
             <img src=\"data:text/html;base64,AAAA\">",
            &HashMap::new(),
        );
        assert!(!s.html.contains("expression"), "{}", s.html);
        assert!(!s.html.contains("data:text/html"), "{}", s.html);
    }

    #[test]
    fn drops_the_document_title() {
        let s = sanitize_html(
            "<html><head><title>Login Code: 1234</title></head><body><p>Hi</p></body></html>",
            &HashMap::new(),
        );
        assert!(!s.html.contains("Login Code"), "{}", s.html);
        assert!(s.html.contains("Hi"));
    }

    #[test]
    fn keeps_what_the_body_carries() {
        let s = sanitize_html(
            "<html><head><style>body{margin:0}</style></head>             <BODY class=\"dark\" bgcolor=\"#F6F8FA\" style=\"padding:0\"><p>Hi</p></BODY></html>",
            &HashMap::new(),
        );
        assert!(s.html.contains("<style>body{margin:0}</style>"), "{}", s.html);
        assert!(
            s.html.contains("<div data-rp-body=\"\" class=\"dark\" bgcolor=\"#F6F8FA\" style=\"padding:0\"><p>Hi</p></div>"),
            "{}",
            s.html
        );
        let s = sanitize_html("<p>no body</p><bodyx>", &HashMap::new());
        assert!(!s.html.contains("data-rp-body"), "{}", s.html);
    }

    #[test]
    fn links_without_a_scheme_get_https() {
        for (href, expected) in [
            ("Example.lol?lid=abc", "https://Example.lol?lid=abc"),
            (" www.example.com/a.html ", "https://www.example.com/a.html"),
            ("//example.com/x", "https://example.com/x"),
            ("https://example.com", "https://example.com"),
            ("mailto:a@example.com", "mailto:a@example.com"),
            ("a@example.com", "a@example.com"),
            ("#", "#"),
            ("/path/page.html", "/path/page.html"),
        ] {
            let s = sanitize_html(&format!("<a href=\"{href}\">x</a>"), &HashMap::new());
            assert!(
                s.html.contains(&format!("href=\"{expected}\"")),
                "{href}: {}",
                s.html
            );
        }
    }

    #[test]
    fn unknown_cid_is_dropped() {
        let s = sanitize_html("<img src=\"cid:missing\">", &HashMap::new());
        assert!(!s.html.contains("cid:"), "{}", s.html);
    }
}
