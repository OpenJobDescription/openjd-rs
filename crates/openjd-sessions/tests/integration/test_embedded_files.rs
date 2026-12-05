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
fn test_write_rejects_a_symbolic_link_without_modifying_its_target() {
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

/// The public write functions protect only the final path component: a
/// symbolic link to a directory earlier in the path is followed.
#[cfg(unix)]
#[test]
fn test_write_follows_a_symbolic_link_in_the_parent_directory() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let real = tmp.path().join("real");
    let link = tmp.path().join("link");
    fs::create_dir(&real).unwrap();
    symlink(&real, &link).unwrap();

    write_embedded_file_with_options(&link.join("embedded.txt"), "data", false, None).unwrap();

    assert_eq!(
        fs::read_to_string(real.join("embedded.txt")).unwrap(),
        "data"
    );
}

/// The public write functions open the path as `open(2)` does, so creating a
/// file needs write and search permission on the parent directory and no
/// read permission. Root bypasses permission checks, so the test skips
/// itself when the process runs as root.
#[cfg(unix)]
#[test]
fn test_write_creates_a_file_in_a_directory_without_read_permission() {
    use std::os::unix::fs::PermissionsExt;

    if nix::unistd::geteuid().is_root() {
        eprintln!(
            "skipping: root bypasses permission checks, so the directory's mode cannot fail the write"
        );
        return;
    }
    let tmp = TempDir::new().unwrap();
    let directory = tmp.path().join("write-and-search-only");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o300)).unwrap();
    let path = directory.join("embedded.txt");

    let result = write_embedded_file_with_options(&path, "data", false, None);
    // Restore read permission before asserting, so a failure still leaves a
    // directory the temporary directory's cleanup can list and remove.
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();

    result.unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "data");
}

/// Creating a file needs write and search permission on the parent
/// directory: a parent with mode 0o500 (no write) or 0o600 (no search)
/// refuses the open with `EACCES`. Root bypasses permission checks, so the
/// test skips itself when the process runs as root.
#[cfg(unix)]
#[test]
fn test_write_needs_write_and_search_permission_on_the_parent_directory() {
    use std::os::unix::fs::PermissionsExt;

    if nix::unistd::geteuid().is_root() {
        eprintln!(
            "skipping: root bypasses permission checks, so the directory's mode cannot fail the write"
        );
        return;
    }
    for mode in [0o500, 0o600] {
        let tmp = TempDir::new().unwrap();
        let directory = tmp.path().join("parent");
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(mode)).unwrap();

        let result = write_embedded_file(&directory.join("embedded.txt"), "data");
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();

        assert_eq!(
            result.unwrap_err().raw_os_error(),
            Some(nix::libc::EACCES),
            "parent mode {mode:#o}"
        );
        assert_eq!(
            fs::read_dir(&directory).unwrap().count(),
            0,
            "parent mode {mode:#o}"
        );
    }
}

/// The public write functions create the missing parent directories of the
/// path before they open it.
#[test]
fn test_write_creates_missing_parent_directories() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("missing/nested/embedded.txt");

    write_embedded_file(&path, "data").unwrap();

    assert_eq!(fs::read_to_string(&path).unwrap(), "data");
}

/// `write_embedded_file` writes a file that is not runnable: on POSIX it
/// gets mode 0o600 exactly, whether the path is new or an existing file with
/// a wider mode, which it truncates.
#[cfg(unix)]
#[test]
fn test_write_embedded_file_writes_mode_0o600() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let new_path = tmp.path().join("new.txt");
    let existing_path = tmp.path().join("existing.txt");
    fs::write(&existing_path, "longer existing contents").unwrap();
    fs::set_permissions(&existing_path, fs::Permissions::from_mode(0o755)).unwrap();

    for path in [&new_path, &existing_path] {
        write_embedded_file(path, "data").unwrap();

        assert_eq!(fs::read_to_string(path).unwrap(), "data", "{path:?}");
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o7777,
            0o600,
            "{path:?}"
        );
    }
}

/// A path whose final component is empty, `.`, or `..` names no file, so the
/// public write functions reject it before touching the disk.
#[cfg(unix)]
#[test]
fn test_write_rejects_a_path_without_a_file_name() {
    let tmp = TempDir::new().unwrap();
    let missing = tmp.path().join("missing");
    let paths = [
        std::path::PathBuf::from("/"),
        std::path::PathBuf::from(format!("{}/", missing.display())),
        std::path::PathBuf::from(format!("{}/.", missing.display())),
        std::path::PathBuf::from(format!("{}/..", missing.display())),
    ];

    for path in paths {
        let error = write_embedded_file(&path, "data").unwrap_err();

        assert_eq!(
            error.kind(),
            std::io::ErrorKind::InvalidInput,
            "{}",
            path.display()
        );
        assert_eq!(
            error.to_string(),
            format!("embedded-file path '{}' has no file name", path.display())
        );
    }
    assert!(!missing.exists());
}

/// A FIFO with a reader at the final component opens without blocking and is
/// then rejected before anything is written to it.
#[cfg(unix)]
#[test]
fn test_write_rejects_a_fifo_with_a_reader() {
    use std::os::unix::fs::OpenOptionsExt;

    let tmp = TempDir::new().unwrap();
    let fifo = tmp.path().join("embedded.txt");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
    let mut reader = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NONBLOCK)
        .open(&fifo)
        .unwrap();

    let error = write_embedded_file(&fifo, "secret-data").unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(
        error.to_string(),
        "embedded-file path is not a regular file"
    );
    assert!(read_available(&mut reader).is_empty());
}

/// A FIFO without a reader fails the open with `ENXIO` instead of blocking.
#[cfg(unix)]
#[test]
fn test_write_does_not_block_on_a_fifo_without_a_reader() {
    use std::sync::mpsc;
    use std::time::Duration;

    let tmp = TempDir::new().unwrap();
    let fifo = tmp.path().join("embedded.txt");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let result = write_embedded_file(&fifo, "data");
        // A failed send means the receiver timed out and the test has already
        // failed, so the send result cannot change the outcome.
        sender.send(result).ok();
    });

    let error = receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("writing to a FIFO must not block")
        .unwrap_err();

    assert_eq!(error.raw_os_error(), Some(nix::libc::ENXIO));
}

/// A FIFO without a reader that the process may not write, such as one
/// another user made with mode 0o644, fails the open at once with `EACCES`,
/// because the permission check comes before the check for a reader, and the
/// FIFO keeps its mode. The test makes the FIFO itself with mode 0o444. Root
/// bypasses permission checks, so the test skips itself as root.
#[cfg(unix)]
#[test]
fn test_write_does_not_block_on_a_fifo_it_may_not_write() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc;
    use std::time::Duration;

    if nix::unistd::geteuid().is_root() {
        eprintln!("skipping: root bypasses permission checks, so it may write the FIFO");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let fifo = tmp.path().join("embedded.txt");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::from_bits_truncate(0o444)).unwrap();
    fs::set_permissions(&fifo, fs::Permissions::from_mode(0o444)).unwrap();
    let (sender, receiver) = mpsc::channel();
    let path = fifo.clone();
    std::thread::spawn(move || {
        let result = write_embedded_file(&path, "data");
        // A failed send means the receiver timed out and the test has already
        // failed, so the send result cannot change the outcome.
        sender.send(result).ok();
    });

    let error = receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("writing to a FIFO must not block")
        .unwrap_err();

    assert_eq!(error.raw_os_error(), Some(nix::libc::EACCES));
    assert_eq!(
        fs::symlink_metadata(&fifo).unwrap().permissions().mode() & 0o777,
        0o444
    );
}

/// An existing directory at the final component is rejected, and nothing is
/// written into it. On Linux the open itself fails with `EISDIR`.
#[cfg(unix)]
#[test]
fn test_write_rejects_a_directory_at_the_final_component() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("embedded.txt");
    fs::create_dir(&path).unwrap();

    let error = write_embedded_file(&path, "data").unwrap_err();

    #[cfg(target_os = "linux")]
    assert_eq!(error.raw_os_error(), Some(nix::libc::EISDIR));
    #[cfg(not(target_os = "linux"))]
    drop(error);
    assert!(fs::metadata(&path).unwrap().is_dir());
    assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
}

/// An existing socket at the final component is rejected and stays a
/// socket. On Linux the open itself fails with `ENXIO`.
#[cfg(unix)]
#[test]
fn test_write_rejects_a_socket_at_the_final_component() {
    use std::os::unix::fs::FileTypeExt;

    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("embedded.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();

    let error = write_embedded_file(&path, "data").unwrap_err();

    #[cfg(target_os = "linux")]
    assert_eq!(error.raw_os_error(), Some(nix::libc::ENXIO));
    #[cfg(not(target_os = "linux"))]
    drop(error);
    assert!(fs::symlink_metadata(&path).unwrap().file_type().is_socket());
}

/// A device at the final component opens, and is then rejected as not a
/// regular file.
#[cfg(unix)]
#[test]
fn test_write_rejects_a_device_at_the_final_component() {
    let error = write_embedded_file(std::path::Path::new("/dev/null"), "data").unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(
        error.to_string(),
        "embedded-file path is not a regular file"
    );
}

/// Only a final component that is empty, `.`, or `..` names no file: one
/// that merely ends in a dot, such as `foo.`, is written.
#[cfg(unix)]
#[test]
fn test_write_accepts_a_final_component_that_ends_in_a_dot() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("dir").join("foo.");

    write_embedded_file(&path, "data").unwrap();

    assert_eq!(fs::read_to_string(&path).unwrap(), "data");
}

/// The public write functions resolve a relative path against the current
/// directory, as `open(2)` does. The path leaves the current directory with
/// `..`, comes back by the directory's name, then climbs to `/` and descends
/// to the temporary directory. The test does not change the current
/// directory, which the other tests in this binary share.
#[cfg(unix)]
#[test]
fn test_write_resolves_a_relative_path_against_the_current_directory() {
    use std::path::{Component, PathBuf};

    let current = fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
    let tmp = TempDir::new().unwrap();
    let target = fs::canonicalize(tmp.path()).unwrap();
    let mut relative = PathBuf::from("..");
    relative.push(current.file_name().expect("the current directory is not /"));
    for _ in current.components().skip(1) {
        relative.push("..");
    }
    for component in target.components() {
        if let Component::Normal(name) = component {
            relative.push(name);
        }
    }
    relative.push("sub");
    relative.push("relative.txt");
    assert!(relative.is_relative());

    write_embedded_file(&relative, "relative").unwrap();

    assert_eq!(
        fs::read_to_string(target.join("sub").join("relative.txt")).unwrap(),
        "relative"
    );
}

/// Creating a file at a relative path whose parent is the current directory
/// needs write and search permission on that directory and no read
/// permission, so it succeeds with the current directory at mode 0o300. The
/// current directory is process-wide, so this re-executes itself as a child
/// whose current directory is the mode-0o300 directory, isolating the change
/// from the other tests in this binary. Root bypasses permission checks, so
/// the test skips itself as root.
#[cfg(unix)]
#[test]
fn test_write_resolves_a_relative_path_into_an_unreadable_current_directory() {
    use std::os::unix::fs::PermissionsExt;

    const CHILD_MARKER: &str = "OPENJD_TEST_CHILD_WRITES_IN_AN_UNREADABLE_CURRENT_DIRECTORY";
    const TEST_NAME: &str =
        "test_embedded_files::test_write_resolves_a_relative_path_into_an_unreadable_current_directory";

    if nix::unistd::geteuid().is_root() {
        eprintln!("skipping: root bypasses permission checks, so the current directory's mode cannot fail the write");
        return;
    }

    if std::env::var_os(CHILD_MARKER).is_some() {
        // Child: the current directory is the write-and-search-only directory
        // the parent set. A relative path's parent is the current directory,
        // which `open(2)` resolves without reading.
        write_embedded_file(std::path::Path::new("relative.txt"), "data")
            .expect("relative write into a write-and-search-only current directory");
        assert_eq!(fs::read_to_string("relative.txt").unwrap(), "data");
        return;
    }

    // Parent: create the mode-0o300 directory and re-execute this one test in
    // it. The child writes `relative.txt` beneath it.
    let tmp = TempDir::new().unwrap();
    let directory = tmp.path().join("write-and-search-only");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o300)).unwrap();

    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST_NAME, "--nocapture"])
        .current_dir(&directory)
        .env(CHILD_MARKER, "1")
        .status()
        .unwrap();

    // Restore read permission so the temporary directory's cleanup can list
    // it, and so the parent can read what the child wrote.
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(status.success(), "re-executed child failed: {status}");
    assert_eq!(
        fs::read_to_string(directory.join("relative.txt")).unwrap(),
        "data"
    );
}

