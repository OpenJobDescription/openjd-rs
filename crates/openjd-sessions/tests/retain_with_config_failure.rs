// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `Session::with_config` that fails after setting up its directories
//! removes them, with or without `retain_working_dir`.
//!
//! The failure is the cross-user helper's spawn: the session user is not the
//! process user, its group is the process's own group (so the directories'
//! ownership can be set without root), and `PATH` holds no `sudo`. `PATH` is
//! process-global, so this test has a binary of its own.
#![cfg(unix)]

use openjd_sessions::session::{Session, SessionConfig};
use openjd_sessions::{PosixSessionUser, SessionUser};
use std::sync::Arc;

fn entries(root: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn with_config_failing_after_setting_up_its_directories_removes_them() {
    let Some(group) = nix::unistd::Group::from_gid(nix::unistd::getegid()).unwrap() else {
        eprintln!("skipped: the process's effective group has no group entry");
        return;
    };
    let group = group.name;
    let saved_path = std::env::var_os("PATH");
    // SAFETY: this binary runs this one test, and no other thread reads
    // the environment while it runs.
    unsafe { std::env::set_var("PATH", "/nonexistent-openjd-test-dir") };
    let mut results = Vec::new();
    for retain in [true, false] {
        let root = tempfile::TempDir::new().unwrap();
        let user: Arc<dyn SessionUser> = Arc::new(PosixSessionUser::new(
            "openjd_test_not_the_process_user",
            Some(&group),
        ));
        let config = SessionConfig {
            limits: Default::default(),
            session_id: "with-config-failure".into(),
            job_parameter_values: Default::default(),
            session_root_directory: Some(root.path().to_path_buf()),
            path_mapping_rules: None,
            retain_working_dir: retain,
            callback: None,
            os_env_vars: None,
            user: Some(user),
            profile: None,
            cancel_token: None,
            debug_collect_stdout: true,
            echo_openjd_directives: true,
            sticky_bit_policy: openjd_sessions::StickyBitPolicy::Disabled,
        };
        let err = Session::with_config(config).err().map(|e| e.to_string());
        results.push((retain, err, entries(root.path())));
    }
    // SAFETY: as above.
    unsafe {
        match saved_path {
            Some(p) => std::env::set_var("PATH", p),
            None => std::env::remove_var("PATH"),
        }
    }
    for (retain, err, left) in results {
        let err = err.unwrap_or_else(|| panic!("retain={retain}: with_config succeeded"));
        assert!(
            err.contains("helper") || err.contains("sudo"),
            "retain={retain}: not a helper spawn failure: {err}"
        );
        assert!(
            left.is_empty(),
            "retain={retain}: with_config left {left:?} ({err})"
        );
    }
}
