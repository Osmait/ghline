//! Inline images over the Kitty graphics protocol, with silent fallback.
//!
//! Terminals that implement the Kitty graphics protocol (Ghostty, Kitty,
//! WezTerm, Rex) can display real brand logos inside a two-column cell slot
//! instead of approximating them with a Nerd Font glyph. Terminals that do not
//! — and headless snapshot tests — never activate this layer and keep the
//! character glyph unchanged.
//!
//! ## Lifecycle
//!
//! `Terminal_::enter` enables the overlay when the environment advertises a
//! Kitty-capable terminal. On each frame:
//!
//! 1. `run` clears the staged list before `program.draw`.
//! 2. Components that have an `InlineImage` call [`place`] while painting into
//!    ratatui's buffer; when active they leave the cell slot blank so no glyph
//!    shows through transparent corners.
//! 3. Immediately after `term.draw`, the `Presenter` uploads any unseen PNG
//!    once (`a=t,f=100`) and emits lightweight `a=p` placements for the frame.
//! 4. When placements move or disappear (scrolling, closing a modal), previous
//!    placements are cleared with `a=d,d=a` while keeping uploaded image data
//!    cached in the terminal.
//!
//! Every command carries `q=2` so the terminal never sends APC responses back
//! into stdin while `crossterm` is reading key and mouse events.

use std::cell::{Cell, RefCell};
use std::io;
use std::sync::Arc;

/// Maximum base64 payload bytes per Kitty graphics chunk (protocol limit).
const CHUNK_SIZE: usize = 4096;

/// Clears all visible placements while keeping uploaded image data cached.
const DELETE_PLACEMENTS: &[u8] = b"\x1b_Ga=d,d=a,q=2;\x1b\\";

/// Clears all placements and frees uploaded image data from terminal memory.
const DELETE_ALL: &[u8] = b"\x1b_Ga=d,d=A,q=2;\x1b\\";

/// An embedded PNG asset with a stable Kitty graphics image ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InlineImage {
    /// Non-zero image identifier kept stable across frames for upload caching.
    pub id: u32,
    /// Raw PNG bytes (`f=100` in the Kitty graphics protocol).
    pub png: &'static [u8],
}

/// Raw PNG bytes, either embedded statically or loaded on a worker thread.
#[derive(Clone, Debug)]
enum ImageBytes {
    Static(&'static [u8]),
    Shared(Arc<[u8]>),
}

impl ImageBytes {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Static(b) => b,
            Self::Shared(b) => b,
        }
    }
}

/// One staged image placement collected during a frame's `draw`.
#[derive(Clone, Debug)]
struct Placement {
    id: u32,
    png: ImageBytes,
    col: u16,
    row: u16,
    cols: u16,
    rows: u16,
}

/// Geometry and identity key used to detect whether placements changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlacementKey {
    id: u32,
    col: u16,
    row: u16,
    cols: u16,
    rows: u16,
}

impl From<&Placement> for PlacementKey {
    fn from(p: &Placement) -> Self {
        Self {
            id: p.id,
            col: p.col,
            row: p.row,
            cols: p.cols,
            rows: p.rows,
        }
    }
}

thread_local! {
    /// Whether the current terminal session renders Kitty inline images.
    ///
    /// Defaults to `false`, so unit tests and `insta` golden frames always
    /// render the text/Nerd Font fallback.
    static ACTIVE: Cell<bool> = const { Cell::new(false) };

    /// Placements recorded during the current frame's `draw`.
    static STAGED: RefCell<Vec<Placement>> = const { RefCell::new(Vec::new()) };
}

/// Whether the current environment advertises Kitty graphics support.
pub fn supports_kitty_graphics() -> bool {
    supports_kitty_graphics_with(|key| std::env::var(key).ok())
}

/// Pure environment check for Kitty graphics support, testable without
/// mutating process environment variables.
fn supports_kitty_graphics_with(env: impl Fn(&str) -> Option<String>) -> bool {
    let non_empty = |key: &str| env(key).is_some_and(|v| !v.is_empty());

    // Multiplexers intercept or strip APC graphics unless passthrough is
    // explicitly configured; fall back to text glyphs rather than risking
    // stray escape sequences on screen.
    if non_empty("TMUX") || non_empty("ZELLIJ") {
        return false;
    }

    if non_empty("KITTY_WINDOW_ID") || non_empty("GHOSTTY_RESOURCES_DIR") {
        return true;
    }

    if let Some(prog) = env("TERM_PROGRAM")
        && matches!(
            prog.to_ascii_lowercase().as_str(),
            "rex" | "ghostty" | "kitty" | "wezterm" | "wezterm.app"
        )
    {
        return true;
    }

    if let Some(term) = env("TERM")
        && matches!(
            term.to_ascii_lowercase().as_str(),
            "xterm-kitty" | "xterm-ghostty"
        )
    {
        return true;
    }

    false
}

/// Whether inline Kitty images are active in the current terminal session.
pub fn is_active() -> bool {
    ACTIVE.get()
}