/// The cross-user permission change opens its path relative to the current
/// directory (`AT_FDCWD`), as `open(2)` does, and so needs no read
/// permission on the current directory. With the current directory at mode
/// 0o300, `chown_for_user` changes a file named by an absolute path and one
/// named by a relative path, and a cross-user `TempDir::new` gets mode
/// 0o770. The current directory is process-wide, so the test re-executes
/// itself as a child whose current directory is the mode-0o300 directory.
/// Root bypasses permission checks, so the test skips itself as root.
#[cfg(unix)]
#[test]
fn test_chown_and_a_cross_user_temp_dir_resolve_paths_from_an_unreadable_current_directory() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    const CHILD_MARKER: &str =
        "OPENJD_TEST_CHILD_CHANGES_PERMISSIONS_FROM_AN_UNREADABLE_CURRENT_DIRECTORY";
    const ABSOLUTE_FILE: &str = "OPENJD_TEST_CHILD_ABSOLUTE_FILE";
    const TEMP_DIR_PARENT: &str = "OPENJD_TEST_CHILD_TEMP_DIR_PARENT";
    const TEST_NAME: &str = "test_embedded_files::test_chown_and_a_cross_user_temp_dir_resolve_paths_from_an_unreadable_current_directory";

    if nix::unistd::geteuid().is_root() {
        eprintln!("skipping: root bypasses permission checks, so the current directory's mode cannot fail the open");
        return;
    }
    let mode_of = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let user = cross_user_in_the_process_group();

    if std::env::var_os(CHILD_MARKER).is_some() {
        // Child: the current directory is the write-and-search-only
        // directory the parent set.
        let absolute = std::path::PathBuf::from(std::env::var_os(ABSOLUTE_FILE).unwrap());
        chown_for_user(&absolute, &user, false)
            .expect("chown_for_user of an absolute path from an unreadable current directory");
        chown_for_user(std::path::Path::new("relative.txt"), &user, true)
            .expect("chown_for_user of a relative path from an unreadable current directory");
        let parent = std::path::PathBuf::from(std::env::var_os(TEMP_DIR_PARENT).unwrap());
        let temp_dir =
            openjd_sessions::TempDir::new(Some(&parent), Some("cross-user-"), Some(&user))
                .expect("a cross-user TempDir::new from an unreadable current directory");
        assert_eq!(mode_of(temp_dir.path()), 0o770);
        assert_eq!(
            fs::metadata(temp_dir.path()).unwrap().gid(),
            nix::unistd::getegid().as_raw()
        );
        return;
    }

    // Parent: a file outside the current directory, named by its absolute
    // path, and a file in the mode-0o300 directory, named by a relative
    // path, both at mode 0o600.
    let tmp = TempDir::new().unwrap();
    let absolute = tmp.path().join("absolute.txt");
    fs::write(&absolute, "absolute").unwrap();
    fs::set_permissions(&absolute, fs::Permissions::from_mode(0o600)).unwrap();
    let directory = tmp.path().join("write-and-search-only");
    fs::create_dir(&directory).unwrap();
    let relative = directory.join("relative.txt");
    fs::write(&relative, "relative").unwrap();
    fs::set_permissions(&relative, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o300)).unwrap();

    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST_NAME, "--nocapture"])
        .current_dir(&directory)
        .env(CHILD_MARKER, "1")
        .env(ABSOLUTE_FILE, &absolute)
        .env(TEMP_DIR_PARENT, tmp.path())
        .output()
        .unwrap();

    // Restore read permission so the temporary directory's cleanup can list
    // it.
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "re-executed child failed: {}\nstdout:\n{stdout}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("test result: ok. 1 passed;"),
        "the child ran no test:\n{stdout}"
    );
    assert_eq!(mode_of(&absolute), 0o660);
    assert_eq!(mode_of(&relative), 0o770);
}

/// The public write functions open the whole path, as `open(2)` does, so on
/// Linux a path longer than `PATH_MAX` fails with `ENAMETOOLONG` even when
/// each component is short and the parent directory exists.
#[cfg(target_os = "linux")]
#[test]
fn test_write_rejects_a_path_longer_than_path_max() {
    use nix::sys::stat::{mkdirat, Mode};
    use std::os::unix::ffi::OsStrExt;

    let tmp = TempDir::new().unwrap();
    let path_max = usize::try_from(nix::libc::PATH_MAX).unwrap();
    // Create a chain of 200-byte directories, each with `mkdirat` beneath the
    // descriptor of the one before, so no call sees a path over PATH_MAX. The
    // chain stops while the parent's path is still shorter than PATH_MAX.
    let mut parent = tmp.path().to_path_buf();
    let mut directory = fs::File::open(tmp.path()).unwrap();
    let component = "d".repeat(200);
    while parent.as_os_str().as_bytes().len() + 1 + component.len() < path_max - 1 {
        mkdirat(&directory, component.as_str(), Mode::S_IRWXU).unwrap();
        directory = nix::fcntl::openat(
            &directory,
            component.as_str(),
            nix::fcntl::OFlag::O_RDONLY | nix::fcntl::OFlag::O_DIRECTORY,
            Mode::empty(),
        )
        .map(fs::File::from)
        .unwrap();
        parent.push(&component);
    }
    // 250 bytes is under `NAME_MAX`, for which `getconf NAME_MAX` gives 255
    // on tmpfs and xfs.
    let path = parent.join("f".repeat(250));
    assert!(path.as_os_str().as_bytes().len() > path_max);
    assert!(parent.as_os_str().as_bytes().len() < path_max - 1);

    let error = write_embedded_file(&path, "data").unwrap_err();

    assert_eq!(error.raw_os_error(), Some(nix::libc::ENAMETOOLONG));
}

/// A path that contains a NUL byte anywhere is rejected before any system
/// call, with the standard library's own error for it: `InvalidInput`, no
/// raw OS error, and the message `file name contained an unexpected NUL
/// byte`. Nothing is created, not even a missing parent directory.
#[cfg(unix)]
#[test]
fn test_write_rejects_a_path_with_a_nul_byte() {
    use std::os::unix::ffi::OsStrExt;

    let tmp = TempDir::new().unwrap();
    for suffix in [&b"/a\0b"[..], b"/sub\0/file.txt", b"/missing/a\0b"] {
        let mut bytes = tmp.path().as_os_str().as_bytes().to_vec();
        bytes.extend_from_slice(suffix);
        let path = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&bytes));
        for result in [
            write_embedded_file(&path, "data"),
            write_embedded_file_with_options(&path, "data", true, None),
        ] {
            let error = result.unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{suffix:?}");
            assert_eq!(error.raw_os_error(), None, "{suffix:?}");
            assert_eq!(
                error.to_string(),
                "file name contained an unexpected NUL byte",
                "{suffix:?}"
            );
        }
    }
    assert!(sorted_file_names(tmp.path()).is_empty());
}

/// Read what a non-blocking FIFO reader has received, stopping at end of
/// file or when nothing more is available.
#[cfg(unix)]
fn read_available(reader: &mut fs::File) -> Vec<u8> {
    use std::io::Read;

    let mut received = Vec::new();
    let mut buffer = [0u8; 64];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return received,
            Ok(n) => received.extend_from_slice(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return received,
            Err(e) => panic!("reading the FIFO failed: {e}"),
        }
    }
}

#[cfg(unix)]
#[test]
fn test_chown_rejects_a_symbolic_link_without_modifying_its_target() {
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

/// A trailing `/` or `/.` on a symbolic link must not defeat the
/// final-component `O_NOFOLLOW` rejection: `chown_for_user` on `link/` and
/// `link/.`, where `link` points at a directory, is refused, and the target
/// directory keeps its group and mode.
#[cfg(unix)]
#[test]
fn test_chown_rejects_a_symbolic_link_with_a_trailing_slash() {
    use openjd_sessions::session_user::PosixSessionUser;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = PosixSessionUser::new("test-user", Some(&group.name));
    for suffix in ["/", "/."] {
        let tmp = TempDir::new().unwrap();
        let victim = tmp.path().join("victim-dir");
        fs::create_dir(&victim).unwrap();
        let inner = victim.join("secret");
        fs::write(&inner, "x").unwrap();
        fs::set_permissions(&inner, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o700)).unwrap();
        let victim_gid_before = fs::metadata(&victim).unwrap().gid();
        let link = tmp.path().join("link");
        symlink(&victim, &link).unwrap();
        let spelled = std::path::PathBuf::from(format!("{}{suffix}", link.display()));

        let error = chown_for_user(&spelled, &user, false).unwrap_err();

        assert!(
            matches!(error, SessionError::PathPermissions { .. }),
            "suffix {suffix:?}: {error}"
        );
        let metadata = fs::metadata(&victim).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700, "{suffix:?}");
        assert_eq!(metadata.gid(), victim_gid_before, "{suffix:?}");
    }
}

/// A trailing `/` on a real directory is a legitimate way to name it:
/// `chown_for_user` on `realdir/` succeeds.
#[cfg(unix)]
#[test]
fn test_chown_accepts_a_directory_with_a_trailing_slash() {
    use openjd_sessions::session_user::PosixSessionUser;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let tmp = TempDir::new().unwrap();
    let directory = tmp.path().join("realdir");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = PosixSessionUser::new("test-user", Some(&group.name));
    let spelled = std::path::PathBuf::from(format!("{}/", directory.display()));

    chown_for_user(&spelled, &user, true).unwrap();

    let metadata = fs::metadata(&directory).unwrap();
    assert_eq!(metadata.gid(), nix::unistd::getegid().as_raw());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o770);
}

/// The session user for the cross-user tests: a user name that is not the
/// process user, in the process's effective group, which the process can
/// always give a file it owns.
#[cfg(unix)]
fn cross_user_in_the_process_group() -> openjd_sessions::session_user::PosixSessionUser {
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    openjd_sessions::session_user::PosixSessionUser::new(
        "openjd-test-user-not-the-process-user",
        Some(&group.name),
    )
}

/// `chown_for_user` rejects a path whose final component, once trailing
/// markers are removed, is `..`, before it opens anything: the component
/// before `..` can be a symbolic link that the session user controls, so
/// the directory `..` names is not one `O_NOFOLLOW` protects. That
/// directory keeps its group and mode.
#[cfg(unix)]
#[test]
fn test_chown_rejects_a_final_parent_component_without_changing_the_parent() {
    use openjd_sessions::SessionError;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let tmp = TempDir::new().unwrap();
    let parent = tmp.path().join("parent");
    fs::create_dir_all(parent.join("sub")).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let gid_before = fs::metadata(&parent).unwrap().gid();
    let user = cross_user_in_the_process_group();
    for suffix in ["/sub/..", "/sub/../", "/sub/../."] {
        let spelled = std::path::PathBuf::from(format!("{}{suffix}", parent.display()));

        let error = chown_for_user(&spelled, &user, true).unwrap_err();

        assert_eq!(
            error.to_string(),
            format!(
                "Failed to set permissions on '{0}': Invalid path (error: path '{0}' has '..' as its final component)",
                spelled.display()
            ),
            "{suffix:?}"
        );
        assert!(
            matches!(error, SessionError::PathPermissions { .. }),
            "{suffix:?}"
        );
        let metadata = fs::metadata(&parent).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700, "{suffix:?}");
        assert_eq!(metadata.gid(), gid_before, "{suffix:?}");
    }
}

/// `chown_for_user` rejects the empty path, which names nothing.
#[cfg(unix)]
#[test]
fn test_chown_rejects_the_empty_path() {
    use openjd_sessions::SessionError;

    let error = chown_for_user(
        std::path::Path::new(""),
        &cross_user_in_the_process_group(),
        false,
    )
    .unwrap_err();

    assert_eq!(
        error.to_string(),
        "Failed to set permissions on '': Invalid path (error: the path is empty)"
    );
    assert!(matches!(error, SessionError::PathPermissions { .. }));
}

