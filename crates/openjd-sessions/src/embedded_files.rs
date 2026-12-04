// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Embedded file materialization.
//!
//! Mirrors Python `_embedded_files.py`.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use openjd_expr::function_library::FunctionLibrary;
use openjd_expr::path_mapping::PathFormat;
use openjd_expr::ExprValue;
use openjd_model::job::EmbeddedFile;
use openjd_model::symbol_table::SymbolTable;

use crate::error::SessionError;
use crate::logging::LogContent;
use crate::session_log;
use crate::session_user::SessionUser;

/// Scope for embedded file symbol table entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub enum EmbeddedFilesScope {
    Step,
    Env,
}

impl EmbeddedFilesScope {
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn prefix(&self) -> &'static str {
        match self {
            EmbeddedFilesScope::Step => "Task.File",
            EmbeddedFilesScope::Env => "Env.File",
        }
    }
}

/// Line ending mode for embedded files.
pub use openjd_model::types::EndOfLine;

/// Convert line endings in data based on the specified mode.
pub fn convert_line_endings(data: &str, eol: EndOfLine) -> Vec<u8> {
    match eol {
        EndOfLine::Lf => data.replace("\r\n", "\n").into_bytes(),
        EndOfLine::Crlf => {
            let normalized = data.replace("\r\n", "\n");
            normalized.replace('\n', "\r\n").into_bytes()
        }
        EndOfLine::Auto => {
            #[cfg(windows)]
            {
                convert_line_endings(data, EndOfLine::Crlf)
            }
            #[cfg(not(windows))]
            {
                convert_line_endings(data, EndOfLine::Lf)
            }
        }
    }
}

/// How an embedded-file path is opened for writing.
#[derive(Clone, Copy)]
enum EmbeddedFileOpenMode {
    /// Create a new file and reject any existing path.
    CreateNew,
    /// Create the file, or truncate it when it already exists as a regular
    /// file.
    CreateOrTruncate,
}

/// The file types that the POSIX embedded-file and permission checks tell
/// apart.
///
/// [`PosixFileType::from_stat`] is the one classifier behind every such
/// check. The embedded-file checks [`ensure_regular_file`] and
/// [`ensure_regular_file_stat`] accept only a regular file, and the
/// permission helper [`open_path_no_follow`] also accepts a directory.
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PosixFileType {
    RegularFile,
    Directory,
    SymbolicLink,
    /// A FIFO, a socket, a device, or any other type.
    Other,
}

#[cfg(unix)]
impl PosixFileType {
    /// Classify a `stat` result by the file type bits of its `st_mode`.
    fn from_stat(stat: &nix::libc::stat) -> Self {
        use nix::sys::stat::SFlag;

        let kind = stat.st_mode & SFlag::S_IFMT.bits();
        if kind == SFlag::S_IFREG.bits() {
            Self::RegularFile
        } else if kind == SFlag::S_IFDIR.bits() {
            Self::Directory
        } else if kind == SFlag::S_IFLNK.bits() {
            Self::SymbolicLink
        } else {
            Self::Other
        }
    }
}

/// The error for a symbolic link at the final component of a path that the
/// POSIX checks inspect: `ELOOP`, the error an `O_NOFOLLOW` open of a link
/// gives on Linux and macOS.
#[cfg(unix)]
fn symbolic_link_error() -> std::io::Error {
    std::io::Error::from_raw_os_error(nix::libc::ELOOP)
}

/// The error for an embedded-file path that exists but is not a regular file.
///
/// [`ensure_regular_file_stat`] returns it, and so does
/// [`ensure_regular_file`], which applies that check to an open descriptor.
#[cfg(unix)]
fn not_a_regular_file_error() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "embedded-file path is not a regular file",
    )
}

/// Open the embedded-file path `path` for writing, creating missing parent
/// directories first.
///
/// On POSIX, [`open_embedded_file_at`], which holds the POSIX open flags and
/// the regular-file check, opens the whole path relative to the current
/// directory (`AT_FDCWD`), as `open(2)` would. Only the final component is
/// protected: a symbolic link there is rejected, while a symbolic link
/// elsewhere in the path is followed. The open needs the permissions
/// `open(2)` needs, such as write and search permission on the parent
/// directory to create the file, and no read permission on the parent. A
/// path whose final component is empty, `.`, or `..` names no file and is
/// rejected with `InvalidInput` before any directory is created. Other
/// platforms open `path` with [`OpenOptions`].
fn open_embedded_file_by_path(
    path: &Path,
    mode: EmbeddedFileOpenMode,
) -> Result<File, std::io::Error> {
    #[cfg(unix)]
    ensure_path_has_a_file_name(path)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        open_embedded_file_at(nix::fcntl::AT_FDCWD, path, mode)
    }
    #[cfg(not(unix))]
    {
        let mut options = OpenOptions::new();
        options.write(true);
        match mode {
            EmbeddedFileOpenMode::CreateNew => {
                options.create_new(true);
            }
            EmbeddedFileOpenMode::CreateOrTruncate => {
                options.create(true).truncate(true);
            }
        }
        options.open(path)
    }
}

/// Reject, with `InvalidInput`, an embedded-file path whose final component
/// names no file.
///
/// The final component is the bytes after the last `/`, or the whole path
/// when it has no `/`. When it is empty, `.`, or `..`, the path names a
/// directory, so it is rejected. A final component that only ends in a dot,
/// such as `foo.`, names a file and is accepted. The check reads the path's
/// bytes rather than using [`Path::file_name`], which ignores a trailing `/`
/// or `/.`.
///
/// The public writers use this check because an embedded-file path must name
/// a file: a trailing `/` or `/.`, which names a directory, is an error. The
/// permission and anchor opens take a path that names a file *or* a
/// directory, so they use [`path_without_trailing_directory_markers`]
/// instead, which strips a trailing `/` or `/.` rather than rejecting it.
#[cfg(unix)]
fn ensure_path_has_a_file_name(path: &Path) -> Result<(), std::io::Error> {
    use std::os::unix::ffi::OsStrExt;

    let bytes = path.as_os_str().as_bytes();
    let file_name = match bytes.iter().rposition(|&byte| byte == b'/') {
        Some(slash) => &bytes[slash + 1..],
        None => bytes,
    };
    if file_name.is_empty() || file_name == b"." || file_name == b".." {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("embedded-file path '{}' has no file name", path.display()),
        ));
    }
    Ok(())
}

/// The path to open with `O_NOFOLLOW` for a caller-supplied path that names
/// a file or a directory, with any trailing directory markers removed.
///
/// A trailing `/` or `/.` is a legitimate way to name a directory, but on
/// Linux an `O_NOFOLLOW` open of a path that ends in one follows a symbolic
/// link in the final component instead of refusing it, so the final-component
/// protection is lost. This strips trailing separators and trailing `.`
/// components, so `x/` and `x/.` both open as `x`, whose final component
/// `O_NOFOLLOW` then protects. The interior of the path is kept byte for
/// byte; only the trailing markers are removed.
///
/// A path whose final component is `..`, and a path with no final component
/// (empty, or only separators and `.` components such as `.`), name no single
/// final component to protect, so they are rejected with `InvalidInput`.
///
/// This is the one home of the rule for both opens that need it:
/// [`open_directory_no_follow`] (the anchor) and [`open_path_no_follow`] (the
/// cross-user permission change). The public writers do not use it; they name
/// a file, so [`ensure_path_has_a_file_name`] rejects a trailing `/` instead.
#[cfg(unix)]
fn path_without_trailing_directory_markers(path: &Path) -> Result<PathBuf, std::io::Error> {
    use std::os::unix::ffi::OsStrExt;

    let reject = |reason: &str| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("path '{}' {reason}", path.display()),
        )
    };
    let bytes = path.as_os_str().as_bytes();
    if bytes.is_empty() {
        return Err(reject("has no final component"));
    }
    // Trim trailing `/` separators and trailing `.` components, but never past
    // a leading `/` (the root). A `.` component is the byte `.` preceded by a
    // separator; a filename such as `foo.` or `.hidden` is left alone.
    let mut end = bytes.len();
    loop {
        while end > 1 && bytes[end - 1] == b'/' {
            end -= 1;
        }
        if end >= 2 && bytes[end - 1] == b'.' && bytes[end - 2] == b'/' {
            end -= 1;
            continue;
        }
        if end == 1 && bytes[0] == b'.' {
            return Err(reject("has no final component"));
        }
        break;
    }
    let trimmed = &bytes[..end];
    let final_component = match trimmed.iter().rposition(|&byte| byte == b'/') {
        Some(slash) => &trimmed[slash + 1..],
        None => trimmed,
    };
    if final_component == b".." {
        return Err(reject("has '..' as its final component"));
    }
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(trimmed)))
}

/// Open the directory `path` as a descriptor for later `openat` calls, with
/// `O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`.
///
/// A symbolic link in the final component is rejected. Linux reports
/// `ENOTDIR` for such a link. Apple's open(2) documents `ELOOP` for
/// `O_NOFOLLOW` and `ENOTDIR` for `O_DIRECTORY`. The open needs read
/// permission on the directory, unless the process can bypass permission
/// checks. A trailing `/` or `/.`, which would otherwise make the open follow
/// a symbolic link in the final component, is first removed by
/// [`path_without_trailing_directory_markers`].
#[cfg(unix)]
fn open_directory_no_follow(path: &Path) -> Result<File, std::io::Error> {
    use nix::fcntl::OFlag;

    let path = path_without_trailing_directory_markers(path)?;
    nix::fcntl::open(
        path.as_path(),
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        nix::sys::stat::Mode::empty(),
    )
    .map(File::from)
    .map_err(std::io::Error::from)
}

/// Open the files directory anchor: the descriptor for the embedded-files
/// directory beneath which every POSIX materialization resolves file names.
///
/// The directory must exist, its final component must not be a symbolic
/// link, and the process needs read permission on it (see
/// [`open_directory_no_follow`], which removes a trailing `/` or `/.` so the
/// symbolic-link check applies to the directory's real final component).
/// [`Session::with_config`](crate::Session::with_config)
/// opens the session's anchor with it, and
/// [`EmbeddedFiles::allocate_file_paths`] opens one with it at the first file
/// when no session supplied an anchor. Each caller adds its own error
/// context.
#[cfg(unix)]
pub(crate) fn open_files_directory_anchor(directory: &Path) -> Result<Arc<File>, std::io::Error> {
    open_directory_no_follow(directory).map(Arc::new)
}

/// Open `path`, resolved relative to the directory `directory` as `openat(2)`
/// resolves it, for writing.
///
/// This is the one POSIX home of the embedded-file open rule. The flags are
/// `O_WRONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC` with `O_CREAT | O_EXCL`
/// or `O_CREAT | O_TRUNC`, and the creation mode is 0o666 before the umask.
/// A symbolic link in the final component of `path` fails the open, a FIFO
/// without a reader fails it with `ENXIO` instead of blocking, and an opened
/// file that is not a regular file is rejected with `InvalidInput`.
///
/// The materializer passes the files directory anchor and a single file
/// name, so the open resolves beneath the directory inode the anchor holds,
/// even when that directory's pathname is replaced.
/// [`open_embedded_file_by_path`] passes `AT_FDCWD` and the caller's whole
/// path, which the kernel resolves as `open(2)` resolves it: relative to the
/// current directory unless the path is absolute, following a symbolic link
/// in any component but the last.
#[cfg(unix)]
fn open_embedded_file_at(
    directory: impl std::os::fd::AsFd,
    path: &Path,
    mode: EmbeddedFileOpenMode,
) -> Result<File, std::io::Error> {
    use nix::fcntl::{openat, OFlag};
    use nix::sys::stat::Mode;

    let mut flags = OFlag::O_WRONLY | OFlag::O_NONBLOCK | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    match mode {
        EmbeddedFileOpenMode::CreateNew => flags |= OFlag::O_CREAT | OFlag::O_EXCL,
        EmbeddedFileOpenMode::CreateOrTruncate => flags |= OFlag::O_CREAT | OFlag::O_TRUNC,
    }
    let file = openat(directory, path, flags, Mode::from_bits_truncate(0o666))
        .map_err(std::io::Error::from)?;
    let file = File::from(file);
    ensure_regular_file(&file)?;
    Ok(file)
}

