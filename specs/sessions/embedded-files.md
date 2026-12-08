# Embedded Files

## Overview

`EmbeddedFiles` in `embedded_files.rs` implements the two-phase file materialization
required by the OpenJD spec. Embedded files are TEXT files written to the session's files
directory before each action runs, with format strings in their `data` field resolved
against the current symbol table.

## Two-Phase API

```rust
pub struct EmbeddedFiles {
    files: Vec<EmbeddedFileInfo>,
    scope: EmbeddedFilesScope,
    user: Option<Arc<dyn SessionUser>>,
}

impl EmbeddedFiles {
    pub fn new(scope: EmbeddedFilesScope, session_files_directory: PathBuf, session_id: &str) -> Self;
    pub fn with_user(self, user: Option<Arc<dyn SessionUser>>) -> Self;
    /// Session limits: the evaluation budgets bound `data` expression
    /// evaluation, and `max_resolved_data_len` (opt-in — §6.1.2 sets no
    /// spec limit) caps each resolved `data` value at write time — the
    /// run-time enforcement boundary. A violation is
    /// `SessionError::FormatString` with context
    /// `embedded file '{name}' data` and reason
    /// `resolved value is {n} characters, exceeding the maximum of {max}.`.
    pub fn with_limits(self, limits: SessionLimits) -> Self;

    pub fn allocate_file_paths(
        &mut self,
        files: &[EmbeddedFile],
        files_directory: &Path,
        symtab: &mut SymbolTable,
    ) -> Result<(), SessionError>;

    pub fn write_file_contents(
        &self,
        symtab: &SymbolTable,
        library: &FunctionLibrary,
        path_mapping_rules: &[PathMappingRule],
    ) -> Result<(), SessionError>;
}
```

### Why two phases

The two-phase design exists because of a circular dependency between let bindings and
embedded files (see [runners.md](runners.md) for the full explanation):

- Let bindings may reference `Env.File.<name>` / `Task.File.<name>` paths
- Embedded file `data` may reference let-bound values
- File paths must be known before let bindings are evaluated
- File contents must be written after let bindings are evaluated

Phase 1 (`allocate_file_paths`) resolves the path question. Phase 2
(`write_file_contents`) resolves the content question.

## EmbeddedFilesScope

```rust
pub enum EmbeddedFilesScope {
    Env,   // Env.File.<name>
    Step,  // Task.File.<name>
}
```

Determines the symbol table prefix for file path registration. Environment-scoped files
use `Env.File.*`, step-scoped files use `Task.File.*`.

## Phase 1: allocate_file_paths

