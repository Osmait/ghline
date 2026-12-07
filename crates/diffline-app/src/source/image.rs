//! Loading before/after image previews on the worker thread.
//!
//! Git reports binary images as empty diffs (`Binary files ... differ`), which
//! left the diff pane blank. This module reads the old and new sides for the
//! active [`Scope`], parses PNG dimensions directly from the IHDR header, and
//! optionally converts other image formats to PNG via `rsvg-convert` or
//! `magick` when available — keeping all I/O and subprocesses off the render
//! loop.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

use crate::model::Scope;

/// Largest raw image file we will read into memory for preview (10 MiB).
const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;

/// Maximum pixel dimension sent to the terminal when downscaling via external
/// tools, keeping Kitty graphics uploads snappy even over SSH or mobile.
const MAX_PREVIEW_PX: u32 = 512;

/// One side (before or after) of an image diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageSide {
    /// Human-readable format label (`PNG`, `SVG`, `JPEG`, ...).
    pub format: &'static str,
    /// Original file size in bytes.
    pub bytes: usize,
    /// Pixel width when known.
    pub width: Option<u32>,
    /// Pixel height when known.
    pub height: Option<u32>,
    /// PNG payload ready for Kitty graphics (`f=100`), when available.
    pub png: Option<Arc<[u8]>>,
    /// Content-addressed Kitty image ID (`0` when `png` is `None`).
    pub kitty_id: u32,
}

/// Before and after images for a changed image file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageDiff {
    /// Image from the base revision, when the file existed before.
    pub before: Option<ImageSide>,
    /// Image from the target revision or working tree, when it exists after.
    pub after: Option<ImageSide>,
}

/// Returns the format label for a supported image path, or `None`.
pub fn format_of(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?;
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("PNG"),
        "svg" => Some("SVG"),
        "jpg" | "jpeg" => Some("JPEG"),
        "webp" => Some("WebP"),
        "gif" => Some("GIF"),
        "bmp" => Some("BMP"),
        "ico" => Some("ICO"),
        _ => None,
    }
}

/// Whether `path` names an image format this previewer recognises.
pub fn is_image_path(path: &str) -> bool {
    format_of(path).is_some()
}

/// Loads the before and after sides of `path` for `scope`, returning `None`
/// when `path` is not a recognised image or neither side can be read.
pub fn load(repo: &str, scope: &Scope, path: &str) -> Option<ImageDiff> {
    let format = format_of(path)?;

    let (before_raw, after_raw) = match scope {
        Scope::WorkingTree => (git_show(repo, "HEAD", path), read_working_file(repo, path)),
        Scope::Branch { base } => {
            let base_ref = merge_base(repo, base).unwrap_or_else(|| base.clone());
            (
                git_show(repo, &base_ref, path),
                git_show(repo, "HEAD", path),
            )
        }
        Scope::Commit { sha } => (
            git_show(repo, &format!("{sha}^"), path),
            git_show(repo, sha, path),
        ),
    };

    let before = before_raw.map(|raw| build_side(format, raw));
    let after = after_raw.map(|raw| build_side(format, raw));

    if before.is_none() && after.is_none() {
        return None;
    }

    Some(ImageDiff { before, after })
}

/// Builds an [`ImageSide`] from raw file bytes, converting to PNG when needed.
fn build_side(format: &'static str, raw: Vec<u8>) -> ImageSide {
    let bytes = raw.len();

    if format == "PNG" {
        let dims = png_dimensions(&raw);
        let valid_png = dims.is_some();
        let png_bytes = if !valid_png {
            None
        } else if dims.is_some_and(|(w, h)| w > 1024 || h > 1024) {
            // Downscale very large PNGs if ImageMagick is installed; otherwise
            // send the original PNG so preview still works without extra tools.
            convert_with_magick(&raw).or(Some(raw))
        } else {
            Some(raw)
        };
        let (png, kitty_id) = match png_bytes {
            Some(data) => {
                let id = crate::tui::kitty::dynamic_id(&data);
                (Some(Arc::<[u8]>::from(data)), id)
            }
            None => (None, 0),
        };
        return ImageSide {
            format,
            bytes,
            width: dims.map(|(w, _)| w),
            height: dims.map(|(_, h)| h),
            png,
            kitty_id,
        };
    }

    let converted = if format == "SVG" {
        convert_svg_with_rsvg(&raw)
    } else {
        convert_with_magick(&raw)
    };

    match converted {
        Some(png_data) => {
            let dims = png_dimensions(&png_data);
            let id = crate::tui::kitty::dynamic_id(&png_data);
            ImageSide {
                format,
                bytes,
                width: dims.map(|(w, _)| w),
                height: dims.map(|(_, h)| h),
                png: Some(Arc::<[u8]>::from(png_data)),
                kitty_id: id,
            }
        }
        None => ImageSide {
            format,
            bytes,
            width: None,
            height: None,
            png: None,
            kitty_id: 0,
        },
    }
}