/// Check a `stat` result obtained without following a symbolic link: a
/// symbolic link is [`symbolic_link_error`], and any other type that is not
/// a regular file is [`not_a_regular_file_error`]. [`ensure_regular_file`]
/// applies this check to an open descriptor.
#[cfg(unix)]
fn ensure_regular_file_stat(stat: &nix::libc::stat) -> Result<(), std::io::Error> {
    match PosixFileType::from_stat(stat) {
        PosixFileType::RegularFile => Ok(()),
        PosixFileType::SymbolicLink => Err(symbolic_link_error()),
        PosixFileType::Directory | PosixFileType::Other => Err(not_a_regular_file_error()),
    }
}

/// Ensure a named file with no data exists, without opening an existing file.
///
/// An absent file is created with the exclusive create that reserves unnamed
/// files, [`open_embedded_file_at`] with [`EmbeddedFileOpenMode::CreateNew`].
#[cfg(unix)]
fn ensure_file_exists_at(
    directory: &File,
    basename: &std::ffi::OsStr,
) -> Result<(), std::io::Error> {
    ensure_file_exists_at_with(directory, basename, || {})
}

/// [`ensure_file_exists_at`] with a hook run after the existence check and
/// before the exclusive create, so tests can exercise a concurrent creation.
#[cfg(unix)]
fn ensure_file_exists_at_with(
    directory: &File,
    basename: &std::ffi::OsStr,
    before_create: impl FnOnce(),
) -> Result<(), std::io::Error> {
    use nix::sys::stat::fstatat;
    use std::os::fd::AsFd;

    let mut before_create = Some(before_create);
    let exists = || -> Result<bool, std::io::Error> {
        match fstatat(
            directory.as_fd(),
            basename,
            nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW,
        ) {
            Ok(stat) => {
                ensure_regular_file_stat(&stat)?;
                Ok(true)
            }
            Err(nix::errno::Errno::ENOENT) => Ok(false),
            Err(error) => Err(std::io::Error::from(error)),
        }
    };
    let create = || -> Result<(), std::io::Error> {
        if let Some(before_create) = before_create.take() {
            before_create();
        }
        open_embedded_file_at(
            directory,
            Path::new(basename),
            EmbeddedFileOpenMode::CreateNew,
        )
        .map(drop)
    };
    create_unless_exists(exists, create)
}

/// Create a file unless it exists, given `exists`, which reports whether an
/// acceptable file is already present (or fails for one that is not), and
/// `create`, which creates the file exclusively.
///
/// `create` runs only when `exists` reports no file. An `AlreadyExists`
/// failure from `create` means another process created the path in between,
/// so `exists` runs again and decides the outcome. Every other error is
/// returned as it is.
#[cfg(unix)]
fn create_unless_exists(
    mut exists: impl FnMut() -> Result<bool, std::io::Error>,
    mut create: impl FnMut() -> Result<(), std::io::Error>,
) -> Result<(), std::io::Error> {
    if exists()? {
        return Ok(());
    }
    match create() {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if exists()? {
                Ok(())
            } else {
                Err(error)
            }
        }
        Err(error) => Err(error),
    }
}

fn materialize_embedded_file(
    file: File,
    data: &str,
    #[cfg_attr(not(unix), allow(unused))] runnable: bool,
    end_of_line: Option<EndOfLine>,
) -> Result<File, std::io::Error> {
    let mut file = file;
    match end_of_line {
        Some(eol) => file.write_all(&convert_line_endings(data, eol))?,
        None => file.write_all(data.as_bytes())?,
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if runnable { 0o700 } else { 0o600 };
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }

    Ok(file)
}

/// Ensure a named file with no data exists at `path`, by name: an existing
/// path is left alone, and a missing one is created empty. Platforms other
/// than POSIX use it in place of [`ensure_file_exists_at`].
#[cfg(any(not(unix), test))]
fn ensure_file_exists_by_path(path: &Path) -> Result<(), std::io::Error> {
    if !path.exists() {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, b"")?;
    }
    Ok(())
}

/// Write an embedded file to disk, creating missing parent directories.
///
/// The file is written with mode 0o600 on POSIX. See
/// [`write_embedded_file_with_options`] for what POSIX rejects.
pub fn write_embedded_file(path: &Path, data: &str) -> Result<(), std::io::Error> {
    write_embedded_file_with_options(path, data, false, None)
}

/// Write an embedded file to disk with options, creating missing parent
/// directories.
///
/// On POSIX the file gets mode 0o700 when `runnable` is true and 0o600
/// otherwise, and only the final path component is protected:
///
/// - A symbolic link there is rejected without changing its target (`ELOOP`
///   on Linux and macOS).
/// - A FIFO there fails without blocking: with no reader the open fails with
///   `ENXIO`, and with a reader the open succeeds and the path is rejected
///   with `InvalidInput` before anything is written.
/// - Any other existing path that is not a regular file, such as a
///   directory, a socket, or a device, is rejected with an error, and
///   nothing is written to it.
/// - A path whose final component is empty, `.`, or `..` is rejected with
///   `InvalidInput`.
///
/// A symbolic link elsewhere in the path is followed. The path is opened as
/// `open(2)` opens it: a relative path is resolved against the current
/// directory, a path longer than the system allows fails (`ENAMETOOLONG` on
/// Linux), and creating the file needs write and search permission on the
/// parent directory, and no read permission on it.
pub fn write_embedded_file_with_options(
    path: &Path,
    data: &str,
    #[cfg_attr(not(unix), allow(unused))] runnable: bool,
    end_of_line: Option<EndOfLine>,
) -> Result<(), std::io::Error> {
    let file = open_embedded_file_by_path(path, EmbeddedFileOpenMode::CreateOrTruncate)?;
    materialize_embedded_file(file, data, runnable, end_of_line).map(drop)
}

/// Reject an open descriptor that is not a regular file: the check
/// [`ensure_regular_file_stat`] makes, applied to `fstat` of the descriptor.
#[cfg(unix)]
fn ensure_regular_file(file: &File) -> Result<(), std::io::Error> {
    ensure_regular_file_stat(&nix::sys::stat::fstat(file)?)
}

/// Why [`open_path_no_follow`] refused a path.
#[cfg(unix)]
#[derive(Debug)]
enum PermissionPathError {
    /// The open failed, or the final path component is a symbolic link
    /// (`ELOOP`).
    Open(std::io::Error),
    /// The path opened, but inspecting the opened descriptor failed.
    Inspect(std::io::Error),
    /// The path opened, and it is neither a regular file nor a directory.
    NotRegularFileOrDirectory,
}

/// The reason text for a [`PermissionPathError`], used by
/// [`chown_group_then_widen_by_path`] in its
/// [`SessionError::PathPermissions`] error. Each case names the step that
/// failed: the open, the inspection of the opened descriptor, or the file
/// type it found.
#[cfg(unix)]
fn permission_path_error_reason(error: &PermissionPathError) -> String {
    match error {
        PermissionPathError::Open(e) => {
            format!("Could not open path without following symbolic links (error: {e})")
        }
        PermissionPathError::Inspect(e) => {
            format!("Could not inspect the opened path (error: {e})")
        }
        PermissionPathError::NotRegularFileOrDirectory => {
            String::from("The path is neither a regular file nor a directory")
        }
    }
}

/// Open a path for ownership and mode changes without following a symbolic
/// link in its final component. The path must be a regular file or a
/// directory.
///
/// Linux opens with `O_PATH`, which needs no read permission on the path.
/// Other POSIX targets open the path read-only, so the process needs read
/// permission there unless it can bypass permission checks. A trailing `/`
/// or `/.` is removed first by [`path_without_trailing_directory_markers`],
/// which also rejects a final `..` and an empty path.
#[cfg(unix)]
fn open_path_no_follow(path: &Path) -> Result<File, PermissionPathError> {
    open_path_no_follow_with(path, || {})
}

/// The flag that makes [`open_path_no_follow`] return a metadata-only
/// descriptor, which needs no read permission. The code uses `O_PATH` on
/// Linux only, and opens the path read-only on other POSIX targets.
#[cfg(target_os = "linux")]
const METADATA_DESCRIPTOR_FLAG: nix::libc::c_int = nix::libc::O_PATH;
#[cfg(all(unix, not(target_os = "linux")))]
const METADATA_DESCRIPTOR_FLAG: nix::libc::c_int = 0;

/// [`open_path_no_follow`] with a hook run right before the open, so tests
/// can replace the path first.
#[cfg(unix)]
fn open_path_no_follow_with(
    path: &Path,
    before_open: impl FnOnce(),
) -> Result<File, PermissionPathError> {
    use std::os::unix::fs::OpenOptionsExt;

    let target =
        path_without_trailing_directory_markers(path).map_err(PermissionPathError::Open)?;
    before_open();
    let flags = nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK | METADATA_DESCRIPTOR_FLAG;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(&target)
        .map_err(PermissionPathError::Open)?;
    let stat = nix::sys::stat::fstat(&file)
        .map_err(|e| PermissionPathError::Inspect(std::io::Error::from(e)))?;
    match PosixFileType::from_stat(&stat) {
        // Linux `O_PATH | O_NOFOLLOW` opens the link itself instead of
        // failing, so the link is refused here as the open would be.
        PosixFileType::SymbolicLink => Err(PermissionPathError::Open(symbolic_link_error())),
        PosixFileType::RegularFile | PosixFileType::Directory => Ok(file),
        PosixFileType::Other => Err(PermissionPathError::NotRegularFileOrDirectory),
    }
}

/// Where Linux exposes this process's open descriptors as paths.
#[cfg(target_os = "linux")]
const PROC_SELF_FD_DIRECTORY: &str = "/proc/self/fd";

/// The directory [`chown_group_then_widen_by_descriptor`] changes modes through on
/// Linux: `/proc/self/fd`, or in unit tests the directory that
/// [`test_support::with_proc_fd_directory_for_test`] set for this thread.
#[cfg(target_os = "linux")]
fn proc_fd_directory() -> PathBuf {
    #[cfg(test)]
    if let Some(directory) = test_support::proc_fd_directory_for_test() {
        return directory;
    }
    PathBuf::from(PROC_SELF_FD_DIRECTORY)
}

/// Unit-test support for driving the Linux mode change as it behaves when
/// the proc filesystem is not mounted.
#[cfg(test)]
pub(crate) mod test_support {
    #[cfg(target_os = "linux")]
    use std::path::{Path, PathBuf};

    #[cfg(target_os = "linux")]
    thread_local! {
        /// The directory that stands in for `/proc/self/fd` on this thread,
        /// set by [`with_proc_fd_directory_for_test`].
        static PROC_FD_DIRECTORY_FOR_TEST: std::cell::RefCell<Option<PathBuf>> =
            const { std::cell::RefCell::new(None) };
    }

    /// The directory that stands in for `/proc/self/fd` on this thread, if
    /// [`with_proc_fd_directory_for_test`] set one.
    #[cfg(target_os = "linux")]
    pub(super) fn proc_fd_directory_for_test() -> Option<PathBuf> {
        PROC_FD_DIRECTORY_FOR_TEST.with(|d| d.borrow().clone())
    }

