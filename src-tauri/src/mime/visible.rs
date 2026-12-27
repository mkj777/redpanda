//! What of a mail's HTML a reader sees. Newsletters carry text that is only meant for the line
//! under the subject, padding for it, and leftovers of the tool they were made with. All of it is
//! in the markup but not on the screen.
//!
//! This is no layout engine. It knows the ways mails hide text (`display: none`, a font size of
//! zero, a box without height, ...), set on the element or in a style sheet, and shows the text
//! when in doubt.

use std::borrow::Cow;

/// Tags whose text stands apart from what follows.
const BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "center",
    "dd",
    "div",
    "dl",
    "dt",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "html",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];
const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track",
    "wbr",
];
const TABLE_TAGS: &[&str] = &["caption", "table", "tbody", "td", "tfoot", "th", "thead", "tr"];
/// How far up the open elements are searched, so odd markup cannot make this slow.
const MAX_WALK: usize = 256;
/// Style rules looked at per mail.
const MAX_RULES: usize = 2000;
/// Work spent on matching style rules per mail. A mail that needs more is crafted to be slow.
const MATCH_BUDGET: usize = 50_000_000;

/// HTML with nothing but the visible text, `<br>` where a new line starts, and entities.
pub fn visible_html(html: &str) -> String {
    let mut budget = MATCH_BUDGET;
    let out = render(html, &style_rules(html), &mut budget);
    if budget > 0 {
        return out;
    }
    // Half applied style sheets could hide what a later rule shows, so none of them counts.
    render(html, &[], &mut budget)
}

/// [`visible_html`] with these rules. Stops early once `budget` is used up.
fn render(html: &str, rules: &[Rule], budget: &mut usize) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut open: Vec<Element> = Vec::new();
    let mut scan = Scanner::new(html);
    while let Some((text, markup)) = scan.next() {
        if *budget == 0 && !rules.is_empty() {
            break;
        }
        if open.last().is_none_or(|e| !e.unseen()) {
            push_text(&mut out, text);
        }
        match markup {
            Markup::Open { name, attrs } => {
                let block = BLOCK_TAGS.contains(&name.as_ref());
                close_implied(&mut open, &name, block);
                if block || name == "br" {
                    out.push_str("<br>");
                }
                if !VOID_TAGS.contains(&name.as_ref()) {
                    let element = Element::new(name, attrs, block, &open, rules, budget);
                    open.push(element);
                }
            }
            Markup::Close { name } => {
                let block = BLOCK_TAGS.contains(&name.as_ref());
                if block {
                    out.push_str("<br>");
                }
                close(&mut open, &name, block);
            }
            Markup::Nothing => {}
        }
    }
    out
}

fn push_text(out: &mut String, text: &str) {
    // A `<` that starts no tag is text.
    let mut parts = text.split('<');
    out.push_str(parts.next().unwrap_or_default());
    for part in parts {
        out.push_str("&lt;");
        out.push_str(part);
    }
}

/// An element that is open at this point of the mail.
struct Element<'a> {
    name: Cow<'a, str>,
    class: &'a str,
    id: &'a str,
    block: bool,
    /// Not shown, whatever is inside.
    gone: bool,
    /// These an element inside can set back.
    invisible: bool,
    tiny: bool,
    transparent: bool,
}

