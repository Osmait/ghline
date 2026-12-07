//! The diff itself, unified and side by side.
//!
//! The one pane that is the point of the program, and the only one whose
//! drawing is not a list: it carries syntax colour, a blame column, comment
//! badges, a cursor and a horizontal scroll, and any of those can be off.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, Pane};
use crate::hit::{Region, Target};
use crate::model::Kind;
use crate::tui::theme;
use crate::tui::{fill, hline, put, put_right, put_trunc, scroll_into_view, skel_bar, vline};

/// One line of code, coloured by the lexer where it has something to say.
///
/// A line too long for the pane is cut and *marked*. Without the mark a cut
/// line reads as a line that ends there, which is a different program's code —
/// and there is no horizontal scroll here to reveal the rest.
/// What one line of code needs to draw itself, which is more than a signature
/// wants to carry loose.
#[derive(Clone)]
struct Code<'a> {
    text: &'a str,
    spans: Option<&'a Vec<crate::shared::syntax::Span>>,
    /// The stretch of an edited line that changed, drawn reversed.
    word: Option<std::ops::Range<usize>>,
    plain: Style,
    /// Columns the pane is scrolled right by.
    skip: usize,
}

pub(super) fn diff(buf: &mut Buffer, area: Rect, app: &mut App) {
    let use_split = app.split && area.width >= 60;
    app.split_active = Some(use_split);
    let wrapped = !use_split && area.width < 64;

    let head = Rect { height: 1, ..area };
    fill(buf, head, theme::panel());
    let hs = Style::default().bg(theme::panel());
    let x = put(
        buf,
        area.x + 1,
        area.y,
        area.right(),
        "DIFF",
        hs.fg(theme::yellow()),
    );
    let right = if area.width < 52 {
        format!(
            " ±{}{} ",
            app.context,
            if app.ignore_ws { " ws" } else { "" }
        )
    } else {
        format!(
            " blame {} │ ctx ±{}{} ",
            if app.blame_on { "on" } else { "off" },
            app.context,
            // said only while it is on: a diff with whitespace left out is not
            // the whole diff, and it should not be mistaken for one
            if app.ignore_ws { " │ ws ignored" } else { "" }
        )
    };
    // The path gives way to the right-hand label rather than running under
    // it: knowing the blame is off matters more than the middle of a path.
    // When it must give way it is cut from the left, keeping the file's name:
    // cut from the right, two files of one folder read the same.
    let room = area.right().saturating_sub(right.width() as u16 + 1);
    let cols = room.saturating_sub(x + 2) as usize;
    put_trunc(
        buf,
        x + 2,
        area.y,
        room,
        &crate::tui::tail(app.path(), cols),
        hs.fg(theme::bright()),
    );
    put_right(
        buf,
        area.right(),
        area.y,
        &right,
        hs.fg(if app.blame_on {
            theme::yellow()
        } else {
            theme::dimmer()
        }),
    );
    hline(buf, area.x, area.y + 1, area.width, theme::border_soft());

    let body = Rect {
        y: area.y + 2,
        height: area.height.saturating_sub(2),
        ..area
    };
    // Counted rather than copied. This used to be `.to_vec()`, which deep
    // copies every row and its text on every frame — eight thousand `String`
    // allocations to draw the forty that fit. It was copied because the
    // mutations below borrow `app` mutably while the loop wants it
    // immutably, and the way out of that is to do the mutations first.
    let len = app.diff_rows().len();

    if len == 0 {
        app.wrapped_lines.clear();
        let state = app.diff_state();
        if state.is_loading() {
            let avail = body.width.saturating_sub(12);
            let widths = [64, 40, 78, 30, 56, 70, 44];
            for row in 0..(body.height as usize).min(widths.len() * 2) {
                if row % 4 == 3 {
                    continue;
                }
                skel_bar(
                    buf,
                    body.x + 8,
                    body.y + row as u16,
                    crate::tui::pct(avail, widths[row % widths.len()]),
                    row,
                    app.anim,
                );
            }
            return;
        }
        if state.brief().is_none()
            && let Some(img) = app.diff_image().cloned()
        {
            draw_image_diff(buf, body, app.modal.is_none(), &img);
            return;
        }
        let (msg, color) = match state.brief() {
            Some(e) => (e.to_string(), theme::red()),
            None if app.files.is_empty() => ("nothing to review".into(), theme::dimmer()),
            None => ("no textual changes in this file".into(), theme::dimmer()),
        };
        put_trunc(
            buf,
            body.x + 2,
            body.y,
            area.right().saturating_sub(1),
            &msg,
            Style::default().bg(theme::bg()).fg(color),
        );
        return;
    }

    // Side-by-side splits the pane in two; below 60 columns each half has
    // barely enough room for a line number and a dozen characters, so fall
    // back to unified instead of crushing both sides.
    if use_split {
        app.wrapped_lines.clear();
        draw_split(buf, body, app);
        return;
    }

    let height = body.height as usize;
    // Handed back so that `H`, `M`, `L`, `^d` and the `z` commands can be
    // about the window: they are the motions that need to know its size, and
    // this is the only place it is known.
    app.view_height = height;
    let cursor = app.cursor;

    // On a phone-width terminal, two six-column line-number gutters and inline
    // blame would eat half the screen; keep one compact line number instead.
    let compact = body.width < 64;
    let blame_cols = if app.blame_on && !compact { 30 } else { 0 };
    let gutter_cols = if compact { 8 } else { 15 };
    // The code's own columns, for `$` and the stop of `l`: the number
    // gutter(s), the blame column when it is on, the sign and its space.
    app.code_cols = area
        .right()
        .saturating_sub(body.x + gutter_cols + blame_cols) as usize;

    if wrapped {
        draw_wrapped(buf, area, body, app, compact, blame_cols);
        return;
    }

    app.wrapped_lines.clear();
    scroll_into_view(&mut app.diff_scroll, cursor, height, len);
    let scroll = app.diff_scroll;
    app.hits
        .push(Region::rows(Target::Pane(Pane::Diff), body, 1, scroll, len));

    // Everything mutable is done with; from here the borrows are shared and
    // nothing is copied.
    let app = &*app;
    let (lo, hi) = app.span();
    let visual = app.visual();
    let empty_spans = Vec::new();
    let spans = app.spans.get(app.path()).unwrap_or(&empty_spans);
    let empty_words = Vec::new();
    let words = app.words.get(app.path()).unwrap_or(&empty_words);
    let empty_blame = Vec::new();
    let blame = app.blame_lines().unwrap_or(&empty_blame);
    let blame_w: u16 = blame_cols;
    let focused = app.pane == Pane::Diff;

    for (i, row) in app.diff_rows().iter().enumerate().skip(scroll) {
        let y = body.y + (i - scroll) as u16;
        if y >= body.bottom() {
            break;
        }
        let on_cursor = i == app.cursor;
        let in_sel = visual && i >= lo && i <= hi;

        let (mut bg, fg, sign_fg) = match row.kind {
            Kind::Added => (theme::diff_add_bg(), theme::green(), theme::green()),
            Kind::Deleted => (theme::diff_del_bg(), theme::red(), theme::red()),
            Kind::Header => (theme::panel(), theme::cyan_soft(), theme::dimmer()),
            Kind::Context => (theme::bg(), theme::fg(), theme::dimmer()),
        };
        if in_sel {
            bg = theme::sel();
        }
        if on_cursor {
            bg = theme::sel_mark_idle();
        }

        fill(
            buf,
            Rect {
                x: body.x,
                y,
                width: body.width,
                height: 1,
            },
            bg,
        );
        let base = Style::default().bg(bg);

        if on_cursor || in_sel {
            let mark = if visual {
                theme::purple()
            } else if focused {
                theme::yellow()
            } else {
                theme::sel_mark_idle()
            };
            put(buf, body.x, y, body.x + 1, "▌", base.fg(mark));
        }

        // The two gutters, old side then new, as the design has them — or one
        // compact gutter on a narrow terminal.
        let num = |n: Option<u32>| n.map(|v| v.to_string()).unwrap_or_default();
        let mut cx = if compact {
            put_right(
                buf,
                body.x + 5,
                y,
                &num(row.new.or(row.old)),
                base.fg(theme::dimmer()),
            );
            body.x + 6
        } else {
            put_right(buf, body.x + 6, y, &num(row.old), base.fg(theme::dimmer()));
            put_right(buf, body.x + 12, y, &num(row.new), base.fg(theme::dimmer()));
            body.x + 13
        };

        if blame_w > 0 && row.kind.is_code() {
            let who = row
                .new
                .and_then(|n| blame.get(n as usize - 1))
                .map(String::as_str)
                .unwrap_or("");
            put_trunc(
                buf,
                cx,
                y,
                cx + blame_w,
                who,
                base.fg(theme::dimmer()).add_modifier(Modifier::ITALIC),
            );
        }
        cx += blame_w;

        cx = put(buf, cx, y, area.right(), row.sign(), base.fg(sign_fg));
        cx += 1;

        // A badge on the first line of each note, and only there: repeating it
        // down a twelve-line comment would be noise.
        let badge = app.comment_head_at(row);
        let end = if badge > 0 {
            let label = format!(" ● {badge} ");
            put_right(buf, area.right(), y, &label, base.fg(theme::yellow()))
        } else {
            area.right()
        };

        draw_code(
            buf,
            cx,
            y,
            end,
            &Code {
                text: &row.text,
                spans: coloured(row.kind, spans.get(i), tints()),
                word: words.get(i).cloned().flatten(),
                plain: base.fg(fg),
                skip: app.hscroll,
            },
        );
    }
}

