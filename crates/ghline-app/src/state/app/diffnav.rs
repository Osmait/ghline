//! Getting about a pull request's diff without leaving it.
//!
//! Reading a PR is reading it through, file after file, and every trip back to
//! the file list to pick the next one is a break in that. So the diff pane
//! moves on its own: by hunk, by file, and by search across every file.
//!
//! The diff pane scrolls rather than holding a cursor, so "where you are" is
//! the scroll offset, counted in the lines the pane draws — rows in unified
//! mode, pairs in split mode. Everything here works in rows and converts at
//! the last moment, which keeps the two modes from each needing their own copy
//! of every motion.

use super::App;
use super::files::leaves;
use super::prepared::{code, file_rows, split_rows};
use unicode_width::UnicodeWidthStr;

use crate::data::DiffKind;

/// Where a search hit is: a file, by index, and a row of its unified diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub file: usize,
    pub row: usize,
}

/// Whether `query` is in `text`, ignoring case unless the query has a capital
/// in it — the rule vim calls smartcase.
pub fn matches(text: &str, query: &str) -> bool {
    !query.is_empty() && find(text, query).is_some()
}

/// Where `query` first occurs in `text`, by byte, with the same smartcase.
pub fn find(text: &str, query: &str) -> Option<std::ops::Range<usize>> {
    if query.is_empty() {
        return None;
    }
    if query.chars().any(char::is_uppercase) {
        return text.find(query).map(|i| i..i + query.len());
    }
    // Fast path when lowercasing preserves byte offsets; otherwise build a
    // byte-offset map from each lowercased byte back to `text` so characters
    // like `İ` (whose lowercase expands in UTF-8) still match case-insensitively.
    let (t, q) = (text.to_lowercase(), query.to_lowercase());
    if t.len() == text.len() {
        return t.find(&q).map(|i| i..i + q.len());
    }
    let mut folded = String::with_capacity(t.len());
    // For each byte in `folded`, the `(start, end)` byte range in `text` of
    // the source character that produced it.
    let mut map: Vec<(usize, usize)> = Vec::with_capacity(t.len());
    for (orig_start, ch) in text.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        for lc in ch.to_lowercase() {
            let start = folded.len();
            folded.push(lc);
            for _ in start..folded.len() {
                map.push((orig_start, orig_end));
            }
        }
    }
    let pos = folded.find(&q)?;
    let end = pos + q.len();
    let start_byte = map.get(pos)?.0;
    let end_byte = map.get(end.saturating_sub(1))?.1;
    Some(start_byte..end_byte)
}

impl App {
    /// The files in the order the tree shows them, folded or not.
    fn file_order(&self) -> Vec<usize> {
        crate::shared::tree::order(&leaves(self.diff_files()))
    }

    /// Shows file `idx` from its top, with the tree's cursor back on it.
    fn show_file(&mut self, idx: usize) {
        self.file_idx = idx;
        self.diff_folds.dir = None;
        self.diff_scroll = 0;
        self.diff_cursor = 0;
        self.diff_pan = 0;
    }

    /// `H` / `L`: the code slides by a tab stop's worth either way. Never
    /// past the longest line, which is where the render stops it.
    pub(super) fn pan(&mut self, d: i64) {
        const STEP: usize = 8;
        self.diff_pan = if d < 0 {
            self.diff_pan.saturating_sub(STEP)
        } else {
            let widest = self
                .prepared()
                .rows
                .iter()
                .map(|r| code(r).width())
                .max()
                .unwrap_or(0);
            (self.diff_pan + STEP).min(widest.saturating_sub(STEP))
        };
    }

    /// `J` / `K`: the next or previous file, in the tree's order.
    pub(super) fn step_file(&mut self, d: i64) -> bool {
        let order = self.file_order();
        let at = order
            .iter()
            .position(|i| *i == self.file_idx())
            .unwrap_or(0) as i64;
        let to = at + d;
        match usize::try_from(to).ok().and_then(|t| order.get(t)) {
            Some(&next) => {
                self.show_file(next);
                true
            }
            None => false,
        }
    }