impl<'a> Element<'a> {
    fn new(
        name: Cow<'a, str>,
        attrs: &'a str,
        block: bool,
        open: &[Element<'a>],
        rules: &[Rule],
        budget: &mut usize,
    ) -> Element<'a> {
        let (mut class, mut id, mut inline) = ("", "", "");
        attributes(attrs, |key, value| {
            let slot = match key.to_ascii_lowercase().as_str() {
                "class" => &mut class,
                "id" => &mut id,
                "style" => &mut inline,
                _ => return,
            };
            // The first of two attributes with the same name counts.
            if slot.is_empty() {
                *slot = value;
            }
        });
        let parent = open.last();
        let mut element = Element {
            name,
            class,
            id,
            block,
            gone: parent.is_some_and(|p| p.gone),
            invisible: parent.is_some_and(|p| p.invisible),
            tiny: parent.is_some_and(|p| p.tiny),
            transparent: parent.is_some_and(|p| p.transparent),
        };
        if element.gone {
            return element;
        }
        let mut style = Style::default();
        for (order, rule) in rules.iter().enumerate() {
            if rule.matches(&element, open, budget) {
                for d in &rule.declarations {
                    style.set(d, rule.specificity, order);
                }
            }
        }
        declarations(inline, |d| style.set(&d, INLINE, 0));
        element.invisible = style.get(Property::Visibility).unwrap_or(element.invisible);
        element.tiny = style.get(Property::FontSize).unwrap_or(element.tiny);
        element.transparent = style.get(Property::Color).unwrap_or(element.transparent);
        let on = |p| style.get(p) == Some(true);
        // Cells grow with their content, and an inline element has no height of its own.
        let boxed = if block {
            !TABLE_TAGS.contains(&element.name.as_ref()) && style.get(Property::Boxed) != Some(false)
        } else {
            on(Property::Boxed)
        };
        // A minimum wins over a height or width of zero.
        let flat =
            |sizes: [Property; 2], minimum| style.get(minimum) != Some(false) && sizes.into_iter().any(on);
        element.gone = on(Property::Display)
            || on(Property::Opacity)
            || matches!(element.name.as_ref(), "template" | "noscript" | "svg" | "math")
            || boxed
                && on(Property::Overflow)
                && (flat([Property::Height, Property::MaxHeight], Property::MinHeight)
                    || flat([Property::Width, Property::MaxWidth], Property::MinWidth));
        element
    }

    fn unseen(&self) -> bool {
        self.gone || self.invisible || self.tiny || self.transparent
    }

    fn has_class(&self, class: &str) -> bool {
        self.class.split_ascii_whitespace().any(|c| c == class)
    }
}

/// Closes what a browser closes by itself before `name` opens, like a paragraph before a table.
fn close_implied(open: &mut Vec<Element>, name: &str, block: bool) {
    let ends: &[&str] = match name {
        "li" => &["li"],
        "dd" | "dt" => &["dd", "dt"],
        "td" | "th" => &["td", "th"],
        "tr" => &["tr"],
        "tbody" | "thead" | "tfoot" => &["tbody", "thead", "tfoot"],
        _ => &[],
    };
    if !ends.is_empty() {
        let table = TABLE_TAGS.contains(&name);
        let found = open.iter().enumerate().rev().take(MAX_WALK);
        for (i, e) in found {
            if ends.contains(&e.name.as_ref()) {
                open.truncate(i);
                break;
            }
            let stop = match e.name.as_ref() {
                "table" => true,
                "ul" | "ol" | "dl" | "td" | "th" => !table,
                _ => false,
            };
            if stop {
                break;
            }
        }
    }
    if block {
        close(open, "p", true);
    }
}

