//! Drawing diffline.
//!
//! Cell painting rather than widgets, and the same primitives the GitHub
//! browser uses — the two look alike because they are drawn with the same
//! hands. The palette is Catppuccin Mocha.
//!
//! One file per thing on screen. It was one file of two thousand lines, which
//! is readable exactly once: after that you are searching it, and a search
//! does not tell you whether the pane you found is the only place it is drawn.

mod diff;
mod header;
mod parts;
mod queue;
// diffline's own fixture and the frames drawn from it.
pub mod snapshot;
mod status;
mod tree;

mod modal {
    pub(crate) mod agents;
    pub(crate) mod comment;
    pub(crate) mod deps;
    pub(crate) mod finder;
    pub(crate) mod help;
    pub(crate) mod history;
    pub(crate) mod palette;
    pub(crate) mod themes;
}

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::app::{App, Modal, Pane};
use crate::hit::{Region, Target};
use crate::tui::theme;
use crate::tui::{clear, hline, put, vline};

/// The file tree's width, and the queue's. Both fixed: the diff is what the
/// screen is for, and it takes whatever is left.
const TREE_W: u16 = 32;
const TREE_W_COMPACT: u16 = 24;
pub(super) const QUEUE_W: u16 = 44;

/// Below this there is not enough room for a header, a status bar and a
/// readable line of code. Wide enough for a phone terminal in portrait mode.
const MIN_W: u16 = 30;
const MIN_H: u16 = 10;

/// Narrowest terminal that can show a side pane beside the diff. Below these,
/// the tree opens full-width by default and focusing any side pane gives it
/// the whole body instead of leaving focus in an invisible pane.
const TREE_MIN_W: u16 = 80;
const TREE_WIDE_W: u16 = 110;
const QUEUE_MIN_W: u16 = 150;

