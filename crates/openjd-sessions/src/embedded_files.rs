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

/// How an embedded-file path is opened.
#[derive(Clone, Copy)]
enum EmbeddedFileOpenMode {
    /// Create a new file and reject any existing path.
    CreateNew,
    /// Create the file if absent without truncating an existing regular file.
    EnsureExists,
    /// Create or truncate a regular file.
    Truncate,
}

/// Open an embedded-file path without following a symbolic link in its final
/// component on POSIX.
fn open_embedded_file(path: &Path, mode: EmbeddedFileOpenMode) -> Result<File, std::io::Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    #[cfg(unix)]
    if matches!(mode, EmbeddedFileOpenMode::EnsureExists) {
        return ensure_embedded_file(path);
    }

    let mut options = OpenOptions::new();
    options.write(true);
    match mode {
        EmbeddedFileOpenMode::CreateNew => {
            options.create_new(true);
        }
        EmbeddedFileOpenMode::EnsureExists => {
            options.create(true);
        }
        EmbeddedFileOpenMode::Truncate => {
            options.create(true).truncate(true);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    ensure_regular_file(&file)?;
    Ok(file)
}

fn materialize_embedded_file(
    path: &Path,
    data: &str,
    #[cfg_attr(not(unix), allow(unused))] runnable: bool,
    end_of_line: Option<EndOfLine>,
) -> Result<File, std::io::Error> {
    let mut file = open_embedded_file(path, EmbeddedFileOpenMode::Truncate)?;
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

#[cfg(any(not(unix), test))]
fn ensure_named_file_without_data_non_posix(path: &Path) -> Result<(), std::io::Error> {
    if !path.exists() {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, b"")?;
    }
    Ok(())
}

/// Write an embedded file to disk.
///
/// On POSIX, refuses to follow a symbolic link in the final path component.
pub fn write_embedded_file(path: &Path, data: &str) -> Result<(), std::io::Error> {
    write_embedded_file_with_options(path, data, false, None)
}

/// Write an embedded file to disk with options.
///
/// On POSIX, refuses to follow a symbolic link in the final path component.
pub fn write_embedded_file_with_options(
    path: &Path,
    data: &str,
    #[cfg_attr(not(unix), allow(unused))] runnable: bool,
    end_of_line: Option<EndOfLine>,
) -> Result<(), std::io::Error> {
    materialize_embedded_file(path, data, runnable, end_of_line).map(drop)
}

#[cfg(unix)]
fn ensure_regular_file(file: &File) -> Result<(), std::io::Error> {
    if file.metadata()?.file_type().is_file() {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "embedded-file path is not a regular file",
        ))
    }
}

#[cfg(unix)]
fn ensure_regular_file_or_directory(file: &File) -> Result<(), std::io::Error> {
    let file_type = file.metadata()?.file_type();
    if file_type.is_symlink() {
        Err(std::io::Error::from_raw_os_error(nix::libc::ELOOP))
    } else if file_type.is_file() || file_type.is_dir() {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "permission path is neither a regular file nor a directory",
        ))
    }
}