/// `chown_for_user` rejects a path that contains a NUL byte before any
/// system call, and names the NUL byte in its reason.
#[cfg(unix)]
#[test]
fn test_chown_rejects_a_path_with_a_nul_byte() {
    use openjd_sessions::SessionError;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let prefix = tmp.path().join("a");
    fs::write(&prefix, "x").unwrap();
    fs::set_permissions(&prefix, fs::Permissions::from_mode(0o600)).unwrap();
    let mut bytes = prefix.as_os_str().as_bytes().to_vec();
    bytes.extend_from_slice(b"\0b");
    let path = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&bytes));

    let error = chown_for_user(&path, &cross_user_in_the_process_group(), false).unwrap_err();

    assert_eq!(
        error.to_string(),
        format!(
            "Failed to set permissions on '{}': Invalid path (error: file name contained an unexpected NUL byte)",
            path.display()
        )
    );
    assert!(matches!(error, SessionError::PathPermissions { .. }));
    assert_eq!(
        fs::metadata(&prefix).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(sorted_file_names(tmp.path()), ["a"]);
}

/// A trailing `/` on a regular file is accepted, as Python's by-path change
/// accepts it: `chown_for_user` on `file/` gives the file the session group
/// and mode 0o660 and keeps its contents.
#[cfg(unix)]
#[test]
fn test_chown_accepts_a_regular_file_with_a_trailing_slash() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("file");
    fs::write(&path, "keep").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let spelled = std::path::PathBuf::from(format!("{}/", path.display()));

    chown_for_user(&spelled, &cross_user_in_the_process_group(), false).unwrap();

    let metadata = fs::metadata(&path).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o777, 0o660);
    assert_eq!(metadata.gid(), nix::unistd::getegid().as_raw());
    assert_eq!(fs::read_to_string(&path).unwrap(), "keep");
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
fn test_chown_mode_zero_file_updates_group_and_permissions_on_linux() {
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
fn test_chown_mode_zero_directory_updates_group_and_permissions_on_linux() {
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

/// `chown_for_user` refuses a path that opens but is neither a regular file
/// nor a directory, and leaves its mode unchanged.
#[cfg(unix)]
#[test]
fn test_chown_rejects_a_fifo_without_changing_its_mode() {
    use openjd_sessions::session_user::PosixSessionUser;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let fifo = tmp.path().join("embedded.txt");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = PosixSessionUser::new("test-user", Some(&group.name));

    let error = chown_for_user(&fifo, &user, false).unwrap_err();

    assert_eq!(
        error.to_string(),
        format!(
            "Failed to set permissions on '{}': The path is neither a regular file nor a directory",
            fifo.display()
        )
    );
    assert_eq!(
        fs::symlink_metadata(&fifo).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

/// `chown_for_user` refuses a socket and a device with
/// `SessionError::PathPermissions`. On Linux the `O_PATH` open succeeds and
/// the type check gives the reason. Other POSIX platforms open the path
/// read-only, which can fail for a socket, so only the variant is checked
/// there.
#[cfg(unix)]
#[test]
fn test_chown_rejects_a_socket_and_a_device() {
    use openjd_sessions::session_user::PosixSessionUser;
    use openjd_sessions::SessionError;

    let tmp = TempDir::new().unwrap();
    let socket = tmp.path().join("embedded.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = PosixSessionUser::new("test-user", Some(&group.name));

    for (path, reason_checked) in [
        (socket.as_path(), cfg!(target_os = "linux")),
        (std::path::Path::new("/dev/null"), true),
    ] {
        let error = chown_for_user(path, &user, false).unwrap_err();

        match error {
            SessionError::PathPermissions {
                path: error_path,
                reason,
            } => {
                assert_eq!(error_path, path.display().to_string());
                if reason_checked {
                    assert_eq!(reason, "The path is neither a regular file nor a directory");
                }
            }
            other => panic!("unexpected error for {}: {other}", path.display()),
        }
    }
}

/// On POSIX other than Linux, `chown_for_user` opens the path read-only, so
/// a directory the process cannot read is refused. Root bypasses permission
/// checks, so the test skips itself when the process runs as root.
#[cfg(all(unix, not(target_os = "linux")))]
#[test]
fn test_chown_rejects_a_directory_without_read_permission_off_linux() {
    use openjd_sessions::session_user::PosixSessionUser;
    use std::os::unix::fs::PermissionsExt;

    if nix::unistd::geteuid().is_root() {
        eprintln!("skipping: root bypasses permission checks");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let directory = tmp.path().join("write-and-search-only");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o300)).unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = PosixSessionUser::new("test-user", Some(&group.name));

    let result = chown_for_user(&directory, &user, true);
    let mode = fs::metadata(&directory).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();

    assert_eq!(
        result.unwrap_err().to_string(),
        format!(
            "Failed to set permissions on '{}': Could not open path without following symbolic links (error: {})",
            directory.display(),
            std::io::Error::from_raw_os_error(nix::libc::EACCES)
        )
    );
    assert_eq!(mode, 0o300);
}

/// The test-utils query used by integration-test skip decisions agrees with
/// an actual attempt to set group 0 on a file owned by this process.
#[cfg(unix)]
#[test]
fn process_group_zero_test_utility_matches_the_kernel() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let can_set =
        match nix::unistd::fchown(file.as_file(), None, Some(nix::unistd::Gid::from_raw(0))) {
            Ok(()) => true,
            Err(nix::errno::Errno::EPERM) => false,
            Err(error) => panic!("unexpected group-zero probe error: {error}"),
        };
    assert_eq!(
        openjd_sessions::embedded_files::process_may_set_group_zero_for_test(),
        can_set
    );
}

/// A group change that the kernel refuses fails the call before the mode is
/// widened: the file keeps mode 0o600 and its group. Group 0 stands in for a
/// group the process is not in, so the test skips itself when the process
/// runs as root or belongs to group 0.
#[cfg(unix)]
#[test]
fn test_chown_does_not_widen_the_mode_after_a_failed_group_change() {
    use openjd_sessions::session_user::PosixSessionUser;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let euid = nix::unistd::geteuid();
    if openjd_sessions::embedded_files::process_may_set_group_zero_for_test() {
        eprintln!(
            "skipping: this process may set group 0, so the group change cannot be made to fail"
        );
        return;
    }
    let group = nix::unistd::Group::from_gid(nix::unistd::Gid::from_raw(0))
        .unwrap()
        .expect("group 0 must have a name");
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("embedded.txt");
    fs::write(&path, "data").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let gid_before = fs::metadata(&path).unwrap().gid();
    let user = PosixSessionUser::new("test-user", Some(&group.name));

    let error = chown_for_user(&path, &user, false).unwrap_err();

    assert_eq!(
        error.to_string(),
        format!(
            "Failed to set permissions on '{}': Could not change ownership (error: {}). Please ensure that uid {} is a member of group {}.",
            path.display(),
            nix::errno::Errno::EPERM,
            euid,
            group.name
        )
    );
    assert!(matches!(error, SessionError::PathPermissions { .. }));
    let metadata = fs::metadata(&path).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    assert_eq!(metadata.gid(), gid_before);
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

/// The cross-user group and mode change go through the descriptor the
/// contents were written through. After the directory is replaced with a
/// symbolic link to another directory that holds a file of the same name,
/// the written file gets the session group and mode 0o660, and the other
/// directory's file keeps mode 0o600.
#[cfg(unix)]
#[test]
fn direct_caller_cross_user_permissions_ignore_a_symbolic_link_swapped_in_after_allocation() {
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use openjd_sessions::session_user::PosixSessionUser;
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
    use std::sync::Arc;

    let tmp = TempDir::new().unwrap();
    let embedded = tmp.path().join("embedded_files");
    let held = tmp.path().join("embedded_files.held");
    let victim = tmp.path().join("victim");
    fs::create_dir(&embedded).unwrap();
    fs::create_dir(&victim).unwrap();
    fs::write(victim.join("script.sh"), "victim").unwrap();
    fs::set_permissions(victim.join("script.sh"), fs::Permissions::from_mode(0o600)).unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user = Arc::new(PosixSessionUser::new("test-user", Some(&group.name)));
    let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, embedded.clone(), "test-session")
        .with_user(Some(user));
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

    let written = fs::metadata(held.join("script.sh")).unwrap();
    assert_eq!(fs::read_to_string(held.join("script.sh")).unwrap(), "safe");
    assert_eq!(written.permissions().mode() & 0o777, 0o660);
    assert_eq!(written.gid(), group.gid.as_raw());
    assert_eq!(
        fs::read_to_string(victim.join("script.sh")).unwrap(),
        "victim"
    );
    assert_eq!(
        fs::metadata(victim.join("script.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

/// An embedded file named `file`, with `filename` `file.txt` when `named`,
/// `data` `data` when `data`, and the given `runnable`.
#[cfg(unix)]
fn embedded_file_of_kind(
    named: bool,
    data: bool,
    runnable: bool,
) -> openjd_model::job::EmbeddedFile {
    openjd_model::job::EmbeddedFile {
        name: "file".to_string(),
        file_type: openjd_model::types::FileType::Text,
        filename: named.then(|| "file.txt".to_string()),
        data: data.then(|| openjd_expr::format_string::FormatString::new("data").unwrap()),
        runnable: Some(runnable),
        end_of_line: None,
    }
}

/// Materialize one file of the given kind into a new directory, with
/// `user`, and return the directory and the file's path.
#[cfg(unix)]
fn materialize_one_file_of_kind(
    user: Option<std::sync::Arc<dyn openjd_sessions::session_user::SessionUser>>,
    named: bool,
    data: bool,
    runnable: bool,
) -> (TempDir, std::path::PathBuf) {
    use openjd_model::symbol_table::SymbolTable;

    let tmp = TempDir::new().unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    )
    .with_user(user);
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[embedded_file_of_kind(named, data, runnable)], &mut st)
        .unwrap();
    ef.write_file_contents(&st, None).unwrap();
    let path = std::path::PathBuf::from(
        st.get_value("Task.File.file")
            .expect("the path is registered")
            .to_display_string(),
    );
    (tmp, path)
}

/// With a user that is not the process user, phase 2 gives every embedded
/// file the session group and mode 0o660, or 0o770 when it is runnable:
/// named or unnamed, with or without `data`. A file without `data` stays
/// empty.
#[cfg(unix)]
#[test]
fn test_materialization_applies_cross_user_permissions_to_every_kind_of_file() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::Arc;

    let egid = nix::unistd::getegid().as_raw();
    for named in [false, true] {
        for data in [false, true] {
            for runnable in [false, true] {
                let kind = format!("named={named} data={data} runnable={runnable}");
                let (_tmp, path) = materialize_one_file_of_kind(
                    Some(Arc::new(cross_user_in_the_process_group())),
                    named,
                    data,
                    runnable,
                );

                let metadata = fs::metadata(&path).unwrap();
                assert_eq!(metadata.gid(), egid, "{kind}");
                assert_eq!(
                    metadata.permissions().mode() & 0o777,
                    if runnable { 0o770 } else { 0o660 },
                    "{kind}"
                );
                assert_eq!(
                    fs::read_to_string(&path).unwrap(),
                    if data { "data" } else { "" },
                    "{kind}"
                );
            }
        }
    }
}

/// The mode and group that a file created in `directory` with mode 0o666
/// gets, which the process umask and the directory decide.
#[cfg(unix)]
fn creation_mode_and_group_in(directory: &std::path::Path) -> (u32, u32) {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    let reference = directory.join("reference-created-with-mode-0o666");
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o666)
        .open(&reference)
        .unwrap();
    let metadata = fs::metadata(&reference).unwrap();
    fs::remove_file(&reference).unwrap();
    (metadata.permissions().mode() & 0o777, metadata.gid())
}

/// Without a cross-user session user, phase 2 changes no group: a file
/// with `data` gets mode 0o600, or 0o700 when it is runnable; an unnamed
/// file without `data` keeps its reservation's 0o600; and a named file
/// without `data` keeps the mode it was created with, 0o666 less the umask,
/// which this test reads from a file it creates the same way rather than
/// assuming a umask. Each case runs with no user and, when the process
/// user's name resolves, with the process user.
#[cfg(unix)]
#[test]
fn test_materialization_without_a_cross_user_keeps_owner_only_and_creation_modes() {
    use openjd_sessions::session_user::{PosixSessionUser, SessionUser};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::Arc;

    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let process_user = nix::unistd::User::from_uid(nix::unistd::geteuid())
        .expect("looking up the process user must not fail")
        .map(|user| Arc::new(PosixSessionUser::new(&user.name, Some(&group.name))));
    if process_user.is_none() {
        eprintln!("the process user has no name, so only the case without a user runs");
    }
    let mut users: Vec<Option<Arc<dyn SessionUser>>> = vec![None];
    if let Some(user) = process_user {
        assert!(user.is_process_user());
        let user: Arc<dyn SessionUser> = user;
        users.push(Some(user));
    }
    for user in users {
        for named in [false, true] {
            for data in [false, true] {
                for runnable in [false, true] {
                    let kind = format!(
                        "user={} named={named} data={data} runnable={runnable}",
                        user.is_some()
                    );
                    let (tmp, path) =
                        materialize_one_file_of_kind(user.clone(), named, data, runnable);
                    let (creation_mode, creation_group) = creation_mode_and_group_in(tmp.path());

                    let metadata = fs::metadata(&path).unwrap();
                    let expected_mode = match (named, data, runnable) {
                        (_, true, true) => 0o700,
                        (_, true, false) | (false, false, _) => 0o600,
                        (true, false, _) => creation_mode,
                    };
                    assert_eq!(
                        metadata.permissions().mode() & 0o777,
                        expected_mode,
                        "{kind}"
                    );
                    assert_eq!(metadata.gid(), creation_group, "{kind}");
                }
            }
        }
    }
}

/// A cross-user materialization keeps the contents of a named file without
/// `data` that already exists, and gives it the session group and mode
/// 0o660.
#[cfg(unix)]
#[test]
fn test_materialization_applies_cross_user_permissions_to_an_existing_file_without_data() {
    use openjd_model::symbol_table::SymbolTable;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::Arc;

    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("file.txt");
    fs::write(&path, "keep").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    )
    .with_user(Some(Arc::new(cross_user_in_the_process_group())));
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[embedded_file_of_kind(true, false, false)], &mut st)
        .unwrap();

    ef.write_file_contents(&st, None).unwrap();

    assert_eq!(fs::read_to_string(&path).unwrap(), "keep");
    let metadata = fs::metadata(&path).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o777, 0o660);
    assert_eq!(metadata.gid(), nix::unistd::getegid().as_raw());
}