/// Side by side: what the file said on the left, what it says on the right.
///
/// The cursor is still an index into the unified rows — this only changes
/// where a row is drawn, never what it is — so selecting, commenting and the
/// anchors all work here without knowing about it.
fn draw_split(buf: &mut Buffer, body: Rect, app: &mut App) {
    // The pairs are indices, so this is the one thing here worth building:
    // a `Vec<Pair>` of three `Option<usize>` each, not a copy of the text.
    let pairs = crate::model::pair_rows(app.diff_rows());

    // Which line the cursor is on, in this view's units.
    let cursor = app.cursor;
    let at = pairs
        .iter()
        .position(|p| p.left == Some(cursor) || p.right == Some(cursor) || p.header == Some(cursor))
        .unwrap_or(0);
    let height = body.height as usize;
    app.view_height = height;
    scroll_into_view(&mut app.diff_scroll, at, height, pairs.len());
    let scroll = app.diff_scroll;

    // Where each drawn half landed, recorded once the shared borrows below
    // let go. A half, not a line: the left half of a line is the old row and
    // the right half the new one — the same reading as the gutters — so a
    // click has to know which side it struck.
    let mut placed: Vec<(Rect, usize)> = Vec::new();
    // each half's code starts after its number and a space
    app.code_cols = (body.width / 2).saturating_sub(7) as usize;
    // Everything mutable is done with until the regions go in at the bottom;
    // from here the borrows are shared and nothing is copied.
    let rows = app.diff_rows();
    let (lo, hi) = app.span();
    let visual = app.visual();
    let empty_spans = Vec::new();
    let spans = app.spans.get(app.path()).unwrap_or(&empty_spans);
    let empty_words = Vec::new();
    let words = app.words.get(app.path()).unwrap_or(&empty_words);
    let focused = app.pane == Pane::Diff;

    // Half each, and a rule down the middle so the eye knows which side it is
    // reading without counting columns.
    let half = body.width / 2;
    let mid = body.x + half;
    vline(buf, mid, body.y, body.height, theme::border_soft());

    for (n, pair) in pairs.iter().enumerate().skip(scroll) {
        let y = body.y + (n - scroll) as u16;
        if y >= body.bottom() {
            break;
        }

        if let Some(i) = pair.header {
            let row = &rows[i];
            let line = Rect {
                x: body.x,
                y,
                width: body.width,
                height: 1,
            };
            placed.push((line, i));
            fill(buf, line, theme::panel());
            put_trunc(
                buf,
                body.x + 1,
                y,
                body.right(),
                &row.text,
                Style::default().bg(theme::panel()).fg(theme::cyan_soft()),
            );
            continue;
        }

        for (side, at_x, width, is_left) in [
            (pair.left, body.x, half, true),
            (pair.right, mid + 1, body.right() - mid - 1, false),
        ] {
            let Some(i) = side else {
                // Nothing was here. Painted rather than left as background so
                // the gap reads as part of the diff and not as the end of it.
                fill(
                    buf,
                    Rect {
                        x: at_x,
                        y,
                        width,
                        height: 1,
                    },
                    theme::panel_alt(),
                );
                continue;
            };
            placed.push((
                Rect {
                    x: at_x,
                    y,
                    width,
                    height: 1,
                },
                i,
            ));
            let row = &rows[i];
            let on_cursor = i == app.cursor;
            let in_sel = visual && i >= lo && i <= hi;

            let (mut bg, fg) = match row.kind {
                Kind::Added => (theme::diff_add_bg(), theme::green()),
                Kind::Deleted => (theme::diff_del_bg(), theme::red()),
                _ => (theme::bg(), theme::fg()),
            };
            if in_sel {
                bg = theme::sel();
            }
            if on_cursor {
                bg = theme::sel_mark_idle();
            }
            fill(
                buf,
                Rect {
                    x: at_x,
                    y,
                    width,
                    height: 1,
                },
                bg,
            );
            let base = Style::default().bg(bg);

            if on_cursor || in_sel {
                let mark = if visual {
                    theme::purple()
                } else if focused {
                    theme::yellow()
                } else {
                    theme::sel_mark_idle()
                };
                put(buf, at_x, y, at_x + 1, "▌", base.fg(mark));
            }

            // One gutter per side, and each side shows its own number: a
            // context line is line 5 on the left and line 6 on the right once
            // something above it has been added, and saying 5 twice would
            // quietly misreport where the new file's line actually is.
            let num = if is_left { row.old } else { row.new }
                .map(|v| v.to_string())
                .unwrap_or_default();
            put_right(buf, at_x + 6, y, &num, base.fg(theme::dimmer()));

            let badge = app.comment_head_at(row);
            let end = if badge > 0 {
                put_right(
                    buf,
                    at_x + width,
                    y,
                    &format!(" ● {badge} "),
                    base.fg(theme::yellow()),
                )
            } else {
                at_x + width
            };

            draw_code(
                buf,
                at_x + 7,
                y,
                end,
                &Code {
                    text: &row.text,
                    spans: coloured(row.kind, spans.get(i), tints()),
                    word: words.get(i).cloned().flatten(),
                    plain: base.fg(fg),
                    skip: app.hscroll,
                },
            );
        }
    }

    // One region per half, so a click reads through the pairing the same way
    // the unified pane's one region reads through its scroll.
    for (slot, i) in placed {
        app.hits
            .push(Region::rows(Target::Pane(Pane::Diff), slot, 1, i, i + 1));
    }
}

