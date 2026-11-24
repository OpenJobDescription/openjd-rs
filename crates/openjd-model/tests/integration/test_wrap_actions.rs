// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Integration tests for RFC 0008 `WRAP_ACTIONS` extension.
//!
//! These tests cover the three layers of validation added for RFC 0008:
//!
//! 1. **Schema parse**: `onWrapEnvEnter`, `onWrapTaskRun`, `onWrapEnvExit` on
//!    `<EnvironmentActions>` decode from YAML without error.
//! 2. **Extension gating**: using any of those fields without declaring
//!    `WRAP_ACTIONS` in `extensions` produces a specific, path-annotated
//!    validation error.
//! 3. **Single-layer rule**: with `WRAP_ACTIONS` enabled, at most one
//!    environment in a session stack (job envs + step envs) may define any
//!    wrap hook.
//!
//! Error assertions follow the repo convention of asserting on the full
//! Pydantic-style error path + message so regressions are caught.

use openjd_model::{decode_environment_template, decode_job_template, CallerLimits};

// These tests only exercise WRAP_ACTIONS and its EXPR prerequisite, so the
// extension lists are scoped to exactly those. `WRAP_EXTS` enables wrap hooks;
// `NO_WRAP_EXTS` omits WRAP_ACTIONS to exercise the gating/rejection paths.
const WRAP_EXTS: &[&str] = &["EXPR", "WRAP_ACTIONS"];
const NO_WRAP_EXTS: &[&str] = &["EXPR"];

fn yaml_val(s: &str) -> serde_json::Value {
    serde_saphyr::from_str(s).unwrap()
}

fn expect_job_err(template: &str, allowed_exts: &[&str], expected_substrings: &[&str]) {
    let err = decode_job_template(
        yaml_val(template),
        Some(allowed_exts),
        &CallerLimits::default(),
    )
    .expect_err("Expected validation error");
    let msg = err.to_string();
    for line in expected_substrings {
        assert!(
            msg.contains(line),
            "Missing expected substring {line:?} in error output:\n{msg}"
        );
    }
}

fn expect_env_err(template: &str, allowed_exts: &[&str], expected_substrings: &[&str]) {
    let err = decode_environment_template(
        yaml_val(template),
        Some(allowed_exts),
        &CallerLimits::default(),
    )
    .expect_err("Expected validation error");
    let msg = err.to_string();
    for line in expected_substrings {
        assert!(
            msg.contains(line),
            "Missing expected substring {line:?} in error output:\n{msg}"
        );
    }
}

fn expect_job_ok(template: &str, allowed_exts: &[&str]) {
    decode_job_template(
        yaml_val(template),
        Some(allowed_exts),
        &CallerLimits::default(),
    )
    .expect("expected successful decode");
}

fn expect_env_ok(template: &str, allowed_exts: &[&str]) {
    decode_environment_template(
        yaml_val(template),
        Some(allowed_exts),
        &CallerLimits::default(),
    )
    .expect("expected successful decode");
}

// ════════════════════════════════════════════════════════════════════
// Happy path — WRAP_ACTIONS enabled, new fields accepted
// ════════════════════════════════════════════════════════════════════

#[test]
fn wrap_hooks_accepted_with_extension() {
    // An environment template defining all three wrap hooks plus the
    // existing onEnter/onExit. WRAP_ACTIONS is declared.
    expect_env_ok(
        r#"{
            "specificationVersion": "environment-2023-09",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "environment": {
                "name": "Wrapper",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo", "args": ["enter"]},
                        "onWrapEnvEnter": {"command": "echo", "args": ["wrap-enter"]},
                        "onWrapTaskRun": {"command": "echo", "args": ["wrap-task"]},
                        "onWrapEnvExit": {"command": "echo", "args": ["wrap-exit"]},
                        "onExit": {"command": "echo", "args": ["exit"]}
                    }
                }
            }
        }"#,
        WRAP_EXTS,
    );
}

// ════════════════════════════════════════════════════════════════════
// Extension gating — fields rejected without WRAP_ACTIONS
// ════════════════════════════════════════════════════════════════════

#[test]
fn on_wrap_env_enter_rejected_without_extension() {
    expect_env_err(
        r#"{
            "specificationVersion": "environment-2023-09",
            "environment": {
                "name": "E",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvEnter": {"command": "echo"}
                    }
                }
            }
        }"#,
        NO_WRAP_EXTS,
        &[
            "environment -> script -> actions -> onWrapEnvEnter:\n\tonWrapEnvEnter requires the WRAP_ACTIONS extension.",
        ],
    );
}

#[test]
fn on_wrap_task_run_rejected_without_extension() {
    expect_env_err(
        r#"{
            "specificationVersion": "environment-2023-09",
            "environment": {
                "name": "E",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapTaskRun": {"command": "echo"}
                    }
                }
            }
        }"#,
        NO_WRAP_EXTS,
        &[
            "environment -> script -> actions -> onWrapTaskRun:\n\tonWrapTaskRun requires the WRAP_ACTIONS extension.",
        ],
    );
}

#[test]
fn on_wrap_env_exit_rejected_without_extension() {
    expect_env_err(
        r#"{
            "specificationVersion": "environment-2023-09",
            "environment": {
                "name": "E",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvExit": {"command": "echo"}
                    }
                }
            }
        }"#,
        NO_WRAP_EXTS,
        &[
            "environment -> script -> actions -> onWrapEnvExit:\n\tonWrapEnvExit requires the WRAP_ACTIONS extension.",
        ],
    );
}

// ════════════════════════════════════════════════════════════════════
// Single-wrap-layer rule
// ════════════════════════════════════════════════════════════════════

