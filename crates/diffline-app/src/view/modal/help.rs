//! The keymap, read off the keymap.

use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};
use ratatui::style::Style;

use super::super::parts::KEY_W;
use crate::app::App;
use crate::hit::{Region, Target};
use crate::tui::theme;
use crate::tui::{centered_over as centered, frame, put, put_right, put_trunc, rule};

/// The keymap, read off the keymap.
///
/// Generated rather than written down: a help that is a second list of the
/// bindings is a help that is wrong the first time somebody rebinds a key,
/// and being wrong about that is worse than not being there.
pub(crate) fn help(buf: &mut Buffer, area: Rect, app: &mut App) {
    let rows = app.keys.listing();
    let m = centered(
        area,
        Size::new(
            86,
            ((rows.len() as u16).div_ceil(2) + 6).min(area.height.saturating_sub(2)),
        ),
    );
    frame(buf, m, theme::yellow());
    app.hits.push(Region::plain(Target::Modal, m));
    let base = Style::default().bg(theme::panel());
    put(
        buf,
        m.x + 2,
        m.y + 1,
        m.right() - 2,
        "KEYMAP",
        base.fg(theme::yellow()),
    );
    put_right(
        buf,
        m.right() - 2,
        m.y + 1,
        &match crate::keys::path() {
            Some(p) => format!("{}", p.display()),
            None => "no config directory".into(),
        },
        base.fg(theme::dimmer()),
    );
    rule(buf, m, m.y + 2, theme::border());

    // Anything the reader's file got wrong, before the bindings — a key that
    // does nothing because of a typo three lines up is worth interrupting for.
    let mut top = m.y + 3;
    for problem in app.keys.problems.iter().take(3) {
        if top + 1 >= m.bottom() {
            break;
        }
        put_trunc(
            buf,
            m.x + 2,
            top,
            m.right() - 2,
            &format!("keys: {problem}"),
            base.fg(theme::red()),
        );
        top += 1;
    }

    // Two to a line on desktop, one on a narrow terminal, and as many lines as
    // fit: the rest scroll into view with j/k and the wheel, and the header
    // says there are more.
    let cols = if m.width < 60 { 1 } else { 2 };
    let lines = rows.len().div_ceil(cols);
    let room = (m.bottom().saturating_sub(1).saturating_sub(top)) as usize;
    app.help_scroll = app.help_scroll.min(lines.saturating_sub(room));
    let scroll = app.help_scroll;
    if lines > room {
        let where_ = format!(
            " {}–{} of {} · j/k ",
            scroll + 1,
            (scroll + room).min(lines),
            lines
        );
        put_right(
            buf,
            m.right().saturating_sub(2),
            m.y + 2,
            &where_,
            base.fg(theme::dimmer()),
        );
    }

    let col_w = if cols == 2 {
        m.width / 2
    } else {
        m.width.saturating_sub(2)
    };
    let key_w = KEY_W.min(col_w.saturating_sub(4));
    for (i, (spec, action)) in rows.iter().enumerate() {
        let col = i % cols;
        let Some(line) = (i / cols).checked_sub(scroll) else {
            continue;
        };
        if line >= room {
            break;
        }
        let y = top + line as u16;
        let x = m.x + 2 + col as u16 * col_w;
        let col_right = if cols == 2 {
            x.saturating_add(col_w).saturating_sub(1)
        } else {
            m.right().saturating_sub(2)
        };
        put(
            buf,
            x,
            y,
            x.saturating_add(key_w),
            spec,
            base.fg(theme::yellow()),
        );
        put_trunc(
            buf,
            x.saturating_add(key_w),
            y,
            col_right,
            action.about(),
            base.fg(theme::dim()),
        );
    }
}