/// Stages a static inline image at `(col, row)` spanning `(cols, rows)`.
///
/// No-op when Kitty graphics are not active or when the rectangle is empty.
pub fn place(image: InlineImage, col: u16, row: u16, cols: u16, rows: u16) {
    if !is_active() || image.id == 0 || image.png.is_empty() || cols == 0 || rows == 0 {
        return;
    }
    STAGED.with(|s| {
        s.borrow_mut().push(Placement {
            id: image.id,
            png: ImageBytes::Static(image.png),
            col,
            row,
            cols,
            rows,
        });
    });
}

/// Stages a runtime-loaded PNG image at `(col, row)` spanning `(cols, rows)`.
///
/// Use [`dynamic_id`] to derive a stable, content-addressed `id` outside the
/// static icon range (`1..1000`). No-op when Kitty graphics are not active or
/// when the rectangle is empty.
pub fn place_dynamic(id: u32, png: Arc<[u8]>, col: u16, row: u16, cols: u16, rows: u16) {
    if !is_active() || id == 0 || png.is_empty() || cols == 0 || rows == 0 {
        return;
    }
    STAGED.with(|s| {
        s.borrow_mut().push(Placement {
            id,
            png: ImageBytes::Shared(png),
            col,
            row,
            cols,
            rows,
        });
    });
}

/// Derives a stable, content-addressed Kitty image ID in `1000..=u32::MAX` so
/// runtime-loaded images never collide with static icon IDs and invalidate
/// automatically when their bytes change.
pub fn dynamic_id(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    1000 + (hash % (u32::MAX - 1000))
}

/// Marks the Kitty overlay active or inactive for the current thread.
pub(crate) fn set_active(active: bool) {
    ACTIVE.set(active);
    if !active {
        STAGED.with(|s| s.borrow_mut().clear());
    }
}

/// Clears staged placements before a new frame is drawn.
pub(crate) fn begin_frame() {
    STAGED.with(|s| s.borrow_mut().clear());
}

/// Drains staged placements produced during the frame that just drew.
fn take_staged() -> Vec<Placement> {
    STAGED.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

/// Sends a best-effort `DELETE_ALL` sequence when leaving the alternate screen.
pub(crate) fn clear_on_restore(out: &mut impl io::Write) {
    if is_active() {
        let _ = out.write_all(DELETE_ALL);
        let _ = out.flush();
    }
    set_active(false);
}

/// Tracks uploaded image IDs and active placements for one terminal session.
pub(crate) struct Presenter {
    active: bool,
    uploaded: Vec<u32>,
    prev: Vec<PlacementKey>,
}

impl Presenter {
    /// Creates a presenter; when `active` is false every method is a no-op.
    pub(crate) fn new(active: bool) -> Self {
        Self {
            active,
            uploaded: Vec::new(),
            prev: Vec::new(),
        }
    }

    /// Flushes staged placements from the frame that just finished drawing.
    ///
    /// Pass `force_reupload = true` after the terminal was cleared or handed
    /// over to an external program so cached IDs are transmitted again.
    pub(crate) fn flush(
        &mut self,
        out: &mut impl io::Write,
        force_reupload: bool,
    ) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        let staged = take_staged();
        self.flush_placements(out, &staged, force_reupload)
    }

    /// Core flush implementation separated from thread-local state for tests.
    fn flush_placements(
        &mut self,
        out: &mut impl io::Write,
        staged: &[Placement],
        force_reupload: bool,
    ) -> io::Result<()> {
        if force_reupload {
            self.uploaded.clear();
            self.prev.clear();
        }

        let keys: Vec<PlacementKey> = staged.iter().map(PlacementKey::from).collect();

        if keys.is_empty() {
            if !self.prev.is_empty() {
                out.write_all(DELETE_PLACEMENTS)?;
                out.flush()?;
                self.prev.clear();
            }
            return Ok(());
        }

        if keys == self.prev {
            return Ok(());
        }

        if !self.prev.is_empty() {
            out.write_all(DELETE_PLACEMENTS)?;
        }

        for (idx, p) in staged.iter().enumerate() {
            if !self.uploaded.contains(&p.id) {
                write_upload(out, p.id, p.png.as_slice())?;
                self.uploaded.push(p.id);
            }
            let pid = idx.saturating_add(1);
            // Move cursor (1-based) and place the cached image without moving
            // the cursor afterwards (`C=1`).
            write!(
                out,
                "\x1b[{};{}H\x1b_Ga=p,i={},p={pid},c={},r={},C=1,q=2;\x1b\\",
                u32::from(p.row) + 1,
                u32::from(p.col) + 1,
                p.id,
                p.cols,
                p.rows,
            )?;
        }

        out.flush()?;
        self.prev = keys;
        Ok(())
    }

    /// Deletes all placements and uploaded images and resets local cache state.
    pub(crate) fn clear_all(&mut self, out: &mut impl io::Write) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        if !self.uploaded.is_empty() || !self.prev.is_empty() {
            out.write_all(DELETE_ALL)?;
            out.flush()?;
            self.uploaded.clear();
            self.prev.clear();
        }
        Ok(())
    }
}

