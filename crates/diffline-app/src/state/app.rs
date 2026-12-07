//! Diffline's state, and the questions it answers.

use std::collections::HashMap;

use std::sync::Arc;

use crate::shared::error::Failure;
use crate::shared::nav::Dir;

use crate::model::{Anchor, ChangedFile, Comment, Row, Scope, State};
use crate::service::{Request, Response};
use crate::shared::mux::Agent;
use crate::shared::worker::Worker;

pub use crate::shared::load::Load;

/// The panes, left to right. `h`/`l` walk them and `j`/`k` act on the one with
/// focus — the same bargain the GitHub browser makes, so the hands transfer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    Tree,
    Diff,
    Queue,
}

/// A prefix key that has been pressed and not yet resolved.
///
/// vim's grammar is prefixes: `g` and `z` open a second alphabet, `[` and `]`
/// open the "go to the previous or next one of these" alphabet, and the
/// leader opens this program's own.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Pending {
    #[default]
    None,
    Leader,
    G,
    Z,
    /// `[` or `]`, carrying which one it was.
    Bracket(Dir),
}

/// What is over everything else, if anything.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modal {
    /// The four-scope fuzzy finder.
    Finder,
    /// The `:` command list.
    Palette,
    /// The theme picker.
    Themes,
    /// Writing a note against the selection.
    Comment,
    /// Which agent gets the queue.
    Agents,
    /// The commit history; picking an entry reviews that commit.
    History,
    /// What else imports the file being read.
    Deps,
    Help,
}

/// What the finder is searching.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FinderTab {
    Files,
    Hunks,
    Symbols,
    Grep,
}

impl FinderTab {
    pub const ALL: [Self; 4] = [Self::Files, Self::Hunks, Self::Symbols, Self::Grep];

    pub fn label(self) -> &'static str {
        match self {
            Self::Files => "FILES",
            Self::Hunks => "HUNKS",
            Self::Symbols => "SYMBOLS",
            Self::Grep => "LIVE GREP",
        }
    }
}

/// One row of the finder's result list.
#[derive(Clone, Debug)]
pub struct Hit {
    pub label: String,
    pub meta: String,
    pub icon: String,
    /// Which file it is in, as an index into `files`.
    pub file: usize,
    /// Which row of that file to land on, when the hit knows.
    pub row: Option<usize>,
}

pub struct App {
    pub repo: String,
    pub service: Option<Box<dyn Worker<Request, Response>>>,
    /// One live refresh may be in flight; another event is remembered rather
    /// than racing its older answer.
    refreshing: bool,
    refresh_again: bool,

    // --- what is being reviewed ---
    pub scope: Scope,
    pub scopes: Vec<Scope>,
    /// The recent commits, fetched when the history picker opens.
    pub log: Vec<crate::model::LogEntry>,
    pub log_state: Load,
    pub files: Vec<ChangedFile>,
    pub files_state: Load,
    pub file_idx: usize,
    /// The file tree's folds, and whether its cursor is on a folder.
    pub tree_folds: crate::shared::tree::Folds,
    pub tree_scroll: usize,
    /// The selection the tree last drew. The renderer snaps the tree's scroll
    /// to the selection only when this has changed — that is what lets the
    /// wheel read the whole list without every frame dragging it back.
    pub tree_seen: usize,

    // --- the diff ---
    /// Rows keyed by path, so stepping between files does not re-fetch.
    pub rows: HashMap<String, Vec<Row>>,
    pub spans: HashMap<String, Vec<Vec<crate::shared::syntax::Span>>>,
    /// Before/after image previews for binary image files, keyed by path.
    pub images: HashMap<String, crate::image::ImageDiff>,
    /// Every file's rows, for a search that has to read the files nobody has
    /// opened, and the scope and options they were asked under. Kept apart
    /// from `rows`: those are the files on show, coloured; these are only
    /// read, and come in one answer for the whole scope.
    pub corpus: HashMap<String, Vec<Row>>,
    pub corpus_state: Load,
    pub corpus_for: Option<(Scope, crate::model::DiffOpts)>,
    /// A search waiting on the corpus, by direction, to run when it lands.
    pub search_pending: Option<i64>,
    /// The row a jump into a file not yet fetched is going to, applied when
    /// its rows arrive — before then there is nothing to put the cursor on.
    pub row_pending: Option<usize>,
    /// The changed words of each edited row, per path, worked out when its
    /// rows arrive rather than on every frame.
    pub words: HashMap<String, Vec<Option<std::ops::Range<usize>>>>,
    pub rows_state: HashMap<String, Load>,
    pub cursor: usize,
    pub diff_scroll: usize,
    /// Where a visual-line selection started, if one is open.
    pub anchor: Option<usize>,
    /// Lines of context either side, as `git diff -U<n>`.
    pub context: u32,
    /// Whether changes of whitespace alone are left out (`␣w`).
    pub ignore_ws: bool,
    /// The theme on when the picker opened, which `esc` puts back.
    pub theme_before: crate::tui::theme::Theme,
    /// How far down the help is scrolled, in its rows.
    pub help_scroll: usize,
    pub blame_on: bool,
    pub blame: HashMap<String, Vec<String>>,
    pub blame_state: HashMap<String, Load>,

