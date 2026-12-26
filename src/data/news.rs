//! The Arch Linux news feed, and its HTML as paragraphs for the terminal.

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Item {
    pub title: String,
    pub link: String,
    pub date: String,
    pub html: String,
}

pub fn parse(xml: &str) -> Result<Vec<Item>, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let items = doc
        .descendants()
        .filter(|n| n.has_tag_name("item"))
        .map(|item| {
            let text = |tag: &str| {
                item.children()
                    .find(|c| c.has_tag_name(tag))
                    .and_then(|c| c.text())
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            };
            let date = jiff::fmt::rfc2822::parse(&text("pubDate"))
                .map(|z| {
                    z.with_time_zone(super::zone().clone())
                        .strftime("%Y-%m-%d")
                        .to_string()
                })
                .unwrap_or_default();
            Item {
                title: text("title"),
                link: text("link"),
                date,
                html: text("description"),
            }
        })
        .collect();
    Ok(items)
}

/// The feed and what was kept of earlier ones: the feed first, then the kept items it no longer
/// lists, in their order.
pub fn merge(feed: Vec<Item>, kept: Vec<Item>) -> Vec<Item> {
    let mut all = feed;
    for item in kept {
        if !all.iter().any(|i| i.link == item.link) {
            all.push(item);
        }
    }
    all
}

/// The links that count as read before the first start: all but the newest, not the whole feed.
pub fn seen(news: &[Item]) -> Vec<String> {
    news.iter().skip(1).map(|item| item.link.clone()).collect()
}

/// The news not read yet, `read` the links of those that were, none before the first start.
pub fn unread<'a>(news: &'a [Item], read: Option<&[String]>) -> Vec<&'a Item> {
    let first;
    let read = match read {
        Some(read) => read,
        None => {
            first = seen(news);
            &first
        }
    };
    let new = |item: &&Item| !read.contains(&item.link);
    news.iter().filter(new).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Para(String),
    Item(String),
    /// Preformatted, one entry per line.
    Code(Vec<String>),
}

/// The few elements the news use, as blocks. Links keep their address after the text.
pub fn blocks(html: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut item = false;
    let mut pre = false;
    let mut href: Option<String> = None;
    let mut link_text = String::new();
    let flush = |out: &mut Vec<Block>, text: &mut String, item: bool, pre: bool| {
        if pre {
            let lines: Vec<String> = text
                .trim_matches('\n')
                .lines()
                .map(str::to_string)
                .collect();
            if !lines.is_empty() {
                out.push(Block::Code(lines));
            }
        } else {
            let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if !t.is_empty() {
                out.push(if item { Block::Item(t) } else { Block::Para(t) });
            }
        }
        text.clear();
    };
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('<') {
            let end = after.find('>').unwrap_or(after.len());
            let tag = &after[..end];
            rest = after.get(end + 1..).unwrap_or("");
            let closing = tag.starts_with('/');
            let name: String = tag
                .trim_start_matches('/')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase();
            match (name.as_str(), closing) {
                ("ul" | "ol", _) => {
                    flush(&mut out, &mut text, item, pre);
                    item = false;
                }
                // A paragraph inside an item, as a loose list has, stays the item.
                ("p" | "div" | "h1" | "h2" | "h3" | "h4" | "blockquote", _) => {
                    flush(&mut out, &mut text, item, pre);
                }
                ("li", false) => {
                    flush(&mut out, &mut text, item, pre);
                    item = true;
                }
                ("li", true) => {
                    flush(&mut out, &mut text, item, pre);
                    item = false;
                }
                ("pre", open) => {
                    flush(&mut out, &mut text, item, pre);
                    pre = !open;
                }
                ("br", _) => text.push('\n'),
                ("a", false) => {
                    href = attribute(tag, "href");
                    link_text.clear();
                }
                ("a", true) => {
                    if let Some(url) = href.take()
                        && url != link_text.trim()
                        && url.starts_with("http")
                    {
                        text.push_str(&format!(" ({url})"));
                    }
                }
                _ => {}
            }
            continue;
        }
        let end = rest.find('<').unwrap_or(rest.len());
        let chunk = decode(&rest[..end]);
        if href.is_some() {
            link_text.push_str(&chunk);
        }
        text.push_str(&chunk);
        rest = &rest[end..];
    }
    flush(&mut out, &mut text, item, pre);
    out
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let start = tag.find(&format!("{name}=\""))? + name.len() + 2;
    let end = tag[start..].find('"')? + start;
    Some(decode(&tag[start..end]))
}

fn decode(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|e| *e < 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let c = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match c {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unread_news_are_those_not_seen_and_one_before_the_first_start() {
        let item = |link: &str| Item {
            title: String::new(),
            link: link.into(),
            date: String::new(),
            html: String::new(),
        };
        let news = ["a", "b", "c"].map(item);
        let links = |read: Option<&[String]>| -> Vec<&str> {
            let unread = unread(&news, read).into_iter();
            unread.map(|item| item.link.as_str()).collect()
        };
        assert_eq!(links(Some(&["b".into()])), ["a", "c"]);
        assert_eq!(links(Some(&[])), ["a", "b", "c"]);
        assert_eq!(links(None), ["a"]);
        assert_eq!(seen(&news), ["b", "c"]);
        assert_eq!(links(Some(&seen(&news))), links(None));
        assert_eq!(unread(&[], None).len(), 0);
    }
}
