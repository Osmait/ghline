//! The fuzzy finder.

use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};
use ratatui::style::Style;

use crate::app::{App, FinderTab};
use crate::hit::{Region, Target};
use crate::model::Kind;
use crate::tui::theme;
use crate::tui::{
    centered_over as centered, fill, frame, pill, put, put_right, put_trunc, rule,
    scroll_into_view, vline,
};

pub(crate) fn finder(buf: &mut Buffer, area: Rect, app: &mut App) {
    let want_w = if area.width < 70 {
        area.width.saturating_sub(4)
    } else {
        area.width.saturating_sub(8).min(120)
    };
    let want_h = (area.height * 3 / 4)
        .max(8)
        .min(area.height.saturating_sub(2));
    let m = centered(area, Size::new(want_w, want_h));
    frame(buf, m, theme::yellow());
    // The box itself first, so a click inside it never reaches the panes it
    // covers; the result rows go in after and win where they overlap.
    app.hits.push(Region::plain(Target::Modal, m));
    let base = Style::default().bg(theme::panel());

    let mut x = m.x + 2;
    for (i, t) in FinderTab::ALL.into_iter().enumerate() {
        let on = t == app.finder_tab;
        let style = if on {
            pill(theme::yellow(), theme::panel())
        } else {
            base.fg(theme::dim())
        };
        let from = x;
        x = put(
            buf,
            x,
            m.y + 1,
            m.right() - 2,
            &format!(" {} ", t.label()),
            style,
        );
        // each tab a target of its own, as tab is: a click picks it
        app.hits.push(Region::plain(
            Target::FinderTab(i),
            Rect {
                x: from,
                y: m.y + 1,
                width: x.saturating_sub(from),
                height: 1,
            },
        ));
        x += 1;
    }
    if x.saturating_add(9) <= m.right().saturating_sub(2) {
        put_right(
            buf,
            m.right().saturating_sub(2),
            m.y + 1,
            "⇥ scope",
            base.fg(theme::dimmer()),
        );
    }
    rule(buf, m, m.y + 2, theme::border());

    let hits = app.hits();
    crate::tui::query_line(
        buf,
        m,
        m.y + 3,
        &crate::tui::Query {
            text: &app.query,
            lead: "❯ ",
            placeholder: "fuzzy find…",
            caret: app.blink,
            accent: theme::yellow(),
        },
    );
    put_right(
        buf,
        m.right() - 2,
        m.y + 3,
        &format!("{} results", hits.len()),
        base.fg(theme::dimmer()),
    );
    rule(buf, m, m.y + 4, theme::border());

    // Results on the left, what the highlighted one looks like on the right —
    // unless the terminal is too narrow for both, in which case the list takes
    // the full box.
    let show_preview = m.width >= 60;
    let split = if show_preview {
        m.width * 44 / 100
    } else {
        m.width.saturating_sub(2)
    };
    let list = Rect {
        x: m.x + 1,
        y: m.y + 5,
        width: split,
        height: m.height.saturating_sub(7),
    };
    if show_preview {
        vline(buf, m.x + split + 1, list.y, list.height, theme::border());
    }

    let mut scroll = app
        .sel
        .saturating_sub(list.height.saturating_sub(1) as usize);
    scroll_into_view(&mut scroll, app.sel, list.height as usize, hits.len());
    app.hits
        .push(Region::rows(Target::Modal, list, 1, scroll, hits.len()));
    for (n, h) in hits.iter().enumerate().skip(scroll) {
        let y = list.y + (n - scroll) as u16;
        if y >= list.bottom() {
            break;
        }
        let sel = n == app.sel;
        let bg = if sel { theme::sel() } else { theme::panel() };
        fill(
            buf,
            Rect {
                x: list.x,
                y,
                width: list.width,
                height: 1,
            },
            bg,
        );
        let s = Style::default().bg(bg);
        if sel {
            put(buf, list.x, y, list.right(), "▌", s.fg(theme::yellow()));
        }
        put(
            buf,
            list.x + 2,
            y,
            list.right(),
            &h.icon,
            s.fg(theme::cyan()),
        );
        let mx = put_right(buf, list.right() - 1, y, &h.meta, s.fg(theme::dimmer()));
        // Which letters the query matched, worked out here rather than kept
        // on the hit: `hits()` throws the positions away, and one `score` per
        // visible row is forty of them a frame against a matcher that ranks
        // five hundred in fifty microseconds.
        let positions = crate::shared::fuzzy::score(&app.query, &h.label)
            .map(|(_, p)| p)
            .unwrap_or_default();
        crate::tui::matched(
            buf,
            (list.x + 4, y, mx.saturating_sub(1)),
            &h.label,
            &positions,
            s.fg(if sel { theme::bright() } else { theme::fg() }),
            theme::yellow(),
        );
    }

    // the preview
    if show_preview {
        let pv = Rect {
            x: m.x + split + 2,
            y: m.y + 5,
            width: m.width.saturating_sub(split + 3),
            height: list.height,
        };
        if let Some(hit) = hits.get(app.sel) {
            let path = app
                .files
                .get(hit.file)
                .map(|f| f.path.as_str())
                .unwrap_or("");
            put_trunc(buf, pv.x, pv.y, pv.right(), path, base.fg(theme::dim()));
            // Borrowed: this shows four lines of a preview, and copying the
            // whole file's rows to do it is the same mistake the diff pane had.
            let empty = Vec::new();
            let rows = app.rows.get(path).unwrap_or(&empty);
            let centre = hit.row.unwrap_or(0);
            let start = centre.saturating_sub(4);
            for (n, r) in rows.iter().enumerate().skip(start) {
                let y = pv.y + 2 + (n - start) as u16;
                if y >= pv.bottom() {
                    break;
                }
                let fg = match r.kind {
                    Kind::Added => theme::green(),
                    Kind::Deleted => theme::red(),
                    Kind::Header => theme::cyan_soft(),
                    Kind::Context => theme::dim(),
                };
                let bg = if Some(n) == hit.row {
                    theme::sel()
                } else {
                    theme::panel()
                };
                fill(
                    buf,
                    Rect {
                        x: pv.x,
                        y,
                        width: pv.width,
                        height: 1,
                    },
                    bg,
                );
                let s = Style::default().bg(bg);
                put_right(
                    buf,
                    pv.x + 5,
                    y,
                    &r.new.or(r.old).map(|v| v.to_string()).unwrap_or_default(),
                    s.fg(theme::dimmer()),
                );
                put_trunc(
                    buf,
                    pv.x + 7,
                    y,
                    pv.right(),
                    &format!("{}{}", r.sign(), r.text),
                    s.fg(fg),
                );
            }
        }
    }

    put(
        buf,
        m.x + 2,
        m.bottom() - 2,
        m.right() - 2,
        "↑↓ move · ↵ jump · ⇥ scope · esc close",
        base.fg(theme::dimmer()),
    );
}
