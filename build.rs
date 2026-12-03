//! Stamps the commit a build was made from, so `symgraph --version` can tell
//! two builds of the same CalVer apart (`2026.11.29+9ed479c`).
//!
//! The version in `Cargo.toml` changes only at release, so a binary built from
//! `main` today and one built last week print the same number. That hid a
//! stale `~/.cargo/bin/symgraph` whose embedded skill predated the change
//! being installed.
//!
//! Nothing is stamped for a release build (HEAD exactly at a `v*` tag, or a
//! GitHub Actions tag build) or outside a git checkout (a crates.io package, a
//! Homebrew source tarball): those print the plain version.

use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Re-run when `git_path` (as `git rev-parse --git-path` resolves it) changes.
/// Only paths that exist are watched: cargo treats a missing one as changed
/// and would re-run this script, and rebuild the crate, on every build.
fn watch(git_path: &str) {
    if let Some(path) = git(&["rev-parse", "--git-path", git_path])
        && Path::new(&path).exists()
    {
        println!("cargo::rerun-if-changed={path}");
    }
}

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=GITHUB_REF_TYPE");
    let Some(commit) = git(&["rev-parse", "--short", "HEAD"]) else {
        return; // not a git checkout
    };
    watch("HEAD");
    watch("packed-refs");
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
        watch(&branch);
    }
    let tag_build = std::env::var("GITHUB_REF_TYPE").is_ok_and(|t| t == "tag");
    let at_tag = git(&[
        "describe",
        "--exact-match",
        "--tags",
        "--match",
        "v*",
        "HEAD",
    ])
    .is_some();
    if !tag_build && !at_tag {
        println!("cargo::rustc-env=SYMGRAPH_BUILD_COMMIT={commit}");
    }
}