/// Unified diff with soft-wrapped lines, so long lines stay readable on narrow
/// screens without horizontal panning.
fn draw_wrapped(
    buf: &mut Buffer,
    area: Rect,
    body: Rect,
    app: &mut App,
    compact: bool,
    blame_cols: u16,
) {
    let code_w = app.code_cols.max(1);
    let mut visual: Vec<(usize, std::ops::Range<usize>, bool)> = Vec::new();
    for (i, row) in app.diff_rows().iter().enumerate() {
        let badge = app.comment_head_at(row);
        let first_w = if badge > 0 {
            let badge_w = format!(" ● {badge} ").width();
            code_w.saturating_sub(badge_w).max(1)
        } else {
            code_w
        };
        for (chunk_idx, range) in wrap_ranges_first(&row.text, first_w, code_w)
            .into_iter()
            .enumerate()
        {
            visual.push((i, range, chunk_idx == 0));
        }
    }
    app.wrapped_lines.clear();
    app.wrapped_lines
        .extend(visual.iter().map(|(row_idx, _, _)| *row_idx));

    let cursor = app.cursor;
    let height = body.height as usize;
    let at = visual
        .iter()
        .position(|(i, _, first)| *i == cursor && *first)
        .unwrap_or(0);
    // Keep scroll inside a multi-slice cursor row when the user has already
    // scrolled through it; only snap when none of the cursor's slices are in
    // the viewport.
    let win_end = app.diff_scroll.saturating_add(height).min(visual.len());
    let cursor_visible = visual
        .get(app.diff_scroll..win_end)
        .is_some_and(|win| win.iter().any(|(i, _, _)| *i == cursor));
    if !cursor_visible {
        scroll_into_view(&mut app.diff_scroll, at, height, visual.len());
    } else {
        app.diff_scroll = app
            .diff_scroll
            .min(visual.len().saturating_sub(height.max(1)));
    }
    let scroll = app.diff_scroll;

    let mut placed: Vec<(Rect, usize)> = Vec::new();
    let (lo, hi) = app.span();
    let visual_mode = app.visual();
    let empty_spans = Vec::new();
    let spans = app.spans.get(app.path()).unwrap_or(&empty_spans);
    let empty_words = Vec::new();
    let words = app.words.get(app.path()).unwrap_or(&empty_words);
    let empty_blame = Vec::new();
    let blame = app.blame_lines().unwrap_or(&empty_blame);
    let focused = app.pane == Pane::Diff;
    let rows = app.diff_rows();

    for (n, (i, range, is_first)) in visual.iter().enumerate().skip(scroll) {
        let y = body.y + (n - scroll) as u16;
        if y >= body.bottom() {
            break;
        }
        let Some(row) = rows.get(*i) else { continue };
        let on_cursor = *i == app.cursor;
        let in_sel = visual_mode && *i >= lo && *i <= hi;

        let (mut bg, fg, sign_fg) = match row.kind {
            Kind::Added => (theme::diff_add_bg(), theme::green(), theme::green()),
            Kind::Deleted => (theme::diff_del_bg(), theme::red(), theme::red()),
            Kind::Header => (theme::panel(), theme::cyan_soft(), theme::dimmer()),
            Kind::Context => (theme::bg(), theme::fg(), theme::dimmer()),
        };
        if in_sel {
            bg = theme::sel();
        }
        if on_cursor {
            bg = theme::sel_mark_idle();
        }

        let line = Rect {
            x: body.x,
            y,
            width: body.width,
            height: 1,
        };
        placed.push((line, *i));
        fill(buf, line, bg);
        let base = Style::default().bg(bg);

        if on_cursor || in_sel {
            let mark = if visual_mode {
                theme::purple()
            } else if focused {
                theme::yellow()
            } else {
                theme::sel_mark_idle()
            };
            put(buf, body.x, y, body.x + 1, "▌", base.fg(mark));
        }

        let mut cx = if compact {
            if *is_first {
                let num = row
                    .new
                    .or(row.old)
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                put_right(buf, body.x + 5, y, &num, base.fg(theme::dimmer()));
            }
            body.x + 6
        } else {
            if *is_first {
                let num = |n: Option<u32>| n.map(|v| v.to_string()).unwrap_or_default();
                put_right(buf, body.x + 6, y, &num(row.old), base.fg(theme::dimmer()));
                put_right(buf, body.x + 12, y, &num(row.new), base.fg(theme::dimmer()));
            }
            body.x + 13
        };

        if blame_cols > 0 && *is_first && row.kind.is_code() {
            let who = row
                .new
                .and_then(|n| blame.get(n as usize - 1))
                .map(String::as_str)
                .unwrap_or("");
            put_trunc(
                buf,
                cx,
                y,
                cx + blame_cols,
                who,
                base.fg(theme::dimmer()).add_modifier(Modifier::ITALIC),
            );
        }
        cx += blame_cols;

        let sign = if *is_first { row.sign() } else { " " };
        cx = put(buf, cx, y, area.right(), sign, base.fg(sign_fg));
        cx += 1;

        let badge = if *is_first {
            app.comment_head_at(row)
        } else {
            0
        };
        let end = if badge > 0 {
            let label = format!(" ● {badge} ");
            put_right(buf, area.right(), y, &label, base.fg(theme::yellow()))
        } else {
            area.right()
        };

        draw_styled_slice(
            buf,
            cx,
            y,
            end,
            range.start,
            range.end,
            &Code {
                text: &row.text,
                spans: coloured(row.kind, spans.get(*i), tints()),
                word: words.get(*i).cloned().flatten(),
                plain: base.fg(fg),
                skip: 0,
            },
        );
    }

    for (slot, i) in placed {
        app.hits
            .push(Region::rows(Target::Pane(Pane::Diff), slot, 1, i, i + 1));
    }
}