/// Reads `(width, height)` from a PNG IHDR chunk without external crates.
pub fn png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    // 8-byte PNG signature + 4-byte length + 4-byte "IHDR" + 4-byte W + 4-byte H
    let header = data.get(..24)?;
    if header.get(..8) != Some(b"\x89PNG\r\n\x1a\n".as_slice()) {
        return None;
    }
    if header.get(12..16) != Some(b"IHDR".as_slice()) {
        return None;
    }
    let w = u32::from_be_bytes([header[16], header[17], header[18], header[19]]);
    let h = u32::from_be_bytes([header[20], header[21], header[22], header[23]]);
    if w == 0 || h == 0 {
        return None;
    }
    Some((w, h))
}

/// Formats a byte count cleanly for image metadata headers.
pub fn format_bytes(n: usize) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    }
}

fn read_working_file(repo: &str, path: &str) -> Option<Vec<u8>> {
    let full = Path::new(repo).join(path);
    let meta = std::fs::metadata(&full).ok()?;
    if !meta.is_file() || meta.len() as usize > MAX_IMAGE_BYTES {
        return None;
    }
    std::fs::read(full).ok()
}

fn merge_base(repo: &str, base: &str) -> Option<String> {
    let out = Command::new("git")
        .args(["-C", repo, "merge-base", base, "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8(out.stdout).ok()?;
    let trimmed = sha.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn git_show(repo: &str, rev: &str, path: &str) -> Option<Vec<u8>> {
    let spec = format!("{rev}:{path}");
    let out = Command::new("git")
        .args(["-C", repo, "show", &spec])
        .output()
        .ok()?;
    if !out.status.success() || out.stdout.is_empty() || out.stdout.len() > MAX_IMAGE_BYTES {
        return None;
    }
    Some(out.stdout)
}

fn convert_svg_with_rsvg(svg: &[u8]) -> Option<Vec<u8>> {
    let max = MAX_PREVIEW_PX.to_string();
    let mut child = Command::new("rsvg-convert")
        .args(["-w", &max, "-h", &max, "--keep-aspect-ratio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(svg);
    }
    let out = child.wait_with_output().ok()?;
    (out.status.success() && png_dimensions(&out.stdout).is_some()).then_some(out.stdout)
}

fn convert_with_magick(raw: &[u8]) -> Option<Vec<u8>> {
    let resize = format!("{MAX_PREVIEW_PX}x{MAX_PREVIEW_PX}>");
    let mut child = Command::new("magick")
        .args(["-", "-resize", &resize, "PNG32:-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(raw);
    }
    let out = child.wait_with_output().ok()?;
    (out.status.success() && png_dimensions(&out.stdout).is_some()).then_some(out.stdout)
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

    #[test]
    fn recognises_common_image_extensions_case_insensitively() {
        assert_eq!(format_of("assets/logo.png"), Some("PNG"));
        assert_eq!(format_of("assets/LOGO.PNG"), Some("PNG"));
        assert_eq!(format_of("icon.svg"), Some("SVG"));
        assert_eq!(format_of("photo.jpeg"), Some("JPEG"));
        assert_eq!(format_of("banner.webp"), Some("WebP"));
        assert_eq!(format_of("src/main.rs"), None);
        assert_eq!(format_of("Makefile"), None);
    }

    #[test]
    fn parses_png_dimensions_from_ihdr_and_rejects_non_png() {
        let mut fake_png = Vec::new();
        fake_png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        fake_png.extend_from_slice(&13u32.to_be_bytes());
        fake_png.extend_from_slice(b"IHDR");
        fake_png.extend_from_slice(&32u32.to_be_bytes());
        fake_png.extend_from_slice(&48u32.to_be_bytes());

        assert_eq!(png_dimensions(&fake_png), Some((32, 48)));
        assert_eq!(png_dimensions(b"not a png"), None);
        assert_eq!(png_dimensions(&fake_png[..12]), None);
    }

    #[test]
    fn formats_byte_counts_cleanly() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
    }

    #[test]
    fn build_side_keeps_valid_png_payload_and_assigns_dynamic_id() {
        let png = include_bytes!("../../../line-shared/assets/agents/claude.png").to_vec();
        let side = build_side("PNG", png);
        assert_eq!(side.format, "PNG");
        assert_eq!(side.width, Some(32));
        assert_eq!(side.height, Some(32));
        assert!(side.png.is_some());
        assert!(side.kitty_id >= 1000);
    }
}