fn close(open: &mut Vec<Element>, name: &str, block: bool) {
    let table = TABLE_TAGS.contains(&name);
    for (i, e) in open.iter().enumerate().rev().take(MAX_WALK) {
        if e.name == name {
            open.truncate(i);
            return;
        }
        let stop = if table {
            e.name == "table"
        } else if block {
            matches!(e.name.as_ref(), "table" | "td" | "th" | "caption")
        } else {
            // `<b><div></b>` does not end the `<div>`.
            e.block
        };
        if stop {
            return;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Markup

enum Markup<'a> {
    Open { name: Cow<'a, str>, attrs: &'a str },
    Close { name: Cow<'a, str> },
    Nothing,
}

struct Scanner<'a> {
    html: &'a str,
    at: usize,
    done: bool,
    /// Cleared once a quote is never closed, then a tag ends at its first `>`.
    quotes: bool,
    /// The style sheet passed last, with the attributes of its tag.
    style: Option<(&'a str, &'a str)>,
}

impl<'a> Scanner<'a> {
    fn new(html: &'a str) -> Scanner<'a> {
        Scanner {
            html,
            at: 0,
            done: false,
            quotes: true,
            style: None,
        }
    }

    /// The text up to the next piece of markup, and that piece. Comments, scripts, style sheets
    /// and titles are passed as a whole; one that never ends takes the rest of the mail with it.
    fn next(&mut self) -> Option<(&'a str, Markup<'a>)> {
        if self.done {
            return None;
        }
        let html = self.html;
        let start = self.at;
        let mut from = start;
        while let Some(lt) = html[from..].find('<').map(|i| from + i) {
            let rest = &html[lt + 1..];
            let text = &html[start..lt];
            let first = rest.bytes().next().unwrap_or(b' ');
            if rest.starts_with("!--") {
                // `<!-->` is a whole comment, so the end is searched from the dashes of the start.
                self.pass(html[lt + 2..].find("-->").map(|i| lt + 2 + i + 3));
                return Some((text, Markup::Nothing));
            }
            if matches!(first, b'!' | b'?') {
                self.pass(rest.find('>').map(|i| lt + 1 + i + 1));
                return Some((text, Markup::Nothing));
            }
            let closing = first == b'/';
            let name_at = lt + 1 + usize::from(closing);
            if !html[name_at..].starts_with(|c: char| c.is_ascii_alphabetic()) {
                from = lt + 1;
                continue;
            }
            let name_end = html[name_at..]
                .find(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>'))
                .map_or(html.len(), |i| name_at + i);
            let name = lowercase(&html[name_at..name_end]);
            let Some(end) = self.tag_end(name_end) else {
                self.done = true;
                return Some((text, Markup::Nothing));
            };
            self.at = end + 1;
            if closing {
                return Some((text, Markup::Close { name }));
            }
            let attrs = &html[name_end..end];
            if matches!(name.as_ref(), "script" | "style" | "title") {
                let close = find_close(&html[self.at..], &name).map(|i| self.at + i);
                if name == "style" {
                    self.style = Some((attrs, &html[self.at..close.unwrap_or(html.len())]));
                }
                self.pass(close.and_then(|c| html[c..].find('>').map(|i| c + i + 1)));
                return Some((text, Markup::Nothing));
            }
            return Some((text, Markup::Open { name, attrs }));
        }
        self.done = true;
        Some((&html[start..], Markup::Nothing))
    }

    fn pass(&mut self, end: Option<usize>) {
        match end {
            Some(end) => self.at = end,
            None => self.done = true,
        }
    }

    /// Where the `>` of a tag is. One inside a quoted value does not count.
    fn tag_end(&mut self, from: usize) -> Option<usize> {
        let rest = &self.html[from..];
        if self.quotes {
            let mut quote = None;
            let mut last = b' ';
            for (i, b) in rest.bytes().enumerate() {
                match quote {
                    Some(q) if b == q => quote = None,
                    Some(_) => {}
                    None if b == b'>' => return Some(from + i),
                    // Only after `=`, an apostrophe elsewhere is no quote.
                    None if matches!(b, b'"' | b'\'') && last == b'=' => quote = Some(b),
                    None => {}
                }
                if !b.is_ascii_whitespace() {
                    last = b;
                }
            }
            quote?;
            self.quotes = false;
        }
        rest.find('>').map(|i| from + i)
    }
}

fn lowercase(s: &str) -> Cow<'_, str> {
    if s.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(s.to_ascii_lowercase())
    } else {
        Cow::Borrowed(s)
    }
}

fn find_close(html: &str, name: &str) -> Option<usize> {
    html.match_indices("</").map(|(i, _)| i).find(|i| {
        let rest = &html.as_bytes()[i + 2..];
        rest.len() >= name.len()
            && rest[..name.len()].eq_ignore_ascii_case(name.as_bytes())
            && rest
                .get(name.len())
                .is_none_or(|c| matches!(c, b'>' | b'/') || c.is_ascii_whitespace())
    })
}

fn attributes<'a>(attrs: &'a str, mut found: impl FnMut(&'a str, &'a str)) {
    let mut rest = attrs;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if rest.is_empty() {
            return;
        }
        // The first character belongs to the name even if it is `=`, so this always gets ahead.
        let first = rest.chars().next().map_or(0, char::len_utf8);
        let end = rest[first..]
            .find(|c: char| c.is_ascii_whitespace() || matches!(c, '=' | '/'))
            .map_or(rest.len(), |i| first + i);
        let key = &rest[..end];
        rest = rest[end..].trim_start();
        let Some(value) = rest.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''));
        let (value, after) = match quote {
            Some(q) => value[1..].split_once(q).unwrap_or((&value[1..], "")),
            None => value.split_at(
                value
                    .find(|c: char| c.is_ascii_whitespace())
                    .unwrap_or(value.len()),
            ),
        };
        found(key, value);
        rest = after;
    }
}

// ---------------------------------------------------------------------------------------------
// Styles

