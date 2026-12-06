//! Invoking the `rex` CLI and translating its JSON into the app's model.
//!
//! Rex organises terminals as *blocks* inside *sessions*. Each terminal block
//! exposes RPC methods through `rex block call`: `program_status` reports the
//! agent's structured state (`working`, `idle`, `blocked`, `done`) and task
//! summary, while `process` reports the foreground command and working
//! directory.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

pub use process_error::{Error, Result as Res};

use crate::herdr::{sanitize_label, sanitize_pane_text, validate_arg};
use crate::{Agent, AgentStatus, Multiplexer};

/// Known interactive coding-agent process names recognised even when a block
/// has not published a structured `program_status` record.
const KNOWN_AGENTS: &[&str] = &[
    "claude",
    "codex",
    "opencode",
    "pi",
    "agy",
    "aider",
    "gemini",
    "goose",
    "amp",
    "cursor-agent",
];

/// Rex, the terminal multiplexer backend.
///
/// A unit struct: there is nothing to configure and nothing to hold open — a
/// call is a process, and the state lives in the rex server rather than here.
pub struct Rex;

impl Multiplexer for Rex {
    fn name(&self) -> &'static str {
        "rex"
    }

    fn available(&self) -> bool {
        available()
    }

    fn agents(&self) -> Res<Vec<Agent>> {
        agents()
    }

    fn prompt(&self, pane: &str, text: &str) -> Res<()> {
        prompt(pane, text)
    }

    fn create_workspace(&self, cwd: &str, label: &str) -> Res<String> {
        create_workspace(cwd, label)
    }

    fn create_worktree(&self, repo_root: &str, branch: &str, label: &str) -> Res<String> {
        create_worktree(repo_root, branch, label)
    }

    fn close_workspace(&self, pane: &str) -> Res<()> {
        close_workspace(pane)
    }

    fn remove_worktree(&self, pane: &str) -> Res<()> {
        remove_worktree(pane)
    }

    fn start_agent(&self, pane: &str, kind: &str) -> Res<()> {
        start_agent(pane, kind)
    }

    // Rex tracks structured `program_status` records per terminal block.
    fn detects_status(&self) -> bool {
        true
    }
}

fn label(args: &[&str]) -> String {
    std::iter::once("rex")
        .chain(
            args.iter()
                .take_while(|a| !a.starts_with('-'))
                .take(3)
                .copied(),
        )
        .collect::<Vec<_>>()
        .join(" ")
}

