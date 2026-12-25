//! The Arch Linux news, read here rather than in a browser.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::data::news::{Block as Html, Item, blocks};
use crate::i18n::t;
use crate::state::State;
use crate::ui::icon;
use crate::ui::widgets::detail::{Act, Block, Detail, loaded};
use crate::ui::widgets::list::{Lead, List, Picked, Row};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Page, Tone};

pub fn unread(ctx: &Ctx) -> usize {
    let read = ctx.state.news_read.as_deref().unwrap_or_default();
    ctx.shared.news.ready().map_or(0, |(items, _)| {
        items.iter().filter(|i| !read.contains(&i.link)).count()
    })
}

/// Remembers an item as read, or as new again, here at once and in state.yaml behind the
/// interface. Only what the feed still lists is kept.
fn mark(ctx: &mut Ctx, link: &str, read: bool) {
    let Some((items, _)) = ctx.shared.news.ready() else {
        return;
    };
    if is_read(ctx, link) == read {
        return;
    }
    let feed: Vec<String> = items.iter().map(|i| i.link.clone()).collect();
    let link = link.to_string();
    let change = move |state: &mut State| {
        let list = state.news_read.get_or_insert_with(Vec::new);
        list.retain(|l| *l != link && feed.contains(l));
        if read {
            list.push(link.clone());
        }
    };
    change(&mut ctx.state);
    crate::ui::fetch::serial(move || {
        State::update(change);
    });
}

fn is_read(ctx: &Ctx, link: &str) -> bool {
    ctx.state
        .news_read
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(|l| l == link)
}

pub struct NewsPage {
    list: List<String>,
}

impl NewsPage {
    pub fn new() -> NewsPage {
        NewsPage {
            list: List::filterable(),
        }
    }
}

impl Page for NewsPage {
    fn title(&self) -> String {
        t("News").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        let Some((items, offline)) = loaded(&ctx.shared.news, area, buf, ctx) else {
            return;
        };
        let read = ctx.state.news_read.as_deref().unwrap_or_default();
        let rows = items
            .iter()
            .map(|i| {
                let new = !read.contains(&i.link);
                Row::new(i.link.clone(), i.title.clone())
                    .detail(i.date.clone(), Tone::Muted)
                    .dot(if new { Tone::Warn } else { Tone::Muted })
            })
            .collect();
        self.list.set(rows);
        let mut list_area = area;
        if *offline {
            crate::ui::draw::put(
                buf,
                area.x,
                area.y,
                &crate::ui::draw::cut(
                    t("Offline. Showing the cache."),
                    area.width.into(),
                    ctx.style.glyphs.ellipsis,
                ),
                area.width,
                ctx.style.tone(Tone::Muted),
            );
            list_area = Rect::new(
                area.x,
                area.y + 2,
                area.width,
                area.height.saturating_sub(2),
            );
        }
        self.list.draw(list_area, buf, ctx);
    }

    fn hints(&self, ctx: &Ctx) -> Vec<(&'static str, Does)> {
        let mut h = super::list_hints(self.list.typing());
        if let Some(link) = self.list.selected().and_then(|r| r.id.as_deref()) {
            let label = if is_read(ctx, link) {
                Does::Unread
            } else {
                Does::Read
            };
            h.insert(2, ("tab", label));
        }
        h
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        if key == Key::Tab {
            if let Some(link) = self.list.selected().and_then(|r| r.id.clone()) {
                let read = is_read(ctx, &link);
                mark(ctx, &link, !read);
            }
            return Flow::Stay;
        }
        match self.list.key(key) {
            Picked::Open(link) => {
                let Some((items, _)) = ctx.shared.news.ready() else {
                    return Flow::Stay;
                };
                let Some(item) = items.iter().find(|i| i.link == link).cloned() else {
                    return Flow::Stay;
                };
                let read = is_read(ctx, &link);
                Flow::Push(Box::new(ArticlePage::new(item, read)))
            }
            Picked::Used => Flow::Stay,
            Picked::Ignored => Flow::Ignored,
        }
    }

    fn typing(&self) -> bool {
        self.list.typing()
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        matches!(ctx.shared.news, Loaded::Loading)
    }
}

pub struct ArticlePage {
    detail: Detail,
}

impl ArticlePage {
    /// Reading changes nothing. The one action marks the item the other way and goes back.
    pub fn new(item: Item, read: bool) -> ArticlePage {
        let mut body = vec![
            Block::Heading(item.title.clone()),
            Block::Text(item.date.clone(), Tone::Muted),
        ];
        // The items of a list stand together. Everything else has a line around it.
        let mut listing = false;
        for b in blocks(&item.html) {
            let listed = matches!(b, Html::Item(_));
            if !(listed && listing) {
                body.push(Block::Blank);
            }
            listing = listed;
            match b {
                Html::Para(text) => body.push(Block::Text(text, Tone::Normal)),
                Html::Item(text) => body.push(Block::Note(Lead::Bullet, text, Tone::Normal)),
                Html::Code(lines) => body.extend(lines.into_iter().enumerate().map(|(n, l)| {
                    let lead = match n {
                        0 => Lead::Icon(icon::COMMAND, Tone::Muted),
                        _ => Lead::None,
                    };
                    Block::Note(lead, l, Tone::Accent)
                })),
            }
        }
        body.push(Block::Blank);
        body.push(Block::Text(item.link.clone(), Tone::Muted));
        let link = item.link;
        let label = if read {
            t("Mark as unread")
        } else {
            t("Mark as read")
        };
        let acts = vec![
            Act::new(label, move |ctx: &mut Ctx| {
                mark(ctx, &link, !read);
                Flow::Pop
            })
            .icon(icon::NEWS)
            .does(if read { Does::Unread } else { Does::Read }),
        ];
        let mut detail = Detail::default();
        detail.set(body, acts);
        // The title and the date stay while the text scrolls.
        detail.pin_head();
        ArticlePage { detail }
    }
}

impl Page for ArticlePage {
    fn title(&self) -> String {
        t("Article").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        self.detail.draw(area, buf, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        self.detail.hints()
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        self.detail.key(key, ctx)
    }
}
