// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Modes that depend on the process umask.
//!
//! The umask is process-wide, so these checks live in a test binary of their
//! own, in one test function that sets each umask in turn and restores the
//! original when it returns or panics.
#![cfg(unix)]

use nix::sys::stat::{umask, Mode};
use openjd_expr::format_string::FormatString;
use openjd_model::job::EmbeddedFile;
use openjd_model::symbol_table::SymbolTable;
use openjd_model::types::FileType;
use openjd_sessions::embedded_files::{EmbeddedFiles, EmbeddedFilesScope};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Sets the umask back to the one it holds when it is dropped.
struct RestoreUmask(Mode);

impl Drop for RestoreUmask {
    fn drop(&mut self) {
        umask(self.0);
    }
}

/// A named embedded file with the given `filename`, `data`, and `runnable`
/// value.
fn embedded_file_with_filename_and_runnable(
    name: &str,
    filename: &str,
    data: Option<&str>,
    runnable: bool,
) -> EmbeddedFile {
    EmbeddedFile {
        name: name.to_string(),
        file_type: FileType::Text,
        filename: Some(filename.to_string()),
        data: data.map(|d| FormatString::new(d).unwrap()),
        runnable: Some(runnable),
        end_of_line: None,
    }
}

/// The permission bits of `path`.
fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Materialize a named file without `data`, one with `data`, and a runnable
/// one with `data`, and return their modes in that order.
fn materialized_modes() -> [u32; 3] {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(
        &[
            embedded_file_with_filename_and_runnable("empty", "empty.txt", None, false),
            embedded_file_with_filename_and_runnable("data", "data.txt", Some("data"), false),
            embedded_file_with_filename_and_runnable(
                "script",
                "script.txt",
                Some("#!/bin/sh"),
                true,
            ),
        ],
        &mut st,
    )
    .unwrap();
    ef.write_file_contents(&st, None).unwrap();
    ["empty", "data", "script"].map(|name| mode_of(&tmp.path().join(format!("{name}.txt"))))
}

/// A named file without `data` gets the creation mode 0o666 less the umask,
/// and a file with `data` gets exactly 0o600, or 0o700 when it is runnable,
/// whatever the umask. Under a umask that clears owner read, a cross-user
/// `TempDir::new`, and a cross-user materialization of a named file without
/// `data`, succeed on Linux and are refused on other POSIX platforms.
#[test]
fn materialized_files_and_a_cross_user_temp_dir_under_changed_umasks() {
    let _restore = RestoreUmask(umask(Mode::empty()));

    assert_eq!(materialized_modes(), [0o666, 0o600, 0o700], "umask 0o000");

    umask(Mode::from_bits_truncate(0o027));
    assert_eq!(materialized_modes(), [0o640, 0o600, 0o700], "umask 0o027");

    // A umask that clears owner read gives `TempDir::new` a directory the
    // process cannot read (0o777 less 0o477 is 0o300). Linux opens it with
    // `O_PATH` for the cross-user group and mode change, which needs no read
    // permission. Other POSIX platforms open it read-only, so the change
    // fails there unless the process can bypass permission checks. The
    // parent is created first, under a umask that keeps it readable.
    let parent = tempfile::TempDir::new().unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = openjd_sessions::session_user::PosixSessionUser::new(
        "openjd-test-user-not-the-process-user",
        Some(&group.name),
    );
    umask(Mode::from_bits_truncate(0o477));
    let result = openjd_sessions::TempDir::new(Some(parent.path()), Some("t-"), Some(&user));
    umask(Mode::from_bits_truncate(0o022));
    if cfg!(target_os = "linux") {
        let directory = result.unwrap();
        assert_eq!(mode_of(directory.path()), 0o770);
    } else if nix::unistd::geteuid().is_root() {
        eprintln!("skipping the read-only open check: root bypasses permission checks");
    } else {
        match result {
            Err(openjd_sessions::SessionError::PathPermissions { reason, .. }) => assert_eq!(
                reason,
                format!(
                    "Could not open path without following symbolic links (error: {})",
                    std::io::Error::from_raw_os_error(nix::libc::EACCES)
                )
            ),
            other => panic!("unexpected result: {other:?}"),
        }
        // Let the temporary directory's cleanup list the directory.
        for entry in fs::read_dir(parent.path()).unwrap() {
            fs::set_permissions(entry.unwrap().path(), fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    // Under the same umask, a cross-user materialization creates a named
    // file without `data` with mode 0o200 (0o666 less 0o477), which the
    // process cannot read. Linux opens it with `O_PATH` for the group and
    // mode change, which needs no read permission. Other POSIX platforms
    // open it read-only, so the change fails there with
    // `SessionError::EmbeddedFile`, unless the process can bypass permission
    // checks. The target directory is created first, under a umask that
    // keeps it readable, because the files directory anchor needs to read
    // it.
    let files = tempfile::TempDir::new().unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        files.path().to_path_buf(),
        "test-session",
    )
    .with_user(Some(std::sync::Arc::new(user)));
    let mut st = SymbolTable::new();
    umask(Mode::from_bits_truncate(0o477));
    let result = ef
        .allocate_file_paths(
            &[embedded_file_with_filename_and_runnable(
                "empty",
                "empty.txt",
                None,
                false,
            )],
            &mut st,
        )
        .and_then(|()| ef.write_file_contents(&st, None));
    umask(Mode::from_bits_truncate(0o022));
    let path = files.path().join("empty.txt");
    if cfg!(target_os = "linux") {
        result.unwrap();
        assert_eq!(mode_of(&path), 0o660);
    } else if nix::unistd::geteuid().is_root() {
        eprintln!("skipping the read-only open check: root bypasses permission checks");
    } else {
        let error = result.unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "Failed to write embedded file 'empty': could not open '{}' for the cross-user group and mode change: {}",
                path.display(),
                std::io::Error::from_raw_os_error(nix::libc::EACCES)
            )
        );
        assert!(
            matches!(error, openjd_sessions::SessionError::EmbeddedFile { .. }),
            "{error}"
        );
        assert_eq!(mode_of(&path), 0o200);
    }
}
