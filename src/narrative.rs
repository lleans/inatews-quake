//! BMKG's written report is an HTML fragment. The page puts it into its document, so it is rebuilt here
//! from a small list of tags: no attributes survive, everything else is text, and every tag is closed.

const TAGS: [&str; 14] = [
    "p", "br", "strong", "b", "em", "i", "u", "h3", "h4", "ul", "ol", "li", "sub", "sup",
];
/// Elements whose content is code or hidden, not text.
const DROP_WITH_CONTENT: [&str; 7] = [
    "script", "style", "title", "template", "textarea", "iframe", "noscript",
];
/// A real report is about 3 KB. This runs in the object that does everything else.
const MAX_BYTES: usize = 64 * 1024;
/// How deep tags may nest. A report needs a few levels.
const MAX_DEPTH: usize = 32;

/// None when nothing readable is left, or the report is far larger than any real one.
pub fn sanitise(html: &str) -> Option<String> {
    (html.len() <= MAX_BYTES).then(|| rebuild(html)).flatten()
}

/// Takes time in proportion to the length of `html`, whatever is in it.
fn rebuild(html: &str) -> Option<String> {
    let mut out = String::with_capacity(html.len());
    let mut open: Vec<&'static str> = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        let (before, tail) = rest.split_at(at);
        push_text(&mut out, before);
        rest = match read_tag(tail) {
            Some((tag, after)) => {
                let dropped = (!tag.closing)
                    .then(|| {
                        DROP_WITH_CONTENT
                            .iter()
                            .find(|name| tag.name.eq_ignore_ascii_case(name))
                    })
                    .flatten();
                match dropped {
                    Some(name) => skip_element(after, name),
                    None => {
                        write_tag(&mut out, &mut open, &tag);
                        after
                    }
                }
            }
            None => {
                out.push_str("&lt;");
                tail.get(1..).unwrap_or_default()
            }
        };
    }
    push_text(&mut out, rest);
    while let Some(name) = open.pop() {
        close(&mut out, name);
    }
    let out = out.trim();
    has_text(out).then(|| out.to_string())
}

struct Tag<'a> {
    name: &'a str,
    closing: bool,
}

/// Reads `<...>` at the start of `text`. A comment or declaration comes back with an empty name.
fn read_tag(text: &str) -> Option<(Tag<'_>, &str)> {
    let inner = text.strip_prefix('<')?;
    let nameless = Tag {
        name: "",
        closing: false,
    };
    if let Some(comment) = inner.strip_prefix("!--") {
        return Some((nameless, comment.split_once("-->").map_or("", |(_, after)| after)));
    }
    if inner.starts_with(['!', '?']) {
        return Some((nameless, inner.split_once('>').map_or("", |(_, after)| after)));
    }
    let closing = inner.starts_with('/');
    let inner = inner.strip_prefix('/').unwrap_or(inner);
    if !inner.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let end = inner
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(inner.len());
    let (name, attributes) = inner.split_at_checked(end)?;
    // a ">" inside a quoted attribute does not end the tag
    let mut quote = None;
    for (at, c) in attributes.char_indices() {
        match (quote, c) {
            (None, '>') => return Some((Tag { name, closing }, attributes.get(at + 1..)?)),
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if q == c => quote = None,
            _ => {}
        }
    }
    // never closed: the rest of the file is inside this tag
    Some((nameless, ""))
}

fn skip_element<'a>(text: &'a str, name: &str) -> &'a str {
    // compared in place: a lowercased copy of the rest for every such element would add up
    let closes = |at: &usize| {
        text.get(at + 2..at + 2 + name.len())
            .is_some_and(|found| found.eq_ignore_ascii_case(name))
    };
    text.match_indices("</")
        .map(|(at, _)| at)
        .find(closes)
        .and_then(|at| text.get(at..))
        .and_then(|end| end.split_once('>'))
        .map_or("", |(_, after)| after)
}

