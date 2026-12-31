# Embedded Cross-User Helper Binary

> **Related**: The [cross-user execution](cross-user.md) document describes the overall
> cross-user design including the `SessionUser` trait, file ownership, and Windows
> support. This document focuses on the persistent helper binary that optimizes
> POSIX cross-user subprocess execution.

## Overview

Eliminate per-action `sudo -i` overhead by embedding a small helper binary in
the `openjd-sessions` crate. The helper is written to disk once at session start,
launched via `sudo -u job-user -i /path/to/helper --auth-token <TOKEN>`, and
persists for the session lifetime. All subprocess execution routes through it
over a stdin/stdout protocol, and every request carries a shared random
authentication token that the helper verifies before acting.

## Architecture

```
Session::with_config(user=job-user)
  │
  ├─ Generate auth_token = 22 chars from the 64-char URL-safe alphabet
  │    (128 bits of entropy, 6 bits per char via byte & 0x3F)
  │
  ├─ Create helpers directory in session working directory
  │    <session-root>/<8-char-name>/.helpers-<uuid>/
  │    mkdir 700, chown :job-user-group, chmod 750
  │
  ├─ Write helper binary with randomized name
  │    <session-root>/<8-char-name>/.helpers-<uuid>/h-<uuid>
  │    chmod 750, chown :job-user-group
  │
  ├─ Spawn: sudo -u job-user -i <session-root>/<8-char-name>/.helpers-<uuid>/h-<uuid> \
  │           --auth-token <TOKEN>
  │    (1 second login cost, paid once; token passed as CLI arg)
  │
  └─ Dup helper stdin fd → cancel_writer (for cancel_action and cancel handles
       from any thread)
       │
       └─ Helper process (running as job-user)
            ├─ Parses --auth-token from argv at startup
            ├─ Single BufReader on stdin shared between main loop and runner
            ├─ Main loop reads commands, verifies token, dispatches to runner
            ├─ Runner uses poll(2) to multiplex stdin (cancel) + child stdout;
            │  each cancel command must also carry the token
            ├─ Sends exit code when child exits
            └─ Returns to main loop for next command

session.enter_environment(...)   ─── stdin JSON (+token) ──→ helper ──→ fork/exec onEnter
session.run_task(...)            ─── stdin JSON (+token) ──→ helper ──→ fork/exec command
session.cancel_action(...)       ─── cancel_writer (+token) ──→ helper stdin ──→ killpg child
  (before Run: held by the run gate, then sent after Run through the helper's stdin)
session.cleanup()                ─── {"shutdown":true, "token":...} ──→ helper exits
```

With `retain_working_dir` set, `session.cleanup()` sends nothing; session.md
§ Drop safety net, item 4, says when the helper then ends.

## Embedded Binary

The helper is a small Rust binary (~425KB) compiled for the target platform
and embedded in the `openjd-sessions` crate using `include_bytes!`:

```rust
const HELPER_BINARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/openjd_helper"));
```

At session start, a restricted helpers directory (`.helpers-<uuid>`) is
created inside the session working directory. The helper binary is written
there with a randomized name (`h-<uuid>`), preventing the job user from
predicting or tampering with the binary path.

### POSIX permissions

The directory starts at 0o700, then group ownership is set to the job
user's group, then permissions are widened to 0o750 (owner rwx, group
r-x). The helper binary inside is chmod'd 0o750 with the same group. The
job user can traverse and execute but cannot write or delete.

Both the chown-then-widen steps go through `chown_group_then_widen()` in
`embedded_files.rs`, which fails closed: a failed group lookup, chown, or
chmod aborts session construction with `SessionError::PathPermissions`, and
the 0o750 widen never happens without the group set.

### Windows permissions

On Windows, the session working directory's DACL grants the session user
Modify access so that job actions can write files into it. Without
additional protection, the helpers directory and the helper binary would
inherit that Modify ACE and the job user could overwrite the helper —
a session-user → process-user escalation path.

To prevent this, both the helpers directory and the helper binary are
given a **protected DACL** (the `PROTECTED_DACL_SECURITY_INFORMATION`
flag, via `SetNamedSecurityInfoW`) that severs inheritance from the
parent. The DACL contains only:

- Process user → Full Control (inheritable to children)
- Session user → Read & Execute (`FILE_GENERIC_READ | FILE_GENERIC_EXECUTE`
  = `0x1200A9`; no `FILE_WRITE_DATA`, `FILE_APPEND_DATA`, `DELETE`, or
  `FILE_DELETE_CHILD`, inheritable to children)

The binary's own DACL is set separately (not just inherited from the
directory) as defense-in-depth — if the directory's DACL is later
weakened by any means, the binary's own protected DACL still refuses
session-user writes.

This is implemented in `win32_permissions::set_permissions_protected`,
a Rust-only variant of the Python-compatible `set_permissions` that
mirrors the Python API's non-protected behavior.

## Authentication Token

Every helper invocation is scoped to a random per-session token that the
session generates, passes to the helper once on the CLI, and includes in
every subsequent request JSON. The helper verifies the token on every
command and refuses anything it does not recognise.

### Why

The pipe-based IPC alone provides no authentication: any process that can
write to the helper's stdin can execute arbitrary commands as the job user.
Pipe inheritance, the randomized binary path, and the token provide
defense-in-depth against file descriptor leaks, accidental pipe
sharing, and future refactors that might expose the helper's stdin more
broadly.

### Token properties

- **Generated on the session side**, fresh for each helper process, with
  no meaning after that helper exits.
- **128 bits of entropy**, rendered as a 22-character ASCII string drawn
  from a fixed 64-character URL-safe alphabet:

  ```
  ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_
  ```

  Each character is produced by drawing a byte from the OS CSPRNG
  (`getrandom::fill`) and indexing via `byte & 0x3F`. A 64-element
  alphabet makes this uniform without rejection sampling, and each
  character contributes exactly 6 bits of entropy (22 × 6 = 132 bits of
  capacity, ≥ 128 used).
- **Alphabet chosen to be drop-in safe** anywhere the token might appear
  — argv, JSON, log lines, filenames — with no `+` / `/` / `=` /
  whitespace / quoting concerns. It matches URL-safe Base64 without
  padding, but it is used as a character set, not as an encoding; there
  is no decode step.
- **Never logged.** Log lines that would otherwise include the token
  substitute the literal string `<redacted>`.

### Transport to the helper

The token is passed to the helper once as the `--auth-token <TOKEN>` CLI
option:

- POSIX: `sudo -u <user> -i <helper_path> --auth-token <TOKEN>`. `sudo -i`
  forwards the trailing arguments to the helper's argv.
