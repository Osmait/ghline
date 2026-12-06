//! The top bar.
//!
//! ```text
//!  gh │ ● ada-example (personal) [a] │ ada-example / tuikit › Pull Requests   synced 3s ago · idle  ? help
//!  ─┬─  ─────────────┬───────────   ──────────────┬───────────────────   ──────────┬─────────  ──┬───
//!   │                │                            │                                │             │
//!   │                account, clickable           where you are, one crumb per     │             the
//!   the mark                                      level and each one clickable     │             help
//!                                                                                  what the worker
//!                                                                                  is doing, right
//!                                                                                  aligned
//! ```
//!
//! The crumbs are laid out left to right and the status right to left; they
//! meet in the middle, and the crumbs are what gives way when there is not
//! enough room for both.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use unicode_width::UnicodeWidthStr;

use crate::app::hit::{Region, Target};
use crate::app::{App, Pane, View};
use crate::data::TABS;
use crate::tui::theme;
use crate::tui::{bold, fill, pill, put, put_right, put_trunc};

#[derive(Debug)]
pub(crate) struct Crumb {
    pub label: String,
    pub color: Color,
    pub sep: &'static str,
}

pub(crate) fn crumbs(app: &App) -> Vec<Crumb> {
    let mut out = vec![
        Crumb {
            label: app.login().to_string(),
            color: theme::dim(),
            sep: "/",
        },
        Crumb {
            label: app.repo_label().to_string(),
            color: theme::bright(),
            sep: "›",
        },
        Crumb {
            label: TABS[app.tab].label.to_string(),
            color: if app.view == View::List {
                theme::cyan()
            } else {
                theme::dim()
            },
            sep: if app.view == View::List { "" } else { "›" },
        },
    ];

    if app.view != View::List
        && let Some(cur) = app.current()
    {
        out.push(Crumb {
            label: format!("#{}", cur.num),
            color: if app.view == View::Detail {
                theme::cyan()
            } else {
                theme::dim()
            },
            sep: if app.view == View::Detail { "" } else { "›" },
        });
    }
    if app.view == View::Diff {
        out.push(Crumb {
            label: "diff".to_string(),
            color: theme::cyan(),
            sep: "",
        });
    }
    if app.view == View::Logs {
        let tree = app.flat_tree();
        let name = tree
            .get(app.tree_sel_idx(tree.len()))
            .map(|n| n.name.clone())
            .unwrap_or_else(|| "—".into());
        out.push(Crumb {
            label: name,
            color: theme::cyan(),
            sep: "",
        });
    }
    out
}

pub(crate) fn draw(buf: &mut Buffer, area: Rect, app: &mut App) {
    fill(buf, area, theme::panel());
    let y = area.y;
    let max = area.right();
    let base = Style::default().bg(theme::panel());

    if area.width < 72 {
        let help_x = put_right(buf, max.saturating_sub(1), y, "?", base.fg(theme::dimmer()));
        app.hits.push(Region::plain(
            Target::OpenHelp,
            Rect {
                x: help_x,
                y,
                width: max.saturating_sub(help_x),
                height: 1,
            },
        ));
        let mut x = area.x + 1;
        x = put(buf, x, y, help_x, "gh", bold(base.fg(theme::yellow())));
        app.hits.push(Region::plain(
            Target::OpenAccounts,
            Rect {
                x: area.x + 1,
                y,
                width: x.saturating_sub(area.x + 1),
                height: 1,
            },
        ));
        x = put(buf, x, y, help_x, " ", base);
        let title = if app.view == View::List {
            app.repo_label().to_string()
        } else if let Some(cur) = app.current() {
            format!("{} #{}", app.repo_label(), cur.num)
        } else {
            app.repo_label().to_string()
        };
        let end = put_trunc(
            buf,
            x,
            y,
            help_x.saturating_sub(1),
            &title,
            base.fg(theme::bright()),
        );
        if app.view != View::List {
            app.hits.push(Region::plain(
                Target::Back,
                Rect {
                    x,
                    y,
                    width: end.saturating_sub(x),
                    height: 1,
                },
            ));
        }
        return;
    }

    let mut x = area.x + 1;
    x = put(buf, x, y, max, "gh", bold(base.fg(theme::yellow())));
    x = put(buf, x, y, max, "  │  ", base.fg(theme::dim()));

    // the active account
    let acc_x = x;
    x = put(buf, x, y, max, "●", base.fg(theme::green()));
    x = put(buf, x, y, max, " ", base);
    x = put(buf, x, y, max, app.login(), base.fg(theme::fg()));
    x = put(buf, x, y, max, " ", base);
    x = put(
        buf,
        x,
        y,
        max,
        app.account().map(|a| a.kind.as_str()).unwrap_or(""),
        base.fg(theme::dim()),
    );
    x = put(buf, x, y, max, " [a]", base.fg(theme::dim()));
    app.hits.push(Region::plain(
        Target::OpenAccounts,
        Rect {
            x: acc_x,
            y,
            width: x.saturating_sub(acc_x),
            height: 1,
        },
    ));
    x = put(buf, x, y, max, "  │  ", base.fg(theme::dim()));

    // breadcrumbs; the right-hand side is reserved
    let sync = if app.waiting() {
        "gh · syncing…"
    } else {
        "gh · live"
    };
    let right_w = sync.chars().count() as u16 + 10;
    let crumb_max = max.saturating_sub(right_w).max(x);
    let crumb_start = x;

    for c in crumbs(app) {
        x = put(buf, x, y, crumb_max, &c.label, base.fg(c.color));
        if !c.sep.is_empty() {
            x = put(buf, x, y, crumb_max, " ", base);
            x = put(buf, x, y, crumb_max, c.sep, base.fg(theme::gutter()));
            x = put(buf, x, y, crumb_max, " ", base);
        }
    }
    if app.view != View::List && x > crumb_start {
        app.hits.push(Region::plain(
            Target::Back,
            Rect {
                x: crumb_start,
                y,
                width: x.saturating_sub(crumb_start),
                height: 1,
            },
        ));
    }

    let help_x = put_right(
        buf,
        max.saturating_sub(1),
        y,
        "?  help",
        base.fg(theme::dimmest()),
    );
    app.hits.push(Region::plain(
        Target::OpenHelp,
        Rect {
            x: help_x,
            y,
            width: max.saturating_sub(help_x),
            height: 1,
        },
    ));
    put_right(
        buf,
        help_x.saturating_sub(2),
        y,
        sync,
        base.fg(theme::dim()),
    );
}