#[test]
fn two_job_envs_with_wrap_hooks_rejected() {
    // Two job environments both defining wrap hooks — invalid.
    expect_job_err(
        r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "jobEnvironments": [
                {"name": "A", "script": {"actions": {
                    "onEnter": {"command": "echo"},
                    "onWrapEnvEnter": {"command": "echo"},
                    "onWrapTaskRun": {"command": "echo"},
                    "onWrapEnvExit": {"command": "echo"}
                }}},
                {"name": "B", "script": {"actions": {
                    "onEnter": {"command": "echo"},
                    "onWrapEnvEnter": {"command": "echo"},
                    "onWrapTaskRun": {"command": "echo"},
                    "onWrapEnvExit": {"command": "echo"}
                }}}
            ],
            "steps": [{
                "name": "S",
                "script": {"actions": {"onRun": {"command": "echo"}}}
            }]
        }"#,
        WRAP_EXTS,
        &[
            "steps[0]:\n\tits Sessions would enter 2 Environments that define wrap hooks (onWrapEnvEnter, onWrapTaskRun, onWrapEnvExit): 'A', 'B'. A Session may have at most one Environment defining wrap hooks (RFC 0008).",
        ],
    );
}

#[test]
fn job_env_and_step_env_with_wrap_hooks_rejected() {
    // A wrap hook in a job env AND a wrap hook in a step env — invalid
    // for that step's session.
    expect_job_err(
        r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "jobEnvironments": [{
                "name": "Outer",
                "script": {"actions": {
                    "onEnter": {"command": "echo"},
                    "onWrapEnvEnter": {"command": "echo"},
                    "onWrapTaskRun": {"command": "echo"},
                    "onWrapEnvExit": {"command": "echo"}
                }}
            }],
            "steps": [{
                "name": "S",
                "stepEnvironments": [{
                    "name": "Inner",
                    "script": {"actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvEnter": {"command": "echo"},
                        "onWrapTaskRun": {"command": "echo"},
                        "onWrapEnvExit": {"command": "echo"}
                    }}
                }],
                "script": {"actions": {"onRun": {"command": "echo"}}}
            }]
        }"#,
        WRAP_EXTS,
        &[
            "steps[0]:\n\tits Sessions would enter 2 Environments that define wrap hooks (onWrapEnvEnter, onWrapTaskRun, onWrapEnvExit): 'Outer', 'Inner' (stepEnvironments). A Session may have at most one Environment defining wrap hooks (RFC 0008).",
        ],
    );
}

#[test]
fn single_wrap_layer_in_job_env_ok() {
    // Single wrap layer in a job env, step env without wrap hooks — valid.
    expect_job_ok(
        r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "jobEnvironments": [{
                "name": "Outer",
                "script": {"actions": {
                    "onEnter": {"command": "echo"},
                    "onWrapEnvEnter": {"command": "echo"},
                    "onWrapTaskRun": {"command": "echo"},
                    "onWrapEnvExit": {"command": "echo"},
                    "onExit": {"command": "echo"}
                }}
            }],
            "steps": [{
                "name": "S",
                "stepEnvironments": [{
                    "name": "Inner",
                    "script": {"actions": {
                        "onEnter": {"command": "echo"},
                        "onExit": {"command": "echo"}
                    }}
                }],
                "script": {"actions": {"onRun": {"command": "echo"}}}
            }]
        }"#,
        WRAP_EXTS,
    );
}

#[test]
fn single_wrap_layer_in_step_env_ok() {
    // Single wrap layer in a step env with no wrap hooks elsewhere — valid.
    expect_job_ok(
        r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "steps": [{
                "name": "S",
                "stepEnvironments": [{
                    "name": "Wrapper",
                    "script": {"actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvEnter": {"command": "echo"},
                        "onWrapTaskRun": {"command": "echo"},
                        "onWrapEnvExit": {"command": "echo"},
                        "onExit": {"command": "echo"}
                    }}
                }],
                "script": {"actions": {"onRun": {"command": "echo"}}}
            }]
        }"#,
        WRAP_EXTS,
    );
}

// ════════════════════════════════════════════════════════════════════
// Wrap hooks + plain inner step environments happy path
// ════════════════════════════════════════════════════════════════════

#[test]
fn wrap_hooks_with_plain_inner_step_envs_ok() {
    // Canonical scenario: one wrapping queue env and one plain step env
    // (which the wrap hooks intercept) plus a task.
    expect_job_ok(
        r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Render",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "jobEnvironments": [{
                "name": "Docker",
                "script": {"actions": {
                    "onEnter": {"command": "echo", "args": ["start-container"]},
                    "onWrapEnvEnter": {"command": "echo", "args": ["wrap-enter"]},
                    "onWrapTaskRun": {"command": "echo", "args": ["wrap-task"]},
                    "onWrapEnvExit": {"command": "echo", "args": ["wrap-exit"]},
                    "onExit": {"command": "echo", "args": ["stop-container"]}
                }}
            }],
            "steps": [{
                "name": "Render",
                "stepEnvironments": [
                    {
                        "name": "BlenderSetup",
                        "script": {"actions": {
                            "onEnter": {"command": "pip", "args": ["install", "blender"]},
                            "onExit": {"command": "pip", "args": ["uninstall", "-y", "blender"]}
                        }}
                    }
                ],
                "script": {"actions": {"onRun": {"command": "blender"}}}
            }]
        }"#,
        WRAP_EXTS,
    );
}

// ════════════════════════════════════════════════════════════════════
// Template-variable registration (RFC 0008)
//
// These tests exercise the per-hook symbol scopes that
// `validate_env_body` sets up:
// - All three wrap hooks see `WrappedAction.{Command,Args,Environment,Timeout}`
//   with identical shape.
// - `onWrapEnvEnter` / `onWrapEnvExit` additionally see `WrappedEnv.Name`.
// - `onWrapTaskRun` additionally sees `WrappedStep.Name`.
// - References to `WrappedAction.*` outside any wrap hook,
//   `WrappedEnv.Name` outside `onWrapEnvEnter`/`onWrapEnvExit`, or
//   `WrappedStep.Name` outside `onWrapTaskRun`, must be
//   rejected with a clear "Undefined variable" error.
// ════════════════════════════════════════════════════════════════════