/// A cross-user materialization of a named file without `data` that already
/// exists with mode 000 keeps its contents. On Linux it gets the session
/// group and mode 0o660, because the descriptor for the change is opened
/// with `O_PATH`, which needs no read permission. Other POSIX platforms open
/// that descriptor read-only, so there the change fails with
/// `SessionError::EmbeddedFile` (`EACCES`) and the mode stays 000, unless
/// the process can bypass permission checks.
#[cfg(unix)]
#[test]
fn test_materialization_applies_cross_user_permissions_to_a_mode_000_file_without_data() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::Arc;

    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("file.txt");
    fs::write(&path, "keep").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    )
    .with_user(Some(Arc::new(cross_user_in_the_process_group())));
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[embedded_file_of_kind(true, false, false)], &mut st)
        .unwrap();

    let result = ef.write_file_contents(&st, None);

    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "keep");
    if cfg!(target_os = "linux") || nix::unistd::geteuid().is_root() {
        result.unwrap();
        assert_eq!(mode, 0o660);
        assert_eq!(
            fs::metadata(&path).unwrap().gid(),
            nix::unistd::getegid().as_raw()
        );
    } else {
        let error = result.unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "Failed to write embedded file 'file': could not open '{}' for the cross-user group and mode change: {}",
                path.display(),
                std::io::Error::from_raw_os_error(nix::libc::EACCES)
            )
        );
        assert!(
            matches!(error, SessionError::EmbeddedFile { .. }),
            "{error}"
        );
        assert_eq!(mode, 0o000);
    }
}

/// The cross-user group and mode change of a file without `data` opens the
/// file beneath the files directory anchor. After allocation the test moves
/// the files directory aside and puts in its place a symbolic link to
/// another directory, or another directory, that holds a 0o600 file of the
/// same name, as the session user could. The file beneath the anchor gets
/// the session group and mode 0o660, and the other file keeps its group and
/// mode, for a named file and for an unnamed one.
#[cfg(unix)]
#[test]
fn cross_user_change_of_a_file_without_data_ignores_a_directory_swapped_in_after_allocation() {
    use openjd_model::symbol_table::SymbolTable;
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
    use std::sync::Arc;

    let egid = nix::unistd::getegid().as_raw();
    for named in [true, false] {
        for replace_with_a_link in [true, false] {
            let case = format!("named={named} replace_with_a_link={replace_with_a_link}");
            let tmp = TempDir::new().unwrap();
            let files = tmp.path().join("embedded_files");
            let held = tmp.path().join("embedded_files.held");
            let other = tmp.path().join("other");
            fs::create_dir(&other).unwrap();
            let mut ef =
                EmbeddedFiles::new(EmbeddedFilesScope::Step, files.clone(), "test-session")
                    .with_user(Some(Arc::new(cross_user_in_the_process_group())));
            let mut st = SymbolTable::new();
            ef.allocate_file_paths(&[embedded_file_of_kind(named, false, false)], &mut st)
                .unwrap();
            let file_name = std::path::PathBuf::from(
                st.get_value("Task.File.file")
                    .expect("the path is registered")
                    .to_display_string(),
            )
            .file_name()
            .expect("a file name")
            .to_owned();
            let other_file = other.join(&file_name);
            fs::write(&other_file, "other").unwrap();
            fs::set_permissions(&other_file, fs::Permissions::from_mode(0o600)).unwrap();
            let other_gid = fs::metadata(&other_file).unwrap().gid();
            fs::rename(&files, &held).unwrap();
            if replace_with_a_link {
                symlink(&other, &files).unwrap();
            } else {
                fs::rename(&other, &files).unwrap();
            }

            ef.write_file_contents(&st, None)
                .unwrap_or_else(|error| panic!("{case}: {error}"));

            let other_file = if replace_with_a_link {
                other_file
            } else {
                files.join(&file_name)
            };
            let materialized = fs::metadata(held.join(&file_name)).unwrap();
            assert_eq!(materialized.permissions().mode() & 0o777, 0o660, "{case}");
            assert_eq!(materialized.gid(), egid, "{case}");
            let untouched = fs::metadata(&other_file).unwrap();
            assert_eq!(untouched.permissions().mode() & 0o777, 0o600, "{case}");
            assert_eq!(untouched.gid(), other_gid, "{case}");
            assert_eq!(fs::read_to_string(&other_file).unwrap(), "other", "{case}");
        }
    }
}

/// An unnamed file without `data` whose reservation the job removed before
/// phase 2 is created again, empty, at its registered path.
#[cfg(unix)]
#[test]
fn unnamed_file_without_data_is_created_again_when_its_reservation_is_removed() {
    use openjd_model::symbol_table::SymbolTable;

    let tmp = TempDir::new().unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[embedded_file_of_kind(false, false, false)], &mut st)
        .unwrap();
    let reservation = std::path::PathBuf::from(
        st.get_value("Task.File.file")
            .expect("the reservation is registered")
            .to_display_string(),
    );
    fs::remove_file(&reservation).unwrap();

    ef.write_file_contents(&st, None).unwrap();

    assert_eq!(fs::read(&reservation).unwrap(), b"");
    assert_eq!(sorted_file_names(tmp.path()).len(), 1);
}

/// Phase 2 checks the file of an unnamed record without `data` too: a
/// symbolic link planted at the reservation before phase 2 is refused with
/// `ELOOP`, and the link's target keeps its contents, group, and mode, in a
/// same-user session and in a cross-user one.
#[cfg(unix)]
#[test]
fn unnamed_file_without_data_rejects_a_symbolic_link_planted_at_its_reservation() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::session_user::SessionUser;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::Arc;

    let users: [Option<Arc<dyn SessionUser>>; 2] =
        [None, Some(Arc::new(cross_user_in_the_process_group()))];
    for user in users {
        let cross_user = user.is_some();
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("target.txt");
        fs::write(&target, "target").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let gid_before = fs::metadata(&target).unwrap().gid();
        let mut ef = EmbeddedFiles::new(
            EmbeddedFilesScope::Step,
            tmp.path().join("files"),
            "test-session",
        )
        .with_user(user);
        let mut st = SymbolTable::new();
        ef.allocate_file_paths(&[embedded_file_of_kind(false, false, false)], &mut st)
            .unwrap();
        let reservation = std::path::PathBuf::from(
            st.get_value("Task.File.file")
                .expect("the reservation is registered")
                .to_display_string(),
        );
        fs::remove_file(&reservation).unwrap();
        std::os::unix::fs::symlink(&target, &reservation).unwrap();

        let error = ef.write_file_contents(&st, None).unwrap_err();

        assert_eq!(
            error.to_string(),
            format!(
                "Failed to write embedded file 'file': {}",
                std::io::Error::from_raw_os_error(nix::libc::ELOOP)
            ),
            "cross_user={cross_user}"
        );
        match error {
            SessionError::EmbeddedFile { name, source } => {
                assert_eq!(name, "file");
                assert_eq!(source.raw_os_error(), Some(nix::libc::ELOOP));
            }
            other => panic!("cross_user={cross_user}: unexpected error: {other}"),
        }
        assert_eq!(fs::read_to_string(&target).unwrap(), "target");
        let metadata = fs::metadata(&target).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        assert_eq!(metadata.gid(), gid_before);
    }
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
fn named_file_with_data_rejects_a_symbolic_link_through_write_file_contents() {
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

/// A job user that replaces a named data-bearing file with a FIFO that has a
/// reader cannot receive the data: the open succeeds without blocking, the
/// path is rejected as not a regular file, and nothing is written.
#[cfg(unix)]
#[test]
fn named_file_with_data_rejects_a_fifo_with_a_reader() {
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::OpenOptionsExt;

    let tmp = TempDir::new().unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let file = EmbeddedFile {
        name: "script".to_string(),
        file_type: FileType::Text,
        filename: Some("script.sh".to_string()),
        data: Some(FormatString::new("secret-data").unwrap()),
        runnable: None,
        end_of_line: None,
    };
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[file], &mut st).unwrap();
    let fifo = tmp.path().join("script.sh");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
    let mut reader = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NONBLOCK)
        .open(&fifo)
        .unwrap();

    let error = ef.write_file_contents(&st, None).unwrap_err();

    assert_eq!(
        error.to_string(),
        "Failed to write embedded file 'script': embedded-file path is not a regular file"
    );
    match error {
        SessionError::EmbeddedFile { name, source } => {
            assert_eq!(name, "script");
            assert_eq!(source.kind(), std::io::ErrorKind::InvalidInput);
        }
        other => panic!("unexpected error: {other}"),
    }
    assert!(read_available(&mut reader).is_empty());
}

