// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Tests for embedded files — mirrors Python test_embedded_files.py

use openjd_sessions::embedded_files::*;
use std::fs;
use tempfile::TempDir;

// === TestGetSymtabEntry ===

#[test]
fn test_symtab_key_step_scope() {
    assert_eq!(symtab_key(EmbeddedFilesScope::Step, "Foo"), "Task.File.Foo");
}

#[test]
fn test_symtab_key_env_scope() {
    assert_eq!(symtab_key(EmbeddedFilesScope::Env, "Foo"), "Env.File.Foo");
}

// === TestMaterializeFilePosix ===

#[test]
fn test_writes_file() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("testfile.txt");
    let data = "some text data";

    write_embedded_file_with_options(&path, data, false, None).unwrap();

    assert!(path.exists());
    assert_eq!(fs::read_to_string(&path).unwrap(), data);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "Owner has r/w only");
    }
}

#[cfg(unix)]
#[test]
fn test_write_rejects_symlink_without_modifying_target() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let target = tmp.path().join("target.txt");
    let path = tmp.path().join("embedded.txt");
    fs::write(&target, "sensitive").unwrap();
    symlink(&target, &path).unwrap();

    let err = write_embedded_file_with_options(&path, "attacker-controlled", false, None)
        .expect_err("embedded-file writes must reject symbolic links");

    assert_eq!(err.raw_os_error(), Some(nix::libc::ELOOP));
    assert_eq!(fs::read_to_string(&target).unwrap(), "sensitive");
}

#[cfg(unix)]
#[test]
fn test_chown_rejects_symlink_without_modifying_target_permissions() {
    use openjd_sessions::session_user::PosixSessionUser;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

    let tmp = TempDir::new().unwrap();
    let target = tmp.path().join("target.txt");
    let path = tmp.path().join("embedded.txt");
    fs::write(&target, "sensitive").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&target, &path).unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = PosixSessionUser::new("test-user", Some(&group.name));

    let error = chown_for_user(&path, &user, false)
        .expect_err("cross-user permission changes must reject symbolic links");

    match error {
        SessionError::PathPermissions {
            path: error_path,
            reason,
        } => {
            assert_eq!(error_path, path.display().to_string());
            assert_eq!(
                reason,
                format!(
                    "Could not open path without following symbolic links (error: {})",
                    std::io::Error::from_raw_os_error(nix::libc::ELOOP)
                )
            );
        }
        other => panic!("unexpected error: {other}"),
    }
    let metadata = fs::metadata(&target).unwrap();
    assert_eq!(metadata.gid(), nix::unistd::getegid().as_raw());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
}

#[cfg(unix)]
#[test]
fn test_chown_regular_file_updates_group_and_permissions() {
    use openjd_sessions::session_user::PosixSessionUser;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("embedded.txt");
    fs::write(&path, "data").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = PosixSessionUser::new("test-user", Some(&group.name));

    chown_for_user(&path, &user, false).unwrap();

    let metadata = fs::metadata(&path).unwrap();
    assert_eq!(metadata.gid(), nix::unistd::getegid().as_raw());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o660);
}

#[cfg(target_os = "linux")]
#[test]
fn test_chown_mode_zero_file_updates_group_and_permissions() {
    use openjd_sessions::session_user::PosixSessionUser;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("embedded.txt");
    fs::write(&path, "data").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = PosixSessionUser::new("test-user", Some(&group.name));

    chown_for_user(&path, &user, false).unwrap();

    let metadata = fs::metadata(&path).unwrap();
    assert_eq!(metadata.gid(), nix::unistd::getegid().as_raw());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o660);
}

#[cfg(target_os = "linux")]
#[test]
fn test_chown_mode_zero_directory_updates_group_and_permissions() {
    use openjd_sessions::session_user::PosixSessionUser;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("embedded-dir");
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = PosixSessionUser::new("test-user", Some(&group.name));

    chown_for_user(&path, &user, true).unwrap();

    let metadata = fs::metadata(&path).unwrap();
    assert_eq!(metadata.gid(), nix::unistd::getegid().as_raw());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o770);
}

