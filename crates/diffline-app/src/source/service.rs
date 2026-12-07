//! The worker thread.
//!
//! `git diff` on a large repository takes long enough to drop a frame, and
//! `herdr agent list` spawns a process; neither belongs between two renders.
//! The same shape the GitHub browser uses next door: requests in, responses
//! out, and the interface polls.

use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use crate::shared::worker::{Gone, Worker};
use std::thread;

use crate::model::{ChangedFile, DiffOpts, LogEntry, Row, Scope};
use crate::shared::error::{Error, Result as Res};
use crate::shared::mux::Agent;

/// Diff rows paired with the syntax spans computed for each one.
pub type HighlightedRows = (Vec<Row>, Vec<Vec<crate::shared::syntax::Span>>);

/// What the interface asks the worker thread to do.
#[derive(Debug)]
pub enum Request {
    /// Which files a scope touches.
    Files { repo: String, scope: Scope },
    /// One file's diff, at a context width and a whitespace rule.
    Diff {
        repo: String,
        scope: Scope,
        path: String,
        opts: DiffOpts,
    },
    /// Re-read the active working-tree view after a filesystem event.
    ///
    /// Files and the open diff travel together so an ignored path produces
    /// one unchanged answer rather than a destructive refresh.
    Refresh {
        repo: String,
        scope: Scope,
        path: String,
        opts: DiffOpts,
    },
    /// Every file's diff in the scope, for a search across all of them.
    Corpus {
        repo: String,
        scope: Scope,
        opts: DiffOpts,
    },
    /// Who last touched each line.
    Blame {
        repo: String,
        scope: Scope,
        path: String,
    },
    /// The recent commits, for the history picker.
    Log { repo: String },
    /// The coding agents on this machine.
    Agents,
    /// Hand the queue to one of them.
    Send { pane: String, text: String },
    /// Write a file: a config, a theme template, a keymap template.
    ///
    /// Small and local, but the render loop is the render loop — the only
    /// reason to have this thread is that nothing which touches a disk or a
    /// process should happen between a keystroke and the frame it draws.
    Write(Write),
    /// Start one that is not running yet, in this repository, and hand it the
    /// queue. Everything the reader wants to say is already written by the
    /// time they decide who should hear it.
    Spawn {
        repo: String,
        label: String,
        kind: String,
        text: String,
    },
}

#[derive(Debug)]
pub enum Response {
    Files {
        scope: Scope,
        result: Res<Vec<ChangedFile>>,
    },
    Diff {
        scope: Scope,
        path: String,
        opts: DiffOpts,
        /// The rows, and the colour spans that go with them.
        result: Res<HighlightedRows>,
        /// Before/after image preview when `rows` is empty for an image file.
        image: Option<crate::image::ImageDiff>,
    },
    Refresh {
        scope: Scope,
        path: String,
        opts: DiffOpts,
        files: Res<Vec<ChangedFile>>,
        diff: Option<Res<HighlightedRows>>,
        image: Option<crate::image::ImageDiff>,
    },
    Corpus {
        scope: Scope,
        opts: DiffOpts,
        result: Res<Vec<(String, Vec<Row>)>>,
    },
    Blame {
        scope: Scope,
        path: String,
        result: Res<Vec<String>>,
    },
    Log(Res<Vec<LogEntry>>),
    Agents(Res<Vec<Agent>>),
    Sent(Res<()>),
    /// What the write did, in words, for the status bar.
    Wrote(std::io::Result<String>),
}

/// The writes the interface can ask for.
#[derive(Debug)]
pub enum Write {
    /// Remember which theme was chosen.
    Theme(crate::tui::theme::Theme),
    /// Put `text` at `path`, making the directory if it is not there.
    ///
    /// Text and path rather than a name of something to generate: what goes
    /// in a keymap template is a fact about the keymap, and the keymap is
    /// state. This layer knows how to write a file and nothing about what is
    /// worth writing.
    File {
        path: std::path::PathBuf,
        text: String,
    },
}

#[derive(Debug)]
pub struct Service {
    tx: Sender<Request>,
    rx: Receiver<Response>,
}

