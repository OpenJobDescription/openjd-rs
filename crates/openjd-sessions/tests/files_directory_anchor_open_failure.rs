// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! When the files directory anchor cannot be opened: in
//! `Session::with_config`, and in a directly built `EmbeddedFiles` at its
//! first file.
//!
//! Each test lowers the soft `RLIMIT_NOFILE` to the lowest free descriptor,
//! so the next `open(2)` fails with `EMFILE` while `mkdir` and `chmod`, which
//! take no descriptor, still work. The limit is process-wide, so the tests
//! live in a test binary of their own, and each holds [`DESCRIPTOR_LIMIT`]
//! for its whole run, so no test opens a file while another has lowered the
//! limit.
#![cfg(target_os = "linux")]

use openjd_sessions::session::{Session, SessionConfig};
use openjd_sessions::SessionError;

/// Held by each test for its whole run, so the tests of this binary that
/// lower the process-wide descriptor limit run one at a time.
static DESCRIPTOR_LIMIT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Hold [`DESCRIPTOR_LIMIT`]. A test that panicked while holding it left the
/// limit restored by [`LowDescriptorLimit`]'s `Drop`, so its poisoning is
/// ignored.
fn hold_the_descriptor_limit() -> std::sync::MutexGuard<'static, ()> {
    DESCRIPTOR_LIMIT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Lowers the soft descriptor limit to the lowest free descriptor, and sets
/// the limit back when dropped.
struct LowDescriptorLimit {
    original: nix::libc::rlimit,
}

impl LowDescriptorLimit {
    fn set() -> Self {
        let mut original = nix::libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `getrlimit` writes one `rlimit` through a valid pointer.
        assert_eq!(
            unsafe { nix::libc::getrlimit(nix::libc::RLIMIT_NOFILE, &mut original) },
            0
        );
        // The descriptor this open takes is the lowest free one, and it is
        // free again once `probe` is dropped at the end of this function.
        let probe = std::fs::File::open("/dev/null").unwrap();
        let lowest_free = std::os::fd::AsRawFd::as_raw_fd(&probe);
        let low = nix::libc::rlimit {
            rlim_cur: nix::libc::rlim_t::try_from(lowest_free).unwrap(),
            rlim_max: original.rlim_max,
        };
        // SAFETY: `setrlimit` reads one `rlimit` through a valid pointer.
        assert_eq!(
            unsafe { nix::libc::setrlimit(nix::libc::RLIMIT_NOFILE, &low) },
            0
        );
        Self { original }
    }
}

impl Drop for LowDescriptorLimit {
    fn drop(&mut self) {
        // SAFETY: `setrlimit` reads one `rlimit` through a valid pointer.
        let result = unsafe { nix::libc::setrlimit(nix::libc::RLIMIT_NOFILE, &self.original) };
        assert_eq!(result, 0);
    }
}

/// The first operating-system error code in `error`'s source chain,
/// starting with `error` itself.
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

/// When the anchor open fails, `Session::with_config` returns
/// `SessionError::TempDir` for the embedded-files directory, and it removes
/// that directory and the working directory, so nothing is left under the
/// session root. The removals are `rmdir`s, which need no descriptor, so
/// they succeed while the descriptor limit that failed the open is still
/// in force.
#[test]
fn with_config_reports_a_failed_anchor_open_and_removes_the_session_directories() {
    let _exclusive = hold_the_descriptor_limit();
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path().to_path_buf();
    let config = SessionConfig {
        limits: Default::default(),
        session_id: "anchor-open-failure".into(),
        job_parameter_values: Default::default(),
        session_root_directory: Some(root.clone()),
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
    };

    let result = {
        let _limit = LowDescriptorLimit::set();
        Session::with_config(config)
    };

    let error = match result {
        Ok(session) => panic!(
            "with_config must fail when the anchor open fails, files directory {}",
            session.files_directory().display()
        ),
        Err(error) => error,
    };
    let emfile = std::io::Error::from_raw_os_error(nix::libc::EMFILE);
    match &error {
        SessionError::TempDir { path, source } => {
            let working_directory = path.parent().expect("the files directory has a parent");
            assert_eq!(working_directory.parent(), Some(root.as_path()));
            assert!(
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("embedded_files"),
                "{path:?}"
            );
            assert_eq!(
                error.to_string(),
                format!(
                    "Failed to create temp directory in {}: could not open the embedded-files directory: {emfile}",
                    path.display()
                )
            );
            assert_eq!(source.kind(), emfile.kind());
            assert_eq!(original_os_error(source), Some(nix::libc::EMFILE));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    let left_behind: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert!(
        left_behind.is_empty(),
        "the session root still holds {left_behind:?}"
    );
}

/// When a directly built `EmbeddedFiles` cannot open the anchor for the
/// target directory it has just created, allocation fails with
/// `SessionError::EmbeddedFile` for the first file, and the directories it
/// created, the target and its missing parent, stay: the caller named the
/// directory and can remove it, while `create_dir_all` does not report which
/// directories it created.
#[test]
fn direct_caller_allocation_reports_a_failed_anchor_open_and_leaves_the_directories_it_created() {
    use openjd_sessions::embedded_files::{EmbeddedFiles, EmbeddedFilesScope};

    let _exclusive = hold_the_descriptor_limit();
    let tmp = tempfile::TempDir::new().unwrap();
    let parent = tmp.path().join("missing");
    let target = parent.join("embedded_files");
    let mut ef = EmbeddedFiles::new(EmbeddedFilesScope::Step, target.clone(), "test-session");
    let file = openjd_model::job::EmbeddedFile {
        name: "script".to_string(),
        file_type: openjd_model::types::FileType::Text,
        filename: Some("script.sh".to_string()),
        data: Some(openjd_expr::format_string::FormatString::new("safe").unwrap()),
        runnable: None,
        end_of_line: None,
    };
    let mut st = openjd_model::symbol_table::SymbolTable::new();

    let result = {
        let _limit = LowDescriptorLimit::set();
        ef.allocate_file_paths(&[file], &mut st)
    };

    let emfile = std::io::Error::from_raw_os_error(nix::libc::EMFILE);
    let error = result.unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "Failed to write embedded file 'script': could not open the embedded-files directory {}: {emfile}",
            target.display()
        )
    );
    match &error {
        SessionError::EmbeddedFile { name, source } => {
            assert_eq!(name, "script");
            assert_eq!(source.kind(), emfile.kind());
            assert_eq!(original_os_error(source), Some(nix::libc::EMFILE));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(st.get_value("Task.File.script").is_none());
    assert!(target.is_dir());
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    let left_in_the_parent: Vec<_> = std::fs::read_dir(&parent)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left_in_the_parent, ["embedded_files"]);
}