#[cfg(unix)]
#[test]
fn test_materialization_applies_cross_user_permissions() {
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use openjd_sessions::session_user::PosixSessionUser;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::Arc;

    let tmp = TempDir::new().unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = Arc::new(PosixSessionUser::new("test-user", Some(&group.name)));
    let mut files = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    )
    .with_user(Some(user));
    let file = EmbeddedFile {
        name: "cross_user".to_string(),
        file_type: FileType::Text,
        filename: Some("cross-user.txt".to_string()),
        data: Some(FormatString::new("data").unwrap()),
        runnable: None,
        end_of_line: None,
    };
    let mut symbols = SymbolTable::new();
    files.allocate_file_paths(&[file], &mut symbols).unwrap();

    files.write_file_contents(&symbols, None).unwrap();

    let metadata = fs::metadata(tmp.path().join("cross-user.txt")).unwrap();
    assert_eq!(metadata.gid(), nix::unistd::getegid().as_raw());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o660);
}

#[cfg(unix)]
#[test]
fn test_materialization_applies_cross_user_permissions_runnable() {
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use openjd_sessions::session_user::PosixSessionUser;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::Arc;

    let tmp = TempDir::new().unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = Arc::new(PosixSessionUser::new("test-user", Some(&group.name)));
    let mut files = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    )
    .with_user(Some(user));
    let file = EmbeddedFile {
        name: "cross_user_runnable".to_string(),
        file_type: FileType::Text,
        filename: Some("cross-user-runnable.sh".to_string()),
        data: Some(FormatString::new("#!/bin/sh\necho hello").unwrap()),
        runnable: Some(true),
        end_of_line: None,
    };
    let mut symbols = SymbolTable::new();
    files.allocate_file_paths(&[file], &mut symbols).unwrap();

    files.write_file_contents(&symbols, None).unwrap();

    let metadata = fs::metadata(tmp.path().join("cross-user-runnable.sh")).unwrap();
    assert_eq!(metadata.gid(), nix::unistd::getegid().as_raw());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o770);
}

/// Mirrors Python TestMaterializeFilePosix::test_writes_file uid/gid assertions.
#[cfg(unix)]
#[test]
fn test_writes_file_posix_ownership() {
    use std::os::unix::fs::MetadataExt;
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("testfile.txt");
    write_embedded_file_with_options(&path, "data", false, None).unwrap();
    let meta = fs::metadata(&path).unwrap();
    assert_eq!(
        meta.uid(),
        nix::unistd::geteuid().as_raw(),
        "File owner is this process's owner"
    );
    assert_eq!(
        meta.gid(),
        nix::unistd::getegid().as_raw(),
        "File group is this process's group"
    );
}

/// Mirrors Python TestMaterializeFilePosix::test_writes_file — full permission check.
#[cfg(unix)]
#[test]
fn test_writes_file_posix_no_group_or_other_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("testfile.txt");
    write_embedded_file_with_options(&path, "data", false, None).unwrap();
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o070, 0, "Group has no permissions");
    assert_eq!(mode & 0o007, 0, "Others have no permissions");
}

/// Mirrors Python TestMaterializeFilePosix::test_writes_file_runnable — full permission check.
#[cfg(unix)]
#[test]
fn test_writes_file_runnable_posix_ownership_and_permissions() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("testfile.sh");
    write_embedded_file_with_options(&path, "#!/bin/bash", true, None).unwrap();
    let meta = fs::metadata(&path).unwrap();
    assert_eq!(
        meta.uid(),
        nix::unistd::geteuid().as_raw(),
        "File owner is this process's owner"
    );
    assert_eq!(
        meta.gid(),
        nix::unistd::getegid().as_raw(),
        "File group is this process's group"
    );
    let mode = meta.permissions().mode();
    assert_eq!(mode & 0o700, 0o700, "Owner has r/w/x");
    assert_eq!(mode & 0o070, 0, "Group has no permissions");
    assert_eq!(mode & 0o007, 0, "Others have no permissions");
}

#[test]
fn test_truncates_file() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("testfile.txt");
    fs::write(
        &path,
        "This needs to be longer than our test data to test truncation",
    )
    .unwrap();

    let data = "some text data";
    write_embedded_file_with_options(&path, data, false, None).unwrap();

    assert_eq!(fs::read_to_string(&path).unwrap(), data);
}