#[test]
fn wrap_task_run_can_reference_wrapped_action_symbols() {
    expect_env_ok(
        r#"{
            "specificationVersion": "environment-2023-09",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "environment": {
                "name": "Wrapper",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvEnter": {"command": "echo"},
                        "onWrapTaskRun": {
                            "command": "bash",
                            "args": [
                                "-c",
                                "echo cmd={{WrappedAction.Command}} args={{ repr_sh(WrappedAction.Args) }} env={{ repr_sh(WrappedAction.Environment) }} t={{WrappedAction.Timeout}}"
                            ]
                        },
                        "onWrapEnvExit": {"command": "echo"}
                    }
                }
            }
        }"#,
        WRAP_EXTS,
    );
}

#[test]
fn wrap_env_enter_can_reference_wrapped_action_and_wrapped_env_name() {
    expect_env_ok(
        r#"{
            "specificationVersion": "environment-2023-09",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "environment": {
                "name": "Wrapper",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvEnter": {
                            "command": "bash",
                            "args": [
                                "-c",
                                "echo name={{WrappedEnv.Name}} cmd={{WrappedAction.Command}} args={{ repr_sh(WrappedAction.Args) }} t={{WrappedAction.Timeout}}"
                            ]
                        },
                        "onWrapTaskRun": {"command": "echo"},
                        "onWrapEnvExit": {"command": "echo"}
                    }
                }
            }
        }"#,
        WRAP_EXTS,
    );
}

#[test]
fn wrap_env_exit_can_reference_wrapped_action_and_wrapped_env_name() {
    expect_env_ok(
        r#"{
            "specificationVersion": "environment-2023-09",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "environment": {
                "name": "Wrapper",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvEnter": {"command": "echo"},
                        "onWrapTaskRun": {"command": "echo"},
                        "onWrapEnvExit": {
                            "command": "bash",
                            "args": [
                                "-c",
                                "echo name={{WrappedEnv.Name}} env={{ repr_sh(WrappedAction.Environment) }}"
                            ]
                        }
                    }
                }
            }
        }"#,
        WRAP_EXTS,
    );
}

#[test]
fn wrap_task_run_can_reference_wrapped_step_name() {
    expect_env_ok(
        r#"{
            "specificationVersion": "environment-2023-09",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "environment": {
                "name": "Wrapper",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvEnter": {"command": "echo"},
                        "onWrapTaskRun": {
                            "command": "bash",
                            "args": [
                                "-c",
                                "echo step={{WrappedStep.Name}} cmd={{WrappedAction.Command}}"
                            ]
                        },
                        "onWrapEnvExit": {"command": "echo"}
                    }
                }
            }
        }"#,
        WRAP_EXTS,
    );
}

#[test]
fn wrapped_step_name_not_available_in_wrap_env_enter() {
    // `WrappedStep.Name` is specific to onWrapTaskRun.
    expect_job_err(
        r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "jobEnvironments": [{
                "name": "Wrapper",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvEnter": {
                            "command": "bash",
                            "args": ["-c", "echo {{WrappedStep.Name}}"]
                        },
                        "onWrapTaskRun": {"command": "echo"},
                        "onWrapEnvExit": {"command": "echo"}
                    }
                }
            }],
            "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
        }"#,
        WRAP_EXTS,
        &["Undefined variable: 'WrappedStep.Name'"],
    );
}

#[test]
fn wrapped_step_name_not_available_in_wrap_env_exit() {
    expect_job_err(
        r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "jobEnvironments": [{
                "name": "Wrapper",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvEnter": {"command": "echo"},
                        "onWrapTaskRun": {"command": "echo"},
                        "onWrapEnvExit": {
                            "command": "bash",
                            "args": ["-c", "echo {{WrappedStep.Name}}"]
                        }
                    }
                }
            }],
            "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
        }"#,
        WRAP_EXTS,
        &["Undefined variable: 'WrappedStep.Name'"],
    );
}

#[test]
fn wrapped_env_name_not_available_in_wrap_task_run() {
    // `WrappedEnv.Name` is specific to onWrapEnvEnter/onWrapEnvExit; the
    // task-run hook sees `WrappedStep.Name` instead.
    expect_job_err(
        r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "jobEnvironments": [{
                "name": "Wrapper",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvEnter": {"command": "echo"},
                        "onWrapTaskRun": {
                            "command": "bash",
                            "args": ["-c", "echo {{WrappedEnv.Name}}"]
                        },
                        "onWrapEnvExit": {"command": "echo"}
                    }
                }
            }],
            "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
        }"#,
        WRAP_EXTS,
        &["Undefined variable: 'WrappedEnv.Name'"],
    );
}

#[test]
fn wrapped_action_not_available_in_plain_on_enter() {
    // `WrappedAction.Command` must not leak into the plain onEnter scope
    // just because the environment also defines wrap hooks.
    expect_job_err(
        r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "jobEnvironments": [{
                "name": "Wrapper",
                "script": {
                    "actions": {
                        "onEnter": {
                            "command": "bash",
                            "args": ["-c", "echo {{WrappedAction.Command}}"]
                        },
                        "onWrapEnvEnter": {"command": "echo"},
                        "onWrapTaskRun": {"command": "echo"},
                        "onWrapEnvExit": {"command": "echo"}
                    }
                }
            }],
            "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
        }"#,
        WRAP_EXTS,
        &["Undefined variable: 'WrappedAction.Command'"],
    );
}