    // --- the queue ---
    pub comments: Vec<Comment>,
    pub queue_sel: usize,
    /// First card the queue pane shows; the renderer keeps `queue_sel` inside
    /// the window, the way every other list here scrolls.
    pub queue_scroll: usize,
    pub replies: Vec<String>,
    pub agents: Vec<Agent>,
    pub agents_state: Load,
    pub agent_idx: usize,
    /// Set when the queue is bound for an agent that is not running yet: the
    /// kind to start. `None` means send to `agent_idx`, one already up.
    pub new_kind: Option<String>,
    /// Side by side rather than one column: old on the left, new on the
    /// right. `␣v` switches.
    pub split: bool,
    /// Whether the last drawn frame actually used split layout (false when a
    /// narrow terminal fell back to unified), so motions stay in sync.
    pub split_active: Option<bool>,
    /// Logical diff row for each drawn visual line when soft-wrap is active,
    /// so wheel and touch scrolling move in visual lines without fighting
    /// `scroll_into_view`.
    pub wrapped_lines: Vec<usize>,
    /// The comment being drafted is about the file, not about any line in
    /// it. Set when a note is started with the tree in focus.
    pub about_file: bool,
    /// Whether the file tree is on screen. Open to begin with: which files
    /// changed is the first question a review asks.
    pub tree_shown: bool,
    /// Tracks whether a narrow terminal already opened on the file tree once,
    /// so closing it to read a diff does not snap focus back to the tree.
    pub tree_opened_narrow: bool,
    /// Whether the review queue is on screen. Closed to begin with: it is
    /// empty until there is something to put in it, and until then it is a
    /// third of the width spent on nothing. The floating tab keeps the count
    /// visible while it is away.
    pub queue_shown: bool,
    /// Columns the code is scrolled right by. The gutters do not move with
    /// it: a line number that scrolled away would leave the pane unreadable
    /// exactly when you are furthest from the start of the line.
    pub hscroll: usize,

    // --- interface ---
    pub pane: Pane,
    pub modal: Option<Modal>,
    pub finder_tab: FinderTab,
    pub query: String,
    pub sel: usize,
    pub draft: String,
    pub toast: String,
    pub toast_ttl: u8,
    pub busy: bool,
    /// The agent kind name captured when `send_queue` started, so `on_sent`
    /// reports the right target even after spawning a new agent or switching.
    pub sending_to: Option<String>,
    pub blink: bool,
    pub anim: u64,
    pub should_quit: bool,
    pub wants_redraw: bool,
    /// What the keys mean. Read once at startup from `<config>/keys`, or
    /// the shipped map when there is no file.
    pub keys: crate::keys::Map,
    /// A key that begins something longer and is waiting for the rest of it.
    pub pending: Pending,
    /// Digits typed before a motion. `5j` is five lines, not a five and a j.
    pub count: Option<usize>,
    /// What `/` last looked for, which is what `n` and `N` repeat.
    pub last_search: String,
    /// How many rows of diff were on screen at the last draw. `H`, `M`, `L`
    /// and the `z` commands are about the window, so they have to know how
    /// big it is, and only the render does.
    pub view_height: usize,
    /// How many columns of code the diff shows a line in, which only the
    /// render knows; `$` and the right-hand stop of `l` are worked out from it.
    pub code_cols: usize,
    /// Where the last frame put things. Rebuilt every frame and consulted
    /// newest-first, which is what makes a modal shadow the panes under it
    /// without anything having to say so.
    pub hits: Vec<crate::hit::Region>,
    /// The last click, kept just long enough to recognise the second half of
    /// a double click.
    pub last_click: Option<(ratatui::layout::Position, std::time::Instant)>,
}

impl App {
    /// The worker is handed in rather than made here.
    ///
    /// The state layer knowing *how* to start a thread is the state layer
    /// building its own infrastructure: the binary is the only part that
    /// should decide there is one. It also stops the tests setting
    /// `service = None` afterwards as a way of undoing a thread they never
    /// wanted — they pass `None` and mean it.
    pub fn new(
        repo: String,
        scope: Scope,
        scopes: Vec<Scope>,
        service: Option<Box<dyn Worker<Request, Response>>>,
    ) -> Self {
        Self {
            repo,
            service,
            refreshing: false,
            refresh_again: false,
            scope,
            scopes,
            log: Vec::new(),
            log_state: Load::Idle,
            files: Vec::new(),
            files_state: Load::Idle,
            file_idx: 0,
            tree_folds: crate::shared::tree::Folds::default(),
            tree_scroll: 0,
            tree_seen: 0,
            rows: HashMap::new(),
            spans: HashMap::new(),
            images: HashMap::new(),
            words: HashMap::new(),
            corpus: HashMap::new(),
            corpus_state: Load::Idle,
            corpus_for: None,
            search_pending: None,
            row_pending: None,
            rows_state: HashMap::new(),
            cursor: 0,
            diff_scroll: 0,
            anchor: None,
            context: 3,
            ignore_ws: false,
            theme_before: crate::tui::theme::current(),
            help_scroll: 0,
            blame_on: false,
            blame: HashMap::new(),
            blame_state: HashMap::new(),
            comments: Vec::new(),
            queue_sel: 0,
            queue_scroll: 0,
            replies: Vec::new(),
            agents: Vec::new(),
            agents_state: Load::Idle,
            agent_idx: 0,
            new_kind: None,
            split: false,
            split_active: None,
            wrapped_lines: Vec::new(),
            about_file: false,
            tree_shown: true,
            tree_opened_narrow: false,
            queue_shown: false,
            hscroll: 0,
            pane: Pane::Diff,
            modal: None,
            finder_tab: FinderTab::Files,
            query: String::new(),
            sel: 0,
            draft: String::new(),
            toast: "ready".into(),
            toast_ttl: 0,
            busy: false,
            sending_to: None,
            blink: true,
            anim: 0,
            should_quit: false,
            wants_redraw: false,
            keys: crate::keys::load(),
            pending: Pending::None,
            count: None,
            last_search: String::new(),
            view_height: 20,
            code_cols: 0,
            hits: Vec::new(),
            last_click: None,
        }
    }

    // --- what it is looking at ---

    pub fn file(&self) -> Option<&ChangedFile> {
        self.files
            .get(self.file_idx.min(self.files.len().saturating_sub(1)))
    }

    /// Whether the corpus is the whole scope's under the current rule.
    pub fn corpus_ready(&self) -> bool {
        self.corpus_state == Load::Ready
            && self.corpus_for.as_ref() == Some(&(self.scope.clone(), self.opts()))
    }

    /// Asks for the corpus unless it is here or on its way.
    pub fn ensure_corpus(&mut self) {
        if self.corpus_ready() || self.corpus_state == Load::Loading {
            return;
        }
        self.corpus_state = Load::Loading;
        if !self.ask(Request::Corpus {
            repo: self.repo.clone(),
            scope: self.scope.clone(),
            opts: self.opts(),
        }) {
            self.corpus_state = Self::gone();
        }
    }