fn run_raw(args: &[&str]) -> Res<String> {
    let out = Command::new("rex")
        .arg("--autostart=false")
        .args(args)
        .output()
        .map_err(|source| Error::Spawn {
            program: "rex",
            install: None,
            source,
        })?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        return Err(Error::Command {
            args: label(args),
            status: out.status.code(),
            stderr: if stderr.trim().is_empty() {
                String::from_utf8_lossy(&out.stdout).into_owned()
            } else {
                stderr
            },
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn call_json(args: &[&str]) -> Res<Value> {
    let raw = run_raw(args)?;
    serde_json::from_str(&raw).map_err(|source| Error::Json {
        args: label(args),
        source,
    })
}

fn s(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Is a rex server running on this machine?
///
/// Uses `--autostart=false` so probing availability never spawns a server the
/// user did not ask to start.
pub fn available() -> bool {
    Command::new("rex")
        .args(["server", "status", "--autostart=false"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Lists every coding agent visible across all live rex sessions.
pub fn agents() -> Res<Vec<Agent>> {
    if !available() {
        return Err(Error::Command {
            args: "rex server status".into(),
            status: None,
            stderr: "no rex server running — start one with `rex server start`".into(),
        });
    }
    let sessions_val = call_json(&["ls", "--json"])?;
    let mut out = Vec::new();
    for session_id in parse_session_ids(&sessions_val) {
        let Ok(blocks_val) = call_json(&["block", "ls", "-s", &session_id, "--json"]) else {
            continue;
        };
        for block_id in parse_terminal_block_ids(&blocks_val) {
            let status_val = call_json(&["block", "call", "program_status", "-b", &block_id]).ok();
            let proc_val = call_json(&["block", "call", "process", "-b", &block_id]).ok();
            if let Some(agent) = parse_agent(&block_id, status_val.as_ref(), proc_val.as_ref()) {
                out.push(agent);
            }
        }
    }
    Ok(out)
}

fn parse_session_ids(v: &Value) -> Vec<String> {
    v.get("sessions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|item| s(item, "session_id"))
        .filter(|id| !id.is_empty())
        .collect()
}

fn parse_terminal_block_ids(v: &Value) -> Vec<String> {
    v.get("blocks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|b| {
            let creator = s(b, "creator_name");
            creator.is_empty() || creator.contains("terminal")
        })
        .map(|b| s(b, "block_id"))
        .filter(|id| !id.is_empty())
        .collect()
}

fn parse_status(raw: &str) -> AgentStatus {
    match raw.to_ascii_lowercase().as_str() {
        "working" | "running" | "busy" => AgentStatus::Working,
        "idle" | "ready" => AgentStatus::Idle,
        "blocked" | "waiting" | "permission" | "needs_input" => AgentStatus::Blocked,
        "done" | "completed" => AgentStatus::Done,
        _ => AgentStatus::Unknown,
    }
}

fn parse_agent(block_id: &str, status: Option<&Value>, proc_info: Option<&Value>) -> Option<Agent> {
    let cwd = proc_info
        .and_then(|p| {
            let fg = p.get("foreground").map(|f| s(f, "cwd")).unwrap_or_default();
            if !fg.is_empty() {
                return Some(fg);
            }
            let child = p.get("child").map(|c| s(c, "cwd")).unwrap_or_default();
            (!child.is_empty()).then_some(child)
        })
        .unwrap_or_default();

    let fg = proc_info.and_then(|p| p.get("foreground"));
    let fg_pid = fg.and_then(|f| f.get("pid")).and_then(Value::as_u64);
    let fg_name = fg.map(|f| s(f, "name")).unwrap_or_default();
    let fg_base = Path::new(&fg_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&fg_name);

    if let Some(rec) = status
        .and_then(|v| v.get("records"))
        .and_then(Value::as_array)
        .and_then(|recs| recs.first())
    {
        // Reject stale status records (e.g. a leftover `done` after the agent
        // exited back to a shell) so dispatch never types issue text into a
        // raw shell.
        let owner = rec.get("owner");
        let owner_matches = match owner {
            Some(o) if !o.is_null() => {
                let owner_pid = o.get("pid").and_then(Value::as_u64);
                let owner_name = s(o, "name");
                owner_pid.is_some()
                    && owner_pid == fg_pid
                    && !owner_name.is_empty()
                    && owner_name == fg_name
            }
            _ => KNOWN_AGENTS.contains(&fg_base),
        };
        if owner_matches {
            let kind = [
                s(rec, "effective_app"),
                s(rec, "app"),
                owner.map(|o| s(o, "name")).unwrap_or_default(),
                fg_name.clone(),
            ]
            .into_iter()
            .find(|v| !v.is_empty())?;
            return Some(Agent {
                kind,
                status: parse_status(&s(rec, "state")),
                cwd,
                pane: block_id.to_string(),
                title: s(rec, "msg"),
                focused: false,
            });
        }
    }

    if KNOWN_AGENTS.contains(&fg_base) {
        return Some(Agent {
            kind: fg_base.to_string(),
            status: AgentStatus::Unknown,
            cwd,
            pane: block_id.to_string(),
            title: String::new(),
            focused: false,
        });
    }
    None
}

/// Sends `text` to the terminal block `pane` via stdin, followed by Enter.
pub fn prompt(pane: &str, text: &str) -> Res<()> {
    validate_arg(pane, "pane", "rex send")?;
    let clean = sanitize_pane_text(text);
    let mut child = Command::new("rex")
        .args(["--autostart=false", "send", "-b", pane])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| Error::Spawn {
            program: "rex",
            install: None,
            source,
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(clean.as_bytes())
            .map_err(|source| Error::Spawn {
                program: "rex",
                install: None,
                source,
            })?;
    }
    let out = child.wait_with_output().map_err(|source| Error::Spawn {
        program: "rex",
        install: None,
        source,
    })?;
    if !out.status.success() {
        return Err(Error::Command {
            args: "rex send".into(),
            status: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    run_raw(&["send-key", "-b", pane, "enter"]).map(|_| ())
}

/// Opens a new interactive shell block in `cwd` without stealing focus.
pub fn create_workspace(cwd: &str, label: &str) -> Res<String> {
    validate_arg(cwd, "cwd", "rex run")?;
    let clean_label = sanitize_label(label);
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let v = call_json(&[
        "run",
        "--cwd",
        cwd,
        "--label",
        &clean_label,
        "--focus=false",
        "--interactive",
        "--json",
        "--",
        &shell,
    ])?;
    extract_block_id(&v)
}

fn extract_block_id(v: &Value) -> Res<String> {
    for candidate in [
        s(v, "block_id"),
        v.get("block").map(|b| s(b, "block_id")).unwrap_or_default(),
    ] {
        if !candidate.is_empty() {
            return Ok(candidate);
        }
    }
    Err(Error::Field {
        args: "rex run".into(),
        field: "block_id",
    })
}

/// Worktrees created by this process, keyed by pane ID so cleanup survives
/// even if the block is already gone or `process` lookup fails.
struct TrackedWorktree {
    repo_root: String,
    path: String,
    branch: String,
}

fn tracked_worktrees() -> &'static Mutex<HashMap<String, TrackedWorktree>> {
    static MAP: OnceLock<Mutex<HashMap<String, TrackedWorktree>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn run_git(dir: &str, args: &[&str], label: &'static str) -> Res<()> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|source| Error::Spawn {
            program: "git",
            install: None,
            source,
        })?;
    if !out.status.success() {
        return Err(Error::Command {
            args: label.into(),
            status: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(())
}

/// Creates a git worktree for `branch` beside `repo_root` and opens a rex
/// terminal block in it.
pub fn create_worktree(repo_root: &str, branch: &str, label: &str) -> Res<String> {
    validate_arg(repo_root, "cwd", "git worktree add")?;
    validate_arg(branch, "branch", "git worktree add")?;
    let safe_dir: String = branch
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let base = Path::new(repo_root);
    let parent = base.parent().unwrap_or(base);
    let repo_name = base.file_name().and_then(|n| n.to_str()).unwrap_or("repo");
    let wt_path = parent.join(format!("{repo_name}-{safe_dir}"));
    let wt_str = wt_path.to_string_lossy().into_owned();

    run_git(
        repo_root,
        &["worktree", "add", "-b", branch, "--", &wt_str],
        "git worktree add",
    )?;
    match create_workspace(&wt_str, label) {
        Ok(pane) => {
            if let Ok(mut map) = tracked_worktrees().lock() {
                map.insert(
                    pane.clone(),
                    TrackedWorktree {
                        repo_root: repo_root.to_string(),
                        path: wt_str,
                        branch: branch.to_string(),
                    },
                );
            }
            Ok(pane)
        }
        Err(err) => {
            if worktree_on_branch(&wt_str, branch)
                && run_git(
                    repo_root,
                    &["worktree", "remove", "--force", "--", &wt_str],
                    "git worktree remove",
                )
                .is_ok()
            {
                let _ = run_git(repo_root, &["branch", "-d", "--", branch], "git branch -d");
            }
            Err(err)
        }
    }
}

fn worktree_on_branch(wt_path: &str, expected_branch: &str) -> bool {
    Command::new("git")
        .args(["-C", wt_path, "rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == expected_branch)
}

/// Closes the terminal block `pane`.
pub fn close_workspace(pane: &str) -> Res<()> {
    validate_arg(pane, "pane", "rex block close")?;
    run_raw(&["block", "close", pane]).map(|_| ())
}

/// Closes `pane` and removes the git worktree it was opened in.
pub fn remove_worktree(pane: &str) -> Res<()> {
    validate_arg(pane, "pane", "rex block close")?;
    let tracked = tracked_worktrees().lock().ok().and_then(|map| {
        map.get(pane).map(|wt| {
            (
                wt.repo_root.clone(),
                wt.path.clone(),
                Some(wt.branch.clone()),
            )
        })
    });
    let target = match tracked {
        Some(t) => Some(t),
        None => call_json(&["block", "call", "process", "-b", pane])
            .ok()
            .and_then(|p| {
                p.get("child")
                    .map(|c| s(c, "cwd"))
                    .filter(|c| !c.is_empty())
            })
            .map(|dir| (dir.clone(), dir, None)),
    };

    close_workspace(pane)?;

    let Some((repo_root, wt_path, branch)) = target else {
        return Err(Error::Command {
            args: "git worktree remove".into(),
            status: None,
            stderr: format!("could not determine worktree path for {pane}"),
        });
    };
    if let Some(expected) = branch.as_deref()
        && Path::new(&wt_path).exists()
        && !worktree_on_branch(&wt_path, expected)
    {
        return Err(Error::Command {
            args: "git worktree remove".into(),
            status: None,
            stderr: format!("refused to remove {wt_path}: no longer on branch {expected}"),
        });
    }
    if Path::new(&wt_path).exists() {
        run_git(
            &repo_root,
            &["worktree", "remove", "--force", "--", &wt_path],
            "git worktree remove",
        )?;
    }
    if let Some(branch) = branch {
        run_git(
            &repo_root,
            &["branch", "-d", "--", &branch],
            "git branch -d",
        )?;
    }
    if let Ok(mut map) = tracked_worktrees().lock() {
        map.remove(pane);
    }
    Ok(())
}

/// How long `start_agent` waits for the launched agent process to appear in
/// the pane before refusing to send the task prompt.
const START_TIMEOUT: Duration = Duration::from_secs(5);
const START_POLL: Duration = Duration::from_millis(150);

fn is_agent_running(kind: &str, status: Option<&Value>, proc_info: Option<&Value>) -> bool {
    let Some(fg) = proc_info.and_then(|p| p.get("foreground")) else {
        return false;
    };
    let kind_base = Path::new(kind)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(kind);
    let fg_name = s(fg, "name");
    let fg_base = Path::new(&fg_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&fg_name);
    if fg_base == kind_base {
        return true;
    }
    parse_agent("", status, proc_info).is_some_and(|a| a.kind.eq_ignore_ascii_case(kind_base))
}

/// Starts an interactive coding agent `kind` in `pane` and waits until the
/// agent process is confirmed running before returning.
pub fn start_agent(pane: &str, kind: &str) -> Res<()> {
    validate_arg(pane, "pane", "rex send")?;
    validate_arg(kind, "agent kind", "rex send")?;
    prompt(pane, kind)?;

    let deadline = Instant::now() + START_TIMEOUT;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let timeout_flag = format!("--timeout={}ms", remaining.as_millis().max(50));
        let status =
            call_json(&[&timeout_flag, "block", "call", "program_status", "-b", pane]).ok();
        let proc_info = call_json(&[&timeout_flag, "block", "call", "process", "-b", pane]).ok();
        if Instant::now() <= deadline && is_agent_running(kind, status.as_ref(), proc_info.as_ref())
        {
            return Ok(());
        }
        let sleep_for = deadline
            .checked_duration_since(Instant::now())
            .map_or(Duration::ZERO, |rem| rem.min(START_POLL));
        if sleep_for.is_zero() {
            break;
        }
        std::thread::sleep(sleep_for);
    }
    Err(Error::Command {
        args: "rex start_agent".into(),
        status: None,
        stderr: format!("agent `{kind}` did not start in {pane}"),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "assertions")]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rex_sessions_and_terminal_blocks_are_parsed_from_json() {
        let sessions = json!({
            "sessions": [
                { "session_id": "session:1", "label": "cosmic-cove" },
                { "session_id": "session:2", "label": "arid-grotto" }
            ]
        });
        assert_eq!(parse_session_ids(&sessions), vec!["session:1", "session:2"]);

        let blocks = json!({
            "blocks": [
                { "block_id": "block:term", "creator_name": "com.superlogical.terminal" },
                { "block_id": "block:img", "creator_name": "com.superlogical.image" }
            ]
        });
        assert_eq!(parse_terminal_block_ids(&blocks), vec!["block:term"]);
    }

    #[test]
    fn program_status_and_process_build_an_agent_with_real_status() {
        let status = json!({
            "records": [{
                "state": "working",
                "app": "antigravity",
                "effective_app": "antigravity",
                "msg": "Review diffline",
                "owner": { "pid": 42, "name": "agy" }
            }]
        });
        let proc_info = json!({
            "child": { "pid": 10, "name": "fish", "cwd": "/tmp/a" },
            "foreground": { "pid": 42, "name": "agy", "cwd": "/tmp/repo" }
        });
        let agent = parse_agent("block:abc", Some(&status), Some(&proc_info)).unwrap();
        assert_eq!(agent.kind, "antigravity");
        assert_eq!(agent.status, AgentStatus::Working);
        assert_eq!(agent.cwd, "/tmp/repo");
        assert_eq!(agent.pane, "block:abc");
        assert_eq!(agent.title, "Review diffline");
    }

    #[test]
    fn stale_done_record_after_agent_exit_is_not_treated_as_a_free_agent() {
        let status = json!({
            "records": [{
                "state": "done",
                "app": "claude",
                "owner": { "pid": 999, "name": "claude" }
            }]
        });
        let proc_info = json!({
            "child": { "pid": 10, "name": "fish", "cwd": "/tmp/repo" },
            "foreground": { "pid": 10, "name": "fish", "cwd": "/tmp/repo" }
        });
        assert!(parse_agent("block:stale", Some(&status), Some(&proc_info)).is_none());
    }

    #[test]
    fn a_known_cli_agent_without_program_status_is_still_discovered() {
        let proc_info = json!({
            "child": { "name": "zsh", "cwd": "/tmp/repo" },
            "foreground": { "name": "claude", "cwd": "/tmp/repo" }
        });
        let agent = parse_agent("block:def", None, Some(&proc_info)).unwrap();
        assert_eq!(agent.kind, "claude");
        assert_eq!(agent.status, AgentStatus::Unknown);
        assert_eq!(agent.cwd, "/tmp/repo");
    }

    #[test]
    fn a_plain_shell_block_is_not_mistaken_for_an_agent() {
        let proc_info = json!({
            "child": { "name": "fish", "cwd": "/tmp/repo" },
            "foreground": { "name": "fish", "cwd": "/tmp/repo" }
        });
        assert!(parse_agent("block:ghi", None, Some(&proc_info)).is_none());
    }

    #[test]
    fn rex_states_map_to_agent_status() {
        assert_eq!(parse_status("working"), AgentStatus::Working);
        assert_eq!(parse_status("idle"), AgentStatus::Idle);
        assert_eq!(parse_status("waiting"), AgentStatus::Blocked);
        assert_eq!(parse_status("blocked"), AgentStatus::Blocked);
        assert_eq!(parse_status("done"), AgentStatus::Done);
        assert_eq!(parse_status("mystery"), AgentStatus::Unknown);
    }

    #[test]
    fn unsafe_arguments_are_refused_before_spawning_rex() {
        assert!(prompt("-b", "hi").is_err());
        assert!(create_workspace("-x", "ok").is_err());
        assert!(close_workspace("--all").is_err());
        assert!(start_agent("block:1", "--flag").is_err());
    }
}