/// Splits `text` into display-width slices of at most `max_cols` columns,
/// always returning at least one range so empty lines still occupy a row.
#[cfg(test)]
fn wrap_ranges(text: &str, max_cols: usize) -> Vec<std::ops::Range<usize>> {
    wrap_ranges_first(text, max_cols, max_cols)
}

/// Like [`wrap_ranges`], allowing a narrower budget on the first slice (for
/// example to leave room for a right-aligned comment badge).
fn wrap_ranges_first(
    text: &str,
    first_cols: usize,
    rest_cols: usize,
) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    if first_cols == 0 || rest_cols == 0 || text.is_empty() {
        out.push(0..text.len());
        return out;
    }
    let mut start = 0usize;
    let mut used = 0usize;
    let mut limit = first_cols;
    for (i, c) in text.char_indices() {
        let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + w > limit && start < i {
            out.push(start..i);
            start = i;
            used = w;
            limit = rest_cols;
        } else {
            used += w;
        }
    }
    out.push(start..text.len());
    out
}

/// Whether the theme in force gives added and deleted lines a ground.
fn tints() -> bool {
    theme::diff_add_bg() != theme::bg()
}

/// A row's syntax colours, when it may have them.
///
/// Context lines always do. Added and deleted ones only when the theme gives
/// them a ground of their own: the terminal theme cannot, and there their
/// green and red ink is all that tells an addition from a deletion — a
/// keyword coloured purple on a deleted line read as the same line added.
fn coloured(
    kind: Kind,
    spans: Option<&Vec<crate::shared::syntax::Span>>,
    tinted: bool,
) -> Option<&Vec<crate::shared::syntax::Span>> {
    match kind {
        Kind::Added | Kind::Deleted if !tinted => None,
        _ => spans,
    }
}