/// A materializer built with `EmbeddedFiles::new` opens its files directory
/// anchor when `allocate_file_paths` reaches the first file. Replacing the
/// directory with a symbolic link between the two phases cannot redirect the
/// write: the data lands in the original directory, and the link's target
/// directory is unchanged.
#[cfg(unix)]
#[test]
fn direct_caller_write_ignores_a_symbolic_link_swapped_in_after_allocation() {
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

/// Like `direct_caller_write_ignores_a_symbolic_link_swapped_in_after_allocation`,
/// with a real directory moved into the files directory's place. `O_NOFOLLOW`
/// does not reject a directory, so only the anchor opened during allocation
/// keeps the write in the original directory.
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

/// A direct caller's materializer opens its anchor when it allocates the
/// first file, not when it is built, so a directory moved into the files
/// directory's place before allocation is the one the file is written into,
/// as in Python; the original directory receives nothing.
#[cfg(unix)]
#[test]
fn direct_caller_write_uses_a_directory_swapped_in_before_allocation() {
    use openjd_model::symbol_table::SymbolTable;

    let tmp = TempDir::new().unwrap();
    let embedded = tmp.path().join("embedded_files");
    let held = tmp.path().join("embedded_files.held");
    let replacement = tmp.path().join("replacement");
    fs::create_dir(&embedded).unwrap();
    fs::create_dir(&replacement).unwrap();
    let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, embedded.clone(), "test-session");
    fs::rename(&embedded, &held).unwrap();
    fs::rename(&replacement, &embedded).unwrap();
    let mut st = SymbolTable::new();

    ef.allocate_file_paths(
        &[embedded_file_with_filename(
            "script",
            "script.sh",
            Some("safe"),
        )],
        &mut st,
    )
    .unwrap();
    ef.write_file_contents(&st, None).unwrap();

    assert_eq!(
        fs::read_to_string(embedded.join("script.sh")).unwrap(),
        "safe"
    );
    assert_eq!(fs::read_dir(&held).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn named_file_without_data_rejects_a_symbolic_link() {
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
fn named_file_without_data_rejects_a_fifo() {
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

    assert_eq!(
        error.to_string(),
        "Failed to write embedded file 'empty': embedded-file path is not a regular file"
    );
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

/// Allocating no files creates nothing on disk, not even the target
/// directory.
#[test]
fn allocate_file_paths_with_no_files_creates_no_directory() {
    use openjd_model::symbol_table::SymbolTable;

    let tmp = TempDir::new().unwrap();
    let missing = tmp.path().join("embedded_files");
    let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, missing.clone(), "test-session");
    let mut st = SymbolTable::new();

    ef.allocate_file_paths(&[], &mut st).unwrap();
    ef.write_file_contents(&st, None).unwrap();

    assert!(!missing.exists());
}

/// On POSIX the first file opens the target directory with `O_NOFOLLOW`, so
/// a target directory whose final component is a symbolic link fails
/// allocation. The error names the first file and the directory.
#[cfg(unix)]
#[test]
fn allocate_file_paths_rejects_a_target_directory_that_is_a_symbolic_link() {
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let real = tmp.path().join("real");
    let link = tmp.path().join("link");
    fs::create_dir(&real).unwrap();
    symlink(&real, &link).unwrap();
    let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, link.clone(), "test-session");
    let file = EmbeddedFile {
        name: "script".to_string(),
        file_type: FileType::Text,
        filename: Some("script.sh".to_string()),
        data: Some(FormatString::new("safe").unwrap()),
        runnable: None,
        end_of_line: None,
    };
    let mut st = SymbolTable::new();

    let error = ef.allocate_file_paths(&[file], &mut st).unwrap_err();

    // Linux reports ENOTDIR for `O_NOFOLLOW | O_DIRECTORY` on a symbolic
    // link. Apple's open(2) documents ELOOP for `O_NOFOLLOW`, so either
    // message is accepted.
    let message = error.to_string();
    let expected = |code| {
        format!(
            "Failed to write embedded file 'script': could not open the embedded-files directory {}: {}",
            link.display(),
            std::io::Error::from_raw_os_error(code)
        )
    };
    assert!(
        message == expected(nix::libc::ENOTDIR) || message == expected(nix::libc::ELOOP),
        "unexpected message: {message}"
    );
    match error {
        SessionError::EmbeddedFile {
            ref name,
            ref source,
        } => {
            assert_eq!(name, "script");
            // The source keeps the kind of the operating system error, which
            // its source chain still holds.
            let code = original_os_error(source).expect("the source chain holds the OS error");
            assert!(
                code == nix::libc::ENOTDIR || code == nix::libc::ELOOP,
                "unexpected error code: {code}"
            );
            assert_eq!(
                source.kind(),
                std::io::Error::from_raw_os_error(code).kind()
            );
            #[cfg(target_os = "linux")]
            assert_eq!(source.kind(), std::io::ErrorKind::NotADirectory);
        }
        ref other => panic!("unexpected error: {other}"),
    }
    assert!(st.get_value("Task.File.script").is_none());
    assert_eq!(fs::read_dir(&real).unwrap().count(), 0);
}

/// A trailing `/` or `/.` on the target directory must not defeat the
/// `O_NOFOLLOW` rejection of a symbolic-link target: `EmbeddedFiles::new`
/// with `<files>/` and `<files>/.`, where `<files>` is a symbolic link to a
/// victim directory, fails allocation and writes nothing into the victim.
#[cfg(unix)]
#[test]
fn allocate_file_paths_rejects_a_symbolic_link_target_with_a_trailing_slash() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::symlink;

    for suffix in ["/", "/."] {
        let tmp = TempDir::new().unwrap();
        let victim = tmp.path().join("victim");
        fs::create_dir(&victim).unwrap();
        let files = tmp.path().join("files");
        symlink(&victim, &files).unwrap();
        let spelled = std::path::PathBuf::from(format!("{}{suffix}", files.display()));
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, spelled.clone(), "test-session");
        let mut st = SymbolTable::new();

        let error = ef
            .allocate_file_paths(
                &[embedded_file_with_filename(
                    "script",
                    "script.sh",
                    Some("safe"),
                )],
                &mut st,
            )
            .unwrap_err();

        // The message keeps the caller's original path, trailing marker and
        // all. Linux reports ENOTDIR for `O_NOFOLLOW | O_DIRECTORY` on a
        // symbolic link; Apple documents ELOOP, so either is accepted.
        let message = error.to_string();
        let expected = |code| {
            format!(
                "Failed to write embedded file 'script': could not open the embedded-files directory {}: {}",
                spelled.display(),
                std::io::Error::from_raw_os_error(code)
            )
        };
        assert!(
            message == expected(nix::libc::ENOTDIR) || message == expected(nix::libc::ELOOP),
            "suffix {suffix:?}: unexpected message: {message}"
        );
        assert!(
            matches!(error, SessionError::EmbeddedFile { .. }),
            "suffix {suffix:?}: {error}"
        );
        assert!(st.get_value("Task.File.script").is_none(), "{suffix:?}");
        assert!(sorted_file_names(&victim).is_empty(), "{suffix:?}");
    }
}

/// A trailing `/` on a real target directory is a legitimate way to name it:
/// allocation and the write succeed.
#[cfg(unix)]
#[test]
fn allocate_file_paths_accepts_a_real_target_directory_with_a_trailing_slash() {
    use openjd_model::symbol_table::SymbolTable;

    let tmp = TempDir::new().unwrap();
    let directory = tmp.path().join("embedded_files");
    fs::create_dir(&directory).unwrap();
    let spelled = std::path::PathBuf::from(format!("{}/", directory.display()));
    let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, spelled, "test-session");
    let mut st = SymbolTable::new();

    ef.allocate_file_paths(
        &[embedded_file_with_filename(
            "script",
            "script.sh",
            Some("safe"),
        )],
        &mut st,
    )
    .unwrap();
    ef.write_file_contents(&st, None).unwrap();

    assert_eq!(
        fs::read_to_string(directory.join("script.sh")).unwrap(),
        "safe"
    );
}

/// On POSIX a target path that exists but is not a directory fails
/// allocation at the first file, named or unnamed, when the directory would
/// be created. The directory is created by its path without trailing
/// markers, so a trailing `/` or `/.` gives the same error, and the message
/// keeps the caller's spelling.
#[cfg(unix)]
#[test]
fn allocate_file_paths_rejects_a_target_path_that_is_a_regular_file() {
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use openjd_sessions::SessionError;

    for (filename, suffix) in [None, Some("script.sh")]
        .into_iter()
        .flat_map(|filename| ["", "/", "/."].map(|suffix| (filename, suffix)))
    {
        let tmp = TempDir::new().unwrap();
        let file_path = tmp.path().join("embedded_files");
        fs::write(&file_path, "not a directory").unwrap();
        let target = std::path::PathBuf::from(format!("{}{suffix}", file_path.display()));
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, target.clone(), "test-session");
        let file = EmbeddedFile {
            name: "first".to_string(),
            file_type: FileType::Text,
            filename: filename.map(str::to_string),
            data: Some(FormatString::new("safe").unwrap()),
            runnable: None,
            end_of_line: None,
        };
        let mut st = SymbolTable::new();

        let error = ef.allocate_file_paths(&[file], &mut st).unwrap_err();

        assert_eq!(
            error.to_string(),
            format!(
                "Failed to write embedded file 'first': could not create the embedded-files directory {}: {}",
                target.display(),
                std::io::Error::from_raw_os_error(nix::libc::EEXIST)
            ),
            "filename {filename:?} suffix {suffix:?}"
        );
        match error {
            SessionError::EmbeddedFile { name, source } => {
                assert_eq!(name, "first");
                assert_eq!(source.kind(), std::io::ErrorKind::AlreadyExists);
                assert_eq!(original_os_error(&source), Some(nix::libc::EEXIST));
            }
            other => panic!("unexpected error: {other}"),
        }
        assert_eq!(fs::read_to_string(&file_path).unwrap(), "not a directory");
    }
}

/// Removes a directory that a test expects not to be created, if the code
/// under test created it anyway, so a failing run leaves no residue in the
/// package directory (the current directory of the test).
struct RemoveIfCreated(std::path::PathBuf);

impl Drop for RemoveIfCreated {
    fn drop(&mut self) {
        if self.0.exists() {
            // The test has already failed its "not created" assertion, or is
            // unwinding from another failure; a failed removal cannot change
            // that outcome.
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

/// `EmbeddedFiles::new` requires an absolute directory: on every platform,
/// allocation rejects a relative one at the first file, named or unnamed,
/// before it creates the directory, opens an anchor, or reserves a file.
#[test]
fn allocate_file_paths_rejects_a_relative_target_directory() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::SessionError;

    for named in [true, false] {
        let relative = std::path::PathBuf::from(format!(
            "openjd-test-relative-target-{}-{named}",
            std::process::id()
        ));
        assert!(!relative.exists(), "{relative:?} exists before the test");
        let _cleanup = RemoveIfCreated(relative.clone());
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, relative.clone(), "test-session");
        let file = openjd_model::job::EmbeddedFile {
            name: "first".to_string(),
            file_type: openjd_model::types::FileType::Text,
            filename: named.then(|| "script.sh".to_string()),
            data: Some(openjd_expr::format_string::FormatString::new("safe").unwrap()),
            runnable: None,
            end_of_line: None,
        };
        let mut st = SymbolTable::new();

        let error = ef.allocate_file_paths(&[file], &mut st).unwrap_err();

        assert_eq!(
            error.to_string(),
            format!(
                "Failed to write embedded file 'first': the embedded-files directory '{}' must be an absolute path",
                relative.display()
            ),
            "named={named}"
        );
        match error {
            SessionError::EmbeddedFile { name, source } => {
                assert_eq!(name, "first");
                assert_eq!(source.kind(), std::io::ErrorKind::InvalidInput);
                assert_eq!(source.raw_os_error(), None);
            }
            other => panic!("named={named}: unexpected error: {other}"),
        }
        assert!(
            !relative.exists(),
            "named={named}: {relative:?} was created"
        );
        assert!(st.get_value("Task.File.first").is_none(), "named={named}");
    }
}

/// On POSIX, a target directory that contains a NUL byte fails allocation
/// at the first file, named or unnamed, before anything is created. The
/// message names the directory, then gives the standard library's error for
/// a NUL byte, which is the source's own source; neither has a raw OS
/// error.
#[cfg(unix)]
#[test]
fn allocate_file_paths_rejects_a_target_directory_with_a_nul_byte() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::SessionError;
    use std::os::unix::ffi::OsStrExt;

    for named in [true, false] {
        let tmp = TempDir::new().unwrap();
        let mut bytes = tmp.path().as_os_str().as_bytes().to_vec();
        bytes.extend_from_slice(b"/files\0x");
        let target = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&bytes));
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, target.clone(), "test-session");
        let mut st = SymbolTable::new();

        let error = ef
            .allocate_file_paths(&[embedded_file_of_kind(named, true, false)], &mut st)
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            format!(
                "Failed to write embedded file 'file': the embedded-files directory '{}': file name contained an unexpected NUL byte",
                target.display()
            ),
            "named={named}"
        );
        match error {
            SessionError::EmbeddedFile { name, source } => {
                assert_eq!(name, "file");
                assert_eq!(source.kind(), std::io::ErrorKind::InvalidInput);
                assert_eq!(source.raw_os_error(), None);
                let original = std::error::Error::source(&source)
                    .and_then(|source| source.downcast_ref::<std::io::Error>())
                    .expect("the source chain reaches the NUL-byte error");
                assert_eq!(
                    original.to_string(),
                    "file name contained an unexpected NUL byte"
                );
                assert_eq!(original.kind(), std::io::ErrorKind::InvalidInput);
                assert_eq!(original.raw_os_error(), None);
            }
            other => panic!("named={named}: unexpected error: {other}"),
        }
        assert!(sorted_file_names(tmp.path()).is_empty(), "named={named}");
    }
}

