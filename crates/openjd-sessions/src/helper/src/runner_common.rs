// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

use std::time::Duration;

/// Maximum time to forward output after the direct command exits.
///
/// Mirrors `subprocess::STDOUT_GRACE_TIME` in the parent crate. The equality test in
/// `subprocess.rs` pins the two crate-local constants together.
pub(crate) const OUTPUT_DRAIN_AFTER_COMMAND_EXIT: Duration = Duration::from_secs(5);
