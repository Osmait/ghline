//! The application-owned choice of an agent multiplexer.
//!
//! Agent discovery and dispatch live in `agent-mux`; only selecting a backend
//! from this application's settings remains here.

use std::sync::OnceLock;

pub use agent_mux::{Agent, AgentStatus, Multiplexer, all, select};

static CHOSEN: OnceLock<&'static dyn Multiplexer> = OnceLock::new();

/// Pins the multiplexer for the life of the process before [`current`] runs.
///
/// Used by deterministic snapshot fixtures so golden frames do not vary with
/// whichever multiplexer happens to be running on the developer's machine.
pub fn use_mux(mux: &'static dyn Multiplexer) -> bool {
    CHOSEN.set(mux).is_ok()
}

/// The configured multiplexer, chosen once for the process.
pub fn current() -> &'static dyn Multiplexer {
    *CHOSEN.get_or_init(|| select(&crate::config::multiplexer()))
}