    /// Lets the corpus go: what it was read from has changed.
    pub fn forget_corpus(&mut self) {
        self.corpus.clear();
        self.corpus_state = Load::Idle;
        self.corpus_for = None;
    }

    /// How the open diff is asked for, as one value an answer is checked by.
    pub fn opts(&self) -> crate::model::DiffOpts {
        crate::model::DiffOpts {
            context: self.context,
            ignore_ws: self.ignore_ws,
        }
    }

    pub fn path(&self) -> &str {
        self.file().map_or("", |f| f.path.as_str())
    }

    pub fn diff_rows(&self) -> &[Row] {
        self.rows
            .get(self.path())
            .map_or(&[], std::vec::Vec::as_slice)
    }

    pub fn diff_state(&self) -> Load {
        self.rows_state
            .get(self.path())
            .cloned()
            .unwrap_or(Load::Idle)
    }

    pub fn row(&self) -> Option<&Row> {
        self.diff_rows().get(self.cursor)
    }

    /// The rows the selection covers: the cursor alone, or the visual range.
    pub fn span(&self) -> (usize, usize) {
        let a = self.anchor.unwrap_or(self.cursor);
        (a.min(self.cursor), a.max(self.cursor))
    }

    pub fn visual(&self) -> bool {
        self.anchor.is_some()
    }

    /// Every anchor the selection covers, skipping what cannot hold one.
    pub fn selected_anchors(&self) -> Vec<Anchor> {
        let (lo, hi) = self.span();
        let path = self.path().to_string();
        self.diff_rows()
            .iter()
            .skip(lo)
            .take(hi.saturating_sub(lo) + 1)
            .filter_map(|r| r.anchor(&path))
            .collect()
    }

    /// Whether a row is the *first* line of a comment, which is where the
    /// badge goes: repeating it down a twelve-line note would be noise.
    pub fn comment_head_at(&self, row: &Row) -> usize {
        let path = self.path();
        let Some(a) = row.anchor(path) else { return 0 };
        self.comments
            .iter()
            .filter(|c| c.anchors.first() == Some(&a))
            .count()
    }

    /// What the agent picker offers: the agents that are up, then one entry
    /// per kind that could be started for this repository.
    ///
    /// Both in one list because the reader is answering one question — who
    /// gets this — and splitting it into two would make them ask it twice.
    pub fn agent_choices(&self) -> Vec<(String, bool)> {
        let mut out: Vec<(String, bool)> = self
            .agents
            .iter()
            .map(|a| (a.kind.clone(), false))
            .collect();
        out.extend(
            crate::shared::config::agent_kinds()
                .into_iter()
                .map(|k| (k, true)),
        );
        out
    }

    /// The widest line in the file being shown, in columns.
    ///
    /// The cap on how far right the code can scroll: past this there is
    /// nothing to see, and a pane of blank columns reads as a broken program
    /// rather than as the end of the text.
    /// The furthest the code can be scrolled right: far enough that the end
    /// of the longest line sits at the pane's right edge, and no further — past
    /// it is only blank columns, and scrolling to the line's own width used to
    /// leave every column blank.
    pub fn max_hscroll(&self) -> usize {
        self.longest_line().saturating_sub(self.code_cols.max(1))
    }

    pub fn longest_line(&self) -> usize {
        use unicode_width::UnicodeWidthStr;
        self.diff_rows()
            .iter()
            .map(|r| r.text.width())
            .max()
            .unwrap_or(0)
    }

    pub fn agent(&self) -> Option<&Agent> {
        self.agents.get(self.agent_idx)
    }

    /// Why this agent cannot be sent to, if it cannot.
    ///
    /// Returned rather than filtered, so the row stays in the picker: "claude
    /// is busy" is a more useful answer than a list that quietly leaves it
    /// out and leaves you wondering where it went.
    pub fn refusal(&self, a: &Agent) -> Option<String> {
        if a.focused {
            // The one running this. Handing a review to yourself does
            // nothing, and it is a surprisingly easy mistake to make when
            // diffline was started from inside it.
            return Some("this window — it is the one showing you the diff".into());
        }
        if !crate::shared::mux::current().is_free(a) {
            return Some(format!(
                "{} — interrupting would lose its context",
                a.status
            ));
        }
        None
    }

    /// The first agent worth sending to, if there is one.
    ///
    /// Preferring one in this repository: an agent working somewhere else has
    /// none of the files the review is about.
    pub fn first_usable_agent(&self) -> Option<usize> {
        let repo = std::path::Path::new(&self.repo);
        let here = |a: &Agent| {
            if a.cwd.is_empty() {
                return false;
            }
            let cwd = std::path::Path::new(&a.cwd);
            repo.starts_with(cwd) || cwd.starts_with(repo)
        };
        let free: Vec<usize> = (0..self.agents.len())
            .filter(|i| self.refusal(&self.agents[*i]).is_none())
            .collect();
        free.iter()
            .copied()
            .find(|i| here(&self.agents[*i]))
            .or_else(|| free.first().copied())
    }

    pub fn blame_lines(&self) -> Option<&Vec<String>> {
        self.blame.get(self.path())
    }

    /// Before/after image preview for the open file, when it is a binary image.
    pub fn diff_image(&self) -> Option<&crate::image::ImageDiff> {
        self.images.get(self.path())
    }

    // --- talking to the worker ---

    /// Hands a request to the worker. `false` means it never got there.
    fn ask(&self, req: Request) -> bool {
        self.service.as_ref().is_some_and(|w| w.send(req))
    }

    /// What a state becomes when the worker cannot be reached.
    ///
    /// A thread that has died would otherwise leave every pane marked
    /// `Loading`, animating a skeleton over data that is never coming — a
    /// loader that cannot finish is worse than an error, because it looks
    /// like progress.
    fn gone() -> Load {
        // A refusal, not a spawn failure. Nothing was launched and failed —
        // the thread that was there is not there any more, and dressing that
        // up as an `io::Error` reads as a lie the moment anybody prints the
        // cause chain.
        Load::Failed(Arc::new(Failure::Refused(
            "the worker thread is gone — restart diffline".into(),
        )))
    }