#[derive(Debug, Clone, Copy, PartialEq)]
enum Property {
    Display,
    Visibility,
    Opacity,
    FontSize,
    Color,
    Overflow,
    Height,
    MaxHeight,
    Width,
    MaxWidth,
    MinHeight,
    MinWidth,
    /// From `display`: whether the element is a box, which `inline` is not.
    Boxed,
}

#[derive(Debug, Clone, Copy)]
struct Declaration {
    property: Property,
    /// Whether this value is one that hides.
    hides: bool,
    important: bool,
}

/// Counts more than any selector.
const INLINE: u32 = 1 << 12;

/// What applies to one element, each with its weight.
#[derive(Default)]
struct Style([Option<(u32, bool)>; 13]);

impl Style {
    fn set(&mut self, d: &Declaration, specificity: u32, order: usize) {
        let weight = u32::from(d.important) << 30 | specificity << 16 | order as u32;
        let slot = &mut self.0[d.property as usize];
        if slot.is_none_or(|(w, _)| weight >= w) {
            *slot = Some((weight, d.hides));
        }
    }

    fn get(&self, p: Property) -> Option<bool> {
        self.0[p as usize].map(|(_, hides)| hides)
    }
}

/// Finds the declarations that decide whether text is seen.
fn declarations(css: &str, mut found: impl FnMut(Declaration)) {
    for part in css.split(';') {
        let Some((name, value)) = part.split_once(':') else {
            continue;
        };
        let name = name.trim();
        // Quick way out for the many that do not matter.
        if !matches!(name.len(), 4..=10) {
            continue;
        }
        let name = lowercase(name);
        let value = value.trim().to_ascii_lowercase();
        let (value, important) = match value.split_once('!') {
            Some((v, rest)) => (v.trim_end(), rest.trim() == "important"),
            None => (value.as_str(), false),
        };
        if value.is_empty() || matches!(value, "inherit" | "unset" | "revert") {
            continue;
        }
        let small = |limit: f32| length(value).map(|px| px <= limit);
        let (property, hides) = match name.as_ref() {
            "display" => (Property::Display, Some(value == "none")),
            "visibility" => (Property::Visibility, Some(matches!(value, "hidden" | "collapse"))),
            "opacity" => (
                Property::Opacity,
                Some(value.parse::<f32>().is_ok_and(|n| n < 0.01)),
            ),
            "color" => (Property::Color, Some(is_transparent(value))),
            "font-size" => (Property::FontSize, font_size(value)),
            "font" => (
                Property::FontSize,
                value
                    .split_whitespace()
                    .find(|w| w.starts_with(|c: char| c.is_ascii_digit() || c == '.') && !is_weight(w))
                    .and_then(|w| font_size(w.split('/').next().unwrap_or_default())),
            ),
            "overflow" => (
                Property::Overflow,
                Some(value.starts_with("hidden") || value.starts_with("clip")),
            ),
            "height" => (Property::Height, Some(small(1.0) == Some(true))),
            "max-height" => (Property::MaxHeight, Some(small(1.0) == Some(true))),
            "width" => (Property::Width, Some(small(1.0) == Some(true))),
            "max-width" => (Property::MaxWidth, Some(small(1.0) == Some(true))),
            // Here `false` says that a minimum is set.
            "min-height" => (
                Property::MinHeight,
                Some(value == "auto" || small(1.0) == Some(true)),
            ),
            "min-width" => (
                Property::MinWidth,
                Some(value == "auto" || small(1.0) == Some(true)),
            ),
            _ => continue,
        };
        if let Some(hides) = hides {
            found(Declaration {
                property,
                hides,
                important,
            });
            if property == Property::Display {
                found(Declaration {
                    property: Property::Boxed,
                    hides: value != "inline",
                    important,
                });
            }
        }
    }
}

fn is_weight(word: &str) -> bool {
    word.len() == 3 && word.ends_with("00") && word.bytes().all(|b| b.is_ascii_digit())
}

/// Whether text in this size cannot be read. `None` for a size that depends on the parent's or
/// is not valid, so the parent decides.
fn font_size(value: &str) -> Option<bool> {
    let relative = value.ends_with('%') || value.ends_with("em") && !value.ends_with("rem");
    match length(value) {
        Some(px) => Some(px <= 1.0),
        None if relative || value.starts_with(|c: char| c.is_ascii_digit()) => None,
        None => Some(false),
    }
}