    /// Run `f` with `directory` standing in for `/proc/self/fd` on this
    /// thread, so a unit test can drive a public entry point as it behaves
    /// when the proc filesystem is not mounted.
    #[cfg(target_os = "linux")]
    pub(crate) fn with_proc_fd_directory_for_test<T>(directory: &Path, f: impl FnOnce() -> T) -> T {
        /// Clears the stand-in when `f` returns or panics.
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                PROC_FD_DIRECTORY_FOR_TEST.with(|d| *d.borrow_mut() = None);
            }
        }

        PROC_FD_DIRECTORY_FOR_TEST.with(|d| *d.borrow_mut() = Some(directory.to_path_buf()));
        let _reset = Reset;
        f()
    }

    /// Assert that `message` is the error a cross-user mode change on `path`
    /// gives when `proc_fd_directory`, standing in for `/proc/self/fd`, does
    /// not exist. The descriptor number in the alias is read from the
    /// message.
    #[cfg(target_os = "linux")]
    pub(crate) fn assert_missing_proc_fd_directory_message(
        message: &str,
        path: &Path,
        proc_fd_directory: &Path,
    ) {
        let prefix = format!(
            "Failed to set permissions on '{}': Could not change the mode through the descriptor alias {}/",
            path.display(),
            proc_fd_directory.display()
        );
        let descriptor = message
            .strip_prefix(&prefix)
            .and_then(|rest| rest.split(' ').next())
            .unwrap_or_else(|| panic!("unexpected message: {message}"));
        assert!(
            descriptor.parse::<u32>().is_ok(),
            "unexpected message: {message}"
        );
        assert_eq!(
            message,
            format!(
                "{prefix}{descriptor} (error: {}). This mode change needs the proc filesystem to be mounted.",
                std::io::Error::from_raw_os_error(nix::libc::ENOENT)
            )
        );
    }
}

/// Set the session user's group on the file open as `file`, then widen its
/// mode to `mode`.
///
/// The single implementation of the cross-user permission rule. Every POSIX
/// path that grants the session group access to a session file or directory
/// reaches it: embedded-file materialization passes the descriptor it wrote
/// through, and path-based callers go through
/// [`chown_group_then_widen_by_path`]. The only change to ownership is the
/// group; the owner is left unchanged (see [`set_session_group`]). `path`
/// names the file in error messages only. It fails closed: the mode is
/// widened only after the group change succeeds, so group access is never
/// granted to a group other than the session user's.
///
/// Linux changes the mode through the descriptor's alias under
/// `/proc/self/fd` ([`proc_fd_directory`]), because its metadata-only
/// `O_PATH` descriptor cannot be passed to `fchmod`. The alias needs the
/// proc filesystem to be mounted; without it the mode change fails with a
/// reason that says so, and the mode is not widened. Other POSIX platforms
/// use `fchmod`.
#[cfg(unix)]
fn chown_group_then_widen_by_descriptor(
    file: &File,
    path: &Path,
    user: &dyn SessionUser,
    mode: u32,
) -> Result<(), SessionError> {
    use std::os::unix::fs::PermissionsExt;

    set_session_group(file, path, user)?;
    // Widen only after the group change succeeds, on every platform, so
    // group access is never granted to the wrong group.
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;

        let alias = proc_fd_directory().join(file.as_raw_fd().to_string());
        fs::set_permissions(&alias, fs::Permissions::from_mode(mode)).map_err(|e| {
            SessionError::PathPermissions {
                path: path.display().to_string(),
                reason: descriptor_alias_mode_change_reason(&alias, &e),
            }
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        file.set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|e| SessionError::PathPermissions {
                path: path.display().to_string(),
                reason: e.to_string(),
            })
    }
}

/// The reason text for a failed mode change through the descriptor alias
/// `alias` under `/proc/self/fd` (see [`chown_group_then_widen_by_descriptor`]).
///
/// The hint that the proc filesystem must be mounted is added only when the
/// alias is missing (`NotFound`), which is how an unmounted `/proc` presents.
/// Any other error, such as `EPERM` from a security module, keeps `/proc`'s
/// own `/proc/self/fd` entries, so the hint would be wrong.
#[cfg(target_os = "linux")]
fn descriptor_alias_mode_change_reason(alias: &Path, error: &std::io::Error) -> String {
    let mut reason = format!(
        "Could not change the mode through the descriptor alias {} (error: {error})",
        alias.display()
    );
    if error.kind() == std::io::ErrorKind::NotFound {
        reason.push_str(". This mode change needs the proc filesystem to be mounted.");
    }
    reason
}

/// Set the group of the file open as `file` to the session user's group,
/// leaving its owner unchanged. Linux uses `fchownat` with `AT_EMPTY_PATH`,
/// and other POSIX platforms use `fchown`.
#[cfg(unix)]
fn set_session_group(file: &File, path: &Path, user: &dyn SessionUser) -> Result<(), SessionError> {
    let group = nix::unistd::Group::from_name(user.group())
        .map_err(|e| SessionError::PathPermissions {
            path: path.display().to_string(),
            reason: format!("Could not look up group '{}': {e}", user.group()),
        })?
        .ok_or_else(|| SessionError::PathPermissions {
            path: path.display().to_string(),
            reason: format!("Group '{}' not found", user.group()),
        })?;
    let ownership_error = |e: nix::errno::Errno| {
        SessionError::PathPermissions {
        path: path.display().to_string(),
        reason: format!(
            "Could not change ownership (error: {e}). Please ensure that uid {} is a member of group {}.",
            nix::unistd::geteuid(),
            user.group()
        ),
    }
    };
    #[cfg(target_os = "linux")]
    nix::unistd::fchownat(
        file,
        "",
        None,
        Some(group.gid),
        nix::fcntl::AtFlags::AT_EMPTY_PATH,
    )
    .map_err(ownership_error)?;
    #[cfg(not(target_os = "linux"))]
    nix::unistd::fchown(file, None, Some(group.gid)).map_err(ownership_error)?;
    Ok(())
}

/// Set `path`'s group to the session user's group, then widen its mode to
/// `mode`.
///
/// On POSIX, opens the path with [`open_path_no_follow`], which rejects a
/// symbolic link in the final component and any path that is neither a
/// regular file nor a directory, then applies both changes to that
/// descriptor through [`chown_group_then_widen_by_descriptor`]. Only the
/// group is changed, not the owner. It fails closed: the mode is never
/// widened unless the group change succeeds.
#[cfg(unix)]
pub(crate) fn chown_group_then_widen_by_path(
    path: &Path,
    user: &dyn SessionUser,
    mode: u32,
) -> Result<(), SessionError> {
    let file = open_path_no_follow(path).map_err(|error| SessionError::PathPermissions {
        path: path.display().to_string(),
        reason: permission_path_error_reason(&error),
    })?;
    chown_group_then_widen_by_descriptor(&file, path, user, mode)
}

/// The mode that gives the session user's group access to an embedded file:
/// 0o660 (owner and group read and write), or 0o770 (owner and group read,
/// write, and execute) when `runnable` is true. [`chown_for_user`] and
/// [`EmbeddedFiles::write_file_contents`] both use it.
#[cfg(unix)]
fn cross_user_file_mode(runnable: bool) -> u32 {
    if runnable {
        0o770
    } else {
        0o660
    }
}

/// Change ownership and permissions of a file for cross-user access.
///
/// On POSIX, sets the group to the user's group, then the mode to 0o660, or
/// 0o770 if `runnable`. Both changes go through one descriptor, opened
/// without following a symbolic link in the final path component. A trailing
/// `/` or `/.`, a legitimate way to name a directory, is removed first (by
/// the crate-private `path_without_trailing_directory_markers`), so the
/// final-component
/// protection always applies to the path's real final component rather than
/// being bypassed by the trailing marker. Errors are propagated to match
/// Python's behavior: if the group change fails, the mode is not widened
/// (security: don't grant group access to the wrong group).
///
/// On POSIX it fails with [`SessionError::PathPermissions`] when:
///
/// - the final path component is a symbolic link, including a path such as
///   `link/` or `link/.` whose trailing marker is removed before the check;
/// - the final path component is `..`, or the path is empty;
/// - the path is neither a regular file nor a directory, such as a FIFO,
///   socket, or device;
/// - the group cannot be found or set;
/// - on Linux, the proc filesystem is not mounted, because the mode change
///   goes through `/proc/self/fd/<fd>`;
/// - on other POSIX platforms, the process cannot read the path, because the
///   path is opened read-only, unless the process can bypass permission
///   checks.
#[cfg(unix)]
pub fn chown_for_user(
    path: &Path,
    user: &dyn SessionUser,
    runnable: bool,
) -> Result<(), SessionError> {
    chown_group_then_widen_by_path(path, user, cross_user_file_mode(runnable))
}

/// Set ACL permissions on a file for cross-user access (Windows).
///
/// Sets process user as full control, session user as modify access.
#[cfg(windows)]
pub fn chown_for_user(
    path: &Path,
    user: &dyn SessionUser,
    _runnable: bool,
) -> Result<(), SessionError> {
    let process_user =
        crate::win32::get_process_user().map_err(|e| SessionError::PathPermissions {
            path: path.display().to_string(),
            reason: format!("Could not determine process user: {e}"),
        })?;
    crate::win32_permissions::set_permissions(
        &path.to_string_lossy(),
        &[process_user.as_str()],
        &[user.user()],
        &[],
    )
    .map_err(|e| SessionError::PathPermissions {
        path: path.display().to_string(),
        reason: e.to_string(),
    })?;
    Ok(())
}

/// Get the symbol table key for an embedded file.
pub fn symtab_key(scope: EmbeddedFilesScope, name: &str) -> String {
    format!("{}.{}", scope.prefix(), name)
}