#[test]
fn test_writes_file_runnable() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("testfile.sh");
    let data = "#!/bin/bash\necho hello";

    write_embedded_file_with_options(&path, data, true, None).unwrap();

    assert!(path.exists());
    assert_eq!(fs::read_to_string(&path).unwrap(), data);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "Owner has r/w/x");
    }
}

// === TestEndOfLine ===

#[test]
fn test_end_of_line_lf_only() {
    let result = convert_line_endings("line1\nline2\nline3", EndOfLine::Lf);
    assert_eq!(result, b"line1\nline2\nline3");
}

#[test]
fn test_end_of_line_lf_converts_crlf() {
    let result = convert_line_endings("line1\r\nline2\r\nline3", EndOfLine::Lf);
    assert_eq!(result, b"line1\nline2\nline3");
}

#[test]
fn test_end_of_line_crlf_converts_lf() {
    let result = convert_line_endings("line1\nline2\nline3", EndOfLine::Crlf);
    assert_eq!(result, b"line1\r\nline2\r\nline3");
}

#[test]
fn test_end_of_line_crlf_preserves_crlf() {
    let result = convert_line_endings("line1\r\nline2\r\nline3", EndOfLine::Crlf);
    assert_eq!(result, b"line1\r\nline2\r\nline3");
}

#[cfg(not(windows))]
#[test]
fn test_auto_uses_lf_on_posix() {
    let result = convert_line_endings("line1\r\nline2", EndOfLine::Auto);
    assert_eq!(result, b"line1\nline2");
}

#[test]
fn test_end_of_line_written_to_file() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("eol_test.txt");

    write_embedded_file_with_options(&path, "line1\r\nline2", false, Some(EndOfLine::Lf)).unwrap();

    let bytes = fs::read(&path).unwrap();
    assert_eq!(bytes, b"line1\nline2");
}

// === TestMaterialize::test_basic ===

#[test]
fn test_materialize_basic() {
    let tmp = TempDir::new().unwrap();

    struct FileSpec {
        name: &'static str,
        data: &'static str,
        runnable: bool,
    }

    let files = vec![
        FileSpec {
            name: "Foo",
            data: "foo's data",
            runnable: false,
        },
        FileSpec {
            name: "Bar",
            data: "bar's data",
            runnable: true,
        },
        FileSpec {
            name: "Baz",
            data: "baz's data",
            runnable: false,
        },
    ];

    for f in &files {
        let path = tmp.path().join(format!("{}.txt", f.name.to_lowercase()));
        write_embedded_file_with_options(&path, f.data, f.runnable, None).unwrap();

        let key = symtab_key(EmbeddedFilesScope::Env, f.name);
        assert!(key.starts_with("Env.File."));

        assert!(path.exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), f.data);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            if f.runnable {
                assert_eq!(mode & 0o777, 0o700);
            } else {
                assert_eq!(mode & 0o777, 0o600);
            }
        }
    }
}

// === TestMaterialize::test_resolves_symbols ===
// In Rust, format string resolution is handled by the session layer.
// This test verifies that write_embedded_file correctly writes pre-resolved data.

#[test]
fn test_materialize_resolved_data() {
    let tmp = TempDir::new().unwrap();

    let foo_path = tmp.path().join("foo.txt");
    let bar_path = tmp.path().join("bar.txt");

    // Simulate resolved data (format strings already evaluated)
    let resolved = format!("Symbol\n{}\n{}", foo_path.display(), bar_path.display());

    write_embedded_file(&foo_path, &resolved).unwrap();
    write_embedded_file(&bar_path, &resolved).unwrap();

    assert_eq!(fs::read_to_string(&foo_path).unwrap(), resolved);
    assert_eq!(fs::read_to_string(&bar_path).unwrap(), resolved);
}

// === Filename is a plain string (2023-09 schema: not @fmtstring) ===

