//! The mouse, mapped onto the same moves the keyboard makes.
//!
//! Nothing here is a new capability: a click is `h`/`l` followed by `j`/`k`, a
//! double click is `enter`, the wheel is `j`/`k` held down. Keeping it that
//! way means the mouse cannot get the interface into a state the keyboard
//! could not, and that every rule about what selecting something implies is
//! still written in exactly one place.
//!
//! What the mouse does add is aim: it acts on the pane under the pointer,
//! which is the one thing a keystroke cannot express.

use std::time::{Duration, Instant};

use ratatui::layout::Position;

use crate::shared::key::{Button, Motion, Mouse};
use crate::shared::nav::step as step_sel;

use super::hit::{Region, Target};
use super::{App, Cmd, Modal, NodeKind, Pane};

/// Lines the wheel moves per notch. Three is the common terminal default and
/// reads as a nudge rather than a jump.
const WHEEL: i64 = 3;

/// How close together two clicks have to be to count as one double click.
/// Roughly the usual desktop default; long enough to be deliberate, short
/// enough that two unrelated clicks on the same row do not open anything.
const DOUBLE: Duration = Duration::from_millis(400);

impl App {
    pub fn on_mouse(&mut self, ev: Mouse) {
        self.on_mouse_at(ev, Instant::now());
    }

    /// The clock is a parameter so that double-click timing can be tested
    /// without a test having to wait out a real four hundred milliseconds.
    pub fn on_mouse_at(&mut self, ev: Mouse, now: Instant) {
        // The one place the event's two `u16`s are read in order. Everything
        // below takes the pair as a `Position`, so this is the only line that
        // could put them the wrong way round.
        let at = Position::new(ev.col, ev.row);
        match ev.what {
            Motion::Down(Button::Left) => self.click(at, now),
            Motion::ScrollUp => self.wheel(at, -WHEEL),
            Motion::ScrollDown => self.wheel(at, WHEEL),
            // a trackpad's sideways pan, over the diff, is `H`/`L`
            Motion::ScrollLeft | Motion::ScrollRight
                if !self.modal_open()
                    && self.prompt.is_none()
                    && self
                        .region_at(at)
                        .is_some_and(|r| r.target == Target::Pane(Pane::DiffBody)) =>
            {
                self.pan(if ev.what == Motion::ScrollLeft { -1 } else { 1 });
            }
            _ => {}
        }
    }

    /// The topmost region under the pointer.
    ///
    /// Last drawn wins, which is what puts a modal in front of the panes it
    /// covers without either of them having to know about the other.
    fn region_at(&self, at: Position) -> Option<Region> {
        self.hits.iter().rev().find(|r| r.contains(at)).copied()
    }

    /// Is something up that owns the input while it is there?
    pub(super) fn modal_open(&self) -> bool {
        self.active_modal().is_some()
    }

    fn click(&mut self, at: Position, now: Instant) {
        // A confirmation is a question that wants a deliberate answer. A stray
        // click is not one, so it neither answers nor dismisses it.
        if self.prompt.is_some() {
            return;
        }

        let region = self.region_at(at);

        // Clicking away from a modal closes it, on the same terms as `esc` —
        // which for the theme picker means putting back the theme it opened on.
        if self.modal_open()
            && !matches!(
                region.map(|r| r.target),
                Some(
                    Target::Finder
                        | Target::Themes
                        | Target::Accounts
                        | Target::Dispatch
                        | Target::Commits
                        | Target::Note
                        | Target::Review
                        | Target::Help
                        | Target::FinderSource(_)
                )
            )
        {
            self.back();
            return;
        }

        let Some(region) = region else { return };
        let index = region.index_at(at.y);
        let repeat = self.is_repeat_click(at, now);

        match region.target {
            Target::Tab(i) => self.pick_tab(i),
            Target::Back => self.back(),
            Target::FocusPane(p) => {
                if p == Pane::Repos {
                    self.sidebar = true;
                }
                self.pane = p;
            }
            Target::OpenDiff => self.open_diff(),
            Target::OpenFinder => {
                self.cmd = None;
                self.cmd_text.clear();
                self.open_finder();
            }
            Target::OpenAccounts => {
                self.cmd = None;
                self.cmd_text.clear();
                self.modal = Some(Modal::Accounts);
                self.acc_sel = self.acc;
            }
            Target::OpenHelp => {
                self.cmd = None;
                self.cmd_text.clear();
                self.modal = Some(Modal::Help);
                self.help_scroll = 0;
            }
            Target::OpenCommand => {
                self.cmd = Some(Cmd::Colon);
                self.cmd_text.clear();
            }

            Target::Finder => {
                if let Some(i) = index {
                    self.finder_sel = i;
                    if repeat {
                        self.finder_accept();
                    }
                }
            }
            Target::Themes => {
                if let Some(i) = index {
                    self.theme_sel = i;
                    self.preview_theme();
                    if repeat {
                        self.modal = None;
                        self.accept_theme();
                    }
                }
            }
            Target::Note | Target::Help => {}
            Target::FinderSource(i) => {
                if let Some(s) = crate::data::Source::ALL.get(i) {
                    self.set_finder_source(*s);
                }
            }
            Target::Review => {
                if let Some(i) = index
                    && let Some(v) = crate::data::Verdict::ALL.get(i)
                {
                    self.review_verdict = *v;
                }
            }
            Target::Commits => {
                if let Some(i) = index {
                    self.commit_sel = i;
                    if repeat {
                        self.pick_commit(i);
                    }
                }
            }
            Target::Accounts => {
                if let Some(i) = index {
                    self.acc_sel = i;
                    if repeat {
                        self.pick_account(i);
                    }
                }
            }
            Target::Dispatch => {
                if let Some(i) = index {
                    self.dispatch_sel = i;
                    if repeat {
                        self.dispatch_accept();
                    }
                }
            }

            Target::Pane(pane) => {
                self.pane = pane;
                if let Some(i) = index {
                    self.select_in(pane, i);
                }
                let has_pane = |p: Pane| self.hits.iter().any(|r| r.target == Target::Pane(p));
                // A double click drills in, the way `enter` does. On a narrow
                // solo-pane screen where the paired content pane is not drawn,
                // a single tap opens the chosen item straight away; folders
                // and CI jobs fold on a single click everywhere.
                let job = pane == Pane::Tree
                    && index.is_some_and(|i| {
                        self.flat_tree()
                            .get(i)
                            .is_some_and(|n| n.kind == NodeKind::Job)
                    });
                let diff_dir = pane == Pane::Files
                    && index.is_some_and(|i| {
                        matches!(
                            self.file_rows().get(i).map(|r| &r.entry),
                            Some(crate::shared::tree::Entry::Dir(_))
                        )
                    });
                let fs_dir = pane == Pane::FileTree
                    && index.is_some_and(|i| self.fs_rows().get(i).is_some_and(|r| r.is_dir));
                let content_pane = match self.tab {
                    crate::data::FILES_TAB => Pane::FileTree,
                    crate::data::AGENTS_TAB => Pane::Agents,
                    _ => Pane::List,
                };
                let solo_open = index.is_some()
                    && match pane {
                        Pane::Repos => !has_pane(content_pane),
                        Pane::Files => !diff_dir && !has_pane(Pane::DiffBody),
                        Pane::FileTree => !fs_dir && !has_pane(Pane::FileView),
                        Pane::Tree => !job && !has_pane(Pane::Log),
                        _ => false,
                    };
                if job {
                    self.fold_job();
                } else if diff_dir || fs_dir || (repeat && (index.is_some() || is_text(pane))) {
                    self.enter();
                } else if solo_open {
                    if pane == Pane::Repos {
                        self.pane = content_pane;
                    } else {
                        self.enter();
                    }
                    self.last_click = None;
                }
            }
        }
    }