#[cfg(unix)]
fn ensure_embedded_file_with(
    mut open_existing: impl FnMut() -> Result<File, std::io::Error>,
    mut create_new: impl FnMut() -> Result<File, std::io::Error>,
) -> Result<File, std::io::Error> {
    match open_existing() {
        Ok(file) => Ok(file),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => match create_new() {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => open_existing(),
            result => result,
        },
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn ensure_embedded_file(path: &Path) -> Result<File, std::io::Error> {
    use std::os::unix::fs::OpenOptionsExt;

    ensure_embedded_file_with(
        || {
            let file = open_path_no_follow(path)?;
            ensure_regular_file(&file)?;
            Ok(file)
        },
        || {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
                .open(path)?;
            ensure_regular_file(&file)?;
            Ok(file)
        },
    )
}

// Open a path without following a symbolic link in its final component.
// Linux `O_PATH` and Apple `O_EVTONLY` obtain a metadata descriptor without
// requiring read permission on the file or directory.
#[cfg(unix)]
fn open_path_no_follow(path: &Path) -> Result<File, std::io::Error> {
    open_path_no_follow_with(path, || {})
}

#[cfg(unix)]
fn open_path_no_follow_with(
    path: &Path,
    before_open: impl FnOnce(),
) -> Result<File, std::io::Error> {
    use std::os::unix::fs::OpenOptionsExt;

    before_open();
    let mut flags = nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK;
    #[cfg(target_os = "linux")]
    {
        flags |= nix::libc::O_PATH;
    }
    #[cfg(target_vendor = "apple")]
    {
        flags |= nix::libc::O_EVTONLY;
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)?;
    ensure_regular_file_or_directory(&file)?;
    Ok(file)
}

#[cfg(unix)]
fn chown_file_then_widen(
    file: &File,
    path: &Path,
    user: &dyn SessionUser,
    mode: u32,
) -> Result<(), SessionError> {
    let grp = nix::unistd::Group::from_name(user.group())
        .map_err(|e| SessionError::PathPermissions {
            path: path.display().to_string(),
            reason: format!("Could not look up group '{}': {e}", user.group()),
        })?
        .ok_or_else(|| SessionError::PathPermissions {
            path: path.display().to_string(),
            reason: format!("Group '{}' not found", user.group()),
        })?;
    #[cfg(target_os = "linux")]
    nix::unistd::fchownat(
        file,
        "",
        None,
        Some(grp.gid),
        nix::fcntl::AtFlags::AT_EMPTY_PATH,
    )
    .map_err(|e| SessionError::PathPermissions {
        path: path.display().to_string(),
        reason: format!(
            "Could not change ownership (error: {e}). Please ensure that uid {} is a member of group {}.",
            nix::unistd::geteuid(), user.group()
        ),
    })?;
    #[cfg(all(unix, not(target_os = "linux")))]
    nix::unistd::fchown(file, None, Some(grp.gid)).map_err(|e| {
        SessionError::PathPermissions {
            path: path.display().to_string(),
            reason: format!(
                "Could not change ownership (error: {e}). Please ensure that uid {} is a member of group {}.",
                nix::unistd::geteuid(), user.group()
            ),
        }
    })?;
    // Only widen permissions after the group change succeeds.
    use std::os::unix::fs::PermissionsExt;
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        fs::set_permissions(
            format!("/proc/self/fd/{}", file.as_raw_fd()),
            fs::Permissions::from_mode(mode),
        )
        .map_err(|e| SessionError::PathPermissions {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    file.set_permissions(fs::Permissions::from_mode(mode))
        .map_err(|e| SessionError::PathPermissions {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
    Ok(())
}

/// Set `path`'s group to the session user's group, then widen its mode to
/// `mode`.
///
/// On POSIX, opens the path without following a symbolic link in its final
/// component, then applies both changes to that descriptor. It fails closed:
/// the mode is never widened unless the group change succeeds.
#[cfg(unix)]
pub(crate) fn chown_group_then_widen(
    path: &Path,
    user: &dyn SessionUser,
    mode: u32,
) -> Result<(), SessionError> {
    let file = open_path_no_follow(path).map_err(|e| SessionError::PathPermissions {
        path: path.display().to_string(),
        reason: format!("Could not open path without following symbolic links (error: {e})"),
    })?;
    chown_file_then_widen(&file, path, user, mode)
}

/// Change ownership and permissions of a file for cross-user access.
///
/// Sets the group to the user's group and adds group read/write (and execute if runnable).
/// On POSIX, rejects a symbolic link in the final path component and applies the
/// ownership and mode changes to one open descriptor. Errors are propagated to
/// match Python's behavior — if chown fails, permissions are NOT widened
/// (security: don't grant group access to the wrong group).
#[cfg(unix)]
pub fn chown_for_user(
    path: &Path,
    user: &dyn SessionUser,
    runnable: bool,
) -> Result<(), SessionError> {
    let mode = if runnable { 0o770 } else { 0o660 };
    chown_group_then_widen(path, user, mode)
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

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn allocate_file_paths(
        &mut self,
        files: &[EmbeddedFile],
        symtab: &mut SymbolTable,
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
            let symbol = symtab_key(self.scope, &file.name);
            let filename = if let Some(ref fname) = file.filename {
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
                joined
            } else {
                let name = random_hex_filename();
                let path = self.target_directory.join(&name);
                let _file_handle = open_embedded_file(&path, EmbeddedFileOpenMode::CreateNew)
                    .map_err(|e| SessionError::EmbeddedFile {
                        name: file.name.clone(),
                        source: e,
                    })?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    _file_handle
                        .set_permissions(fs::Permissions::from_mode(0o600))
                        .map_err(|e| SessionError::EmbeddedFile {
                            name: file.name.clone(),
                            source: e,
                        })?;
                }
                path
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

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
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
                let _file_handle =
                    materialize_embedded_file(&record.filename, &resolved, runnable, eol).map_err(
                        |e| SessionError::EmbeddedFile {
                            name: record.file.name.clone(),
                            source: e,
                        },
                    )?;
                #[cfg(unix)]
                if let Some(ref user) = self.user {
                    if !user.is_process_user() {
                        let mode = if runnable { 0o770 } else { 0o660 };
                        chown_file_then_widen(&_file_handle, &record.filename, &**user, mode)?;
                    }
                }
            } else if record.file.filename.is_some() {
                #[cfg(unix)]
                {
                    // Ensure a named file exists without truncating regular files.
                    // The secure open also rejects a symbolic link in the final path.
                    open_embedded_file(&record.filename, EmbeddedFileOpenMode::EnsureExists)
                        .map_err(|e| SessionError::EmbeddedFile {
                            name: record.file.name.clone(),
                            source: e,
                        })?;
                }
                #[cfg(not(unix))]
                ensure_named_file_without_data_non_posix(&record.filename).map_err(|e| {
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
    fn non_posix_no_data_path_preserves_an_existing_read_only_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("existing.txt");
        fs::write(&path, "existing").unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).unwrap();

        ensure_named_file_without_data_non_posix(&path).unwrap();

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
            permissions.set_readonly(false);
            fs::set_permissions(&path, permissions).unwrap();
        }
    }

    #[test]
    fn non_posix_no_data_path_creates_an_absent_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("created.txt");

        ensure_named_file_without_data_non_posix(&path).unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"");
    }

    #[cfg(unix)]
    #[test]
    fn ensure_embedded_file_creates_an_absent_path() {
        use std::cell::Cell;

        let create_called = Cell::new(false);
        let file = ensure_embedded_file_with(
            || Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
            || {
                create_called.set(true);
                tempfile::tempfile()
            },
        )
        .unwrap();

        assert!(create_called.get());
        assert!(file.metadata().unwrap().is_file());
    }

    #[cfg(unix)]
    #[test]
    fn ensure_embedded_file_propagates_existing_path_errors() {
        use std::cell::Cell;

        let create_called = Cell::new(false);
        let error = ensure_embedded_file_with(
            || Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
            || {
                create_called.set(true);
                tempfile::tempfile()
            },
        )
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(!create_called.get());
    }

    #[cfg(unix)]
    #[test]
    fn ensure_embedded_file_propagates_creation_errors() {
        let error = ensure_embedded_file_with(
            || Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
            || Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
        )
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[cfg(unix)]
    #[test]
    fn ensure_embedded_file_reopens_after_concurrent_creation() {
        use std::cell::Cell;

        let open_calls = Cell::new(0);
        let file = ensure_embedded_file_with(
            || {
                let call = open_calls.get();
                open_calls.set(call + 1);
                if call == 0 {
                    Err(std::io::Error::from(std::io::ErrorKind::NotFound))
                } else {
                    tempfile::tempfile()
                }
            },
            || Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists)),
        )
        .unwrap();

        assert_eq!(open_calls.get(), 2);
        assert!(file.metadata().unwrap().is_file());
    }

    #[cfg(unix)]
    #[test]
    fn ensure_embedded_file_does_not_retry_symbolic_link_errors() {
        use std::cell::Cell;

        let create_called = Cell::new(false);
        let error = ensure_embedded_file_with(
            || Err(std::io::Error::from_raw_os_error(nix::libc::ELOOP)),
            || {
                create_called.set(true);
                tempfile::tempfile()
            },
        )
        .unwrap_err();

        assert_eq!(error.raw_os_error(), Some(nix::libc::ELOOP));
        assert!(!create_called.get());
    }

    #[cfg(unix)]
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

        assert_eq!(error.raw_os_error(), Some(nix::libc::ELOOP));
        assert_eq!(fs::read_to_string(&held_path).unwrap(), "original");
        assert_eq!(fs::read_to_string(&target_path).unwrap(), "target");
    }

    #[cfg(unix)]
    #[test]
    fn open_embedded_file_rejects_an_open_fifo() {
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

        let error = open_embedded_file(&fifo, EmbeddedFileOpenMode::Truncate).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
    #[test]
    fn open_embedded_file_does_not_block_on_a_fifo_without_a_reader() {
        use nix::sys::stat::Mode;
        use nix::unistd::mkfifo;
        use std::sync::mpsc;
        use std::time::Duration;

        let tmp = tempfile::TempDir::new().unwrap();
        let fifo = tmp.path().join("fifo");
        mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = open_embedded_file(&fifo, EmbeddedFileOpenMode::Truncate);
            sender.send(result.map(drop)).ok();
        });

        let error = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("opening a FIFO must not block")
            .unwrap_err();

        assert_eq!(error.raw_os_error(), Some(nix::libc::ENXIO));
    }

    #[cfg(unix)]
    #[test]
    fn ensure_regular_file_rejects_an_open_device() {
        let file = File::open("/dev/null").unwrap();

        let error = ensure_regular_file(&file).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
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

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(fs::read_to_string(&held_path).unwrap(), "original");
    }

    #[cfg(unix)]
    #[test]
    fn open_path_no_follow_rejects_special_files() {
        use nix::sys::stat::Mode;
        use nix::unistd::mkfifo;

        let tmp = tempfile::TempDir::new().unwrap();
        let fifo = tmp.path().join("fifo");
        mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();

        let error = open_path_no_follow(&fifo).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
    #[test]
    fn chown_file_then_widen_uses_the_opened_inode() {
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

        chown_file_then_widen(&opened, &original_path, &user, 0o660).unwrap();

        assert_eq!(
            fs::metadata(&held_path).unwrap().permissions().mode() & 0o777,
            0o660
        );
        assert!(!original_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn test_chown_for_user_nonexistent_group_returns_error() {
        let user = crate::session_user::FakeSessionUser::with_group("nonexistent_group_xyz_12345");
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let result = chown_for_user(tmp.path(), &user, false);
        assert!(result.is_err(), "chown with nonexistent group should fail");
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("nonexistent_group_xyz_12345"),
            "error should mention the group: {msg}"
        );
    }
}