/// A length in roughly pixels. Zero needs no unit, and is zero in any.
fn length(value: &str) -> Option<f32> {
    let end = value
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+')))
        .unwrap_or(value.len());
    let n: f32 = value[..end].parse().ok()?;
    match value[end..].trim() {
        _ if n == 0.0 => Some(0.0),
        "px" | "pt" => Some(n),
        "rem" => Some(n * 16.0),
        _ => None,
    }
}

fn is_transparent(value: &str) -> bool {
    value == "transparent"
        || value
            .strip_prefix("rgba(")
            .and_then(|v| {
                // Without a fourth part there is no alpha, only the three colors.
                let v = v.trim_end_matches(')');
                v.split_once('/')
                    .map(|(_, alpha)| alpha)
                    .or_else(|| v.split(',').nth(3))
            })
            .is_some_and(|alpha| alpha.trim().parse::<f32>().is_ok_and(|a| a < 0.01))
}

/// `td.hide#x`: a tag, classes and an id, each optional.
#[derive(Debug, Clone, Default)]
struct Compound {
    tag: String,
    classes: Vec<String>,
    id: String,
}

impl Compound {
    /// `None` for what is not understood here, like `:hover` or `[class="x"]`.
    fn parse(s: &str) -> Option<Compound> {
        let mut compound = Compound::default();
        let end = s.find(['.', '#']).unwrap_or(s.len());
        let is_name =
            |n: &str| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'));
        let tag = &s[..end];
        if !tag.is_empty() && tag != "*" {
            if !is_name(tag) {
                return None;
            }
            compound.tag = tag.to_ascii_lowercase();
        }
        let mut rest = &s[end..];
        while !rest.is_empty() {
            let end = rest[1..].find(['.', '#']).map_or(rest.len(), |i| i + 1);
            let name = &rest[1..end];
            if !is_name(name) {
                return None;
            }
            if rest.starts_with('.') {
                compound.classes.push(name.to_string());
            } else {
                compound.id = name.to_string();
            }
            rest = &rest[end..];
        }
        Some(compound)
    }

    fn matches(&self, e: &Element, budget: &mut usize) -> bool {
        // Each class of the selector is searched in the whole class attribute.
        let cost = 1 + self.classes.len() * (1 + e.class.len() / 8);
        *budget = budget.saturating_sub(cost);
        *budget > 0
            && (self.tag.is_empty() || self.tag == e.name)
            && (self.id.is_empty() || self.id == e.id)
            && self.classes.iter().all(|c| e.has_class(c))
    }
}

struct Rule {
    /// `.a .b p` as `[.a, .b, p]`.
    selector: Vec<Compound>,
    specificity: u32,
    declarations: Vec<Declaration>,
}

impl Rule {
    fn matches(&self, element: &Element, open: &[Element], budget: &mut usize) -> bool {
        let Some((last, above)) = self.selector.split_last() else {
            return false;
        };
        if !last.matches(element, budget) {
            return false;
        }
        let mut parents = open.iter().rev().take(MAX_WALK);
        above.iter().rev().all(|c| parents.any(|p| c.matches(p, budget)))
    }
}

/// The rules of all style sheets that have a say in what is seen.
fn style_rules(html: &str) -> Vec<Rule> {
    let mut rules = Vec::new();
    if find_style(html) {
        let mut scan = Scanner::new(html);
        while scan.next().is_some() {
            if let Some((attrs, css)) = scan.style.take() {
                let mut applies = true;
                attributes(attrs, |key, value| {
                    if key.eq_ignore_ascii_case("media") {
                        applies = is_for_every_screen(value);
                    }
                });
                if applies {
                    parse_css(&without_comments(css), &mut rules);
                }
            }
        }
    }
    rules
}

fn find_style(html: &str) -> bool {
    html.as_bytes()
        .windows(6)
        .any(|w| w[0] == b'<' && w.eq_ignore_ascii_case(b"<style"))
}

fn is_for_every_screen(media: &str) -> bool {
    let media = media.trim().to_ascii_lowercase();
    matches!(media.as_str(), "" | "all" | "screen" | "only screen")
}

fn without_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(at) = rest.find("/*") {
        out.push_str(&rest[..at]);
        rest = rest[at + 2..].split_once("*/").map_or("", |(_, after)| after);
    }
    out.push_str(rest);
    // Around a style sheet, for browsers of long ago.
    out.replace("<!--", " ").replace("-->", " ")
}