#[test]
fn wrapped_env_name_not_available_in_plain_on_exit() {
    // Symmetric check: onExit does not see WrappedEnv.Name.
    expect_job_err(
        r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "jobEnvironments": [{
                "name": "Wrapper",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onExit": {
                            "command": "bash",
                            "args": ["-c", "echo {{WrappedEnv.Name}}"]
                        },
                        "onWrapEnvEnter": {"command": "echo"},
                        "onWrapTaskRun": {"command": "echo"},
                        "onWrapEnvExit": {"command": "echo"}
                    }
                }
            }],
            "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
        }"#,
        WRAP_EXTS,
        &["Undefined variable: 'WrappedEnv.Name'"],
    );
}

// ════════════════════════════════════════════════════════════════════
// All-or-nothing rule (RFC 0008)
//
// An environment that defines any wrap hook must define all three.
// ════════════════════════════════════════════════════════════════════

#[test]
fn defining_only_on_wrap_task_run_rejected() {
    expect_env_err(
        r#"{
            "specificationVersion": "environment-2023-09",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "environment": {
                "name": "Partial",
                "script": {
                    "actions": {
                        "onWrapTaskRun": {"command": "echo"}
                    }
                }
            }
        }"#,
        WRAP_EXTS,
        &["must define all three"],
    );
}

#[test]
fn defining_only_on_wrap_env_enter_rejected() {
    expect_env_err(
        r#"{
            "specificationVersion": "environment-2023-09",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "environment": {
                "name": "Partial",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvEnter": {"command": "echo"}
                    }
                }
            }
        }"#,
        WRAP_EXTS,
        &["must define all three"],
    );
}

#[test]
fn defining_two_of_three_wrap_hooks_rejected() {
    expect_env_err(
        r#"{
            "specificationVersion": "environment-2023-09",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "environment": {
                "name": "Partial",
                "script": {
                    "actions": {
                        "onWrapEnvEnter": {"command": "echo"},
                        "onWrapTaskRun": {"command": "echo"}
                    }
                }
            }
        }"#,
        WRAP_EXTS,
        &["must define all three"],
    );
}

#[test]
fn defining_zero_wrap_hooks_accepted() {
    // The rule is "any → all three"; zero wrap hooks is valid.
    expect_env_ok(
        r#"{
            "specificationVersion": "environment-2023-09",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "environment": {
                "name": "Plain",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onExit": {"command": "echo"}
                    }
                }
            }
        }"#,
        WRAP_EXTS,
    );
}

// ════════════════════════════════════════════════════════════════════
// At-least-one-action rule, WRAP_ACTIONS wording
//
// An environment script must define at least one action. With
// WRAP_ACTIONS enabled the error names the wrap hooks as a third
// acceptable choice alongside onEnter and onExit. The wording without
// the extension is covered in test_environment_template.rs.
// ════════════════════════════════════════════════════════════════════

#[test]
fn empty_env_actions_rejected_with_wrap_hooks_named() {
    expect_env_err(
        r#"{
            "specificationVersion": "environment-2023-09",
            "extensions": ["WRAP_ACTIONS", "EXPR"],
            "environment": {
                "name": "Empty",
                "script": {"actions": {}}
            }
        }"#,
        WRAP_EXTS,
        &["environment -> script -> actions:\n\tmust define at least one of onEnter or onExit, or the complete set of wrap hooks (onWrapEnvEnter, onWrapTaskRun, and onWrapEnvExit together)."],
    );
}

// ════════════════════════════════════════════════════════════════════
// EXPR prerequisite (RFC 0008)
//
// A template that lists WRAP_ACTIONS must also list EXPR.
// ════════════════════════════════════════════════════════════════════

#[test]
fn wrap_actions_without_expr_extension_rejected_in_env_template() {
    expect_env_err(
        r#"{
            "specificationVersion": "environment-2023-09",
            "extensions": ["WRAP_ACTIONS"],
            "environment": {
                "name": "Wrapper",
                "script": {
                    "actions": {
                        "onWrapEnvEnter": {"command": "echo"},
                        "onWrapTaskRun": {"command": "echo"},
                        "onWrapEnvExit": {"command": "echo"}
                    }
                }
            }
        }"#,
        WRAP_EXTS,
        &["WRAP_ACTIONS requires EXPR"],
    );
}

#[test]
fn wrap_actions_without_expr_extension_rejected_in_job_template() {
    expect_job_err(
        r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "extensions": ["WRAP_ACTIONS"],
            "jobEnvironments": [{
                "name": "Wrapper",
                "script": {
                    "actions": {
                        "onEnter": {"command": "echo"},
                        "onWrapEnvEnter": {"command": "echo"},
                        "onWrapTaskRun": {"command": "echo"},
                        "onWrapEnvExit": {"command": "echo"}
                    }
                }
            }],
            "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
        }"#,
        WRAP_EXTS,
        &["WRAP_ACTIONS requires EXPR"],
    );
}

// ════════════════════════════════════════════════════════════════════
// Cancelation round-trip forwarding (PR #261 review, discussion
// r3597453516). A wrap hook must be able to forward the wrapped
// action's cancelation verbatim via whole-field expressions:
//
//     cancelation:
//       mode: "{{WrappedAction.Cancelation.Mode}}"
//       notifyPeriodInSeconds: "{{WrappedAction.Cancelation.NotifyPeriodInSeconds}}"
//
// Under RFC 0005 type-forwarding, a single outer {{...}} forwards the
// expression's type into the field: a string mode behaves like the
// literal, and a null result means the field is omitted (a null mode
// drops the whole cancelation object; a null period falls back to the
// schema default).
//
// Note: Mark's example also forwards `timeout:`; that is deliberately
// out of scope here pending the WrappedAction.Timeout int-vs-int?
// question (the 0-when-unset sentinel is not a valid <posinteger>).
// ════════════════════════════════════════════════════════════════════

