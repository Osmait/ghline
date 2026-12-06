//! The line along the bottom: the mode, where you are, and the last thing
//! that happened.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, Modal};
use crate::hit::{Region, Target};
use crate::keys::Action;
use crate::tui::theme;
use crate::tui::{fill, pill, put, put_right, put_trunc};

pub(super) fn status_bar(buf: &mut Buffer, area: Rect, app: &mut App) {
    fill(buf, area, theme::panel());
    let base = Style::default().bg(theme::panel());

    let compact = area.width < 60;
    let (mode, mode_bg) = match app.modal {
        Some(Modal::Comment) => (if compact { "INS" } else { "INSERT" }, theme::green()),
        Some(_) => (if compact { "FIND" } else { "SEARCH" }, theme::purple()),
        None if app.visual() => (if compact { "VIS" } else { "VISUAL LINE" }, theme::cyan()),
        None => (if compact { "NOR" } else { "NORMAL" }, theme::yellow()),
    };
    // What has been typed and not yet resolved, shown where vim shows it.
    // A count or a half-finished prefix is a keystroke the reader is in the
    // middle of, and not showing it is how you end up pressing it twice.
    let pending = {
        let mut p = app.count.map(|n| n.to_string()).unwrap_or_default();
        p.push_str(match app.pending {
            crate::app::Pending::Leader => "␣",
            crate::app::Pending::G => "g",
            crate::app::Pending::Z => "z",
            crate::app::Pending::Bracket(crate::shared::nav::Dir::Prev) => "[",
            crate::app::Pending::Bracket(crate::shared::nav::Dir::Next) => "]",
            crate::app::Pending::None => "",
        });
        p
    };

    let toast = format!(" {} ", app.toast);
    let tx = put_right(
        buf,
        area.right(),
        area.y,
        &toast,
        Style::default().bg(theme::sel()).fg(theme::yellow()),
    );
    // Where vim puts it: right of the hint, left of everything else.
    let hx = if pending.is_empty() {
        tx
    } else {
        put_right(
            buf,
            tx.saturating_sub(2),
            area.y,
            &pending,
            base.fg(theme::bright()),
        )
    };

    let mut x = put(
        buf,
        0,
        area.y,
        hx,
        &format!(" {mode} "),
        pill(mode_bg, theme::panel()).add_modifier(Modifier::BOLD),
    );
    if app.modal.is_none() {
        let mode_action = if app.visual() {
            Action::Note
        } else {
            Action::Commands
        };
        app.hits.push(Region::plain(
            Target::Action(mode_action),
            Rect {
                x: 0,
                y: area.y,
                width: x,
                height: 1,
            },
        ));
    }

    let (lo, hi) = app.span();
    let pos = if app.visual() {
        if compact {
            format!("{}L", hi - lo + 1)
        } else {
            format!("{} lines selected", hi - lo + 1)
        }
    } else {
        format!("{}/{}", app.cursor + 1, app.diff_rows().len())
    };

    let pos_w = pos.width() as u16;
    let path_end = if compact {
        hx.saturating_sub(pos_w + 3)
    } else {
        (area.right() / 2).min(hx.saturating_sub(pos_w + 3))
    };
    let path_cols = path_end.saturating_sub(x + 1) as usize;
    let shown_path = if compact {
        crate::tui::tail(app.path(), path_cols)
    } else {
        app.path().to_string()
    };
    x = put_trunc(
        buf,
        x + 1,
        area.y,
        path_end,
        &shown_path,
        base.fg(theme::dim()),
    );

    let left_end = put(
        buf,
        x + 2,
        area.y,
        hx.saturating_sub(1),
        &pos,
        base.fg(theme::dimmer()),
    );

    let hint = if app.visual() {
        "any motion extends · ␣n note on range · o other end · esc cancel"
    } else {
        "j/k move · }/]c hunk/change · ␣ leader · : commands · ␣? help"
    };
    if left_end.saturating_add(2) <= hx.saturating_sub(hint.width() as u16) {
        put_right(
            buf,
            hx.saturating_sub(2),
            area.y,
            hint,
            base.fg(theme::dimmer()),
        );
    }
}
