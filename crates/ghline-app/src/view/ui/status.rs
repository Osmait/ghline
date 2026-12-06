//! Bottom status bar and the command / search line.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::actions::FlashKind;
use crate::app::hit::{Region, Target};
use crate::app::{App, Cmd, Pane, View};
use crate::data::Kind;
use crate::tui::theme;
use crate::tui::{bold, fill, hline, pill, put, put_right};

pub(crate) fn draw(buf: &mut Buffer, area: Rect, app: &mut App) {
    hline(buf, area.x, area.y, area.width, theme::border());

    let y = area.y + 1;
    fill(
        buf,
        Rect {
            x: area.x,
            y,
            width: area.width,
            height: 1,
        },
        theme::panel(),
    );
    let base = Style::default().bg(theme::panel());

    let kind = app
        .current()
        .map(crate::data::Item::kind)
        .unwrap_or(Kind::Issue);
    let (mode_label, mode_color) = match app.cmd {
        Some(Cmd::Colon) => ("COMMAND", theme::yellow()),
        Some(Cmd::Slash) => ("SEARCH", theme::yellow()),
        None => match app.view {
            View::Logs => ("LOGS", theme::purple()),
            View::Diff => ("DIFF", theme::green()),
            View::Detail => {
                if kind == Kind::Issue {
                    ("ISSUE", theme::cyan())
                } else {
                    ("PULL", theme::cyan())
                }
            }
            View::List => ("NORMAL", theme::cyan()),
        },
    };
    // the mode colour depends on whether a command line is open
    let mode_color = if app.cmd.is_some() {
        theme::yellow()
    } else {
        mode_color
    };
    // a pending confirmation overrides everything else
    let (mode_label, mode_color) = match app.prompt {
        Some(_) => ("CONFIRM", theme::orange()),
        None => (mode_label, mode_color),
    };

    let x = put(
        buf,
        area.x + 1,
        y,
        area.right(),
        &format!(" {mode_label} "),
        bold(pill(mode_color, theme::bg())),
    );
    app.hits.push(Region::plain(
        Target::OpenCommand,
        Rect {
            x: area.x + 1,
            y,
            width: x.saturating_sub(area.x + 1),
            height: 1,
        },
    ));

    let on_pr = app.actionable_pr();
    let pr_keys = if on_pr {
        " · d diff · m merge · c close · D branch"
    } else {
        ""
    };
    let hint = match app.pane {
        Pane::Repos => "j/k repo · l content · enter open · b hide · a account · :".to_string(),
        Pane::List => {
            let repos = if app.sidebar_shown {
                "h repos"
            } else {
                "b repos"
            };
            format!("j/k move · {repos} · enter open · 1-5 tabs · / filter{pr_keys}")
        }
        Pane::Body => {
            let right = if app.panes().contains(&Pane::Checks) {
                " · l checks"
            } else {
                ""
            };
            // `h` reaches the repositories only while their pane is there
            let repos = if app.panes().contains(&Pane::Repos) {
                " · h repos"
            } else {
                ""
            };
            format!("j/k scroll · ^d/^u half page{repos}{right} · esc back{pr_keys}")
        }
        Pane::Checks => format!("j/k check · enter logs · h body · esc back{pr_keys}"),
        Pane::Agents => "j/k agent · 1-5 tabs · / filter · r refresh".to_string(),
        Pane::FileTree => "j/k move · o/enter fold · l read · / find · E edit · x send".to_string(),
        Pane::FileView => "j/k line · ^d/^u half page · h files · E edit here · x send".to_string(),
        Pane::Tree => "j/k node · o fold · enter/l log · esc back".to_string(),
        Pane::Log => "j/k scroll · f follow · / filter · e first error · h jobs · esc".to_string(),
        Pane::Files => {
            "j/k move · enter open · h/l fold · O fold all · v commits · s split · w ws · esc back"
                .to_string()
        }
        Pane::DiffBody => {
            "j/k line · i note · X drop · R review · {/} hunk · J/K file · (/) comment · C comments · / search"
                .to_string()
        }
    };

    // the counter reflects the focused pane
    let counter = match app.pane {
        Pane::Repos => format!("{}/{}", app.repo_idx() + 1, app.repos().len()),
        Pane::Checks => format!("{}/{}", app.check + 1, app.jobs().len()),
        Pane::Tree => {
            let tree = app.flat_tree();
            format!("{}/{}", app.tree_sel_idx(tree.len()) + 1, tree.len())
        }
        Pane::Body => format!("+{}", app.detail_scroll),
        Pane::Log => format!("+{}", app.log_scroll),
        Pane::Files => format!("{}/{}", app.file_ordinal() + 1, app.diff_files().len()),
        // which file as well as how far down it, since `J`, `}` and `n` all
        // move between files while the tree is out of the reader's sight
        Pane::DiffBody => format!(
            "{}/{} +{}",
            app.file_ordinal() + 1,
            app.diff_files().len(),
            app.diff_scroll
        ),
        Pane::FileView => {
            let n = app.file_lines();
            format!("{}/{}", app.file_sel.min(n.saturating_sub(1)) + 1, n)
        }
        Pane::FileTree => {
            let n = app.fs_rows().len();
            format!("{}/{}", app.fs_idx() + usize::from(n > 0), n)
        }
        Pane::Agents => {
            let n = app.agents_visible().len();
            format!("{}/{}", app.agent_idx() + usize::from(n > 0), n)
        }
        Pane::List => {
            let items = app.visible();
            format!("{}/{}", app.item_idx(items.len()) + 1, items.len())
        }
    };
    let position = if area.width < 64 {
        counter
    } else {
        format!("{counter}  {}/{}", app.login(), app.repo_label())
    };
    let pos_x = put_right(
        buf,
        area.right().saturating_sub(1),
        y,
        &position,
        base.fg(theme::dim()),
    );

    // the last action's notice replaces the help text while it lasts
    let (text, color) = match &app.flash {
        Some(f) => (
            f.text.as_str(),
            match f.kind {
                FlashKind::Ok => theme::green(),
                FlashKind::Warn => theme::yellow(),
            },
        ),
        None => (hint.as_str(), theme::dimmer()),
    };
    crate::tui::put_trunc(buf, x + 2, y, pos_x.saturating_sub(2), text, base.fg(color));

    // ---- command line
    let Some(mode) = app.cmd else { return };
    hline(buf, area.x, y + 1, area.width, theme::border());
    let cy = y + 2;
    fill(
        buf,
        Rect {
            x: area.x,
            y: cy,
            width: area.width,
            height: 1,
        },
        theme::bg(),
    );
    let cb = Style::default().bg(theme::bg());

    let prefix = if mode == Cmd::Colon { ":" } else { "/" };
    let mut cx = put(
        buf,
        area.x + 1,
        cy,
        area.right(),
        prefix,
        cb.fg(theme::yellow()),
    );
    cx = put(
        buf,
        cx,
        cy,
        area.right(),
        &app.cmd_text,
        cb.fg(theme::bright()),
    );
    if app.blink {
        put(buf, cx, cy, area.right(), "█", cb.fg(theme::cyan()));
    }

    let cmd_hint = if mode == Cmd::Colon {
        ":issues :prs :files :agents :diff :review :commits :theme :find :help :q"
    } else {
        "enter to keep · esc to clear"
    };
    put_right(buf, area.right() - 1, cy, cmd_hint, cb.fg(theme::dimmer()));
}