const ROUND_TRIP_EXTS: &[&str] = &["EXPR", "WRAP_ACTIONS", "FEATURE_BUNDLE_1"];

#[test]
fn cancelation_round_trip_forwarding_accepted() {
    // Mark's example from the PR #261 review thread (minus timeout):
    // the whole-field expressions in the wrap hook's cancelation block
    // must parse and validate.
    expect_env_ok(
        r#"
specificationVersion: environment-2023-09
extensions: [WRAP_ACTIONS, EXPR, FEATURE_BUNDLE_1]
environment:
  name: Wrapper
  script:
    actions:
      onWrapEnvEnter:
        command: echo
        args: ["{{WrappedAction.Command}}"]
      onWrapTaskRun:
        command: echo
        args: ["{{WrappedAction.Command}}"]
        cancelation:
          mode: "{{WrappedAction.Cancelation.Mode}}"
          notifyPeriodInSeconds: "{{WrappedAction.Cancelation.NotifyPeriodInSeconds}}"
      onWrapEnvExit:
        command: echo
        args: ["{{WrappedAction.Command}}"]
"#,
        ROUND_TRIP_EXTS,
    );
}

#[test]
fn cancelation_round_trip_notify_period_only_accepted() {
    // The narrower forward: a literal mode with only the notify period
    // forwarded. notifyPeriodInSeconds is already @fmtstring under
    // FEATURE_BUNDLE_1; the whole-field expression is int? and a null
    // result must drop the field (schema default applies).
    expect_env_ok(
        r#"
specificationVersion: environment-2023-09
extensions: [WRAP_ACTIONS, EXPR, FEATURE_BUNDLE_1]
environment:
  name: Wrapper
  script:
    actions:
      onWrapEnvEnter:
        command: echo
        args: ["{{WrappedAction.Command}}"]
      onWrapTaskRun:
        command: echo
        args: ["{{WrappedAction.Command}}"]
        cancelation:
          mode: NOTIFY_THEN_TERMINATE
          notifyPeriodInSeconds: "{{WrappedAction.Cancelation.NotifyPeriodInSeconds}}"
      onWrapEnvExit:
        command: echo
        args: ["{{WrappedAction.Command}}"]
"#,
        ROUND_TRIP_EXTS,
    );
}

#[test]
fn cancelation_fmtstring_mode_requires_feature_bundle_1() {
    // The format-string mode form is gated on FEATURE_BUNDLE_1 (Template
    // Schemas §5.3); with only WRAP_ACTIONS + EXPR it must be rejected.
    expect_env_err(
        r#"
specificationVersion: environment-2023-09
extensions: [WRAP_ACTIONS, EXPR]
environment:
  name: Wrapper
  script:
    actions:
      onWrapEnvEnter:
        command: echo
        args: ["{{WrappedAction.Command}}"]
      onWrapTaskRun:
        command: echo
        args: ["{{WrappedAction.Command}}"]
        cancelation:
          mode: "{{WrappedAction.Cancelation.Mode}}"
      onWrapEnvExit:
        command: echo
        args: ["{{WrappedAction.Command}}"]
"#,
        WRAP_EXTS,
        &["FEATURE_BUNDLE_1"],
    );
}

#[test]
fn cancelation_fmtstring_mode_with_trailing_text_rejected() {
    // "{{X}}Y}}" contains an unbalanced trailing "}}", which the
    // expression parser rejects ("Missing opening braces") — a malformed
    // format string is invalid in `mode` just as in any other @fmtstring
    // field.
    expect_env_err(
        r#"
specificationVersion: environment-2023-09
extensions: [WRAP_ACTIONS, EXPR, FEATURE_BUNDLE_1]
environment:
  name: Wrapper
  script:
    actions:
      onWrapEnvEnter:
        command: echo
        args: ["{{WrappedAction.Command}}"]
      onWrapTaskRun:
        command: echo
        args: ["{{WrappedAction.Command}}"]
        cancelation:
          mode: "{{WrappedAction.Cancelation.Mode}}Y}}"
      onWrapEnvExit:
        command: echo
        args: ["{{WrappedAction.Command}}"]
"#,
        ROUND_TRIP_EXTS,
        &["Missing opening braces"],
    );
}

#[test]
fn cancelation_partial_fmtstring_mode_accepted() {
    // A format-string mode gets normal format string behavior (Template
    // Schemas §5.3): partial interpolation is statically valid, and the
    // resolved value is checked against the two mode names at run time.
    // Only a whole-field expression additionally gets string? null
    // semantics (a null result drops the cancelation object).
    expect_env_ok(
        r#"
specificationVersion: environment-2023-09
extensions: [WRAP_ACTIONS, EXPR, FEATURE_BUNDLE_1]
environment:
  name: Wrapper
  script:
    actions:
      onWrapEnvEnter:
        command: echo
        args: ["{{WrappedAction.Command}}"]
      onWrapTaskRun:
        command: echo
        args: ["{{WrappedAction.Command}}"]
        cancelation:
          mode: "TERMIN{{WrappedAction.Cancelation.Mode}}"
      onWrapEnvExit:
        command: echo
        args: ["{{WrappedAction.Command}}"]
"#,
        ROUND_TRIP_EXTS,
    );
}

// ════════════════════════════════════════════════════════════════════
// Environment-template conversion — frozen symtab for wrap hooks
// ════════════════════════════════════════════════════════════════════

