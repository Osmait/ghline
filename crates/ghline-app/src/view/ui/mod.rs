//! Render. Each module reproduces one region of the design.

mod agents;
mod confirm;
mod detail;
mod diff;
mod dispatch;
mod explorer;
mod finder;
mod header;
mod list;
mod logs;
mod markdown;
pub mod overlay;
mod sidebar;
mod status;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::app::{App, View};
use crate::tui::theme;
use crate::tui::{fill, hline, put, vline};

// -------------------------------------------------------------------- layout

pub fn draw(f: &mut Frame<'_>, app: &mut App) {
    let area = f.area();
    let buf = f.buffer_mut();
    fill(buf, area, theme::bg());

    // The mouse aims at what is on screen, so the regions are rebuilt from
    // scratch each frame: a pane not drawn this time is not there to click.
    // They are pushed in drawing order, which is what puts a modal in front.
    app.hits.clear();

    if area.height < 8 || area.width < 30 {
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

    // footer rows: border + status (+ border + command line)
    let footer_h: u16 = if app.cmd.is_some() { 4 } else { 2 };

    let header = Rect {
        x: 0,
        y: 0,
        width: area.width,
        height: 1,
    };
    let body = Rect {
        x: 0,
        y: 2,
        width: area.width,
        height: area.height.saturating_sub(2 + footer_h),
    };
    let footer = Rect {
        x: 0,
        y: area.height.saturating_sub(footer_h),
        width: area.width,
        height: footer_h,
    };

    header::draw(buf, header, app);
    hline(buf, 0, 1, area.width, theme::border());

    let sidebar_w: u16 = 34;
    // logs and diff take the full width, as in the design; below 90 columns
    // the sidebar cannot sit beside the content, so focusing `Pane::Repos`
    // gives it the full body instead of leaving focus in an invisible pane.
    app.sidebar_shown =
        app.sidebar && !matches!(app.view, View::Logs | View::Diff) && area.width >= 90;
    if !app.sidebar_shown {
        if app.pane == crate::app::Pane::Repos && !matches!(app.view, View::Logs | View::Diff) {
            sidebar::draw(buf, body, app);
        } else {
            draw_content(buf, body, app);
        }
    } else {
        let side = Rect {
            x: 0,
            y: body.y,
            width: sidebar_w,
            height: body.height,
        };
        sidebar::draw(buf, side, app);
        vline(buf, sidebar_w, body.y, body.height, theme::border());
        let content = Rect {
            x: sidebar_w + 1,
            y: body.y,
            width: area.width - sidebar_w - 1,
            height: body.height,
        };
        draw_content(buf, content, app);
    }

    // On narrow screens where side panes do not sit beside content (including
    // Detail when the sidebar leaves < 80 cols for the content area), draw
    // one-tap navigation tabs along the top rule so every pane and back
    // action is reachable without a keyboard.
    let detail_solo = app.sidebar_shown
        && app.view == View::Detail
        && area.width.saturating_sub(sidebar_w + 1) < 80;
    if area.width < 80 || (!app.sidebar_shown && area.width < 90) || detail_solo {
        header::nav_tabs(buf, area, app);
    }

    status::draw(buf, footer, app);

    if let Some(modal) = app.modal {
        match modal {
            crate::app::Modal::Accounts => overlay::accounts(buf, area, app),
            crate::app::Modal::Finder => finder::draw(buf, area, app),
            crate::app::Modal::Dispatch => dispatch::draw(buf, area, app),
            crate::app::Modal::Themes => overlay::themes(buf, area, app),
            crate::app::Modal::Commits => overlay::commits(buf, area, app),
            crate::app::Modal::Note => overlay::note(buf, area, app),
            crate::app::Modal::Review => overlay::review(buf, area, app),
            crate::app::Modal::Help => overlay::help(buf, area, app),
        }
    }
    if let Some(prompt) = app.prompt.clone() {
        confirm::draw(buf, area, app, &prompt);
    }
}

fn draw_content(buf: &mut Buffer, area: Rect, app: &mut App) {
    if app.view == View::Logs {
        logs::draw(buf, area, app);
        return;
    }
    if app.view == View::Diff {
        diff::draw(buf, area, app);
        return;
    }

    // tab bar + its bottom border
    let tabs = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: 1,
    };
    list::tabs(buf, tabs, app);

    let inner = Rect {
        x: area.x,
        y: area.y + 2,
        width: area.width,
        height: area.height.saturating_sub(2),
    };

    match app.view {
        View::List if app.tab == crate::data::AGENTS_TAB => agents::draw(buf, inner, app),
        View::List if app.tab == crate::data::FILES_TAB => explorer::draw(buf, inner, app),
        View::List => list::draw(buf, inner, app),
        View::Detail => detail::draw(buf, inner, app),
        View::Diff | View::Logs => {}
    }
}

