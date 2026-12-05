// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `Session::with_config` when it cannot open the files directory anchor.
//!
//! The test lowers the soft `RLIMIT_NOFILE` to the lowest free descriptor,
//! so the next `open(2)` fails with `EMFILE` while `mkdir` and `chmod`, which
//! take no descriptor, still work. The limit is process-wide, so the test
//! lives in a test binary of its own.
#![cfg(target_os = "linux")]

use openjd_sessions::session::{Session, SessionConfig};
use openjd_sessions::SessionError;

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