fn draw_code(buf: &mut Buffer, x: u16, y: u16, max: u16, code: &Code<'_>) {
    let start = skip_cols(code.text, code.skip);
    let spans: &[crate::shared::syntax::Span] = code.spans.map_or(&[], Vec::as_slice);

    if spans.is_empty() && code.word.is_none() {
        put_trunc(buf, x, y, max, &code.text[start..], code.plain);
        return;
    }

    // One column is held back for the mark when there is more than fits.
    let room = max.saturating_sub(x) as usize;
    let cut = cut_at(&code.text[start..], room.saturating_sub(1));
    let end = start + cut.unwrap_or(code.text.len() - start);
    let limit = if cut.is_some() {
        max.saturating_sub(1)
    } else {
        max
    };

    let cx = draw_styled_slice(buf, x, y, limit, start, end, code);
    if cut.is_some() {
        put(buf, cx, y, max, "…", code.plain.fg(theme::dimmer()));
    }
}

/// Paints `code.text[start..end]` with syntax spans and word-diff reverse video.
fn draw_styled_slice(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    limit: u16,
    start: usize,
    end: usize,
    code: &Code<'_>,
) -> u16 {
    let text = code.text;
    let spans: &[crate::shared::syntax::Span] = code.spans.map_or(&[], Vec::as_slice);
    if spans.is_empty() && code.word.is_none() {
        return put(buf, x, y, limit, &text[start..end], code.plain);
    }

    // Every byte the style can change at, in order and clipped to what is on
    // screen; between two of them it cannot, so each stretch is one `put`.
    // Starting at `start` rather than 0 is what drops the scrolled-off spans.
    let mut marks = vec![start, end];
    for s in spans {
        marks.extend([s.from, s.to]);
    }
    if let Some(w) = &code.word {
        marks.extend([w.start, w.end]);
    }
    marks.retain(|m| (start..=end).contains(m) && text.is_char_boundary(*m));
    marks.sort_unstable();
    marks.dedup();

    let mut cx = x;
    let mut si = 0usize;
    for pair in marks.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        while si < spans.len() && spans[si].to <= from {
            si += 1;
        }
        let mut style = spans
            .get(si)
            .filter(|s| s.from <= from && to <= s.to)
            .map_or(code.plain, |s| code.plain.fg(kind_color(s.kind)));
        // reversed, as git's diff-highlight does: it reads in every theme
        if code
            .word
            .as_ref()
            .is_some_and(|w| w.start <= from && to <= w.end)
        {
            style = style.add_modifier(Modifier::REVERSED);
        }
        cx = put(buf, cx, y, limit, &text[from..to], style);
    }
    cx
}

/// The byte index `cols` columns into `text`, or its end if it is shorter.
///
/// The counterpart of `cut_at`: that one finds where to stop, this one finds
/// where to start.
fn skip_cols(text: &str, cols: usize) -> usize {
    if cols == 0 {
        return 0;
    }
    let mut used = 0usize;
    for (i, c) in text.char_indices() {
        if used >= cols {
            return i;
        }
        used += unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
    }
    text.len()
}

fn cut_at(text: &str, cols: usize) -> Option<usize> {
    let mut used = 0usize;
    for (i, c) in text.char_indices() {
        let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + w > cols {
            return Some(i);
        }
        used += w;
    }
    None
}