    /// Whether the diff pane is actually laid out side-by-side (falls back to
    /// unified when the diff body is narrower than 60 columns).
    pub fn effective_split(&self) -> bool {
        self.split && (self.diff_width == 0 || self.diff_width >= 60)
    }

    /// The open file's line count in the mode on screen, and the line each
    /// hunk header is on.
    fn hunk_lines(&mut self) -> (usize, Vec<usize>) {
        let prep = self.prepared();
        if self.effective_split() {
            let pairs = split_rows(&prep.rows);
            // a comment spans the halves as a header does; only a real
            // header starts a hunk
            let starts = pairs
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    p.header
                        .and_then(|h| prep.rows.get(h))
                        .is_some_and(|r| r.kind == DiffKind::Hdr)
                })
                .map(|(i, _)| i)
                .collect();
            (pairs.len(), starts)
        } else {
            let starts = prep
                .rows
                .iter()
                .enumerate()
                .filter_map(|(i, r)| (r.kind == DiffKind::Hdr).then_some(i))
                .collect();
            (prep.rows.len(), starts)
        }
    }

    /// The line each review thread starts on in the open file, in the mode on
    /// screen: a comment head with no comment row above it.
    fn thread_lines(&mut self) -> Vec<usize> {
        let prep = self.prepared();
        let starts: Vec<usize> = prep
            .rows
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                r.kind == DiffKind::NoteHead
                    && !i
                        .checked_sub(1)
                        .and_then(|p| prep.rows.get(p))
                        .is_some_and(|p| p.kind.is_note())
            })
            .map(|(i, _)| i)
            .collect();
        if !self.effective_split() {
            return starts;
        }
        let pairs = split_rows(&prep.rows);
        starts
            .iter()
            .filter_map(|s| pairs.iter().position(|p| p.header == Some(*s)))
            .collect()
    }

    /// How many lines of code a jump to a thread leaves above it: enough to
    /// see the line it is about and a little of what leads there.
    const ABOVE: usize = 3;

    /// `)` / `(`: the next or previous review thread, carrying on into the
    /// files either side as `}` does. Asking for comments shows them.
    pub(super) fn step_thread(&mut self, forward: bool) {
        self.diff_notes = true;
        let here = self.diff_cursor;
        let lines = self.thread_lines();
        let found = if forward {
            lines.iter().find(|l| **l > here).copied()
        } else {
            lines.iter().rev().find(|l| **l < here).copied()
        };
        if let Some(l) = found {
            self.land(l, Self::ABOVE);
            return;
        }
        // the nearest file on that side with a thread in it
        let order = self.file_order();
        let at = order
            .iter()
            .position(|i| *i == self.file_idx())
            .unwrap_or(0);
        let others: Vec<usize> = if forward {
            order.iter().skip(at + 1).copied().collect()
        } else {
            order.iter().take(at).rev().copied().collect()
        };
        let next = others.into_iter().find(|&i| {
            self.diff_files().get(i).is_some_and(|f| {
                !self.threads_on(&f.path).is_empty() || !self.drafts_on(&f.path).is_empty()
            })
        });
        let Some(i) = next else {
            self.flash_ok(if forward {
                "no more comments"
            } else {
                "no earlier comments"
            });
            return;
        };
        self.show_file(i);
        let lines = self.thread_lines();
        let line = if forward { lines.first() } else { lines.last() };
        self.land(line.copied().unwrap_or(0), Self::ABOVE);
    }

    /// `v`: the commit picker, on the row of what the diff is showing now.
    pub(super) fn open_commits(&mut self) {
        if self.commits().is_empty() {
            self.flash_ok("no commits to pick from yet");
            return;
        }
        self.modal = Some(super::Modal::Commits);
        self.commit_sel = match &self.diff_commit {
            Some(sha) => self
                .commits()
                .iter()
                .position(|c| &c.sha == sha)
                .map_or(0, |i| i + 1),
            None => 0,
        };
    }

    /// Shows one commit's changes, or — row 0 — all of the pull request's.
    /// Everything about where you were in the old set of files goes: a
    /// commit is a different set of files, not a scroll position in this one.
    pub(super) fn pick_commit(&mut self, row: usize) {
        self.modal = None;
        let sha = row
            .checked_sub(1)
            .and_then(|i| self.commits().get(i))
            .map(|c| c.sha.clone());
        if sha == self.diff_commit {
            return;
        }
        self.diff_commit = sha;
        self.diff_folds.clear();
        self.diff_hit = None;
        self.diff_pan = 0;
        self.file_idx = self.first_file();
        self.diff_scroll = 0;
        self.diff_cursor = 0;
    }

    /// Puts the cursor on `line` with `above` lines of context over it — as
    /// many as there are, and never so many the end of the file is passed.
    fn land(&mut self, line: usize, above: usize) {
        self.diff_cursor = line;
        self.diff_scroll = line.saturating_sub(above);
    }

    /// `}`: the cursor to the next hunk, at the top of the pane. Past the
    /// last one it carries on into the next file, so a PR reads straight
    /// through.
    pub(super) fn next_hunk(&mut self) {
        let (_, starts) = self.hunk_lines();
        match starts.iter().find(|s| **s > self.diff_cursor) {
            Some(&s) => self.land(s, 0),
            None => {
                if !self.step_file(1) {
                    self.flash_ok("last file");
                }
            }
        }
    }

    /// `{`: the previous hunk; from the top of a file, the file before it.
    pub(super) fn prev_hunk(&mut self) {
        let (_, starts) = self.hunk_lines();
        match starts.iter().rev().find(|s| **s < self.diff_cursor) {
            Some(&s) => self.land(s, 0),
            None if self.diff_cursor > 0 => self.land(0, 0),
            None => {
                if !self.step_file(-1) {
                    self.flash_ok("first file");
                }
            }
        }
    }

    /// `s`: the other layout, with the cursor kept on the same line of code —
    /// rows and pairs are counted differently, so it is carried across rather
    /// than kept as a number that would now mean somewhere else.
    pub(super) fn toggle_split(&mut self) {
        let row = self.cursor_row();
        self.split = !self.split;
        let line = self.line_of_row(row);
        self.land(line, self.detail_height as usize / 3);
    }

    /// The unified row the cursor is on.
    pub(super) fn cursor_row(&mut self) -> usize {
        if !self.effective_split() {
            return self.diff_cursor;
        }
        let prep = self.prepared();
        let pairs = split_rows(&prep.rows);
        if pairs.is_empty() {
            return 0;
        }
        let idx = self.diff_cursor.min(pairs.len() - 1);
        let p = pairs[idx];
        // Prefer the new (right) side when a pair holds both an edited-out and
        // an edited-in line, matching how review comments anchor on the PR's
        // head version.
        p.right.or(p.left).or(p.header).unwrap_or(0)
    }

    /// The line, in the mode on screen, that unified `row` is drawn on.
    fn line_of_row(&mut self, row: usize) -> usize {
        if !self.effective_split() {
            return row;
        }
        let prep = self.prepared();
        split_rows(&prep.rows)
            .iter()
            .position(|p| [p.header, p.left, p.right].contains(&Some(row)))
            .unwrap_or(0)
    }

    /// Fast pre-check before building formatted `DiffRow`s for `idx`.
    fn file_may_match(&self, idx: usize, query: &str) -> bool {
        let Some(f) = self.diff_files().get(idx) else {
            return false;
        };
        if f.hunks
            .iter()
            .flat_map(|h| h.lines.iter())
            .any(|(_, line)| matches(line, query))
        {
            return true;
        }
        let notes = self.notes();
        let in_thread = |t: &crate::data::Thread| {
            (notes.shown || t.pending)
                && t.comments.iter().any(|c| {
                    matches(&c.author, query) || matches(&c.body, query) || matches(&c.when, query)
                })
        };
        self.threads_on(&f.path).into_iter().any(in_thread)
            || self.drafts_on(&f.path).iter().any(in_thread)
    }

    /// A file's rows as the pane would number them: `w` applied and its
    /// review threads laid in, so a hit's row is the row the pane shows.
    fn unified(&self, idx: usize) -> Vec<crate::data::DiffRow> {
        let Some(f) = self.diff_files().get(idx) else {
            return Vec::new();
        };
        let drafts = self.drafts_on(&f.path);
        let mut threads = self.threads_on(&f.path);
        threads.extend(drafts.iter());
        file_rows(f, self.ws, &threads, self.notes())
    }

    /// Puts the cursor on `row` of the open file, a third of the way down
    /// the pane: the lines above a hit are usually what explains it.
    fn reveal(&mut self, row: usize) {
        let line = self.line_of_row(row);
        self.land(line, self.detail_height as usize / 3);
    }

    /// The next (or previous) line matching the search, across every file in
    /// the tree's order, wrapping at the end.
    ///
    /// `inclusive` lets the line the search starts on count, which is what
    /// typing wants — the hit should not jump away from under the letters —
    /// and `n` does not.
    pub(super) fn search(&mut self, forward: bool, inclusive: bool) {
        let query = self.diff_query.clone();
        if query.is_empty() {
            return;
        }
        let order = self.file_order();
        if order.is_empty() {
            return;
        }
        let here = match self.diff_hit {
            Some(h) if h.file == self.file_idx() => h.row,
            _ => self.cursor_row(),
        };
        let start = order
            .iter()
            .position(|i| *i == self.file_idx())
            .unwrap_or(0);

        // Every file once, beginning and ending with the open one so that its
        // own lines on the far side of `here` come round last.
        let n = order.len();
        for step in 0..=n {
            let k = if forward {
                (start + step) % n
            } else {
                (start + n - step % n) % n
            };
            let file = order[k];
            // Quick scan before materializing `Hunk::rows` + `annotate`: most
            // files in a PR do not contain the query at all.
            if !self.file_may_match(file, &query) {
                continue;
            }
            let rows = self.unified(file);
            let mut hit_rows = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.kind != DiffKind::Hdr && matches(code(r), &query))
                .map(|(i, _)| i);
            let found = match (step, forward) {
                (0, true) => hit_rows
                    .into_iter()
                    .find(|i| *i > here || (inclusive && *i == here)),
                (0, false) => hit_rows.rev().find(|i| *i < here),
                (s, true) if s == n => hit_rows.find(|i| *i <= here),
                (s, false) if s == n => hit_rows.rev().find(|i| *i >= here),
                (_, true) => hit_rows.next(),
                (_, false) => hit_rows.next_back(),
            };
            if let Some(row) = found {
                if file != self.file_idx() {
                    self.show_file(file);
                }
                self.diff_hit = Some(Hit { file, row });
                self.reveal(row);
                return;
            }
        }
        self.diff_hit = None;
        self.flash_warn(format!("no match for {query}"));
    }

    /// The search as typed: jumps to the first match from where you are.
    pub(super) fn search_as_typed(&mut self, text: String) {
        self.diff_query = text;
        if self.diff_query.is_empty() {
            self.diff_hit = None;
            return;
        }
        self.search(true, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lowercase_query_ignores_case_and_a_capital_does_not() {
        assert!(matches("let Total = 1", "total"));
        assert!(!matches("let total = 1", "Total"));
        assert!(matches("let Total = 1", "Total"));
    }

    #[test]
    fn an_empty_query_matches_nothing() {
        assert!(!matches("anything", ""));
    }

    #[test]
    fn a_match_is_found_at_its_byte_offset() {
        assert_eq!(find("a Total b", "total"), Some(2..7));
        assert_eq!(find("漢 x", "x"), Some(4..5));
    }

    #[test]
    fn find_matches_case_insensitively_when_lowercasing_changes_byte_length() {
        // Turkish capital `İ` (U+0130, 2 UTF-8 bytes) lowercases to `i` +
        // combining dot (3 bytes), changing the lowercased string length.
        let text = "İ foo BAR";
        let range = find(text, "bar").expect("must still find BAR");
        assert_eq!(&text[range], "BAR");
    }
}