/// `{{ }}` sequences in an embedded file's `filename` are literal text —
/// never resolved as expressions — even when the referenced symbol exists
/// in the symbol table. Pins the sessions-layer half of the plain-string
/// filename contract (the model layer pins the decode half).
#[test]
fn literal_braces_in_filename_are_not_resolved() {
    use openjd_expr::format_string::FormatString;
    use openjd_expr::ExprValue;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;

    let tmp = TempDir::new().unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let file = EmbeddedFile {
        name: "f".to_string(),
        file_type: FileType::Text,
        filename: Some("literal_{{Param.X}}.txt".to_string()),
        data: Some(FormatString::new("hello").unwrap()),
        runnable: None,
        end_of_line: None,
    };
    // Param.X IS defined — a regression to format-string semantics would
    // silently resolve rather than error.
    let mut st = SymbolTable::new();
    st.set("Param.X", ExprValue::String("resolved".to_string()))
        .unwrap();

    ef.allocate_file_paths(&[file], &mut st).unwrap();
    ef.write_file_contents(&st, None).unwrap();

    let literal = tmp.path().join("literal_{{Param.X}}.txt");
    assert!(
        literal.exists(),
        "file must be created under the literal filename"
    );
    assert_eq!(fs::read_to_string(&literal).unwrap(), "hello");
    assert!(
        !tmp.path().join("literal_resolved.txt").exists(),
        "filename must not be expression-resolved"
    );
}

/// A job user that replaces a named data-bearing file with a symbolic link
/// between the two phases cannot redirect the write: `write_file_contents`
/// fails with `ELOOP` and the link's target keeps its contents.
#[cfg(unix)]
#[test]
fn named_file_with_data_rejects_symlink_through_write_file_contents() {
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let target = tmp.path().join("target.txt");
    let path = tmp.path().join("script.sh");
    fs::write(&target, "sensitive").unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let file = EmbeddedFile {
        name: "script".to_string(),
        file_type: FileType::Text,
        filename: Some("script.sh".to_string()),
        data: Some(FormatString::new("attacker-controlled").unwrap()),
        runnable: None,
        end_of_line: None,
    };
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[file], &mut st).unwrap();
    symlink(&target, &path).unwrap();

    let err = ef
        .write_file_contents(&st, None)
        .expect_err("named files with data must reject symbolic links");

    match err {
        SessionError::EmbeddedFile { name, source } => {
            assert_eq!(name, "script");
            assert_eq!(source.raw_os_error(), Some(nix::libc::ELOOP));
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(fs::read_to_string(&target).unwrap(), "sensitive");
}

/// A materializer built with `EmbeddedFiles::new` opens its directory anchor
/// in `allocate_file_paths`. Replacing the directory with a symbolic link
/// between the two phases cannot redirect the write: the data lands in the
/// original directory, and the link's target directory is unchanged.
#[cfg(unix)]
#[test]
fn direct_caller_write_ignores_a_symlink_swapped_in_after_allocation() {
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let embedded = tmp.path().join("embedded_files");
    let held = tmp.path().join("embedded_files.held");
    let victim = tmp.path().join("victim");
    fs::create_dir(&embedded).unwrap();
    fs::create_dir(&victim).unwrap();
    fs::write(victim.join("script.sh"), "victim").unwrap();
    let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, embedded.clone(), "test-session");
    let file = EmbeddedFile {
        name: "script".to_string(),
        file_type: FileType::Text,
        filename: Some("script.sh".to_string()),
        data: Some(FormatString::new("safe").unwrap()),
        runnable: None,
        end_of_line: None,
    };
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[file], &mut st).unwrap();
    fs::rename(&embedded, &held).unwrap();
    symlink(&victim, &embedded).unwrap();

    ef.write_file_contents(&st, None).unwrap();

    assert_eq!(fs::read_to_string(held.join("script.sh")).unwrap(), "safe");
    assert_eq!(
        fs::read_to_string(victim.join("script.sh")).unwrap(),
        "victim"
    );
    assert_eq!(fs::read_dir(&victim).unwrap().count(), 1);
}