fn parse_css(css: &str, rules: &mut Vec<Rule>) {
    let mut rest = css;
    while let Some(brace) = rest.find('{') {
        // `@import "x";` has no block.
        let prelude = rest[..brace].rsplit(';').next().unwrap_or_default().trim();
        let body = &rest[brace + 1..];
        let mut depth = 1;
        let end = body
            .bytes()
            .position(|b| {
                match b {
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    _ => {}
                }
                depth == 0
            })
            .unwrap_or(body.len());
        let block = &body[..end];
        rest = body.get(end + 1..).unwrap_or_default();
        if let Some(at) = prelude.strip_prefix('@') {
            // Rules for phones, printers or dark screens say nothing about this one.
            if at.get(..5).is_some_and(|w| w.eq_ignore_ascii_case("media")) {
                let media = at[5..].to_ascii_lowercase();
                if is_for_every_screen(&media) {
                    parse_flat(block, false, rules);
                } else if media.contains("min-width") && !media.contains("print") {
                    // May well apply to a wide reading pane, so what it shows is taken.
                    parse_flat(block, true, rules);
                }
            }
            continue;
        }
        add_rule(prelude, block, false, rules);
    }
}

/// Rules inside `@media`, which hold no further blocks that matter here.
fn parse_flat(css: &str, only_showing: bool, rules: &mut Vec<Rule>) {
    for rule in css.split('}') {
        if let Some((prelude, block)) = rule.split_once('{') {
            add_rule(prelude.trim(), block, only_showing, rules);
        }
    }
}

/// Of the declarations of a block those that count: the last one for each property, with and
/// without `!important`. Every selector of the block gets a copy, so there must not be many.
fn effective<'a>(all: impl Iterator<Item = &'a Declaration>) -> Vec<Declaration> {
    let mut kept: Vec<Declaration> = Vec::new();
    for d in all {
        match kept
            .iter_mut()
            .find(|k| k.property == d.property && k.important == d.important)
        {
            Some(k) => *k = *d,
            None => kept.push(*d),
        }
    }
    kept
}

