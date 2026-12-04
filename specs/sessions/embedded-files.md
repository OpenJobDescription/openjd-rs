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

On POSIX, phase 1 first opens the embedded-files directory as the anchor that
every later file operation resolves beneath (see
[POSIX operations that reject symbolic links and directory replacement](#posix-operations-that-reject-symbolic-links-and-directory-replacement)),
unless the session supplied one. The directory is created if it does not
exist. A failure to create or open it is `SessionError::WorkingDirectory`
with the directory's path.

For each embedded file:

1. Determine the file path:
   - If `filename` is specified: it is a plain string per the 2023-09 schema
     (not `@fmtstring`) — use it literally, validate it as a
     safe single path component (see [Filename path-traversal defense-in-depth](#filename-path-traversal-defense-in-depth)),
     then join with `files_directory`. The file is opened in phase 2.
   - Otherwise: choose `files_directory / {random_hex}` and reserve it with an
     exclusive create. On POSIX the empty file is mode 0o600.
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
but does not create the file. Phase 2 opens the file beneath the directory
anchor.

### Filename path-traversal defense-in-depth

Per the 2023-09 spec (§6.1.1 `<Filename>`), an embedded file's `filename` must
be a plain basename with no directory pathing. The `openjd-model` crate
enforces this at template validation time by rejecting forward-slash (`/`)
and backslash (`\`) in the filename.

As a defense-in-depth check, the sessions layer re-validates the
filename in phase 1 before joining it to the target directory. The value
must be a single safe path component:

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
directory. The check requires both paths to be rooted; this holds because
`Session::with_config` absolutizes the configured session root (and
`EmbeddedFiles::new` documents that its directory must be absolute), so the
guard is unreachable in practice and acts as a fail-closed backstop rather than
a silently-assumed precondition. Lexical `..` handling is only sound for rooted
paths, so a relative path is rejected outright.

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
with `ELOOP` instead of redirecting a process-user write, ownership change, or
permission change outside the session directory. `O_NONBLOCK` keeps a FIFO
replacement from blocking the open. A FIFO is then rejected as non-regular.

The final component is not the only attacker-controlled name. A cross-user
session's working directory is group-writable, so the session user can rename
the `embedded_files` directory itself and replace it with a symbolic link.
`Session::with_config` opens the embedded-files directory immediately after
creating it, before any job-user code runs, and keeps that descriptor for the
session lifetime. Materialization resolves only the validated file name beneath
that descriptor with `openat`, so replacing the directory pathname cannot
redirect writes: the write goes to the original directory inode. Paths exposed
to job code can become stale after such a replacement. The job can lose access
to its own files, but the process cannot be made to write outside the intended
directory.
An `EmbeddedFiles` built directly with `EmbeddedFiles::new` has no session
anchor. Its `allocate_file_paths` opens the directory before it allocates any
path, so a replacement made after allocation, such as between the two phases,
cannot redirect phase 2 either. Directory-replacement protection is POSIX-only. Other
platforms open each embedded file by its full path.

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

For a named file with no `data`, phase 2 inspects the final component with
`fstatat(..., AT_SYMLINK_NOFOLLOW)`, which does not require read permission on
the file, so mode-000 regular files are preserved unchanged. An absent path is
created with the same exclusive `openat` flags as an unnamed file. If another
process creates the path between those calls, phase 2 re-inspects it: a
regular file is accepted and any other type is rejected. A symbolic link is
rejected in every branch.
Embedded-file destinations must be regular files. The shared permission helper
accepts regular files and directories; FIFO paths, sockets, and device files
are rejected.

The Python reference uses `O_NOFOLLOW` for the write itself, then performs
its POSIX ownership and mode changes by path. The Rust implementation keeps
the descriptor through those changes so a rename between the write and the
permission changes cannot redirect them.

## Phase 2: write_file_contents

For each allocated file:

1. Resolve the `data` format string against the (now let-binding-enriched) symbol table
2. Apply end-of-line conversion:
   - `AUTO` / `None`: platform-native (`\n` on POSIX, `\r\n` on Windows)
   - `LF`: force `\n`
   - `CRLF`: force `\r\n`
3. Open the destination beneath the directory anchor (POSIX) and write the
   resolved content. POSIX opens reject a symbolic link in the final
   component and keep the descriptor for all later operations.
4. Set owner permissions to 0o600, or 0o700 when `runnable` is true (POSIX)
5. If cross-user, set group ownership and widen permissions through the same
   descriptor

## Cross-User File Permissions

When a `PosixSessionUser` is set via `with_user()`:

The implementation keeps the securely opened file descriptor from the content
write and passes it to the same internal chown-then-widen implementation used
by `chown_for_user()`. The implementation:
1. Looks up the user's group GID
2. Applies the group change through the open descriptor without changing the owner
3. Widens group read/write permission through the same descriptor (and execute
   permission if runnable)

`chown_for_user()` and the shared `chown_group_then_widen()` entry point open
their path with `O_NOFOLLOW` and then run both operations on the resulting
descriptor. A restrictive `umask` can create a path without owner-read
permission. Linux uses `O_PATH` to open such paths without changing their
modes; other POSIX platforms open the path read-only, so the caller must
already hold read permission there. On Linux, `fchownat` with `AT_EMPTY_PATH`
changes the group through that descriptor, and the `/proc/self/fd/<fd>`
descriptor alias applies the final mode. That mode change requires the proc
filesystem to be mounted. Without it the operation fails with
`SessionError::PathPermissions` and no permission is widened. Other POSIX platforms use `fchown` and `fchmod`
on the opened descriptor. The ownership and mode operations stay bound to one
inode.

Each step fails closed: an open or group-ownership error aborts the sequence,
so permissions are never widened unless the path is a regular file or
directory whose group was set successfully.

The cross-user subprocess can read embedded files written by the session
process. A symbolic link cannot redirect ownership or mode changes made by
the process user.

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