impl Service {
    pub fn spawn() -> Self {
        let (tx, req_rx) = channel::<Request>();
        let (res_tx, rx) = channel::<Response>();

        thread::spawn(move || {
            while let Ok(req) = req_rx.recv() {
                if res_tx.send(handle(req)).is_err() {
                    break; // the interface is gone
                }
            }
        });
        Self { tx, rx }
    }

    #[cfg(test)]
    pub fn dead() -> Self {
        let (tx, _) = channel::<Request>();
        let (_, rx) = channel::<Response>();
        Self { tx, rx }
    }

    pub fn poll(&self) -> Result<Option<Response>, Gone> {
        match self.rx.try_recv() {
            Ok(r) => Ok(Some(r)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Gone),
        }
    }
}

impl Worker<Request, Response> for Service {
    fn send(&self, req: Request) -> bool {
        self.tx.send(req).is_ok()
    }

    /// `Disconnected` is not the same as `Empty` and must not be flattened
    /// into it: the send side already refuses to leave a request in the air,
    /// but a worker that dies *after* taking one would otherwise leave that
    /// one loading for ever — a `None` looks exactly like an answer that has
    /// not come yet.
    fn poll(&self) -> Result<Option<Response>, Gone> {
        match self.rx.try_recv() {
            Ok(r) => Ok(Some(r)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Gone),
        }
    }
}

fn handle(req: Request) -> Response {
    // Chosen per request rather than held: the repository is in the request,
    // and which backend owns it is a fact about that repository.
    let vcs = |repo: &str| crate::vcs::of(repo).unwrap_or(&crate::git::Git);

    match req {
        Request::Files { repo, scope } => Response::Files {
            result: vcs(&repo).changed_files(&repo, &scope),
            scope,
        },

        Request::Diff {
            repo,
            scope,
            path,
            opts,
        } => {
            // Lexed here rather than when the answer lands: a large file takes
            // long enough to be a dropped frame, and this thread exists so the
            // interface never has to wait.
            let result = vcs(&repo)
                .file_diff(&repo, &scope, &path, opts)
                .map(|rows| {
                    let spans = highlight_rows(&path, &rows);
                    (rows, spans)
                });
            let image = result
                .as_ref()
                .ok()
                .filter(|(rows, _)| rows.is_empty())
                .and_then(|_| crate::image::load(&repo, &scope, &path));
            Response::Diff {
                scope,
                path,
                opts,
                result,
                image,
            }
        }

        Request::Corpus { repo, scope, opts } => {
            let result = vcs(&repo).scope_diff(&repo, &scope, opts);
            Response::Corpus {
                scope,
                opts,
                result,
            }
        }

        Request::Refresh {
            repo,
            scope,
            path,
            opts,
        } => {
            let files = vcs(&repo).changed_files(&repo, &scope);
            let diff = (!path.is_empty()).then(|| {
                vcs(&repo)
                    .file_diff(&repo, &scope, &path, opts)
                    .map(|rows| {
                        let spans = highlight_rows(&path, &rows);
                        (rows, spans)
                    })
            });
            let image = diff
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .filter(|(rows, _)| rows.is_empty())
                .and_then(|_| crate::image::load(&repo, &scope, &path));
            Response::Refresh {
                scope,
                path,
                opts,
                files,
                diff,
                image,
            }
        }

        Request::Blame { repo, scope, path } => Response::Blame {
            // Only asked of a backend that says it can: an empty list from
            // one that cannot would read as "nobody wrote this".
            result: if vcs(&repo).has_blame() {
                vcs(&repo).blame_in(&repo, &scope, &path)
            } else {
                Ok(Vec::new())
            },
            scope,
            path,
        },

        // Two hundred: a picker, not an archaeology tool. Deep history is
        // what `git log` in a shell is for; this list exists to reach the
        // commit you can already half-remember.
        Request::Log { repo } => Response::Log(vcs(&repo).log(&repo, 200)),

        Request::Agents => Response::Agents(crate::shared::mux::current().agents()),

        Request::Send { pane, text } => {
            Response::Sent(crate::shared::mux::current().prompt(&pane, &text))
        }

        Request::Write(what) => Response::Wrote(match what {
            Write::Theme(t) => {
                crate::shared::config::save_theme(t).map(|()| format!("theme → {}", t.name()))
            }
            Write::File { path, text } => write_file(&path, &text),
        }),

        // `None` for the branch: the review is of what is in this checkout, so
        // a fresh worktree on a new branch would open the agent on a tree that
        // does not contain what the comments are about.
        Request::Spawn {
            repo,
            label,
            kind,
            text,
        } => Response::Sent(
            crate::shared::mux::current().dispatch(&repo, None, &label, &kind, &text),
        ),
    }
}

