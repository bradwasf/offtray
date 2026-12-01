//! Embeds the production build of the web UI (`apps/web/dist`) into the
//! binary. Without a build (no `index.html` there), a small placeholder page
//! is embedded instead, so `cargo build` works without Node.
//!
//! Generates `$OUT_DIR/web_assets.rs` with:
//! - `BUNDLED: bool`
//! - `ASSETS: &[(&str, &[u8])]`, paths relative to the dist directory with
//!   `/` separators.
//!
//! Only regular files are embedded (no symlinks, no dotfiles, no source
//! maps), so nothing outside the dist directory can end up in the binary.

// Cargo build-script directives are printed to stdout.
#![allow(clippy::print_stdout)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let dist = manifest.join("../../apps/web/dist");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/placeholder.html");
    println!("cargo:rerun-if-changed={}", dist.display());

    let mut files = Vec::new();
    let bundled = dist.join("index.html").is_file();
    if bundled {
        collect(&dist, &dist, &mut files);
        files.sort();
    }

    let mut out = String::new();
    let _ = writeln!(out, "pub const BUNDLED: bool = {bundled};");
    out.push_str("pub static ASSETS: &[(&str, &[u8])] = &[\n");
    if bundled {
        for (rel, abs) in &files {
            let _ = writeln!(out, "    ({rel:?}, include_bytes!({abs:?})),");
        }
    } else {
        let placeholder = manifest.join("src/placeholder.html");
        let _ = writeln!(
            out,
            "    (\"index.html\", include_bytes!({:?})),",
            placeholder.display().to_string()
        );
    }
    out.push_str("];\n");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default());
    if let Err(e) = std::fs::write(out_dir.join("web_assets.rs"), out) {
        println!("cargo:warning=could not write web_assets.rs: {e}");
        std::process::exit(1);
    }
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with('.') || name.to_ascii_lowercase().ends_with(".map") {
            continue;
        }
        // `file_type` does not follow symlinks: links are skipped.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            collect(root, &path, out);
        } else if kind.is_file() {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel: Vec<String> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            let Ok(abs) = path.canonicalize() else {
                continue;
            };
            out.push((rel.join("/"), abs.display().to_string()));
        }
    }
}