/// Transmits a PNG image to the terminal (`a=t,f=100`) in <= 4096-byte base64
/// chunks.
fn write_upload(out: &mut impl io::Write, id: u32, png: &[u8]) -> io::Result<()> {
    let encoded = base64_encode(png);
    let bytes = encoded.as_bytes();
    let total = bytes.len();
    let mut offset = 0;
    let mut first = true;

    while offset < total {
        let end = (offset + CHUNK_SIZE).min(total);
        let more = u8::from(end < total);
        let chunk = &bytes[offset..end];
        if first {
            write!(out, "\x1b_Ga=t,f=100,i={id},m={more},q=2;")?;
            first = false;
        } else {
            write!(out, "\x1b_Gm={more},q=2;")?;
        }
        out.write_all(chunk)?;
        out.write_all(b"\x1b\\")?;
        offset = end;
    }

    Ok(())
}

/// Standard RFC 4648 base64 encoder, kept local so `tui-kit` takes no extra
/// dependency for a few kilobytes of PNG assets.
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "assertions"
)]
mod tests {
    use super::*;

    fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    #[test]
    fn rex_ghostty_kitty_and_wezterm_advertise_kitty_graphics() {
        assert!(supports_kitty_graphics_with(env_of(&[(
            "TERM_PROGRAM",
            "rex"
        )])));
        assert!(supports_kitty_graphics_with(env_of(&[(
            "TERM_PROGRAM",
            "ghostty"
        )])));
        assert!(supports_kitty_graphics_with(env_of(&[(
            "TERM_PROGRAM",
            "WezTerm"
        )])));
        assert!(supports_kitty_graphics_with(env_of(&[(
            "KITTY_WINDOW_ID",
            "1"
        )])));
        assert!(supports_kitty_graphics_with(env_of(&[(
            "TERM",
            "xterm-kitty"
        )])));
    }

    #[test]
    fn tmux_zellij_and_unknown_terminals_fall_back_to_glyphs() {
        assert!(!supports_kitty_graphics_with(env_of(&[
            ("TERM_PROGRAM", "ghostty"),
            ("TMUX", "/tmp/tmux-1000/default,1,0"),
        ])));
        assert!(!supports_kitty_graphics_with(env_of(&[
            ("TERM_PROGRAM", "rex"),
            ("ZELLIJ", "0"),
        ])));
        assert!(!supports_kitty_graphics_with(env_of(&[(
            "TERM",
            "xterm-256color"
        )])));
        assert!(!supports_kitty_graphics_with(env_of(&[])));
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(&b"foobar"[..2]), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn presenter_uploads_once_skips_identical_frames_and_clears_when_empty() {
        let p = Placement {
            id: 101,
            png: ImageBytes::Static(b"\x89PNG\r\n\x1a\n"),
            col: 4,
            row: 2,
            cols: 2,
            rows: 1,
        };
        let mut presenter = Presenter::new(true);

        // First frame uploads and places the image.
        let mut out = Vec::new();
        presenter
            .flush_placements(&mut out, std::slice::from_ref(&p), false)
            .unwrap();
        let first = String::from_utf8(out).unwrap();
        assert!(first.contains("a=t,f=100,i=101,m=0,q=2;"));
        assert!(first.contains("\x1b[3;5H\x1b_Ga=p,i=101,p=1,c=2,r=1,C=1,q=2;\x1b\\"));

        // Identical second frame emits nothing.
        let mut out = Vec::new();
        presenter
            .flush_placements(&mut out, std::slice::from_ref(&p), false)
            .unwrap();
        assert!(out.is_empty());

        // Moving the placement deletes old placements and re-places without re-uploading.
        let moved = Placement { row: 4, ..p };
        let mut out = Vec::new();
        presenter
            .flush_placements(&mut out, &[moved], false)
            .unwrap();
        let second = String::from_utf8(out).unwrap();
        assert!(second.contains("a=d,d=a,q=2;"));
        assert!(!second.contains("a=t,"));
        assert!(second.contains("\x1b[5;5H\x1b_Ga=p,i=101,p=1,c=2,r=1,C=1,q=2;\x1b\\"));

        // An empty frame clears visible placements.
        let mut out = Vec::new();
        presenter.flush_placements(&mut out, &[], false).unwrap();
        assert_eq!(out, DELETE_PLACEMENTS);
    }

    #[test]
    fn large_payloads_are_split_into_4096_byte_chunks() {
        let big = vec![0xAB; 4000];
        let mut out = Vec::new();
        write_upload(&mut out, 7, &big).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.starts_with("\x1b_Ga=t,f=100,i=7,m=1,q=2;"));
        assert!(s.contains("\x1b_Gm=0,q=2;"));
    }

    #[test]
    fn dynamic_ids_stay_outside_static_icon_range_and_track_content() {
        let a = dynamic_id(b"image-a");
        let b = dynamic_id(b"image-b");
        assert!(a >= 1000);
        assert!(b >= 1000);
        assert_ne!(a, b);
        assert_eq!(a, dynamic_id(b"image-a"));
    }
}
