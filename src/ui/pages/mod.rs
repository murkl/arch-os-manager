pub mod cleanup;
pub mod features;
pub mod firmware;
pub mod follow;
pub mod home;
pub mod log;
pub mod mirrors;
pub mod news;
pub mod packages;
pub mod pacnew;
pub mod repair;
pub mod review;
pub mod run;
pub mod services;
pub mod settings;
pub mod splash;
pub mod upgrade;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::widgets::detail::{Act, Block, Detail};
use super::{Ctx, Does, Flow, Key, Page};
use crate::data::zone;
use crate::i18n::{t, tf};

/// A page that is facts and their actions, under a title.
pub struct DetailPage {
    title: &'static str,
    detail: Detail,
}

impl DetailPage {
    pub fn new(title: &'static str, body: Vec<Block>, acts: Vec<Act>) -> DetailPage {
        let mut detail = Detail::default();
        detail.set(body, acts);
        DetailPage { title, detail }
    }

    /// With the head of the facts kept at the top while the rest scrolls.
    pub fn pin_head(mut self) -> DetailPage {
        self.detail.pin_head();
        self
    }
}

impl Page for DetailPage {
    fn title(&self) -> String {
        self.title.into()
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

/// The footer of a plain list.
pub fn list_hints(filter: bool) -> Vec<(&'static str, Does)> {
    if filter {
        return vec![
            ("↑↓", Does::Choose),
            ("⏎", Does::Open),
            ("esc", Does::CloseFilter),
        ];
    }
    vec![
        ("↑↓", Does::Choose),
        ("⏎", Does::Open),
        ("f", Does::Filter),
        ("esc", Does::Back),
    ]
}

/// How long ago, in days of the calendar.
pub fn ago(then: jiff::Timestamp) -> String {
    match days(then, jiff::Timestamp::now(), zone()) {
        0 => t("today").to_string(),
        1 => t("yesterday").to_string(),
        n => tf("{n} days ago", &[("n", &n)]),
    }
}

/// The midnights of `zone` between two moments.
fn days(then: jiff::Timestamp, now: jiff::Timestamp, zone: &jiff::tz::TimeZone) -> i32 {
    let date = |at: jiff::Timestamp| at.to_zoned_datetime(zone.clone()).date();
    (date(now) - date(then)).get_days().max(0)
}