/// `convert_environment_with_symtab` must retain symbols referenced only
/// by the RFC 0008 wrap hooks (not just onEnter/onExit) in the frozen
/// `resolved_symtab`, including references from a deferred (format-string)
/// cancelation mode and its notify period. This is what lets a wrap
/// environment template's own `parameterDefinitions` resolve inside its
/// hooks at run time (audit finding F11): the session's wrap dispatch
/// merges this frozen symtab before resolving the hook.
#[test]
fn convert_env_with_symtab_retains_wrap_hook_and_deferred_cancelation_refs() {
    let env_template = decode_environment_template(
        yaml_val(
            r#"
specificationVersion: environment-2023-09
extensions: [WRAP_ACTIONS, EXPR, FEATURE_BUNDLE_1]
parameterDefinitions:
- name: Prefix
  type: STRING
  default: FROM_ENV_PARAM
- name: CancelMode
  type: STRING
  default: TERMINATE
- name: Grace
  type: INT
  default: 45
environment:
  name: Wrapper
  script:
    actions:
      onWrapEnvEnter:
        command: echo
        args: ["{{WrappedAction.Command}}"]
      onWrapTaskRun:
        command: echo
        args: ["{{Param.Prefix}} {{WrappedAction.Command}}"]
        cancelation:
          mode: "{{Param.CancelMode}}"
          notifyPeriodInSeconds: "{{Param.Grace}}"
      onWrapEnvExit:
        command: echo
        args: ["{{WrappedAction.Command}}"]
"#,
        ),
        Some(&["EXPR", "WRAP_ACTIONS", "FEATURE_BUNDLE_1"]),
        &CallerLimits::default(),
    )
    .expect("env template should decode");

    // The full symtab a runner would build from preprocessed parameters.
    let mut full = openjd_expr::SymbolTable::new();
    for (key, value) in [
        ("Param.Prefix", "FROM_ENV_PARAM"),
        ("Param.CancelMode", "TERMINATE"),
        ("Param.Unrelated", "NOISE"),
    ] {
        full.set(key, openjd_expr::ExprValue::String(value.into()))
            .expect("set should succeed");
    }
    full.set("Param.Grace", openjd_expr::ExprValue::Int(45))
        .expect("set should succeed");

    let converted =
        openjd_model::convert_environment_with_symtab(&env_template.environment, Some(&full));
    let frozen = converted
        .resolved_symtab
        .expect("conversion with a symtab must produce a frozen resolved_symtab");
    let st = frozen
        .to_symtab(openjd_expr::path_mapping::PathFormat::host())
        .expect("frozen symtab should deserialize");

    // Referenced only by onWrapTaskRun's args: must survive the filter.
    assert_eq!(
        st.get_value("Param.Prefix"),
        Some(&openjd_expr::ExprValue::String("FROM_ENV_PARAM".into())),
        "wrap-hook arg references must be retained"
    );
    // Referenced only by the deferred cancelation mode / period.
    assert_eq!(
        st.get_value("Param.CancelMode"),
        Some(&openjd_expr::ExprValue::String("TERMINATE".into())),
        "deferred cancelation mode references must be retained"
    );
    assert_eq!(
        st.get_value("Param.Grace"),
        Some(&openjd_expr::ExprValue::Int(45)),
        "deferred cancelation notify-period references must be retained"
    );
    // Not referenced anywhere: the filter must drop it.
    assert!(
        st.get_value("Param.Unrelated").is_none(),
        "unreferenced symbols must be filtered out of the frozen symtab"
    );
}

/// `include_raw_param_fallbacks` copies `RawParam.X` into the frozen
/// symtab for every *accessed* `Param.X` that is absent from the full
/// symtab (the mechanism that lets host-context PATH parameters resolve
/// at session time from their raw value). The accessed-symbol collection
/// feeding that pass (`collect_env_accessed_symbols`) must include the
/// deferred (format-string) cancelation mode/period — matching
/// `collect_env_action_refs` — or a parameter referenced only there gets
/// no fallback. Exercised at the API level: the caller-supplied symtab
/// deliberately carries only `RawParam.WorkRoot`, so the fallback is the
/// only way the name can reach the frozen symtab.
#[test]
fn convert_env_with_symtab_applies_raw_param_fallback_for_deferred_cancelation_refs() {
    let env_template = decode_environment_template(
        yaml_val(
            r#"
specificationVersion: environment-2023-09
extensions: [WRAP_ACTIONS, EXPR, FEATURE_BUNDLE_1]
parameterDefinitions:
- name: WorkRoot
  type: STRING
  default: /tmp/work
environment:
  name: Wrapper
  script:
    actions:
      onWrapEnvEnter:
        command: echo
        args: ["{{WrappedAction.Command}}"]
      onWrapTaskRun:
        command: echo
        args: ["{{WrappedAction.Command}}"]
        cancelation:
          # Only the deferred mode references the parameter, so the
          # RawParam fallback can come from no other field's collection.
          mode: "{{Param.WorkRoot}}"
      onWrapEnvExit:
        command: echo
        args: ["{{WrappedAction.Command}}"]
"#,
        ),
        Some(&["EXPR", "WRAP_ACTIONS", "FEATURE_BUNDLE_1"]),
        &CallerLimits::default(),
    )
    .expect("env template should decode");

    // Param.WorkRoot deliberately absent; only the raw value is supplied —
    // the shape build_symbol_table produces for host-context (PATH-typed)
    // parameters, applied here to a STRING param so the reference stays
    // statically valid in the creation-scoped cancelation field.
    let mut full = openjd_expr::SymbolTable::new();
    full.set(
        "RawParam.WorkRoot",
        openjd_expr::ExprValue::String("/tmp/work".into()),
    )
    .expect("set should succeed");

    let converted =
        openjd_model::convert_environment_with_symtab(&env_template.environment, Some(&full));
    let frozen = converted
        .resolved_symtab
        .expect("conversion with a symtab must produce a frozen resolved_symtab");
    let st = frozen
        .to_symtab(openjd_expr::path_mapping::PathFormat::host())
        .expect("frozen symtab should deserialize");

    assert_eq!(
        st.get_value("RawParam.WorkRoot"),
        Some(&openjd_expr::ExprValue::String("/tmp/work".into())),
        "a Param.* accessed only by a deferred cancelation field must get \
         its RawParam.* fallback in the frozen symtab"
    );
}

