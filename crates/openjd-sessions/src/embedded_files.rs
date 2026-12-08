// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Embedded file materialization.
//!
//! Mirrors Python `_embedded_files.py`.

use std::fs::{self, File};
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
/// permission helper [`open_path_for_permission_change`] also accepts a
/// directory.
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

/// The message of [`ensure_path_has_no_nul_byte`]'s error. It is the
/// standard library's own message for a path that contains a NUL byte, so a
/// path that reaches a standard library call first fails the same way.
#[cfg(unix)]
const NUL_BYTE_IN_PATH_MESSAGE: &str = "file name contained an unexpected NUL byte";

/// Reject, with `InvalidInput`, a path that contains a NUL byte anywhere.
///
/// A NUL byte cannot be passed to a system call, which takes the path as a
/// NUL-terminated string, so every POSIX entry point that takes a caller's
/// path runs this check before any system call: the public writers (through
/// [`open_embedded_file_by_path`]), [`chown_for_user`] (through
/// [`open_path_for_permission_change`]), and the target directory of an
/// [`EmbeddedFiles`] (through [`validated_target_directory`]). The error has
/// no raw OS error, and its message is [`NUL_BYTE_IN_PATH_MESSAGE`].
#[cfg(unix)]
fn ensure_path_has_no_nul_byte(path: &Path) -> Result<(), std::io::Error> {
    use std::os::unix::ffi::OsStrExt;

    if path.as_os_str().as_bytes().contains(&0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            NUL_BYTE_IN_PATH_MESSAGE,
        ));
    }
    Ok(())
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
/// directory to create the file, and no read permission on the parent.
/// Before any directory is created, a path that contains a NUL byte is
/// rejected by [`ensure_path_has_no_nul_byte`], and a path whose final
/// component is empty, `.`, or `..` names no file and is rejected with
/// `InvalidInput`. Other platforms open `path` with
/// [`OpenOptions`](std::fs::OpenOptions).
fn open_embedded_file_by_path(
    path: &Path,
    mode: EmbeddedFileOpenMode,
) -> Result<File, std::io::Error> {
    #[cfg(unix)]
    ensure_path_has_no_nul_byte(path)?;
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
        let mut options = std::fs::OpenOptions::new();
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
/// permission open takes a path that names a file or a directory, and the
/// anchor open takes a directory (it refuses a regular file with `ENOTDIR`),
/// so both use [`path_without_trailing_directory_markers`] instead, which
/// strips a trailing `/` or `/.` rather than rejecting it.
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
/// byte; only the trailing markers are removed. When nothing but markers is
/// left, an absolute path becomes `/` and a relative one, such as `.` or
/// `./`, becomes `.`: neither names a symbolic link, so there is nothing for
/// `O_NOFOLLOW` to protect. A name that contains dots but is not exactly
/// `..`, such as `foo.`, `..foo`, `a..b`, or `...`, is kept.
///
/// Two paths are rejected with `InvalidInput`:
///
/// - the empty path, which names nothing;
/// - a path whose final component, after the markers are stripped, is `..`.
///   `..` names the parent of the component before it, and that component
///   can be a symbolic link that the session user controls, so the object
///   `..` resolves to is not one that `O_NOFOLLOW` protects.
///
/// This is the one home of the rule for both opens that need it:
/// [`open_directory_no_follow`] (the anchor) and
/// [`open_path_for_permission_change`] (the cross-user permission change). The
/// public writers do not use it; they name a file, so
/// [`ensure_path_has_a_file_name`] rejects a trailing `/` instead.
#[cfg(unix)]
fn path_without_trailing_directory_markers(path: &Path) -> Result<PathBuf, std::io::Error> {
    use std::os::unix::ffi::OsStrExt;

    let bytes = path.as_os_str().as_bytes();
    if bytes.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the path is empty",
        ));
    }
    // Trim trailing `/` separators and trailing `.` components, but never past
    // a leading `/` (the root). A `.` component is the byte `.` at the start
    // of the path or after a separator; a name such as `foo.` or `.hidden` is
    // left alone.
    let mut end = bytes.len();
    loop {
        while end > 1 && bytes[end - 1] == b'/' {
            end -= 1;
        }
        if bytes[end - 1] == b'.' && (end == 1 || bytes[end - 2] == b'/') {
            if end == 1 {
                // Only `.` components and separators are left of a relative
                // path: it names the current directory.
                return Ok(PathBuf::from("."));
            }
            end -= 1;
            continue;
        }
        break;
    }
    let trimmed = &bytes[..end];
    let final_component = match trimmed.iter().rposition(|&byte| byte == b'/') {
        Some(slash) => &trimmed[slash + 1..],
        None => trimmed,
    };
    if final_component == b".." {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("path '{}' has '..' as its final component", path.display()),
        ));
    }
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(trimmed)))
}

/// Open the directory `path` as a descriptor for later `openat` calls, with
/// `O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`.
///
/// A symbolic link in the final component is rejected. Linux reports
/// `ENOTDIR` for such a link. Apple's open(2) documents `ELOOP` for
/// `O_NOFOLLOW` and `ENOTDIR` for `O_DIRECTORY`. A regular file is refused
/// with `ENOTDIR`. The open needs read permission on the directory, unless
/// the process can bypass permission checks. Before the open, a path that
/// contains a NUL byte is rejected by [`ensure_path_has_no_nul_byte`], and
/// a trailing `/` or `/.`, which would otherwise make the open follow a
/// symbolic link in the final component, is removed by
/// [`path_without_trailing_directory_markers`], which also rejects the
/// empty path and a final `..`.
#[cfg(unix)]
fn open_directory_no_follow(path: &Path) -> Result<File, std::io::Error> {
    use nix::fcntl::OFlag;

    ensure_path_has_no_nul_byte(path)?;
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
/// without a reader fails it at once instead of blocking (`ENXIO`, or
/// `EACCES` when the process may not write the FIFO), and an opened file
/// that is not a regular file is rejected with `InvalidInput`.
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

/// Ensure a file with no data exists, without opening an existing file.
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
/// It is one of three closure parameters through which a unit test changes
/// what the code under test sees; `test_support` lists all three and holds
/// the other replacements.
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

/// The phase that failed after an embedded-file destination was opened.
#[derive(Debug)]
enum MaterializeEmbeddedFileError {
    ContentWrite(std::io::Error),
    #[cfg(unix)]
    OwnerOnlyMode {
        mode: u32,
        source: std::io::Error,
    },
}

impl MaterializeEmbeddedFileError {
    /// Recover the operating-system error for the public writer, whose API
    /// reports `std::io::Error` directly and does not add materializer
    /// context.
    fn into_source(self) -> std::io::Error {
        match self {
            Self::ContentWrite(source) => source,
            #[cfg(unix)]
            Self::OwnerOnlyMode { source, .. } => source,
        }
    }

    /// Add the materialization phase and destination path while preserving
    /// the original error's kind and source chain.
    fn with_path(self, path: &Path) -> std::io::Error {
        match self {
            Self::ContentWrite(source) => crate::error::io_error_with_context(
                format!("could not write contents to '{}'", path.display()),
                source,
            ),
            #[cfg(unix)]
            Self::OwnerOnlyMode { mode, source } => crate::error::io_error_with_context(
                format!(
                    "could not set owner-only mode {mode:#o} on '{}' after writing its contents",
                    path.display()
                ),
                source,
            ),
        }
    }
}

fn materialize_embedded_file(
    file: File,
    data: &str,
    #[cfg_attr(not(unix), allow(unused))] runnable: bool,
    end_of_line: Option<EndOfLine>,
) -> Result<File, MaterializeEmbeddedFileError> {
    let mut file = file;
    match end_of_line {
        Some(eol) => write_embedded_file_contents(&mut file, &convert_line_endings(data, eol)),
        None => write_embedded_file_contents(&mut file, data.as_bytes()),
    }
    .map_err(MaterializeEmbeddedFileError::ContentWrite)?;

    #[cfg(unix)]
    {
        let mode = if runnable { 0o700 } else { 0o600 };
        set_owner_only_mode(&file, mode)
            .map_err(|source| MaterializeEmbeddedFileError::OwnerOnlyMode { mode, source })?;
    }

    Ok(file)
}

/// Write `contents` to the embedded file open as `file`, with `write_all`.
/// In unit tests, `test_support::with_content_write_error_for_test` can make
/// it fail, which no regular file can be made to do on demand.
fn write_embedded_file_contents(file: &mut File, contents: &[u8]) -> Result<(), std::io::Error> {
    #[cfg(all(test, unix))]
    if let Some(error) = test_support::content_write_error_for_test() {
        return Err(error);
    }
    file.write_all(contents)
}

/// Set the owner-only mode `mode` on the embedded file open as `file`: 0o600
/// or 0o700 for a file with `data`, and 0o600 for an unnamed file's
/// reservation. In unit tests,
/// `test_support::with_owner_only_mode_change_error_for_test` can make it
/// fail, which needs a file the process can write but does not own.
#[cfg(unix)]
fn set_owner_only_mode(file: &File, mode: u32) -> Result<(), std::io::Error> {
    use std::os::unix::fs::PermissionsExt;

    #[cfg(test)]
    if let Some(error) = test_support::owner_only_mode_change_error_for_test() {
        return Err(error);
    }
    file.set_permissions(fs::Permissions::from_mode(mode))
}

/// Ensure a file with no data exists at `path`, by name: an existing path is
/// left alone, and a missing one is created empty. Platforms other than
/// POSIX use it in place of [`ensure_file_exists_at`].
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
/// - A FIFO there fails without blocking: with no reader the open fails at
///   once, with `ENXIO` when the process may open the FIFO for writing and
///   with `EACCES` when it may not, and with a reader the open succeeds and
///   the path is rejected with `InvalidInput` before anything is written.
/// - Any other existing path that is not a regular file, such as a
///   directory, a socket, or a device, is rejected with an error, and
///   nothing is written to it.
/// - A path whose final component is empty, `.`, or `..` is rejected with
///   `InvalidInput`.
/// - A path that contains a NUL byte anywhere is rejected with
///   `InvalidInput` and the message `file name contained an unexpected NUL
///   byte`, with no raw OS error, before any system call.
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
    materialize_embedded_file(file, data, runnable, end_of_line)
        .map_err(MaterializeEmbeddedFileError::into_source)
        .map(drop)
}

/// Reject an open descriptor that is not a regular file: the check
/// [`ensure_regular_file_stat`] makes, applied to `fstat` of the descriptor.
#[cfg(unix)]
fn ensure_regular_file(file: &File) -> Result<(), std::io::Error> {
    ensure_regular_file_stat(&nix::sys::stat::fstat(file)?)
}