Before anything touches the disk, phase 1 checks the target directory
(`validated_target_directory`), then the `filename` of each file that has one (see
[Filename path-traversal defense-in-depth](#filename-path-traversal-defense-in-depth)).
On every platform the directory must be absolute (`Path::is_absolute`),
because the lexical containment check below is only sound for a rooted path.
On POSIX it must not contain a NUL byte, and its final component, once
trailing `/` and `/.` markers are removed, must not be `..` (see
[POSIX operations that reject symbolic links and directory replacement](#posix-operations-that-reject-symbolic-links-and-directory-replacement)).
A directory that fails the check is `SessionError::EmbeddedFile` for the first
file, whose source is `InvalidInput` with no raw OS error:
`the embedded-files directory '<path>' must be an absolute path`,
`the embedded-files directory '<path>': file name contained an unexpected NUL
byte`, or `path '<path>' has '..' as its final component`. An unsafe
`filename` in any file is `SessionError::EmbeddedFilePath` for that file. Both
checks come before the directory is created, the anchor is opened, an unnamed
file is reserved, or a symbol is registered, so a rejected directory or
filename leaves the disk and the symbol table unchanged
(`allocate_file_paths_rejects_an_unsafe_filename_before_it_touches_the_disk`).

On POSIX, phase 1 then opens the files directory anchor, the descriptor for the
embedded-files directory that every later file operation resolves beneath
(see
[POSIX operations that reject symbolic links and directory replacement](#posix-operations-that-reject-symbolic-links-and-directory-replacement)),
when it reaches the first file, unless the session supplied one. Allocation
with no files leaves the disk unchanged. The directory is created if it does not
exist. The check returns the directory without its trailing `/` and `/.`
markers, and phase 1 both creates the directory and opens the anchor by that
path, because `create_dir_all` fails with `ENOENT` on a missing directory
spelled with a trailing `/.`. A missing `<dir>/missing/.` is created as
`<dir>/missing`, while the error messages and the registered file paths keep
the caller's spelling. Its final component must not be a symbolic link, and the process needs
read permission on it, unless the process can bypass permission checks. A
failure to create or open it is `SessionError::EmbeddedFile` for the first
file, whose source keeps the original error kind and names the directory:
`could not create the embedded-files directory <path>: <error>` or
`could not open the embedded-files directory <path>: <error>`. The original
error is that source's own source, so a caller can still read its
`raw_os_error()`. A direct
caller of `EmbeddedFiles` finds a missing target created at allocation. An
unreadable target, a target of another file type, or a symbolic link at the
target fails allocation, before any write.

When the anchor open fails after `create_dir_all` created the target or some of
its parents, allocation leaves those directories. `Session::with_config`
removes the two directories it created when its own anchor open fails (see
[session.md § Session Construction](session.md#session-construction)), because their names are random and
its caller doesn't get a session through which to remove them. A direct caller
of `EmbeddedFiles` named the target directory itself, so it can remove it, and
`create_dir_all` does not report which of the missing directories it created,
so allocation cannot tell them from directories that already existed or that
another process created while allocation ran
(`direct_caller_allocation_reports_a_failed_anchor_open_and_leaves_the_directories_it_created`
checks this).

For each embedded file:

1. Determine the file path:
   - If `filename` is specified: it is a plain string per the 2023-09 schema
     (not `@fmtstring`) — use it literally. It was validated as a safe single
     path component before the directory was created (see
     [Filename path-traversal defense-in-depth](#filename-path-traversal-defense-in-depth)),
     and it is joined with `files_directory`. The file is opened in phase 2.
   - Otherwise: choose `files_directory / {random_hex}` and reserve it with an
     exclusive create. On POSIX the empty file is mode 0o600. If that mode
     change fails, `SessionError::EmbeddedFile` has source text `could not set
     owner-only mode 0o600 on unnamed embedded-file reservation '<path>':
     <error>`, and the original operating-system error remains its source.
2. Register the path in the symbol table as `ExprValue::Path`:
   - `Env.File.<name>` for environment scope
   - `Task.File.<name>` for step scope

### Why create unnamed files during allocation

Reserving a generated path during allocation ensures:
- The path is valid and writable before let bindings reference it
- Concurrent allocation cannot reuse the same path
- File permissions are set early for cross-user scenarios

A generated name that already exists is an error
(`SessionError::EmbeddedFile` whose source is `AlreadyExists`), and the
existing file is left unchanged.

For a named path, phase 1 validates the file name and its lexical containment
but does not create the file. On POSIX, phase 2 opens the file beneath the
files directory anchor. Other platforms open it by its full path.

### Filename path-traversal defense-in-depth

Per the 2023-09 spec (§6.1.1 `<Filename>`), an embedded file's `filename` must
be a plain basename with no directory pathing. The `openjd-model` crate
enforces this at template validation time by rejecting forward-slash (`/`)
and backslash (`\`) in the filename.

As a defense-in-depth check, the sessions layer re-validates the
filename in phase 1 before joining it to the target directory, for every file
before it creates anything. The value must be a single safe path component:

| Rejected filename | Reason |
|-------------------|--------|
| `""` | empty |
| contains `/` or `\` | path separators |
| contains `\0` | null byte |
| exactly `.` or `..` | current/parent dir component |
| contains `:` — **Windows only** | NTFS alternate data stream (`script.sh:evil`) or drive-relative anchor (`C:evil`, `C:`) |
| not a single "normal" path component (e.g. `D:relative`, `C:`) | platform prefix/root |
| consists only of dots and spaces (e.g. `".. "`, `"..."`) — **Windows only** | collapses to `.`/`..` at the OS layer |

Rejection surfaces as `SessionError::EmbeddedFilePath { name, filename, reason }`.
Backslash is rejected on all platforms — embedded file filenames are single
path components by spec, so `\` has no legitimate use even on POSIX.

The last rule uses `std::path::Path::components`, which parses for the host
platform. It catches strings that contain no `/` or `\` yet are not plain
basenames — most importantly Windows drive-relative anchors such as
`D:relative` or a bare `C:`. `Path::join` treats these as a drive prefix and
would otherwise write outside the target directory. On POSIX the same strings
are ordinary filenames and are accepted.

Windows also strips trailing dots and spaces from the final path component, so
a filename consisting entirely of dots and spaces (`".. "`, `"..."`, `". "`)
collapses to `.` or `..` at the OS layer and would resolve to the current or
parent directory. Rust's `Path` only special-cases the exact strings `.`/`..`,
so these otherwise parse as ordinary components and also pass the lexical
containment check below. They are rejected explicitly on Windows. Any filename
containing a separator is already rejected, so only a standalone
all-dots-and-spaces name can reach this rule; on POSIX these are legitimate,
distinct filenames and are accepted.

On Windows a colon (`:`) is also rejected. A colon is never valid in a basename
and, like the drive-relative case, contains no path separator so it slips past
the separator check. It introduces two escapes: NTFS **alternate data streams**
(`script.sh:evil` opens the `evil` stream *of the `script.sh` file object*, so
one embedded file's declared filename can attach data to another embedded
file's stream) and drive-relative anchors (`C:evil`, `C:`). On POSIX `:` is an
ordinary filename character and is accepted.

**Out of scope — Windows reserved device names.** Names such as `NUL`, `CON`,
`PRN`, `AUX`, `COM1`–`COM9`, and `LPT1`–`LPT9` parse as ordinary `Normal`
components and are *not* rejected. Writing to `<files_dir>\NUL` silently
discards the file's contents rather than escaping the directory, so this is a
correctness footgun (an embedded file ending up empty with no error) rather
than a containment escape. Robust detection is fiddly — the reservation is
case-insensitive, applies to the name before the first `.` (so `NUL.txt` is
also reserved), and a naive list risks false positives on legitimate
filenames — so it is deliberately left out of this containment-focused check.

After the filename is joined to the target directory, the sessions layer makes
a final containment check: the resulting path is lexically normalized (`.`/`..`
collapsed, no filesystem access or symlink resolution) and must still lie
within the session files directory, otherwise the same
`SessionError::EmbeddedFilePath` is raised with reason "resolves to a path
outside the session files directory". This backs up the per-component
validation so a bug there cannot lead to a write outside the session
directory. The check requires both paths to be rooted. Allocation never
reaches its rejection of a relative path, because the target directory check at
the first file (`validated_target_directory`) rejects a directory that is not
absolute first, and the candidate is that directory joined with a file name.
The guard is kept as a fail-closed backstop rather than a silently-assumed
precondition: lexical `..` handling is only sound for rooted paths, so a
relative path is rejected outright.

This check is not required for correctness when the model layer is
functioning. It provides protection against:
- Future regressions or gaps in model-layer validation.
- Templates that reach the session layer via code paths that skip full model
  validation.
- Any implementation-level format-string substitution in the filename field.
  The 2023-09 model stores `filename` as a plain `Option<String>`, so the
  value checked here is exactly the template value. A future change that made
  the field expression-bearing would need this check to keep covering the
  resolved value.

## POSIX operations that reject symbolic links and directory replacement

Every open of an embedded-file path on POSIX includes `O_NOFOLLOW` and
`O_NONBLOCK`. A symbolic link in the final path component fails the operation
instead of redirecting a process-user write, ownership change, or permission
change outside the session directory. Linux reports `ELOOP`, and Apple's
open(2) documents `ELOOP` for macOS. Other systems can report another error
number: FreeBSD's [open(2)](https://man.freebsd.org/cgi/man.cgi?query=open&sektion=2)
documents `EMLINK`. `O_NONBLOCK` keeps a FIFO from blocking the open. With no
reader, a write open fails at once: with `ENXIO` when the process may open the
FIFO for writing, and with `EACCES` when it may not, such as a FIFO the
session user made with mode 0o644 under its `umask`, because the permission
check comes before the check for a reader
(`test_write_does_not_block_on_a_fifo_it_may_not_write`). With a reader, a
write open succeeds, and the path is then rejected as not a regular file
before anything is written. The open for ownership and mode changes is not a
write open: it opens a FIFO whether or not the FIFO has a reader, and then
rejects it by file type.

The final component is not the only attacker-controlled name. A cross-user
session's working directory is group-writable, so the session user can rename
the `embedded_files` directory itself and replace it with a symbolic link or
another directory. `Session::with_config` opens the embedded-files directory
right after creating it, before the session runs any action, and keeps that
descriptor, the files directory anchor, for the session lifetime.
Materialization resolves only the validated file name beneath the anchor with
`openat` or `fstatat`, so replacing the directory pathname cannot redirect
writes: the write goes to the original directory inode. Paths exposed to job
code can become stale after such a replacement, so the job can lose access to
its own files. Another process already running as the session user could
replace the directory between its creation and the anchor open. `O_NOFOLLOW`
rejects a symbolic link there, and writes stay inside whichever directory was
anchored.

If the anchored directory itself is removed, its descriptor remains valid for
inspection but the operating system does not allow new directory entries under
it. Later embedded-file operations fail closed with `ENOENT` even after a
directory is recreated at the same pathname, because the runtime does not
reopen a path that might refer to a replacement selected by the session user.
This behavior applies to a session anchor and to an anchor opened by a
directly built `EmbeddedFiles`.

On Linux, `fstat` of the anchor reports a link count of 0 once the directory
is removed, so the resulting `SessionError::EmbeddedFile` also includes the
intended file path and anchored directory, says that the directory was
removed and the pathname was not reopened, and keeps the original `ENOENT` in
its source chain. macOS reports a link count above 0 for the removed
directory. The runtime checks the link count only on Linux. On other POSIX
platforms no explanation is added. There, an open for writing or an existence
check reports the `ENOENT` itself, and the cross-user reopen of a file without
`data` reports it after its `could not open '<path>' for the cross-user group
and mode change:` prefix (`removed_anchor_reason_from_link_check` and
`anchored_directory_has_no_links` in `embedded_files.rs`).

An `EmbeddedFiles` built directly with `EmbeddedFiles::new` has no session
anchor. Its `allocate_file_paths` opens one at the first file, so a
replacement made after that open, such as between the two phases, cannot
redirect phase 2 either. Directory-replacement protection is POSIX-only. Other
platforms open each embedded file by its full path.

These protections cover a replaced directory and a symbolic link, FIFO,
socket, or device at the final component. A hard link at the final component
is not detected. It is a regular file, so the process truncates and writes the
linked inode wherever it lives on the same filesystem, and in a cross-user
session also changes its group and mode. On Linux, the `fs.protected_hardlinks`
sysctl, when set to 1, stops a user from creating a hard link to a file owned
by another user unless that user can read and write it
([kernel documentation](https://docs.kernel.org/admin-guide/sysctl/fs.html#protected-hardlinks)).
Such a link can then reach only files the session user could already change.

Materialization opens a named file with
`openat(O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)`,
writes its contents, and applies the descriptor-bound ownership and mode
operations. The descriptor keeps every operation on one inode even if the
session user renames the directory entry. `O_EXCL` is not used for named
data-bearing files because wrap hooks and successive tasks can rewrite the
same file. An existing regular file is truncated, while an existing symbolic
link is rejected.

An unnamed file is reserved with
`openat(O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)`,
which rejects a name collision without truncating an existing file.

`open_embedded_file_at` in `embedded_files.rs` is the one POSIX home of these
flags. It opens a path relative to a directory descriptor, as `openat(2)`
does, and then checks that the opened file is a regular file with
`ensure_regular_file`. A file that it creates gets mode 0o666 less the
`umask`. A data-bearing file is then set to
0o600 or 0o700 through the descriptor, and in a same-user session a named file
without `data` keeps its creation mode; in a cross-user session every file
then gets the session group and 0o660 or 0o770 (see
[Cross-User File Permissions](#cross-user-file-permissions)). Materialization
passes the files directory anchor and a
validated file name. The public `write_embedded_file` and
`write_embedded_file_with_options` functions pass `AT_FDCWD` and the caller's
whole path. They create missing parent directories, then open the path as
`open(2)` does, so they protect only the final component: they reject a
symbolic link in it and follow a symbolic link elsewhere in the path. A
relative path is resolved against the current directory, and a path longer
than the system allows fails (`ENAMETOOLONG` on Linux). Creating the file
needs write and search permission on the parent directory and no read
permission on it
(`test_write_creates_a_file_in_a_directory_without_read_permission`). A path
whose final component is empty, `.`, or `..` refers to a directory, so it is
rejected with `InvalidInput`. A final component that only ends in a dot, such
as `foo.`, names a file. A path that contains a NUL byte is rejected first,
before any directory is created, by `ensure_path_has_no_nul_byte`, with
`InvalidInput`, no raw OS error, and the standard library's own message for
it, `file name contained an unexpected NUL byte`.

For a file with no `data`, named or unnamed, phase 2 inspects the final
component with `fstatat(..., AT_SYMLINK_NOFOLLOW)`, which does not require read
permission on the file. In a same-user session an existing regular file then
keeps its contents and its mode, even mode 000
(`named_file_without_data_preserves_mode_zero_regular_file`). In a cross-user
session it keeps its contents and gets the session group and mode 0o660, or
0o770 when runnable, as a file with `data` does (see
[Cross-User File Permissions](#cross-user-file-permissions)). On Linux that
holds for a mode-000 file too, because the descriptor for the change is opened
with `O_PATH`. Other POSIX platforms open that descriptor read-only, so there
a file the process cannot read fails with `SessionError::EmbeddedFile`
(`EACCES`), unless the process can bypass permission checks
(`test_materialization_applies_cross_user_permissions_to_a_mode_000_file_without_data`). An
absent path is created with the same exclusive `openat` flags as an unnamed
file. An unnamed file's reservation from phase 1 is normally still there, so
for it this is a check unless the job removed or replaced the reservation. If
another process creates the path between those calls, phase 2 re-inspects it:
a regular file is accepted and any other type is rejected. A symbolic link is
rejected in every branch.

Embedded-file destinations must be regular files. The shared permission helper
accepts regular files and directories, and rejects any other path. The
permission helper takes a path to a file or a directory, and the anchor open
takes a directory: it passes `O_DIRECTORY`, so it refuses a regular file with
`ENOTDIR`. Both remove trailing `/` separators and trailing `.` components
first (`path_without_trailing_directory_markers`), and the `O_NOFOLLOW` open
then protects the path's real final component rather than following a symbolic
link that the trailing marker would otherwise expose. A name that contains
dots but is not exactly `..`, such as `foo..`, `..foo`, `a..b`, or `...`, is
kept. A path made only of markers becomes `/` when it is absolute and `.` when
it is relative. Neither can be a symbolic link. Both opens reject with
`InvalidInput`, before any system call, a path
that contains a NUL byte (`ensure_path_has_no_nul_byte`, whose message is the
standard library's own, `file name contained an unexpected NUL byte`), the
empty path, and a path whose final component, once the markers are removed,
is `..`. A final `..` is refused because it refers to the parent of the
component before it, and that component can be a symbolic link that the
session user controls. The directory `..` resolves to is then not one that
`O_NOFOLLOW` protects. `chown_for_user` reports these rejections with the
reason `Invalid path (error: <message>)`, which identifies the check rather
than an open that never ran. (The public writers keep `ensure_path_has_a_file_name`, which
rejects a trailing `/` outright, because a written path must point at a file.)
On Linux the permission helper's `O_PATH` open succeeds on a FIFO, socket, or
device file, and the reason is `The path is neither a regular file nor a
directory`. Other POSIX platforms open the path read-only, so a path that
refuses that open is rejected with the open's error instead. Every one of these
checks reads the file type from a `stat` result through one classifier,
`PosixFileType::from_stat`: the descriptor check `ensure_regular_file` applies
the `fstatat` check `ensure_regular_file_stat` to `fstat` of the descriptor,
and the permission helper classifies `fstat` of the descriptor it opened. On
Linux, the unit test `file_type_checks_classify_each_file_type_alike` runs all
three checks on a regular file, a directory, a FIFO, a socket, `/dev/null`, and
a symbolic link. On other POSIX platforms, it checks only that the permission
open refuses the socket, because opening a socket path can fail before
classification, and it omits the descriptor check for a symbolic link because
the link-descriptor open uses Linux `O_PATH`. The other applicable checks still
run and must agree.

## Phase 2: write_file_contents

For each allocated file with `data`:

1. Resolve the `data` format string against the (now let-binding-enriched) symbol table
2. Apply end-of-line conversion:
   - `AUTO` / `None`: platform-native (`\n` on POSIX, `\r\n` on Windows)
   - `LF`: force `\n`
   - `CRLF`: force `\r\n`
3. Open the destination beneath the files directory anchor (POSIX) and write
   the resolved content. POSIX opens reject a symbolic link in the final
   component and keep the descriptor for all later operations.
4. Set owner permissions to 0o600, or 0o700 when `runnable` is true (POSIX)
5. If cross-user, set group ownership and widen permissions through the same
   descriptor (POSIX)

A content-write failure is `SessionError::EmbeddedFile`. Its source reads
`could not write contents to '<path>': <error>`. A later owner-only mode
failure is the same variant, but its source reads `could not set owner-only
mode 0o600 on '<path>' after writing its contents: <error>` (or `0o700` for a
runnable file). The latter wording makes clear that the data has already been
written. Both contextual errors preserve the original operating-system error
kind and source.

For each allocated file without `data`, named or unnamed:

1. Create the file beneath the anchor when it is missing, empty. An existing
   regular file keeps its contents and mode.
2. If cross-user, open a descriptor for the file beneath the anchor with
   `open_metadata_descriptor_at`, check that it is a regular file, and set
   group ownership and widen permissions through it (POSIX). The contents
   are kept. A failure of that open, or a path there that is not a regular
   file, is `SessionError::EmbeddedFile`, whose source normally reads `could
   not open '<path>' for the cross-user group and mode change: <error>`. On
   Linux, when the anchor was removed, the source inserts the anchored
   directory and refusal-to-reopen policy before `<error>`.

## Cross-User File Permissions

When a `PosixSessionUser` is set via `with_user()`:

The implementation keeps the securely opened file descriptor from the content
write and passes it to `chown_group_then_widen_by_descriptor()`, the internal implementation
that `chown_for_user()` also reaches. A file without `data`, named or unnamed,
has no write descriptor, so phase 2 opens one for the change beneath the files
directory anchor with `open_metadata_descriptor_at`, the same open that
`chown_for_user()` uses with `AT_FDCWD`, and checks that it is a regular file
before the change. Such a file keeps its contents and gets the same group and
mode as a file with `data`. The mode is 0o660, or 0o770 when the file is
runnable, from `cross_user_file_mode()`, which both callers use. The
implementation:
1. Looks up the user's group GID
2. Applies the group change through the open descriptor without changing the owner
3. Widens group read/write permission through the same descriptor (and execute
   permission if runnable)

`chown_for_user()` and the shared `chown_group_then_widen_by_path()` entry point open
their path with `O_NOFOLLOW` and then run both operations on the resulting
descriptor. A restrictive `umask` can create a path without owner-read
permission. Linux uses `O_PATH` to open such paths without changing their
modes. Other POSIX platforms open the path read-only, which needs read
permission there unless the process can bypass permission checks; this holds
for the descriptor phase 2 opens for a file without `data` too
(`materialized_files_and_a_cross_user_temp_dir_under_changed_umasks` checks
both). On Linux,
`fchownat` with `AT_EMPTY_PATH` changes the group through that descriptor,
and the `/proc/self/fd/<fd>` descriptor alias applies the final mode. That
mode change requires the proc filesystem to be mounted. Without it the
operation fails with `SessionError::PathPermissions`, whose reason names the
alias and says that the proc filesystem must be mounted, and no permission is
widened. Other POSIX platforms use `fchown` and `fchmod` on the opened
descriptor. The ownership and mode operations stay bound to one inode.

Each step fails closed: an open or group-ownership error aborts the sequence,
so permissions are never widened unless the path is a regular file or
directory whose group was set successfully.

A process that is not privileged can change the group of a file only when it
is the file's owner. In a cross-user session the session user can put a file of
its own at the name of a file without `data`, such as before a later task, and
the group change of that file then fails with `SessionError::PathPermissions`.
On `EPERM` the reason is chosen by the owner, which `fstat` of the same
descriptor gives. The reason then gives the uid of the file's owner instead of
the group-membership hint:
`Could not change ownership (error: EPERM: Operation not permitted): the path
is owned by uid <owner>, not by the process user (uid <euid>), so only its
owner or a privileged process can change its group.` A file of its own at the
name of a file with `data` fails before the group change, at the open or at
the owner-only mode change, with `SessionError::EmbeddedFile`.

The cross-user subprocess can read embedded files written by the session
process. A symbolic link cannot redirect ownership or mode changes made by
the process user.

## Differences from the Python reference

openjd-sessions for Python 0.14.0 (`_embedded_files.py` and `_tempdir.py`)
materializes embedded files, and changes the group and mode of session files
and directories, by path. The Rust implementation differs where a path can be
replaced or leads to something other than a regular file, and in what its
descriptor-bound changes need from the system. Each row below comes from
running the same input through both implementations, except where a row says
otherwise.

| Input | Python 0.14.0 | Rust |
|-------|---------------|------|
| A session's embedded-files directory is renamed and replaced by a symbolic link to another directory, or by another directory, after `Session::with_config` returns | Writes the file into the replacement | Writes the file into the original directory, beneath the files directory anchor, which `Session::with_config` opens when it creates the directory, before any action (POSIX) |
| A session's anchored embedded-files directory is removed after `Session::with_config` returns, either leaving the pathname absent or recreating a directory there | With the pathname absent, fails with `ENOENT` naming the attempted file path. With a recreated directory, writes the file into that directory | Fails closed in both cases with `SessionError::EmbeddedFile` and `ENOENT` (POSIX). On Linux the error also includes the intended file and anchored directory, says the anchor's directory was removed and the pathname was not reopened, and keeps `ENOENT` as its source |
| A directly built `EmbeddedFiles`'s directory is replaced the same way between allocation and the write | Writes the file into the replacement | Writes the file into the original directory, beneath the anchor that allocation opened at the first file (POSIX) |
| A directly built `EmbeddedFiles`'s directory is replaced by another directory before allocation | Writes the file into the replacement | Writes the file into the replacement, the directory that exists when allocation opens the anchor. A symbolic link put there instead fails allocation, as the row for a target that is a symbolic link to a directory describes (POSIX) |
| The path of a named file with `data` is a FIFO with no reader, which the process may write | The write blocks | Fails at once with `ENXIO` (POSIX) |
| The path of a named file with `data` is a FIFO with a reader | Writes the data into the FIFO | Fails with `embedded-file path is not a regular file`, and the reader receives nothing (POSIX) |
| A named file's path is already a symbolic link to a file outside the directory when allocation runs | Allocation fails: `RuntimeError: Could not write embedded file: Embedded file filename 'script.sh' resolves to a path outside of the session directory` | Allocation succeeds and registers the path. The write fails with `ELOOP` on Linux, and the link's target is unchanged (POSIX) |
| A directly built `EmbeddedFiles` targets a missing directory | Doesn't create it: an unnamed file fails at allocation and a named file at the write, both with `ENOENT` | Creates the directory: POSIX opens the files directory anchor at the first file, which creates it; other platforms create it when the first file's path is opened, an unnamed reservation at allocation or a named file at the write |
| A directly built `EmbeddedFiles` targets a regular file | For a named file, allocation succeeds and the write fails with `ENOTDIR`. For an unnamed file, allocation fails with `ENOTDIR` | Allocation fails at the first file, named or unnamed: `could not create the embedded-files directory <path>: File exists (os error 17)` on Linux (POSIX) |
| A directly built `EmbeddedFiles` targets a symbolic link to a directory | Writes through the link | Allocation fails at the first file: `could not open the embedded-files directory <path>`, with `ENOTDIR` on Linux (POSIX) |
| A directly built `EmbeddedFiles` targets a directory with mode 0o300, which the process cannot read | Writes the files | Allocation fails at the first file: `could not open the embedded-files directory <path>: Permission denied (os error 13)`, unless the process can bypass permission checks (POSIX) |
| A directly built `EmbeddedFiles` targets a relative directory, `files`, from a current directory that holds `files` | Resolves it against the current directory and writes `files/script.sh` | Allocation fails at the first file, named or unnamed, on every platform: `the embedded-files directory 'files' must be an absolute path`, and nothing is created |
| A directly built `EmbeddedFiles` targets a directory whose final component is `..`, such as `<dir>/files/..` | Writes a named file into `<dir>`, the directory `..` names, when `<dir>/files` exists, and when it is missing, fails at the write with `ENOENT` before it creates anything. Writes an unnamed file into `<dir>` in both cases: `mkstemp` collapses the `..` with `os.path.abspath` before it opens the file | Allocation fails at the first file: `path '<dir>/files/..' has '..' as its final component`, and nothing is created, not even a missing `<dir>/files` (POSIX) |
| A directly built `EmbeddedFiles` targets a directory whose path contains a NUL byte | Allocation fails: `RuntimeError: Could not write embedded file: lstat: embedded null character in path` for a named file, and the same with `open:` in place of `lstat:` for an unnamed one | Allocation fails at the first file, named or unnamed, with `the embedded-files directory '<path>': file name contained an unexpected NUL byte`, and nothing is created (POSIX) |
| A directly built `EmbeddedFiles` gets an unnamed file followed by a file whose `filename` is unsafe, such as `../escape.sh` | Reserves the unnamed file, then fails with `RuntimeError: Could not write embedded file: Embedded file filename '../escape.sh' must be a basename with no directory path components ...`, and the reservation stays in the directory. With a missing directory, fails at the unnamed file with `ENOENT` | Fails with `SessionError::EmbeddedFilePath` for the unsafe file before it creates a directory, reserves a file, or registers a symbol. With the unsafe file first, neither implementation creates a file or a directory |
| An unnamed file's generated name already exists | `mkstemp` retries with another name | Allocation fails with `SessionError::EmbeddedFile` whose source is `AlreadyExists`, and the existing file is unchanged |
| A cross-user `TempDir`, embedded-file write, or `chown_for_user` on Linux without the proc filesystem mounted | Sets the group and the mode | Fails with `SessionError::PathPermissions`, whose reason says that the proc filesystem must be mounted, and leaves the path's mode as it was. A cross-user `Session::with_config` fails the same way at its working directory |
| On POSIX other than Linux, a cross-user group and mode change on a path the process cannot read, such as a `TempDir` created under a `umask` that clears owner read | Sets the group and the mode | Fails with `SessionError::PathPermissions`, because the path is opened read-only, unless the process can bypass permission checks. This row was established on Linux, by running the open that other POSIX platforms use (`O_RDONLY \| O_NOFOLLOW \| O_NONBLOCK`, without `O_PATH`) on a mode-0o300 directory, which failed with `EACCES`, and Python's `chown` and `chmod` on the same directory, which succeeded |
| An embedded file without `data` | Has no counterpart: the model requires `data` (`DecodeValidationError` with `steps[0] -> script -> embeddedFiles[0] -> data:` and `Field required`) | `openjd_model::job::EmbeddedFile` has an optional `data`, which only a direct caller of the Rust API can leave out, because template validation rejects a file without it (`embedded file 'F' is missing 'data' field.`). Such a file is created empty when missing and otherwise keeps its contents. In a cross-user materialization it gets the session group and mode; off Linux that change opens the file read-only, so a file the process cannot read fails with `SessionError::EmbeddedFile`, unless the process can bypass permission checks |

The public writers, `write_embedded_file` and
`write_embedded_file_with_options`, correspond to Python's
`write_file_for_user(path, data, None)`. Rust rejects a path whose final
component is empty, `.`, or `..`, and a path that contains a NUL byte, before
it touches the disk. Python's `Path` drops a trailing `/` or `/.`:

| Path | Python 0.14.0 | Rust (POSIX) |
|------|---------------|--------------|
| `<dir>/missing/` | Creates a regular file `<dir>/missing` | `InvalidInput`, `embedded-file path '<dir>/missing/' has no file name`, and nothing is created |
| `<dir>/missing/.` | Creates a regular file `<dir>/missing` | `InvalidInput`, `embedded-file path '<dir>/missing/.' has no file name`, and nothing is created |
| `<dir>/missing/..` | `FileNotFoundError` (`ENOENT`) | `InvalidInput`, `embedded-file path '<dir>/missing/..' has no file name` |
| `/` | `IsADirectoryError` (`EISDIR`) | `InvalidInput`, `embedded-file path '/' has no file name` |
| `<dir>/a\0b`, or `<dir>/sub\0/file.txt`, with a NUL byte | `ValueError: open: embedded null character in path` | `InvalidInput`, `file name contained an unexpected NUL byte`, with no raw OS error, and nothing is created |

The public writers and `write_file_for_user` also diverge on a path that is
not a regular file, and on missing parent directories. Each row is from a run
of openjd-sessions 0.14.0 and the Rust writer on the same input:

| Path | Python 0.14.0 | Rust (POSIX) |
|------|---------------|--------------|
| A FIFO with no reader, which the process may write | The write blocks | Fails at once with `ENXIO` (`No such device or address (os error 6)` on Linux), because the open uses `O_NONBLOCK` |
| A FIFO with a reader | Writes the data into the FIFO and sets its mode to 0o600 | `InvalidInput`, `embedded-file path is not a regular file`; the reader receives nothing and the FIFO keeps its mode |
| A device, such as `/dev/null` | Writes the data into the device, then its `chmod` fails with `EPERM` (as root the `chmod` succeeds and changes the device's mode) | `InvalidInput`, `embedded-file path is not a regular file`, before anything is written |
| Missing parent directories | `FileNotFoundError` (`ENOENT`); nothing is created | Creates the missing parent directories, then writes the file |

The FIFO and device differences follow from the write open's `O_NONBLOCK` and
its regular-file check, the same open the materialization path uses. A FIFO
with no reader that the process may not write, such as one made with mode
0o444, fails the open at once with `EACCES` in both implementations, so it is
not a difference.

Python has no public `chown_for_user`. Its analog is the by-path change Python
applies to session files and directories, `chown_group` followed by
`os.chmod`. Each row is from a run of openjd-sessions 0.14.0's
`chown_group` and `os.chmod` and of the Rust `chown_for_user` on the same
input, on Linux, except where a cell says otherwise:

| Path | Python 0.14.0 | Rust (POSIX) |
|------|---------------|--------------|
| `<dir>/sub/..` | Changes `<dir>` | `Invalid path (error: path '<dir>/sub/..' has '..' as its final component)`; `<dir>` keeps its group and mode |
| `""` | Changes the current directory (`Path("")` is `.`) | `Invalid path (error: the path is empty)` |
| `.` or `./` | Changes the current directory | Changes the current directory |
| `<file>/`, a regular file named with a trailing `/` | Changes the file | Changes the file |
| A regular file or directory owned by the session user, when an unprivileged process user tries to change its group | `PermissionError: [Errno 1] Operation not permitted: '<path>'`; the path is unchanged | `SessionError::PathPermissions`; the reason includes the path owner's uid and the process user's uid and says only the owner or a privileged process can change the group; the path is unchanged |
| A path that contains a NUL byte | `ValueError: chown: embedded null character in path` | `Invalid path (error: file name contained an unexpected NUL byte)`, before any system call |
| A symbolic link to a regular file | Changes the group and mode of the file the link points to, from 0o600 to 0o660 with the session group | Refused with `ELOOP`, and the file keeps its group and its mode 0o600 |
| A symbolic link to a directory, also as `link/` or `link/.` | Changes the directory the link points to | Refused with `ELOOP`, and the directory keeps its group and mode |
| A FIFO | Changes it | `The path is neither a regular file nor a directory`, and its mode is unchanged |
| A socket | Changes it | On Linux, `The path is neither a regular file nor a directory`. Other POSIX platforms open the path read-only, which fails on a socket, so `chown_for_user` reports that open's error (the same flags fail with `ENXIO` when run on Linux). Its mode is unchanged either way |
| A device, such as `/dev/null` | As a user other than root, `PermissionError` (`EPERM`) from the group change. As root, changes the device's group and mode, for `/dev/null` and for a device node it creates | `The path is neither a regular file nor a directory`, also as root, and its mode is unchanged |

The final `..` is refused because the component before it can be a symbolic
link that the session user controls, so the directory `..` names is not one
that `O_NOFOLLOW` protects. A regular file named `file/` is accepted because
trailing markers are removed before the open; the kernel would otherwise
treat the trailing `/` as asking for a directory and fail with `ENOTDIR`.

In a cross-user session, the session user can write to the working
directory. It can rename the embedded-files directory, or replace a file in
it, at any time. Following a replacement would let the session user aim a
process-user write, ownership change, or mode change at a directory or file of
its choosing, and blocking on a FIFO would let it stall the worker. The Rust
implementation binds every operation to the anchored directory and to one
descriptor per file, and refuses a destination that is not a regular file. A
symbolic link at a file name is refused when the write opens it rather than at
allocation, because only the open is bound to the inode it writes.
Creating the directory, and refusing a symbolic link or an unreadable
directory at allocation, follow from opening the anchor there. They matter
only to direct callers of `EmbeddedFiles`, because the Python package does not
export `EmbeddedFiles` and both libraries' sessions pass a directory they
created. Refusing a relative directory, a NUL byte, or a final `..` in the
directory at allocation also matters only to direct callers, for the same
reason. Each generated name is 32 hexadecimal characters from a version 4
UUID. Only an existing file of that name collides with it, and refusing the
collision keeps that file unchanged.

The Python reference uses `O_NOFOLLOW` for the write itself, then performs
its POSIX ownership and mode changes by path. The Rust implementation keeps
the descriptor through those changes so a rename between the write and the
permission changes cannot redirect them. On Linux every cross-user mode
change goes through the `/proc/self/fd` descriptor alias, which needs the
proc filesystem to be mounted. The alias is needed because the permission
helper opens a metadata-only `O_PATH` descriptor, which `fchmod` refuses with
`EBADF`. Materialization of a file without `data` changes the mode through
that kind of descriptor too, one that `open_metadata_descriptor_at` opens.
Materialization of a file with `data` uses the `O_WRONLY` descriptor it wrote
through, which `fchmod` could take, yet it routes through the same
`chown_group_then_widen_by_descriptor` and uses the alias too. The
implementation uses `O_PATH` only on Linux. On other POSIX platforms the
permission helper opens the path read-only, even where the system defines
`O_PATH`, as FreeBSD and Android do, and uses `fchmod` on the descriptor,
which needs read permission on the path.

## End-of-Line Conversion

The `FEATURE_BUNDLE_1` extension adds the `endOfLine` field to embedded files:

| Value | Behavior |
|-------|----------|
| `AUTO` (default) | Platform-native line endings |
| `LF` | Force Unix line endings |
| `CRLF` | Force Windows line endings |

The conversion is applied after format string resolution, ensuring that expressions
that produce multi-line strings get consistent line endings.

## Integration with Runners

Environment and step scripts both use the full two-phase flow:
```
allocate_file_paths() → evaluate_let_bindings() → write_file_contents()
```

This is what makes `Env.File.*` / `Task.File.*` available to `let` bindings
while letting file `data` reference let-bound values. It is only possible
because `filename` is a plain string (2023-09 schema, not `@fmtstring`), so
path allocation never depends on `let` values.

## Wrap Environment File Path Caching

Wrap hooks (`onWrapEnvEnter`, `onWrapTaskRun`, `onWrapEnvExit`) may reference
the wrap environment's `Env.File.*` symbols. Unlike normal environment/step
scripts where each action invocation has a fresh `EmbeddedFiles` instance, wrap
hooks fire repeatedly (once per inner environment enter/exit, once per task) and
must present stable file paths across invocations.

### Design

The `Session` maintains a per-wrap-environment cache
(`wrap_env_file_records: HashMap<EnvironmentIdentifier, EmbeddedFiles>`):

- **First invocation (cache miss):** `allocate_file_paths()` allocates paths
  and writes empty files (unnamed) or validates filenames (named). The
  `EmbeddedFiles` instance is stored in the cache.
- **Subsequent invocations (cache hit):** `register_file_paths()` re-registers
  the previously allocated paths into the current action's symbol table without
  allocating new paths or creating files on disk.
- **Every invocation:** `write_file_contents()` is called AFTER
  `seed_wrapped_action_symbols()` so file `data` resolves against the post-lets
  symbol table. This means each invocation starts from the authored content,
  which may reference values that change between invocations.

### Ordering

The ordering at each wrap-hook dispatch site is:

```
register/allocate file paths → seed_wrapped_action_symbols (evaluates lets) → write file contents
```

This matches the standard two-phase flow (`allocate → lets → write`) and
ensures the wrap env's `let` bindings can reference `{{Env.File.*}}`.

### Eviction

The cache entry is removed unconditionally alongside other environment teardown
(the `environments.remove` and `environments_entered.pop` calls) in
`exit_environment`, before the exit script runs. This ensures the cache is
cleared even when the exit script fails, so a re-entered environment always gets
fresh allocations. The on-disk files are NOT deleted — they reside in the
session's files directory and are cleaned up with it at session end.

### `register_file_paths`

```rust
pub(crate) fn register_file_paths(&self, symtab: &mut SymbolTable) -> Result<(), SessionError>;
```

Iterates the previously allocated `FileRecord`s and sets each record's symbol
to its filename path in the symbol table. Does not allocate paths, create files,
or mutate `self.records`. Logs a "Reusing embedded file paths" message.