fn kind_color(kind: crate::shared::syntax::Kind) -> ratatui::style::Color {
    use crate::shared::syntax::Kind as K;
    match kind {
        K::Comment => theme::dimmer(),
        K::Str => theme::green(),
        K::Number => theme::orange(),
        K::Keyword => theme::purple(),
        K::Type => theme::cyan_soft(),
    }
}

/// Draws a before/after image preview when the open file is a binary image.
///
/// Only stages Kitty graphics placements when `allow_kitty` is true (i.e. no
/// modal is open on top of the diff pane), so an image never bleeds through an
/// active dialog.
fn draw_image_diff(buf: &mut Buffer, body: Rect, allow_kitty: bool, img: &crate::image::ImageDiff) {
    if body.width < 4 || body.height < 2 {
        return;
    }
    let show_kitty = allow_kitty && crate::tui::kitty::is_active();
    match (&img.before, &img.after) {
        (None, Some(after)) => {
            draw_image_panel(buf, body, "+ added", theme::green(), after, show_kitty);
        }
        (Some(before), None) => {
            draw_image_panel(buf, body, "− deleted", theme::red(), before, show_kitty);
        }
        (Some(before), Some(after)) => {
            if body.width >= 44 {
                let half = body.width / 2;
                let left = Rect {
                    x: body.x,
                    y: body.y,
                    width: half.saturating_sub(1),
                    height: body.height,
                };
                let right = Rect {
                    x: body.x + half,
                    y: body.y,
                    width: body.width.saturating_sub(half),
                    height: body.height,
                };
                draw_image_panel(buf, left, "− before", theme::red(), before, show_kitty);
                vline(
                    buf,
                    body.x + half.saturating_sub(1),
                    body.y,
                    body.height,
                    theme::border_soft(),
                );
                draw_image_panel(buf, right, "+ after", theme::green(), after, show_kitty);
            } else {
                let half = body.height / 2;
                let top = Rect {
                    x: body.x,
                    y: body.y,
                    width: body.width,
                    height: half,
                };
                let bottom = Rect {
                    x: body.x,
                    y: body.y + half,
                    width: body.width,
                    height: body.height.saturating_sub(half),
                };
                draw_image_panel(buf, top, "− before", theme::red(), before, show_kitty);
                draw_image_panel(buf, bottom, "+ after", theme::green(), after, show_kitty);
            }
        }
        (None, None) => {}
    }
}

fn draw_image_panel(
    buf: &mut Buffer,
    area: Rect,
    label: &str,
    label_color: ratatui::style::Color,
    side: &crate::image::ImageSide,
    show_kitty: bool,
) {
    if area.width < 4 || area.height < 2 {
        return;
    }
    let bg = Style::default().bg(theme::bg());
    let x = area.x + 2;
    let y = area.y + 1;
    let right = area.right().saturating_sub(1);

    let after_label = put(
        buf,
        x,
        y,
        right,
        label,
        bg.fg(label_color).add_modifier(Modifier::BOLD),
    );
    let meta = image_meta(side);
    put_trunc(
        buf,
        after_label + 2,
        y,
        right,
        &meta,
        bg.fg(theme::dimmer()),
    );

    let img_y = y + 2;
    let avail_cols = area.width.saturating_sub(4);
    let avail_rows = area.bottom().saturating_sub(img_y + 1);
    if avail_cols == 0 || avail_rows == 0 {
        return;
    }

    if show_kitty && let Some(png) = &side.png {
        let (w, h) = match (side.width, side.height) {
            (Some(w), Some(h)) => (w, h),
            _ => (64, 64),
        };
        let (cols, rows) = fit_image_cells(w, h, avail_cols, avail_rows);
        crate::tui::kitty::place_dynamic(
            side.kitty_id,
            std::sync::Arc::clone(png),
            x,
            img_y,
            cols,
            rows,
        );
    } else if !crate::tui::kitty::is_active() {
        put_trunc(
            buf,
            x,
            img_y,
            right,
            "inline preview requires a Kitty-graphics terminal",
            bg.fg(theme::dimmer()),
        );
    } else if side.png.is_none() {
        put_trunc(
            buf,
            x,
            img_y,
            right,
            "install rsvg-convert or magick to preview this format",
            bg.fg(theme::dimmer()),
        );
    }
}

fn image_meta(side: &crate::image::ImageSide) -> String {
    let size = crate::image::format_bytes(side.bytes);
    match (side.width, side.height) {
        (Some(w), Some(h)) => format!("{} · {w}×{h} · {size}", side.format),
        _ => format!("{} · {size}", side.format),
    }
}

/// Computes a `(cols, rows)` cell box for an image of `w × h` pixels inside
/// `(max_cols, max_rows)`, assuming roughly 1:2 cell aspect ratio so icons stay
/// crisp without stretching and large images fit the available pane.
fn fit_image_cells(w: u32, h: u32, max_cols: u16, max_rows: u16) -> (u16, u16) {
    if max_cols == 0 || max_rows == 0 {
        return (0, 0);
    }
    let w = w.max(1);
    let h = h.max(1);
    let mc = u32::from(max_cols);
    let mr = u32::from(max_rows);

    let mut cols = w.div_ceil(4).max(6);
    let mut rows = (cols * h).div_ceil(2 * w).max(3);

    if cols > mc {
        cols = mc;
        rows = (cols * h).div_ceil(2 * w).max(1);
    }
    if rows > mr {
        rows = mr;
        cols = (rows * 2 * w).div_ceil(h).max(1);
    }

    (cols.min(mc).max(1) as u16, rows.min(mr).max(1) as u16)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "assertions"
)]
mod tests {
    use super::*;
    use crate::model::{ChangedFile, Kind, Row, Scope, Status};