/// Like `direct_caller_write_ignores_a_symlink_swapped_in_after_allocation`,
/// with a real directory moved into the files directory's place. `O_NOFOLLOW`
/// does not reject a directory, so only the anchor opened at allocation keeps
/// the write in the original directory.
#[cfg(unix)]
#[test]
fn direct_caller_write_ignores_a_directory_swapped_in_after_allocation() {
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;

    let tmp = TempDir::new().unwrap();
    let embedded = tmp.path().join("embedded_files");
    let held = tmp.path().join("embedded_files.held");
    let replacement = tmp.path().join("replacement");
    fs::create_dir(&embedded).unwrap();
    fs::create_dir(&replacement).unwrap();
    let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, embedded.clone(), "test-session");
    let file = EmbeddedFile {
        name: "script".to_string(),
        file_type: FileType::Text,
        filename: Some("script.sh".to_string()),
        data: Some(FormatString::new("safe").unwrap()),
        runnable: None,
        end_of_line: None,
    };
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[file], &mut st).unwrap();
    fs::rename(&embedded, &held).unwrap();
    fs::rename(&replacement, &embedded).unwrap();

    ef.write_file_contents(&st, None).unwrap();

    assert_eq!(fs::read_to_string(held.join("script.sh")).unwrap(), "safe");
    assert_eq!(fs::read_dir(&embedded).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn named_file_without_data_rejects_symlink() {
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let target = tmp.path().join("target.txt");
    let path = tmp.path().join("empty.txt");
    fs::write(&target, "sensitive").unwrap();
    symlink(&target, &path).unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let file = EmbeddedFile {
        name: "empty".to_string(),
        file_type: FileType::Text,
        filename: Some("empty.txt".to_string()),
        data: None,
        runnable: None,
        end_of_line: None,
    };
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[file], &mut st).unwrap();

    let err = ef
        .write_file_contents(&st, None)
        .expect_err("named files without data must reject symbolic links");

    match err {
        SessionError::EmbeddedFile { name, source } => {
            assert_eq!(name, "empty");
            assert_eq!(source.raw_os_error(), Some(nix::libc::ELOOP));
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(fs::read_to_string(&target).unwrap(), "sensitive");
}

#[cfg(unix)]
#[test]
fn named_file_without_data_rejects_fifo() {
    use nix::sys::stat::Mode;
    use nix::unistd::mkfifo;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use openjd_sessions::SessionError;

    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("empty.txt");
    mkfifo(&path, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let file = EmbeddedFile {
        name: "empty".to_string(),
        file_type: FileType::Text,
        filename: Some("empty.txt".to_string()),
        data: None,
        runnable: None,
        end_of_line: None,
    };
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[file], &mut st).unwrap();

    let error = ef
        .write_file_contents(&st, None)
        .expect_err("named files without data must reject FIFOs");

    match error {
        SessionError::EmbeddedFile { name, source } => {
            assert_eq!(name, "empty");
            assert_eq!(source.kind(), std::io::ErrorKind::InvalidInput);
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn named_file_without_data_preserves_existing_regular_file() {
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;

    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("empty.txt");
    fs::write(&path, "existing").unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let file = EmbeddedFile {
        name: "empty".to_string(),
        file_type: FileType::Text,
        filename: Some("empty.txt".to_string()),
        data: None,
        runnable: None,
        end_of_line: None,
    };
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[file], &mut st).unwrap();

    ef.write_file_contents(&st, None).unwrap();

    assert_eq!(fs::read_to_string(&path).unwrap(), "existing");
}

#[cfg(not(unix))]
#[test]
fn named_file_without_data_through_write_file_contents_creates_and_preserves() {
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;

    let tmp = TempDir::new().unwrap();
    let existing = tmp.path().join("existing.txt");
    fs::write(&existing, "existing").unwrap();
    let created = tmp.path().join("created.txt");
    let files = [
        EmbeddedFile {
            name: "existing".to_string(),
            file_type: FileType::Text,
            filename: Some("existing.txt".to_string()),
            data: None,
            runnable: None,
            end_of_line: None,
        },
        EmbeddedFile {
            name: "created".to_string(),
            file_type: FileType::Text,
            filename: Some("created.txt".to_string()),
            data: None,
            runnable: None,
            end_of_line: None,
        },
    ];
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&files, &mut st).unwrap();

    ef.write_file_contents(&st, None).unwrap();

    assert_eq!(fs::read_to_string(&existing).unwrap(), "existing");
    assert_eq!(fs::read(&created).unwrap(), b"");
}

#[cfg(unix)]
#[test]
fn named_file_without_data_preserves_mode_zero_regular_file() {
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("empty.txt");
    fs::write(&path, "existing").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let file = EmbeddedFile {
        name: "empty".to_string(),
        file_type: FileType::Text,
        filename: Some("empty.txt".to_string()),
        data: None,
        runnable: None,
        end_of_line: None,
    };
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[file], &mut st).unwrap();

    ef.write_file_contents(&st, None).unwrap();

    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o000
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "existing");
}

// === Path traversal defense-in-depth (CWE-22) ===
//
// Per spec (§6.1.1), embedded file `filename` must be a plain basename and
// the `openjd-model` crate rejects path separators at template validation
// time. These tests exercise the sessions-layer check that re-validates
// the filename before it is joined to the target directory. This check
// catches traversal strings that could reach the session layer via any
// bypass of model validation (e.g. an `EmbeddedFile` constructed directly
// rather than decoded from a validated template).

mod path_traversal {
    use super::*;
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use openjd_sessions::SessionError;

    /// Build an `EmbeddedFile` whose `filename` carries a traversal string
    /// directly, as if model validation had been bypassed.
    fn file_with_tainted_filename(name: &str, filename: &str) -> EmbeddedFile {
        EmbeddedFile {
            name: name.to_string(),
            file_type: FileType::Text,
            filename: Some(filename.to_string()),
            data: Some(FormatString::new("echo hello").unwrap()),
            runnable: None,
            end_of_line: None,
        }
    }

    fn allocate_with_tainted(value: &str) -> Result<(), SessionError> {
        let tmp = TempDir::new().unwrap();
        let mut ef = EmbeddedFiles::new(
            EmbeddedFilesScope::Step,
            tmp.path().to_path_buf(),
            "test-session",
        );
        let mut st = SymbolTable::new();
        let file = file_with_tainted_filename("evil", value);
        ef.allocate_file_paths(&[file], &mut st)
    }

    fn assert_rejects(tainted_value: &str, expected_reason_fragment: &str) {
        let err = allocate_with_tainted(tainted_value).expect_err(&format!(
            "expected rejection for tainted filename {tainted_value:?}"
        ));
        let msg = err.to_string();
        let expected_full = format!(
            "Embedded file 'evil' has unsafe filename '{tainted_value}': {expected_reason_fragment}"
        );
        assert_eq!(
            msg, expected_full,
            "error message mismatch for tainted value {tainted_value:?}"
        );
    }

    #[test]
    fn rejects_parent_dir_traversal() {
        assert_rejects("../evil.sh", "must not contain path separators");
    }

    #[test]
    fn rejects_absolute_posix_path() {
        assert_rejects("/etc/passwd", "must not contain path separators");
    }

    #[test]
    fn rejects_backslash_separator() {
        // Backslashes are rejected on all platforms — embedded file names
        // are single path components by spec.
        assert_rejects("..\\evil.sh", "must not contain path separators");
    }

    #[test]
    fn rejects_windows_absolute_path() {
        assert_rejects("C:\\Windows\\evil.exe", "must not contain path separators");
    }

    // Windows drive-relative anchors and NTFS alternate-data-stream names
    // contain a colon but no `/` or `\`, so they slip past the separator check.
    // The colon check rejects them explicitly. This is platform-specific: on
    // POSIX `:` is an ordinary filename character, so the tests only run on
    // Windows.
    #[cfg(windows)]
    #[test]
    fn rejects_windows_drive_relative() {
        assert_rejects("D:relative", "must not contain ':'");
    }

    #[cfg(windows)]
    #[test]
    fn rejects_windows_drive_relative_with_name() {
        assert_rejects("C:evil.exe", "must not contain ':'");
    }

    #[cfg(windows)]
    #[test]
    fn rejects_windows_bare_drive() {
        assert_rejects("C:", "must not contain ':'");
    }

    // NTFS alternate data stream: `script.sh:evil` opens the `evil` stream of
    // the `script.sh` file object rather than a file of that literal name.
    #[cfg(windows)]
    #[test]
    fn rejects_windows_ads_stream() {
        assert_rejects("script.sh:evil", "must not contain ':'");
    }

    // A colon is a legitimate filename character on POSIX and must be accepted
    // there — the rejection is Windows-only.
    #[cfg(unix)]
    #[test]
    fn accepts_colon_on_posix() {
        allocate_with_tainted("a:b").expect("colon filename should be accepted on POSIX");
    }

    // Windows strips trailing dots and spaces from the final path component, so
    // a name made only of dots and spaces collapses to `.`/`..` at the OS layer
    // and escapes the target directory. Any name with a separator is already
    // caught above, so only these standalone forms reach the dedicated check.
    // On POSIX they are ordinary filenames, so the tests only run on Windows.
    #[cfg(windows)]
    #[test]
    fn rejects_dotdot_trailing_space() {
        assert_rejects(".. ", "must not consist only of dots and spaces");
    }

    #[cfg(windows)]
    #[test]
    fn rejects_triple_dot() {
        assert_rejects("...", "must not consist only of dots and spaces");
    }

    #[test]
    fn rejects_nested_subdirectory() {
        assert_rejects("sub/evil.sh", "must not contain path separators");
    }

    #[test]
    fn rejects_empty_filename() {
        assert_rejects("", "must not be empty");
    }

    #[test]
    fn rejects_dot() {
        assert_rejects(".", "must not be '.'");
    }

    #[test]
    fn rejects_double_dot() {
        assert_rejects("..", "must not be '..'");
    }

    #[test]
    fn rejects_null_byte() {
        assert_rejects("evil\0.sh", "must not contain null bytes");
    }

    #[test]
    fn accepts_safe_single_component_filename() {
        // Sanity check: a safe resolved filename continues to work.
        allocate_with_tainted("safe.sh").expect("safe filename should be accepted");
    }

    #[test]
    fn accepts_filename_with_dots_in_middle() {
        // Dots in the middle of a filename are not path components.
        allocate_with_tainted("my.file.sh").expect("dotted filename should be accepted");
    }
}

// === SessionLimits: resolved-data cap and evaluation budgets (run time) ===

/// Helper for the SessionLimits tests: a Step-scope materializer over a
/// fresh temp dir with the given limits, holding one TEXT file whose
/// `data` is the given format string.
fn materialize_with_limits(
    data: &str,
    limits: openjd_sessions::SessionLimits,
) -> Result<(), openjd_sessions::SessionError> {
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;

    let tmp = TempDir::new().unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    )
    .with_limits(limits);
    let file = EmbeddedFile {
        name: "F".to_string(),
        file_type: FileType::Text,
        filename: Some("f.txt".to_string()),
        data: Some(FormatString::new(data).unwrap()),
        runnable: None,
        end_of_line: None,
    };
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[file], &mut st)?;
    ef.write_file_contents(&st, None)
}

