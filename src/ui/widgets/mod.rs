//! What the pages are built from: lists, facts, text boxes and gauges.

pub mod detail;
pub mod editor;
pub mod gauge;
pub mod input;
pub mod list;
pub mod question;

#[cfg(test)]
mod tests {
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    use super::detail::{Block, Detail};
    use super::editor::Editor;
    use super::list::{List, Row};
    use crate::ui::{Ctx, Key, Tone};

    type Draw<'a> = &'a mut dyn FnMut(Rect, &mut Buffer, &Ctx);

    /// The first row on the screen, after the pointer asked `area` for line `to`.
    fn first(draw: Draw, to: Option<usize>, ctx: &Ctx) -> String {
        let area = Rect::new(2, 0, 20, 5);
        let mut buf = Buffer::empty(Rect::new(0, 0, 24, 5));
        ctx.drag.set(to.map(|to| (area, to)));
        draw(area, &mut buf, ctx);
        ctx.drag.set(None);
        let cells = (area.left()..area.right()).map(|x| buf[(x, 0)].symbol().to_string());
        cells.collect::<String>().trim().to_string()
    }

    #[test]
    fn what_a_scrollbar_scrolls_starts_with_the_line_the_pointer_asks_for() {
        let ctx = Ctx::detached();
        let lines: Vec<String> = (0..30).map(|n| format!("line {n}")).collect();

        let mut detail = Detail::default();
        let code = lines.iter().map(|l| (l.clone(), Tone::Normal)).collect();
        detail.set(vec![Block::Code(code)], Vec::new());
        let mut editor = Editor::new(&lines.join("\n"));
        let mut list = List::new(
            lines
                .iter()
                .map(|l| Row::new(l.clone(), l.clone()))
                .collect(),
        );

        let mut draws: [Draw; 3] = [
            &mut |area, buf, ctx| detail.draw(area, buf, ctx),
            &mut |area, buf, ctx| editor.draw(area, buf, ctx),
            &mut |area, buf, ctx| {
                list.draw(area, buf, ctx);
            },
        ];
        for draw in &mut draws {
            assert_eq!(first(draw, None, &ctx), "line 0");
            assert_eq!(first(draw, Some(12), &ctx), "line 12");
            // It stays there once the pointer lets go, and the way back goes as well.
            assert_eq!(first(draw, None, &ctx), "line 12");
            assert_eq!(first(draw, Some(25), &ctx), "line 25");
            assert_eq!(first(draw, Some(3), &ctx), "line 3");
        }
        // Rows with notes go to their top as well, the last one in sight cut off.
        let rows = lines
            .iter()
            .map(|l| Row::new(l.clone(), l.clone()).note("note"));
        let mut noted = List::new(rows.collect());
        for to in [20, 0] {
            let draw: Draw = &mut |area, buf, ctx| {
                noted.draw(area, buf, ctx);
            };
            assert_eq!(first(draw, Some(to), &ctx), format!("line {}", to / 2));
        }
        // The cursor came along, so the keys go on from what is in sight.
        assert_eq!(list.selected().unwrap().label, "line 7");
        editor.key(Key::Char('x'));
        let edited = editor.text();
        assert_eq!(edited.lines().position(|l| l.contains('x')), Some(7));
    }
}
