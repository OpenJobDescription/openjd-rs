// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Build script for `openjd-sessions`. When the target or the build host is
//! Unix or Windows, which covers every supported build, it builds the
//! cross-user helper binary from `src/helper/` (a separate Cargo project) for
//! the current target. Otherwise it writes an empty placeholder. Either way it
//! sets `OPENJD_HELPER_BINARY_PATH` so the crate can embed the result.

use std::path::{Path, PathBuf};

// These build-dependencies exist only so that `cargo fetch` downloads the
// helper's dependencies (see `[build-dependencies]` in Cargo.toml). Naming
// them here keeps Cargo's `unused_dependencies` lint quiet. Cargo builds every
// build-dependency before running this script either way, so this adds no
// build work.
#[cfg(unix)]
use nix as _;
#[cfg(windows)]
use windows as _;

fn copy_dir_recursive(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let dest_path = dst.join(entry.file_name());
        if ty.is_dir() {
            if entry.file_name() == "target" {
                continue;
            }
            copy_dir_recursive(&entry.path(), &dest_path);
        } else {
            std::fs::copy(entry.path(), &dest_path).unwrap();
        }
    }
}

fn main() {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let target = std::env::var("TARGET").unwrap();
    let host = std::env::var("HOST").unwrap();

    let helper_dir = manifest_dir.join("src/helper");
    let helper_out = out_dir.join("openjd_helper");

    // Rerun only when helper sources change.
    println!(
        "cargo:rerun-if-changed={}",
        helper_dir.join("Cargo.bundled.toml").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        helper_dir.join("src").display()
    );
    // `Cargo.toml` and `Cargo.lock` are untracked and usually absent (see
    // below). Cargo treats a watched path that does not exist as always
    // changed, which would rerun this script and rebuild this crate and its
    // dependents on every build. So watch them only when they exist. Creating
    // one does not by itself rerun the script; the next change to a watched
    // path does, or `cargo clean -p openjd-sessions`.
    for optional in ["Cargo.toml", "Cargo.lock"] {
        let path = helper_dir.join(optional);
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }

    let is_unix = target.contains("linux") || target.contains("unix") || cfg!(unix);
    let is_windows = target.contains("windows") || cfg!(windows);

    if is_unix || is_windows {
        // Copy the helper source tree into OUT_DIR so we never write into the
        // source tree. The manifest is stored as `Cargo.bundled.toml` so that
        // cargo doesn't treat src/helper/ as a separate crate during packaging
        // (its check matches the literal filename `Cargo.toml`).
        let build_src = out_dir.join("helper_src");
        copy_dir_recursive(&helper_dir, &build_src);

        // Derive OUT_DIR's `Cargo.toml` from whichever manifest the *current*
        // source tree treats as canonical. The source convention is exactly
        // one of:
        //   (a) `Cargo.bundled.toml` only — the default (`Cargo.toml` is in
        //       `.gitignore`); this is what release builds and CI use.
        //   (b) `Cargo.toml` only or both — local dev where someone copied
        //       `Cargo.bundled.toml` to `Cargo.toml` for IDE tooling.
        //
        // `copy_dir_recursive` is additive: it does not delete files in the
        // destination that are absent from the source. When `target/` is
        // restored from a CI cache, OUT_DIR may contain a `Cargo.toml` left
        // over from a previous build whose `Cargo.bundled.toml` had a
        // different feature set. To prevent that stale file from being used
        // (which produced E0432 "could not find … in System" for new
        // `windows` crate features in the Cross-User Windows job), we
        // unconditionally reset OUT_DIR's `Cargo.toml` here:
        //   - If the source has its own `Cargo.toml`, OUT_DIR's copy is
        //     already current via the recursive copy above; nothing to do.
        //   - Otherwise, drop any stale OUT_DIR `Cargo.toml` and rename
        //     `Cargo.bundled.toml` into place.
        let manifest_in_build = build_src.join("Cargo.toml");
        let source_has_cargo_toml = helper_dir.join("Cargo.toml").exists();
        if !source_has_cargo_toml {
            // Remove any stale OUT_DIR Cargo.toml from a previous build's cache.
            let _ = std::fs::remove_file(&manifest_in_build);
            let bundled = build_src.join("Cargo.bundled.toml");
            std::fs::rename(&bundled, &manifest_in_build)
                .expect("Failed to rename Cargo.bundled.toml to Cargo.toml");
        }

        // The nested build's target tree sits under OUT_DIR, which is itself
        // deep in the caller's target tree, and on Windows a path in it can
        // pass the 260-character MAX_PATH, so link.exe fails with LNK1104. A
        // one-letter target directory keeps those paths shorter, and so does
        // leaving out `--target` for a Windows build whose target is the
        // host, which drops the target triple from every path in the nested
        // tree. Other builds keep `--target`, so the caller's rustflags reach
        // only the helper and not its build scripts and proc macros: a Linux
        // `-C target-feature=+crt-static` cannot build a proc macro.
        let helper_target_dir = out_dir.join("h");
        let untargeted_build = target == host && target.contains("windows");
        let mut cmd = std::process::Command::new("cargo");
        cmd.args([
            "build",
            "--release",
            "--manifest-path",
            &manifest_in_build.to_string_lossy(),
            "--target-dir",
            &helper_target_dir.to_string_lossy(),
        ]);
        if !untargeted_build {
            cmd.args(["--target", &target]);
        } else {
            // An inherited CARGO_BUILD_TARGET would put the binary under
            // `<target>/release/` after all.
            cmd.env_remove("CARGO_BUILD_TARGET");
        }
        // In offline build environments, network access is disabled after
        // dependencies are fetched. The helper's deps are in CARGO_HOME
        // because openjd-sessions declares them as [build-dependencies].
        // Pass --offline so the nested cargo doesn't attempt index updates.
        if std::env::var("CARGO_NET_OFFLINE")
            .map(|v| v == "1" || v == "true")
            .unwrap_or(false)
        {
            cmd.arg("--offline");
        }
        // Under cargo-fuzz (`--cfg fuzzing`) the inherited rustflags add
        // sanitizer-coverage instrumentation whose runtime only the fuzz
        // binary links, so the helper fails to link. The helper runs as a
        // separate process and is never fuzzed: build it uninstrumented.
        if std::env::var_os("CARGO_CFG_FUZZING").is_some() {
            cmd.env_remove("CARGO_ENCODED_RUSTFLAGS")
                .env_remove("RUSTFLAGS");
        }
        let binary_name = if is_windows {
            "openjd_helper.exe"
        } else {
            "openjd_helper"
        };
        // Without `--target`, Cargo writes to `release/`, unless a
        // `build.target` in the Cargo configuration names the host, which
        // writes to `<target>/release/`. Remove both before building, so that
        // the one found afterwards is from this build.
        let untargeted = helper_target_dir.join("release").join(binary_name);
        let targeted = helper_target_dir
            .join(&target)
            .join("release")
            .join(binary_name);
        let _ = std::fs::remove_file(&untargeted);
        let _ = std::fs::remove_file(&targeted);
        let status = cmd.status().expect("Failed to run cargo for helper binary");
        assert!(status.success(), "Helper binary compilation failed");

        let built = if untargeted_build && untargeted.exists() {
            untargeted
        } else {
            targeted
        };
        std::fs::copy(&built, &helper_out).expect("Failed to copy helper binary");

        println!(
            "cargo:rustc-env=OPENJD_HELPER_BINARY_PATH={}",
            built.display()
        );
    } else {
        std::fs::write(&helper_out, b"").expect("Failed to write placeholder");
        println!(
            "cargo:rustc-env=OPENJD_HELPER_BINARY_PATH={}",
            helper_out.display()
        );
    }
}