    /// The next answer from the worker, if one has arrived.
    ///
    /// Takes `&mut self` because finding out the worker is gone is itself a
    /// state change: everything still waiting will wait for ever otherwise,
    /// which on screen is a skeleton animating over data that is not coming.
    pub fn poll(&mut self) -> Option<Response> {
        match self.service.as_ref().map(|w| w.poll()) {
            Some(Ok(r)) => r,
            Some(Err(_)) => {
                self.worker_died();
                None
            }
            None => None,
        }
    }

    /// Fails everything that was waiting, once, when the worker goes.
    fn worker_died(&mut self) {
        if self.service.is_none() {
            return;
        }
        // Dropped so this runs once rather than on every frame from here on.
        self.service = None;
        self.busy = false;
        self.sending_to = None;
        self.refreshing = false;
        self.refresh_again = false;
        self.search_pending = None;
        let gone = || Self::gone();
        if self.files_state.is_loading() {
            self.files_state = gone();
        }
        if self.agents_state.is_loading() {
            self.agents_state = gone();
        }
        if self.log_state.is_loading() {
            self.log_state = gone();
        }
        if self.corpus_state.is_loading() {
            self.corpus_state = gone();
        }
        for st in self.rows_state.values_mut() {
            if st.is_loading() {
                *st = gone();
            }
        }
        for st in self.blame_state.values_mut() {
            if st.is_loading() {
                *st = gone();
            }
        }
        for c in &mut self.comments {
            if c.state == crate::model::State::Sending {
                c.state = crate::model::State::Queued;
            }
        }
        self.flash("the worker thread is gone — restart diffline");
    }

    /// Is anything requested and unanswered? The loop waits less if so.
    pub fn waiting(&self) -> bool {
        self.busy
            || self.refreshing
            || self.files_state.is_loading()
            || self.agents_state.is_loading()
            || self.log_state.is_loading()
            || self.corpus_state.is_loading()
            || self.rows_state.values().any(Load::is_loading)
            || self.blame_state.values().any(Load::is_loading)
    }

    /// Re-reads the working tree without discarding the frame being viewed.
    ///
    /// A second filesystem event while Git is running becomes one follow-up
    /// request, so an older answer can never land after a newer one.
    pub fn refresh_live(&mut self) {
        if self.scope != Scope::WorkingTree {
            return;
        }
        if self.refreshing {
            self.refresh_again = true;
            return;
        }

        self.refreshing = true;
        if !self.ask(Request::Refresh {
            repo: self.repo.clone(),
            scope: self.scope.clone(),
            path: self.path().to_string(),
            opts: self.opts(),
        }) {
            self.refreshing = false;
        }
    }

    /// Requests whatever the current view still needs. Idempotent: each piece
    /// is marked `Loading` before being asked for.
    pub fn ensure(&mut self) {
        if self.files_state == Load::Idle {
            self.files_state = Load::Loading;
            if !self.ask(Request::Files {
                repo: self.repo.clone(),
                scope: self.scope.clone(),
            }) {
                self.files_state = Self::gone();
            }
            return;
        }

        let path = self.path().to_string();
        if path.is_empty() {
            return;
        }
        if self.rows_state.get(&path).unwrap_or(&Load::Idle) == &Load::Idle {
            self.rows_state.insert(path.clone(), Load::Loading);
            let sent = self.ask(Request::Diff {
                repo: self.repo.clone(),
                scope: self.scope.clone(),
                path: path.clone(),
                opts: self.opts(),
            });
            if !sent {
                self.rows_state.insert(path, Self::gone());
            }
            return;
        }

        // Blame is only fetched once it is being shown: it is a second walk
        // over the file's whole history, and most reading never wants it.
        if self.blame_on && self.blame_state.get(&path).unwrap_or(&Load::Idle) == &Load::Idle {
            self.blame_state.insert(path.clone(), Load::Loading);
            if !self.ask(Request::Blame {
                repo: self.repo.clone(),
                scope: self.scope.clone(),
                path: path.clone(),
            }) {
                self.blame_state.insert(path, Self::gone());
            }
        }

        // The agent list is wanted by the picker and by the footer that names
        // the target, so it is asked for once at the start.
        if self.agents_state == Load::Idle {
            self.agents_state = Load::Loading;
            if !self.ask(Request::Agents) {
                self.agents_state = Self::gone();
            }
        }

        // The history is asked for only while its picker is up, and afresh on
        // each opening: a commit made while diffline was running belongs in
        // the list, and two hundred subjects are not worth fetching for a
        // session that never asks.
        if self.modal == Some(Modal::History) && self.log_state == Load::Idle {
            self.log_state = Load::Loading;
            if !self.ask(Request::Log {
                repo: self.repo.clone(),
            }) {
                self.log_state = Self::gone();
            }
        }
    }