    /// Records this click and reports whether it completes a double click:
    /// the same cell, quickly enough.
    ///
    /// Position rather than entry, because a double click is a thing the hand
    /// does — two clicks that drifted onto different rows were two clicks.
    fn is_repeat_click(&mut self, at: Position, now: Instant) -> bool {
        let repeat = self
            .last_click
            .is_some_and(|(was, when)| was == at && now.duration_since(when) <= DOUBLE);
        // Cleared on a match so that three clicks are one double click and a
        // spare, not two overlapping ones.
        self.last_click = if repeat { None } else { Some((at, now)) };
        repeat
    }

    /// The wheel turns whatever is under the pointer, focused or not: reaching
    /// for it to read a pane is not a decision to work in that pane.
    fn wheel(&mut self, at: Position, d: i64) {
        // A question wants an answer, not a scroll behind it; and with a modal
        // up, what lies outside its box is not what the reader is in.
        if self.prompt.is_some() {
            return;
        }
        let Some(region) = self.region_at(at) else {
            return;
        };
        if self.modal_open() && matches!(region.target, Target::Pane(_) | Target::Tab(_)) {
            return;
        }
        match region.target {
            // the wheel moves the view, and the cursor rides along with it
            // rather than having to reach the edge before anything scrolls
            Target::Pane(Pane::DiffBody) => {
                self.diff_scroll = super::input::add_scroll(self.diff_scroll, d);
                self.diff_cursor = super::input::add_scroll(self.diff_cursor, d);
            }
            Target::Pane(pane) => self.move_pane_by(pane, d),
            Target::Finder => {
                self.finder_sel = step_sel(self.finder_sel, d, self.finder_len());
            }
            Target::Themes => {
                self.theme_sel = step_sel(self.theme_sel, d, crate::tui::theme::Theme::all().len());
                self.preview_theme();
            }
            Target::Accounts => {
                self.acc_sel = step_sel(self.acc_sel, d, self.accounts.len());
            }
            Target::Commits => {
                self.commit_sel = step_sel(self.commit_sel, d, self.commits().len() + 1);
            }
            Target::Note => {}
            Target::Help => self.help_scroll = super::input::add_scroll(self.help_scroll, d),
            Target::Review => {
                let n = crate::data::Verdict::ALL.len() as i64;
                let at = crate::data::Verdict::ALL
                    .iter()
                    .position(|v| *v == self.review_verdict)
                    .unwrap_or(0) as i64;
                self.review_verdict =
                    crate::data::Verdict::ALL[(at + d.signum()).rem_euclid(n) as usize];
            }
            Target::Dispatch => {
                self.dispatch_sel = step_sel(self.dispatch_sel, d, self.dispatch_dests().len());
            }
            // a tab bar is one row tall; there is nothing to scroll through
            Target::Tab(_)
            | Target::FinderSource(_)
            | Target::Back
            | Target::FocusPane(_)
            | Target::OpenDiff
            | Target::OpenFinder
            | Target::OpenAccounts
            | Target::OpenHelp
            | Target::OpenCommand => {}
        }
    }
}

/// Panes that hold text rather than entries.
fn is_text(pane: Pane) -> bool {
    matches!(pane, Pane::Body | Pane::Log | Pane::DiffBody)
}