fn add_rule(prelude: &str, block: &str, only_showing: bool, rules: &mut Vec<Rule>) {
    let mut all = Vec::new();
    declarations(block, |d| all.push(d));
    if all.is_empty() {
        return;
    }
    let showing = effective(all.iter().filter(|d| !d.hides));
    let all = effective(all.iter());
    for selector in prelude.split(',') {
        if rules.len() >= MAX_RULES {
            return;
        }
        let spaced = selector.replace(['>', '+', '~'], " ");
        let parts: Option<Vec<Compound>> = spaced.split_whitespace().map(Compound::parse).collect();
        // `.a > .b` is taken for `.a .b` only when it shows something, in doubt text is seen.
        let exact = !only_showing && parts.is_some() && !selector.contains(['>', '+', '~']);
        let selector = match parts {
            Some(parts) => parts,
            // Of a selector that is not understood, the last part has to do.
            None => match spaced.split_whitespace().last().and_then(Compound::parse) {
                Some(last) => vec![last],
                None => continue,
            },
        };
        let declarations = if exact { &all } else { &showing };
        if selector.is_empty() || declarations.is_empty() {
            continue;
        }
        let specificity = selector
            .iter()
            .map(|c| {
                64 * u32::from(!c.id.is_empty()) + 8 * c.classes.len() as u32 + u32::from(!c.tag.is_empty())
            })
            .sum::<u32>()
            .min(INLINE - 1);
        rules.push(Rule {
            selector,
            specificity,
            declarations: declarations.clone(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::parse::html_to_text;
    use super::style_rules;

    #[track_caller]
    fn sees(html: &str, text: &str) {
        assert_eq!(html_to_text(html).replace('\n', " "), text, "{html}");
    }

    #[test]
    fn text_hidden_on_the_element_is_left_out() {
        for style in [
            "display:none",
            "DISPLAY : None !important",
            "display:none;display:none!important;mso-hide:all",
            "visibility:hidden",
            "opacity:0",
            "font-size:0",
            "font-size:1px;line-height:1px;color:#ffffff",
            "font:0/0 a",
            "color:transparent",
            "color:rgba(0, 0, 0, 0)",
            "max-height:0;overflow:hidden",
            "height:0px;overflow:hidden",
            "width:0;overflow:hidden",
        ] {
            sees(
                &format!("<div style=\"{style}\">Only <b>here</b> 4711</div><p>Hello</p>"),
                "Hello",
            );
        }
        sees("<div style='display:none'>x</div>Hello", "Hello");
        sees("<div style=display:none>x</div>Hello", "Hello");
        sees("<span style=\"display:none\">x<div>y</div></span>Hello", "Hello");
    }

    #[test]
    fn text_that_only_looks_hidden_stays() {
        for style in [
            "display:block",
            "display:none;display:block",
            "display:none!important;display:block!important",
            "max-height:0",
            "height:0",
            "overflow:hidden",
            "overflow:hidden;max-height:100px",
            "opacity:0.9",
            "font-size:14px",
            "font-size:0.9em",
            "font:bold 14px/20px Arial",
            "font:400 14px Arial",
            "font-size:small",
            "color:#fff",
            "color:rgba(0,0,0,0.87)",
            "color:rgba(0,0,0)",
            "width:0;min-width:100%;overflow:hidden",
            "height:0;min-height:100px;overflow:hidden",
            "display:inline;max-height:0;overflow:hidden",
            "background:url(data:image/png;base64,display:none)",
        ] {
            sees(&format!("<div style=\"{style}\">Hello</div>"), "Hello");
        }
        // Heights do not cut cells, and mean nothing for a word in a line.
        sees(
            "<table><tr><td style=\"height:0;overflow:hidden\">Hello</td></tr></table>",
            "Hello",
        );
        sees(
            "<span style=\"max-height:0;overflow:hidden\">Hello</span>",
            "Hello",
        );
        sees(
            "<span style=\"display:inline;max-height:0;overflow:hidden\">Hello</span>",
            "Hello",
        );
    }

    #[test]
    fn layouts_that_reset_the_font_size_are_seen() {
        // The gaps between columns are closed this way.
        sees(
            "<td style=\"font-size:0\"> a <div style=\"font-size:16px\">One <b>two</b></div> b </td><td>Three</td>",
            "One two Three",
        );
        sees(
            "<style>.t{font-size:14px}</style><div style=\"font-size:0px\"><span class=\"t\">One</span></div>",
            "One",
        );
        sees(
            "<style>.box > p{font-size:14px}</style><div class=box style=\"font-size:0px\"><p>One</p></div>",
            "One",
        );
        sees(
            "<p style=\"visibility:hidden\">a <span style=\"visibility:visible\">One</span></p>",
            "One",
        );
        sees(
            "<div style=\"font-size:0\"><span style=\"font-size:2em\">x</span></div>One",
            "One",
        );
    }

    #[test]
    fn style_sheets_hide_text_too() {
        let mail = |css: &str| {
            format!("<html><head><style type=\"text/css\">{css}</style></head><body class=\"b\"><div class=\"a pre\" id=\"p\">4711</div>Hello</body></html>")
        };
        for css in [
            ".pre{display:none}",
            "/* x */ .other, div.pre { color: #fff; display: none !important; }",
            "#p{font-size:1px}",
            ".b .pre{display:none}",
            "@import url(x.css); .pre{display:none}",
            "@media screen { .pre{display:none} }",
            "<!-- .pre{display:none} -->",
            ".pre{display:block} .pre{display:none}",
            "div.pre{display:none} .pre{display:block}",
        ] {
            sees(&mail(css), "Hello");
        }
        for css in [
            "@media only screen and (max-width:600px){.x{color:red} .pre{display:none}}",
            "@media print{.pre{display:none}}",
            ".c .pre{display:none}",
            ".Pre{display:none}",
            ".pre{display:none} @media (min-width:480px){.pre{display:block!important}}",
            ".c > .pre{display:none}",
            ".pre:hover{display:none}",
            ".pre{display:none} .pre{display:block}",
            ".pre{display:none} #p{display:block}",
            "p{display:none}",
            ".pre{display:none",
        ] {
            let seen = if css == ".pre{display:none" {
                "Hello"
            } else {
                "4711 Hello"
            };
            sees(&mail(css), seen);
        }
        sees(
            "<style>.a{display:none}</style><p class=a style=\"display:block\">One</p>",
            "One",
        );
        sees("<style media=\"print\">p{display:none}</style><p>One</p>", "One");
        // Meant for Outlook, everyone else takes it for a comment.
        sees(
            "<!--[if mso]><style>p{display:none}</style><![endif]--><p>One</p>",
            "One",
        );
    }

    #[test]
    fn leftovers_for_outlook_are_left_out() {
        sees(
            "<head><title>Subject</title><!--[if gte mso 9]><xml><o:OfficeDocumentSettings>\
             <o:PixelsPerInch>96</o:PixelsPerInch></o:OfficeDocumentSettings></xml><![endif]--></head>\
             <!--[if !mso]><!--><p>Hello</p><!--<![endif]--><![if !mso]><p>you</p><![endif]>",
            "Hello you",
        );
    }

    #[test]
    fn elements_end_where_a_browser_ends_them() {
        sees("<p style=\"display:none\">x<p>One</p>", "One");
        sees("<p style=\"display:none\">x<table><tr><td>One</table>", "One");
        sees(
            "<table><tr><td style=\"display:none\">x<td>One<tr><td>Two</table>",
            "One Two",
        );
        sees(
            "<table><tr><td><div style=\"display:none\">x</td><td>One</td></tr></table>",
            "One",
        );
        sees("<ul><li style=\"display:none\">x<li>One</ul>", "One");
        sees("<div style=\"display:none\"><br>x<img src=a></div>One", "One");
        sees("<div style=\"display:none\">x</span></p>y</div>One", "One");
        sees(
            "<div style=\"display:none\"><table><tr><td></div>x</td></tr></table></div>One",
            "One",
        );
        // Cut off, as the start of a mail is.
        sees("One<div style=\"display:none\">x", "One");
        sees("One <a href=\"https://exam", "One");
    }

    /// The reading pane shows the mail after `sanitize_html`, so nothing may be missing or extra
    /// compared to that.
    #[test]
    fn the_reading_pane_shows_the_same_text() {
        for html in [
            "<html><head><title>x</title></head><body><p>One</p></body></html>",
            "<template><p>x</p></template><p>One</p>",
            "<body><style>.a{display:none}</style><div class=\"a\">x</div><p hidden>Two</p><button>Three</button></body>",
            "<o:p>One</o:p><textarea>Two</textarea><iframe src=\"x\">Three</iframe><object>Four</object>",
            "<svg><text>x</text></svg><select><option>One</option></select><p>Two</p>",
        ] {
            let pane = super::super::sanitize::sanitize_html(html, &Default::default()).html;
            assert_eq!(html_to_text(html), html_to_text(&pane), "{html}\n{pane}");
        }
    }

    #[test]
    fn odd_markup_is_read() {
        sees("1 < 2 and <3", "1 < 2 and <3");
        sees("<p title=\"a > b\">One</p>", "One");
        sees("<p title=it's>One</p><p>it's</p>", "One it's");
        sees("<a href=\"x>One</a> two", "One two");
        sees("<p =x \u{e4}=\u{f6}>One</p>", "One");
        sees("<template><p>x</p></template>One", "One");
        sees(
            "<noscript><xml><o:PixelsPerInch>96</o:PixelsPerInch></xml></noscript>One",
            "One",
        );
        sees("", "");
        sees("<", "<");
        sees("</", "</");
        sees("<!", "");
        sees("<p", "");
        // Deep and broken markup ends in reasonable time.
        let deep = "<i class=x>".repeat(20_000) + &"</b>".repeat(20_000) + "One";
        sees(&deep, "One");
        // Too much to match, so the style sheets are left aside.
        let costly = format!(
            "<style>.h{{display:none}}{}</style><p class=h>One</p>{}{}",
            "i .z .x{color:red}".repeat(1999),
            "<i>".repeat(300),
            "<i class=x></i>".repeat(20_000),
        );
        sees(&costly, "One");
        // A long block for many selectors: only what counts of it is kept, so neither memory nor
        // time grow with one times the other.
        let long = format!(
            "<style>{}{{{}display:none}}</style>{}<p>One</p>",
            "i,".repeat(1999) + "i",
            "display:block;".repeat(10_000),
            "<i>x</i>".repeat(100),
        );
        sees(&long, "One");
        let rules = style_rules(&long);
        assert_eq!(rules.len(), 2000);
        assert!(rules.iter().all(|r| r.declarations.len() == 2));
    }
}