// --- what a state looks like -------------------------------------------
//
// Here rather than in `theme` because these are decisions about GitHub's
// vocabulary — a failing check is red, a merged pull request is purple —
// and `theme` is shared with a program that has neither. It kept them, and
// imported this program's `data` to do it.

use crate::data::{ReviewState, Status};
use ratatui::style::Color;

/// The design's `sc(status)`.
pub fn state_color(status: Status) -> Color {
    match status {
        Status::Success | Status::Open => theme::green(),
        Status::Failure => theme::red(),
        Status::Running => theme::yellow(),
        Status::Pending | Status::Skipped => theme::dimmer(),
        Status::Cancelled | Status::Draft => theme::dim(),
        Status::Closed | Status::Merged => theme::purple(),
        Status::Unknown => theme::fg(),
    }
}

/// The design's `si(status)`.
pub fn state_icon(status: Status) -> &'static str {
    match status {
        Status::Success => "✓",
        Status::Failure => "✗",
        Status::Running => "◐",
        Status::Pending => "○",
        Status::Skipped => "⊘",
        Status::Cancelled => "⊗",
        _ => "•",
    }
}

/// Colour and glyph for a review state. This is the view's decision, which is
/// why it lives here and not in the model.
pub fn review(state: ReviewState) -> (Color, &'static str) {
    match state {
        ReviewState::Approved => (theme::green(), "✓"),
        ReviewState::ChangesRequested => (theme::red(), "✗"),
        ReviewState::Dismissed => (theme::dim(), "⊘"),
        ReviewState::Commented => (theme::yellow(), "●"),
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
    use crate::app::hit::Target;
    use crate::app::{Modal, Pane};
    use crate::shared::key::{Button, Motion, Mouse};
    use crate::tui::probe;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn render(app: &mut App, width: u16, height: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        term.draw(|f| draw(f, app)).unwrap();
        probe::screen(&term)
    }

    #[test]
    fn a_phone_width_terminal_renders_ghline_and_navigates_with_taps() {
        let mut app = crate::fixture::app();
        let screen = render(&mut app, 38, 22);
        assert!(
            !screen.contains("terminal too small"),
            "38x22 should render the UI:\n{screen}"
        );

        let repos_tab = app
            .hits
            .iter()
            .find(|r| r.target == Target::FocusPane(Pane::Repos))
            .copied()
            .expect("narrow list shows a repos tab");
        app.on_mouse(Mouse {
            col: repos_tab.area.x + 1,
            row: repos_tab.area.y,
            what: Motion::Down(Button::Left),
        });
        assert_eq!(app.pane, Pane::Repos);

        let screen = render(&mut app, 38, 22);
        assert!(
            screen.contains("REPOSITORIES"),
            "tapping repos opens the solo repository pane:\n{screen}"
        );

        let finder_btn = app
            .hits
            .iter()
            .find(|r| r.target == Target::OpenFinder)
            .copied()
            .expect("narrow bar exposes the finder button");
        app.on_mouse(Mouse {
            col: finder_btn.area.x + 1,
            row: finder_btn.area.y,
            what: Motion::Down(Button::Left),
        });
        assert_eq!(app.modal, Some(Modal::Finder));
    }

    #[test]
    fn narrow_pr_diff_wraps_long_lines_and_offers_a_back_tap() {
        let mut app = crate::fixture::app();
        app.open_diff();
        app.pane = Pane::DiffBody;
        let screen = render(&mut app, 40, 22);
        assert!(
            !screen.contains("terminal too small"),
            "diff should render at 40x22:\n{screen}"
        );

        let back = app
            .hits
            .iter()
            .find(|r| r.target == Target::Back)
            .copied()
            .expect("diff view on narrow screen shows a back button");
        app.on_mouse(Mouse {
            col: back.area.x + 1,
            row: back.area.y,
            what: Motion::Down(Button::Left),
        });
        assert_eq!(
            app.pane,
            Pane::Files,
            "first back tap returns to diff files"
        );

        render(&mut app, 40, 22);
        let back = app
            .hits
            .iter()
            .find(|r| r.target == Target::Back)
            .copied()
            .expect("diff files view still shows a back button");
        app.on_mouse(Mouse {
            col: back.area.x + 1,
            row: back.area.y,
            what: Motion::Down(Button::Left),
        });
        assert_ne!(app.view, View::Diff, "second back tap leaves the diff view");
    }
}