pub fn draw(f: &mut Frame<'_>, app: &mut App) {
    let area = f.area();
    let buf = f.buffer_mut();
    clear(buf, area, theme::bg());

    if area.height < MIN_H || area.width < MIN_W {
        put(
            buf,
            0,
            0,
            area.width,
            "terminal too small",
            Style::default().fg(theme::red()).bg(theme::bg()),
        );
        return;
    }

    let header = Rect {
        x: 0,
        y: 0,
        width: area.width,
        height: 1,
    };
    let status = Rect {
        x: 0,
        y: area.height - 1,
        width: area.width,
        height: 1,
    };
    let body = Rect {
        x: 0,
        y: 1,
        width: area.width,
        height: area.height - 2,
    };

    // Cleared first: they describe *this* frame, and a stale rectangle is a
    // click landing on what used to be there.
    app.hits.clear();

    header::header_bar(buf, header, app);
    hline(buf, 0, 1, area.width, theme::border());

    let body = Rect {
        y: body.y + 1,
        height: body.height - 1,
        ..body
    };

    // The side panes give way on a narrow terminal rather than squeezing the
    // diff into nothing: reading the change is the job. On phone-width screens
    // where the tree cannot sit beside the diff, open on the file tree once by
    // default so the reader sees what changed first and can close it to read.
    let tree_beside = app.tree_shown && area.width >= TREE_MIN_W;
    let queue_beside = app.queue_shown && area.width >= QUEUE_MIN_W;
    if area.width < TREE_MIN_W && app.tree_shown && !app.tree_opened_narrow {
        app.tree_opened_narrow = true;
        if app.pane == Pane::Diff {
            app.pane = Pane::Tree;
        }
    }
    let solo_pane = match app.pane {
        Pane::Tree if !tree_beside => Some(Pane::Tree),
        Pane::Queue if !queue_beside => Some(Pane::Queue),
        _ => None,
    };

    if let Some(solo) = solo_pane {
        app.hits.push(Region::plain(Target::Pane(solo), body));
        match solo {
            Pane::Tree => tree::tree(buf, body, app),
            Pane::Queue => queue::queue(buf, body, app),
            Pane::Diff => diff::diff(buf, body, app),
        }
    } else {
        let tree_w = if !tree_beside {
            0
        } else if area.width >= TREE_WIDE_W {
            TREE_W
        } else {
            TREE_W_COMPACT
        };
        let queue_w = if queue_beside { QUEUE_W } else { 0 };

        // Each pane's whole rectangle goes in *before* the pane draws, so the
        // row regions it records land on top — the hit list is read newest-first.
        // The other order was a bug that made every row click dead: the pane's
        // rectangle shadowed its own rows, and a click focused without selecting.
        if tree_w > 0 {
            let r = Rect {
                width: tree_w,
                ..body
            };
            app.hits.push(Region::plain(Target::Pane(Pane::Tree), r));
            tree::tree(buf, r, app);
            vline(buf, tree_w, body.y, body.height, theme::border());
        }
        if queue_w > 0 {
            let x = area.width - queue_w;
            vline(buf, x - 1, body.y, body.height, theme::border());
            let r = Rect {
                x,
                width: queue_w,
                ..body
            };
            app.hits.push(Region::plain(Target::Pane(Pane::Queue), r));
            queue::queue(buf, r, app);
        }
        let mid_x = tree_w + u16::from(tree_w > 0);
        let mid_w = area
            .width
            .saturating_sub(mid_x)
            .saturating_sub(queue_w + u16::from(queue_w > 0));
        let mid = Rect {
            x: mid_x,
            width: mid_w,
            ..body
        };
        app.hits.push(Region::plain(Target::Pane(Pane::Diff), mid));
        diff::diff(buf, mid, app);
    }

    // Drawn last of the body, over the top rule: when a side pane is away or a
    // solo pane took over the body, these tabs keep every pane one click away.
    if !tree_beside || solo_pane.is_some() {
        header::nav_tabs(buf, area, app);
    }
    if !queue_beside {
        header::queue_tab(buf, area, app);
    }

    status::status_bar(buf, status, app);

    match app.modal {
        Some(Modal::Finder) => modal::finder::finder(buf, area, app),
        Some(Modal::Palette) => modal::palette::palette(buf, area, app),
        Some(Modal::Comment) => modal::comment::comment(buf, area, app),
        Some(Modal::Agents) => modal::agents::agents(buf, area, app),
        Some(Modal::History) => modal::history::history(buf, area, app),
        Some(Modal::Themes) => modal::themes::themes(buf, area, app),
        Some(Modal::Deps) => modal::deps::deps(buf, area, app),
        Some(Modal::Help) => modal::help::help(buf, area, app),
        None => {}
    }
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
    use crate::tui::probe;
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
    fn a_frame_records_what_a_click_could_land_on() {
        use crate::hit::Target;
        let mut a = app();
        let mut term = Terminal::new(TestBackend::new(160, 30)).unwrap();
        term.draw(|f| draw(f, &mut a)).unwrap();

        let targets: Vec<Target> = a.hits.iter().map(|r| r.target).collect();
        assert!(
            targets
                .iter()
                .any(|t| matches!(t, Target::Pane(Pane::Tree))),
            "{targets:?}"
        );
        assert!(
            targets
                .iter()
                .any(|t| matches!(t, Target::Pane(Pane::Diff))),
            "{targets:?}"
        );

        // The diff's rows carry a length, or a click could not tell which
        // line it hit.
        let rows = a
            .hits
            .iter()
            .find(|r| matches!(r.target, Target::Pane(Pane::Diff)) && r.len > 0)
            .expect("the diff should offer clickable rows");
        assert_eq!(rows.len, a.diff_rows().len());
    }
    #[test]
    fn the_regions_are_this_frame_and_not_the_last_one() {
        // Stale geometry is a click landing on what used to be there.
        let mut a = app();
        let mut term = Terminal::new(TestBackend::new(160, 30)).unwrap();
        term.draw(|f| draw(f, &mut a)).unwrap();
        let first = a.hits.len();
        term.draw(|f| draw(f, &mut a)).unwrap();
        assert_eq!(a.hits.len(), first, "they accumulated instead of clearing");
    }
    #[test]
    fn clicking_a_diff_row_puts_the_cursor_on_it_but_not_on_a_header() {
        let mut a = app();
        let mut term = Terminal::new(TestBackend::new(160, 30)).unwrap();
        term.draw(|f| draw(f, &mut a)).unwrap();

        let header = a
            .diff_rows()
            .iter()
            .position(|r| !r.kind.is_code())
            .expect("the fixture opens on a hunk header");
        let code = crate::app::first_code(a.diff_rows(), 0);

        a.cursor = code;
        a.click_row(header);
        assert_eq!(a.cursor, code, "a header is a coordinate, not a line");
        a.click_row(code);
        assert_eq!(a.cursor, code);
    }
    #[test]
    fn the_panes_give_way_before_the_diff_does() {
        // narrow enough that the side panes have to go
        let mut a = app();
        let mut term = Terminal::new(TestBackend::new(100, 20)).unwrap();
        term.draw(|f| draw(f, &mut a)).unwrap();
        let screen = probe::screen(&term);
        assert!(
            screen.contains("MARKER"),
            "the diff is the point and should survive a narrow terminal"
        );
    }

    #[test]
    fn a_phone_width_terminal_opens_on_the_tree_and_switches_to_solo_panes() {
        // Below 60 columns used to stop at "terminal too small". Now a phone
        // screen opens with the file tree visible by default, and closing it
        // or focusing another pane shows that pane full-width.
        let mut a = app();
        let mut term = Terminal::new(TestBackend::new(38, 20)).unwrap();
        term.draw(|f| draw(f, &mut a)).unwrap();
        let screen = probe::screen(&term);
        assert!(
            !screen.contains("terminal too small"),
            "a 38x20 screen should render the UI:\n{screen}"
        );
        assert!(
            screen.contains("CHANGES") && screen.contains("a.rs"),
            "a phone screen should open with the file tree visible:\n{screen}"
        );

        a.pane = Pane::Diff;
        term.draw(|f| draw(f, &mut a)).unwrap();
        let screen = probe::screen(&term);
        assert!(
            screen.contains("MARKER"),
            "closing the tree shows the diff full-width:\n{screen}"
        );

        a.pane = Pane::Queue;
        term.draw(|f| draw(f, &mut a)).unwrap();
        let screen = probe::screen(&term);
        assert!(
            screen.contains("REVIEW QUEUE"),
            "focusing the queue on a narrow screen should show it full-width:\n{screen}"
        );
    }

    #[test]
    fn split_view_falls_back_to_unified_on_a_mobile_screen() {
        let mut a = app();
        a.tree_opened_narrow = true;
        a.split = true;
        let mut term = Terminal::new(TestBackend::new(40, 20)).unwrap();
        term.draw(|f| draw(f, &mut a)).unwrap();
        let screen = probe::screen(&term);
        assert!(
            screen.contains("MARKER"),
            "the diff should remain readable even when split is toggled on:\n{screen}"
        );
    }

    #[test]
    fn every_modal_draws_cleanly_at_phone_width() {
        for modal in [
            Modal::Finder,
            Modal::Palette,
            Modal::Themes,
            Modal::Comment,
            Modal::Agents,
            Modal::History,
            Modal::Deps,
            Modal::Help,
        ] {
            let mut a = app();
            a.modal = Some(modal);
            let mut term = Terminal::new(TestBackend::new(36, 20)).unwrap();
            term.draw(|f| draw(f, &mut a)).unwrap();
            let screen = probe::screen(&term);
            assert!(
                !screen.contains("terminal too small"),
                "modal {modal:?} should render at 36x20:\n{screen}"
            );
        }
    }
}