/// Why [`open_path_for_permission_change`] refused a path.
#[cfg(unix)]
#[derive(Debug)]
enum PermissionPathError {
    /// The path was rejected before any open: it contains a NUL byte
    /// ([`ensure_path_has_no_nul_byte`]), it is empty, or its final
    /// component is `..` ([`path_without_trailing_directory_markers`]).
    InvalidPath(std::io::Error),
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
/// failed: the check of the path itself, the open, the inspection of the
/// opened descriptor, or the file type it found.
#[cfg(unix)]
fn permission_path_error_reason(error: &PermissionPathError) -> String {
    match error {
        PermissionPathError::InvalidPath(e) => format!("Invalid path (error: {e})"),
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

/// Open a caller's path for the cross-user group and mode change without
/// following a symbolic link in its final component. The path must be a
/// regular file or a directory. Its sibling for an embedded file without
/// `data`, which opens a file name beneath the files directory anchor, is
/// [`EmbeddedFiles::open_file_without_data_for_permission_change`].
///
/// The open is [`open_metadata_descriptor_at`] relative to the current
/// directory (`AT_FDCWD`). Linux opens with `O_PATH`, which needs no read
/// permission on the path. Other POSIX targets open the path read-only, so
/// the process needs read permission there unless it can bypass permission
/// checks. Before the open, a path that contains a NUL byte is rejected
/// ([`ensure_path_has_no_nul_byte`]), and a trailing `/` or `/.` is removed
/// by [`path_without_trailing_directory_markers`], which also rejects the
/// empty path and a final `..`. Each of these rejections is
/// [`PermissionPathError::InvalidPath`].
#[cfg(unix)]
fn open_path_for_permission_change(path: &Path) -> Result<File, PermissionPathError> {
    open_path_for_permission_change_with(path, || {})
}

/// The flag that makes [`open_metadata_descriptor_at`] return a
/// metadata-only descriptor, which needs no read permission. The code uses
/// `O_PATH` on Linux only, and opens the path read-only on other POSIX
/// targets.
#[cfg(target_os = "linux")]
const METADATA_DESCRIPTOR_FLAG: nix::fcntl::OFlag = nix::fcntl::OFlag::O_PATH;
#[cfg(all(unix, not(target_os = "linux")))]
const METADATA_DESCRIPTOR_FLAG: nix::fcntl::OFlag = nix::fcntl::OFlag::empty();

/// Open `path`, resolved relative to the directory `directory` as `openat(2)`
/// resolves it, as a descriptor for group and mode changes.
///
/// This is the one home of the open that the cross-user permission change
/// uses. The flags are `O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`, plus
/// `O_PATH` on Linux ([`METADATA_DESCRIPTOR_FLAG`]). `O_NOFOLLOW` refuses a
/// symbolic link in the final component, except that Linux opens the link
/// itself under `O_PATH`, so each caller checks the opened file's type.
/// `O_NONBLOCK` keeps the read-only open off Linux from waiting for a FIFO's
/// writer. [`open_path_for_permission_change`] passes `AT_FDCWD` and a
/// caller's path, and [`EmbeddedFiles::write_file_contents`] passes the files
/// directory anchor and the file name of an embedded file without `data`.
#[cfg(unix)]
fn open_metadata_descriptor_at(
    directory: impl std::os::fd::AsFd,
    path: &Path,
) -> Result<File, std::io::Error> {
    use nix::fcntl::{openat, OFlag};
    use nix::sys::stat::Mode;

    let flags = OFlag::O_RDONLY
        | OFlag::O_NOFOLLOW
        | OFlag::O_NONBLOCK
        | OFlag::O_CLOEXEC
        | METADATA_DESCRIPTOR_FLAG;
    openat(directory, path, flags, Mode::empty())
        .map(File::from)
        .map_err(std::io::Error::from)
}

/// `fstat` of the descriptor [`open_path_for_permission_change`] opened. In
/// unit tests, [`test_support::with_permission_inspect_error_for_test`] can
/// make it fail, which no real descriptor can be made to do on demand.
#[cfg(unix)]
fn inspect_opened_permission_path(file: &File) -> Result<nix::libc::stat, std::io::Error> {
    #[cfg(test)]
    if let Some(error) = test_support::permission_inspect_error_for_test() {
        return Err(error);
    }
    nix::sys::stat::fstat(file).map_err(std::io::Error::from)
}

/// [`open_path_for_permission_change`] with a hook run right before the open,
/// so tests can replace the path first. It is one of three closure
/// parameters through which a unit test changes what the code under test
/// sees; `test_support` lists all three and holds the other replacements.
#[cfg(unix)]
fn open_path_for_permission_change_with(
    path: &Path,
    before_open: impl FnOnce(),
) -> Result<File, PermissionPathError> {
    ensure_path_has_no_nul_byte(path).map_err(PermissionPathError::InvalidPath)?;
    let target =
        path_without_trailing_directory_markers(path).map_err(PermissionPathError::InvalidPath)?;
    before_open();
    let file = open_metadata_descriptor_at(nix::fcntl::AT_FDCWD, &target)
        .map_err(PermissionPathError::Open)?;
    let stat = inspect_opened_permission_path(&file).map_err(PermissionPathError::Inspect)?;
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

/// Whether the supplied effective user and groups permit changing an owned
/// path to group 0.
#[cfg(all(unix, any(test, feature = "test-utils")))]
fn ids_may_set_group_zero(
    effective_user: nix::unistd::Uid,
    effective_group: nix::unistd::Gid,
    supplementary: &[nix::libc::gid_t],
) -> bool {
    effective_user.is_root() || effective_group.as_raw() == 0 || supplementary.contains(&0)
}

/// Whether this process can set group 0 (`root` group). Tests that need a
/// refused group change use group 0 as a group the process cannot set and
/// skip when this returns `true`.
#[cfg(all(unix, any(test, feature = "test-utils")))]
pub(crate) fn process_may_set_group_zero() -> bool {
    ids_may_set_group_zero(
        nix::unistd::geteuid(),
        nix::unistd::getegid(),
        &supplementary_groups(),
    )
}

/// The supplementary groups of this process, from `getgroups(2)`.
/// `nix::unistd::getgroups` is not available on Apple targets.
#[cfg(all(unix, any(test, feature = "test-utils")))]
fn supplementary_groups() -> Vec<nix::libc::gid_t> {
    // SAFETY: a zero-length call writes nothing and returns the group count,
    // and the second call writes at most `count` entries into a buffer of
    // that length.
    let count = unsafe { nix::libc::getgroups(0, std::ptr::null_mut()) };
    let capacity = usize::try_from(count).expect("getgroups(0, NULL) failed");
    let mut groups: Vec<nix::libc::gid_t> = vec![0; capacity];
    let filled = unsafe { nix::libc::getgroups(count, groups.as_mut_ptr()) };
    groups.truncate(usize::try_from(filled).expect("getgroups failed"));
    groups
}

/// Test-only query used by integration tests that need a group change the
/// process cannot make. This is available only with the `test-utils` feature.
#[cfg(all(unix, feature = "test-utils"))]
#[doc(hidden)]
pub fn process_may_set_group_zero_for_test() -> bool {
    process_may_set_group_zero()
}

/// Unit-test support: how a unit test replaces, on its own thread, a system
/// behavior it cannot otherwise control. It covers the directory behind the
/// Linux mode change, to drive the change as it behaves when the proc
/// filesystem is not mounted; failures that no real file gives on demand:
/// the `fstat` that inspects a descriptor the permission helper opened, the
/// content write of an embedded file, and the owner-only mode change of an
/// embedded file; the owner that a failed group change reads from its
/// descriptor; and two points at which a test changes the disk as another
/// process could: before the cross-user group and mode change of an embedded
/// file in phase 2, and before `Session::with_config` opens the files
/// directory anchor.
///
/// Three crate-private functions take a closure parameter so a unit test can
/// replace one input at a precise point. Their production wrappers supply the
/// normal behavior: `ensure_file_exists_at_with` gets a no-op `before_create`,
/// `open_path_for_permission_change_with` gets a no-op `before_open`, and
/// `EmbeddedFiles::allocate_file_paths_with` gets `random_hex_filename` as
/// `next_unnamed_name`.
///
/// `cfg(test)` is an attribute of its own, not part of `cfg(all(test,
/// unix))`, so that tools which skip test-only code, such as cargo-mutants,
/// recognize the module.
#[cfg(test)]
#[cfg(unix)]
pub(crate) mod test_support {
    use std::path::Path;
    #[cfg(target_os = "linux")]
    use std::path::PathBuf;
    use std::rc::Rc;

    /// Code a unit test runs at one point of the code under test, given a
    /// path there.
    type PathAction = Rc<dyn Fn(&Path)>;

    /// What a unit test has replaced on this thread. Each field is unset
    /// outside the `with_*_for_test` functions below.
    #[derive(Clone, Default)]
    struct TestHooks {
        /// The directory that stands in for `/proc/self/fd`, set by
        /// [`with_proc_fd_directory_for_test`].
        #[cfg(target_os = "linux")]
        proc_fd_directory: Option<PathBuf>,
        /// The OS error number that the permission helper's inspection of
        /// its opened descriptor returns instead of `fstat`'s result, set by
        /// [`with_permission_inspect_error_for_test`].
        permission_inspect_errno: Option<i32>,
        /// The OS error number that the content write of an embedded file
        /// returns instead of writing, set by
        /// [`with_content_write_error_for_test`].
        content_write_errno: Option<i32>,
        /// The OS error number that the owner-only mode change of an
        /// embedded file returns instead of changing the mode, set by
        /// [`with_owner_only_mode_change_error_for_test`].
        owner_only_mode_change_errno: Option<i32>,
        /// What the owner lookup after a refused group change reports
        /// instead of `fstat`'s result: the owner's uid, or the OS error
        /// number of a failed lookup. Set by [`with_file_owner_for_test`]
        /// and [`with_file_owner_error_for_test`].
        file_owner: Option<Result<u32, i32>>,
        /// Run by `EmbeddedFiles::write_file_contents` before the cross-user
        /// group and mode change of each file, set by
        /// [`with_before_cross_user_change_for_test`].
        before_cross_user_change: Option<PathAction>,
        /// Run by `Session::with_config` before it opens the files directory
        /// anchor, set by [`with_before_session_anchor_open_for_test`].
        before_session_anchor_open: Option<PathAction>,
    }

    thread_local! {
        static TEST_HOOKS: std::cell::RefCell<TestHooks> =
            std::cell::RefCell::new(TestHooks::default());
    }

    /// Run `f` with `set` applied to this thread's hooks, and put the hooks
    /// back as they were when `f` returns or panics, so the calls nest.
    fn with_test_hooks<T>(set: impl FnOnce(&mut TestHooks), f: impl FnOnce() -> T) -> T {
        /// Puts the hooks back when `f` returns or panics.
        struct Restore(TestHooks);
        impl Drop for Restore {
            fn drop(&mut self) {
                let previous = std::mem::take(&mut self.0);
                TEST_HOOKS.with(|hooks| *hooks.borrow_mut() = previous);
            }
        }

        let previous = TEST_HOOKS.with(|hooks| {
            let previous = hooks.borrow().clone();
            set(&mut hooks.borrow_mut());
            previous
        });
        let _restore = Restore(previous);
        f()
    }

    /// The directory that stands in for `/proc/self/fd` on this thread, if
    /// [`with_proc_fd_directory_for_test`] set one.
    #[cfg(target_os = "linux")]
    pub(super) fn proc_fd_directory_for_test() -> Option<PathBuf> {
        TEST_HOOKS.with(|hooks| hooks.borrow().proc_fd_directory.clone())
    }

    /// Run `f` with `directory` standing in for `/proc/self/fd` on this
    /// thread, so a unit test can drive a public entry point as it behaves
    /// when the proc filesystem is not mounted.
    #[cfg(target_os = "linux")]
    pub(crate) fn with_proc_fd_directory_for_test<T>(directory: &Path, f: impl FnOnce() -> T) -> T {
        with_test_hooks(
            |hooks| hooks.proc_fd_directory = Some(directory.to_path_buf()),
            f,
        )
    }

    /// The error the permission helper's inspection of its opened
    /// descriptor returns on this thread, if
    /// [`with_permission_inspect_error_for_test`] set one.
    pub(super) fn permission_inspect_error_for_test() -> Option<std::io::Error> {
        TEST_HOOKS.with(|hooks| {
            hooks
                .borrow()
                .permission_inspect_errno
                .map(std::io::Error::from_raw_os_error)
        })
    }

    /// Run `f` with the permission helper's `fstat` of each descriptor it
    /// opens failing with the OS error `errno` on this thread.
    pub(crate) fn with_permission_inspect_error_for_test<T>(
        errno: i32,
        f: impl FnOnce() -> T,
    ) -> T {
        with_test_hooks(|hooks| hooks.permission_inspect_errno = Some(errno), f)
    }

    /// The error the content write of an embedded file returns on this
    /// thread, if [`with_content_write_error_for_test`] set one.
    pub(super) fn content_write_error_for_test() -> Option<std::io::Error> {
        TEST_HOOKS.with(|hooks| {
            hooks
                .borrow()
                .content_write_errno
                .map(std::io::Error::from_raw_os_error)
        })
    }

    /// Run `f` with each content write of an embedded file failing with the
    /// OS error `errno` on this thread, before anything is written.
    pub(crate) fn with_content_write_error_for_test<T>(errno: i32, f: impl FnOnce() -> T) -> T {
        with_test_hooks(|hooks| hooks.content_write_errno = Some(errno), f)
    }

    /// The error the owner-only mode change of an embedded file returns on
    /// this thread, if [`with_owner_only_mode_change_error_for_test`] set
    /// one.
    pub(super) fn owner_only_mode_change_error_for_test() -> Option<std::io::Error> {
        TEST_HOOKS.with(|hooks| {
            hooks
                .borrow()
                .owner_only_mode_change_errno
                .map(std::io::Error::from_raw_os_error)
        })
    }

    /// Run `f` with each owner-only mode change of an embedded file, 0o600
    /// or 0o700, failing with the OS error `errno` on this thread, before
    /// the mode changes.
    pub(crate) fn with_owner_only_mode_change_error_for_test<T>(
        errno: i32,
        f: impl FnOnce() -> T,
    ) -> T {
        with_test_hooks(|hooks| hooks.owner_only_mode_change_errno = Some(errno), f)
    }

    /// What the owner lookup after a refused group change reports on this
    /// thread, if [`with_file_owner_for_test`] or
    /// [`with_file_owner_error_for_test`] set it.
    pub(super) fn file_owner_for_test() -> Option<Result<nix::unistd::Uid, std::io::Error>> {
        TEST_HOOKS.with(|hooks| {
            hooks.borrow().file_owner.map(|owner| {
                owner
                    .map(nix::unistd::Uid::from_raw)
                    .map_err(std::io::Error::from_raw_os_error)
            })
        })
    }

    /// Run `f` with the owner lookup after a refused group change reporting
    /// `owner` as the path's owner on this thread. No process that is not
    /// privileged can make a file another user owns, so a test that needs
    /// the reason for such a file sets its owner here; the group change
    /// itself must still fail, such as to a group the process is not in.
    pub(crate) fn with_file_owner_for_test<T>(owner: nix::unistd::Uid, f: impl FnOnce() -> T) -> T {
        with_test_hooks(|hooks| hooks.file_owner = Some(Ok(owner.as_raw())), f)
    }

    /// Run `f` with the owner lookup after a refused group change failing
    /// with the OS error `errno` on this thread.
    pub(crate) fn with_file_owner_error_for_test<T>(errno: i32, f: impl FnOnce() -> T) -> T {
        with_test_hooks(|hooks| hooks.file_owner = Some(Err(errno)), f)
    }

    /// Run the action that `select` picks from this thread's hooks, if one
    /// is set, with `path`. The hooks are not borrowed while it runs, so the
    /// action can set hooks of its own.
    fn run_path_action(select: impl FnOnce(&TestHooks) -> Option<PathAction>, path: &Path) {
        if let Some(action) = TEST_HOOKS.with(|hooks| select(&hooks.borrow())) {
            action(path);
        }
    }

    /// Run the action that [`with_before_cross_user_change_for_test`] set
    /// for this thread, if any, with the path of the embedded file whose
    /// cross-user group and mode change comes next.
    pub(super) fn run_before_cross_user_change_for_test(path: &Path) {
        run_path_action(|hooks| hooks.before_cross_user_change.clone(), path);
    }

    /// Run `f` with `action` run before the cross-user group and mode change
    /// of each embedded file that `EmbeddedFiles::write_file_contents`
    /// materializes on this thread, after the file's contents are written,
    /// or its existence is checked when it has no `data`. `action` gets the
    /// file's path, so a test can replace the file or its directory there,
    /// as the session user could.
    pub(crate) fn with_before_cross_user_change_for_test<T>(
        action: impl Fn(&Path) + 'static,
        f: impl FnOnce() -> T,
    ) -> T {
        let action: PathAction = Rc::new(action);
        with_test_hooks(|hooks| hooks.before_cross_user_change = Some(action), f)
    }

    /// Run the action that [`with_before_session_anchor_open_for_test`] set
    /// for this thread, if any, with the path of the embedded-files
    /// directory whose anchor `Session::with_config` opens next.
    pub(crate) fn run_before_session_anchor_open_for_test(path: &Path) {
        run_path_action(|hooks| hooks.before_session_anchor_open.clone(), path);
    }

    /// Run `f` with `action` run by `Session::with_config` on this thread
    /// after it creates the embedded-files directory and before it opens the
    /// files directory anchor. `action` gets the directory's path, so a test
    /// can replace the directory there, as another process could.
    pub(crate) fn with_before_session_anchor_open_for_test<T>(
        action: impl Fn(&Path) + 'static,
        f: impl FnOnce() -> T,
    ) -> T {
        let action: PathAction = Rc::new(action);
        with_test_hooks(|hooks| hooks.before_session_anchor_open = Some(action), f)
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
/// reaches it: embedded-file materialization passes, for a file with `data`,
/// the descriptor it wrote the contents through, and for a file without
/// `data`, the descriptor it opens for the change beneath the files
/// directory anchor ([`EmbeddedFiles::open_file_without_data_for_permission_change`]);
/// path-based callers go through [`chown_group_then_widen_by_path`]. The
/// only change to ownership is the group; the owner is left unchanged (see
/// [`set_session_group`]). `path` names the file in error messages only. It
/// fails closed: the mode is widened only after the group change succeeds,
/// so group access is never granted to a group other than the session
/// user's.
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
/// and other POSIX platforms use `fchown`. A refused change is
/// [`SessionError::PathPermissions`] with the reason
/// [`ownership_change_failure_reason`] gives, which reads the file's owner
/// from `file` ([`owner_of_opened_file`]) when the error is `EPERM`.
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
    let ownership_error = |e: nix::errno::Errno| SessionError::PathPermissions {
        path: path.display().to_string(),
        reason: ownership_change_failure_reason(
            e,
            || owner_of_opened_file(file),
            nix::unistd::geteuid(),
            user.group(),
        ),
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

/// The reason text for a group change to `group` that failed with `error`,
/// for [`set_session_group`].
///
/// A process that is not privileged may change the group of a file only
/// when it owns the file, and only to a group it is a member of, and either
/// failure is `EPERM`. So for `EPERM` the reason depends on the file's
/// owner, which `file_owner` reads; it is not called for any other error:
///
/// - an owner other than `process_euid`: the reason names the owner and the
///   process user, and says that only the owner or a privileged process can
///   change the group, such as for a file or directory the session user
///   made in a cross-user session;
/// - `process_euid` itself: the reason asks the operator to check that
///   `process_euid` is a member of `group`;
/// - a failed lookup: the reason is the membership hint, followed by the
///   lookup's error.
///
/// Every other error gets the membership hint. Each reason gives `error`.
#[cfg(unix)]
fn ownership_change_failure_reason(
    error: nix::errno::Errno,
    file_owner: impl FnOnce() -> Result<nix::unistd::Uid, std::io::Error>,
    process_euid: nix::unistd::Uid,
    group: &str,
) -> String {
    let membership_hint = format!(
        "Could not change ownership (error: {error}). Please ensure that uid {process_euid} is a member of group {group}."
    );
    if error != nix::errno::Errno::EPERM {
        return membership_hint;
    }
    match file_owner() {
        Ok(owner) if owner != process_euid => format!(
            "Could not change ownership (error: {error}): the path is owned by uid {owner}, not by the process user (uid {process_euid}), so only its owner or a privileged process can change its group."
        ),
        Ok(_) => membership_hint,
        Err(lookup_error) => format!(
            "{membership_hint} The path's owner could not be read (error: {lookup_error})."
        ),
    }
}

/// The owner of the file open as `file`, from `fstat` of the descriptor, so
/// no path is resolved again. In unit tests,
/// `test_support::with_file_owner_for_test` and
/// `test_support::with_file_owner_error_for_test` can replace the result.
#[cfg(unix)]
fn owner_of_opened_file(file: &File) -> Result<nix::unistd::Uid, std::io::Error> {
    #[cfg(test)]
    if let Some(owner) = test_support::file_owner_for_test() {
        return owner;
    }
    nix::sys::stat::fstat(file)
        .map(|stat| nix::unistd::Uid::from_raw(stat.st_uid))
        .map_err(std::io::Error::from)
}

/// Set `path`'s group to the session user's group, then widen its mode to
/// `mode`.
///
/// On POSIX, opens the path with [`open_path_for_permission_change`], which rejects a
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
    let file =
        open_path_for_permission_change(path).map_err(|error| SessionError::PathPermissions {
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
/// without following a symbolic link in the final path component. Trailing
/// `/` and `/.` markers are removed first (by the crate-private
/// `path_without_trailing_directory_markers`), so the final-component
/// protection applies to the path's real final component rather than being
/// bypassed by the marker. A directory named `dir/` and a regular file named
/// `file/` are both accepted. A relative path of only `.` components, such
/// as `.` or `./`, names the current directory. Errors are propagated to
/// match Python's behavior: if the group change fails, the mode is not
/// widened (security: don't grant group access to the wrong group).
///
/// On POSIX it fails with [`SessionError::PathPermissions`] when:
///
/// - the path contains a NUL byte, with the reason
///   `Invalid path (error: file name contained an unexpected NUL byte)`,
///   before any system call;
/// - the path is empty, or its final component, once the trailing markers
///   are removed, is `..`, with the reason `Invalid path (error: ...)`,
///   before any system call;
/// - the final path component is a symbolic link, including a path such as
///   `link/` or `link/.` whose trailing marker is removed before the check;
/// - the path is neither a regular file nor a directory, such as a FIFO,
///   socket, or device;
/// - the group cannot be found or set; when the change is refused (`EPERM`)
///   for a path that another user owns, the reason names the path's owner
///   and the process user instead of asking for group membership;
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
    // contained. Rooted paths clamp at the root instead. Allocation never
    // reaches this branch: `validated_target_directory` rejects a target
    // directory that is not absolute before any file name is checked, and
    // `candidate` is that directory joined with a file name. The check is
    // kept as a fail-closed backstop rather than a silently-relied-upon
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

/// Check the target directory of an [`EmbeddedFiles`] before its first file
/// touches the disk, and return the path to create and open it by.
/// [`EmbeddedFiles::allocate_file_paths`] runs it before it checks any file
/// name, creates the directory, opens the files directory anchor, or
/// reserves an unnamed file, so a rejected directory leaves the disk
/// unchanged.
///
/// Each failure is `InvalidInput` with no raw OS error, and its message
/// names the directory:
///
/// - on POSIX, a directory that contains a NUL byte, through
///   [`ensure_path_has_no_nul_byte`], whose error is wrapped with the
///   context `the embedded-files directory '<path>'`, so the message reads
///   `the embedded-files directory '<path>': file name contained an
///   unexpected NUL byte` and the source is that error;
/// - on every platform, a directory that is not absolute
///   ([`Path::is_absolute`]), because the lexical containment check
///   ([`ensure_within`]) is only sound for a rooted path;
/// - on POSIX, a directory that [`path_without_trailing_directory_markers`]
///   rejects: one whose final component, once trailing `/` and `/.`
///   markers are removed, is `..`.
///
/// On POSIX the returned path is the one
/// [`path_without_trailing_directory_markers`] returns: `directory` without
/// trailing `/` and `/.` markers. `create_dir_all` fails with `ENOENT` on a
/// missing directory spelled with a trailing `/.`, so the directory is
/// created by this path, and the anchor is opened by it too. On other
/// platforms the returned path is `directory` unchanged.
fn validated_target_directory(directory: &Path) -> Result<PathBuf, std::io::Error> {
    #[cfg(unix)]
    ensure_path_has_no_nul_byte(directory).map_err(|e| {
        crate::error::io_error_with_context(
            format!("the embedded-files directory '{}'", directory.display()),
            e,
        )
    })?;
    if !directory.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "the embedded-files directory '{}' must be an absolute path",
                directory.display()
            ),
        ));
    }
    #[cfg(unix)]
    {
        path_without_trailing_directory_markers(directory)
    }
    #[cfg(not(unix))]
    {
        Ok(directory.to_path_buf())
    }
}

/// The explanation that an operation beneath the files directory anchor for
/// `directory` adds to its `NotFound` failure, given `has_no_links`: the
/// result of the link check that [`anchored_directory_has_no_links`] makes
/// on the anchor.
///
/// A directory with no links left was removed. The explanation says so, and
/// that the pathname is not reopened, because it may name a replacement.
/// Links left mean the link check did not find a removal. The failure is
/// then treated as being about the file, and the function returns `None`.
/// So does `None`, which means the link count was not checked. A failed
/// inspection is reported.
///
/// It takes the result as input and is compiled for tests on every
/// platform, so that every CI job runs its tests.
#[cfg(any(unix, test))]
fn removed_anchor_reason_from_link_check(
    directory: &Path,
    has_no_links: Option<Result<bool, std::io::Error>>,
) -> Option<String> {
    match has_no_links? {
        Ok(true) => Some(format!(
            "the anchored embedded-files directory '{}' was removed; refusing to reopen that pathname because it may have been replaced",
            directory.display()
        )),
        Ok(false) => None,
        Err(inspect_error) => Some(format!(
            "the anchored embedded-files directory '{}' could not be inspected after the failure (error: {inspect_error})",
            directory.display()
        )),
    }
}

/// Whether the directory open as `anchor` has no links left, from the link
/// count (`st_nlink`) that `fstat` of the descriptor gives. Linux reports a
/// link count of 0 for a directory that was removed while it is open.
#[cfg(target_os = "linux")]
fn anchored_directory_has_no_links(anchor: &File) -> Option<Result<bool, std::io::Error>> {
    Some(
        nix::sys::stat::fstat(anchor)
            .map(|stat| stat.st_nlink == 0)
            .map_err(std::io::Error::from),
    )
}

/// `None`: the runtime checks the link count only on Linux. macOS reports a
/// link count above 0 for a directory that was removed while it is open, so
/// the check would not show a removal there, and other POSIX platforms are
/// not checked either. A removed anchored directory then gets no
/// explanation from [`removed_anchor_reason_from_link_check`].
#[cfg(all(unix, not(target_os = "linux")))]
fn anchored_directory_has_no_links(_anchor: &File) -> Option<Result<bool, std::io::Error>> {
    None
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
    /// pathname cannot redirect writes elsewhere. If the directory is removed,
    /// operations fail rather than reopening that pathname.
    #[cfg(unix)]
    files_directory_anchor: std::sync::OnceLock<Arc<File>>,
}

impl EmbeddedFiles {
    /// Create a new embedded-file materializer targeting
    /// `session_files_directory`.
    ///
    /// `session_files_directory` must be an absolute path: on every
    /// platform, [`Self::allocate_file_paths`] rejects a relative one at the
    /// first file, before it touches the disk. Callers going through
    /// [`Session::with_config`](crate::Session::with_config) get this for free:
    /// it absolutizes either a configured session root or the platform default,
    /// `<std::env::temp_dir()>/OpenJD` on POSIX and
    /// `%PROGRAMDATA%\Amazon\OpenJD` on Windows (with the documented
    /// `C:\ProgramData` fallback).
    ///
    /// On POSIX, [`Self::allocate_file_paths`] opens the files directory
    /// anchor when it allocates the first file, creating the directory if
    /// needed, and every later file operation resolves beneath that
    /// descriptor. Replacing the directory pathname after that open therefore
    /// cannot redirect materialization. Removing the anchored directory makes
    /// later operations fail closed with `ENOENT`, and recreating the
    /// pathname does not make the materializer reopen or adopt the
    /// replacement. On Linux the error also names the file path and the
    /// removed directory and keeps the original `ENOENT` as its source. The
    /// runtime checks for the removal only on Linux, so on other POSIX
    /// platforms the error has no such explanation. A
    /// materializer that a session builds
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

    /// Return the files directory anchor that this materializer holds.
    ///
    /// [`Self::prepare_files_directory_anchor`] gives the materializer its anchor
    /// before allocation makes its first record, unless a session supplied
    /// one, and every record is made after that, so every caller, the
    /// unnamed reservation in allocation and each operation of phase 2,
    /// finds one. Without one the result is an error of kind `Other`, so a
    /// future caller that runs earlier fails instead of resolving a file
    /// name by path.
    #[cfg(unix)]
    fn held_files_directory_anchor(&self) -> Result<&Arc<File>, std::io::Error> {
        self.files_directory_anchor.get().ok_or_else(|| {
            std::io::Error::other(format!(
                "the embedded-files directory {} has no open anchor",
                self.target_directory.display()
            ))
        })
    }

    /// When a `NotFound` failure came from a directory removed after its
    /// anchor opened, return the policy explanation shared by every anchored
    /// operation ([`removed_anchor_reason_from_link_check`]). An inspection
    /// failure of the anchor is included instead of being discarded.
    ///
    /// The runtime checks for the removal only on Linux
    /// ([`anchored_directory_has_no_links`]). On other POSIX platforms this
    /// returns `None`, so the callers add no explanation to the failure.
    /// Either way the operation has already failed closed.
    #[cfg(unix)]
    fn removed_anchor_reason(&self, source: &std::io::Error) -> Option<String> {
        if source.kind() != std::io::ErrorKind::NotFound {
            return None;
        }
        let anchor = self.files_directory_anchor.get()?;
        removed_anchor_reason_from_link_check(
            &self.target_directory,
            anchored_directory_has_no_links(anchor),
        )
    }

    /// Add the operation and path to a removed-anchor reason, while keeping
    /// `source` as the contextual error's source and preserving its kind.
    #[cfg(unix)]
    fn contextualize_removed_anchor_error(
        &self,
        operation: &str,
        path: &Path,
        source: std::io::Error,
    ) -> std::io::Error {
        let Some(reason) = self.removed_anchor_reason(&source) else {
            return source;
        };
        crate::error::io_error_with_context(
            format!("could not {operation} '{}': {reason}", path.display()),
            source,
        )
    }

    /// Open the file `basename` of the files directory for writing: on POSIX
    /// beneath the files directory anchor with [`open_embedded_file_at`], and
    /// on other platforms by its full path, `path`.
    fn open_in_files_directory(
        &self,
        #[cfg_attr(not(unix), allow(unused))] basename: &std::ffi::OsStr,
        path: &Path,
        mode: EmbeddedFileOpenMode,
    ) -> Result<File, std::io::Error> {
        #[cfg(unix)]
        {
            open_embedded_file_at(
                self.held_files_directory_anchor()?,
                Path::new(basename),
                mode,
            )
            .map_err(|source| {
                self.contextualize_removed_anchor_error("open embedded file", path, source)
            })
        }
        #[cfg(not(unix))]
        {
            open_embedded_file_by_path(path, mode)
        }
    }

    /// Make sure the file of a record without `data` exists: on POSIX
    /// beneath the files directory anchor with [`ensure_file_exists_at`],
    /// and on other platforms by path with [`ensure_file_exists_by_path`].
    /// An unnamed record's reservation from phase 1 normally still exists,
    /// so for it this changes nothing unless the job removed or replaced the
    /// reservation.
    fn ensure_file_without_data_exists(&self, record: &FileRecord) -> Result<(), std::io::Error> {
        #[cfg(unix)]
        {
            ensure_file_exists_at(self.held_files_directory_anchor()?, &record.basename).map_err(
                |source| {
                    self.contextualize_removed_anchor_error(
                        "create or inspect embedded file",
                        &record.filename,
                        source,
                    )
                },
            )
        }
        #[cfg(not(unix))]
        {
            ensure_file_exists_by_path(&record.filename)
        }
    }

    /// Open the file of a record without `data` for its cross-user group and
    /// mode change: [`open_metadata_descriptor_at`] beneath the files
    /// directory anchor, then [`ensure_regular_file`], which refuses a
    /// symbolic link (`ELOOP`) and any other file that is not a regular
    /// file. [`open_path_for_permission_change`] is the path-based sibling.
    ///
    /// A failure keeps the original error's kind and has it as its source.
    /// Its message normally reads `could not open '<path>' for the cross-user
    /// group and mode change: <error>`. On Linux, when a removed anchor
    /// caused `NotFound`, the same prefix is followed by the anchored
    /// directory and refusal-to-reopen policy before `<error>`.
    #[cfg(unix)]
    fn open_file_without_data_for_permission_change(
        &self,
        record: &FileRecord,
    ) -> Result<File, std::io::Error> {
        let open = || -> Result<File, std::io::Error> {
            let file = open_metadata_descriptor_at(
                self.held_files_directory_anchor()?,
                Path::new(&record.basename),
            )?;
            ensure_regular_file(&file)?;
            Ok(file)
        };
        open().map_err(|source| {
            let mut context = format!(
                "could not open '{}' for the cross-user group and mode change",
                record.filename.display()
            );
            if let Some(reason) = self.removed_anchor_reason(&source) {
                context.push_str(": ");
                context.push_str(&reason);
            }
            crate::error::io_error_with_context(context, source)
        })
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
    /// Before anything touches the disk, allocation checks the target
    /// directory, then the `filename` of every named file, so a rejected
    /// directory or filename creates nothing: no directory, no reservation,
    /// and no symbol. A rejected directory is [`SessionError::EmbeddedFile`]
    /// for the first file whose source has kind `InvalidInput` and no raw OS
    /// error:
    ///
    /// - on every platform, a directory that is not absolute
    ///   ([`Path::is_absolute`]) is rejected, with the message
    ///   `the embedded-files directory '<path>' must be an absolute path`;
    /// - on POSIX, a directory that contains a NUL byte is rejected with the
    ///   message `the embedded-files directory '<path>': file name contained
    ///   an unexpected NUL byte`;
    /// - on POSIX, a directory whose final component, once trailing `/` and
    ///   `/.` markers are removed, is `..` is rejected with the message
    ///   `path '<path>' has '..' as its final component`.
    ///
    /// An unsafe filename is [`SessionError::EmbeddedFilePath`] for its file.
    ///
    /// On POSIX, allocation then opens the files directory anchor, creating
    /// the target directory if needed, unless a session supplied an anchor.
    /// The directory is created and opened by its path without trailing `/`
    /// and `/.` markers, so a missing `<dir>/missing/.` is created as
    /// `<dir>/missing`; the error messages and the registered file paths
    /// keep the caller's spelling. An empty `files` touches nothing on disk.
    /// The target directory's final component must not be a symbolic link,
    /// and the process needs read permission on the directory unless it can
    /// bypass permission checks. A failure to create or open the directory
    /// is [`SessionError::EmbeddedFile`] for the first file, with a message
    /// that names the directory. Its source has the kind of the operating
    /// system error, which is the next error in the source chain. The
    /// directories that allocation created stay when the open fails.
    ///
    /// A failed reservation is [`SessionError::EmbeddedFile`]. A failure to
    /// give an unnamed reservation mode 0o600 is the same variant, whose
    /// source reads `could not set owner-only mode 0o600 on unnamed
    /// embedded-file reservation '<path>': <error>` and retains the original
    /// error's kind and source. A path the symbol table rejects is
    /// [`SessionError::Runtime`].
    pub fn allocate_file_paths(
        &mut self,
        files: &[EmbeddedFile],
        symtab: &mut SymbolTable,
    ) -> Result<(), SessionError> {
        self.allocate_file_paths_with(files, symtab, random_hex_filename)
    }

    /// On POSIX, give this materializer its files directory anchor unless it
    /// holds one already. `directory` is the target directory as
    /// [`validated_target_directory`] returns it.
    /// [`Self::allocate_file_paths`] runs it after it checks the target
    /// directory and every file name, and before it reserves any unnamed
    /// file. On other platforms it does nothing.
    ///
    /// The directory is created with `create_dir_all`, and then opened as the
    /// anchor with [`open_files_directory_anchor`], both by `directory`,
    /// which has no trailing `/` or `/.` marker. A failure is an
    /// `std::io::Error` of the original kind whose message names the
    /// directory as the caller spelled it and the step that failed, the
    /// create or the open, and whose source is the original error (see
    /// [`io_error_with_context`](crate::error::io_error_with_context)).
    ///
    /// When the open fails, the directories that `create_dir_all` created
    /// stay. `remove_session_directories_after_a_failed_anchor_open` in
    /// `session.rs` removes the directories `Session::with_config` created
    /// in the same case, because their names are random and that caller
    /// doesn't get a session to remove them through. A direct caller of
    /// [`EmbeddedFiles`] named this directory itself, so it can remove it,
    /// and `create_dir_all` does not report which of the missing directories
    /// it created, so this function cannot tell them from directories that
    /// already existed or that another process created while it ran
    /// (`direct_caller_allocation_reports_a_failed_anchor_open_and_leaves_the_directories_it_created`
    /// checks this).
    fn prepare_files_directory_anchor(
        &self,
        #[cfg_attr(not(unix), allow(unused))] directory: &Path,
    ) -> Result<(), std::io::Error> {
        #[cfg(unix)]
        if self.files_directory_anchor.get().is_none() {
            let spelled = &self.target_directory;
            fs::create_dir_all(directory).map_err(|e| {
                crate::error::io_error_with_context(
                    format!(
                        "could not create the embedded-files directory {}",
                        spelled.display()
                    ),
                    e,
                )
            })?;
            let anchor = open_files_directory_anchor(directory).map_err(|e| {
                crate::error::io_error_with_context(
                    format!(
                        "could not open the embedded-files directory {}",
                        spelled.display()
                    ),
                    e,
                )
            })?;
            self.files_directory_anchor.get_or_init(|| anchor);
        }
        Ok(())
    }

    /// The path of a named `file` beneath the target directory and its file
    /// name, or `None` for an unnamed file. A `filename` that is not a safe
    /// single path component ([`validate_resolved_filename`]), or whose path
    /// does not resolve inside the target directory ([`ensure_within`]), is
    /// [`SessionError::EmbeddedFilePath`].
    fn validated_named_file_path(
        &self,
        file: &EmbeddedFile,
    ) -> Result<Option<(PathBuf, std::ffi::OsString)>, SessionError> {
        let Some(ref fname) = file.filename else {
            return Ok(None);
        };
        // `filename` is a plain string per the 2023-09 schema (not
        // @fmtstring) — use it literally, no expression resolution.
        //
        // Defense-in-depth: the spec requires `filename` to be a plain
        // basename and the model layer rejects path separators in the raw
        // template. Re-check the value here before it is joined to the
        // target directory, in case model validation was bypassed.
        let unsafe_filename = |reason| SessionError::EmbeddedFilePath {
            name: file.name.clone(),
            filename: fname.clone(),
            reason,
        };
        validate_resolved_filename(fname).map_err(unsafe_filename)?;
        let joined = self.target_directory.join(fname);
        // Final guarantee: the path we are about to create must resolve to a
        // location inside the session files directory. This backs up the
        // per-component filename validation above.
        ensure_within(&self.target_directory, &joined).map_err(unsafe_filename)?;
        Ok(Some((joined, std::ffi::OsString::from(fname))))
    }

    /// [`Self::allocate_file_paths`] with the names of unnamed files supplied
    /// by `next_unnamed_name`, so tests can force a name collision. It is one
    /// of three closure parameters through which a unit test changes what
    /// the code under test sees; `test_support` lists all three and holds the
    /// other replacements.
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
        let Some(first_file) = files.first() else {
            return Ok(());
        };
        let first_file_error = |source| SessionError::EmbeddedFile {
            name: first_file.name.clone(),
            source,
        };
        // Check the target directory and every file name before anything
        // touches the disk, so that a rejected directory or name creates
        // nothing.
        let directory =
            validated_target_directory(&self.target_directory).map_err(first_file_error)?;
        let named_file_paths = files
            .iter()
            .map(|file| self.validated_named_file_path(file))
            .collect::<Result<Vec<_>, _>>()?;
        // Open the anchor before the first reservation, so the writes in
        // phase 2 resolve beneath the directory that exists now, even if code
        // that runs between the phases replaces the directory's pathname.
        self.prepare_files_directory_anchor(&directory)
            .map_err(first_file_error)?;
        for (file, named_file_path) in files.iter().zip(named_file_paths) {
            let symbol = symtab_key(self.scope, &file.name);
            let (filename, basename) = match named_file_path {
                Some(named_file_path) => named_file_path,
                None => {
                    let name = std::ffi::OsString::from(next_unnamed_name());
                    let path = self.target_directory.join(&name);
                    let reservation_error = |source| SessionError::EmbeddedFile {
                        name: file.name.clone(),
                        source,
                    };
                    let reservation = self
                        .open_in_files_directory(&name, &path, EmbeddedFileOpenMode::CreateNew)
                        .map_err(reservation_error)?;
                    #[cfg(unix)]
                    set_owner_only_mode(&reservation, 0o600).map_err(|source| {
                        reservation_error(crate::error::io_error_with_context(
                            format!(
                                "could not set owner-only mode 0o600 on unnamed embedded-file reservation '{}'",
                                path.display()
                            ),
                            source,
                        ))
                    })?;
                    drop(reservation);
                    (path, name)
                }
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
    /// A file with `data`, named or unnamed, is created, or truncated when it
    /// exists as a regular file, then set to mode 0o600, or 0o700 when it is
    /// runnable (POSIX). A file without `data` keeps any contents it has: a
    /// regular file that exists, such as an unnamed file's reservation from
    /// phase 1, keeps its contents and mode, and a missing one, such as a
    /// reservation the job removed, is created empty, with mode 0o666 less
    /// the `umask` on POSIX. With a user that is not the process user, every
    /// file, with or without `data`, then gets the user's group and mode
    /// 0o660, or 0o770 when it is runnable (POSIX); a file without `data`
    /// keeps its contents.
    ///
    /// On POSIX every operation resolves the file name beneath the files
    /// directory anchor, so a directory replaced after phase 1 cannot
    /// redirect it. If the anchored directory is removed, later operations
    /// fail closed with `ENOENT` even when its pathname is recreated. On
    /// Linux their error also names the intended file and anchored
    /// directory, explains why the pathname is not reopened, and keeps the
    /// original `ENOENT` as its source; on other POSIX platforms it has no
    /// such explanation. A symbolic link at the
    /// file name is rejected, a FIFO fails without blocking, and any other
    /// existing path that is not a regular file is rejected, each as
    /// [`SessionError::EmbeddedFile`]. A failure to write contents has source
    /// text `could not write contents to '<path>': <error>`. A later failure
    /// to set the owner-only mode has source text `could not set owner-only
    /// mode 0o600 on '<path>' after writing its contents: <error>` (or mode
    /// `0o700` for a runnable file). Both contextual errors preserve the
    /// original error's kind and source. A
    /// cross-user change to a file without `data` opens it again for the
    /// change, and a failure of that open, or a path there that is not a
    /// regular file, is [`SessionError::EmbeddedFile`] too, whose source's
    /// message reads `could not open '<path>' for the cross-user group and
    /// mode change: <error>`. Off Linux that open is read-only, so it needs
    /// read permission on the file unless the process can bypass permission
    /// checks. A failed group lookup, group change, or mode change of a
    /// cross-user file is [`SessionError::PathPermissions`] for the file's
    /// path. A file without `data` that another user owns, such as one the
    /// session user put at its name, cannot get the group from a process
    /// that is not privileged, and the reason then names the file's owner.
    /// A file with `data` that another user owns fails before that, at the
    /// open or at the owner-only mode change.
    /// On Linux the cross-user mode change goes through `/proc/self/fd`, so
    /// it fails that way when the proc filesystem is not mounted. A `data`
    /// value that cannot be resolved, or that resolves past
    /// [`SessionLimits::max_resolved_data_len`](crate::SessionLimits::max_resolved_data_len),
    /// is [`SessionError::FormatString`].
    pub fn write_file_contents(
        &self,
        symtab: &SymbolTable,
        library: Option<&FunctionLibrary>,
    ) -> Result<(), SessionError> {
        // The user whose group the files get, when it is not the process
        // user. In a same-user session, phase 2 doesn't change the group: a
        // file with `data` still gets its owner-only mode, 0o600 or 0o700,
        // and a file without `data` keeps its mode.
        #[cfg(unix)]
        let cross_user = self.user.as_deref().filter(|user| !user.is_process_user());
        for record in &self.records {
            let runnable = record.file.runnable.unwrap_or(false);
            let embedded_file_error = |source| SessionError::EmbeddedFile {
                name: record.file.name.clone(),
                source,
            };
            // The descriptor the contents were written through, for a file
            // with `data`.
            let written_file = if let Some(ref data_fs) = record.file.data {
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
                let file = self
                    .open_in_files_directory(
                        &record.basename,
                        &record.filename,
                        EmbeddedFileOpenMode::CreateOrTruncate,
                    )
                    .map_err(embedded_file_error)?;
                let file = materialize_embedded_file(file, &resolved, runnable, eol)
                    .map_err(|error| embedded_file_error(error.with_path(&record.filename)))?;
                Some(file)
            } else {
                self.ensure_file_without_data_exists(record)
                    .map_err(embedded_file_error)?;
                None
            };
            // The cross-user group and mode change go through a descriptor
            // for the file. For a file with `data` it is the one the contents
            // were written through, so the change reaches the written inode
            // even if the file's name was replaced since. For a file without
            // `data` it is one opened for the change beneath the anchor.
            // Either way a replaced embedded-files directory cannot redirect
            // the change.
            #[cfg(unix)]
            if let Some(user) = cross_user {
                #[cfg(test)]
                test_support::run_before_cross_user_change_for_test(&record.filename);
                let file = match written_file {
                    Some(file) => file,
                    None => self
                        .open_file_without_data_for_permission_change(record)
                        .map_err(embedded_file_error)?,
                };
                chown_group_then_widen_by_descriptor(
                    &file,
                    &record.filename,
                    user,
                    cross_user_file_mode(runnable),
                )?;
            }
            #[cfg(not(unix))]
            drop(written_file);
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

    /// The removed-anchor explanation follows what the platform reports
    /// about the anchored directory: no links left is a removal, and it is
    /// explained; links left mean the failure is about the file; a failed
    /// inspection is reported; and an unchecked link count (`None`) gets no
    /// explanation. This test runs on every platform, Windows included,
    /// although only POSIX has an anchor.
    #[test]
    fn removed_anchor_reason_from_link_check_explains_only_a_reported_removal() {
        let directory = Path::new("/session/embedded_files");

        assert_eq!(
            removed_anchor_reason_from_link_check(directory, Some(Ok(true))).as_deref(),
            Some(
                "the anchored embedded-files directory '/session/embedded_files' was removed; refusing to reopen that pathname because it may have been replaced"
            )
        );
        assert_eq!(
            removed_anchor_reason_from_link_check(directory, Some(Ok(false))),
            None
        );
        assert_eq!(removed_anchor_reason_from_link_check(directory, None), None);
        assert_eq!(
            removed_anchor_reason_from_link_check(
                directory,
                Some(Err(std::io::Error::other("bad file descriptor")))
            )
            .as_deref(),
            Some(
                "the anchored embedded-files directory '/session/embedded_files' could not be inspected after the failure (error: bad file descriptor)"
            )
        );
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
    fn ensure_within_rejects_a_relative_path_beside_a_rooted_one() {
        // Either path being relative is enough for the rooted-paths error: a
        // relative candidate beneath a rooted base, and a rooted candidate
        // beneath a relative base, are both refused with it rather than
        // compared.
        for (base, candidate) in [("/session/files", "files/x"), ("files", "/session/files/x")] {
            assert_eq!(
                ensure_within(Path::new(base), Path::new(candidate)),
                Err("path containment can only be checked for rooted paths".to_string()),
                "{base:?} {candidate:?}"
            );
        }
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
    use std::fs::OpenOptions;

    fn embedded_file_with_filename(name: &str, filename: &str, data: Option<&str>) -> EmbeddedFile {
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

    #[test]
    fn group_zero_capability_rule_checks_each_source() {
        let user = nix::unistd::Uid::from_raw(1000);
        let group = nix::unistd::Gid::from_raw(1000);
        assert!(!ids_may_set_group_zero(user, group, &[1001, 1002]));
        assert!(ids_may_set_group_zero(
            nix::unistd::Uid::from_raw(0),
            group,
            &[]
        ));
        assert!(ids_may_set_group_zero(
            user,
            nix::unistd::Gid::from_raw(0),
            &[]
        ));
        assert!(ids_may_set_group_zero(user, group, &[1001, 0, 1002]));
    }

    /// The process-level query agrees with an actual group change on an owned
    /// file. `EPERM` means the process cannot set group 0; any other error is
    /// unexpected for this probe.
    #[test]
    fn process_group_zero_capability_matches_the_kernel() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let can_set =
            match nix::unistd::fchown(file.as_file(), None, Some(nix::unistd::Gid::from_raw(0))) {
                Ok(()) => true,
                Err(nix::errno::Errno::EPERM) => false,
                Err(error) => panic!("unexpected group-zero probe error: {error}"),
            };
        assert_eq!(process_may_set_group_zero(), can_set);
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

    /// The names in `directory`, sorted.
    fn sorted_file_names(directory: &Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    }

    /// The no-follow target strips trailing separators and trailing `.`
    /// components, so a directory named with a trailing `/` or `/.` opens as
    /// its final component, which `O_NOFOLLOW` protects. The interior of the
    /// path is kept byte for byte. A path of only markers becomes `/` when it
    /// is absolute and `.` when it is relative. A name that contains dots but
    /// is not exactly `..`, such as `foo..`, `..foo`, `a..b`, or `...`, is a
    /// name. The result is compared as bytes: `PathBuf` equality compares
    /// components, which ignore a trailing `/` and a trailing `.` component.
    #[test]
    fn path_without_trailing_directory_markers_strips_trailing_markers() {
        for (input, expected) in [
            ("x", "x"),
            ("x/", "x"),
            ("x/.", "x"),
            ("x//", "x"),
            ("x/./", "x"),
            ("x/./.", "x"),
            ("x/.hidden", "x/.hidden"),
            ("foo.", "foo."),
            ("foo..", "foo.."),
            ("..foo", "..foo"),
            ("a..b", "a..b"),
            ("...", "..."),
            ("/a/foo..", "/a/foo.."),
            ("/a/..foo/", "/a/..foo"),
            ("/a/b/a..b/.", "/a/b/a..b"),
            ("a/./b/", "a/./b"),
            ("a//b/.", "a//b"),
            ("/", "/"),
            ("/.", "/"),
            ("//", "/"),
            ("/x/", "/x"),
            (".", "."),
            ("./", "."),
            ("./.", "."),
        ] {
            assert_eq!(
                path_without_trailing_directory_markers(Path::new(input))
                    .unwrap()
                    .as_os_str(),
                std::ffi::OsStr::new(expected),
                "{input:?}"
            );
        }
    }

    /// The empty path names nothing, and a final `..`, once the trailing
    /// markers are stripped, names the parent of a component that can be a
    /// symbolic link, so both are rejected with `InvalidInput` and a message
    /// that says which.
    #[test]
    fn path_without_trailing_directory_markers_rejects_the_empty_path_and_a_final_parent_component()
    {
        let error = path_without_trailing_directory_markers(Path::new("")).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(error.raw_os_error(), None);
        assert_eq!(error.to_string(), "the path is empty");
        for input in [
            "..", "../", "../.", "x/..", "x/../", "a/b/..", "/..", "/a/..", "/a/b/..", "/a/b/../",
        ] {
            let error = path_without_trailing_directory_markers(Path::new(input)).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{input:?}");
            assert_eq!(error.raw_os_error(), None, "{input:?}");
            assert_eq!(
                error.to_string(),
                format!("path '{input}' has '..' as its final component"),
                "{input:?}"
            );
        }
    }

    /// A NUL byte anywhere in a path is rejected with the standard library's
    /// own error for it, with no raw OS error; a path without one passes.
    #[test]
    fn ensure_path_has_no_nul_byte_rejects_a_nul_byte_anywhere() {
        use std::os::unix::ffi::OsStrExt;

        for bytes in [&b"\0"[..], b"/a\0b", b"/a/b\0", b"\0/a", b"a\0/b/"] {
            let path = Path::new(std::ffi::OsStr::from_bytes(bytes));
            let error = ensure_path_has_no_nul_byte(path).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{bytes:?}");
            assert_eq!(error.raw_os_error(), None, "{bytes:?}");
            assert_eq!(
                error.to_string(),
                "file name contained an unexpected NUL byte",
                "{bytes:?}"
            );
        }
        ensure_path_has_no_nul_byte(Path::new("/a/b/c.txt")).unwrap();
        ensure_path_has_no_nul_byte(Path::new("")).unwrap();
        // The standard library rejects the same path with the same error.
        let std_error = fs::metadata(Path::new(std::ffi::OsStr::from_bytes(b"/a\0b"))).unwrap_err();
        assert_eq!(std_error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(std_error.raw_os_error(), None);
        assert_eq!(std_error.to_string(), NUL_BYTE_IN_PATH_MESSAGE);
    }

    /// Each permission-helper reason names the step that failed: the check
    /// of the path itself, the open, the inspection of the opened
    /// descriptor, or the file type found.
    #[test]
    fn permission_path_error_reason_names_the_step() {
        assert_eq!(
            permission_path_error_reason(&PermissionPathError::InvalidPath(
                ensure_path_has_no_nul_byte(Path::new(std::ffi::OsStr::new("a\0b"))).unwrap_err()
            )),
            "Invalid path (error: file name contained an unexpected NUL byte)"
        );
        assert_eq!(
            permission_path_error_reason(&PermissionPathError::Open(
                std::io::Error::from_raw_os_error(nix::libc::ELOOP)
            )),
            format!(
                "Could not open path without following symbolic links (error: {})",
                std::io::Error::from_raw_os_error(nix::libc::ELOOP)
            )
        );
        assert_eq!(
            permission_path_error_reason(&PermissionPathError::Inspect(
                std::io::Error::from_raw_os_error(nix::libc::EIO)
            )),
            format!(
                "Could not inspect the opened path (error: {})",
                std::io::Error::from_raw_os_error(nix::libc::EIO)
            )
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

    /// The anchor open itself, which `Session::with_config` calls without
    /// the allocation-time check of the target directory, rejects a path
    /// whose final component is `..` and a path with a NUL byte, with
    /// `InvalidInput` and no raw OS error, before it opens anything.
    #[test]
    fn open_files_directory_anchor_rejects_a_final_parent_component_and_a_nul_byte() {
        use std::os::unix::ffi::OsStrExt;

        let tmp = tempfile::TempDir::new().unwrap();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        let parent = PathBuf::from(format!("{}/sub/..", tmp.path().display()));
        let mut bytes = tmp.path().as_os_str().as_bytes().to_vec();
        bytes.extend_from_slice(b"/sub\0");
        let with_nul = PathBuf::from(std::ffi::OsStr::from_bytes(&bytes));

        for (path, message) in [
            (
                &parent,
                format!(
                    "path '{}' has '..' as its final component",
                    parent.display()
                ),
            ),
            (
                &with_nul,
                String::from("file name contained an unexpected NUL byte"),
            ),
        ] {
            let error = open_files_directory_anchor(path).unwrap_err();

            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{path:?}");
            assert_eq!(error.raw_os_error(), None, "{path:?}");
            assert_eq!(error.to_string(), message, "{path:?}");
        }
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
    fn anchored_embedded_files_keep_writing_to_the_original_directory_after_path_replacement() {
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
            &[embedded_file_with_filename(
                "script",
                "script.sh",
                Some("safe"),
            )],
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

    /// A `NotFound` error beneath a still-linked anchor keeps its original
    /// message and source shape instead of receiving the removed-directory
    /// explanation.
    #[test]
    fn live_files_directory_anchor_does_not_relabel_not_found() {
        let tmp = tempfile::TempDir::new().unwrap();
        let embedded = tmp.path().join("embedded_files");
        fs::create_dir(&embedded).unwrap();
        let anchor = open_files_directory_anchor(&embedded).unwrap();
        let files = EmbeddedFiles::new(EmbeddedFilesScope::Step, embedded.clone(), "test-session")
            .with_files_directory_anchor(Some(anchor));
        let source = std::io::Error::from_raw_os_error(nix::libc::ENOENT);

        let error = files.contextualize_removed_anchor_error(
            "open embedded file",
            &embedded.join("script.sh"),
            source,
        );

        assert_eq!(error.raw_os_error(), Some(nix::libc::ENOENT));
        assert_eq!(
            error.to_string(),
            std::io::Error::from_raw_os_error(nix::libc::ENOENT).to_string()
        );
        assert!(std::error::Error::source(&error).is_none());
    }

    /// Linux reports that an anchored directory has links while it exists
    /// and none after it is removed, which is the report
    /// `removed_anchor_reason` explains a removal by.
    #[cfg(target_os = "linux")]
    #[test]
    fn anchored_directory_has_no_links_only_after_its_removal_on_linux() {
        let tmp = tempfile::TempDir::new().unwrap();
        let embedded = tmp.path().join("embedded_files");
        fs::create_dir(&embedded).unwrap();
        let anchor = open_files_directory_anchor(&embedded).unwrap();

        assert!(matches!(
            anchored_directory_has_no_links(&anchor),
            Some(Ok(false))
        ));
        fs::remove_dir(&embedded).unwrap();
        assert!(matches!(
            anchored_directory_has_no_links(&anchor),
            Some(Ok(true))
        ));
    }

    /// Off Linux the runtime does not check the link count, so the anchor's
    /// directory is never reported as removed, before or after its removal,
    /// and `removed_anchor_reason` adds no explanation.
    #[cfg(all(unix, not(target_os = "linux")))]
    #[test]
    fn anchored_directory_removal_is_not_reported_off_linux() {
        let tmp = tempfile::TempDir::new().unwrap();
        let embedded = tmp.path().join("embedded_files");
        fs::create_dir(&embedded).unwrap();
        let anchor = open_files_directory_anchor(&embedded).unwrap();

        assert!(anchored_directory_has_no_links(&anchor).is_none());
        fs::remove_dir(&embedded).unwrap();
        assert!(anchored_directory_has_no_links(&anchor).is_none());
    }

    /// Removing the anchored directory makes later file creation impossible.
    /// Recreating the pathname does not make the materializer follow the new
    /// directory: both cases fail closed with the original `ENOENT`. On
    /// Linux the error also names the intended file and removed directory
    /// and explains why the pathname is not reopened; on other POSIX
    /// platforms the runtime does not check for the removal, so there the
    /// error is the `ENOENT` alone.
    #[test]
    fn removed_files_directory_anchor_fails_closed_even_after_the_path_is_recreated() {
        for recreate_path in [false, true] {
            let tmp = tempfile::TempDir::new().unwrap();
            let embedded = tmp.path().join("embedded_files");
            fs::create_dir(&embedded).unwrap();
            let anchor = open_files_directory_anchor(&embedded).unwrap();
            let mut files =
                EmbeddedFiles::new(EmbeddedFilesScope::Step, embedded.clone(), "test-session")
                    .with_files_directory_anchor(Some(anchor));
            let mut symtab = SymbolTable::new();
            files
                .allocate_file_paths(
                    &[embedded_file_with_filename(
                        "script",
                        "script.sh",
                        Some("safe"),
                    )],
                    &mut symtab,
                )
                .unwrap();
            fs::remove_dir(&embedded).unwrap();
            if recreate_path {
                fs::create_dir(&embedded).unwrap();
            }

            let error = files.write_file_contents(&symtab, None).unwrap_err();

            let path = embedded.join("script.sh");
            let enoent = std::io::Error::from_raw_os_error(nix::libc::ENOENT);
            let expected = if cfg!(target_os = "linux") {
                format!(
                    "Failed to write embedded file 'script': could not open embedded file '{}': the anchored embedded-files directory '{}' was removed; refusing to reopen that pathname because it may have been replaced: {enoent}",
                    path.display(),
                    embedded.display()
                )
            } else {
                format!("Failed to write embedded file 'script': {enoent}")
            };
            assert_eq!(error.to_string(), expected, "recreate_path={recreate_path}");
            match &error {
                SessionError::EmbeddedFile { source, .. } => {
                    assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
                    // The explained error on Linux keeps the original ENOENT
                    // as its source. Elsewhere the source is that ENOENT.
                    let original = if cfg!(target_os = "linux") {
                        std::error::Error::source(source)
                            .and_then(|source| source.downcast_ref::<std::io::Error>())
                            .expect("the source chain reaches the original ENOENT")
                    } else {
                        source
                    };
                    assert_eq!(original.raw_os_error(), Some(nix::libc::ENOENT));
                }
                other => panic!("unexpected error: {other:?}"),
            }
            if recreate_path {
                assert_eq!(fs::read_dir(&embedded).unwrap().count(), 0);
            }
        }
    }

    /// A file without `data` whose directory was removed after allocation
    /// fails its existence check closed with `ENOENT`, whether or not the
    /// pathname is recreated, and nothing is created in a recreated
    /// directory. On Linux the error also carries the removed-anchor
    /// explanation; on other POSIX platforms the runtime does not check for
    /// the removal, so there the source is the `ENOENT` itself.
    #[test]
    fn removed_files_directory_anchor_fails_the_existence_check_of_a_file_without_data_closed() {
        for recreate_path in [false, true] {
            let tmp = tempfile::TempDir::new().unwrap();
            let embedded = tmp.path().join("embedded_files");
            fs::create_dir(&embedded).unwrap();
            let anchor = open_files_directory_anchor(&embedded).unwrap();
            let mut files =
                EmbeddedFiles::new(EmbeddedFilesScope::Step, embedded.clone(), "test-session")
                    .with_files_directory_anchor(Some(anchor));
            let mut symtab = SymbolTable::new();
            files
                .allocate_file_paths(
                    &[embedded_file_with_filename("empty", "empty.txt", None)],
                    &mut symtab,
                )
                .unwrap();
            fs::remove_dir(&embedded).unwrap();
            if recreate_path {
                fs::create_dir(&embedded).unwrap();
            }

            let error = files.write_file_contents(&symtab, None).unwrap_err();

            let path = embedded.join("empty.txt");
            let enoent = std::io::Error::from_raw_os_error(nix::libc::ENOENT);
            let expected = if cfg!(target_os = "linux") {
                format!(
                    "Failed to write embedded file 'empty': could not create or inspect embedded file '{}': the anchored embedded-files directory '{}' was removed; refusing to reopen that pathname because it may have been replaced: {enoent}",
                    path.display(),
                    embedded.display()
                )
            } else {
                format!("Failed to write embedded file 'empty': {enoent}")
            };
            assert_eq!(error.to_string(), expected, "recreate_path={recreate_path}");
            match &error {
                SessionError::EmbeddedFile { source, .. } => {
                    assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
                    // On Linux the explained error keeps the original ENOENT
                    // as its source. Elsewhere the source is that ENOENT.
                    let original = if cfg!(target_os = "linux") {
                        std::error::Error::source(source)
                            .and_then(|source| source.downcast_ref::<std::io::Error>())
                            .expect("the source chain reaches the original ENOENT")
                    } else {
                        source
                    };
                    assert_eq!(original.raw_os_error(), Some(nix::libc::ENOENT));
                }
                other => panic!("unexpected error: {other:?}"),
            }
            if recreate_path {
                assert_eq!(fs::read_dir(&embedded).unwrap().count(), 0);
            }
        }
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

        assert_eq!(sorted_file_names(&held), ["reserved"]);
        assert!(sorted_file_names(&victim).is_empty());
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
        ef.allocate_file_paths(
            &[embedded_file_with_filename("empty", "empty.txt", None)],
            &mut symtab,
        )
        .unwrap();

        ef.write_file_contents(&symtab, None).unwrap();

        assert_eq!(sorted_file_names(&held), ["empty.txt"]);
        assert_eq!(fs::read(held.join("empty.txt")).unwrap(), b"");
        assert!(sorted_file_names(&victim).is_empty());
    }

    #[test]
    fn ensure_file_exists_at_creates_an_absent_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let directory = open_directory_no_follow(tmp.path()).unwrap();

        ensure_file_exists_at(&directory, std::ffi::OsStr::new("new.txt")).unwrap();

        assert_eq!(fs::read(tmp.path().join("new.txt")).unwrap(), b"");
    }

    #[test]
    fn ensure_file_exists_at_rejects_a_symbolic_link_created_before_the_exclusive_create() {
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
    fn open_path_for_permission_change_rejects_a_replacement_symbolic_link() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::TempDir::new().unwrap();
        let original_path = tmp.path().join("original.txt");
        let held_path = tmp.path().join("held.txt");
        let target_path = tmp.path().join("target.txt");
        fs::write(&original_path, "original").unwrap();
        fs::write(&target_path, "target").unwrap();

        let error = open_path_for_permission_change_with(&original_path, || {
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
    fn open_path_for_permission_change_rejects_a_replacement_fifo() {
        use nix::sys::stat::Mode;
        use nix::unistd::mkfifo;

        let tmp = tempfile::TempDir::new().unwrap();
        let original_path = tmp.path().join("original.txt");
        let held_path = tmp.path().join("held.txt");
        fs::write(&original_path, "original").unwrap();

        let error = open_path_for_permission_change_with(&original_path, || {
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
    fn open_path_for_permission_change_rejects_a_fifo_and_a_device() {
        use nix::sys::stat::Mode;
        use nix::unistd::mkfifo;

        let tmp = tempfile::TempDir::new().unwrap();
        let fifo = tmp.path().join("fifo");
        mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();

        for path in [fifo.as_path(), Path::new("/dev/null")] {
            let error = open_path_for_permission_change(path).unwrap_err();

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
        let opened = open_path_for_permission_change(&original_path).unwrap();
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
        let opened = open_path_for_permission_change(&path).unwrap();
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
            format!(
                "Could not change the mode through the descriptor alias /proc/self/fd/7 (error: {}). This mode change needs the proc filesystem to be mounted.",
                std::io::Error::from_raw_os_error(nix::libc::ENOENT)
            )
        );

        let denied = descriptor_alias_mode_change_reason(
            alias,
            &std::io::Error::from_raw_os_error(nix::libc::EPERM),
        );
        assert_eq!(
            denied,
            format!(
                "Could not change the mode through the descriptor alias /proc/self/fd/7 (error: {})",
                std::io::Error::from_raw_os_error(nix::libc::EPERM)
            )
        );
    }

    /// At the call site, a mode change through the alias that fails for a
    /// reason other than a missing alias keeps the OS error and adds no
    /// proc hint. The stand-in for `/proc/self/fd` holds the descriptor's
    /// number as a symbolic link into a directory the process cannot search,
    /// so the change fails with `EACCES`, and the mode is not widened. Root
    /// bypasses permission checks, so the test skips itself as root.
    #[cfg(target_os = "linux")]
    #[test]
    fn chown_group_then_widen_by_descriptor_adds_no_proc_hint_for_an_alias_it_cannot_reach() {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::PermissionsExt;

        if nix::unistd::geteuid().is_root() {
            eprintln!("skipping: root bypasses permission checks, so the alias cannot be made unreachable");
            return;
        }
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("embedded.txt");
        fs::write(&path, "data").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let opened = open_path_for_permission_change(&path).unwrap();
        let locked = tmp.path().join("locked");
        fs::create_dir(&locked).unwrap();
        let stand_in = tmp.path().join("fd");
        fs::create_dir(&stand_in).unwrap();
        std::os::unix::fs::symlink(
            locked.join("target"),
            stand_in.join(opened.as_raw_fd().to_string()),
        )
        .unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
            .unwrap()
            .expect("the process group must have a name");
        let user = crate::session_user::FakeSessionUser::with_group(&group.name);

        let result = test_support::with_proc_fd_directory_for_test(&stand_in, || {
            chown_group_then_widen_by_descriptor(&opened, &path, &user, 0o660)
        });
        // Restore search permission so the temporary directory's cleanup can
        // remove `locked`.
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();

        let error = result.unwrap_err();
        assert!(matches!(error, SessionError::PathPermissions { .. }));
        assert_eq!(
            error.to_string(),
            format!(
                "Failed to set permissions on '{}': Could not change the mode through the descriptor alias {}/{} (error: {})",
                path.display(),
                stand_in.display(),
                opened.as_raw_fd(),
                std::io::Error::from_raw_os_error(nix::libc::EACCES)
            )
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// A failed `fstat` of the descriptor the permission helper opened is
    /// reported as the inspection step, not as the open, and neither the
    /// group nor the mode changes. No real descriptor can be made to fail
    /// `fstat` on demand, so `test_support` injects the failure.
    #[test]
    fn chown_for_user_reports_a_failed_inspection_of_the_opened_path() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("embedded.txt");
        fs::write(&path, "data").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let gid_before = fs::metadata(&path).unwrap().gid();
        let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
            .unwrap()
            .expect("the process group must have a name");
        let user = crate::session_user::FakeSessionUser::with_group(&group.name);

        let error = test_support::with_permission_inspect_error_for_test(nix::libc::EIO, || {
            chown_for_user(&path, &user, false)
        })
        .unwrap_err();

        assert!(matches!(error, SessionError::PathPermissions { .. }));
        assert_eq!(
            error.to_string(),
            format!(
                "Failed to set permissions on '{}': Could not inspect the opened path (error: {})",
                path.display(),
                std::io::Error::from_raw_os_error(nix::libc::EIO)
            )
        );
        let metadata = fs::metadata(&path).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        assert_eq!(metadata.gid(), gid_before);
        // The injection ends with the call, so the same change then succeeds.
        chown_for_user(&path, &user, false).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o660
        );
    }

    /// A relative path of only `.` components names the current directory,
    /// which the permission helper opens: `.`, `./`, and `./.` all open the
    /// directory the process is in.
    #[test]
    fn open_path_for_permission_change_opens_the_current_directory_for_a_dot_path() {
        use std::os::unix::fs::MetadataExt;

        let current = fs::metadata(".").unwrap();
        for spelled in [".", "./", "./."] {
            let opened = open_path_for_permission_change(Path::new(spelled)).unwrap();

            let metadata = opened.metadata().unwrap();
            assert!(metadata.is_dir(), "{spelled:?}");
            assert_eq!(
                (metadata.dev(), metadata.ino()),
                (current.dev(), current.ino()),
                "{spelled:?}"
            );
        }
    }

    /// The descriptor for a group and mode change is closed on `exec`,
    /// whether it is opened by path or beneath a directory descriptor.
    #[test]
    fn open_metadata_descriptor_at_sets_close_on_exec() {
        let tmp = tempfile::TempDir::new().unwrap();
        fs::write(tmp.path().join("file.txt"), "data").unwrap();
        let directory = open_directory_no_follow(tmp.path()).unwrap();

        let beneath_the_directory =
            open_metadata_descriptor_at(&directory, Path::new("file.txt")).unwrap();
        let by_path =
            open_metadata_descriptor_at(nix::fcntl::AT_FDCWD, &tmp.path().join("file.txt"))
                .unwrap();

        assert!(close_on_exec(&beneath_the_directory));
        assert!(close_on_exec(&by_path));
    }

    /// The descriptor for the cross-user change of a file without `data` is
    /// opened beneath the anchor without following a symbolic link, and only
    /// a regular file is accepted. A symbolic link (`ELOOP`), a FIFO, and a
    /// directory planted at the file name, as by a replacement after the
    /// existence check, are refused. Each refusal keeps the original error's
    /// kind and has it as its source, and its message names the file and the
    /// step.
    #[test]
    fn open_file_without_data_for_permission_change_accepts_only_a_regular_file() {
        use nix::sys::stat::Mode;

        let tmp = tempfile::TempDir::new().unwrap();
        let target = tmp.path().join("target.txt");
        fs::write(&target, "target").unwrap();
        let files = tmp.path().join("files");
        let path = files.join("empty.txt");
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, files.clone(), "test-session");
        let mut symtab = SymbolTable::new();
        ef.allocate_file_paths(
            &[embedded_file_with_filename("empty", "empty.txt", None)],
            &mut symtab,
        )
        .unwrap();
        let record = &ef.records[0];
        let refusal = |reason: &dyn std::fmt::Display| {
            format!(
                "could not open '{}' for the cross-user group and mode change: {reason}",
                path.display()
            )
        };

        fs::write(&path, "keep").unwrap();
        ef.open_file_without_data_for_permission_change(record)
            .unwrap();
        fs::remove_file(&path).unwrap();

        std::os::unix::fs::symlink(&target, &path).unwrap();
        let error = ef
            .open_file_without_data_for_permission_change(record)
            .unwrap_err();
        let eloop = std::io::Error::from_raw_os_error(nix::libc::ELOOP);
        assert_eq!(error.to_string(), refusal(&eloop));
        assert_eq!(error.kind(), eloop.kind());
        let original = std::error::Error::source(&error)
            .and_then(|source| source.downcast_ref::<std::io::Error>())
            .expect("the source is the original error");
        assert_eq!(original.raw_os_error(), Some(nix::libc::ELOOP));
        fs::remove_file(&path).unwrap();

        nix::unistd::mkfifo(&path, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        let error = ef
            .open_file_without_data_for_permission_change(record)
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(
            error.to_string(),
            refusal(&"embedded-file path is not a regular file")
        );
        fs::remove_file(&path).unwrap();

        fs::create_dir(&path).unwrap();
        let error = ef
            .open_file_without_data_for_permission_change(record)
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(
            error.to_string(),
            refusal(&"embedded-file path is not a regular file")
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "target");
    }

    /// Every record is made after allocation gives the materializer its
    /// anchor, so a file operation without one is a defect. It fails with an
    /// error that names the directory instead of opening the file by its
    /// path. The test makes such a record directly, without allocation.
    #[test]
    fn a_file_operation_without_an_anchor_fails_instead_of_resolving_the_path() {
        let tmp = tempfile::TempDir::new().unwrap();
        let files = tmp.path().join("files");
        fs::create_dir(&files).unwrap();
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, files.clone(), "test-session");
        ef.records.push(FileRecord {
            symbol: "Task.File.script".to_string(),
            filename: files.join("script.sh"),
            basename: std::ffi::OsString::from("script.sh"),
            file: embedded_file_with_filename("script", "script.sh", Some("safe")),
        });

        let error = ef
            .write_file_contents(&SymbolTable::new(), None)
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            format!(
                "Failed to write embedded file 'script': the embedded-files directory {} has no open anchor",
                files.display()
            )
        );
        match &error {
            SessionError::EmbeddedFile { source, .. } => {
                assert_eq!(source.kind(), std::io::ErrorKind::Other);
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(sorted_file_names(&files).is_empty());
    }

    /// The cross-user group and mode change of a file with `data` goes
    /// through the descriptor its contents were written through. Between
    /// the write and the change, the test moves the written file aside in
    /// the files directory, puts a 0o600 file at its name, and replaces the
    /// files directory with a symbolic link to another directory that holds
    /// a 0o600 file of the same name, as the session user could. The written
    /// file gets the session group and mode 0o660, and neither other file
    /// changes.
    #[test]
    fn cross_user_change_of_a_file_with_data_uses_the_descriptor_it_was_written_through() {
        use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

        let tmp = tempfile::TempDir::new().unwrap();
        let files = tmp.path().join("files");
        let held = tmp.path().join("files.held");
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let plant = |path: &Path| {
            fs::write(path, "planted").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        };
        plant(&elsewhere.join("script.sh"));
        let planted_gid = fs::metadata(elsewhere.join("script.sh")).unwrap().gid();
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
            &[embedded_file_with_filename(
                "script",
                "script.sh",
                Some("written"),
            )],
            &mut symtab,
        )
        .unwrap();
        let replace = {
            let (files, held, elsewhere) = (files.clone(), held.clone(), elsewhere.clone());
            move |path: &Path| {
                assert_eq!(path, files.join("script.sh"));
                fs::rename(path, files.join("script.sh.written")).unwrap();
                plant(path);
                fs::rename(&files, &held).unwrap();
                symlink(&elsewhere, &files).unwrap();
            }
        };

        test_support::with_before_cross_user_change_for_test(replace, || {
            ef.write_file_contents(&symtab, None)
        })
        .unwrap();

        let state = |path: &Path| {
            let metadata = fs::metadata(path).unwrap();
            (
                fs::read_to_string(path).unwrap(),
                metadata.permissions().mode() & 0o777,
                metadata.gid(),
            )
        };
        assert_eq!(
            state(&held.join("script.sh.written")),
            ("written".to_string(), 0o660, group.gid.as_raw())
        );
        assert_eq!(
            state(&held.join("script.sh")),
            ("planted".to_string(), 0o600, planted_gid)
        );
        assert_eq!(
            state(&elsewhere.join("script.sh")),
            ("planted".to_string(), 0o600, planted_gid)
        );
    }

    /// When the file of a record without `data` cannot be opened again for
    /// its cross-user group and mode change, the failure is
    /// `SessionError::EmbeddedFile` for the file, and its source names the
    /// file and the step, keeps the original error's kind, and has the
    /// original error as its own source. The test replaces the file with a
    /// symbolic link between its existence check and that open, as the
    /// session user could, and the link's target keeps its contents and
    /// mode.
    #[test]
    fn cross_user_change_reports_a_file_without_data_it_cannot_open_again_as_an_embedded_file_error(
    ) {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let tmp = tempfile::TempDir::new().unwrap();
        let target = tmp.path().join("target.txt");
        fs::write(&target, "target").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let files = tmp.path().join("files");
        let path = files.join("empty.txt");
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
            &[embedded_file_with_filename("empty", "empty.txt", None)],
            &mut symtab,
        )
        .unwrap();
        let replace = {
            let target = target.clone();
            move |path: &Path| {
                fs::remove_file(path).unwrap();
                symlink(&target, path).unwrap();
            }
        };

        let error = test_support::with_before_cross_user_change_for_test(replace, || {
            ef.write_file_contents(&symtab, None)
        })
        .unwrap_err();

        let eloop = std::io::Error::from_raw_os_error(nix::libc::ELOOP);
        assert_eq!(
            error.to_string(),
            format!(
                "Failed to write embedded file 'empty': could not open '{}' for the cross-user group and mode change: {eloop}",
                path.display()
            )
        );
        match &error {
            SessionError::EmbeddedFile { name, source } => {
                assert_eq!(name, "empty");
                assert_eq!(source.kind(), eloop.kind());
                let original = std::error::Error::source(source)
                    .and_then(|source| source.downcast_ref::<std::io::Error>())
                    .expect("the source chain reaches the original error");
                assert_eq!(original.raw_os_error(), Some(nix::libc::ELOOP));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(fs::read_to_string(&target).unwrap(), "target");
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// Removing the files directory after the no-data existence check but
    /// before its cross-user reopen fails the reopen closed with `ENOENT`,
    /// and recreating the pathname is not followed. On Linux the error also
    /// carries the same removed-anchor policy context as every other
    /// anchored operation. On other POSIX platforms the runtime does not
    /// check for the removal, so there the error says only which open failed.
    #[test]
    fn cross_user_reopen_after_anchor_removal_fails_closed() {
        for recreate_path in [false, true] {
            let tmp = tempfile::TempDir::new().unwrap();
            let files = tmp.path().join("files");
            let path = files.join("empty.txt");
            let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
                .unwrap()
                .expect("the process group must have a name");
            let user: Arc<dyn SessionUser> = Arc::new(
                crate::session_user::FakeSessionUser::with_group(&group.name),
            );
            let mut ef =
                EmbeddedFiles::new(EmbeddedFilesScope::Step, files.clone(), "test-session")
                    .with_user(Some(user));
            let mut symtab = SymbolTable::new();
            ef.allocate_file_paths(
                &[embedded_file_with_filename("empty", "empty.txt", None)],
                &mut symtab,
            )
            .unwrap();
            let remove_directory = {
                let files = files.clone();
                let path = path.clone();
                move |actual_path: &Path| {
                    assert_eq!(actual_path, path);
                    fs::remove_file(actual_path).unwrap();
                    fs::remove_dir(&files).unwrap();
                    if recreate_path {
                        fs::create_dir(&files).unwrap();
                    }
                }
            };

            let error =
                test_support::with_before_cross_user_change_for_test(remove_directory, || {
                    ef.write_file_contents(&symtab, None)
                })
                .unwrap_err();

            let enoent = std::io::Error::from_raw_os_error(nix::libc::ENOENT);
            let expected = if cfg!(target_os = "linux") {
                format!(
                    "Failed to write embedded file 'empty': could not open '{}' for the cross-user group and mode change: the anchored embedded-files directory '{}' was removed; refusing to reopen that pathname because it may have been replaced: {enoent}",
                    path.display(),
                    files.display()
                )
            } else {
                format!(
                    "Failed to write embedded file 'empty': could not open '{}' for the cross-user group and mode change: {enoent}",
                    path.display()
                )
            };
            assert_eq!(error.to_string(), expected, "recreate_path={recreate_path}");
            match &error {
                SessionError::EmbeddedFile { source, .. } => {
                    assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
                    let original = std::error::Error::source(source)
                        .and_then(|source| source.downcast_ref::<std::io::Error>())
                        .expect("the source chain reaches the original ENOENT");
                    assert_eq!(original.raw_os_error(), Some(nix::libc::ENOENT));
                }
                other => panic!("unexpected error: {other:?}"),
            }
            if recreate_path {
                assert_eq!(fs::read_dir(&files).unwrap().count(), 0);
            }
        }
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

    /// For `EPERM`, the reason for a refused group change depends on the
    /// path's owner: a path another user owns names that owner and the
    /// process user, the process user's own path asks for group membership,
    /// and a failed owner lookup gives the membership hint followed by the
    /// lookup's error. Any other error gets the membership hint, and the
    /// owner is not read.
    #[test]
    fn ownership_change_failure_reason_names_the_owner_only_when_another_user_owns_the_path() {
        use nix::errno::Errno;
        use nix::unistd::Uid;

        let process_euid = Uid::from_raw(1001);
        let membership_hint = |error: Errno| {
            format!(
                "Could not change ownership (error: {error}). Please ensure that uid 1001 is a member of group sharedgroup."
            )
        };

        assert_eq!(
            ownership_change_failure_reason(
                Errno::EPERM,
                || Ok(Uid::from_raw(1000)),
                process_euid,
                "sharedgroup"
            ),
            format!(
                "Could not change ownership (error: {}): the path is owned by uid 1000, not by the process user (uid 1001), so only its owner or a privileged process can change its group.",
                Errno::EPERM
            )
        );
        assert_eq!(
            ownership_change_failure_reason(
                Errno::EPERM,
                || Ok(process_euid),
                process_euid,
                "sharedgroup"
            ),
            membership_hint(Errno::EPERM)
        );
        assert_eq!(
            ownership_change_failure_reason(
                Errno::EPERM,
                || Err(std::io::Error::from_raw_os_error(nix::libc::EIO)),
                process_euid,
                "sharedgroup"
            ),
            format!(
                "{} The path's owner could not be read (error: {}).",
                membership_hint(Errno::EPERM),
                std::io::Error::from_raw_os_error(nix::libc::EIO)
            )
        );
        for error in [Errno::EROFS, Errno::EIO, Errno::EINVAL] {
            assert_eq!(
                ownership_change_failure_reason(
                    error,
                    || panic!("the owner is read only for EPERM"),
                    process_euid,
                    "sharedgroup"
                ),
                membership_hint(error),
                "{error}"
            );
        }
    }

    /// The uid that the owner tests give as another user's: one more than
    /// the process's effective uid.
    fn uid_of_another_user() -> nix::unistd::Uid {
        nix::unistd::Uid::from_raw(nix::unistd::geteuid().as_raw().wrapping_add(1))
    }

    /// Group 0, the `root` group, which the tests of a refused group change
    /// use as a group the process is not in.
    fn group_zero() -> nix::unistd::Group {
        nix::unistd::Group::from_gid(nix::unistd::Gid::from_raw(0))
            .unwrap()
            .expect("group 0 must have a name")
    }

    /// A group change that `chown_for_user` cannot make on a path that
    /// another user owns is `SessionError::PathPermissions` whose reason
    /// names the owner and the process user, and the mode is not widened.
    /// When the owner cannot be read, the reason is the membership hint
    /// with the lookup's error. A process that is not privileged cannot
    /// make a file that another user owns, so the change is refused for
    /// real, with group 0, and `test_support` sets the owner that the
    /// reason reads. The test skips itself when the process may set group
    /// 0.
    #[test]
    fn chown_for_user_names_the_owner_of_a_path_another_user_owns() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        if process_may_set_group_zero() {
            eprintln!(
                "skipping: this process may set group 0, so the group change cannot be made to fail"
            );
            return;
        }
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("embedded.txt");
        fs::write(&path, "data").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let gid_before = fs::metadata(&path).unwrap().gid();
        let group = group_zero();
        let user = crate::session_user::FakeSessionUser::with_group(&group.name);
        let euid = nix::unistd::geteuid();
        let owner = uid_of_another_user();
        let eperm = nix::errno::Errno::EPERM;

        let error =
            test_support::with_file_owner_for_test(owner, || chown_for_user(&path, &user, false))
                .unwrap_err();
        assert!(matches!(error, SessionError::PathPermissions { .. }));
        assert_eq!(
            error.to_string(),
            format!(
                "Failed to set permissions on '{}': Could not change ownership (error: {eperm}): the path is owned by uid {owner}, not by the process user (uid {euid}), so only its owner or a privileged process can change its group.",
                path.display()
            )
        );

        let error = test_support::with_file_owner_error_for_test(nix::libc::EIO, || {
            chown_for_user(&path, &user, false)
        })
        .unwrap_err();
        assert!(matches!(error, SessionError::PathPermissions { .. }));
        assert_eq!(
            error.to_string(),
            format!(
                "Failed to set permissions on '{}': Could not change ownership (error: {eperm}). Please ensure that uid {euid} is a member of group {}. The path's owner could not be read (error: {}).",
                path.display(),
                group.name,
                std::io::Error::from_raw_os_error(nix::libc::EIO)
            )
        );

        let metadata = fs::metadata(&path).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        assert_eq!(metadata.gid(), gid_before);
    }

    /// A cross-user materialization of a file without `data` whose file
    /// another user owns, such as one the session user put at its name,
    /// fails the group change with `SessionError::PathPermissions` for the
    /// file, whose reason names the owner, and the file keeps its contents
    /// and mode. As in
    /// `chown_for_user_names_the_owner_of_a_path_another_user_owns`, group
    /// 0 refuses the change and `test_support` sets the owner. The test
    /// skips itself when the process may set group 0.
    #[test]
    fn write_file_contents_names_the_owner_of_a_file_without_data_another_user_owns() {
        use std::os::unix::fs::PermissionsExt;

        if process_may_set_group_zero() {
            eprintln!(
                "skipping: this process may set group 0, so the group change cannot be made to fail"
            );
            return;
        }
        let tmp = tempfile::TempDir::new().unwrap();
        let files = tmp.path().join("files");
        let path = files.join("empty.txt");
        let user: Arc<dyn SessionUser> = Arc::new(
            crate::session_user::FakeSessionUser::with_group(&group_zero().name),
        );
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, files.clone(), "test-session")
            .with_user(Some(user));
        let mut symtab = SymbolTable::new();
        ef.allocate_file_paths(
            &[embedded_file_with_filename("empty", "empty.txt", None)],
            &mut symtab,
        )
        .unwrap();
        fs::write(&path, "planted").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let euid = nix::unistd::geteuid();
        let owner = uid_of_another_user();

        let error =
            test_support::with_file_owner_for_test(owner, || ef.write_file_contents(&symtab, None))
                .unwrap_err();

        match &error {
            SessionError::PathPermissions {
                path: error_path, ..
            } => assert_eq!(error_path, &path.display().to_string()),
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(
            error.to_string(),
            format!(
                "Failed to set permissions on '{}': Could not change ownership (error: {}): the path is owned by uid {owner}, not by the process user (uid {euid}), so only its owner or a privileged process can change its group.",
                path.display(),
                nix::errno::Errno::EPERM
            )
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "planted");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    /// Assert that an embedded-file error names its phase and path while its
    /// source chain retains the original operating-system error.
    fn assert_contextual_embedded_file_os_error(
        error: &SessionError,
        name: &str,
        context: &str,
        errno: i32,
    ) {
        let os_error = std::io::Error::from_raw_os_error(errno);
        assert_eq!(
            error.to_string(),
            format!("Failed to write embedded file '{name}': {context}: {os_error}")
        );
        match error {
            SessionError::EmbeddedFile {
                name: error_name,
                source,
            } => {
                assert_eq!(error_name, name);
                assert_eq!(source.kind(), os_error.kind());
                let original = std::error::Error::source(source)
                    .and_then(|source| source.downcast_ref::<std::io::Error>())
                    .expect("the source chain reaches the original OS error");
                assert_eq!(original.raw_os_error(), Some(errno));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    /// A failed write of a file's contents is `SessionError::EmbeddedFile`
    /// for the file. Its source names the content-write phase and destination
    /// path, and retains the operating-system error as its source. No regular
    /// file fails a write on demand, so `test_support` makes the write fail
    /// with `EIO`; the file is left as the open made it, empty.
    #[test]
    fn write_file_contents_names_the_content_write_phase_and_path_on_failure() {
        let tmp = tempfile::TempDir::new().unwrap();
        let files = tmp.path().join("files");
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, files.clone(), "test-session");
        let mut symtab = SymbolTable::new();
        ef.allocate_file_paths(
            &[embedded_file_with_filename(
                "script",
                "script.sh",
                Some("written"),
            )],
            &mut symtab,
        )
        .unwrap();

        let error = test_support::with_content_write_error_for_test(nix::libc::EIO, || {
            ef.write_file_contents(&symtab, None)
        })
        .unwrap_err();

        let path = files.join("script.sh");
        assert_contextual_embedded_file_os_error(
            &error,
            "script",
            &format!("could not write contents to '{}'", path.display()),
            nix::libc::EIO,
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "");
    }

    /// A failed owner-only mode change of a file with `data` is
    /// `SessionError::EmbeddedFile` for the file. Its source names the mode,
    /// destination path, and the fact that contents were already written,
    /// while retaining the operating-system error as its source. The change
    /// fails only for a file the process can write but does not own, so
    /// `test_support` makes it fail with `EPERM`. Both the non-runnable 0o600
    /// mode and runnable 0o700 mode are reported exactly.
    #[test]
    fn write_file_contents_names_each_owner_only_mode_and_path_after_writing() {
        for (runnable, mode) in [(false, 0o600), (true, 0o700)] {
            let tmp = tempfile::TempDir::new().unwrap();
            let files = tmp.path().join("files");
            let path = files.join("script.sh");
            let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, files, "test-session");
            let mut symtab = SymbolTable::new();
            let mut file = embedded_file_with_filename("script", "script.sh", Some("written"));
            file.runnable = Some(runnable);
            ef.allocate_file_paths(&[file], &mut symtab).unwrap();

            let error =
                test_support::with_owner_only_mode_change_error_for_test(nix::libc::EPERM, || {
                    ef.write_file_contents(&symtab, None)
                })
                .unwrap_err();

            assert_contextual_embedded_file_os_error(
                &error,
                "script",
                &format!(
                    "could not set owner-only mode {mode:#o} on '{}' after writing its contents",
                    path.display()
                ),
                nix::libc::EPERM,
            );
            assert_eq!(fs::read_to_string(path).unwrap(), "written");
        }
    }

    /// A failure to give an unnamed file's reservation its mode 0o600 fails
    /// allocation with `SessionError::EmbeddedFile` for the file. Its source
    /// names the reservation phase, mode, and generated path while retaining
    /// the operating-system error as its source, and no symbol is registered.
    /// `test_support` makes the mode change fail with `EPERM`.
    #[test]
    fn allocate_file_paths_names_reservation_mode_and_path_on_failure() {
        let tmp = tempfile::TempDir::new().unwrap();
        let files = tmp.path().join("files");
        let path = files.join("reserved-path");
        let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, files, "test-session");
        let mut symtab = SymbolTable::new();
        let unnamed = EmbeddedFile {
            filename: None,
            ..embedded_file_with_filename("reserved", "unused.txt", Some("data"))
        };

        let error =
            test_support::with_owner_only_mode_change_error_for_test(nix::libc::EPERM, || {
                ef.allocate_file_paths_with(&[unnamed], &mut symtab, || "reserved-path".to_string())
            })
            .unwrap_err();

        assert_contextual_embedded_file_os_error(
            &error,
            "reserved",
            &format!(
                "could not set owner-only mode 0o600 on unnamed embedded-file reservation '{}'",
                path.display()
            ),
            nix::libc::EPERM,
        );
        assert!(symtab.get_value("Task.File.reserved").is_none());
    }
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
            Err(PermissionPathError::InvalidPath(_))
            | Err(PermissionPathError::Open(_))
            | Err(PermissionPathError::Inspect(_)) => CheckOutcome::OpenFailed,
            Err(PermissionPathError::NotRegularFileOrDirectory) => {
                CheckOutcome::NotARegularFileOrDirectory
            }
        }
    }

    /// Every POSIX file type check routes through `PosixFileType::from_stat`,
    /// so the descriptor check (`ensure_regular_file`), the `fstatat` check
    /// (`ensure_regular_file_stat`), and the permission helper
    /// (`open_path_for_permission_change`) classify each file type alike. The permission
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
                permission_check_outcome(open_path_for_permission_change(
                    &tmp.path().join("regular"),
                )),
                [Accepted, Accepted, Accepted],
            ),
            (
                "directory",
                regular_file_check_outcome(ensure_regular_file(&open_read_only(
                    &tmp.path().join("directory"),
                ))),
                fstatat_check(Path::new("directory")),
                permission_check_outcome(open_path_for_permission_change(
                    &tmp.path().join("directory"),
                )),
                [NotARegularFile, NotARegularFile, Accepted],
            ),
            (
                "FIFO",
                regular_file_check_outcome(ensure_regular_file(&open_read_only(
                    &tmp.path().join("fifo"),
                ))),
                fstatat_check(Path::new("fifo")),
                permission_check_outcome(open_path_for_permission_change(&tmp.path().join("fifo"))),
                [NotARegularFile, NotARegularFile, NotARegularFileOrDirectory],
            ),
            (
                "socket",
                regular_file_check_outcome(ensure_regular_file(&socket_descriptor)),
                fstatat_check(Path::new("socket")),
                permission_check_outcome(open_path_for_permission_change(
                    &tmp.path().join("socket"),
                )),
                [NotARegularFile, NotARegularFile, NotARegularFileOrDirectory],
            ),
            (
                "/dev/null",
                regular_file_check_outcome(ensure_regular_file(&open_read_only(Path::new(
                    "/dev/null",
                )))),
                fstatat_check(Path::new("/dev/null")),
                permission_check_outcome(open_path_for_permission_change(Path::new("/dev/null"))),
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
            permission_check_outcome(open_path_for_permission_change(&tmp.path().join("link"))),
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
            &[embedded_file_with_filename(
                "script",
                "script.sh",
                Some("safe"),
            )],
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
