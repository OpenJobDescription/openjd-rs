// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` PATH and LIST[PATH] literal values written with a backslash,
//! or of any form, are checked against their constraints as written at
//! template validation (Template Schemas §4.5 item 3; Expression Language
//! §1.2.1).

use crate::env_params_common::{env_ok, ENV_HEAD};

/// template validation checks constraints against
/// the literal as written, backslashes and slashes included.
#[test]
fn template_validation_checks_constraints_against_the_literal_as_written() {
    env_ok(
        &[
            ENV_HEAD,
            r#"environment:
  name: E
  envParameterDefinitions:
  - {name: P, type: PATH, allowedValues: ['C:\x'], default: 'C:\x'}
  - {name: L, type: "LIST[PATH]", item: {allowedValues: [/a, 'C:\b']}, default: [/a, 'C:\b']}
  variables: {V: x}
"#,
        ]
        .concat(),
    );
}