    #[test]
    fn the_word_that_changed_is_drawn_reversed() {
        use ratatui::buffer::Buffer;
        let mut buf = Buffer::empty(Rect::new(0, 0, 30, 1));
        let code = Code {
            text: "let n = width;",
            spans: None,
            word: Some(8..13),
            plain: Style::default(),
            skip: 0,
        };
        draw_code(&mut buf, 0, 0, 30, &code);
        let reversed: String = (0..30)
            .filter_map(|x| buf.cell((x, 0)))
            .filter(|c| c.style().add_modifier.contains(Modifier::REVERSED))
            .map(|c| c.symbol().to_string())
            .collect();
        assert_eq!(reversed, "width");
    }

    #[test]
    fn an_untinted_theme_keeps_syntax_colour_off_added_and_deleted_lines() {
        let spans = vec![crate::shared::syntax::Span {
            from: 0,
            to: 3,
            kind: crate::shared::syntax::Kind::Keyword,
        }];
        assert!(coloured(Kind::Added, Some(&spans), false).is_none());
        assert!(coloured(Kind::Deleted, Some(&spans), false).is_none());
        assert!(coloured(Kind::Context, Some(&spans), false).is_some());
        assert!(
            coloured(Kind::Added, Some(&spans), true).is_some(),
            "a tinted one keeps it"
        );
    }
    use crate::tui::probe;
    use crate::view::draw;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    /// A file whose lines are far longer than any pane.
    fn app() -> App {
        let mut a = App::new(
            "/tmp/r".into(),
            Scope::WorkingTree,
            vec![Scope::WorkingTree],
            None,
        );
        a.files = vec![ChangedFile {
            path: "src/a.rs".into(),
            status: Status::Added,
            add: 3,
            del: 0,
        }];
        a.files_state = crate::app::Load::Ready;
        let long = "// ".to_string() + &"MARKER_".repeat(40);
        a.rows.insert(
            "src/a.rs".into(),
            vec![
                Row {
                    kind: Kind::Header,
                    old: None,
                    new: None,
                    text: "@@ -0,0 +1,3 @@".into(),
                },
                Row {
                    kind: Kind::Added,
                    old: None,
                    new: Some(1),
                    text: long.clone(),
                },
                Row {
                    kind: Kind::Added,
                    old: None,
                    new: Some(2),
                    text: long,
                },
            ],
        );
        a.rows_state
            .insert("src/a.rs".into(), crate::app::Load::Ready);
        // Coloured, as the real thing is: the uncoloured path and the
        // coloured one write the line differently, and only one of them was
        // being exercised before.
        let rows = a.rows["src/a.rs"].clone();
        let spans = rows
            .iter()
            .map(|r| {
                crate::shared::syntax::of_path("a.rs")
                    .map(|l| {
                        crate::shared::syntax::highlight(l, &r.text)
                            .pop()
                            .unwrap_or_default()
                    })
                    .unwrap_or_default()
            })
            .collect();
        a.spans.insert("src/a.rs".into(), spans);
        a.cursor = 1;
        a
    }

    #[test]
    fn a_long_line_never_reaches_the_queue_pane() {
        // The bug this exists for: diff text drawn past its own pane lands on
        // top of the queue, which is drawn before it.
        for width in [150u16, 160, 170, 200, 240] {
            let mut a = app();
            // The invariant is about overwriting the queue, so there has to be
            // one: it is hidden until asked for now.
            a.queue_shown = true;
            let mut term = Terminal::new(TestBackend::new(width, 20)).unwrap();
            term.draw(|f| draw(f, &mut a)).unwrap();

            // the queue occupies the rightmost crate::view::QUEUE_W columns
            let queue_x = (width - crate::view::QUEUE_W) as usize;
            for (y, row) in probe::rows(&term).iter().enumerate() {
                let tail: String = row.chars().skip(queue_x).collect();
                assert!(
                    !tail.contains("MARKER"),
                    "at width {width}, row {y} put diff text in the queue:\n  {}",
                    row.trim_end()
                );
            }
        }
    }
    #[test]
    fn each_side_of_the_split_numbers_its_own_file() {
        // A context line below an insertion is line 2 on the left and 3 on
        // the right. Showing the old number on both sides would misreport
        // where the new file's line actually is — and a reader writing a
        // comment off that number would anchor it to the wrong line.
        let mut a = app();
        a.split = true;
        a.rows.insert(
            "src/a.rs".into(),
            vec![
                Row {
                    kind: Kind::Context,
                    old: Some(1),
                    new: Some(1),
                    text: "fn main() {".into(),
                },
                Row {
                    kind: Kind::Added,
                    old: None,
                    new: Some(2),
                    text: "    added();".into(),
                },
                Row {
                    kind: Kind::Context,
                    old: Some(2),
                    new: Some(3),
                    text: "CLOSING".into(),
                },
            ],
        );

        let mut term = Terminal::new(TestBackend::new(150, 20)).unwrap();
        term.draw(|f| draw(f, &mut a)).unwrap();
        let screen = probe::rows(&term);
        let rendered = screen.join("\n");

        let row = screen
            .iter()
            .find(|r| r.matches("CLOSING").count() == 2)
            .unwrap_or_else(|| panic!("the line should be drawn on both sides:\n{rendered}"));
        let half = row.len() / 2;
        assert!(
            row[..half].contains('2'),
            "the left half should carry the old number 2:\n  {row}"
        );
        assert!(
            row[half..].contains('3'),
            "the right half should carry the new number 3:\n  {row}"
        );
    }
    #[test]
    fn a_cut_line_says_it_was_cut() {
        // Without a mark, a line that stops at the pane edge reads as a line
        // that ends there — which is a different program's code.
        let mut a = app();
        let mut term = Terminal::new(TestBackend::new(160, 20)).unwrap();
        term.draw(|f| draw(f, &mut a)).unwrap();

        let cut = probe::rows(&term)
            .into_iter()
            .find(|r| r.contains("MARKER"))
            .expect("the long line should be on screen");
        assert!(
            cut.contains('…'),
            "no ellipsis on a line that was cut:\n  {}",
            cut.trim_end()
        );
    }