#[test]
fn data_over_resolved_cap_rejected() {
    // §6.1.2 sets no spec limit; the cap is the caller's opt-in
    // (SessionLimits::max_resolved_data_len), enforced here at task
    // execution — the enforcement boundary — on the final resolved value.
    let limits = openjd_sessions::SessionLimits {
        max_resolved_data_len: Some(100),
        ..Default::default()
    };
    let err = materialize_with_limits("{{ 'A' * 200 }}", limits).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Failed to resolve embedded file 'F' data: resolved value is 200 characters, exceeding the maximum of 100."
    );
}

#[test]
fn data_at_resolved_cap_accepted() {
    let limits = openjd_sessions::SessionLimits {
        max_resolved_data_len: Some(100),
        ..Default::default()
    };
    materialize_with_limits("{{ 'A' * 100 }}", limits).expect("at-cap data must be accepted");
}

#[test]
fn data_over_cap_accepted_without_opt_in() {
    materialize_with_limits("{{ 'A' * 200 }}", Default::default())
        .expect("no cap by default (§6.1.2 sets no limit)");
}

#[test]
fn data_evaluation_respects_memory_budget() {
    // The evaluation memory budget bounds `data` expression evaluation
    // exactly as it bounds every other format-string evaluation.
    let limits = openjd_sessions::SessionLimits {
        max_eval_memory_bytes: Some(1000),
        ..Default::default()
    };
    let err = materialize_with_limits("{{ 'A' * 100000 }}", limits).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.starts_with("Failed to resolve embedded file 'F' data:")
            && msg.contains("exceeded limit (1000 bytes)"),
        "got: {msg}"
    );
}