- Windows: `[helper_path, "--auth-token", <TOKEN>]` is passed to
  `win32::spawn_as_user_with_stdin` as the argv.

The helper runs as the job user, and on both platforms process argv is
visible only to that same user — so the token is not disclosed beyond
the existing trust boundary.

If `--auth-token` is missing or malformed, the helper exits immediately
with a nonzero status and a one-line error on stderr, without producing
any JSON.

### Presence in every request

Every JSON object the helper accepts must include a `"token"` field whose
value is the exact 22-character string the helper received on the CLI.
This applies to run commands, cancel commands, and shutdown.

### Verification

The helper compares the incoming token against its own copy in constant
time to avoid timing side-channels. The comparison is hand-rolled (length
check first, then XOR across equal-length bytes, OR into an accumulator,
check zero at the end) rather than pulling in a new dependency; the
helper binary size budget is tight, and the primitive is ~6 lines. The
token's fixed length also means the length check reliably rejects
malformed input before the byte comparison even runs.

On mismatch or missing token, the helper sends
`{"error":"invalid token"}` on stdout and ignores the rest of the request.
The current run (if any) is not cancelled: a cancel command with a bad
token cannot be used as an unauthenticated cancel primitive.

Mismatch handling is "log and ignore," not "exit," for two reasons:

1. The session may have sent a malformed request while a legitimate run is
   in flight; exiting would turn a request-level bug into a session-fatal
   one.
2. Forcing the helper to exit on bad input would let any party with write
   access to the pipe crash the helper — a cheap denial of service.

## Wire Protocol

Newline-delimited JSON over stdin (commands) and stdout (responses). Every
command object MUST include `"token"` set to the value the helper received
from `--auth-token`; the helper refuses objects that lack it or carry the
wrong value. Responses do not carry the token — they travel on a pipe the
helper itself owns, and the session doesn't need to authenticate the
helper (it spawned it).

### Commands (stdin → helper)

```json
{"token": "<TOKEN>", "command": "bash", "args": ["-c", "echo hello"], "env": {"PATH": "/usr/bin"}, "cwd": "/sessions/abc"}

{"token": "<TOKEN>", "cancel": "NOTIFY_THEN_TERMINATE", "notifyPeriodInSeconds": 5}

{"token": "<TOKEN>", "cancel": "TERMINATE"}

{"token": "<TOKEN>", "shutdown": true}
```

`<TOKEN>` is the literal 22-character ASCII string described in the
[Authentication Token](#authentication-token) section; it is not a
placeholder for some other encoding.

### Responses (helper → stdout)

```json
{"pid": 1234}

{"out": "hello"}

{"exited": 0}

{"error": "No such file or directory"}

{"error": "invalid token"}
```

Only one command runs at a time. The protocol is implicitly sequential:
send a command, read responses until `exited` or `error`, then send the next.

### Request size limits

The helper reads each request line through `read_request_line`
(`helper/src/request_line.rs`), which keeps at most a limit's worth of the
line, its newline included, and reads and drops the rest of a longer line
through its newline, a reader buffer at a time. So whatever is written to
its stdin, the helper holds at most one limit's worth of a line (its buffer
peaks under twice that while it grows), and the next read starts at the
next line. There are two limits:

| Where the line is read | Limit | Over the limit |
|---|---|---|
| Between commands, by `next_command` in `main.rs` (both platforms), and by the Windows stdin thread at all times | `MAX_REQUEST_LINE_LENGTH`, 8 MiB (8,388,608 bytes) | One response, `{"error":"stdin read error: request line is over the 8388608-byte limit"}`, and the line is skipped |
| By the Unix runner while its command runs, where only a Cancel is acted on | `MAX_RUN_TIME_LINE_LENGTH`, 4 KiB | The whole line is dropped with no response, as a line that isn't a command is, even when its first 4 KiB is a valid command. The session ends the action at any `error` response, and the command is still running. |

A Run request carries the command, its arguments and its whole environment,
so the 8 MiB limit is set by what an OS lets a process start with:

- Linux takes at most 6 MiB of arguments and environment together: a
  quarter of the stack limit, capped at 6 MiB, so 2 MiB at the usual 8 MiB
  stack and 6 MiB once the stack limit is 24 MiB or more (measured with
  `exec` on Linux 6.x: 2,097,152 bytes at `ulimit -s 8192`, 6,291,456 at
  65536 and at `unlimited`). It counts each string's bytes, its NUL and an
  8-byte pointer, and the same content in JSON costs no more unless it needs
  escapes, so 8 MiB leaves 2 MiB for escapes at the Linux ceiling. The
  helper runs under `sudo`, which sets the command's stack limit itself: in
  the cross-user test image (sudo 1.9.13, run with Docker's default limits)
  it is 8 MiB whatever the caller's, so a cross-user command there gets
  2 MiB unless sudoers sets `rlimit_stack` to a larger number.
- macOS takes 1 MiB (`ARG_MAX`, arguments and environment together), which
  fits even if every byte became a six-byte `\u00XX`.
- A Windows command line is at most 32,767 UTF-16 units, at most 96 KiB of
  UTF-8. Windows sets no limit on the size of the environment block, so on
  Windows this limit is what bounds the environment.

The helper parses a request it has read into `serde_json::Value` and then
into the command, and the OS start copies the arguments and environment
again, so a request costs more memory than its line. A request near the
limit made of millions of empty strings peaks at about 26 times its line
(about 210 MiB for 600,000 empty environment entries); one made of a few
large strings, about twice.

The session checks each request against `MAX_REQUEST_LINE_LENGTH` before it
writes it (`encode_request_line`, used by `send_command` on both platforms),
so the helper never sees a request it would reject for its size. A Run over
the limit is not written, and the action fails to start with
`SessionError::SubprocessStart`, whose message gives the size of the request,
the limit, and the sizes of the two parts that can be large, the command
with its arguments and the environment (the rest is the `cwd`, the token and
the field names):

```
Failed to start subprocess 'echo': the request to the cross-user helper is 8388609 bytes, over its limit of 8388608 bytes: the command and its arguments take 8388528 bytes, and its environment of 1 variable takes 9 bytes
```

The sizes are of the JSON sent, escapes included. Any other command over
the limit is a `SessionError::HelperCommunication` with the first part of
that message; the session's Cancel and Shutdown lines are under 150 bytes.
Since nothing is written, the helper stays ready for the session's next
action, such as the environment's onExit.

## Helper Implementation

### Critical design: child stdin isolation

The helper spawns child processes with `stdin(Stdio::null())`. This prevents
child processes (especially interactive shells like `bash`) from consuming
cancel commands intended for the helper. Without this, a script like
`trap 'exit 0' SIGINT; bash; sleep 300` would have the inner `bash` read
cancel messages as shell input, and the helper would never see them.

### Critical design: shared stdin reader

The main loop and runner **must share the same `BufReader`** on stdin. If they
use separate readers, buffering conflicts cause cancel commands to be consumed
by the main loop's buffer and never seen by the runner's poll loop.

The runner also checks `stdin_buf.buffer().is_empty()` before calling `poll(2)`
to handle data already buffered by the main loop's read.

```rust
// src/helper/main.rs
fn main() {
    // Parse --auth-token from argv. Exit immediately on missing/malformed.
    // Token is a 22-char ASCII string from the URL-safe alphabet.
    let expected_token: [u8; 22] = parse_auth_token_arg_or_exit();

    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());

    // next_command reads a line capped at MAX_REQUEST_LINE_LENGTH (see
    // Request size limits), parses it, and answers a line it can't use with
    // an error response. None at end of input.
    while let Some(cmd) = next_command(&mut reader, &mut send_reply) {

        // Every command must carry the shared token. Bad token → log and skip.
        if !constant_time_eq(cmd.token_bytes(), &expected_token) {
            send(&Response::Error { error: "invalid token".into() });
            continue;
        }

        match cmd {
            Command::Run(run) => {
                // Pass the SAME reader AND the expected token to run_command;
                // cancel commands read during the run are verified the same way.
                match runner::run_command(&run, &mut reader, &expected_token) {
                    Ok(code) => send(&Response::Exited { exited: code }),
                    Err(e) => send(&Response::Error { error: e }),
                }
            }
            Command::Shutdown => break,
            Command::Cancel(_) => {} // only meaningful inside run_command
        }
    }
}
```

### Runner: poll(2) for concurrent stdin + child stdout

```rust
// src/helper/runner.rs
fn run_command(
    cmd: &RunCommand,
    stdin_buf: &mut BufReader<StdinLock>,
    expected_token: &[u8; 22],
) -> Result<i32, String> {
    let mut child = Command::new(&cmd.command)
        .args(&cmd.args)
        .envs(&cmd.env)
        .current_dir(&cmd.cwd)
        .stdin(Stdio::null())                       // prevent child from consuming cancel messages
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .pre_exec(|| { dup2(1, 2); Ok(()) })  // merge stderr → stdout
        .process_group(0)                       // new process group for tree kill
        .spawn()?;

    send(&Response::Pid { pid: child.id() });

    let mut child_buf = BufReader::new(child.stdout.take().unwrap());
    let mut child_killed = false;
    let mut command_exit = None;   // the direct command's status once it has exited
    let mut stdout_done = false;   // child output reached EOF or hung up

    loop {
        // The direct command and its output can finish in either order. Output EOF
        // does not terminate the command; command exit starts a bounded 5-second
        // output drain. A notify period still pending when the action ends continues
        // on a detached thread.
        if command_exit is Some && (stdout_done || drain deadline passed) {
            if escalation pending { spawn_detached_escalation(child_pgid, deadline) }
            framer.finish(); return command_exit.code();
        }
        // Check BufReader buffer before poll — data may be buffered from main loop
        let stdin_has_buffered = !stdin_buf.buffer().is_empty();
        // Poll timeouts: 100ms after a kill, the remaining escalation/drain deadline,
        // otherwise 50ms so the direct command's exit is noticed without an fd event.
        // After EOF only stdin is polled, so cancels still reach a running command.
        if !stdin_has_buffered { poll(if stdout_done { [stdin_fd] } else { [stdin_fd, child_fd] }, timeout); }

        // Cancel on stdin → parse, verify token, then killpg(child_pgid, signal).
        // A cancel with a bad token is dropped (send {"error":"invalid token"})
        // so an attacker with write access to the pipe cannot unauthenticatedly
        // cancel a running action.
        if stdin ready { read line capped at MAX_RUN_TIME_LINE_LENGTH, parse Command::Cancel(sig), verify token, killpg, child_killed = true }

        // Direct command output → send {"out": line}; EOF/HUP → flush the partial
        // line and set stdout_done. The loop keeps waiting for command exit.
        if child ready { read line, send }

        // After a hard kill: reap, killpg the group, drain, return. Otherwise, including
        // after a notify, record the direct command's exit and arm the 5-second drain
        // deadline; the remaining group keeps its notify period.
        if child exited { command_exit = Some(status); arm drain deadline }
    }
}
```

Key details:
- `stdin(Stdio::null())` prevents child processes from reading cancel messages
- Checks `stdin_buf.buffer()` before `poll(2)` to handle buffered data
- Polls the direct command independently of its output descriptor, so a background
  descendant that inherited stdout cannot hold the Action open
- After direct command exit, forwards output for at most 5 seconds, then returns the
  direct command's exit code and leaves descendants running for later Actions
- After output EOF, keeps polling stdin so a cancel still reaches a command that closed
  its output. EOF alone does not end the Action or kill the command; it keeps running
  until it exits, times out, or is canceled
- Passes a 50 ms timeout to `poll(2)` normally (100 ms after a kill, or less
  when a deadline is nearer; `poll_timeout_ms`), so the loop checks the direct command
  regularly even while a descendant holds stdout open or after output EOF, when the
  poll has no fd event to wake on. The helper sub-crate's
  `poll_timeout_is_50_ms_capped_by_the_nearest_deadline` test pins the computed values;
  the operating system can still resume the helper later under load
- A cancel needs no knowledge of whether the command has already exited: a hard kill
  is followed by the reap-drain-return path either way, and a notify leaves the group
  its period either way, so an exit the loop had not yet polled for when the cancel
  arrived is handled the same as one recorded before it
- A notify cancel leaves the remaining group its notify period whether the command
  exits in response or had already exited, and never holds the action open: the
  command's exit is recorded like any other exit, the action ends when the group closes
  stdout or at the 5-second drain deadline, whichever comes first, and a notify period
  still pending at that point is escalated to SIGKILL from a detached thread when it
  ends. Only a hard kill (`TERMINATE` or the escalation itself) is followed by an
  immediate reap, drain and return. This is the same rule as the
  same-user loop's `spawn_delayed_terminate` and the Windows runner's escalation.
  Delivery of a detached escalation depends on the helper still running at the
  deadline: a shutdown before then (what `Session::cleanup` sends) ends the thread with
  the process and leaves the group alone, as the same-user task does when its runtime
  is dropped. The Python reference's grace timer likewise kills the remaining group at
  a notify deadline that falls before its drain ends, and never after the action
  ended: `_on_process_exit` cancels the timer and `terminate()` is a no-op once `run()`
  cleared `_process`
- Checks `POLLHUP | POLLERR` for direct command stdout close
- Drains remaining buffered output before returning when the stream closes during the
  post-command-exit grace period
- Every cancel line read inside the runner is passed through the same
  constant-time token check the main loop uses. The Windows runner
  (`runner_win.rs`) receives already-validated `CancelMethod` values
  over its `mpsc::Receiver`, so token validation for it stays in
  `main.rs` where stdin is actually read.
- `runner_common.rs` holds the 5-second `OUTPUT_DRAIN_AFTER_COMMAND_EXIT` both runners
  use; a test in `subprocess.rs` pins it to the same-user `STDOUT_GRACE_TIME`.

### Windows runner: command exit and output in either order

`runner_win::run_command` reads the workload's stdout and stderr on two threads that
forward raw 8 KiB chunks over a bounded channel (`OUT_QUEUE_CHUNKS`); the runner
thread frames them into lines, so a trailing newline-less line can be flushed when the
action ends while a descendant still holds a pipe open. Its loop uses short receive
and sleep intervals while it checks output and command exit, services `cancel_rx` on
every iteration, and ends the action by the rules below. Rules 1 to 4 are also the Unix
runner's.

1. The loop's one `break` is taken after `child.try_wait()` has reported the direct
   command's exit, so the action ends with the command's exit code.
2. Both pipes reach EOF while the command is still running: the loop has nothing left
   to read and keeps polling the command and `cancel_rx`. EOF alone neither ends the
   action nor kills the command, which runs until it exits or a cancel arrives. The
   parent sends a cancel when the action times out.
3. The command exits after both pipes reached EOF: the action ends when the loop next
   polls the command.
4. The command exits while a pipe is still open, because a descendant inherited it:
   output is drained for at most `OUTPUT_DRAIN_AFTER_COMMAND_EXIT`. The action ends
   when both pipes reach EOF or at that deadline, whichever comes first, and reader
   threads still blocked on the descendant's pipe are detached.
5. A `TERMINATE` cancel kills the command's process tree. The loop then observes the
   command's exit as in rules 3 and 4.
6. A `NOTIFY_THEN_TERMINATE` cancel sends `CTRL_BREAK` and sets an escalation deadline
   at the end of the notify period, or kills the tree at once if the signal cannot be
   delivered. The loop kills the tree at the deadline if the action has not ended by
   then. The pending escalation is never dropped by the drain deadline and never holds
   the action open: when the action ends first, by rule 3 or 4, the escalation moves
   to a detached thread that kills the tree when the notify period ends, if the helper
   is still running then (see the Unix list above for the shutdown case). By then
   `run_command` has dropped its `Child`, so nothing pins the PID; a `None` root
   identity (creation time unreadable at spawn) skips that kill rather than walk
   whatever process holds the PID, as the same-user `spawn_delayed_terminate` does.

Every kill passes the command's creation time read at spawn as the root identity, so a
kill issued after the command exited still reaches its descendants (see subprocess.md
§ Root identity).

### Windows runner: Job Object kill-on-close

The Windows path uses a different mechanism for descendant cleanup
because `TerminateProcess` does not propagate to children, and POSIX-
style `killpg` has no direct equivalent.

At startup, `run_windows()` in `main.rs` creates a Windows
[Job Object][win-job] with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and
assigns the **helper itself** to it. Since Windows 8, every process
spawned by a job member is automatically associated with the job
(jobs can nest and a child inherits all of its parent's jobs by
default). This means every workload subsequently spawned by
`runner_win::run_command` is in the helper's job.

[win-job]: https://learn.microsoft.com/windows/win32/procthread/job-objects

When the helper exits — cleanly via `Shutdown`, abnormally via
`TerminateProcess`, or because the OS killed it for a memory limit —
the kernel closes the helper's last handle to the job, which fires
`KILL_ON_JOB_CLOSE` and terminates every workload still in the job.

This is the cleanup path on Windows. The
`kill_process_tree(child_pid, root_identity)` walk in `runner_win::handle_cancel`
handles the *cooperative* cancel case (`Cancel::Terminate` /
`NotifyThenTerminate`) and exists primarily so the runner can return a
prompt `exited` response to the session; the Job Object is what
guarantees no leaks on the *abnormal-exit* path. The walk validates
parent/child edges by creation time so a reused PID can't pull an
unrelated process into the tree (see
[subprocess.md](subprocess.md#process-tree-killing)).

`runner_win::run_command` also explicitly calls
`AssignProcessToJobObject(job, workload_handle)` after spawn. This is
redundant given the inheritance rule above, but provides defence in
depth: any future change that adds `CREATE_BREAKAWAY_FROM_JOB` to the
workload spawn flags would otherwise silently re-introduce the
descendant-leak failure mode. Re-assigning surfaces a clear
`AssignProcessToJobObject failed` error instead.

If `CreateJobObjectW` or `SetInformationJobObject` fails (e.g. in a
sandbox that forbids job-object operations), the helper logs a one-
line warning to stderr and continues without the guard. The helper
remains functional; it just loses the descendant-cleanup guarantee on
crash, matching the pre-Job-Object behaviour.

### Windows runner: executable resolution

Before spawning a workload, `runner_win::locate_executable` resolves
the command to an absolute path with `shutil.which` semantics via
`win32_which::locate_in` (a source file shared with the session
crate's same-user resolution — see [win32-locate.md](win32-locate.md)
"Shared search implementation"), searching `{cwd};{PATH}` with the
action's PATHEXT. PATH and PATHEXT are each selected from exactly one
source, chosen before searching: a key in the run command's env map
(case-insensitive) is used exclusively — the helper's own value is
never consulted, even when the search then finds nothing — and only
when the env map defines no such key at all does the helper use its
own environment, which is the target user's environment block, i.e.
the exact base environment the workload inherits in that case. This
matches the `.envs()` merge at spawn (an action-supplied value
overwrites the inherited one), so resolution always searches with what
the child actually sees, never a union of the two. Absolute paths pass
through unchanged. A not-found result — including a command whose
explicit extension is outside PATHEXT, e.g. `script.ps1` under the
default PATHEXT — is returned over the protocol as
`{"error": "Could not find executable file: <command>"}` (the same
message Python's `_locate_executable` raises), which the session maps
to `SessionError::SubprocessStart`.

Doing this inside the helper — as the target user — means executables
in directories only the target user can read resolve correctly, and
`CreateProcessW`'s legacy fallback search (application directory,
system directories, parent PATH) is bypassed. See
[win32-locate.md](win32-locate.md) for the full rationale and the
matching same-user resolution in the session process.

## Session Integration

### CrossUserHelper struct

```rust
struct CrossUserHelper {
    child: std::process::Child,
    stdin: BufWriter<std::process::ChildStdin>,
    async_reader: UnixAsyncHelperReader,  // async channel-based reader
    /// 22-char auth token shared with the helper. Included in every
    /// command sent over `stdin` and over the dup'd `cancel_writer`.
    auth_token: String,
}
```

Methods: `spawn`, `send_command`, `shutdown`, `auth_token`.

`spawn` generates the token (22 draws of `alphabet[byte & 0x3F]` over a
fresh 22-byte `getrandom` buffer), formats the helper argv as
`[helper_path, "--auth-token", <TOKEN>]`, and stores the string on the
struct. `send_command` takes the caller's serde_json body and merges
`"token"` into it before writing; callers cannot forget to include it.
`auth_token` exposes the string so the session can store it and include it
in the cancel commands it writes through the dup'd `cancel_writer` (which
doesn't go through `send_command`).

Reading is done via the `AsyncHelperReader` trait (see below).

### Cancel via dup'd stdin fd

At spawn time, the helper's stdin fd is `dup()`d into a separate `File` handle
stored as `Session.cancel_writer`, an `Arc<File>`. This allows `cancel_action`
and `SessionCancelHandle::cancel` to write cancel commands to the helper's
stdin from any thread, even while the helper struct is owned by a runner during
action execution. A failed dup fails session setup, so a session with a helper
always has this pipe.

This is the only dup the cancel paths use. Every `SessionCancelHandle` shares
the session's `Arc<File>` (`&File` implements `Write`), so getting a handle
can't fail. `run_via_helper` writes its own cancel commands (the timeout, a
bare token cancel, and a cancel held before Run) with `send_command`, through
the helper's own stdin, which the runner owns during the action. So no cancel
depends on a dup made after setup, which could fail when the process is out
of file descriptors. (If the runner and each handle took their own dup, a
failed one would leave a timeout, a bare token cancel, or a handle cancel
after Run with nothing to write, and the action would run to completion
while reported `Canceled`.) A test-only seam,
`Session::fail_cancel_pipe_dup_for_test` (feature `test-utils`), makes every
later dup of the pipe fail, so tests check that no cancel path needs one.

```rust
// In CrossUserHelper::spawn:
let raw_fd = child_stdin.as_raw_fd();
let dup_fd = nix::unistd::dup(raw_fd)?;
let cancel_writer = File::from_raw_fd(dup_fd);

// In Session::cancel_action (token is the helper's 22-char auth_token;
// method is the action's recorded cancel method). The action's run gate
// writes now if the helper has the action's Run command, and otherwise
// holds the cancel for run_via_helper (see "Cancel before Run" below):
run_gate.deliver_cancel(time_limit, || {
    if let Some(ref writer) = self.cancel_writer {
        let line = format!("{}\n", helper_cancel_line(token, method, time_limit));
        writer.write_all(line.as_bytes())?;  // one write per line
        writer.flush()?;
    }
});
```

The session stores the token string alongside the `cancel_writer` so the
cancel path doesn't depend on the helper struct (which may be moved into
a runner). The token is copied once at helper spawn and never mutated.
Because the alphabet excludes `"` and `\`, the token can be embedded
verbatim in the JSON literal — no escaping required.

### Choosing the cancel command

Every cancel command the session writes comes from one builder,
`cross_user_helper::helper_cancel_line(token, method, time_limit)`.
`cancel_action` and `SessionCancelHandle::cancel` call it with the caller's
`time_limit`; `run_via_helper`'s timeout and bare-token branches call it with
no `time_limit`; and `run_via_helper` calls it for a cancel held before Run
with that cancel's `time_limit` (see [Cancel before Run](#cancel-before-run)). It picks the wire method the way the same-user loop picks its
signal (`subprocess.rs`):

| Action's cancel method | Command |
|---|---|
| `Terminate` (including an action that declares no cancelation, and `run_subprocess`) | `TERMINATE`, whatever the `time_limit` |
| `NotifyThenTerminate { terminate_delay }` | grace = the smaller of `time_limit` and `terminate_delay` (`terminate_delay` alone without a `time_limit`), truncated to whole seconds; `TERMINATE` if that is 0, else `NOTIFY_THEN_TERMINATE` with that many seconds |

`notifyPeriodInSeconds` is a whole number of seconds, so a grace under one
second (a sub-second `time_limit`, or `Some(0)`) gives `TERMINATE`: truncating
never extends the grace past the caller's bound. The same-user loop keeps the
sub-second grace (it notifies and kills after the exact `Duration`), which the
wire can't express.

The method is the one `runner::cancel_method_for_action` resolves for the
action that will run, recorded in the shared cancel state once any wrap hook
has been applied. The session resolves it against the action's symbol table
before the script's `let` bindings, and the runner after them. They agree for
every cancelation a template can declare, because validation keeps
cancelation fields at template scope; a job built through the API whose
cancelation refers to a `let` binding fails to resolve in the session and gets
the command below. When no method is recorded because it failed to resolve,
a cancel after Run from `cancel_action` or the handle passes the builder a `NotifyThenTerminate` whose
grace is the `time_limit`, or `DEFAULT_CANCEL_NOTIFY_PERIOD_SECS` (5) without
one; so a `time_limit` under one second gives `TERMINATE`. A cancel that lands
before the method is recorded is also before Run, so the run gate holds it and
`run_via_helper` builds its command from the runner's method (below).

### Cancel before Run

The helper applies a cancel only while it runs a command. With no command
running, the Unix helper reads a cancel line and drops it (`helper/src/main.rs`
`run_unix`); the Windows helper's stdin thread queues it, and the next Run
applies it (`run_windows`, `runner_win.rs`). `cancel_action` and
`SessionCancelHandle` find an action as soon as it registers, which is before
`run_via_helper` writes the Run command, so a cancel in that window was lost on
Unix. Each action registers a
`cross_user_helper::HelperRunGate`, which orders these cancels against Run
under one lock:

- `cancel_action` and the handle call `HelperRunGate::deliver_cancel`. Once
  Run is written, it writes their command at once. Before that, it holds the
  cancel's `time_limit` and writes nothing; a later cancel before Run
  replaces it, as the same-user loop reads only the watch channel's latest
  value.
- `run_via_helper` calls `HelperRunGate::start_run`, which writes Run and
  then the held cancel, if any, before it releases the lock. That command is
  `helper_cancel_line(None, config.cancel_method, time_limit)` (`send_command`
  adds the token), the
  runner's method with the held `time_limit`, which is what the same-user
  loop applies. It goes through the helper's own stdin (`send_command`). If
  that write fails, the action isn't failed: the run loop goes on reading
  the helper's responses.

So every one of these cancels follows Run in pipe order, and it is written
once: by the canceller or by `run_via_helper`, never both. As on the same-user
path, which spawns the process and then signals it, the action starts and is
then cancelled by its own method. Refusing to send Run would also stop the
work, but the action would then end without starting, unlike same-user.
`run_via_helper` counts a held cancel as delivered: it alone makes the exit
`Canceled` (a guard, since the session's cancellers have already sent the
watch value), and neither the timeout nor the token branch sends a second
command. The canceller sends the watch value before it writes or holds the
command, and cancels the token last, so a helper that kills the process and
reports its exit at once still has the exit classified `Canceled`, and the
token branch still sees the watch has fired. Each cancel command is one
write of a whole line, so on Unix (a write under `PIPE_BUF` is atomic) two
cancel commands written at the same moment (a handle and the timeout or
token branch, which write through the helper's buffered stdin and flush
it after each command) don't interleave. The lock also keeps a cancel line out of the middle of a Run line
longer than the pipe's atomic write size. Each action has its own gate, so a
held cancel for an action whose Run is never written (its setup failed) is
dropped with it. The gate isn't closed when the action ends: a cancel that
lands after the action exits is written to a helper with no command running,
as before (dropped on Unix, queued for the next Run on Windows). Only a
session with a helper uses the gate; a same-user session writes a
test-injected cancel pipe at once.

A test-only hook (`Session::set_before_helper_run_hook_for_test`, feature
`test-utils`) runs right before `start_run` takes the lock, so a test can
cancel in this window deterministically.

A test-only `#[path]` include of `helper/src/protocol.rs` (as for
`framer.rs`) parses every command the builder produces with the helper's own
`Command` deserializer.