    pub fn apply(&mut self, res: Response) {
        match res {
            Response::Files { scope, result } => {
                // A scope that has since changed has an answer nobody wants.
                if scope != self.scope {
                    return;
                }
                match result {
                    Ok(files) => {
                        self.files = files;
                        self.files_state = Load::Ready;
                        // a new scope is a new tree, open, on its first file
                        self.tree_folds.clear();
                        self.forget_corpus();
                        self.file_idx = self.first_file();
                        self.cursor = 0;
                    }
                    Err(e) => {
                        self.flash(e.brief());
                        self.files_state = Load::Failed(Arc::new(Failure::Ran(e)));
                    }
                }
            }

            Response::Diff {
                scope,
                path,
                opts,
                result,
                image,
            } => {
                // A scope that has since changed has an answer nobody wants.
                if scope != self.scope {
                    return;
                }
                // The context may have moved on while this was in flight.
                if opts != self.opts() {
                    self.rows_state.insert(path, Load::Idle);
                    return;
                }
                match result {
                    Ok((rows, spans)) => {
                        if path == self.path() {
                            let want = self.row_pending.take().unwrap_or(self.cursor);
                            self.cursor = first_code(&rows, want);
                        }
                        self.words
                            .insert(path.clone(), crate::model::changed_words(&rows));
                        self.rows.insert(path.clone(), rows);
                        self.spans.insert(path.clone(), spans);
                        match image {
                            Some(img) => {
                                self.images.insert(path.clone(), img);
                            }
                            None => {
                                self.images.remove(&path);
                            }
                        }
                        self.rows_state.insert(path, Load::Ready);
                    }
                    Err(e) => {
                        self.rows_state
                            .insert(path, Load::Failed(Arc::new(Failure::Ran(e))));
                    }
                }
            }

            Response::Refresh {
                scope,
                path,
                opts,
                files,
                diff,
                image,
            } => {
                self.refreshing = false;

                if scope == self.scope {
                    match files {
                        Ok(files) => {
                            let selected = self.path().to_string();
                            let previous = self.file_idx;
                            let changed = self.files != files;
                            if changed {
                                // an edit on disk: what was read for a search is
                                // no longer what the files say
                                self.forget_corpus();
                                self.files = files;
                                self.file_idx = self
                                    .files
                                    .iter()
                                    .position(|file| file.path == selected)
                                    .unwrap_or_else(|| {
                                        previous.min(self.files.len().saturating_sub(1))
                                    });
                                if self.path() != selected {
                                    self.cursor = 0;
                                    self.anchor = None;
                                }
                            }

                            // Any path not on screen is cheap to fetch when it is
                            // next selected. Keeping those cached after an event
                            // is how an edit to the second file stayed invisible.
                            let current = self.path().to_string();
                            self.rows.retain(|cached, _| cached == &current);
                            self.spans.retain(|cached, _| cached == &current);
                            self.images.retain(|cached, _| cached == &current);
                            self.words.retain(|cached, _| cached == &current);
                            self.rows_state.retain(|cached, _| cached == &current);
                            self.blame.retain(|cached, _| cached == &current);
                            self.blame_state.retain(|cached, _| cached == &current);
                        }
                        Err(error) => self.flash(error.brief()),
                    }

                    if opts == self.opts()
                        && path == self.path()
                        && let Some(result) = diff
                    {
                        match result {
                            Ok((rows, spans)) => {
                                let image_changed = self.images.get(&path) != image.as_ref();
                                let changed = self.rows.get(&path) != Some(&rows) || image_changed;
                                if changed {
                                    self.forget_corpus();
                                    self.cursor = first_code(&rows, self.cursor);
                                    self.anchor = self.anchor.and_then(|a| {
                                        (!rows.is_empty()).then(|| a.min(rows.len() - 1))
                                    });
                                    self.words
                                        .insert(path.clone(), crate::model::changed_words(&rows));
                                    self.rows.insert(path.clone(), rows);
                                    self.spans.insert(path.clone(), spans);
                                    match image {
                                        Some(img) => {
                                            self.images.insert(path.clone(), img);
                                        }
                                        None => {
                                            self.images.remove(&path);
                                        }
                                    }
                                    self.rows_state.insert(path.clone(), Load::Ready);
                                    self.blame.remove(&path);
                                    self.blame_state.remove(&path);
                                    if self.comments.iter().any(|comment| comment.path() == path) {
                                        self.flash(
                                            "file changed — queued comments kept at their original lines",
                                        );
                                    }
                                }
                            }
                            Err(error) => self.flash(error.brief()),
                        }
                    }
                }

                if std::mem::take(&mut self.refresh_again) {
                    self.refresh_live();
                }
            }

            Response::Corpus {
                scope,
                opts,
                result,
            } => {
                // an answer for a scope or a rule that has since changed is
                // a corpus of a different diff
                if scope != self.scope || opts != self.opts() {
                    self.corpus_state = Load::Idle;
                    return;
                }
                match result {
                    Ok(files) => {
                        self.corpus = files.into_iter().collect();
                        self.corpus_state = Load::Ready;
                        self.corpus_for = Some((scope, opts));
                        if let Some(d) = self.search_pending.take() {
                            self.search(d);
                        }
                    }
                    Err(e) => {
                        self.search_pending = None;
                        self.flash(e.brief());
                        self.corpus_state = Load::Failed(Arc::new(Failure::Ran(e)));
                    }
                }
            }

            Response::Blame {
                scope,
                path,
                result,
            } => {
                if scope != self.scope {
                    return;
                }
                match result {
                    Ok(lines) => {
                        self.blame.insert(path.clone(), lines);
                        self.blame_state.insert(path, Load::Ready);
                    }
                    Err(e) => {
                        self.blame_state
                            .insert(path, Load::Failed(Arc::new(Failure::Ran(e))));
                    }
                }
            }

            Response::Log(result) => match result {
                Ok(entries) => {
                    self.log = entries;
                    self.log_state = Load::Ready;
                    // Land on the commit already under review, when it is one:
                    // the picker opens as "where am I", not only "where next".
                    // Only while the picker is still up with nothing typed —
                    // an answer landing late must not move someone else's
                    // selection, and a filtered list is in its own order.
                    if self.modal == Some(Modal::History)
                        && self.query.is_empty()
                        && let Scope::Commit { sha } = &self.scope
                        && let Some(i) = self.log.iter().position(|c| c.sha == *sha)
                    {
                        self.sel = i;
                    }
                }
                Err(e) => {
                    self.log_state = Load::Failed(Arc::new(Failure::Ran(e)));
                }
            },

            Response::Agents(result) => match result {
                Ok(agents) => {
                    self.agents = agents;
                    self.agents_state = Load::Ready;
                    self.agent_idx = self.agent_idx.min(self.agents.len().saturating_sub(1));
                    if self.modal == Some(Modal::Agents) {
                        self.sel = self.sel.min(self.agent_choices().len().saturating_sub(1));
                    }
                }
                Err(e) => {
                    self.agents_state = Load::Failed(Arc::new(Failure::Ran(e)));
                }
            },

            Response::Wrote(result) => match result {
                Ok(said) => self.flash(said),
                Err(e) => self.flash(format!("could not write it: {e}")),
            },

            Response::Sent(result) => {
                self.busy = false;
                match result {
                    Ok(()) => self.on_sent(),
                    Err(e) => {
                        self.sending_to = None;
                        // The queue is put back: a note that did not arrive is
                        // still a note you meant to make.
                        for c in &mut self.comments {
                            if c.state == State::Sending {
                                c.state = State::Queued;
                            }
                        }
                        self.flash(format!("✗ {}", e.brief()));
                    }
                }
            }
        }
    }