fn random_hex_filename() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Validate a resolved embedded file filename for path traversal safety.
///
/// Per the 2023-09 spec (§6.1.1 `<Filename>`), an embedded file's `filename`
/// must be a plain basename — directory pathing is disallowed. The
/// `openjd-model` crate enforces this at template validation time by
/// rejecting `/` and `\` in the filename.
///
/// This function is a defense-in-depth check at the point where the
/// filename is joined to the target directory. It protects against:
/// - Bugs or gaps in model-layer validation.
/// - Call paths that reach the session layer without going through full
///   model validation (e.g. an `EmbeddedFile` constructed directly).
///
/// Note: `filename` is a plain string per the 2023-09 schema (not
/// `@fmtstring`), so no expression substitution can introduce separators
/// at session time — the value checked here is exactly the template value.
///
/// Rejects filenames that:
/// - Are empty.
/// - Contain any forward slash (`/`) or backslash (`\`). Backslashes are
///   rejected on all platforms because embedded file filenames are single
///   path components by spec.
/// - Contain a null byte.
/// - Equal `.` or `..`.
/// - **On Windows only:** contain a colon (`:`). A colon has no legitimate use
///   in a basename and introduces two separator-free escapes: NTFS alternate
///   data streams (`script.sh:evil` writes a stream of the `script.sh` object)
///   and drive-relative anchors (`C:evil`, `C:`). On POSIX `:` is a legitimate
///   filename character and is accepted.
/// - Are not a single "normal" path component for the host platform. This
///   catches platform-specific prefixes and roots that contain no separator
///   and therefore slip past the checks above — most notably Windows
///   drive-relative paths like `D:relative`, which `Path::join` treats as a
///   drive prefix and would use to escape the target directory. `Path`
///   parses components for the OS the session runs on, so the rule is always
///   correct for the execution host.
/// - **On Windows only:** consist entirely of dots and spaces (`".. "`,
///   `"..."`, `". "`, ...). Windows strips trailing dots and spaces from the
///   final path component, so such a name collapses to `.` or `..` at the OS
///   layer and resolves to the current/parent directory — escaping the target.
///   Rust only special-cases the exact strings `.`/`..`, so these otherwise
///   parse as ordinary `Normal` components and slip past the checks above and
///   the lexical containment check. Any filename with a separator is already
///   rejected, so only a standalone all-dots-and-spaces name can reach this
///   rule. On POSIX these are legitimate, distinct filenames and are accepted.
///
/// Returns `Ok(())` if the filename is a safe single path component.
fn validate_resolved_filename(resolved: &str) -> Result<(), String> {
    if resolved.is_empty() {
        return Err("must not be empty".into());
    }
    if resolved.contains('\0') {
        return Err("must not contain null bytes".into());
    }
    if resolved.contains('/') || resolved.contains('\\') {
        return Err("must not contain path separators".into());
    }
    if resolved == "." || resolved == ".." {
        return Err(format!("must not be '{resolved}'"));
    }
    // On Windows a colon is never valid in a basename and introduces two
    // distinct escapes that contain no path separator (so they slip past the
    // check above):
    // - NTFS alternate data streams: `script.sh:evil` writes the `evil` stream
    //   *of the `script.sh` file object* rather than a file named
    //   `script.sh:evil`, so one embedded file's declared filename can attach
    //   data to another embedded file.
    // - Drive-relative anchors: `C:evil` / `C:` are parsed as a drive prefix by
    //   `Path::join` and resolve relative to the current directory on that
    //   drive, outside the target directory.
    // Reject the colon outright. On POSIX `:` is an ordinary, legitimate
    // filename character, so this rule is Windows-only.
    #[cfg(windows)]
    if resolved.contains(':') {
        return Err("must not contain ':'".into());
    }
    // On Windows the filesystem strips trailing dots and spaces from the final
    // path component, so a filename made up entirely of dots and spaces —
    // `".. "`, `"..."`, `". "`, etc. — collapses to `.` or `..` at the OS layer
    // and resolves to the current/parent directory, escaping the target. Rust
    // only special-cases the exact strings `.`/`..`, so these reach here as
    // ordinary `Normal` components and also pass the lexical containment check.
    // Any filename containing a separator is already rejected above, so only a
    // standalone all-dots-and-spaces name can get this far. On POSIX these are
    // legitimate, distinct filenames, so the rule is Windows-only.
    #[cfg(windows)]
    if resolved.trim_end_matches([' ', '.']).is_empty() {
        return Err("must not consist only of dots and spaces".into());
    }
    // Require exactly one normal path component. On Windows this rejects
    // drive-relative anchors such as `D:relative` (parsed as `Prefix` +
    // `Normal`) and bare drives like `C:` (`Prefix` only), neither of which
    // contains a separator. On POSIX such strings are ordinary filenames and
    // are accepted.
    let mut components = Path::new(resolved).components();
    if !matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return Err("must be a single path component".into());
    }
    Ok(())
}

/// Lexically normalize a path by collapsing `.` and `..` components without
/// touching the filesystem.
///
/// Unlike [`std::fs::canonicalize`], this performs no I/O and does not resolve
/// symlinks — appropriate here because the target file does not exist yet and
/// we only want to reason about the path the caller constructed.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Verify that `candidate` lexically resolves to a location inside `base`.
///
/// This is the final defense-in-depth guarantee before an embedded file is
/// created: even if filename validation were bypassed or a future change let
/// something through, the path we are about to write must still sit within the
/// session files directory. Comparison is lexical (see [`normalize_lexical`]),
/// so it holds regardless of whether the paths exist on disk yet.
///
/// Both `base` and `candidate` must be rooted; a relative path is rejected
/// with an error because lexical `..` handling is only sound for rooted paths.
fn ensure_within(base: &Path, candidate: &Path) -> Result<(), String> {
    // Lexical containment is only sound when both paths are rooted. For a
    // relative path a `..` that pops past the start is silently dropped
    // (`PathBuf::pop` on an empty buffer is a no-op), so an escaping path like
    // `files/../../x` would normalize to `files/x` and spuriously compare as
    // contained. Rooted paths clamp at the root instead. `target_directory` is
    // always rooted because `Session::with_config` absolutizes the configured
    // session root (and `EmbeddedFiles::new` is documented to require an
    // absolute directory), so this branch is unreachable in practice; it is
    // kept as a fail-closed guard rather than a silently-relied-upon
    // precondition.
    if !base.has_root() || !candidate.has_root() {
        return Err("path containment can only be checked for rooted paths".into());
    }
    let base = normalize_lexical(base);
    let candidate = normalize_lexical(candidate);
    if candidate.starts_with(&base) {
        Ok(())
    } else {
        Err("resolves to a path outside the session files directory".into())
    }
}

struct FileRecord {
    symbol: String,
    filename: PathBuf,
    /// The final component of `filename`: the validated `filename` of a named
    /// file, or the generated name of an unnamed one. POSIX writes open it
    /// beneath the files directory anchor. Other platforms open `filename`.
    #[cfg_attr(
        not(unix),
        allow(dead_code, reason = "only POSIX writes open the basename")
    )]
    basename: std::ffi::OsString,
    file: EmbeddedFile,
}

/// Two-phase embedded file materializer.
///
/// Phase 1: `allocate_file_paths()` — creates file paths and registers symbols.
/// Phase 2: `write_file_contents()` — resolves format strings and writes to disk.
pub struct EmbeddedFiles {
    scope: EmbeddedFilesScope,
    target_directory: PathBuf,
    records: Vec<FileRecord>,
    user: Option<Arc<dyn SessionUser>>,
    session_id: String,
    limits: crate::limits::SessionLimits,
    /// The files directory anchor, an open descriptor for
    /// `target_directory` (see [`open_files_directory_anchor`]). On POSIX,
    /// every file operation resolves beneath it, so replacing the directory's
    /// pathname cannot redirect writes elsewhere.
    #[cfg(unix)]
    files_directory_anchor: std::sync::OnceLock<Arc<File>>,
}

impl EmbeddedFiles {
    /// Create a new embedded-file materializer targeting
    /// `session_files_directory`.
    ///
    /// `session_files_directory` must be an absolute path. The final
    /// containment check is only sound for rooted paths and will reject a
    /// relative directory outright. Callers going through
    /// [`Session::with_config`](crate::Session::with_config) get this for free
    /// — it absolutizes the configured session root.
    ///
    /// On POSIX, [`Self::allocate_file_paths`] opens the files directory
    /// anchor when it allocates the first file, creating the directory if
    /// needed, and every later file operation resolves beneath that
    /// descriptor. Replacing the directory pathname after that open therefore
    /// cannot redirect materialization. A materializer that a session builds
    /// uses the session's anchor instead, which
    /// [`Session::with_config`](crate::Session::with_config) opens before the
    /// session runs any action.
    pub fn new(
        scope: EmbeddedFilesScope,
        session_files_directory: PathBuf,
        session_id: &str,
    ) -> Self {
        Self {
            scope,
            target_directory: session_files_directory,
            records: Vec::new(),
            user: None,
            session_id: session_id.to_string(),
            limits: crate::limits::SessionLimits::default(),
            #[cfg(unix)]
            files_directory_anchor: std::sync::OnceLock::new(),
        }
    }

    /// Build a materializer wired to a session: its user, its limits, and
    /// its files directory anchor. The session and its runners build their
    /// materializers through this constructor, in
    /// `Session::new_embedded_files_materializer` and
    /// `ScriptRunnerBase::new_embedded_files_materializer`, so the anchor is
    /// an argument at every such site rather than an optional builder call.
    pub(crate) fn for_session(
        scope: EmbeddedFilesScope,
        files_directory: PathBuf,
        session_id: &str,
        user: Option<Arc<dyn SessionUser>>,
        limits: crate::limits::SessionLimits,
        files_directory_anchor: Option<Arc<File>>,
    ) -> Self {
        Self::new(scope, files_directory, session_id)
            .with_user(user)
            .with_limits(limits)
            .with_files_directory_anchor(files_directory_anchor)
    }

    /// Use an already-open files directory anchor, such as the session's,
    /// instead of opening one at the first allocation. `None` leaves the
    /// materializer to open its own.
    #[cfg(unix)]
    pub(crate) fn with_files_directory_anchor(mut self, anchor: Option<Arc<File>>) -> Self {
        if let Some(anchor) = anchor {
            self.files_directory_anchor = std::sync::OnceLock::from(anchor);
        }
        self
    }

    /// Non-POSIX platforms resolve embedded-file paths by name and take no
    /// files directory anchor, so `anchor` is ignored.
    #[cfg(not(unix))]
    pub(crate) fn with_files_directory_anchor(self, _anchor: Option<Arc<File>>) -> Self {
        self
    }

    /// Return the files directory anchor, creating the directory and opening
    /// the anchor when this materializer has none yet.
    ///
    /// A failure is an `std::io::Error` of the original kind whose message
    /// names the directory and the step that failed, the create or the open,
    /// and whose source is the original error (see
    /// [`io_error_with_context`](crate::error::io_error_with_context)).
    #[cfg(unix)]
    fn ensure_files_directory_anchor(&self) -> Result<&Arc<File>, std::io::Error> {
        if let Some(anchor) = self.files_directory_anchor.get() {
            return Ok(anchor);
        }
        let directory = &self.target_directory;
        fs::create_dir_all(directory).map_err(|e| {
            crate::error::io_error_with_context(
                format!(
                    "could not create the embedded-files directory {}",
                    directory.display()
                ),
                e,
            )
        })?;
        let anchor = open_files_directory_anchor(directory).map_err(|e| {
            crate::error::io_error_with_context(
                format!(
                    "could not open the embedded-files directory {}",
                    directory.display()
                ),
                e,
            )
        })?;
        Ok(self.files_directory_anchor.get_or_init(|| anchor))
    }

    /// Open the file `basename` of the files directory for writing: on POSIX
    /// beneath the files directory anchor with [`open_embedded_file_at`], and
    /// on other platforms by its full path, `path`.
    fn open_in_files_directory(
        &self,
        #[cfg_attr(not(unix), allow(unused))] basename: &std::ffi::OsStr,
        #[cfg_attr(unix, allow(unused))] path: &Path,
        mode: EmbeddedFileOpenMode,
    ) -> Result<File, std::io::Error> {
        #[cfg(unix)]
        {
            open_embedded_file_at(
                self.ensure_files_directory_anchor()?,
                Path::new(basename),
                mode,
            )
        }
        #[cfg(not(unix))]
        {
            open_embedded_file_by_path(path, mode)
        }
    }

