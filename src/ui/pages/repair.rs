//! Repair: for an update that fails on a stale lock or an outdated keyring, for a keyring beyond
//! that, and for files a package lost.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::run::{Job, start};
use crate::i18n::t;
use crate::ops::{self, Op};

use crate::ui::icon;
use crate::ui::widgets::list::{List, Picked, Row};
use crate::ui::{Ctx, Does, Flow, Key, Page, Tone};

/// A repair: its name, its icon, and when it helps and what it does.
struct Repair {
    op: Op,
    name: &'static str,
    icon: &'static str,
    note: &'static str,
}

pub struct RepairPage {
    repairs: [Repair; 3],
    list: List<usize>,
}

impl RepairPage {
    pub fn new() -> RepairPage {
        let repairs = [
            Repair {
                op: ops::repair::RUN,
                name: t("Package management"),
                icon: icon::REPAIR,
                note: t("Removes a stale lock, updates the keyring and the system."),
            },
            Repair {
                op: ops::repair::KEYRING,
                name: t("Keyring"),
                icon: icon::KEYRING,
                note: t("Rebuilds the keyring from the keyring packages."),
            },
            Repair {
                op: ops::repair::FILES,
                name: t("Package files"),
                icon: icon::VERIFY,
                note: t("Finds packages with missing or altered files."),
            },
        ];
        let mut rows = Vec::new();
        for (i, r) in repairs.iter().enumerate() {
            // An empty heading is a blank line, between one repair and the next.
            if i > 0 {
                rows.push(Row::heading(""));
            }
            rows.push(Row::new(i, r.name).icon(r.icon, Tone::Normal).note(r.note));
        }
        RepairPage {
            repairs,
            list: List::new(rows),
        }
    }
}

impl Page for RepairPage {
    fn title(&self) -> String {
        t("Repair").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        self.list.draw(area, buf, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        vec![("↑↓", Does::Choose), ("⏎", Does::Run), ("esc", Does::Back)]
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        match self.list.key(key) {
            Picked::Open(i) => {
                let r = &self.repairs[i];
                Flow::Push(start(Job::new(r.op, Vec::new()).named(r.name), ctx))
            }
            Picked::Used => Flow::Stay,
            Picked::Ignored => Flow::Ignored,
        }
    }
}