### Timeout

Action timeouts use `tokio::time::sleep` in a `select!` branch within the
async `run_via_helper`. When the timeout fires, a cancel command is written
to the helper's stdin with `send_command`. No OS thread needed.

The `select!` is `biased`, with the token cancel and timeout branches ahead of
the helper's responses, as in the same-user loop (see
[subprocess.md § Why `biased` in select!](subprocess.md#why-biased-in-select)).
While the command writes output faster than the loop handles it, the reader
thread keeps a response queued, so a response is ready on every poll, and a
branch polled after the responses would not run until the output stopped
(`timeout_fires_while_output_floods`, `bare_token_cancel_fires_while_output_floods`).
Each response `next_response` returns charges the task's cooperative budget,
so the task still yields, and when it is polled again the token and timeout
branches are checked first. When both are ready on one poll, the token cancel is handled first
(`token_cancel_comes_before_a_timeout_due_at_the_same_poll`).

Before the timeout or token branch writes its cancel command, it handles the
responses already queued (`HelperResponses::handle_queued`): as many as
`AsyncHelperReader::queued_responses` counts at that moment, plus one more,
which is a response that arrived since or the helper's closed stdout. If they
include the command's `exited`, the helper runs no command; if the helper's
stdout has closed, the helper has exited and can't take a cancel (on POSIX
the command may still run, see
[Helper exit during an action](#helper-exit-during-an-action)). Either way no
cancel is written and the action ends there: `Timeout` or `Canceled`, with the
exit code when there is one, as the same-user loop classifies a timeout or
cancel that comes due with the exit. This keeps a cancel from reaching an idle
helper, which the Windows helper would apply to its next Run (see
[Cancel before Run](#cancel-before-run)). Otherwise the cancel is written after
that output. The count is fixed when the branch fires, so a command that keeps
writing delays its cancel by at most the output already queued, and the drain
stops at `PRE_CANCEL_RESPONSE_LIMIT` (1024) responses, so an `exited` queued
behind more output than that is not seen and the cancel is written
(`the_pre_cancel_drain_stops_at_its_limit`). The reader thread's channel is
unbounded, so when each response costs more to handle than the helper takes to
write it (a slow log callback, for example), the queue grows during a flood.
The cancel is then written once the task next polls the timeout, after at most
one cooperative budget's worth of responses (128 on tokio) and the drain
(`real_reader_flood_writes_the_timeout_cancel_on_time` checks it is within
500 ms with a 20 µs cost per response); a slower log callback makes that
proportionally later. The action ends once the queued output before the
command's `exited` has been handled. A cancel can
still reach an idle Windows helper when the command exits after the count is
taken and before the helper reads the cancel, and through a late
`cancel_action` / `SessionCancelHandle` (below).

### External cancel token

A cross-user action can also be canceled through the session-wide
`SessionConfig.cancel_token` with a bare `token.cancel()`, rather than through
`cancel_action` / `SessionCancelHandle`. Each action's token is a child of it.
`run_via_helper` takes the per-action
`CancellationToken` and awaits it in its own `select!` branch, ahead of the
timeout and the helper's responses, mirroring the same-user loop. When that branch fires, unless the responses already queued
end the action (see [Timeout](#timeout)), it writes a cancel command to the
helper's stdin with `send_command` (which adds the token), built from the
action's configured cancel method and no
`time_limit`, as the timeout branch does (see
[Choosing the cancel command](#choosing-the-cancel-command)): `TERMINATE` for a `TERMINATE` action, `NOTIFY_THEN_TERMINATE`
with the declared grace period otherwise, which is what the same-user loop
applies for a token cancel. The exit is classified `Timeout` if the timeout
fired, otherwise `Canceled` when the watch channel fired, the token is
cancelled, **or** a cancel held before Run was written.

`run_via_helper` itself sends at most one cancel command per action, whichever
of the timeout, a bare token cancel and a cancel held before Run comes first. As in the same-user loop,
the timeout branch is disabled once a cancel has been delivered, so a cancel
whose grace period outlasts the timeout still ends `Canceled`, and a later
token cancel doesn't follow a timeout with a second command (which would reset
the helper's escalation deadline). Once Run is written, `cancel_action` /
`SessionCancelHandle` always write their own command, so a later handle cancel
can still shorten or reset the helper's deadline; before Run the gate keeps only
the latest one.

`cancel_action` / `SessionCancelHandle` fire the watch channel and write the
pipe command (or have the run gate hold it) before canceling the token, so the token branch
checks `cancel_request_rx.has_changed()` and skips a second write when the
watch channel already delivered — only a bare token cancel reaches the helper
through this branch.

### Helper exit during an action

The helper can exit while it runs a command without sending the command's
`exited` response, so its stdout closes first. A final line with no newline,
under `MAX_RESPONSE_LINE_LENGTH` bytes (the helper's `fit_out_payload` keeps
each `out` response, newline included, within that size), is a helper that
exited while it wrote a response. The reader thread
(`relay_helper_responses`, shared by both platforms) sends it if it parses as
a whole response, and otherwise drops it and ends the stream as at EOF. When
the timeout has fired or a cancel was requested (the same three conditions as
an `exited` response: the watch channel, the token, or a cancel held before
Run and written after it), `run_via_helper` classifies the action as an
`exited` response would,
`Timeout` before `Canceled`, through `subprocess::stop_requested_state`, which
the same-user loop uses too. The
result has no exit code and keeps the output read so far, and the session
logs a warning that the helper exited during the cancel or timeout. The stop
was asked for, so the closed pipe is not reported as a helper failure.

The helper's exit does not end the command on every platform:

- **Windows**: the helper's Job Object (`KILL_ON_JOB_CLOSE`, see
  [Windows runner: Job Object kill-on-close](#windows-runner-job-object-kill-on-close)) terminates
  the command when the helper exits. Creating the job is best-effort, and a
  helper without one leaves the command running.
- **POSIX**: the runner starts the command in its own process group
  (`process_group(0)` in `helper/src/runner.rs`) and sets no parent-death
  signal, so the command keeps running after the helper exits, including
  through the rest of a `NOTIFY_THEN_TERMINATE` grace period.

This differs from the Python reference, which has no helper. It reports
`CANCELED` or `TIMEOUT` only after the process it started has exited, and
always with that process's exit code.

With no timeout and no cancel, closed stdout is a helper failure:
`SessionError::HelperCommunication("Helper process closed stdout unexpectedly")`.

The session doesn't restart the helper in either case (see
[Resolved Decisions](#resolved-decisions)).

### Helper ownership during actions

The helper struct is moved to runners via a take/give-back pattern to avoid
borrow conflicts with `&mut self` on Session:

```rust
// In Session::enter_environment:
let mut runner = EnvironmentScriptRunner::new(...)
    .with_helper(self.helper.take().unwrap())
    .with_helper_run_gate(run_gate);  // from cancel.set_action

let result = self.drive_action(runner.enter(...), &mut rx, &id).await?;

self.helper = runner.take_helper();
```

### Async helper I/O

Helper stdout is read asynchronously so that `drive_action`'s `select!` loop
can process `ActionMessage`s (progress, status, env vars) in real-time while
the helper runs. Without this, `openjd_progress:` and other messages would be
buffered until the action completes.

Both platforms use a reader thread + `tokio::sync::mpsc` channel:

```rust
trait AsyncHelperReader: Send {
    fn next_response(&mut self) -> NextResponseFuture<'_>;
    // rx.len(): responses queued now.
    fn queued_responses(&self) -> usize;
    // rx.try_recv(): Ready(response), Empty, or Closed (stdout closed).
    fn try_next_response(&mut self) -> QueuedResponse;
}

struct UnixAsyncHelperReader {
    rx: tokio::sync::mpsc::UnboundedReceiver<Result<Value, SessionError>>,
    _thread: Option<JoinHandle<()>>,
}

impl UnixAsyncHelperReader {
    fn new(stdout: ChildStdout) -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let thread = std::thread::spawn(move || relay_helper_responses(stdout, &tx));
        Self { rx, _thread: Some(thread) }
    }
}
```

`relay_helper_responses` is the thread body on both platforms. It reads
the pipe a line at a time, sends each whole line as a parsed response (or a
parse error), and sends an error for a line of `MAX_RESPONSE_LINE_LENGTH`
bytes or more and skips it. A final line with no newline is handled as
[Helper exit during an action](#helper-exit-during-an-action) describes.

The reader thread performs blocking I/O on the anonymous pipe. The async code
receives from the channel with `.recv().await`, which yields to the tokio
runtime when the channel is empty or the task's cooperative budget is spent.
`run_via_helper` also takes the responses already queued without waiting,
before it writes a timeout or token cancel (see [Timeout](#timeout)). This allows `drive_action`'s `select!` loop to
interleave message processing naturally.

Windows uses the same thread body (`WindowsAsyncHelperReader`) over its
anonymous pipe, preserving the same security model as `std::process::Stdio::piped()`.

### Async `run_via_helper`

`run_via_helper` is an `async fn` that reads from the `AsyncHelperReader` and
handles timeouts via `tokio::time::sleep` in a `select!` branch:

```rust
async fn run_via_helper(
    helper: &mut dyn AsyncHelper,
    config: &SubprocessConfig,
    filter: &mut ActionFilter,
    session_id: &str,
    message_tx: UnboundedSender<ActionMessage>,
    run_gate: Option<&HelperRunGate>,
    cancel_token: &CancellationToken,
) -> Result<SubprocessResult, SessionError> {
    // Run, then any cancel held for it (see "Cancel before Run").
    match run_gate {
        Some(gate) => gate.start_run(
            helper,
            |h| h.send_command(&cmd),
            // send_cancel_command(h, &config.cancel_method, limit, ..):
            // helper_cancel_line(None, ..) sent with h.send_command; a
            // failure is logged, not returned.
            |h, limit| { /* ... */ Ok(()) },
        )?,
        None => helper.send_command(&cmd)?,
    }

    let timeout_fut = match config.timeout {
        Some(d) => tokio::time::sleep(d).boxed(),
        None => futures_util::future::pending().boxed(),
    };
    tokio::pin!(timeout_fut);

    loop {
        tokio::select! {
            // Cancel and timeout before the responses (see "Timeout").
            biased;
            // The reader future is dropped before a branch body runs, so
            // these bodies can call send_command on the helper.
            _ = cancel_token.cancelled(), if !token_seen => {
                // bare external token cancel, unless the watch channel
                // already fired: responses.handle_queued(..) (see
                // "Timeout"), returning if they end the action, else
                // send_cancel_command(helper, ..)
            }
            _ = &mut timeout_fut, if !timed_out && !cancel_delivered => {
                // responses.handle_queued(..), returning if they end the
                // action, else send_cancel_command(helper, ..)
            }
            resp = helper.async_reader().next_response() => {
                // responses.handle(resp, ..):
                // process pid/out/exited/error, feed through ActionFilter;
                // classify Timeout if the timeout fired, else Canceled when
                // the watch channel fired, the token is cancelled, OR a
                // cancel held before Run was written. Closed stdout (None)
                // is classified the same way, with no exit code, and is a
                // HelperCommunication error only when neither happened.
            }
        }
    }
}
```

No `block_in_place` or `spawn_blocking` needed — the function is fully async.

### Routing

All action methods route through the helper when available:
- `Session::run_subprocess` — checks `self.helper.is_some()`, calls `run_subprocess_via_helper`
- `EnvironmentScriptRunner::enter/exit` — checks `self.helper.is_some()`, calls `run_via_helper`
- `StepScriptRunner::run` — checks `self.helper.is_some()`, calls `run_via_helper`

The existing per-action sudo path remains as fallback for non-helper sessions.

## Performance

| Metric | Current (sudo per action) | With helper |
|--------|--------------------------|-------------|
| First action startup | ~1.0s | ~1.0s (one-time) |
| Subsequent action startup | ~1.0s | ~1ms (pipe write) |
| 20-action session overhead | ~20s | ~1s |
| Binary write to disk | N/A | ~1ms (425KB) |

## Testing

All 13 cross-user tests in `tests/test_cross_user.rs` pass in the Docker
localuser container, validating the helper end-to-end:

```bash
cd ~/openjd-rs
docker build -t openjd-cross-user -f testing_containers/localuser_sudo_environment/Dockerfile .
docker run --rm openjd-cross-user
# test result: ok. 12 passed; 0 failed
```

Tests cover: basic execution, stdout streaming, notify-then-terminate cancel,
immediate terminate cancel, process tree kill, uid/gid verification,
env vars, env isolation, cleanup, permissions, and disjoint user rejection.

Additional token-focused tests added in `helper/tests/test_helper_protocol.rs`:

- **`test_helper_rejects_missing_auth_token_cli`** — spawn the helper with
  no `--auth-token` argument; expect a nonzero exit and a diagnostic on
  stderr, with no JSON on stdout.
- **`test_helper_rejects_missing_token_field`** — send a run command
  without a `"token"` field; expect `{"error":"invalid token"}` and no
  child spawn.
- **`test_helper_rejects_wrong_token`** — send a run command with the
  wrong token; expect `{"error":"invalid token"}` and that a legitimate
  request with the correct token afterwards still works (the helper stays
  alive, stream stays aligned).
- **`test_helper_cancel_rejects_wrong_token`** — start a long-running
  command with the correct token, send a cancel with the wrong token,
  verify the command is still running, then send a cancel with the
  correct token and verify the command exits.
- **`test_helper_happy_path_includes_token`** — the pre-existing echo /
  terminate / nonexistent-command tests updated to include the token on
  every request.
- **`test_helper_rejects_auth_token_without_value`** — `--auth-token` as
  the last argument exits with status 2, a one-line stderr message and no
  JSON.
- **`test_helper_rejects_non_unicode_argument`** and
  **`test_helper_rejects_non_unicode_auth_token`** — an unknown argument,
  or an `--auth-token` value, that isn't valid Unicode exits the same way. The helper reads its arguments
  with `std::env::args_os`, so no argument can make it panic.
- **`test_helper_runs_from_non_utf8_path`** (Unix except macOS) — the
  helper started through a path that isn't valid UTF-8 (its `argv[0]`)
  runs a command.

## Resolved Decisions

- **stderr**: Merged into stdout via `dup2(1, 2)` in `pre_exec`
- **Helper crash**: No restart. The action the helper was running fails with
  `HelperCommunication`, unless its timeout fired or a cancel was requested
  for it, in which case it ends `Timeout` or `Canceled` (see
  [Helper exit during an action](#helper-exit-during-an-action))
- **Signal forwarding**: `killpg` on child process group, matching non-cross-user path
- **Environment**: Job-user login env from `sudo -i` + per-action overrides
- **Stdin sharing**: Single `BufReader` shared between main loop and runner (critical for cancel)
- **Cancel mechanism**: Dup'd stdin fd on Session, writable from any thread
  and shared with every cancel handle; `run_via_helper` writes its own
  cancels through the helper's stdin
- **Authentication**: Random 128-bit per-helper token rendered as 22 ASCII
  characters from a 64-char URL-safe alphabet (direct `byte & 0x3F` draw,
  no rejection sampling, no encoder dependency); passed once via
  `--auth-token` CLI option, echoed on every request; verified in
  constant time; missing/bad token rejected without affecting the
  current run
- **Token transport**: CLI argv
- **Shutdown wire form**: `{"token":"...","shutdown":true}` object, so
  shutdown carries a token like every other command

## Build System

### Crate structure

```
openjd-sessions/
  Cargo.toml            ← build = "build.rs"
  build.rs              ← compiles helper, copies to OUT_DIR
  src/
    lib.rs              ← #[cfg(unix)] pub(crate) mod helper_binary;
    helper_binary.rs    ← include_bytes! + create_helpers_dir() + write_helper()
    session.rs          ← CrossUserHelper, run_via_helper, cancel_writer
    helper/
      Cargo.toml        ← standalone crate with [workspace] = {}
      src/
        main.rs         ← argv parse (--auth-token), shared stdin reader,
                          command dispatch with token verification
        protocol.rs     ← Command/Response serde types, token field
        runner.rs       ← poll(2) loop, child management, cancel with
                          per-command token check
```

### build.rs

Compiles the helper as a standalone binary via `cargo build --release`, with
`$OUT_DIR/h` as its target directory and `--target $TARGET`, except for a
Windows build whose `$TARGET` is the host, which leaves `--target` out. The
nested tree is inside the caller's, and on Windows its paths must stay under
the 260-character `MAX_PATH`, or `link.exe` fails with `LNK1104`. The short
directory name, and the missing target triple in every path of a host Windows
build, keep them there. Other builds keep
`--target`. With it, the caller's rustflags reach only the helper and not its build
scripts and proc macros (a Linux `-C target-feature=+crt-static` cannot build a
proc macro). Without `--target`, Cargo writes the binary to `release/`, or to
`$TARGET/release/` when a `build.target` in the Cargo configuration is the
host, so `build.rs` removes both before the build and takes the one the build
wrote. It removes an inherited `CARGO_BUILD_TARGET` for that build.
On non-unix targets, writes an empty placeholder so `include_bytes!` doesn't fail.

### Binary size

425KB with `opt-level = "s"`, LTO, strip, `panic = "abort"`.
Dependencies: serde, serde_json, nix. The token comparison is hand-rolled
(no `subtle` or similar crate) to keep the dependency set unchanged.

### Session-side dependencies

The session generates the token with the OS CSPRNG. `openjd-sessions`
already depends on `uuid` with the `v4` feature, which pulls in
`getrandom` transitively. The token generation uses `getrandom::fill`
directly on a `[u8; 22]` stack buffer, then indexes each byte
(`byte & 0x3F`) into the 64-char URL-safe alphabet to produce the final
22-char `String`. No `base64`, `rand`, or `subtle` crate is added.

### PyO3 integration

`include_bytes!` embeds the helper in the `.so` file. No separate binary
to distribute — extracted to session working directory at runtime.