    /// Make sure the file of a named record without `data` exists: on POSIX
    /// beneath the files directory anchor with [`ensure_file_exists_at`],
    /// and on other platforms by path with [`ensure_file_exists_by_path`].
    fn ensure_file_without_data_exists(&self, record: &FileRecord) -> Result<(), std::io::Error> {
        #[cfg(unix)]
        {
            ensure_file_exists_at(self.ensure_files_directory_anchor()?, &record.basename)
        }
        #[cfg(not(unix))]
        {
            ensure_file_exists_by_path(&record.filename)
        }
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn with_user(mut self, user: Option<Arc<dyn SessionUser>>) -> Self {
        self.user = user;
        self
    }

    /// Apply the session's caller-policy limits: the evaluation budgets
    /// bound `data` format-string evaluation, and
    /// [`SessionLimits::max_resolved_data_len`](crate::SessionLimits::max_resolved_data_len)
    /// caps each resolved `data` value (run-time enforcement for §6.1.2,
    /// which sets no spec limit of its own).
    pub fn with_limits(mut self, limits: crate::limits::SessionLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Phase 1: allocate a path for each file in `files` and register it in
    /// `symtab` as `Task.File.<name>` or `Env.File.<name>`.
    ///
    /// A named file's `filename` is validated as a single path component
    /// beneath the target directory, and nothing is created for it until
    /// [`Self::write_file_contents`]. An unnamed file gets a random name,
    /// reserved with an exclusive create that never replaces an existing
    /// path.
    ///
    /// On POSIX, the first file opens the files directory anchor, creating
    /// the target directory if needed, unless a session supplied an anchor.
    /// An empty `files` touches nothing on disk. The target directory's final
    /// component must not be a symbolic link, and the process needs read
    /// permission on the directory unless it can bypass permission checks. A
    /// failure to create or open the directory is
    /// [`SessionError::EmbeddedFile`] for the first file, with a message that
    /// names the directory. Its source has the kind of the operating system
    /// error, which is the next error in the source chain.
    ///
    /// An unsafe filename is [`SessionError::EmbeddedFilePath`], a failed
    /// reservation is [`SessionError::EmbeddedFile`], and a path the symbol
    /// table rejects is [`SessionError::Runtime`].
    pub fn allocate_file_paths(
        &mut self,
        files: &[EmbeddedFile],
        symtab: &mut SymbolTable,
    ) -> Result<(), SessionError> {
        self.allocate_file_paths_with(files, symtab, random_hex_filename)
    }

    /// [`Self::allocate_file_paths`] with the names of unnamed files supplied
    /// by `next_unnamed_name`, so tests can force a name collision.
    fn allocate_file_paths_with(
        &mut self,
        files: &[EmbeddedFile],
        symtab: &mut SymbolTable,
        mut next_unnamed_name: impl FnMut() -> String,
    ) -> Result<(), SessionError> {
        let scope_name = match self.scope {
            EmbeddedFilesScope::Step => "Task",
            EmbeddedFilesScope::Env => "Environment",
        };
        session_log!(
            info,
            &self.session_id,
            LogContent::FILE_PATH,
            "Writing embedded files for {} to disk.",
            scope_name
        );
        for file in files {
            // Open the anchor at the first file, so the writes in phase 2
            // resolve beneath the directory that exists now, even if code
            // that runs between the phases replaces the directory's
            // pathname. Later files reuse the same anchor.
            #[cfg(unix)]
            self.ensure_files_directory_anchor()
                .map_err(|source| SessionError::EmbeddedFile {
                    name: file.name.clone(),
                    source,
                })?;
            let symbol = symtab_key(self.scope, &file.name);
            let (filename, basename) = if let Some(ref fname) = file.filename {
                // `filename` is a plain string per the 2023-09 schema (not
                // @fmtstring) — use it literally, no expression resolution.
                //
                // Defense-in-depth: the spec requires `filename` to be a
                // plain basename and the model layer rejects path separators
                // in the raw template. Re-check the value here before it is
                // joined to the target directory, in case model validation
                // was bypassed.
                validate_resolved_filename(fname).map_err(|reason| {
                    SessionError::EmbeddedFilePath {
                        name: file.name.clone(),
                        filename: fname.clone(),
                        reason,
                    }
                })?;
                let joined = self.target_directory.join(fname);
                // Final guarantee: the path we are about to create must resolve
                // to a location inside the session files directory. This backs
                // up the per-component filename validation above.
                ensure_within(&self.target_directory, &joined).map_err(|reason| {
                    SessionError::EmbeddedFilePath {
                        name: file.name.clone(),
                        filename: fname.clone(),
                        reason,
                    }
                })?;
                (joined, std::ffi::OsString::from(fname))
            } else {
                let name = std::ffi::OsString::from(next_unnamed_name());
                let path = self.target_directory.join(&name);
                let reservation = self
                    .open_in_files_directory(&name, &path, EmbeddedFileOpenMode::CreateNew)
                    .map_err(|e| SessionError::EmbeddedFile {
                        name: file.name.clone(),
                        source: e,
                    })?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    reservation
                        .set_permissions(fs::Permissions::from_mode(0o600))
                        .map_err(|e| SessionError::EmbeddedFile {
                            name: file.name.clone(),
                            source: e,
                        })?;
                }
                #[cfg(not(unix))]
                drop(reservation);
                (path, name)
            };
            symtab
                .set(
                    &symbol,
                    ExprValue::new_path(filename.to_string_lossy().to_string(), PathFormat::host()),
                )
                .map_err(|e| SessionError::Runtime(format!("Failed to set {symbol}: {e}")))?;
            self.records.push(FileRecord {
                symbol,
                filename,
                basename,
                file: file.clone(),
            });
        }
        Ok(())
    }

    /// Re-register previously allocated file paths into a symbol table.
    ///
    /// This is used when a wrap environment's embedded file paths have already
    /// been allocated (on the first wrap-hook invocation) and need to be made
    /// visible in subsequent wrap-hook scopes without re-allocating paths or
    /// creating files on disk. Contents are NOT written — call
    /// `write_file_contents` separately after the scope is fully built.
    pub(crate) fn register_file_paths(&self, symtab: &mut SymbolTable) -> Result<(), SessionError> {
        let scope_name = match self.scope {
            EmbeddedFilesScope::Step => "Task",
            EmbeddedFilesScope::Env => "Environment",
        };
        session_log!(
            info,
            &self.session_id,
            LogContent::FILE_PATH,
            "Reusing embedded file paths for {} scope.",
            scope_name
        );
        for record in &self.records {
            symtab
                .set(
                    &record.symbol,
                    ExprValue::new_path(
                        record.filename.to_string_lossy().to_string(),
                        PathFormat::host(),
                    ),
                )
                .map_err(|e| {
                    SessionError::Runtime(format!("Failed to set {}: {e}", record.symbol))
                })?;
        }
        Ok(())
    }

    /// Phase 2: resolve each file's `data` against `symtab` and write it.
    ///
    /// A named file with `data` is created, or truncated when it exists as a
    /// regular file, then set to mode 0o600, or 0o700 when it is runnable
    /// (POSIX). With a user that is not the process user, its group becomes
    /// the user's group and its mode 0o660 or 0o770 (POSIX). A named file
    /// without `data` is created empty when absent and otherwise left
    /// unchanged. An unnamed file without `data` keeps the empty
    /// reservation from phase 1.
    ///
    /// On POSIX every operation resolves the file name beneath the files
    /// directory anchor, so a directory replaced after phase 1 cannot
    /// redirect it. A symbolic link at the file name is rejected, a FIFO
    /// fails without blocking, and any other existing path that is not a
    /// regular file is rejected, each as [`SessionError::EmbeddedFile`]. A
    /// failed cross-user group or mode change is
    /// [`SessionError::PathPermissions`] for the file's path. On Linux the
    /// cross-user mode change goes through `/proc/self/fd`, so it fails that
    /// way when the proc filesystem is not mounted. A `data` value that
    /// cannot be resolved, or that resolves past
    /// [`SessionLimits::max_resolved_data_len`](crate::SessionLimits::max_resolved_data_len),
    /// is [`SessionError::FormatString`].
    pub fn write_file_contents(
        &self,
        symtab: &SymbolTable,
        library: Option<&FunctionLibrary>,
    ) -> Result<(), SessionError> {
        for record in &self.records {
            if let Some(ref data_fs) = record.file.data {
                let resolved = data_fs
                    .resolve_string_with(symtab, &crate::limits::fs_options(library, &self.limits))
                    .map_err(|e| SessionError::FormatString {
                        context: format!("embedded file '{}' data", record.file.name),
                        reason: e.to_string(),
                    })?;
                // Run-time enforcement of the opt-in resolved-data cap
                // (§6.1.2 sets no spec limit of its own).
                if let Some(max_len) = self.limits.max_resolved_data_len {
                    let n = resolved.chars().count();
                    if n > max_len {
                        return Err(SessionError::FormatString {
                            context: format!("embedded file '{}' data", record.file.name),
                            reason: format!(
                                "resolved value is {n} characters, exceeding the maximum of {max_len}."
                            ),
                        });
                    }
                }
                session_log!(
                    info,
                    &self.session_id,
                    LogContent::FILE_PATH,
                    "Writing: {}",
                    record.filename.display()
                );
                session_log!(
                    debug,
                    &self.session_id,
                    LogContent::FILE_CONTENTS,
                    "Contents:\n{}",
                    &resolved
                );
                let eol = record.file.end_of_line;
                let runnable = record.file.runnable.unwrap_or(false);
                let written_file = self
                    .open_in_files_directory(
                        &record.basename,
                        &record.filename,
                        EmbeddedFileOpenMode::CreateOrTruncate,
                    )
                    .and_then(|file| materialize_embedded_file(file, &resolved, runnable, eol))
                    .map_err(|e| SessionError::EmbeddedFile {
                        name: record.file.name.clone(),
                        source: e,
                    })?;
                // The cross-user group and mode change go through the
                // descriptor the contents were written through, so they
                // reach the same inode even if the directory entry was
                // replaced since.
                #[cfg(unix)]
                if let Some(ref user) = self.user {
                    if !user.is_process_user() {
                        chown_group_then_widen_by_descriptor(
                            &written_file,
                            &record.filename,
                            &**user,
                            cross_user_file_mode(runnable),
                        )?;
                    }
                }
                #[cfg(not(unix))]
                drop(written_file);
            } else if record.file.filename.is_some() {
                self.ensure_file_without_data_exists(record).map_err(|e| {
                    SessionError::EmbeddedFile {
                        name: record.file.name.clone(),
                        source: e,
                    }
                })?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_random_hex_filename_length_and_format() {
        let name = random_hex_filename();
        assert_eq!(name.len(), 32);
        assert!(name.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn test_random_hex_filename_no_collision() {
        assert_ne!(random_hex_filename(), random_hex_filename());
    }

    #[test]
    fn normalize_lexical_collapses_parent_and_current() {
        assert_eq!(
            normalize_lexical(Path::new("/a/b/../c/./d")),
            PathBuf::from("/a/c/d")
        );
    }

    #[test]
    fn ensure_within_accepts_direct_child() {
        let base = Path::new("/session/files");
        assert!(ensure_within(base, &base.join("script.sh")).is_ok());
    }

    #[test]
    fn ensure_within_rejects_parent_escape() {
        let base = Path::new("/session/files");
        assert!(ensure_within(base, Path::new("/session/files/../../etc/passwd")).is_err());
    }

    #[test]
    fn ensure_within_rejects_sibling_with_shared_prefix() {
        // `files-evil` must not be treated as being under `files`.
        let base = Path::new("/session/files");
        assert!(ensure_within(base, Path::new("/session/files-evil/x")).is_err());
    }

    #[test]
    fn ensure_within_rejects_relative_paths() {
        // Lexical `..` handling is only sound for rooted paths: a `..` that pops
        // past the start of a relative path is silently dropped, so an escaping
        // path would spuriously compare as contained. Relative inputs must be
        // rejected outright.
        assert!(ensure_within(Path::new("files"), Path::new("files/../../files/x")).is_err());
    }

    #[test]
    fn validate_accepts_single_component() {
        assert!(validate_resolved_filename("script.sh").is_ok());
    }

    #[test]
    fn validate_rejects_double_dot() {
        assert_eq!(
            validate_resolved_filename(".."),
            Err("must not be '..'".to_string())
        );
    }

    // Windows strips trailing dots and spaces from the final path component, so
    // a name made only of dots and spaces collapses to `.`/`..` at the OS layer
    // and escapes the target directory. These are legitimate filenames on
    // POSIX, so the rejection — and this test — is Windows-only.
    #[cfg(windows)]
    #[test]
    fn validate_rejects_all_dots_and_spaces() {
        for value in [".. ", "...", ". ", "   ", ".. ."] {
            assert_eq!(
                validate_resolved_filename(value),
                Err("must not consist only of dots and spaces".to_string()),
                "expected rejection for {value:?}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn validate_accepts_name_with_trailing_dot() {
        // A named file that merely has a trailing dot does not collapse to a
        // directory reference — Windows resolves `foo...` to `foo`, still inside
        // the target — so it is accepted.
        assert!(validate_resolved_filename("foo...").is_ok());
    }

    // On Windows a colon opens an NTFS alternate data stream or a drive-relative
    // anchor, neither of which contains a path separator, so both slip past the
    // separator check and must be rejected explicitly. On POSIX `:` is a
    // legitimate filename character, so this rejection is Windows-only.
    #[cfg(windows)]
    #[test]
    fn validate_rejects_colon() {
        for value in ["script.sh:evil", "C:evil", "C:", "a:b:c"] {
            assert_eq!(
                validate_resolved_filename(value),
                Err("must not contain ':'".to_string()),
                "expected rejection for {value:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn validate_accepts_colon_on_posix() {
        // A colon is an ordinary filename character on POSIX.
        assert!(validate_resolved_filename("a:b").is_ok());
    }

    #[test]
    fn ensure_file_exists_by_path_preserves_an_existing_read_only_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("existing.txt");
        fs::write(&path, "existing").unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).unwrap();

        ensure_file_exists_by_path(&path).unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "existing");
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        #[cfg(windows)]
        {
            let mut permissions = fs::metadata(&path).unwrap().permissions();
            #[allow(
                clippy::permissions_set_readonly_false,
                reason = "Windows: clears FILE_ATTRIBUTE_READONLY so the temporary directory can be removed"
            )]
            permissions.set_readonly(false);
            fs::set_permissions(&path, permissions).unwrap();
        }
    }

    #[test]
    fn ensure_file_exists_by_path_creates_an_absent_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("created.txt");

        ensure_file_exists_by_path(&path).unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"");
    }

    #[test]
    fn allocate_file_paths_does_not_truncate_a_file_at_a_colliding_unnamed_name() {
        use openjd_model::types::FileType;

        let tmp = tempfile::TempDir::new().unwrap();
        let taken = tmp.path().join("taken");
        fs::write(&taken, "keep").unwrap();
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
        let mut symtab = SymbolTable::new();

        let error = ef
            .allocate_file_paths_with(&[file], &mut symtab, || "taken".to_string())
            .unwrap_err();

        match error {
            SessionError::EmbeddedFile { name, source } => {
                assert_eq!(name, "unnamed");
                assert_eq!(source.kind(), std::io::ErrorKind::AlreadyExists);
            }
            other => panic!("unexpected error: {other}"),
        }
        assert_eq!(fs::read_to_string(&taken).unwrap(), "keep");
        assert!(symtab.get_value("Task.File.unnamed").is_none());
    }
}

/// POSIX tests of the descriptor-based file operations: the opens and the
/// file type checks, the files directory anchor, `openat` and `fstatat`
/// beneath it, the create-unless-exists logic, and the permission helper.
#[cfg(test)]
#[cfg(unix)]
mod posix_descriptor_tests {
    use super::*;

    fn named_file(name: &str, filename: &str, data: Option<&str>) -> EmbeddedFile {
        use openjd_expr::format_string::FormatString;
        use openjd_model::types::FileType;

        EmbeddedFile {
            name: name.to_string(),
            file_type: FileType::Text,
            filename: Some(filename.to_string()),
            data: data.map(|d| FormatString::new(d).unwrap()),
            runnable: None,
            end_of_line: None,
        }
    }

    /// Whether `file`'s descriptor is closed on `exec`, read with
    /// `fcntl(F_GETFD)`.
    fn close_on_exec(file: &File) -> bool {
        use nix::fcntl::{fcntl, FcntlArg, FdFlag};

        let flags = fcntl(file, FcntlArg::F_GETFD).unwrap();
        FdFlag::from_bits_truncate(flags).contains(FdFlag::FD_CLOEXEC)
    }

    /// The close-on-exec tests rely on `close_on_exec`, so it must report a
    /// descriptor whose flag is cleared.
    #[test]
    fn close_on_exec_reports_a_cleared_flag() {
        use nix::fcntl::{fcntl, FcntlArg, FdFlag};

        let file = File::open("/dev/null").unwrap();
        assert!(close_on_exec(&file));

        fcntl(&file, FcntlArg::F_SETFD(FdFlag::empty())).unwrap();

        assert!(!close_on_exec(&file));
    }

    fn file_names(directory: &Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    }

    /// The no-follow target strips a trailing `/` or `/.`, so a directory
    /// named that way opens as its final component, which `O_NOFOLLOW`
    /// protects. The interior of the path is kept.
    #[test]
    fn path_without_trailing_directory_markers_strips_trailing_markers() {
        for (input, expected) in [
            ("x", "x"),
            ("x/", "x"),
            ("x/.", "x"),
            ("x//", "x"),
            ("x/./.", "x"),
            ("x/.hidden", "x/.hidden"),
            ("foo.", "foo."),
            ("a/./b/", "a/./b"),
            ("/", "/"),
            ("/x/", "/x"),
            ("/.", "/"),
        ] {
            assert_eq!(
                path_without_trailing_directory_markers(Path::new(input)).unwrap(),
                PathBuf::from(expected),
                "{input:?}"
            );
        }
    }

    /// A final `..`, an empty path, and a path of only `.` components name no
    /// single final component to protect, so they are rejected with
    /// `InvalidInput` and a located message.
    #[test]
    fn path_without_trailing_directory_markers_rejects_a_missing_final_component() {
        for (input, message) in [
            ("x/..", "path 'x/..' has '..' as its final component"),
            ("..", "path '..' has '..' as its final component"),
            ("x/../", "path 'x/../' has '..' as its final component"),
            ("", "path '' has no final component"),
            (".", "path '.' has no final component"),
            ("./.", "path './.' has no final component"),
        ] {
            let error = path_without_trailing_directory_markers(Path::new(input)).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{input:?}");
            assert_eq!(error.to_string(), message, "{input:?}");
        }
    }

    /// Each permission-helper reason names the step that failed: the open,
    /// the inspection of the opened descriptor, or the file type found.
    #[test]
    fn permission_path_error_reason_names_the_step() {
        assert_eq!(
            permission_path_error_reason(&PermissionPathError::Open(
                std::io::Error::from_raw_os_error(nix::libc::ELOOP)
            )),
            "Could not open path without following symbolic links (error: Too many levels of symbolic links (os error 40))"
        );
        assert_eq!(
            permission_path_error_reason(&PermissionPathError::Inspect(
                std::io::Error::from_raw_os_error(nix::libc::EIO)
            )),
            "Could not inspect the opened path (error: Input/output error (os error 5))"
        );
        assert_eq!(
            permission_path_error_reason(&PermissionPathError::NotRegularFileOrDirectory),
            "The path is neither a regular file nor a directory"
        );
    }

    #[test]
    fn open_embedded_file_at_create_new_does_not_truncate_an_existing_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("file.txt");
        fs::write(&path, "keep").unwrap();
        let directory = open_directory_no_follow(tmp.path()).unwrap();

        let error = open_embedded_file_at(
            &directory,
            Path::new("file.txt"),
            EmbeddedFileOpenMode::CreateNew,
        )
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep");
    }

    #[test]
    fn open_embedded_file_at_create_or_truncate_replaces_existing_contents() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("file.txt");
        fs::write(&path, "a much longer original value").unwrap();
        let directory = open_directory_no_follow(tmp.path()).unwrap();

        let file = open_embedded_file_at(
            &directory,
            Path::new("file.txt"),
            EmbeddedFileOpenMode::CreateOrTruncate,
        )
        .unwrap();
        drop(file);

        assert_eq!(fs::read_to_string(&path).unwrap(), "");
    }

    #[test]
    fn open_embedded_file_at_sets_close_on_exec() {
        let tmp = tempfile::TempDir::new().unwrap();
        let directory = open_directory_no_follow(tmp.path()).unwrap();

        let file = open_embedded_file_at(
            &directory,
            Path::new("file.txt"),
            EmbeddedFileOpenMode::CreateOrTruncate,
        )
        .unwrap();

        assert!(close_on_exec(&file));
    }

    #[test]
    fn open_embedded_file_by_path_sets_close_on_exec() {
        let tmp = tempfile::TempDir::new().unwrap();

        let file = open_embedded_file_by_path(
            &tmp.path().join("file.txt"),
            EmbeddedFileOpenMode::CreateOrTruncate,
        )
        .unwrap();

        assert!(close_on_exec(&file));
    }

    #[test]
    fn open_files_directory_anchor_sets_close_on_exec() {
        let tmp = tempfile::TempDir::new().unwrap();

        let anchor = open_files_directory_anchor(tmp.path()).unwrap();

        assert!(close_on_exec(&anchor));
    }

    #[test]
    fn open_directory_no_follow_rejects_a_symbolic_link() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::TempDir::new().unwrap();
        let real = tmp.path().join("real");
        let link = tmp.path().join("link");
        fs::create_dir(&real).unwrap();
        symlink(&real, &link).unwrap();

        let error = open_directory_no_follow(&link).unwrap_err();

        // Linux reports ENOTDIR for `O_NOFOLLOW | O_DIRECTORY` on a symbolic
        // link. Apple's open(2) documents ELOOP for `O_NOFOLLOW` and ENOTDIR
        // for `O_DIRECTORY`, so either is accepted.
        assert!(
            matches!(error.raw_os_error(), Some(code) if code == nix::libc::ELOOP || code == nix::libc::ENOTDIR),
            "unexpected error: {error:?}"
        );
    }