fn write_tag(out: &mut String, open: &mut Vec<&'static str>, tag: &Tag) {
    let Some(name) = TAGS.iter().copied().find(|t| tag.name.eq_ignore_ascii_case(t)) else {
        return;
    };
    if name == "br" {
        out.push_str("<br>");
    } else if tag.closing {
        if open.contains(&name) {
            // closing an outer tag closes what is open inside it
            while let Some(inner) = open.pop() {
                close(out, inner);
                if inner == name {
                    break;
                }
            }
        }
    } else if open.len() < MAX_DEPTH {
        out.push('<');
        out.push_str(name);
        out.push('>');
        open.push(name);
    }
}

fn close(out: &mut String, name: &str) {
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

/// Escapes text. Entities the source already wrote (`&nbsp;`, `&#176;`) are kept.
fn push_text(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(at) = rest.find(['&', '>']) {
        let (before, tail) = rest.split_at(at);
        out.push_str(before);
        out.push_str(match tail.starts_with('&') {
            true if is_entity(tail) => "&",
            true => "&amp;",
            false => "&gt;",
        });
        rest = tail.get(1..).unwrap_or_default();
    }
    out.push_str(rest);
}

fn is_entity(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('&') else {
        return false;
    };
    // the longest is "#" and 10 more, so a ";" further on cannot count and is not looked for
    let end = rest.bytes().take(12).position(|b| b == b';');
    let Some(name) = end.and_then(|end| rest.get(..end)) else {
        return false;
    };
    let body = name.strip_prefix('#').unwrap_or(name);
    (1..=10).contains(&body.len()) && body.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn has_text(html: &str) -> bool {
    let mut inside = false;
    html.replace("&nbsp;", " ").chars().any(|c| {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            _ => return !inside && !c.is_whitespace(),
        }
        false
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(html: &str) -> String {
        sanitise(html).unwrap_or_default()
    }

    #[test]
    fn a_real_report_keeps_its_text_and_loses_its_attributes() {
        let raw = include_str!("../tests/samples/20261218140942_narasi.txt");
        let out = clean(raw);
        assert!(raw.contains("style="));
        assert!(out.starts_with("<p><strong>GEMPABUMI TEKTONIK M6,8 DI SABURAIJUA"));
        assert!(out.contains("9,77&deg; LS") && out.contains("<em>update</em>"));
        assert!(!out.contains("style") && !out.contains('='));
        assert_eq!(out.matches("<p>").count(), out.matches("</p>").count());
        assert_eq!(out.matches("<strong>").count(), out.matches("</strong>").count());
    }

    #[test]
    fn scripts_handlers_and_links_do_not_survive() {
        assert_eq!(clean("a<script>alert(1)</script>b"), "ab");
        assert_eq!(clean("a<SCRIPT src=x>alert(1)</ScRiPt >b"), "ab");
        assert_eq!(
            clean("<style>p{}</style><p onclick=\"x()\" style='a>b'>hi</p>"),
            "<p>hi</p>"
        );
        assert_eq!(
            clean("<a href=\"javascript:x()\">text</a><img src=x onerror=x()>"),
            "text"
        );
        assert_eq!(clean("<svg/onload=alert(1)>x"), "x");
        assert_eq!(clean("<iframe src=//x></iframe>x<object data=x>y</object>"), "xy");
        assert_eq!(clean("a<!-- <p>hidden</p> -->b<!DOCTYPE x>c<?php x ?>d"), "abcd");
    }

    #[test]
    fn broken_markup_cannot_escape() {
        assert_eq!(clean("a<script>never closed"), "a");
        assert_eq!(clean("a<p title=\"never closed"), "a");
        assert_eq!(clean("<p>a<strong>b</p>c"), "<p>a<strong>b</strong></p>c");
        assert_eq!(clean("x</p></div>y"), "xy");
        assert_eq!(
            clean("<<script>script>alert(1)<</script>/script>"),
            "&lt;&lt;/script&gt;".replace("&lt;/script&gt;", "/script&gt;")
        );
        assert_eq!(
            clean("M<5 & depth>3 &lt;script&gt; &bogus"),
            "M&lt;5 &amp; depth&gt;3 &lt;script&gt; &amp;bogus"
        );
        assert_eq!(clean("<scr<script>ipt>x"), "ipt&gt;x");
    }

    #[test]
    fn output_only_ever_contains_plain_allowed_tags() {
        let nasty =
            "<p/onmouseover=x><B ONCLICK=1>é<br/><li <p>></b>\u{0}<math><mi xlink:href=x>z<h3><h4></h3>'\"";
        let out = clean(nasty);
        let mut rest = out.as_str();
        while let Some((_, tail)) = rest.split_once('<') {
            let (tag, after) = tail.split_once('>').unwrap();
            assert!(TAGS.contains(&tag.trim_start_matches('/')), "{tag}");
            rest = after;
        }
        assert_eq!(clean(&out), out, "sanitising twice changes nothing");
    }

    /// Inputs made to be slow or deep, `size` bytes each.
    fn hostile(size: usize) -> Vec<String> {
        let fill = |unit: &str| unit.repeat(size / unit.len());
        let half = |unit: &str| unit.repeat(size / 2 / unit.len());
        vec![
            fill("<style></style>"),
            fill("&"),
            format!("{}{}", half("<b>"), half("</i>")),
            format!("{}{}", half("<p>"), half("x</p>")),
            format!("<script>{}", fill("</é")),
            fill("<a b='>"),
            fill("<!--"),
            fill("<"),
        ]
    }

    fn balanced(html: &str) -> bool {
        TAGS.iter().all(|t| {
            html.matches(&format!("<{t}>")).count() == html.matches(&format!("</{t}>")).count() || *t == "br"
        })
    }

    #[test]
    fn hostile_reports_take_little_time() {
        // far above the size limit, so that only work in proportion to the length passes
        for input in hostile(16 * MAX_BYTES) {
            let start = std::time::Instant::now();
            let out = rebuild(&input);
            let taken = start.elapsed();
            assert!(taken.as_secs() < 3, "{taken:?} for {:.20}", input);
            if let Some(out) = out {
                assert!(balanced(&out), "{:.20}", input);
            }
        }
    }

    #[test]
    fn hostile_reports_of_the_largest_size_come_out_clean() {
        for input in hostile(MAX_BYTES) {
            if let Some(out) = sanitise(&input) {
                assert!(balanced(&out), "{:.20}", input);
                // not `sanitise`: escaping can make the output longer than a report may be
                assert_eq!(rebuild(&out).as_deref(), Some(out.as_str()), "{:.20}", input);
            }
        }
    }

    #[test]
    fn an_oversized_report_is_refused() {
        assert!(sanitise(&"x".repeat(MAX_BYTES)).is_some());
        assert_eq!(sanitise(&"x".repeat(MAX_BYTES + 1)), None);
    }

    #[test]
    fn deep_nesting_loses_its_tags_and_keeps_its_text() {
        let out = clean(&format!("{}x{}", "<b>".repeat(100), "</b>".repeat(100)));
        assert_eq!(
            out,
            format!("{}x{}", "<b>".repeat(MAX_DEPTH), "</b>".repeat(MAX_DEPTH))
        );
        let out = clean(&format!("{}<i>y<br>", "<b>".repeat(MAX_DEPTH)));
        assert!(!out.contains("<i>") && out.contains("y<br>"), "{out}");
    }

    #[test]
    fn entities_and_closing_tags_at_their_limits() {
        assert_eq!(clean("&#1234567890;&abcdefghij;"), "&#1234567890;&abcdefghij;");
        assert_eq!(clean("&abcdefghijk;"), "&amp;abcdefghijk;");
        assert_eq!(clean("&ééééééé;&"), "&amp;ééééééé;&amp;");
        assert_eq!(clean("a<style></styl</é</STYLE>b"), "ab");
    }

    #[test]
    fn nothing_readable_is_none() {
        for empty in ["", "  \n", "<p>&nbsp;</p>", "<p></p><br>", "<script>x</script>"] {
            assert_eq!(sanitise(empty), None, "{empty}");
        }
    }
}
