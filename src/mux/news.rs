//! RSS / Atom news feeds for MHEG news pages and the ticker.

use anyhow::{bail, Context, Result};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct NewsItem {
    pub title: String,
    pub text: String,
}

/// Downloads and parses a feed (RSS 2.0, RSS 1.0/RDF or Atom). Newest first, as published.
pub fn fetch(url: &str) -> Result<Vec<NewsItem>> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).user_agent("dvbt-tx news").build();
    let body = agent.get(url.trim()).call().with_context(|| format!("fetching {url}"))?.into_string().context("reading the feed")?;
    parse(&body)
}

pub fn parse(xml: &str) -> Result<Vec<NewsItem>> {
    let doc = roxmltree::Document::parse_with_options(xml, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }).context("the feed is not valid XML")?;
    let mut out = Vec::new();
    for n in doc.descendants().filter(|n| n.is_element() && matches!(n.tag_name().name(), "item" | "entry")) {
        let child = |names: &[&str]| {
            names.iter().find_map(|nm| n.children().find(|c| c.is_element() && c.tag_name().name() == *nm).map(|c| c.descendants().filter(|d| d.is_text()).map(|d| d.text().unwrap_or("")).collect::<String>()))
        };
        let title = clean(&child(&["title"]).unwrap_or_default());
        let text = clean(&child(&["description", "summary", "content", "encoded"]).unwrap_or_default());
        if !title.is_empty() || !text.is_empty() {
            out.push(NewsItem { title, text });
        }
    }
    if out.is_empty() {
        bail!("no news items in the feed");
    }
    Ok(out)
}

/// Strips HTML, decodes entities, folds white space and swaps characters the TV fonts may
/// lack (curly quotes, dashes) for plain ones.
pub fn clean(s: &str) -> String {
    let mut t = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                t.push(' ');
            }
            _ if !in_tag => t.push(c),
            _ => {}
        }
    }
    let t = decode_entities(&t);
    let t: String = t
        .chars()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{2032}' => '\'',
            '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{2033}' => '"',
            '\u{2013}' | '\u{2014}' | '\u{2212}' => '-',
            '\u{a0}' | '\t' | '\r' | '\n' => ' ',
            c => c,
        })
        .collect();
    let t = t.replace('\u{2026}', "...");
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest[..rest.len().min(12)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let c = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "rsquo" | "lsquo" => Some('\''),
            "rdquo" | "ldquo" => Some('"'),
            "ndash" | "mdash" => Some('-'),
            "hellip" => None,
            "euro" => Some('€'),
            "pound" => Some('£'),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => {
                out.push('&');
                rest = &rest[1..];
                continue;
            }
        };
        match (ent, c) {
            ("hellip", _) => out.push_str("..."),
            (_, Some(c)) => out.push(c),
            _ => {}
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_rss_and_atom() {
        let rss = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>X</title>
            <item><title>First &amp; best</title><description><![CDATA[<p>Hello <b>world</b> &#8217;s</p>]]></description></item>
            <item><title>Second</title><description>&lt;a href="x"&gt;Link&lt;/a&gt; text</description></item>
            </channel></rss>"#;
        let v = parse(rss).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].title, "First & best");
        assert_eq!(v[0].text, "Hello world 's");
        assert_eq!(v[1].text, "Link text");
        let atom = r#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><title>A</title><summary>S</summary></entry></feed>"#;
        assert_eq!(parse(atom).unwrap()[0], NewsItem { title: "A".into(), text: "S".into() });
    }
}