/// Allocation checks the `filename` of every named file before it touches
/// the disk, so an unsafe one, whether in the first file or after an
/// unnamed one, fails with `SessionError::EmbeddedFilePath` for that file
/// and creates nothing: a missing target directory is not created, an
/// existing one gets no reservation, and no symbol is registered.
#[test]
fn allocate_file_paths_rejects_an_unsafe_filename_before_it_touches_the_disk() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::SessionError;

    let unsafe_file = |filename: &str| openjd_model::job::EmbeddedFile {
        name: "unsafe".to_string(),
        file_type: openjd_model::types::FileType::Text,
        filename: Some(filename.to_string()),
        data: Some(openjd_expr::format_string::FormatString::new("data").unwrap()),
        runnable: None,
        end_of_line: None,
    };
    let unnamed = openjd_model::job::EmbeddedFile {
        name: "file".to_string(),
        filename: None,
        ..unsafe_file("unused")
    };
    for (case, files) in [
        ("unsafe first", vec![unsafe_file("../escape.sh")]),
        (
            "unsafe after an unnamed file",
            vec![unnamed.clone(), unsafe_file("../escape.sh")],
        ),
        (
            "'..' after an unnamed file",
            vec![unnamed.clone(), unsafe_file("..")],
        ),
    ] {
        for target_exists in [false, true] {
            let tmp = TempDir::new().unwrap();
            let target = tmp.path().join("files");
            if target_exists {
                fs::create_dir(&target).unwrap();
            }
            let mut ef =
                EmbeddedFiles::new(EmbeddedFilesScope::Step, target.clone(), "test-session");
            let mut st = SymbolTable::new();

            let error = ef.allocate_file_paths(&files, &mut st).unwrap_err();

            let context = format!("{case}, target exists: {target_exists}");
            let filename = files.last().unwrap().filename.clone().unwrap();
            let reason = if filename == ".." {
                "must not be '..'"
            } else {
                "must not contain path separators"
            };
            assert_eq!(
                error.to_string(),
                format!("Embedded file 'unsafe' has unsafe filename '{filename}': {reason}"),
                "{context}"
            );
            assert!(
                matches!(error, SessionError::EmbeddedFilePath { .. }),
                "{context}"
            );
            assert_eq!(target.exists(), target_exists, "{context}");
            if target_exists {
                assert_eq!(fs::read_dir(&target).unwrap().count(), 0, "{context}");
            }
            assert_eq!(
                fs::read_dir(tmp.path()).unwrap().count(),
                usize::from(target_exists),
                "{context}"
            );
            assert!(st.get_value("Task.File.file").is_none(), "{context}");
            assert!(st.get_value("Task.File.unsafe").is_none(), "{context}");
        }
    }
}

/// On POSIX, a target directory whose final component, once trailing
/// markers are removed, is `..` fails allocation at the first file, before
/// any directory is created: nothing is written into the directory `..`
/// names, and a missing directory before the `..` is not created.
#[cfg(unix)]
#[test]
fn allocate_file_paths_rejects_a_target_directory_with_a_final_parent_component() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::SessionError;

    for (directory, suffix) in [("files", "/.."), ("missing", "/.."), ("files", "/../")] {
        let tmp = TempDir::new().unwrap();
        fs::create_dir(tmp.path().join("files")).unwrap();
        let target =
            std::path::PathBuf::from(format!("{}/{directory}{suffix}", tmp.path().display()));
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, target.clone(), "test-session");
        let mut st = SymbolTable::new();

        let error = ef
            .allocate_file_paths(
                &[embedded_file_with_filename(
                    "script",
                    "script.sh",
                    Some("safe"),
                )],
                &mut st,
            )
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            format!(
                "Failed to write embedded file 'script': path '{0}' has '..' as its final component",
                target.display()
            ),
            "{target:?}"
        );
        match error {
            SessionError::EmbeddedFile { name, source } => {
                assert_eq!(name, "script");
                assert_eq!(source.kind(), std::io::ErrorKind::InvalidInput);
                assert_eq!(source.raw_os_error(), None);
            }
            other => panic!("{target:?}: unexpected error: {other}"),
        }
        assert_eq!(sorted_file_names(tmp.path()), ["files"], "{target:?}");
        assert!(
            sorted_file_names(&tmp.path().join("files")).is_empty(),
            "{target:?}"
        );
    }
}

/// An unnamed file's reservation is mode 0o600 once allocation returns.
#[cfg(unix)]
#[test]
fn unnamed_file_reservation_is_mode_0o600() {
    use openjd_model::job::EmbeddedFile;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_model::types::FileType;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let file = EmbeddedFile {
        name: "unnamed".to_string(),
        file_type: FileType::Text,
        filename: None,
        data: None,
        runnable: None,
        end_of_line: None,
    };
    let mut st = SymbolTable::new();

    ef.allocate_file_paths(&[file], &mut st).unwrap();

    let entries: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        fs::metadata(&entries[0]).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

/// A named embedded file with the given `data`, or without `data` when it is
/// `None`.
#[cfg(unix)]
fn embedded_file_with_filename(
    name: &str,
    filename: &str,
    data: Option<&str>,
) -> openjd_model::job::EmbeddedFile {
    openjd_model::job::EmbeddedFile {
        name: name.to_string(),
        file_type: openjd_model::types::FileType::Text,
        filename: Some(filename.to_string()),
        data: data.map(|d| openjd_expr::format_string::FormatString::new(d).unwrap()),
        runnable: None,
        end_of_line: None,
    }
}

/// The names in `directory`, sorted.
#[cfg(unix)]
fn sorted_file_names(directory: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A directory or a socket that a job user puts at an embedded file's name
/// after allocation is rejected by `write_file_contents`, for a named file
/// with `data` and for one without, and is left as it was.
#[cfg(unix)]
#[test]
fn write_file_contents_rejects_a_directory_or_a_socket_at_a_file_name() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::FileTypeExt;

    for data in [Some("safe"), None] {
        for planted in ["directory", "socket"] {
            let tmp = TempDir::new().unwrap();
            let mut ef = EmbeddedFiles::new(
                EmbeddedFilesScope::Step,
                tmp.path().to_path_buf(),
                "test-session",
            );
            let mut st = SymbolTable::new();
            ef.allocate_file_paths(
                &[embedded_file_with_filename("planted", "planted", data)],
                &mut st,
            )
            .unwrap();
            let path = tmp.path().join("planted");
            let _listener = match planted {
                "directory" => {
                    fs::create_dir(&path).unwrap();
                    None
                }
                _ => Some(std::os::unix::net::UnixListener::bind(&path).unwrap()),
            };

            let error = ef.write_file_contents(&st, None).unwrap_err();

            let case = format!("{planted} for a file with data {data:?}");
            match error {
                SessionError::EmbeddedFile { name, .. } => assert_eq!(name, "planted", "{case}"),
                other => panic!("{case}: unexpected error: {other}"),
            }
            let file_type = fs::symlink_metadata(&path).unwrap().file_type();
            match planted {
                "directory" => {
                    assert!(file_type.is_dir(), "{case}");
                    assert!(sorted_file_names(&path).is_empty(), "{case}");
                }
                _ => assert!(file_type.is_socket(), "{case}"),
            }
        }
    }
}

/// The `fstatat` check that phase 2 makes for a named file without `data`
/// rejects a socket at the file's name as not a regular file.
#[cfg(unix)]
#[test]
fn named_file_without_data_rejects_a_socket() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::SessionError;

    let tmp = TempDir::new().unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(
        &[embedded_file_with_filename("empty", "empty.txt", None)],
        &mut st,
    )
    .unwrap();
    let _listener = std::os::unix::net::UnixListener::bind(tmp.path().join("empty.txt")).unwrap();

    let error = ef.write_file_contents(&st, None).unwrap_err();

    assert_eq!(
        error.to_string(),
        "Failed to write embedded file 'empty': embedded-file path is not a regular file"
    );
    match error {
        SessionError::EmbeddedFile { name, source } => {
            assert_eq!(name, "empty");
            assert_eq!(source.kind(), std::io::ErrorKind::InvalidInput);
        }
        other => panic!("unexpected error: {other}"),
    }
}

/// A FIFO without a reader at the name of a named file with `data` fails
/// `write_file_contents` with `ENXIO` instead of blocking.
#[cfg(unix)]
#[test]
fn named_file_with_data_does_not_block_on_a_fifo_without_a_reader() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::SessionError;
    use std::sync::mpsc;
    use std::time::Duration;

    let tmp = TempDir::new().unwrap();
    let directory = tmp.path().to_path_buf();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut ef =
            EmbeddedFiles::new(EmbeddedFilesScope::Step, directory.clone(), "test-session");
        let mut st = SymbolTable::new();
        ef.allocate_file_paths(
            &[embedded_file_with_filename(
                "script",
                "script.sh",
                Some("data"),
            )],
            &mut st,
        )
        .unwrap();
        nix::unistd::mkfifo(
            &directory.join("script.sh"),
            nix::sys::stat::Mode::from_bits_truncate(0o600),
        )
        .unwrap();
        // A failed send means the receiver timed out and the test has already
        // failed, so the send result cannot change the outcome.
        sender.send(ef.write_file_contents(&st, None)).ok();
    });

    let error = receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("writing to a FIFO must not block")
        .unwrap_err();

    match error {
        SessionError::EmbeddedFile { name, source } => {
            assert_eq!(name, "script");
            assert_eq!(source.raw_os_error(), Some(nix::libc::ENXIO));
        }
        other => panic!("unexpected error: {other}"),
    }
}

