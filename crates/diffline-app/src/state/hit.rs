//! What a click can land on, in diffline.
//!
//! The geometry is `tui::hit`, shared with the other program; this is only
//! the list of things that exist here. The renderer is the one part that
//! knows how wide the tree ended up and which rows survived the scroll, so it
//! records what it drew rather than the input layer working it out again and
//! drifting the first time a pane changes.

use crate::app::Pane;
use crate::keys::Action;

/// What a click can land on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    /// A pane of the interface proper.
    Pane(Pane),
    /// One of the scope tabs in the header.
    Scope(usize),
    /// A row of a modal. While one is up it owns the keyboard, and it owns
    /// the mouse on the same terms.
    Modal,
    /// The tab that opens or focuses the file tree when it is not beside the diff.
    TreeTab,
    /// The tab that returns focus to the diff from a full-width side pane.
    DiffTab,
    /// The tab that shows the queue count while the queue is hidden.
    QueueTab,
    /// One of the finder's tabs, by index into `FinderTab::ALL`.
    FinderTab(usize),
    /// A clickable button or chip that invokes a keymap action directly.
    Action(Action),
    /// A horizontal pan button in the diff header (negative = left, positive = right).
    Pan(i16),
}

pub type Region = crate::tui::hit::Region<Target>;