    #[test]
    fn a_line_that_fits_is_not_cut() {
        assert_eq!(cut_at("hello", 20), None);
        assert_eq!(cut_at("hello", 5), None, "exactly is still fits");
    }
    #[test]
    fn a_cut_lands_on_a_character_boundary() {
        // slicing a string mid-character is a panic, not a display bug
        let text = "日本語のコメントがここにある";
        for cols in 0..30 {
            if let Some(i) = cut_at(text, cols) {
                assert!(text.is_char_boundary(i), "cut at {i} for {cols} columns");
            }
        }
    }
    #[test]
    fn a_wide_character_is_not_half_drawn() {
        // two columns each: three of them do not fit in five
        assert_eq!(cut_at("漢漢漢", 5), Some("漢漢".len()));
    }
    #[test]
    fn no_room_at_all_cuts_at_the_start() {
        assert_eq!(cut_at("anything", 0), Some(0));
    }

    #[test]
    fn wrap_ranges_preserves_every_character_within_width() {
        let text = "slot.area.right().saturating_sub(12)";
        let chunks = wrap_ranges(text, 10);
        assert!(chunks.len() >= 4, "expected wrapped slices: {chunks:?}");
        let joined: String = chunks.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(joined, text);
        for r in chunks {
            assert!(text[r].width() <= 10);
        }
    }

    #[test]
    fn a_phone_width_diff_wraps_long_lines_so_the_tail_is_readable() {
        let mut a = app();
        a.tree_opened_narrow = true;
        a.rows.insert(
            "src/a.rs".into(),
            vec![Row {
                kind: Kind::Added,
                old: None,
                new: Some(1),
                text: "let x = slot.area.right().saturating_sub(12); // TAIL_END".into(),
            }],
        );
        a.spans.clear();
        a.cursor = 0;

        let mut term = Terminal::new(TestBackend::new(40, 20)).unwrap();
        term.draw(|f| draw(f, &mut a)).unwrap();
        let screen = probe::screen(&term);
        assert!(
            screen.contains("TAIL_END"),
            "the wrapped continuation should show the end of the line:\n{screen}"
        );
        assert!(
            a.wrapped_lines.len() >= 2,
            "the wrapped line map should track each drawn slice"
        );
    }

    #[test]
    fn fit_image_cells_keeps_icons_compact_and_clamps_large_images() {
        // 32x32 icon stays crisp at 8x4 cells rather than filling the pane
        assert_eq!(fit_image_cells(32, 32, 60, 20), (8, 4));
        // Wide 1200x600 banner fits within 60x20 preserving 2:1 pixel aspect
        assert_eq!(fit_image_cells(1200, 600, 60, 20), (60, 15));
        // Tall 600x1200 image is bounded by max_rows
        assert_eq!(fit_image_cells(600, 1200, 60, 20), (20, 20));
        assert_eq!(fit_image_cells(32, 32, 0, 10), (0, 0));
    }

    #[test]
    fn an_added_image_shows_its_metadata_in_the_diff_pane() {
        let mut a = app();
        a.files = vec![crate::model::ChangedFile {
            path: "assets/claude.png".into(),
            status: crate::model::Status::Added,
            add: 0,
            del: 0,
        }];
        a.file_idx = 0;
        a.rows.insert("assets/claude.png".into(), Vec::new());
        a.rows_state
            .insert("assets/claude.png".into(), crate::shared::load::Load::Ready);
        a.images.insert(
            "assets/claude.png".into(),
            crate::image::ImageDiff {
                before: None,
                after: Some(crate::image::ImageSide {
                    format: "PNG",
                    bytes: 1462,
                    width: Some(32),
                    height: Some(32),
                    png: None,
                    kitty_id: 0,
                }),
            },
        );

        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        term.draw(|f| draw(f, &mut a)).unwrap();
        let screen = probe::screen(&term);
        assert!(screen.contains("+ added"), "{screen}");
        assert!(screen.contains("PNG · 32×32 · 1.4 KB"), "{screen}");
    }
}