    /// The anchor open passes `O_DIRECTORY`, so a regular file is refused
    /// instead of becoming the descriptor that names resolve beneath.
    #[test]
    fn open_directory_no_follow_rejects_a_regular_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("file.txt");
        fs::write(&path, "not a directory").unwrap();

        let error = open_directory_no_follow(&path).unwrap_err();

        assert_eq!(error.raw_os_error(), Some(nix::libc::ENOTDIR));
    }

    #[test]
    fn ensure_file_exists_at_preserves_an_unreadable_regular_file() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("file.txt");
        fs::write(&path, "keep").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        let directory = open_directory_no_follow(tmp.path()).unwrap();

        ensure_file_exists_at(&directory, std::ffi::OsStr::new("file.txt")).unwrap();

        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o000
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn anchored_embedded_files_write_through_a_replaced_directory() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::TempDir::new().unwrap();
        let embedded = tmp.path().join("embedded_files");
        let held = tmp.path().join("embedded_files.held");
        let victim = tmp.path().join("victim");
        fs::create_dir(&embedded).unwrap();
        fs::create_dir(&victim).unwrap();
        fs::write(victim.join("script.sh"), "victim").unwrap();
        let anchor = open_files_directory_anchor(&embedded).unwrap();
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, embedded.clone(), "test-session")
            .with_files_directory_anchor(Some(anchor));
        let mut symtab = SymbolTable::new();
        ef.allocate_file_paths(
            &[named_file("script", "script.sh", Some("safe"))],
            &mut symtab,
        )
        .unwrap();

        // The session user can rename the directory because the working
        // directory is group-writable. Replace it with a symlink to a
        // directory the attacker controls.
        fs::rename(&embedded, &held).unwrap();
        symlink(&victim, &embedded).unwrap();
        ef.write_file_contents(&symtab, None).unwrap();

        assert_eq!(fs::read_to_string(held.join("script.sh")).unwrap(), "safe");
        assert_eq!(
            fs::read_to_string(victim.join("script.sh")).unwrap(),
            "victim"
        );
    }

    /// With the anchor opened before the directory is replaced, an unnamed
    /// file's reservation is created beneath the anchor, not in the
    /// directory the replacement symbolic link points to.
    #[test]
    fn anchored_allocation_reserves_an_unnamed_file_in_the_original_directory() {
        use openjd_model::types::FileType;
        use std::os::unix::fs::symlink;

        let tmp = tempfile::TempDir::new().unwrap();
        let embedded = tmp.path().join("embedded_files");
        let held = tmp.path().join("embedded_files.held");
        let victim = tmp.path().join("victim");
        fs::create_dir(&embedded).unwrap();
        fs::create_dir(&victim).unwrap();
        let anchor = open_files_directory_anchor(&embedded).unwrap();
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, embedded.clone(), "test-session")
            .with_files_directory_anchor(Some(anchor));
        fs::rename(&embedded, &held).unwrap();
        symlink(&victim, &embedded).unwrap();
        let unnamed = EmbeddedFile {
            name: "unnamed".to_string(),
            file_type: FileType::Text,
            filename: None,
            data: None,
            runnable: None,
            end_of_line: None,
        };
        let mut symtab = SymbolTable::new();

        ef.allocate_file_paths_with(&[unnamed], &mut symtab, || "reserved".to_string())
            .unwrap();

        assert_eq!(file_names(&held), ["reserved"]);
        assert!(file_names(&victim).is_empty());
    }

    /// With the anchor opened before the directory is replaced, a named file
    /// without `data` is created beneath the anchor, not in the directory
    /// the replacement symbolic link points to.
    #[test]
    fn anchored_write_creates_a_named_file_without_data_in_the_original_directory() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::TempDir::new().unwrap();
        let embedded = tmp.path().join("embedded_files");
        let held = tmp.path().join("embedded_files.held");
        let victim = tmp.path().join("victim");
        fs::create_dir(&embedded).unwrap();
        fs::create_dir(&victim).unwrap();
        let anchor = open_files_directory_anchor(&embedded).unwrap();
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, embedded.clone(), "test-session")
            .with_files_directory_anchor(Some(anchor));
        fs::rename(&embedded, &held).unwrap();
        symlink(&victim, &embedded).unwrap();
        let mut symtab = SymbolTable::new();
        ef.allocate_file_paths(&[named_file("empty", "empty.txt", None)], &mut symtab)
            .unwrap();

        ef.write_file_contents(&symtab, None).unwrap();

        assert_eq!(file_names(&held), ["empty.txt"]);
        assert_eq!(fs::read(held.join("empty.txt")).unwrap(), b"");
        assert!(file_names(&victim).is_empty());
    }

    #[test]
    fn ensure_file_exists_at_creates_an_absent_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let directory = open_directory_no_follow(tmp.path()).unwrap();

        ensure_file_exists_at(&directory, std::ffi::OsStr::new("new.txt")).unwrap();

        assert_eq!(fs::read(tmp.path().join("new.txt")).unwrap(), b"");
    }

    #[test]
    fn ensure_file_exists_at_rejects_a_symlink_created_before_the_exclusive_create() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::TempDir::new().unwrap();
        let target = tmp.path().join("target.txt");
        let path = tmp.path().join("file.txt");
        fs::write(&target, "sensitive").unwrap();
        let directory = open_directory_no_follow(tmp.path()).unwrap();

        let error =
            ensure_file_exists_at_with(&directory, std::ffi::OsStr::new("file.txt"), || {
                symlink(&target, &path).unwrap();
            })
            .unwrap_err();

        assert_eq!(error.raw_os_error(), Some(nix::libc::ELOOP));
        assert_eq!(fs::read_to_string(&target).unwrap(), "sensitive");
    }

    /// Another process that creates the regular file between the existence
    /// check and the exclusive create wins: its contents are kept, which an
    /// open with `O_TRUNC` in place of `O_EXCL` would erase.
    #[test]
    fn ensure_file_exists_at_keeps_a_regular_file_created_before_the_exclusive_create() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("file.txt");
        let directory = open_directory_no_follow(tmp.path()).unwrap();

        ensure_file_exists_at_with(&directory, std::ffi::OsStr::new("file.txt"), || {
            fs::write(&path, "keep").unwrap();
        })
        .unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "keep");
    }

    #[test]
    fn open_embedded_file_at_rejects_a_symbolic_link() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::TempDir::new().unwrap();
        let target = tmp.path().join("target.txt");
        let path = tmp.path().join("link.txt");
        fs::write(&target, "sensitive").unwrap();
        symlink(&target, &path).unwrap();
        let directory = open_directory_no_follow(tmp.path()).unwrap();

        let error = open_embedded_file_at(
            &directory,
            Path::new("link.txt"),
            EmbeddedFileOpenMode::CreateOrTruncate,
        )
        .unwrap_err();

        assert_eq!(error.raw_os_error(), Some(nix::libc::ELOOP));
        assert_eq!(fs::read_to_string(&target).unwrap(), "sensitive");
    }

    #[test]
    fn open_embedded_file_at_does_not_block_on_a_fifo_without_a_reader() {
        use nix::sys::stat::Mode;
        use nix::unistd::mkfifo;
        use std::sync::mpsc;
        use std::time::Duration;

        let tmp = tempfile::TempDir::new().unwrap();
        mkfifo(&tmp.path().join("fifo"), Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        let directory = open_directory_no_follow(tmp.path()).unwrap();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = open_embedded_file_at(
                &directory,
                Path::new("fifo"),
                EmbeddedFileOpenMode::CreateOrTruncate,
            );
            // A failed send means the receiver timed out and the test has
            // already failed, so the send result cannot change the outcome.
            sender.send(result.map(drop)).ok();
        });

        let error = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("opening a FIFO must not block")
            .unwrap_err();

        assert_eq!(error.raw_os_error(), Some(nix::libc::ENXIO));
    }

    #[test]
    fn create_unless_exists_skips_create_when_the_file_exists() {
        use std::cell::Cell;

        let create_called = Cell::new(false);
        create_unless_exists(
            || Ok(true),
            || {
                create_called.set(true);
                Ok(())
            },
        )
        .unwrap();

        assert!(!create_called.get());
    }

    #[test]
    fn create_unless_exists_creates_an_absent_file() {
        use std::cell::Cell;

        let create_calls = Cell::new(0);
        create_unless_exists(
            || Ok(false),
            || {
                create_calls.set(create_calls.get() + 1);
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(create_calls.get(), 1);
    }

    #[test]
    fn create_unless_exists_propagates_existence_errors_without_creating() {
        use std::cell::Cell;

        for existence_error in [
            std::io::Error::from_raw_os_error(nix::libc::ELOOP),
            std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        ] {
            let expected = (existence_error.kind(), existence_error.raw_os_error());
            let mut existence_error = Some(existence_error);
            let create_called = Cell::new(false);

            let error = create_unless_exists(
                || Err(existence_error.take().expect("exists is called once")),
                || {
                    create_called.set(true);
                    Ok(())
                },
            )
            .unwrap_err();

            assert_eq!((error.kind(), error.raw_os_error()), expected);
            assert!(!create_called.get());
        }
    }

    #[test]
    fn create_unless_exists_accepts_concurrent_creation() {
        use std::cell::Cell;

        let exists_calls = Cell::new(0);
        create_unless_exists(
            || {
                exists_calls.set(exists_calls.get() + 1);
                Ok(exists_calls.get() > 1)
            },
            || Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists)),
        )
        .unwrap();

        assert_eq!(exists_calls.get(), 2);
    }

    #[test]
    fn create_unless_exists_rejects_a_create_race_that_leaves_no_file() {
        let error = create_unless_exists(
            || Ok(false),
            || Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists)),
        )
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn create_unless_exists_propagates_other_create_errors() {
        use std::cell::Cell;

        let exists_calls = Cell::new(0);
        let error = create_unless_exists(
            || {
                exists_calls.set(exists_calls.get() + 1);
                Ok(false)
            },
            || Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
        )
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(exists_calls.get(), 1);
    }

    #[test]
    fn open_path_no_follow_rejects_a_replacement_symlink() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::TempDir::new().unwrap();
        let original_path = tmp.path().join("original.txt");
        let held_path = tmp.path().join("held.txt");
        let target_path = tmp.path().join("target.txt");
        fs::write(&original_path, "original").unwrap();
        fs::write(&target_path, "target").unwrap();

        let error = open_path_no_follow_with(&original_path, || {
            fs::rename(&original_path, &held_path).unwrap();
            symlink(&target_path, &original_path).unwrap();
        })
        .unwrap_err();

        match error {
            PermissionPathError::Open(e) => assert_eq!(e.raw_os_error(), Some(nix::libc::ELOOP)),
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(fs::read_to_string(&held_path).unwrap(), "original");
        assert_eq!(fs::read_to_string(&target_path).unwrap(), "target");
    }

    #[test]
    fn open_embedded_file_by_path_rejects_a_fifo_with_a_reader() {
        use nix::sys::stat::Mode;
        use nix::unistd::mkfifo;
        use std::os::unix::fs::OpenOptionsExt;

        let tmp = tempfile::TempDir::new().unwrap();
        let fifo = tmp.path().join("fifo");
        mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        let _reader = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NONBLOCK)
            .open(&fifo)
            .unwrap();

        let error =
            open_embedded_file_by_path(&fifo, EmbeddedFileOpenMode::CreateOrTruncate).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(
            error.to_string(),
            "embedded-file path is not a regular file"
        );
    }

    #[test]
    fn open_embedded_file_by_path_does_not_block_on_a_fifo_without_a_reader() {
        use nix::sys::stat::Mode;
        use nix::unistd::mkfifo;
        use std::sync::mpsc;
        use std::time::Duration;

        let tmp = tempfile::TempDir::new().unwrap();
        let fifo = tmp.path().join("fifo");
        mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = open_embedded_file_by_path(&fifo, EmbeddedFileOpenMode::CreateOrTruncate);
            // A failed send means the receiver timed out and the test has
            // already failed, so the send result cannot change the outcome.
            sender.send(result.map(drop)).ok();
        });

        let error = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("opening a FIFO must not block")
            .unwrap_err();

        assert_eq!(error.raw_os_error(), Some(nix::libc::ENXIO));
    }

    #[test]
    fn ensure_regular_file_rejects_an_open_device() {
        let file = File::open("/dev/null").unwrap();

        let error = ensure_regular_file(&file).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(
            error.to_string(),
            "embedded-file path is not a regular file"
        );
    }

    #[test]
    fn open_path_no_follow_rejects_a_replacement_fifo() {
        use nix::sys::stat::Mode;
        use nix::unistd::mkfifo;

        let tmp = tempfile::TempDir::new().unwrap();
        let original_path = tmp.path().join("original.txt");
        let held_path = tmp.path().join("held.txt");
        fs::write(&original_path, "original").unwrap();

        let error = open_path_no_follow_with(&original_path, || {
            fs::rename(&original_path, &held_path).unwrap();
            mkfifo(&original_path, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        })
        .unwrap_err();

        assert!(
            matches!(error, PermissionPathError::NotRegularFileOrDirectory),
            "unexpected error: {error:?}"
        );
        assert_eq!(fs::read_to_string(&held_path).unwrap(), "original");
    }

    #[test]
    fn open_path_no_follow_rejects_a_fifo_and_a_device() {
        use nix::sys::stat::Mode;
        use nix::unistd::mkfifo;

        let tmp = tempfile::TempDir::new().unwrap();
        let fifo = tmp.path().join("fifo");
        mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();

        for path in [fifo.as_path(), Path::new("/dev/null")] {
            let error = open_path_no_follow(path).unwrap_err();

            assert!(
                matches!(error, PermissionPathError::NotRegularFileOrDirectory),
                "unexpected error for {}: {error:?}",
                path.display()
            );
        }
    }

    #[test]
    fn chown_group_then_widen_by_descriptor_uses_the_opened_inode() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::TempDir::new().unwrap();
        let original_path = tmp.path().join("embedded.txt");
        let held_path = tmp.path().join("held.txt");
        fs::write(&original_path, "original").unwrap();
        fs::set_permissions(&original_path, fs::Permissions::from_mode(0o600)).unwrap();
        let opened = open_path_no_follow(&original_path).unwrap();
        fs::rename(&original_path, &held_path).unwrap();
        let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
            .unwrap()
            .expect("the process group must have a name");
        let user = crate::session_user::FakeSessionUser::with_group(&group.name);

        chown_group_then_widen_by_descriptor(&opened, &original_path, &user, 0o660).unwrap();

        assert_eq!(
            fs::metadata(&held_path).unwrap().permissions().mode() & 0o777,
            0o660
        );
        assert!(!original_path.exists());
    }

    /// The Linux mode change goes through the descriptor's alias under
    /// `/proc/self/fd`. Without the proc filesystem the alias is missing, so
    /// the change fails with a reason that names the alias and the proc
    /// filesystem, and the mode is not widened. The one test hook for the
    /// proc directory, [`test_support::with_proc_fd_directory_for_test`],
    /// stands in a missing directory.
    #[cfg(target_os = "linux")]
    #[test]
    fn chown_group_then_widen_by_descriptor_reports_a_missing_proc_filesystem_without_widening() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("embedded.txt");
        fs::write(&path, "data").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let opened = open_path_no_follow(&path).unwrap();
        let missing_proc_fd_directory = tmp.path().join("no-proc").join("self").join("fd");
        let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
            .unwrap()
            .expect("the process group must have a name");
        let user = crate::session_user::FakeSessionUser::with_group(&group.name);

        let error =
            test_support::with_proc_fd_directory_for_test(&missing_proc_fd_directory, || {
                chown_group_then_widen_by_descriptor(&opened, &path, &user, 0o660)
            })
            .unwrap_err();

        assert!(matches!(error, SessionError::PathPermissions { .. }));
        test_support::assert_missing_proc_fd_directory_message(
            &error.to_string(),
            &path,
            &missing_proc_fd_directory,
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// A mode-change failure other than a missing `/proc` keeps the OS error
    /// but not the "proc filesystem must be mounted" hint, which would be
    /// wrong when `/proc` is mounted.
    #[cfg(target_os = "linux")]
    #[test]
    fn descriptor_alias_mode_change_reason_adds_the_proc_hint_only_when_missing() {
        let alias = Path::new("/proc/self/fd/7");

        let missing = descriptor_alias_mode_change_reason(
            alias,
            &std::io::Error::from_raw_os_error(nix::libc::ENOENT),
        );
        assert_eq!(
            missing,
            "Could not change the mode through the descriptor alias /proc/self/fd/7 (error: No such file or directory (os error 2)). This mode change needs the proc filesystem to be mounted."
        );

        let denied = descriptor_alias_mode_change_reason(
            alias,
            &std::io::Error::from_raw_os_error(nix::libc::EPERM),
        );
        assert_eq!(
            denied,
            "Could not change the mode through the descriptor alias /proc/self/fd/7 (error: Operation not permitted (os error 1))"
        );
    }

    #[test]
    fn test_chown_for_user_nonexistent_group_returns_error() {
        let user = crate::session_user::FakeSessionUser::with_group("nonexistent_group_xyz_12345");
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let result = chown_for_user(tmp.path(), &user, false);
        assert!(result.is_err(), "chown with nonexistent group should fail");
        let error = result.unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "Failed to set permissions on '{}': Group 'nonexistent_group_xyz_12345' not found",
                tmp.path().display()
            )
        );
        assert!(matches!(error, SessionError::PathPermissions { .. }));
    }

    /// What a file type check decided, for comparing the entry points.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum CheckOutcome {
        Accepted,
        NotARegularFile,
        SymbolicLink,
        NotARegularFileOrDirectory,
        OpenFailed,
    }

    fn regular_file_check_outcome(result: Result<(), std::io::Error>) -> CheckOutcome {
        match result {
            Ok(()) => CheckOutcome::Accepted,
            Err(e) if e.raw_os_error() == Some(nix::libc::ELOOP) => CheckOutcome::SymbolicLink,
            Err(e)
                if e.kind() == std::io::ErrorKind::InvalidInput
                    && e.to_string() == "embedded-file path is not a regular file" =>
            {
                CheckOutcome::NotARegularFile
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        }
    }

    fn permission_check_outcome(result: Result<File, PermissionPathError>) -> CheckOutcome {
        match result {
            Ok(_) => CheckOutcome::Accepted,
            Err(PermissionPathError::Open(e)) if e.raw_os_error() == Some(nix::libc::ELOOP) => {
                CheckOutcome::SymbolicLink
            }
            Err(PermissionPathError::Open(_)) | Err(PermissionPathError::Inspect(_)) => {
                CheckOutcome::OpenFailed
            }
            Err(PermissionPathError::NotRegularFileOrDirectory) => {
                CheckOutcome::NotARegularFileOrDirectory
            }
        }
    }

    /// Every POSIX file type check routes through `PosixFileType::from_stat`,
    /// so the descriptor check (`ensure_regular_file`), the `fstatat` check
    /// (`ensure_regular_file_stat`), and the permission helper
    /// (`open_path_no_follow`) classify each file type alike. The permission
    /// helper also accepts a directory.
    #[test]
    fn file_type_checks_classify_each_file_type_alike() {
        use nix::fcntl::AtFlags;
        use nix::sys::stat::{fstatat, Mode};
        use std::os::fd::OwnedFd;
        use std::os::unix::fs::OpenOptionsExt;
        use CheckOutcome::*;

        let tmp = tempfile::TempDir::new().unwrap();
        let directory = open_directory_no_follow(tmp.path()).unwrap();
        fs::write(tmp.path().join("regular"), "data").unwrap();
        fs::create_dir(tmp.path().join("directory")).unwrap();
        nix::unistd::mkfifo(&tmp.path().join("fifo"), Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(tmp.path().join("socket")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("regular"), tmp.path().join("link")).unwrap();

        let open_read_only = |path: &Path| {
            OpenOptions::new()
                .read(true)
                .custom_flags(nix::libc::O_NONBLOCK)
                .open(path)
                .unwrap()
        };
        // The socket's descriptor is the listener's own: on Linux an open of
        // a socket by path fails with `ENXIO`
        // (`test_write_rejects_a_socket_at_the_final_component`).
        let socket_descriptor = File::from(OwnedFd::from(listener));
        // `fstatat` ignores the directory for an absolute path such as
        // `/dev/null`.
        let fstatat_check = |path: &Path| {
            let stat = fstatat(&directory, path, AtFlags::AT_SYMLINK_NOFOLLOW).unwrap();
            regular_file_check_outcome(ensure_regular_file_stat(&stat))
        };
        // (name, descriptor check, fstatat check, permission helper, expected)
        let cases = [
            (
                "regular",
                regular_file_check_outcome(ensure_regular_file(&open_read_only(
                    &tmp.path().join("regular"),
                ))),
                fstatat_check(Path::new("regular")),
                permission_check_outcome(open_path_no_follow(&tmp.path().join("regular"))),
                [Accepted, Accepted, Accepted],
            ),
            (
                "directory",
                regular_file_check_outcome(ensure_regular_file(&open_read_only(
                    &tmp.path().join("directory"),
                ))),
                fstatat_check(Path::new("directory")),
                permission_check_outcome(open_path_no_follow(&tmp.path().join("directory"))),
                [NotARegularFile, NotARegularFile, Accepted],
            ),
            (
                "FIFO",
                regular_file_check_outcome(ensure_regular_file(&open_read_only(
                    &tmp.path().join("fifo"),
                ))),
                fstatat_check(Path::new("fifo")),
                permission_check_outcome(open_path_no_follow(&tmp.path().join("fifo"))),
                [NotARegularFile, NotARegularFile, NotARegularFileOrDirectory],
            ),
            (
                "socket",
                regular_file_check_outcome(ensure_regular_file(&socket_descriptor)),
                fstatat_check(Path::new("socket")),
                permission_check_outcome(open_path_no_follow(&tmp.path().join("socket"))),
                [NotARegularFile, NotARegularFile, NotARegularFileOrDirectory],
            ),
            (
                "/dev/null",
                regular_file_check_outcome(ensure_regular_file(&open_read_only(Path::new(
                    "/dev/null",
                )))),
                fstatat_check(Path::new("/dev/null")),
                permission_check_outcome(open_path_no_follow(Path::new("/dev/null"))),
                [NotARegularFile, NotARegularFile, NotARegularFileOrDirectory],
            ),
        ];
        for (name, descriptor, stat, permission, expected) in cases {
            if name == "socket" && !cfg!(target_os = "linux") {
                // Other POSIX platforms open the path read-only, which can
                // fail for a socket, so only the refusal is checked there.
                assert_eq!([descriptor, stat], [expected[0], expected[1]], "{name}");
                assert_ne!(permission, Accepted, "{name}");
                continue;
            }
            assert_eq!([descriptor, stat, permission], expected, "{name}");
        }

        // A symbolic link: the `fstatat` check and the permission helper see
        // the link itself. The test opens a descriptor for the link with
        // Linux's `O_PATH | O_NOFOLLOW`, so it runs the descriptor check on a
        // link only on Linux.
        assert_eq!(fstatat_check(Path::new("link")), SymbolicLink);
        assert_eq!(
            permission_check_outcome(open_path_no_follow(&tmp.path().join("link"))),
            SymbolicLink
        );
        #[cfg(target_os = "linux")]
        {
            let link_descriptor = OpenOptions::new()
                .read(true)
                .custom_flags(nix::libc::O_PATH | nix::libc::O_NOFOLLOW)
                .open(tmp.path().join("link"))
                .unwrap();
            assert_eq!(
                regular_file_check_outcome(ensure_regular_file(&link_descriptor)),
                SymbolicLink
            );
        }
    }

    /// `chown_for_user` reaches the Linux mode change through
    /// `/proc/self/fd`, so without the proc filesystem it fails with
    /// `SessionError::PathPermissions` and leaves the mode unchanged.
    #[cfg(target_os = "linux")]
    #[test]
    fn chown_for_user_fails_without_the_proc_filesystem() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("embedded.txt");
        fs::write(&path, "data").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let missing_proc_fd_directory = tmp.path().join("no-proc").join("self").join("fd");
        let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
            .unwrap()
            .expect("the process group must have a name");
        let user = crate::session_user::FakeSessionUser::with_group(&group.name);

        let error =
            test_support::with_proc_fd_directory_for_test(&missing_proc_fd_directory, || {
                chown_for_user(&path, &user, false)
            })
            .unwrap_err();

        assert!(matches!(error, SessionError::PathPermissions { .. }));
        test_support::assert_missing_proc_fd_directory_message(
            &error.to_string(),
            &path,
            &missing_proc_fd_directory,
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// A cross-user `write_file_contents` changes the mode through
    /// `/proc/self/fd` on Linux, so without the proc filesystem it fails with
    /// `SessionError::PathPermissions` for the file, which keeps its
    /// owner-only mode.
    #[cfg(target_os = "linux")]
    #[test]
    fn write_file_contents_cross_user_fails_without_the_proc_filesystem() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::TempDir::new().unwrap();
        let missing_proc_fd_directory = tmp.path().join("no-proc").join("self").join("fd");
        let files = tmp.path().join("files");
        let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
            .unwrap()
            .expect("the process group must have a name");
        let user: Arc<dyn SessionUser> = Arc::new(
            crate::session_user::FakeSessionUser::with_group(&group.name),
        );
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, files.clone(), "test-session")
            .with_user(Some(user));
        let mut symtab = SymbolTable::new();
        ef.allocate_file_paths(
            &[named_file("script", "script.sh", Some("safe"))],
            &mut symtab,
        )
        .unwrap();

        let error =
            test_support::with_proc_fd_directory_for_test(&missing_proc_fd_directory, || {
                ef.write_file_contents(&symtab, None)
            })
            .unwrap_err();

        assert!(matches!(error, SessionError::PathPermissions { .. }));
        test_support::assert_missing_proc_fd_directory_message(
            &error.to_string(),
            &files.join("script.sh"),
            &missing_proc_fd_directory,
        );
        assert_eq!(
            fs::metadata(files.join("script.sh"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}