/// A symbolic link that points outside the directory and already exists at
/// a named file's name when allocation runs: allocation succeeds and
/// registers the path, and the write then fails with `ELOOP`, leaving the
/// link's target unchanged.
#[cfg(unix)]
#[test]
fn named_file_with_a_symbolic_link_at_allocation_fails_at_the_write() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let outside = tmp.path().join("outside");
    let embedded = tmp.path().join("embedded_files");
    fs::create_dir(&outside).unwrap();
    fs::create_dir(&embedded).unwrap();
    fs::write(outside.join("victim.txt"), "victim").unwrap();
    symlink(outside.join("victim.txt"), embedded.join("script.sh")).unwrap();
    let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, embedded.clone(), "test-session");
    let mut st = SymbolTable::new();

    ef.allocate_file_paths(
        &[embedded_file_with_filename(
            "script",
            "script.sh",
            Some("safe"),
        )],
        &mut st,
    )
    .unwrap();
    assert!(st.get_value("Task.File.script").is_some());
    let error = ef.write_file_contents(&st, None).unwrap_err();

    assert_eq!(
        error.to_string(),
        format!(
            "Failed to write embedded file 'script': {}",
            std::io::Error::from_raw_os_error(nix::libc::ELOOP)
        )
    );
    match error {
        SessionError::EmbeddedFile { name, source } => {
            assert_eq!(name, "script");
            assert_eq!(source.raw_os_error(), Some(nix::libc::ELOOP));
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(
        fs::read_to_string(outside.join("victim.txt")).unwrap(),
        "victim"
    );
}

/// A hard link at a named file's name is a regular file, so the write
/// cannot tell it apart and truncates and writes the linked inode, which is
/// then set to the owner-only mode.
#[cfg(unix)]
#[test]
fn named_file_with_data_writes_through_a_hard_link_at_its_name() {
    use openjd_model::symbol_table::SymbolTable;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let outside = tmp.path().join("outside.txt");
    let embedded = tmp.path().join("embedded_files");
    fs::create_dir(&embedded).unwrap();
    fs::write(&outside, "a longer original value").unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o644)).unwrap();
    let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, embedded.clone(), "test-session");
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(
        &[embedded_file_with_filename(
            "script",
            "script.sh",
            Some("safe"),
        )],
        &mut st,
    )
    .unwrap();
    fs::hard_link(&outside, embedded.join("script.sh")).unwrap();

    ef.write_file_contents(&st, None).unwrap();

    assert_eq!(fs::read_to_string(&outside).unwrap(), "safe");
    assert_eq!(
        fs::metadata(&outside).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

/// A failed group change during materialization is
/// `SessionError::PathPermissions` for the embedded file's path. Group 0
/// stands in for a group the process is not in, so the test skips itself
/// when the process runs as root or belongs to group 0.
#[cfg(unix)]
#[test]
fn write_file_contents_names_the_file_when_the_group_change_fails() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::session_user::PosixSessionUser;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    let euid = nix::unistd::geteuid();
    if openjd_sessions::embedded_files::process_may_set_group_zero_for_test() {
        eprintln!(
            "skipping: this process may set group 0, so the group change cannot be made to fail"
        );
        return;
    }
    let group = nix::unistd::Group::from_gid(nix::unistd::Gid::from_raw(0))
        .unwrap()
        .expect("group 0 must have a name");
    let tmp = TempDir::new().unwrap();
    let user = Arc::new(PosixSessionUser::new("test-user", Some(&group.name)));
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    )
    .with_user(Some(user));
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(
        &[embedded_file_with_filename(
            "script",
            "script.sh",
            Some("safe"),
        )],
        &mut st,
    )
    .unwrap();

    let error = ef.write_file_contents(&st, None).unwrap_err();

    let path = tmp.path().join("script.sh");
    assert_eq!(
        error.to_string(),
        format!(
            "Failed to set permissions on '{}': Could not change ownership (error: {}). Please ensure that uid {} is a member of group {}.",
            path.display(),
            nix::errno::Errno::EPERM,
            euid,
            group.name
        )
    );
    match error {
        SessionError::PathPermissions {
            path: error_path, ..
        } => {
            assert_eq!(error_path, path.display().to_string());
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

/// A direct caller's materializer creates a missing target directory when it
/// allocates the first file.
#[cfg(unix)]
#[test]
fn allocate_file_paths_creates_a_missing_target_directory_at_the_first_file() {
    use openjd_model::symbol_table::SymbolTable;

    let tmp = TempDir::new().unwrap();
    let missing = tmp.path().join("missing").join("embedded_files");
    let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, missing.clone(), "test-session");
    let mut st = SymbolTable::new();

    ef.allocate_file_paths(
        &[embedded_file_with_filename(
            "script",
            "script.sh",
            Some("safe"),
        )],
        &mut st,
    )
    .unwrap();

    // The directory exists after allocation, and a named file is not
    // created until phase 2.
    assert!(missing.is_dir());
    assert!(sorted_file_names(&missing).is_empty());
    ef.write_file_contents(&st, None).unwrap();
    assert_eq!(
        fs::read_to_string(missing.join("script.sh")).unwrap(),
        "safe"
    );
}

/// A direct caller's missing target directory spelled with a trailing `/.`
/// or `//`, or with both, is created at the first file, named or unnamed,
/// as one spelled without a marker is: allocation creates and opens it by
/// the path without the markers. The registered path keeps the caller's
/// spelling, and the file is written into the created directory.
#[cfg(unix)]
#[test]
fn allocate_file_paths_creates_a_missing_target_directory_spelled_with_trailing_markers() {
    use openjd_model::symbol_table::SymbolTable;

    for (spelling, created) in [
        ("missing/.", "missing"),
        ("a/b/c/.", "a/b/c"),
        ("missing//", "missing"),
        ("missing/./", "missing"),
    ] {
        for named in [true, false] {
            let case = format!("{spelling:?} named={named}");
            let tmp = TempDir::new().unwrap();
            let spelled = std::path::PathBuf::from(format!("{}/{spelling}", tmp.path().display()));
            let mut ef =
                EmbeddedFiles::new(EmbeddedFilesScope::Step, spelled.clone(), "test-session");
            let file = openjd_model::job::EmbeddedFile {
                name: "script".to_string(),
                file_type: openjd_model::types::FileType::Text,
                filename: named.then(|| "script.sh".to_string()),
                data: Some(openjd_expr::format_string::FormatString::new("safe").unwrap()),
                runnable: None,
                end_of_line: None,
            };
            let mut st = SymbolTable::new();

            ef.allocate_file_paths(&[file], &mut st)
                .unwrap_or_else(|error| panic!("{case}: {error}"));
            ef.write_file_contents(&st, None)
                .unwrap_or_else(|error| panic!("{case}: {error}"));

            let directory = tmp.path().join(created);
            assert!(directory.is_dir(), "{case}");
            let registered = std::path::PathBuf::from(
                st.get_value("Task.File.script")
                    .expect("the path is registered")
                    .to_display_string(),
            );
            let file_name = registered.file_name().expect("a file name").to_owned();
            if named {
                assert_eq!(file_name, "script.sh", "{case}");
            }
            assert_eq!(
                registered.as_os_str(),
                spelled.join(&file_name).as_os_str(),
                "{case}"
            );
            assert_eq!(
                fs::read_to_string(directory.join(&file_name)).unwrap(),
                "safe",
                "{case}"
            );
            assert_eq!(sorted_file_names(&directory).len(), 1, "{case}");
        }
    }
}

/// The public `StepScriptRunner::new` takes a files directory that its
/// materializer creates at the first file, so a missing one spelled with a
/// trailing `/.` is created, and the step's embedded file is written into
/// it before the action runs.
#[cfg(unix)]
#[tokio::test]
async fn public_step_script_runner_creates_a_missing_files_directory_spelled_with_a_trailing_dot() {
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::{Action, StepActions, StepScript};
    use openjd_sessions::action::ActionState;
    use openjd_sessions::runner::step_script::StepScriptRunner;

    let tmp = TempDir::new().unwrap();
    let files = std::path::PathBuf::from(format!("{}/files/.", tmp.path().display()));
    let mut runner = StepScriptRunner::new("test-session", tmp.path().to_path_buf(), files, None);
    let script = StepScript {
        let_bindings: None,
        actions: StepActions {
            on_run: Action {
                command: FormatString::new("true").unwrap(),
                args: None,
                timeout: None,
                cancelation: None,
            },
        },
        embedded_files: Some(vec![embedded_file_with_filename(
            "script",
            "script.sh",
            Some("safe"),
        )]),
    };
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();

    let result = runner
        .run(
            &script,
            &openjd_model::symbol_table::SymbolTable::new(),
            None,
            &std::collections::HashMap::new(),
            tx,
        )
        .await
        .unwrap();

    assert_eq!(result.state, ActionState::Success);
    assert_eq!(
        fs::read_to_string(tmp.path().join("files").join("script.sh")).unwrap(),
        "safe"
    );
}

/// Both public runner constructors take a `files_directory` in which each
/// action allocates its embedded files, so a relative directory, or a
/// symbolic link at its final component, fails the action at the first
/// embedded file with `SessionError::EmbeddedFile`, before the action runs:
/// the relative directory is not created, and nothing is written through the
/// link.
#[cfg(unix)]
#[tokio::test]
async fn public_script_runners_refuse_a_relative_or_symbolic_link_files_directory() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::runner::env_script::EnvironmentScriptRunner;
    use openjd_sessions::runner::step_script::StepScriptRunner;
    use openjd_sessions::SessionError;
    use std::collections::HashMap;

    let tmp = TempDir::new().unwrap();
    let victim = tmp.path().join("victim");
    fs::create_dir(&victim).unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&victim, &link).unwrap();
    let relative = std::path::PathBuf::from(format!(
        "openjd-test-relative-runner-files-{}",
        std::process::id()
    ));
    assert!(!relative.exists(), "{relative:?} exists before the test");
    let _cleanup = RemoveIfCreated(relative.clone());
    // Linux reports ENOTDIR for `O_NOFOLLOW | O_DIRECTORY` on a symbolic
    // link, and Apple's open(2) documents ELOOP, so either is accepted.
    let link_messages = |name: &str| {
        [nix::libc::ENOTDIR, nix::libc::ELOOP].map(|code| {
            format!(
                "Failed to write embedded file '{name}': could not open the embedded-files directory {}: {}",
                link.display(),
                std::io::Error::from_raw_os_error(code)
            )
        })
    };

    for files_directory in [relative.clone(), link.clone()] {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let step_error = StepScriptRunner::new(
            "test-session",
            tmp.path().to_path_buf(),
            files_directory.clone(),
            None,
        )
        .run(
            &step_script_with_embedded_file("step.sh"),
            &SymbolTable::new(),
            None,
            &HashMap::new(),
            tx,
        )
        .await
        .unwrap_err();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let environment = environment_with_embedded_file(
            environment_actions(Some(true_action()), None, None),
            None,
            "env.sh",
        );
        let environment_error = EnvironmentScriptRunner::new(
            "test-session",
            tmp.path().to_path_buf(),
            files_directory.clone(),
            None,
        )
        .enter(&environment, &SymbolTable::new(), None, &HashMap::new(), tx)
        .await
        .unwrap_err();

        for (error, name) in [(step_error, "Data"), (environment_error, "F")] {
            let message = error.to_string();
            if files_directory == relative {
                assert_eq!(
                    message,
                    format!(
                        "Failed to write embedded file '{name}': the embedded-files directory '{}' must be an absolute path",
                        relative.display()
                    )
                );
            } else {
                assert!(
                    link_messages(name).contains(&message),
                    "unexpected message: {message}"
                );
            }
            assert!(
                matches!(&error, SessionError::EmbeddedFile { name: error_name, .. } if error_name == name),
                "unexpected error: {error:?}"
            );
        }
    }
    assert!(!relative.exists(), "{relative:?} was created");
    assert!(sorted_file_names(&victim).is_empty());
}

/// Public runner constructors have no public helper attachment. A non-process
/// `user` can still configure embedded-file permissions, but dispatching an
/// action through either runner fails with `SessionError::Runtime` instead of
/// running it as that user. Cross-user callers must construct a `Session`.
#[cfg(unix)]
#[tokio::test]
async fn public_script_runners_reject_a_non_process_user_without_a_helper() {
    use openjd_model::job::{StepActions, StepScript};
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::runner::env_script::EnvironmentScriptRunner;
    use openjd_sessions::runner::step_script::StepScriptRunner;
    use openjd_sessions::session_user::PosixSessionUser;
    use openjd_sessions::{SessionError, SessionUser};
    use std::collections::HashMap;
    use std::sync::Arc;

    let tmp = TempDir::new().unwrap();
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .expect("the process group must have a name");
    let user: Arc<dyn SessionUser> = Arc::new(PosixSessionUser::new(
        "openjd-test-user-not-the-process-user",
        Some(&group.name),
    ));
    assert!(!user.is_process_user());
    let expected = "Cross-user subprocess execution requires the helper binary. Use run_via_helper instead of run_subprocess for cross-user actions.";

    let step = StepScript {
        let_bindings: None,
        actions: StepActions {
            on_run: true_action(),
        },
        embedded_files: None,
    };
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let step_error = StepScriptRunner::new(
        "test-session",
        tmp.path().to_path_buf(),
        tmp.path().join("files"),
        Some(user.clone()),
    )
    .run(&step, &SymbolTable::new(), None, &HashMap::new(), tx)
    .await
    .unwrap_err();

    let environment: openjd_model::job::Environment = serde_json::from_value(serde_json::json!({
        "name": "Environment",
        "script": {"actions": {"onEnter": {"command": "true"}}}
    }))
    .unwrap();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let environment_error = EnvironmentScriptRunner::new(
        "test-session",
        tmp.path().to_path_buf(),
        tmp.path().join("files"),
        Some(user),
    )
    .enter(&environment, &SymbolTable::new(), None, &HashMap::new(), tx)
    .await
    .unwrap_err();

    for error in [step_error, environment_error] {
        assert_eq!(error.to_string(), expected);
        assert!(matches!(error, SessionError::Runtime(message) if message == expected));
    }
}

/// Allocation registers each path in the symbol table, and a path the
/// symbol table rejects is `SessionError::Runtime`. Here `Task.File` is
/// already a value, so `Task.File.script` cannot be set beneath it.
#[test]
fn allocate_file_paths_reports_a_path_the_symbol_table_rejects_as_a_runtime_error() {
    use openjd_expr::ExprValue;
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::SessionError;

    let tmp = TempDir::new().unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let mut st = SymbolTable::new();
    st.set("Task.File", ExprValue::String("not a table".to_string()))
        .unwrap();
    let file = openjd_model::job::EmbeddedFile {
        name: "script".to_string(),
        file_type: openjd_model::types::FileType::Text,
        filename: Some("script.sh".to_string()),
        data: Some(openjd_expr::format_string::FormatString::new("safe").unwrap()),
        runnable: None,
        end_of_line: None,
    };

    let error = ef.allocate_file_paths(&[file], &mut st).unwrap_err();

    assert_eq!(
        error.to_string(),
        "Failed to set Task.File.script: Cannot set 'Task.File.script': 'File' is not a table"
    );
    assert!(matches!(error, SessionError::Runtime(_)));
}