/// Colours a diff's rows, one span list per row.
///
/// The lexer is written for whole files, and a diff is not one: a hunk starts
/// mid-file, so a block comment opened above the first visible line is
/// invisible to it. Feeding it the rows in order is the closest thing
/// available, and it is right for everything a hunk contains rather than
/// inherits — which is what the colour is for.
fn highlight_rows(path: &str, rows: &[Row]) -> Vec<Vec<crate::shared::syntax::Span>> {
    let Some(lang) = crate::shared::syntax::of_path(path) else {
        return Vec::new();
    };
    // A hunk header is not code: lexed with the rest, its line numbers came
    // out in the number colour. It goes in as an empty line, keeping the
    // rows and the spans the same length.
    let joined: String = rows
        .iter()
        .map(|r| match r.kind {
            crate::model::Kind::Header => "",
            _ => r.text.as_str(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut spans = crate::shared::syntax::highlight(lang, &joined);
    // `lines()` drops a trailing empty line that `join` did not create, so the
    // two can differ by one; the pane indexes by row and must not go short.
    spans.resize(rows.len(), Vec::new());
    spans
}

/// Reports a failure the way the status bar wants to read it.
pub fn brief(e: &Error) -> String {
    e.brief()
}

/// Puts `text` at `path`, making the directory on the way if it is not there.
fn write_file(path: &std::path::Path, text: &str) -> std::io::Result<String> {
    use std::io::Write as _;
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to write through a symlink",
        ));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let res = opts
        .open(&tmp)
        .and_then(|mut file| file.write_all(text.as_bytes()));
    if let Err(err) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(format!("wrote {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Kind;

    fn row(text: &str) -> Row {
        Row {
            kind: Kind::Context,
            old: Some(1),
            new: Some(1),
            text: text.into(),
        }
    }

    #[test]
    fn a_hunk_header_is_not_coloured_as_code() {
        let header = Row {
            kind: Kind::Header,
            old: None,
            new: None,
            text: "@@ -9,7 +9,7 @@ fn main() {".into(),
        };
        let spans = highlight_rows("x.rs", &[header, row("fn main() {}")]);
        assert!(
            spans[0].is_empty(),
            "its numbers are not numbers in the code"
        );
        assert!(!spans[1].is_empty());
    }

    #[test]
    fn a_span_list_is_produced_per_row() {
        // the pane indexes spans by row; a short list would panic or mis-colour
        let rows = vec![row("let x = 1;"), row("// note"), row("")];
        let spans = highlight_rows("a.rs", &rows);
        assert_eq!(spans.len(), rows.len());
    }

    #[test]
    fn a_language_nobody_knows_is_simply_uncoloured() {
        assert!(highlight_rows("notes.xyz", &[row("anything")]).is_empty());
    }

    #[test]
    fn the_rows_are_coloured_as_the_code_they_are() {
        let rows = vec![row("const X: i32 = 42;")];
        let spans = highlight_rows("a.rs", &rows);
        assert!(
            spans[0]
                .iter()
                .any(|s| s.kind == crate::shared::syntax::Kind::Number),
            "42 should be a number"
        );
    }

    #[test]
    fn no_rows_is_no_spans_rather_than_a_panic() {
        assert!(highlight_rows("a.rs", &[]).is_empty());
    }
}