/// Without WRAP_ACTIONS each hook is a gate error, and the single-layer rule
/// is not checked: two Environments with hooks give these six errors only.
#[test]
fn single_layer_rule_needs_the_extension() {
    let env = |name: &str| {
        format!(
            r#"{{"name": "{name}", "script": {{"actions": {{"onEnter": {{"command": "x"}},
               "onWrapEnvEnter": {{"command": "x"}}, "onWrapTaskRun": {{"command": "x"}},
               "onWrapEnvExit": {{"command": "x"}}}}}}}}"#
        )
    };
    let src = format!(
        r#"{{"specificationVersion": "jobtemplate-2023-09", "name": "J", "extensions": ["EXPR"],
           "jobEnvironments": [{}, {}],
           "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "x"}}}}}}}}]}}"#,
        env("A"),
        env("B")
    );
    let err = decode_job_template(yaml_val(&src), Some(WRAP_EXTS), &CallerLimits::default())
        .expect_err("hooks without the extension are rejected")
        .to_string();
    let mut expected = "Model validation error: 6 validation errors for JobTemplate".to_string();
    for k in 0..2 {
        for hook in ["onWrapEnvEnter", "onWrapTaskRun", "onWrapEnvExit"] {
            expected.push_str(&format!(
                "\njobEnvironments[{k}] -> script -> actions -> {hook}:\n\t{hook} requires the \
                 WRAP_ACTIONS extension."
            ));
        }
    }
    assert_eq!(err, expected);
}

/// Steps whose Sessions would enter the same wrap layers get one error, at
/// the first of them, naming them all.
#[test]
fn steps_with_the_same_wrap_layers_get_one_error() {
    let env = |name: &str| {
        format!(
            r#"{{"name": "{name}", "script": {{"actions": {{"onEnter": {{"command": "x"}},
               "onWrapEnvEnter": {{"command": "x"}}, "onWrapTaskRun": {{"command": "x"}},
               "onWrapEnvExit": {{"command": "x"}}}}}}}}"#
        )
    };
    let step = |name: &str| {
        format!(r#"{{"name": "{name}", "script": {{"actions": {{"onRun": {{"command": "x"}}}}}}}}"#)
    };
    let src = format!(
        r#"{{"specificationVersion": "jobtemplate-2023-09", "name": "J",
           "extensions": ["WRAP_ACTIONS", "EXPR"], "jobEnvironments": [{}, {}],
           "steps": [{}, {}, {}]}}"#,
        env("A"),
        env("B"),
        step("S1"),
        step("S2"),
        step("S3")
    );
    let err = decode_job_template(yaml_val(&src), Some(WRAP_EXTS), &CallerLimits::default())
        .expect_err("two wrap layers are rejected")
        .to_string();
    assert_eq!(
        err,
        "Model validation error: 1 validation error for JobTemplate\nsteps[0]:\n\tthe Sessions of \
         Steps 'S1', 'S2', 'S3' would enter 2 Environments that define wrap hooks \
         (onWrapEnvEnter, onWrapTaskRun, onWrapEnvExit): 'A', 'B'. A Session may have at most \
         one Environment defining wrap hooks (RFC 0008)."
    );
}

/// Only Environments that define wrap hooks are layers: a Job Environment
/// without hooks beside one that wraps leaves one layer, which is valid.
#[test]
fn an_environment_without_wrap_hooks_is_not_a_layer() {
    let src = r#"{"specificationVersion": "jobtemplate-2023-09", "name": "J",
       "extensions": ["WRAP_ACTIONS", "EXPR"],
       "jobEnvironments": [
         {"name": "Plain", "script": {"actions": {"onEnter": {"command": "x"}}}},
         {"name": "Wrap", "script": {"actions": {"onEnter": {"command": "x"},
           "onWrapEnvEnter": {"command": "x"}, "onWrapTaskRun": {"command": "x"},
           "onWrapEnvExit": {"command": "x"}}}}],
       "steps": [{"name": "S", "stepEnvironments": [{"name": "Inner", "variables": {"V": "1"}}],
         "script": {"actions": {"onRun": {"command": "x"}}}}]}"#;
    decode_job_template(yaml_val(src), Some(WRAP_EXTS), &CallerLimits::default())
        .expect("one wrap layer is valid");
}

/// An Environment that defines only some of the wrap hooks is a layer too:
/// the all-or-nothing error and the single-layer error are both reported.
#[test]
fn an_environment_with_some_wrap_hooks_is_a_layer() {
    let src = r#"{"specificationVersion": "jobtemplate-2023-09", "name": "J",
       "extensions": ["WRAP_ACTIONS", "EXPR"],
       "jobEnvironments": [
         {"name": "P", "script": {"actions": {"onEnter": {"command": "x"},
           "onWrapEnvEnter": {"command": "x"}}}},
         {"name": "W", "script": {"actions": {"onEnter": {"command": "x"},
           "onWrapEnvEnter": {"command": "x"}, "onWrapTaskRun": {"command": "x"},
           "onWrapEnvExit": {"command": "x"}}}}],
       "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "x"}}}}]}"#;
    let err = decode_job_template(yaml_val(src), Some(WRAP_EXTS), &CallerLimits::default())
        .expect_err("rejected")
        .to_string();
    assert_eq!(
        err,
        "Model validation error: 2 validation errors for JobTemplate\n\
         jobEnvironments[0] -> script -> actions:\n\tan environment that defines any of \
         onWrapEnvEnter, onWrapTaskRun, or onWrapEnvExit must define all three (RFC 0008).\n\
         steps[0]:\n\tits Sessions would enter 2 Environments that define wrap hooks \
         (onWrapEnvEnter, onWrapTaskRun, onWrapEnvExit): 'P', 'W'. A Session may have at most \
         one Environment defining wrap hooks (RFC 0008)."
    );
}