/// An unnamed file without `data` keeps its empty reservation from phase 1
/// through phase 2, with mode 0o600.
#[cfg(unix)]
#[test]
fn unnamed_file_without_data_keeps_its_reservation_through_phase_2() {
    use openjd_model::symbol_table::SymbolTable;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let mut ef = EmbeddedFiles::new(
        EmbeddedFilesScope::Step,
        tmp.path().to_path_buf(),
        "test-session",
    );
    let file = openjd_model::job::EmbeddedFile {
        name: "unnamed".to_string(),
        file_type: openjd_model::types::FileType::Text,
        filename: None,
        data: None,
        runnable: None,
        end_of_line: None,
    };
    let mut st = SymbolTable::new();
    ef.allocate_file_paths(&[file], &mut st).unwrap();
    let reserved = std::path::PathBuf::from(
        st.get_value("Task.File.unnamed")
            .expect("the reservation is registered")
            .to_display_string(),
    );

    ef.write_file_contents(&st, None).unwrap();

    assert_eq!(sorted_file_names(tmp.path()).len(), 1);
    assert_eq!(fs::read(&reserved).unwrap(), b"");
    assert_eq!(
        fs::metadata(&reserved).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

/// The files directory anchor needs read permission on the target
/// directory, so a direct caller's allocation fails at the first file for a
/// target with mode 0o300. Root bypasses permission checks, so the test
/// skips itself when the process runs as root.
#[cfg(unix)]
#[test]
fn allocate_file_paths_rejects_a_target_directory_without_read_permission() {
    use openjd_model::symbol_table::SymbolTable;
    use openjd_sessions::SessionError;
    use std::os::unix::fs::PermissionsExt;

    if nix::unistd::geteuid().is_root() {
        eprintln!("skipping: root bypasses permission checks");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let target = tmp.path().join("embedded_files");
    fs::create_dir(&target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o300)).unwrap();
    let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, target.clone(), "test-session");
    let mut st = SymbolTable::new();

    let result = ef.allocate_file_paths(
        &[embedded_file_with_filename(
            "script",
            "script.sh",
            Some("safe"),
        )],
        &mut st,
    );
    // Restore read permission before asserting, so a failure still leaves a
    // directory the temporary directory's cleanup can list and remove.
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();

    let error = result.unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "Failed to write embedded file 'script': could not open the embedded-files directory {}: {}",
            target.display(),
            std::io::Error::from_raw_os_error(nix::libc::EACCES)
        )
    );
    match error {
        SessionError::EmbeddedFile { name, source } => {
            assert_eq!(name, "script");
            assert_eq!(source.kind(), std::io::ErrorKind::PermissionDenied);
            assert_eq!(original_os_error(&source), Some(nix::libc::EACCES));
        }
        other => panic!("unexpected error: {other}"),
    }
    assert!(sorted_file_names(&target).is_empty());
}

/// The first operating-system error code in `error`'s source chain,
/// starting with `error` itself.
#[cfg(unix)]
fn original_os_error(error: &std::io::Error) -> Option<i32> {
    let mut next: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = next {
        if let Some(code) = current
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::raw_os_error)
        {
            return Some(code);
        }
        next = current.source();
    }
    None
}

// === Session actions write embedded files beneath the session's anchor ===
//
// A cross-user session's working directory is group-writable, so its job
// user can rename the embedded-files directory and put an empty directory in
// its place. Each test below does that to a session built by
// `Session::with_config`, then runs one public action with embedded files,
// and checks that the files land in the renamed original directory.

/// A session built by `Session::with_config` under `root`, with its
/// embedded-files directory renamed to `held` and replaced by an empty
/// directory at its path, `replacement`.
#[cfg(unix)]
struct SessionWithReplacedFilesDirectory {
    session: openjd_sessions::session::Session,
    held: std::path::PathBuf,
    replacement: std::path::PathBuf,
}

#[cfg(unix)]
fn session_with_replaced_files_directory(
    root: &std::path::Path,
) -> SessionWithReplacedFilesDirectory {
    use openjd_sessions::session::{Session, SessionConfig};

    let session = Session::with_config(SessionConfig {
        limits: Default::default(),
        session_id: "anchor-test".into(),
        job_parameter_values: Default::default(),
        session_root_directory: Some(root.to_path_buf()),
        path_mapping_rules: None,
        retain_working_dir: false,
        callback: None,
        os_env_vars: None,
        user: None,
        profile: None,
        cancel_token: None,
        debug_collect_stdout: false,
        echo_openjd_directives: true,
        sticky_bit_policy: openjd_sessions::StickyBitPolicy::Disabled,
    })
    .unwrap();
    let replacement = session.files_directory().to_path_buf();
    let held = root.join("embedded_files.held");
    fs::rename(&replacement, &held).unwrap();
    fs::create_dir(&replacement).unwrap();
    SessionWithReplacedFilesDirectory {
        session,
        held,
        replacement,
    }
}

/// An action that runs `true`.
#[cfg(unix)]
fn true_action() -> openjd_model::job::Action {
    openjd_model::job::Action {
        command: openjd_expr::format_string::FormatString::new("true").unwrap(),
        args: None,
        timeout: None,
        cancelation: None,
    }
}

/// An environment with the given actions, optional `let` bindings, and one
/// embedded file, `filename`.
#[cfg(unix)]
fn environment_with_embedded_file(
    actions: openjd_model::job::EnvironmentActions,
    let_bindings: Option<Vec<String>>,
    filename: &str,
) -> openjd_model::job::Environment {
    openjd_model::job::Environment {
        name: "E".to_string(),
        description: None,
        script: Some(openjd_model::job::EnvironmentScript {
            let_bindings,
            actions,
            embedded_files: Some(vec![embedded_file_with_filename(
                "F",
                filename,
                Some("safe"),
            )]),
        }),
        variables: None,
        resolved_symtab: None,
    }
}

/// `EnvironmentActions` with only the actions given.
#[cfg(unix)]
fn environment_actions(
    on_enter: Option<openjd_model::job::Action>,
    on_wrap_task_run: Option<openjd_model::job::Action>,
    on_exit: Option<openjd_model::job::Action>,
) -> openjd_model::job::EnvironmentActions {
    openjd_model::job::EnvironmentActions {
        on_enter,
        on_wrap_env_enter: None,
        on_wrap_task_run,
        on_wrap_env_exit: None,
        on_exit,
    }
}

/// A step script that runs `true` with one embedded file, `filename`.
#[cfg(unix)]
fn step_script_with_embedded_file(filename: &str) -> openjd_model::job::StepScript {
    openjd_model::job::StepScript {
        let_bindings: None,
        actions: openjd_model::job::StepActions {
            on_run: true_action(),
        },
        embedded_files: Some(vec![embedded_file_with_filename(
            "Data",
            filename,
            Some("safe"),
        )]),
    }
}

/// Assert that `held` holds exactly `expected`, each with the contents
/// `safe`, and that `replacement` is empty.
#[cfg(unix)]
fn assert_written_beneath_the_anchor(
    replaced: &SessionWithReplacedFilesDirectory,
    expected: &[&str],
) {
    assert_eq!(sorted_file_names(&replaced.held), expected);
    for name in expected {
        assert_eq!(
            fs::read_to_string(replaced.held.join(name)).unwrap(),
            "safe"
        );
    }
    assert!(
        sorted_file_names(&replaced.replacement).is_empty(),
        "{:?}",
        sorted_file_names(&replaced.replacement)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn run_task_writes_embedded_files_beneath_the_session_anchor() {
    let tmp = TempDir::new().unwrap();
    let mut replaced = session_with_replaced_files_directory(tmp.path());

    let result = replaced
        .session
        .run_task(
            "S",
            &step_script_with_embedded_file("task.txt"),
            None,
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(result.state, openjd_sessions::action::ActionState::Success);
    assert_written_beneath_the_anchor(&replaced, &["task.txt"]);
}

#[cfg(unix)]
#[tokio::test]
async fn enter_environment_writes_embedded_files_beneath_the_session_anchor() {
    let tmp = TempDir::new().unwrap();
    let mut replaced = session_with_replaced_files_directory(tmp.path());
    let environment = environment_with_embedded_file(
        environment_actions(Some(true_action()), None, None),
        None,
        "enter.txt",
    );

    replaced
        .session
        .enter_environment(&environment, None, None, None)
        .await
        .unwrap();

    assert_written_beneath_the_anchor(&replaced, &["enter.txt"]);
}

/// The environment runner materializes files in a separate branch when the
/// environment also has `let` bindings.
#[cfg(unix)]
#[tokio::test]
async fn enter_environment_with_let_bindings_writes_embedded_files_beneath_the_session_anchor() {
    let tmp = TempDir::new().unwrap();
    let mut replaced = session_with_replaced_files_directory(tmp.path());
    let environment = environment_with_embedded_file(
        environment_actions(Some(true_action()), None, None),
        Some(vec!["x = 1".to_string()]),
        "enter-let.txt",
    );

    replaced
        .session
        .enter_environment(&environment, None, None, None)
        .await
        .unwrap();

    assert_written_beneath_the_anchor(&replaced, &["enter-let.txt"]);
}

#[cfg(unix)]
#[tokio::test]
async fn exit_environment_writes_embedded_files_beneath_the_session_anchor() {
    let tmp = TempDir::new().unwrap();
    let mut replaced = session_with_replaced_files_directory(tmp.path());
    let environment = environment_with_embedded_file(
        environment_actions(None, None, Some(true_action())),
        None,
        "exit.txt",
    );
    let identifier = replaced
        .session
        .enter_environment(&environment, None, None, None)
        .await
        .unwrap();

    replaced
        .session
        .exit_environment(&identifier, None, false, None)
        .await
        .unwrap();

    assert_written_beneath_the_anchor(&replaced, &["exit.txt"]);
}

/// A task inside a wrap environment materializes the wrap environment's
/// files for its `onWrapTaskRun` hook and the step's own files for the
/// wrapped scope, both through the session's anchor.
#[cfg(unix)]
#[tokio::test]
async fn wrapped_run_task_writes_embedded_files_beneath_the_session_anchor() {
    let tmp = TempDir::new().unwrap();
    let mut replaced = session_with_replaced_files_directory(tmp.path());
    let wrap_environment = environment_with_embedded_file(
        environment_actions(Some(true_action()), Some(true_action()), None),
        None,
        "wrap.txt",
    );
    replaced
        .session
        .enter_environment(&wrap_environment, None, None, None)
        .await
        .unwrap();
    // Entering the wrap environment ran its `onEnter`, which wrote
    // `wrap.txt` through the anchor. Remove it so the task's write of it
    // through the wrap-environment cache is what the assertion sees.
    fs::remove_file(replaced.held.join("wrap.txt")).unwrap();

    let result = replaced
        .session
        .run_task(
            "S",
            &step_script_with_embedded_file("inner.txt"),
            None,
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(result.state, openjd_sessions::action::ActionState::Success);
    assert_written_beneath_the_anchor(&replaced, &["inner.txt", "wrap.txt"]);
}

/// Entering and exiting an environment inside a wrap environment runs the
/// wrap environment's `onWrapEnvEnter` and `onWrapEnvExit` hooks. Each
/// materializes the wrap environment's files and the inner environment's
/// own files for the wrapped scope, both through the session's anchor.
#[cfg(unix)]
#[tokio::test]
async fn wrapped_enter_and_exit_environment_write_embedded_files_beneath_the_session_anchor() {
    let tmp = TempDir::new().unwrap();
    let mut replaced = session_with_replaced_files_directory(tmp.path());
    let mut wrap_actions = environment_actions(Some(true_action()), None, None);
    wrap_actions.on_wrap_env_enter = Some(true_action());
    wrap_actions.on_wrap_env_exit = Some(true_action());
    let wrap_environment = environment_with_embedded_file(wrap_actions, None, "wrap.txt");
    replaced
        .session
        .enter_environment(&wrap_environment, None, None, None)
        .await
        .unwrap();
    fs::remove_file(replaced.held.join("wrap.txt")).unwrap();
    let inner_environment = openjd_model::job::Environment {
        name: "Inner".to_string(),
        ..environment_with_embedded_file(
            environment_actions(Some(true_action()), None, Some(true_action())),
            None,
            "inner.txt",
        )
    };

    let identifier = replaced
        .session
        .enter_environment(&inner_environment, None, None, None)
        .await
        .unwrap();

    assert_written_beneath_the_anchor(&replaced, &["inner.txt", "wrap.txt"]);
    for name in ["inner.txt", "wrap.txt"] {
        fs::remove_file(replaced.held.join(name)).unwrap();
    }

    replaced
        .session
        .exit_environment(&identifier, None, false, None)
        .await
        .unwrap();

    assert_written_beneath_the_anchor(&replaced, &["inner.txt", "wrap.txt"]);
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