    /// What the queue becomes once an agent has it.
    fn on_sent(&mut self) {
        let mut n = 0usize;
        let mut files: Vec<&str> = self
            .comments
            .iter()
            .filter(|c| c.state == State::Sending)
            .map(|c| {
                n += 1;
                c.path()
            })
            .collect();
        files.sort_unstable();
        files.dedup();
        let file_count = files.len();
        let who = self
            .sending_to
            .take()
            .or_else(|| self.agent().map(|a| a.kind.clone()))
            .unwrap_or_else(|| "the agent".into());
        // Only the comments that were actually in flight leave the queue;
        // anything added while the send was running stays queued.
        self.comments.retain(|c| c.state != State::Sending);
        self.queue_sel = self.queue_sel.min(self.comments.len().saturating_sub(1));
        self.replies.push(format!(
            "{who} · accepted {n} note{}\nReading them across {file_count} file{}.",
            plural(n),
            plural(file_count)
        ));
        self.flash(format!("→ {n} sent to {who}"));
    }

    pub fn flash(&mut self, text: impl Into<String>) {
        self.toast = text.into();
        self.toast_ttl = 3;
    }

    /// One beat of the clock: the toast fades on it.
    pub fn tick(&mut self) {
        if self.toast_ttl > 0 {
            self.toast_ttl -= 1;
            if self.toast_ttl == 0 {
                self.toast = "ready".into();
            }
        }
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The first row at or after `from` that a cursor can sit on.
///
/// A hunk header is a coordinate rather than a line, so the cursor steps over
/// it — landing there would offer to comment on `@@ -14,7 +14,9 @@`.
pub fn first_code(rows: &[Row], from: usize) -> usize {
    if rows.is_empty() {
        return 0;
    }
    let mut i = from.min(rows.len() - 1);
    while i < rows.len() && !rows[i].kind.is_code() {
        i += 1;
    }
    i.min(rows.len() - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Kind;

    fn rows() -> Vec<Row> {
        vec![
            Row {
                kind: Kind::Header,
                old: None,
                new: None,
                text: "@@ -1,3 +1,4 @@".into(),
            },
            Row {
                kind: Kind::Context,
                old: Some(1),
                new: Some(1),
                text: "one".into(),
            },
            Row {
                kind: Kind::Deleted,
                old: Some(2),
                new: None,
                text: "two".into(),
            },
            Row {
                kind: Kind::Added,
                old: None,
                new: Some(2),
                text: "TWO".into(),
            },
            Row {
                kind: Kind::Added,
                old: None,
                new: Some(3),
                text: "extra".into(),
            },
        ]
    }

    /// An app with a file and its rows already in place, and no worker: these
    /// are about the state machine, not about git.
    fn app() -> App {
        let mut a = App::new(
            "/tmp/x".into(),
            Scope::WorkingTree,
            vec![Scope::WorkingTree],
            None,
        );
        a.files = vec![ChangedFile {
            path: "src/a.rs".into(),
            status: crate::model::Status::Modified,
            add: 2,
            del: 1,
        }];
        a.files_state = Load::Ready;
        a.rows.insert("src/a.rs".into(), rows());
        a.rows_state.insert("src/a.rs".into(), Load::Ready);
        a.cursor = 1;
        a
    }

    #[test]
    fn the_cursor_steps_over_a_hunk_header() {
        // there is nothing to say about `@@ -1,3 +1,4 @@`
        assert_eq!(first_code(&rows(), 0), 1);
    }

    #[test]
    fn first_code_of_nothing_is_zero_rather_than_a_panic() {
        assert_eq!(first_code(&[], 5), 0);
    }

    #[test]
    fn first_code_past_the_end_lands_on_the_last_row() {
        assert_eq!(first_code(&rows(), 99), rows().len() - 1);
    }

    #[test]
    fn without_a_visual_selection_the_span_is_the_cursor() {
        let a = app();
        assert_eq!(a.span(), (1, 1));
        assert!(!a.visual());
    }

    #[test]
    fn a_visual_selection_covers_both_ends_whichever_way_it_was_made() {
        let mut a = app();
        a.anchor = Some(4);
        a.cursor = 2;
        assert_eq!(a.span(), (2, 4), "selected upwards");
        a.anchor = Some(2);
        a.cursor = 4;
        assert_eq!(a.span(), (2, 4), "and downwards");
    }

    #[test]
    fn a_selection_yields_one_anchor_per_code_line() {
        let mut a = app();
        a.anchor = Some(1);
        a.cursor = 4;
        let anchors = a.selected_anchors();
        assert_eq!(anchors.len(), 4);
        assert_eq!(anchors[0].to_string(), "src/a.rs:n1");
        assert_eq!(anchors[1].to_string(), "src/a.rs:o2", "the deleted line");
        assert_eq!(anchors[3].to_string(), "src/a.rs:n3");
    }

    #[test]
    fn a_selection_that_includes_a_header_skips_it() {
        let mut a = app();
        a.anchor = Some(0); // the @@ line
        a.cursor = 1;
        assert_eq!(a.selected_anchors().len(), 1);
    }

    #[test]
    fn a_badge_sits_on_the_first_line_of_a_comment_only() {
        let mut a = app();
        a.anchor = Some(1);
        a.cursor = 3;
        let anchors = a.selected_anchors();
        a.comments.push(Comment {
            anchors,
            file: "src/a.rs".into(),
            snippet: "one".into(),
            body: "look at this".into(),
            state: State::Queued,
        });

        let rows = a.diff_rows().to_vec();
        assert_eq!(a.comment_head_at(&rows[1]), 1, "the first line carries it");
        assert_eq!(a.comment_head_at(&rows[2]), 0, "the rest do not");
    }

    #[test]
    fn an_answer_for_a_scope_that_has_moved_on_is_dropped() {
        let mut a = app();
        a.scope = Scope::Branch {
            base: "main".into(),
        };
        a.apply(Response::Files {
            scope: Scope::WorkingTree,
            result: Ok(vec![]),
        });
        assert_eq!(a.files.len(), 1, "the stale answer did not land");
    }

    #[test]
    fn an_answer_at_the_wrong_context_is_asked_for_again() {
        let mut a = app();
        a.context = 9;
        a.apply(Response::Diff {
            scope: a.scope.clone(),
            path: "src/a.rs".into(),
            opts: crate::model::DiffOpts {
                context: 3,
                ignore_ws: false,
            },
            result: Ok((Vec::new(), Vec::new())),
            image: None,
        });
        assert_eq!(
            a.rows_state.get("src/a.rs"),
            Some(&Load::Idle),
            "so `ensure` fetches the width that is now wanted"
        );
        assert_eq!(a.diff_rows().len(), 5, "and the old rows still stand");
    }

    #[test]
    fn an_answer_from_before_the_whitespace_rule_changed_is_asked_for_again() {
        let mut a = app();
        a.ignore_ws = true;
        a.apply(Response::Diff {
            scope: a.scope.clone(),
            path: "src/a.rs".into(),
            opts: crate::model::DiffOpts {
                context: 3,
                ignore_ws: false,
            },
            result: Ok((Vec::new(), Vec::new())),
            image: None,
        });
        assert_eq!(a.rows_state.get("src/a.rs"), Some(&Load::Idle));
    }

    #[test]
    fn a_live_refresh_keeps_the_selected_file_and_cursor() {
        use crate::shared::worker::Immediate;

        let mut a = app();
        a.files.push(ChangedFile {
            path: "src/b.rs".into(),
            status: crate::model::Status::Modified,
            add: 1,
            del: 0,
        });
        a.file_idx = 1;
        a.cursor = 3;
        a.rows.insert("src/b.rs".into(), rows());
        a.rows_state.insert("src/b.rs".into(), Load::Ready);
        let refreshed = vec![Row {
            kind: Kind::Added,
            old: None,
            new: Some(1),
            text: "changed while diffline was open".into(),
        }];
        a.service = Some(Box::new(Immediate::new(move |req| match req {
            Request::Refresh {
                scope, path, opts, ..
            } => Response::Refresh {
                scope,
                path,
                opts,
                files: Ok(vec![
                    ChangedFile {
                        path: "src/new.rs".into(),
                        status: crate::model::Status::Added,
                        add: 1,
                        del: 0,
                    },
                    ChangedFile {
                        path: "src/b.rs".into(),
                        status: crate::model::Status::Modified,
                        add: 1,
                        del: 0,
                    },
                ]),
                diff: Some(Ok((refreshed.clone(), vec![Vec::new()]))),
                image: None,
            },
            _ => Response::Sent(Ok(())),
        })));

        a.refresh_live();
        while let Some(response) = a.poll() {
            a.apply(response);
        }

        assert_eq!(a.path(), "src/b.rs", "selection follows its path");
        assert_eq!(a.cursor, 0, "the shorter answer clamps the old cursor");
        assert_eq!(a.diff_rows()[0].text, "changed while diffline was open");
    }

    #[test]
    fn changes_during_a_live_refresh_are_read_once_more() {
        use std::cell::Cell;
        use std::rc::Rc;

        use crate::shared::worker::Immediate;

        let requests = Rc::new(Cell::new(0));
        let seen = Rc::clone(&requests);
        let mut a = app();
        a.service = Some(Box::new(Immediate::new(move |req| match req {
            Request::Refresh {
                scope, path, opts, ..
            } => {
                seen.set(seen.get() + 1);
                Response::Refresh {
                    scope,
                    path,
                    opts,
                    files: Ok(Vec::new()),
                    diff: Some(Ok((Vec::new(), Vec::new()))),
                    image: None,
                }
            }
            _ => Response::Sent(Ok(())),
        })));

        a.refresh_live();
        a.refresh_live();
        while let Some(response) = a.poll() {
            a.apply(response);
        }

        assert_eq!(requests.get(), 2, "the event in flight was not lost");
        assert!(!a.refreshing);
    }

    #[test]
    fn a_failure_keeps_the_error_rather_than_a_sentence_about_it() {
        // `Load::Failed(String)` threw away the type the whole program is
        // built on: `is_transient` could not be asked from here and `source`
        // was never walked anywhere.
        let mut a = app();
        a.apply(Response::Files {
            scope: Scope::WorkingTree,
            result: Err(crate::shared::error::Error::Command {
                args: "git diff".into(),
                status: Some(1),
                stderr: "connection reset".into(),
            }),
        });
        assert!(a.files_state.failure().is_some(), "the error is kept whole");
        assert!(
            a.files_state.is_transient(),
            "a connection error is worth retrying, and now that is askable"
        );

        a.apply(Response::Files {
            scope: Scope::WorkingTree,
            result: Err(crate::shared::error::Error::Spawn {
                program: "git",
                install: None,
                source: std::io::Error::from(std::io::ErrorKind::NotFound),
            }),
        });
        assert!(
            !a.files_state.is_transient(),
            "a missing git is not, and offering a retry would be a lie"
        );
        assert_eq!(
            a.files_state.brief().as_deref(),
            Some("git not found — is it installed?")
        );
    }

    #[test]
    fn a_request_and_its_answer_can_be_walked_without_a_thread() {
        // What the trait bought: before it, the only way to exercise the
        // round trip was to start a real worker and hope it answered before
        // the assertion ran. Now the answer is decided here.
        use crate::shared::worker::Immediate;
        let mut a = app();
        a.files.clear();
        a.files_state = Load::Idle;
        a.service = Some(Box::new(Immediate::new(|req| match req {
            Request::Files { scope, .. } => Response::Files {
                scope,
                result: Ok(vec![ChangedFile {
                    path: "src/answered.rs".into(),
                    status: crate::model::Status::Added,
                    add: 1,
                    del: 0,
                }]),
            },
            _ => Response::Sent(Ok(())),
        })));

        a.ensure();
        assert!(a.files_state.is_loading(), "it asked");
        while let Some(res) = a.poll() {
            a.apply(res);
        }
        assert_eq!(a.files.len(), 1, "and the answer landed");
        assert_eq!(a.files[0].path, "src/answered.rs");
        assert!(!a.waiting());
    }

    #[test]
    fn a_worker_that_dies_mid_flight_does_not_leave_a_skeleton_turning() {
        // The send side already refused to leave a request in the air. The
        // receive side turned "the worker is gone" into "nothing yet", which
        // looks identical and lasts for ever.
        // A worker that is already gone, rather than a real thread started
        // and killed: the trait is what makes that sayable in one line.
        let mut a = app();
        a.service = Some(Box::new(crate::shared::worker::Dead));
        a.files_state = Load::Loading;
        a.rows_state.insert("src/a.rs".into(), Load::Loading);

        assert!(a.poll().is_none());
        assert!(!a.waiting(), "nothing may still be marked as on its way");
        assert!(a.files_state.failure().is_some());
        assert!(a.rows_state["src/a.rs"].failure().is_some());
    }

    #[test]
    fn a_send_that_failed_puts_the_queue_back() {
        let mut a = app();
        a.comments.push(Comment {
            file: "src/a.rs".into(),
            anchors: vec![Anchor {
                path: "src/a.rs".into(),
                side: crate::model::Side::New,
                line: 1,
            }],
            snippet: String::new(),
            body: "x".into(),
            state: State::Sending,
        });
        a.busy = true;
        a.apply(Response::Sent(Err(crate::shared::error::Error::Field {
            args: "agent prompt".into(),
            field: "pane",
        })));

        assert_eq!(
            a.comments.len(),
            1,
            "a note that did not arrive is not gone"
        );
        assert_eq!(a.comments[0].state, State::Queued);
        assert!(!a.busy);
    }

    #[test]
    fn a_send_that_worked_empties_the_queue_and_leaves_a_reply() {
        let mut a = app();
        a.agents = vec![Agent {
            kind: "claude".into(),
            status: crate::shared::mux::AgentStatus::Idle,
            cwd: "/tmp/x".into(),
            pane: "wA:p1".into(),
            title: String::new(),
            focused: false,
        }];
        a.comments.push(Comment {
            file: "src/a.rs".into(),
            anchors: vec![Anchor {
                path: "src/a.rs".into(),
                side: crate::model::Side::New,
                line: 1,
            }],
            snippet: String::new(),
            body: "x".into(),
            state: State::Sending,
        });
        a.apply(Response::Sent(Ok(())));

        assert!(a.comments.is_empty());
        assert_eq!(a.replies.len(), 1);
        assert!(a.replies[0].contains("claude"), "{}", a.replies[0]);
    }

    #[test]
    fn the_toast_goes_back_to_ready_on_its_own() {
        let mut a = app();
        a.flash("something happened");
        for _ in 0..3 {
            a.tick();
        }
        assert_eq!(a.toast, "ready");
    }

    #[test]
    fn a_stale_diff_response_from_another_scope_is_ignored() {
        let mut a = app();
        a.scope = Scope::Branch {
            base: "main".into(),
        };
        a.apply(Response::Diff {
            scope: Scope::WorkingTree,
            path: "src/a.rs".into(),
            opts: a.opts(),
            result: Ok((Vec::new(), Vec::new())),
            image: None,
        });
        assert_eq!(
            a.diff_rows().len(),
            5,
            "a diff response from the previous scope must not overwrite the active one"
        );
    }

    #[test]
    fn sending_keeps_comments_added_while_in_flight_and_uses_captured_target() {
        let mut a = app();
        a.sending_to = Some("codex".into());
        a.comments.push(Comment {
            file: "src/a.rs".into(),
            anchors: vec![Anchor {
                path: "src/a.rs".into(),
                side: crate::model::Side::New,
                line: 1,
            }],
            snippet: String::new(),
            body: "sent one".into(),
            state: State::Sending,
        });
        a.comments.push(Comment {
            file: "src/a.rs".into(),
            anchors: vec![Anchor {
                path: "src/a.rs".into(),
                side: crate::model::Side::New,
                line: 2,
            }],
            snippet: String::new(),
            body: "written while sending".into(),
            state: State::Queued,
        });
        a.apply(Response::Sent(Ok(())));
        assert_eq!(a.comments.len(), 1);
        assert_eq!(a.comments[0].body, "written while sending");
        assert!(a.replies[0].contains("codex"), "{}", a.replies[0]);
        assert!(a.replies[0].contains("1 note"), "{}", a.replies[0]);
    }

    #[test]
    fn worker_died_fails_log_and_corpus_states_and_stops_waiting() {
        let mut a = app();
        a.service = Some(Box::new(crate::service::Service::dead()));
        a.log_state = Load::Loading;
        a.corpus_state = Load::Loading;
        a.search_pending = Some(1);
        assert!(a.waiting());
        a.poll();
        assert!(!a.waiting());
        assert!(a.log_state.brief().is_some());
        assert!(a.corpus_state.brief().is_some());
        assert_eq!(a.search_pending, None);
    }

    #[test]
    fn first_usable_agent_uses_path_boundaries_and_ignores_empty_cwd() {
        let mut a = app();
        a.repo = "/work/app".into();
        a.agents = vec![
            Agent {
                kind: "empty".into(),
                status: crate::shared::mux::AgentStatus::Idle,
                cwd: String::new(),
                pane: "p0".into(),
                title: String::new(),
                focused: false,
            },
            Agent {
                kind: "sibling".into(),
                status: crate::shared::mux::AgentStatus::Idle,
                cwd: "/work/app-other".into(),
                pane: "p1".into(),
                title: String::new(),
                focused: false,
            },
            Agent {
                kind: "real".into(),
                status: crate::shared::mux::AgentStatus::Idle,
                cwd: "/work/app/sub".into(),
                pane: "p2".into(),
                title: String::new(),
                focused: false,
            },
        ];
        assert_eq!(a.first_usable_agent(), Some(2));
    }
}