// ══════════════════════════════════════════════════════════════
// A `let` name that is a wrap hook's scope root
// ══════════════════════════════════════════════════════════════
//
// `WrappedAction`, `WrappedEnv` and `WrappedStep` start with an uppercase
// letter, so the `<UserIdentifier>` rule (Template Schemas §3.6.1) rejects
// them as `let` names. Validation reports that one error and nothing else:
// the hook scope still binds its own symbols, so a hook's references to
// them resolve, and no panic escapes from the symbol-table insert.

/// The three hooks, each referencing every symbol its scope defines, the
/// names through a string method, so they must be bound as strings.
const WRAP_HOOKS_JSON: &str = r#"{
    "onWrapEnvEnter": {"command": "echo", "args": ["{{WrappedAction.Command}}", "{{WrappedEnv.Name.upper()}}"]},
    "onWrapTaskRun": {"command": "echo", "args": ["{{WrappedAction.Command}}", "{{WrappedStep.Name.upper()}}"]},
    "onWrapEnvExit": {"command": "echo", "args": ["{{WrappedAction.Command}}", "{{WrappedEnv.Name.upper()}}"]}
}"#;

#[test]
fn wrap_hook_names_are_strings() {
    expect_env_ok(
        &format!(
            r#"{{
                "specificationVersion": "environment-2023-09",
                "extensions": ["EXPR", "WRAP_ACTIONS"],
                "environment": {{"name": "E", "script": {{"actions": {WRAP_HOOKS_JSON}}}}}
            }}"#
        ),
        WRAP_EXTS,
    );
}

const WRAP_SCOPE_ROOTS: [&str; 3] = ["WrappedAction", "WrappedEnv", "WrappedStep"];

fn decode_job_err_text(template: &str) -> String {
    decode_job_template(
        yaml_val(template),
        Some(WRAP_EXTS),
        &CallerLimits::default(),
    )
    .expect_err("expected a validation error")
    .to_string()
}

fn uppercase_let_error(template_kind: &str, let_path: &str, name: &str) -> String {
    format!(
        "Model validation error: 1 validation error for {template_kind}\n\
         {let_path}:\n\tname '{name}' must start with lowercase letter or underscore."
    )
}

#[test]
fn job_env_let_named_wrap_scope_root_is_a_name_error() {
    for name in WRAP_SCOPE_ROOTS {
        let template = format!(
            r#"{{
                "specificationVersion": "jobtemplate-2023-09",
                "extensions": ["EXPR", "WRAP_ACTIONS"],
                "name": "J",
                "jobEnvironments": [{{
                    "name": "E",
                    "script": {{"let": ["{name} = 1"], "actions": {WRAP_HOOKS_JSON}}}
                }}],
                "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
            }}"#
        );
        assert_eq!(
            decode_job_err_text(&template),
            uppercase_let_error(
                "JobTemplate",
                "jobEnvironments[0] -> script -> let[0]",
                name
            ),
            "let name {name}"
        );
    }
}

#[test]
fn step_env_let_named_wrap_scope_root_is_a_name_error() {
    for name in WRAP_SCOPE_ROOTS {
        let template = format!(
            r#"{{
                "specificationVersion": "jobtemplate-2023-09",
                "extensions": ["EXPR", "WRAP_ACTIONS"],
                "name": "J",
                "steps": [{{
                    "name": "S",
                    "stepEnvironments": [{{
                        "name": "E",
                        "script": {{"let": ["{name} = 1"], "actions": {WRAP_HOOKS_JSON}}}
                    }}],
                    "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
                }}]
            }}"#
        );
        assert_eq!(
            decode_job_err_text(&template),
            uppercase_let_error(
                "JobTemplate",
                "steps[0] -> stepEnvironments[0] -> script -> let[0]",
                name
            ),
            "let name {name}"
        );
    }
}

/// A Step-level `let` is in scope in the Step's Environments, so it meets
/// the wrap hook scope there.
#[test]
fn step_let_named_wrap_scope_root_is_a_name_error() {
    for name in WRAP_SCOPE_ROOTS {
        let template = format!(
            r#"{{
                "specificationVersion": "jobtemplate-2023-09",
                "extensions": ["EXPR", "WRAP_ACTIONS"],
                "name": "J",
                "steps": [{{
                    "name": "S",
                    "let": ["{name} = 1"],
                    "stepEnvironments": [{{"name": "E", "script": {{"actions": {WRAP_HOOKS_JSON}}}}}],
                    "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
                }}]
            }}"#
        );
        assert_eq!(
            decode_job_err_text(&template),
            uppercase_let_error("JobTemplate", "steps[0] -> let[0]", name),
            "let name {name}"
        );
    }
}

#[test]
fn env_template_let_named_wrap_scope_root_is_a_name_error() {
    for name in WRAP_SCOPE_ROOTS {
        let template = format!(
            r#"{{
                "specificationVersion": "environment-2023-09",
                "extensions": ["EXPR", "WRAP_ACTIONS"],
                "environment": {{
                    "name": "E",
                    "script": {{"let": ["{name} = 1"], "actions": {WRAP_HOOKS_JSON}}}
                }}
            }}"#
        );
        let err = decode_environment_template(
            yaml_val(&template),
            Some(WRAP_EXTS),
            &CallerLimits::default(),
        )
        .expect_err("expected a validation error")
        .to_string();
        assert_eq!(
            err,
            uppercase_let_error(
                "EnvironmentTemplate",
                "environment -> script -> let[0]",
                name
            ),
            "let name {name}"
        );
    }
}