/// One-tap navigation strip on row 1 when the terminal is too narrow for
/// side-by-side panes.
pub(crate) fn nav_tabs(buf: &mut Buffer, area: Rect, app: &mut App) {
    let mut tabs: Vec<(&str, Target, bool)> = Vec::new();
    if app.view != View::List {
        tabs.push((" ← ", Target::Back, false));
    }
    match app.view {
        View::List => {
            tabs.push((
                " repos ",
                Target::FocusPane(Pane::Repos),
                app.pane == Pane::Repos,
            ));
            if app.tab == crate::data::FILES_TAB {
                tabs.push((
                    " tree ",
                    Target::FocusPane(Pane::FileTree),
                    app.pane == Pane::FileTree,
                ));
                tabs.push((
                    " file ",
                    Target::FocusPane(Pane::FileView),
                    app.pane == Pane::FileView,
                ));
            } else {
                let main_pane = if app.tab == crate::data::AGENTS_TAB {
                    Pane::Agents
                } else {
                    Pane::List
                };
                tabs.push((
                    " list ",
                    Target::FocusPane(main_pane),
                    app.pane == main_pane,
                ));
            }
        }
        View::Detail => {
            let tight = area.width < 38;
            tabs.push((
                if tight { " bdy " } else { " body " },
                Target::FocusPane(Pane::Body),
                app.pane == Pane::Body,
            ));
            if !app.jobs().is_empty() || app.panes().contains(&Pane::Checks) {
                tabs.push((
                    if tight { " chk " } else { " checks " },
                    Target::FocusPane(Pane::Checks),
                    app.pane == Pane::Checks,
                ));
            }
            if app.actionable_pr() {
                tabs.push((
                    if tight { " df " } else { " diff " },
                    Target::OpenDiff,
                    false,
                ));
            }
        }
        View::Diff => {
            tabs.push((
                " files ",
                Target::FocusPane(Pane::Files),
                app.pane == Pane::Files,
            ));
            tabs.push((
                " diff ",
                Target::FocusPane(Pane::DiffBody),
                app.pane == Pane::DiffBody,
            ));
        }
        View::Logs => {
            tabs.push((
                " jobs ",
                Target::FocusPane(Pane::Tree),
                app.pane == Pane::Tree,
            ));
            tabs.push((
                " logs ",
                Target::FocusPane(Pane::Log),
                app.pane == Pane::Log,
            ));
        }
    }

    // Right-aligned quick actions: `/` finder and `:` command line.
    let mut rx = area.width.saturating_sub(1);
    for (label, target) in [(" : ", Target::OpenCommand), (" / ", Target::OpenFinder)] {
        let w = label.width() as u16;
        if rx < w + 2 {
            break;
        }
        rx = rx.saturating_sub(w);
        put(
            buf,
            rx,
            1,
            area.width,
            label,
            pill(theme::dim(), theme::panel()),
        );
        app.hits.push(Region::plain(
            target,
            Rect {
                x: rx,
                y: 1,
                width: w,
                height: 1,
            },
        ));
        rx = rx.saturating_sub(1);
    }

    let mut x = 1u16;
    for (label, target, active) in tabs {
        let w = label.width() as u16;
        if x.saturating_add(w) > rx {
            break;
        }
        let style = if active {
            pill(theme::yellow(), theme::panel())
        } else {
            pill(theme::dim(), theme::panel())
        };
        put(buf, x, 1, rx, label, style);
        app.hits.push(Region::plain(
            target,
            Rect {
                x,
                y: 1,
                width: w,
                height: 1,
            },
        ));
        x = x.saturating_add(w).saturating_add(1);
    }
}
