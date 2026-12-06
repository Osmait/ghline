//! What a click can land on, in this program.
//!
//! The geometry — which row of which rectangle, through what scroll — is in
//! `tui::hit`, generic over the target, because it is the same arithmetic in
//! both programs. Only the list of things that can be hit is ours.

use super::Pane;

/// What a click can land on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    /// A pane of the interface proper.
    Pane(Pane),
    /// One tab of the tab bar, by index into `data::TABS`.
    Tab(usize),
    /// A row of a modal. These are not panes: while one is up it owns the
    /// keyboard, and it owns the mouse on the same terms.
    Finder,
    Themes,
    Accounts,
    Dispatch,
    Commits,
    /// The note editor: clicking inside it keeps it open, and does nothing
    /// else — the keyboard is how a note is written.
    Note,
    /// The review dialog's verdicts, one a row.
    Review,
    /// The help: a click inside it keeps it open.
    Help,
    /// One of the finder's sources, by index into `Source::ALL`.
    FinderSource(usize),
    /// Return from detail, diff or logs to the previous view (same as `esc`).
    Back,
    /// Focus a pane directly (used by narrow-screen navigation tabs).
    FocusPane(Pane),
    /// Open the current PR's diff.
    OpenDiff,
    /// Open the fuzzy finder.
    OpenFinder,
    /// Open the account switcher.
    OpenAccounts,
    /// Open the help overlay.
    OpenHelp,
    /// Open the `:` command line.
    OpenCommand,
}

pub type Region = crate::tui::hit::Region<Target>;
