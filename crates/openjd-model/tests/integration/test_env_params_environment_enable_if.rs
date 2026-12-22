// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: an Environment's own `enableIf` (Template Schemas §4 item
//! 6) at job creation, §7.4.1 step 6, and what template validation knows of
//! it (§7.6 rule 5).
//!
//! Job creation decides a Job Environment's `enableIf` once per Step with
//! the Step's effective values (§3.2.2 item 2), Steps with equal values
//! sharing one evaluation, and a Step Environment's in the Step's template
//! scope. A disabled Environment is not entered, gets no values, and its
//! values are not checked; a disabled Step Environment is dropped from the
//! Step. An `ALWAYS` Environment whose `enableIf` is `false` is an error.
//! Constraint 7 holds whatever the `enableIf`. Template validation checks a
//! value only where the Environment is certainly not disabled, and counts
//! only certainly entered Environments for the single-layer rule.

use openjd_model::job::EnvironmentStatus::{Declined, Disabled, Entered};
use openjd_model::CallerLimits;

use crate::env_params_common::{
    always_false, assert_errors, at, below_minimum, create_err, create_ok, entered_own,
    entered_unless_every, job_env_ref, job_environment_without_default_and_plain_step, job_err, jt,
    left_out_refs, left_out_step_environments, missing_parameters_message, not_allowed,
    rendered_values, submission, table, template_ctx, two_wrap_layers, undeclared,
    wrap_layers_for_steps, Created, Expect, Stages, ValidationThenCreation, HEAD, RUN, STEP, WRAP,
    WRAP_HEAD,
};

/// A Job Environment `E` with the given `enableIf` line (empty for none)
/// and parameters `Mode` (STRING, `allowedValues: [a, b]`), `N` (INT), and
/// `L` (LIST[STRING]), and a Step supplying `values`.
fn job_env_with(enable_if: &str, values: &str) -> String {
    format!(
        "{HEAD}parameterDefinitions: [{{name: Use, type: STRING, default: 'no'}}]\n\
         jobEnvironments:\n- name: E\n{enable_if}  envParameterDefinitions:\n  \
         - {{name: Mode, type: STRING, allowedValues: [a, b], default: a}}\n  \
         - {{name: N, type: INT, default: 1}}\n  - {{name: L, type: 'LIST[STRING]', default: []}}\n  \
         variables: {{V: x}}\n\
         steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {values}}}]\n  {RUN}\n"
    )
}

/// A Job Environment `Lic` with the given `enableIf`, a STRING `Mode`
/// (default `off`), a required STRING `Product`, and an INT `Seats`
/// (default 1); its only Step supplies `values`.
fn lic(enable_if: &str, values: &str) -> String {
    format!(
        "{HEAD}jobEnvironments:\n- name: Lic\n  enableIf: \"{enable_if}\"\n  envParameterDefinitions:\n  \
         - {{name: Mode, type: STRING, default: 'off'}}\n  - {{name: Product, type: STRING}}\n  \
         - {{name: Seats, type: INT, default: 1}}\n  variables: {{V: x}}\n\
         steps:\n- name: S\n  dependencies: [{{environment: Lic, parameters: {values}}}]\n  {RUN}\n"
    )
}

/// A Job Environment `E` (activation `activation`) with INT parameters
/// `X` and `Y` without defaults and `enableIf: "Env.Param.X == 1"`; its
/// only Step requests it with `values`.
fn x_and_y(activation: &str, values: &str) -> String {
    format!(
        "{HEAD}jobEnvironments:\n- name: E\n  activation: {activation}\n  enableIf: \"Env.Param.X == \
         1\"\n  envParameterDefinitions: [{{name: X, type: INT}}, {{name: Y, type: INT}}]\n  \
         variables: {{V: x}}\n\
         steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {values}}}]\n  {RUN}\n"
    )
}

/// A Job Environment `Lic` whose `enableIf` is `enable_if`, with an INT
/// parameter `Seats` that Step A supplies as `{{Param.N}}`.
fn seats(enable_if: &str) -> String {
    format!(
        "{HEAD}parameterDefinitions:\n- {{name: N, type: STRING, default: many}}\n\
         - {{name: Use, type: STRING, default: 'no'}}\n\
         jobEnvironments:\n- name: Lic\n  activation: ON_REQUEST\n  enableIf: \"{enable_if}\"\n  \
         envParameterDefinitions: [{{name: Seats, type: INT}}]\n  variables: {{V: x}}\n\
         steps:\n- name: A\n  dependencies: [{{environment: Lic, parameters: {{Seats: \
         \"{{{{Param.N}}}}\"}}}}]\n  {RUN}\n"
    )
}

/// Two wrapping Job Environments, `Outer` and `Inner`, with the given
/// `enableIf`s (`None` for absent), and parameter `UseInner`.
fn two_wrappers(outer: Option<&str>, inner: Option<&str>) -> String {
    let field = |e: Option<&str>| e.map(|e| format!("  enableIf: {e}\n")).unwrap_or_default();
    format!(
        "{WRAP_HEAD}parameterDefinitions: [{{name: UseInner, type: STRING, default: 'yes'}}]\n\
         jobEnvironments:\n- name: Outer\n{}  {WRAP}\n- name: Inner\n{}  {WRAP}\n{STEP}",
        field(outer),
        field(inner)
    )
}

const SEATS_NOT_INT: &str = "steps[0] -> dependencies[0] -> parameters -> Seats:\n\tcould not \
                             be resolved as a value of type INT: Cannot convert 'many' to int: \
                             invalid digit found in string\n  Param.N\n  ~~~~~~^";

/// Template validation's error for the literal `many` supplied to the INT `Seats`.
const SEATS_MANY: &str = "steps[0] -> dependencies[0] -> parameters -> Seats:\n\tis not a valid \
                          INT value: Cannot parse 'many' as integer";

/// Pass 8's error for `"{{ 'x' }}"` supplied to Step 0's INT parameter
/// `name`, in job creation's wording.
fn x_not_int(name: &str) -> String {
    format!(
        "steps[0] -> dependencies[0] -> parameters -> {name}:\n\tcould not be resolved as a value \
         of type INT: Cannot convert 'x' to int: invalid digit found in string\n  'x'\n  ^~~"
    )
}

// ── §3.2.2 and §7.6 rule 5: values are checked only where the Environment is not disabled ───

/// §3.2.2 and §7.6 rule 5: template validation checks a value only for an
/// Environment known not to be disabled (its `enableIf` absent, known
/// `true`, or reading a value that is missing or a literal that does not
/// convert; validation.md, "Known enableIf values"), and job creation
/// only where the `enableIf` does not disable it; constraint 5, the value
/// forms and constraint 7 apply whatever the `enableIf`. A PATH value is
/// checked only against its constraints (§4.5 items 2-3), so a relative
/// value is no error in either case and one outside `allowedValues` is one
/// only where the Environment is enabled.
#[test]
fn value_checks_follow_what_is_known() {
    let mode_c = not_allowed(
        "steps[0] -> dependencies[0] -> parameters -> Mode",
        "Mode",
        "c",
    );
    let lic_missing = at(
        "steps[0]",
        &missing_parameters_message("S", "'Product' of Environment 'Lic'"),
    );
    let typed = "{N: \"{{ 'x' }}\", L: \"a{{Param.Use}}\"}";
    let use_expr = "  enableIf: \"Param.Use == 'yes'\"\n";
    // A literal 0 for an INT with minValue 1 converts, so the enableIf
    // reads it.
    let count = |enable_if: &str| {
        format!(
            "{HEAD}jobEnvironments:\n- name: E\n  envParameterDefinitions: [{{name: Count, type: \
             INT, minValue: 1, default: 1}}]\n  enableIf: \"{enable_if}\"\n  variables: {{V: x}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {{Count: 0}}}}]\n  \
             {RUN}\n"
        )
    };
    // Lic reads R as its range_expr: `len(R)` counts its 5 integers, not
    // the characters of a string.
    let ranged = |enable_if: &str, deps: &str| {
        format!(
            "{HEAD}jobEnvironments:\n- name: Lic\n  enableIf: \"{enable_if}\"\n  \
             envParameterDefinitions:\n  - {{name: R, type: RANGE_EXPR, default: '1,3,5,7,9'}}\n  \
             - {{name: Seats, type: INT}}\n  variables: {{V: x}}\n\
             steps:\n- name: S\n{deps}  {RUN}\n"
        )
    };
    let many = "  dependencies: [{environment: Lic, parameters: {Seats: many}}]\n";
    let lic_many = "{Seats: many, Product: p}";
    let path_jt = [
        HEAD,
        "parameterDefinitions: [{name: U, type: STRING, default: 'no'}]\n\
         jobEnvironments:\n- name: E\n  envParameterDefinitions: [{name: D, type: PATH, \
         allowedValues: [/ok, relative/dir]}, {name: L, type: 'LIST[PATH]', default: []}]\n  \
         enableIf: \"Param.U == 'yes'\"\n  \
         variables: {V: x}\nsteps:\n- name: S\n  dependencies: [{environment: E, parameters: \
         {D: DVALUE, L: [rel]}}]\n  ",
        RUN,
        "\n",
    ]
    .concat();
    let nothing = Expect::Environments(0, Some(vec![]));
    table(
        &[
            // A literal outside allowedValues: checked at template
            // validation for an absent or `true` enableIf, not at all for
            // `false`, and only at job creation, where enabled, for an
            // expression.
            (
                "literal: absent",
                Stages::of(job_env_with("", "{Mode: c}")).rejects(&[&mode_c]),
            ),
            (
                "literal: true",
                Stages::of(job_env_with("  enableIf: true\n", "{Mode: c}")).rejects(&[&mode_c]),
            ),
            (
                "literal: false",
                Stages::of(job_env_with("  enableIf: false\n", "{Mode: c}")).creates(
                    &[],
                    vec![
                        Expect::Environments(0, Some(vec![])),
                        Expect::NoValues(0),
                        Expect::Statuses(0, vec![Disabled]),
                    ],
                ),
            ),
            (
                "literal: expression",
                Stages::of(job_env_with(use_expr, "{Mode: c}"))
                    .valid()
                    .creates(&[], vec![Expect::LeftOut(0, vec![job_env_ref("E")])])
                    .fails(&[("Use", "yes")], &[&mode_c]),
            ),
            // A single expression's static type (pass 8) and a LIST
            // value's single-expression form are checks of the value's
            // type, so neither applies to a disabled or undetermined
            // Environment.
            (
                "format string type: absent",
                Stages::of(job_env_with("", typed)).rejects(&[
                    &x_not_int("N"),
                    "steps[0] -> dependencies[0] -> parameters -> L:\n\ta LIST[STRING] parameter \
                     has no string form, so a format-string value for it must be a single '{{ }}' \
                     expression.",
                ]),
            ),
            (
                "format string type: false",
                Stages::of(job_env_with("  enableIf: false\n", typed)).valid(),
            ),
            (
                "format string type: expression",
                Stages::of(job_env_with(use_expr, typed))
                    .valid()
                    .creates(&[], vec![]),
            ),
            // An undeclared key and a value no type has are errors
            // whatever the enableIf (§3.2.2 exempts only the checks of a
            // value against its parameter's type and constraints).
            (
                "constraint 5 and value forms: false",
                Stages::of(job_env_with(
                    "  enableIf: false\n",
                    "{Other: 1, Mode: null}",
                ))
                .rejects(&[
                    "steps[0] -> dependencies[0] -> parameters -> Mode:\n\tmust not be null: \
                         no parameter type has a null value.",
                    &undeclared(
                        "steps[0] -> dependencies[0]",
                        "S",
                        "Other",
                        "'E'",
                        "Mode, N, L",
                    ),
                ]),
            ),
            // 0 > 0 is false, so E is disabled and the value not checked;
            // 0 == 0 is true, so it is.
            (
                "literal breaking a constraint: read false",
                Stages::of(count("Env.Param.Count > 0"))
                    .valid()
                    .creates(&[], vec![Expect::Environments(0, Some(vec![]))]),
            ),
            (
                "literal breaking a constraint: read true",
                Stages::of(count("Env.Param.Count == 0")).fails(
                    &[],
                    &[&below_minimum(
                        "steps[0] -> dependencies[0] -> parameters -> Count",
                        "Count",
                        0,
                        1,
                    )],
                ),
            ),
            // §7.6 rule 5's preference: a missing value is reported at
            // template validation whatever the enableIf, and a value is
            // checked there when the Environment is certainly not disabled.
            (
                "certain: missing value",
                Stages::of(lic("Env.Param.Product != 'none'", "{Mode: on}"))
                    .rejects(&[&lic_missing]),
            ),
            (
                "certain: unconvertible literal read",
                Stages::of(lic("Env.Param.Seats > 0", lic_many)).rejects(&[SEATS_MANY]),
            ),
            // The value the enableIf reads may be the `default`.
            (
                "certain: unconvertible default read",
                Stages::of(
                    job_env_with(
                        "  enableIf: \"Env.Param.N > 0 and Param.Use == 'yes'\"\n",
                        "{Mode: c}",
                    )
                    .replace("N, type: INT, default: 1", "N, type: INT, default: many"),
                )
                .rejects(&[
                    "jobEnvironments[0] -> envParameterDefinitions[1] -> default:\n\tis not a \
                     valid INT value: Cannot parse 'many' as integer",
                    &mode_c,
                ]),
            ),
            // That also types the entry's format-string values: Count's
            // `'x'` does not fit INT.
            (
                "certain: unconvertible literal types the entry",
                Stages::of(
                    lic(
                        "Env.Param.Seats > 0",
                        "{Seats: many, Product: p, Count: \"{{ 'x' }}\"}",
                    )
                    .replace(
                        "  - {name: Seats,",
                        "  - {name: Count, type: INT, default: 1}\n  - {name: Seats,",
                    ),
                )
                .rejects(&[&x_not_int("Count"), SEATS_MANY]),
            ),
            (
                "certain: known true types a format string",
                Stages::of(lic("true", "{Seats: \"{{ 'x' }}\"}"))
                    .rejects(&[&x_not_int("Seats"), &lic_missing]),
            ),
            // Reading the missing Product, it is never evaluated (§3.2.2
            // item 2), so Lic is certainly not disabled and the value is
            // checked too.
            (
                "certain: reads only the missing value",
                Stages::of(lic("Env.Param.Product != ''", "{Seats: \"{{ 'x' }}\"}"))
                    .rejects(&[&x_not_int("Seats"), &lic_missing]),
            ),
            // Template validation evaluates an enableIf with every value
            // unknown, Env.Param included: the constant `true` is known, an
            // expression over a literal Mode waits for job creation.
            (
                "constant: true",
                Stages::of(lic("true", lic_many)).rejects(&[SEATS_MANY]),
            ),
            (
                "constant: over Env.Param, true at creation",
                Stages::of(lic("Env.Param.Mode == 'off'", lic_many))
                    .valid()
                    .fails(&[], &[SEATS_MANY]),
            ),
            (
                "constant: over Env.Param, false at creation",
                Stages::of(lic("Env.Param.Mode == 'on'", lic_many))
                    .valid()
                    .creates(&[], vec![]),
            ),
            (
                "constant: over a format string",
                Stages::of(lic(
                    "Env.Param.Product != ''",
                    "{Product: \"{{ Job.Name }}\"}",
                ))
                .valid()
                .creates(&[], vec![]),
            ),
            // An enableIf that reads Seats, as Env.RawParam too, and
            // whether or not evaluation reaches it, is never evaluated for
            // a literal that does not convert, so Lic is certainly not
            // disabled (§3.2.2 item 2).
            (
                "raw param: missing value",
                Stages::of(ranged("Env.RawParam.Seats > 1", "")).rejects(&[&at(
                    "steps[0]",
                    &missing_parameters_message("S", "'Seats' of Environment 'Lic'"),
                )]),
            ),
            (
                "raw param: unconvertible literal read",
                Stages::of(ranged("Env.RawParam.Seats > 1", many)).rejects(&[SEATS_MANY]),
            ),
            (
                "raw param: read where evaluation stops first",
                Stages::of(ranged(
                    "len(Env.Param.R) == 9 and Env.Param.Seats > 1",
                    many,
                ))
                .rejects(&[SEATS_MANY]),
            ),
            (
                "range expr: len 5, entered",
                Stages::of(ranged("len(Env.Param.R) == 5", many))
                    .valid()
                    .fails(&[], &[SEATS_MANY]),
            ),
            (
                "range expr: len 9, disabled",
                Stages::of(ranged("len(Env.Param.R) == 9", many))
                    .valid()
                    .creates(&[], vec![nothing]),
            ),
            (
                "PATH outside allowedValues",
                Stages::of(path_jt.replace("DVALUE", "/other"))
                    .creates(&[], vec![])
                    .fails(
                        &[("U", "yes")],
                        &[&not_allowed(
                            "steps[0] -> dependencies[0] -> parameters -> D",
                            "D",
                            "/other",
                        )],
                    ),
            ),
            (
                "PATH relative, enabled",
                Stages::of(path_jt.replace("DVALUE", "relative/dir")).creates(
                    &[("U", "yes")],
                    vec![Expect::Rendered(
                        0,
                        vec![r#"JobTemplate/E: D=path:relative/dir, L=list[path]:["rel"]"#.into()],
                    )],
                ),
            ),
        ],
        Stages::run,
    );
}

/// A resolved `default` that fails is reported for the first Step for
/// which the Environment is not disabled, and only for one: a Step that
/// takes it while disabled reports nothing.
#[test]
fn a_failed_default_names_the_first_step_that_enters_the_environment() {
    let src = format!(
        "{HEAD}parameterDefinitions: [{{name: S, type: STRING, default: many}}]\n\
         jobEnvironments:\n- name: Lic\n  enableIf: \"Env.Param.Mode == 'on'\"\n  \
         envParameterDefinitions:\n  - {{name: Mode, type: STRING, default: 'off'}}\n  \
         - {{name: Seats, type: INT, default: \"{{{{Param.S}}}}\"}}\n  variables: {{V: x}}\n\
         steps:\n- name: A\n  {RUN}\n\
         - name: B\n  dependencies: [{{environment: Lic, parameters: {{Mode: 'on'}}}}]\n  {RUN}\n"
    );
    Stages::of(src.clone())
        .valid()
        .fails(
            &[],
            &[
                "jobEnvironments[0] -> envParameterDefinitions[1] -> default:\n\tfor Step 'B', \
               which does not supply this parameter: could not be resolved as a value of type \
               INT: Cannot convert 'many' to int: invalid digit found in string\n  Param.S\n  \
               ~~~~~~^",
            ],
        )
        .creates(
            &[("S", "3")],
            vec![
                Expect::Environments(0, Some(vec![])),
                Expect::Environments(1, None),
                Expect::Rendered(
                    1,
                    vec!["JobTemplate/Lic: Mode=string:on, Seats=int:3".into()],
                ),
            ],
        )
        .run();
}

// ── §3.2.2 item 2 and §7.4.1 step 6: the enableIf reads the Step's concrete values ───

/// §3.2.2 item 2 and §7.4.1 step 6: each row's `enableIf` is evaluated
/// with the Step's concrete values, and one that reads a value that does
/// not convert is not evaluated, so the Environment is not disabled and the
/// value is the error. A reference counts whether or not evaluation reaches
/// it, and the errors an evaluation would give are not reported.
#[test]
fn the_enable_if_reads_the_steps_concrete_values() {
    // A supplies X, and the enableIf is evaluated with it.
    let supplied = job_environment_without_default_and_plain_step("Env.Param.X == 'b'").replace(
        "  - name: A\n",
        "  - name: A\n    dependencies: [{environment: E, parameters: {X: a}}]\n",
    );
    let unconvertible = |enable_if: &str| {
        ValidationThenCreation::of(seats(enable_if))
            .valid()
            .creates(&[], Created::Err(&[SEATS_NOT_INT]))
    };
    table(
        &[
            (
                "supplied: false",
                ValidationThenCreation::of(supplied.clone()).creates(&[], Created::NothingEntered),
            ),
            (
                "supplied: true",
                ValidationThenCreation::of(supplied.replace("X: a", "X: b"))
                    .creates(&[], Created::Entered),
            ),
            ("unconvertible: read", unconvertible("Env.Param.Seats > 0")),
            (
                "unconvertible: read beside a Job Parameter",
                unconvertible("Param.Use == 'yes' and Env.Param.Seats > 0"),
            ),
            (
                "unconvertible: read where evaluation stops first",
                unconvertible("true or Env.Param.Seats > 0"),
            ),
            (
                "unconvertible: read as Env.RawParam",
                unconvertible("Env.RawParam.Seats > 0"),
            ),
            // With a value that converts, it is evaluated.
            (
                "convertible: true or",
                ValidationThenCreation::of(seats("true or Env.Param.Seats > 0"))
                    .creates(&[("N", "2")], Created::Entered),
            ),
            (
                "convertible: false and",
                ValidationThenCreation::of(seats("false and Env.Param.Seats > 0"))
                    .creates(&[("N", "2")], Created::NothingEntered),
            ),
            // The enableIf reads only a Job Parameter, so it is evaluated:
            // false disables Lic and Seats is not checked; true does not,
            // and it is.
            (
                "unconvertible: not read",
                ValidationThenCreation::of(seats("Param.Use == 'yes'"))
                    .creates(&[], Created::NothingEntered)
                    .creates(&[("Use", "yes")], Created::Err(&[SEATS_NOT_INT])),
            ),
        ],
        ValidationThenCreation::run,
    );
}

/// §3.2 constraint 7, §7.6 rule 5 and §7.4.1 step 6: with a value missing,
/// template validation reports it whatever the `enableIf`, and whether the
/// entry's other values make the `enableIf` `false` or `true`, for a
/// BY_DEFAULT Environment and an ON_REQUEST one the entry requests. An
/// `enableIf` may read a PATH parameter's Env.RawParam, its unmapped
/// string (§7.3.2), and one that reads a missing one is reported at
/// template validation. With every value supplied, job creation decides
/// the `enableIf` from them.
#[test]
fn an_enable_if_that_reads_a_missing_value_is_not_evaluated() {
    let job_env = |enable_if: &str| {
        format!(
            "{HEAD}jobEnvironments:\n- name: E\n  envParameterDefinitions: [{{name: N, type: \
             INT}}]\n  enableIf: \"{enable_if}\"\n  variables: {{V: x}}\nsteps:\n- name: A\n  \
             {RUN}\n"
        )
    };
    let missing = at(
        "steps[0]",
        &missing_parameters_message("A", "'N' of Environment 'E'"),
    );
    let missing_y = at(
        "steps[0]",
        &missing_parameters_message("S", "'Y' of Environment 'E'"),
    );
    table(
        &[
            (
                "optional type",
                ValidationThenCreation::of(job_env("None if Env.Param.N > 0 else true"))
                    .rejects(&[&missing]),
            ),
            (
                "optional type, reading Job.Name",
                ValidationThenCreation::of(job_env(
                    "None if Env.Param.N > 0 and Job.Name != '' else true",
                ))
                .rejects(&[&missing]),
            ),
            (
                "unresolved INT",
                ValidationThenCreation::of(job_env("Env.Param.N + 1 > 3")).rejects(&[&missing]),
            ),
            (
                "a missing PATH parameter read as Env.RawParam",
                ValidationThenCreation::of(
                    [
                        HEAD,
                        "jobEnvironments:\n- name: E\n  enableIf: \"Env.RawParam.P == '/x'\"\n  \
                         envParameterDefinitions: [{name: P, type: PATH}, {name: Q, type: INT}]\n  \
                         variables: {V: x}\n",
                        STEP,
                    ]
                    .concat(),
                )
                .rejects(&[&at(
                    "steps[0]",
                    &missing_parameters_message("S", "'P', 'Q' of Environment 'E'"),
                )]),
            ),
            (
                "BY_DEFAULT: X makes it false, Y missing",
                ValidationThenCreation::of(x_and_y("BY_DEFAULT", "{X: 2}")).rejects(&[&missing_y]),
            ),
            (
                "BY_DEFAULT: X makes it true, Y missing",
                ValidationThenCreation::of(x_and_y("BY_DEFAULT", "{X: 1}")).rejects(&[&missing_y]),
            ),
            (
                "BY_DEFAULT: X makes it false",
                ValidationThenCreation::of(x_and_y("BY_DEFAULT", "{X: 2, Y: 0}"))
                    .creates(&[], Created::NothingEntered),
            ),
            (
                "BY_DEFAULT: X makes it true",
                ValidationThenCreation::of(x_and_y("BY_DEFAULT", "{X: 1, Y: 0}"))
                    .creates(&[], Created::Entered),
            ),
            (
                "ON_REQUEST: X makes it false, Y missing",
                ValidationThenCreation::of(x_and_y("ON_REQUEST", "{X: 2}")).rejects(&[&missing_y]),
            ),
            (
                "ON_REQUEST: X makes it true, Y missing",
                ValidationThenCreation::of(x_and_y("ON_REQUEST", "{X: 1}")).rejects(&[&missing_y]),
            ),
            (
                "ON_REQUEST: X makes it false",
                ValidationThenCreation::of(x_and_y("ON_REQUEST", "{X: 2, Y: 0}"))
                    .creates(&[], Created::NothingEntered),
            ),
            (
                "ON_REQUEST: X makes it true",
                ValidationThenCreation::of(x_and_y("ON_REQUEST", "{X: 1, Y: 0}"))
                    .creates(&[], Created::Entered),
            ),
        ],
        ValidationThenCreation::run,
    );
}

/// §3.2 constraint 7 holds whatever the `enableIf`: a Step that does not
/// supply a parameter without a `default` is an error, at template
/// validation when the entry is known, else at job creation, even where
/// the `enableIf` is `false` for the Step. With the value supplied, the
/// `enableIf` decides; a declined Environment is `Declined`, not
/// `Disabled`.
#[test]
fn constraint_7_holds_whatever_the_enable_if() {
    let src = |enable_if: &str, deps: &str| {
        jt(&format!(
            "parameterDefinitions: [{{name: Use, type: STRING, default: 'no'}}]\n\
             jobEnvironments:\n- name: Lic\n  envParameterDefinitions: [{{name: Product, type: \
             STRING}}]\n  enableIf: {enable_if}\n  variables: {{V: x}}\n\
             steps:\n- name: S\n{deps}  {RUN}\n"
        ))
    };
    let missing = at(
        "steps[0]",
        &missing_parameters_message("S", "'Product' of Environment 'Lic'"),
    );
    let rejected = |enable_if: &str| Stages::of(src(enable_if, "")).rejects(&[&missing]);
    // The Step's entry for Lic has an expression enableIf, so constraint 7
    // is decided at job creation.
    let declined = jt(&format!(
        "jobEnvironments:\n- name: Lic\n  envParameterDefinitions: [{{name: Product, type: STRING}}]\n  \
         enableIf: \"Env.Param.Product != ''\"\n  variables: {{V: x}}\n\
         steps:\n- name: S\n  dependencies: [{{environment: Lic, enableIf: \"Job.Name == 'K'\", \
         parameters: {{Product: p}}}}]\n  {RUN}\n"
    ));
    table(
        &[
            ("false", rejected("false")),
            ("true", rejected("true")),
            ("over a Job Parameter", rejected("\"Param.Use == 'yes'\"")),
            (
                "reading only the missing value",
                rejected("\"Env.Param.Product != ''\""),
            ),
            (
                "at job creation",
                Stages::of(src(
                    "\"Param.Use == 'yes'\"",
                    "  dependencies: [{environment: Lic, enableIf: \"Param.Use != 'maybe'\"}]\n",
                ))
                .valid()
                .fails(&[], &[&missing])
                .fails(&[("Use", "yes")], &[&missing]),
            ),
            (
                "supplied",
                Stages::of(src(
                    "\"Param.Use == 'yes'\"",
                    "  dependencies: [{environment: Lic, parameters: {Product: p}}]\n",
                ))
                .creates(
                    &[],
                    vec![
                        Expect::EnteredOwn(0, &[]),
                        Expect::LeftOut(0, vec![job_env_ref("Lic")]),
                        Expect::Statuses(0, vec![Disabled]),
                    ],
                )
                .creates(
                    &[("Use", "yes")],
                    vec![
                        Expect::EnteredOwn(0, &["Lic"]),
                        Expect::Statuses(0, vec![Entered]),
                    ],
                ),
            ),
            // The entry is disabled, so the Step declines Lic, and its own
            // enableIf is not evaluated.
            (
                "declined",
                Stages::of(declined.clone()).creates(
                    &[],
                    vec![
                        Expect::EnteredOwn(0, &[]),
                        Expect::NoValues(0),
                        Expect::LeftOut(0, vec![]),
                        Expect::Statuses(0, vec![Declined]),
                    ],
                ),
            ),
            (
                "declining entry enabled",
                Stages::of(declined.replace("name: J\n", "name: K\n"))
                    .creates(&[], vec![Expect::EnteredOwn(0, &["Lic"])]),
            ),
        ],
        Stages::run,
    );
}

// ── RFC 0008: the single-layer rule counts the Environments certainly entered ───

/// RFC 0008: the single-layer rule counts only the Environments certainly
/// entered. Both certainly entered are rejected at template validation; a
/// constant expression is a concrete bool with every value unknown, so
/// `"true"` is known at template validation too (§7.6 rule 5). A scalar
/// false counts as not entered, for a Job and a Step Environment. An
/// expression that reads a Job Parameter or the Step defers the rule to
/// job creation, which counts the Environments steps 4 and 6 leave in the
/// Step's set: accepted at template validation, and rejected or not by its
/// value. Two opposite `enableIf`s are never both entered, so template
/// validation and job creation both accept them. A Job Environment whose
/// `enableIf` fails for S is checked as if it is not disabled, so the
/// single-layer rule (step 7) reports it too, after the `enableIf` error
/// (step 6).
#[test]
fn single_layer_rule_counts_only_environments_certainly_entered() {
    let at_validation = two_wrap_layers("steps[0]", &["'Outer'", "'Inner'"]);
    let step_env = |enable_if: &str| {
        format!(
            "{WRAP_HEAD}jobEnvironments:\n- name: Outer\n  {WRAP}\n\
             steps:\n- name: S\n  stepEnvironments:\n  - name: Inner\n    enableIf: {enable_if}\n    \
             {WRAP}\n  {RUN}\n"
        )
    };
    let step_layers = two_wrap_layers("steps[0]", &["'Outer'", "'Inner' (stepEnvironments)"]);
    let use_inner = "\"Param.UseInner == 'yes'\"";
    let not_inner = "\"Param.UseInner != 'yes'\"";
    table(
        &[
            (
                "both entered",
                Stages::of(two_wrappers(None, None)).rejects(&[&at_validation]),
            ),
            (
                "both entered, true",
                Stages::of(two_wrappers(Some("true"), None)).rejects(&[&at_validation]),
            ),
            (
                "both entered, \"true\"",
                Stages::of(two_wrappers(None, Some("\"true\""))).rejects(&[&at_validation]),
            ),
            (
                "inner false",
                Stages::of(two_wrappers(Some("true"), Some("false")))
                    .creates(&[], vec![Expect::EnteredOwn(0, &["Outer"])]),
            ),
            (
                "inner over a Job Parameter",
                Stages::of(two_wrappers(None, Some(use_inner)))
                    .valid()
                    .fails(&[], &[&at_validation])
                    .creates(
                        &[("UseInner", "no")],
                        vec![
                            Expect::EnteredOwn(0, &["Outer"]),
                            Expect::LeftOut(0, vec![job_env_ref("Inner")]),
                        ],
                    ),
            ),
            (
                "opposite enableIfs",
                Stages::of(two_wrappers(Some(not_inner), Some(use_inner)))
                    .valid()
                    .creates(&[], vec![Expect::EnteredOwn(0, &["Inner"])])
                    .creates(
                        &[("UseInner", "no")],
                        vec![Expect::EnteredOwn(0, &["Outer"])],
                    ),
            ),
            (
                "Step Environment false",
                Stages::of(step_env("false")).valid(),
            ),
            (
                "Step Environment true",
                Stages::of(step_env("true")).rejects(&[&step_layers]),
            ),
            (
                "Step Environment expression true",
                Stages::of(step_env("\"Step.Name == 'S'\""))
                    .valid()
                    .fails(&[], &[&step_layers]),
            ),
            (
                "Step Environment expression false",
                Stages::of(step_env("\"Step.Name == 'T'\"")).creates(
                    &[],
                    vec![
                        Expect::NoStepEnvironments(0),
                        Expect::Statuses(0, vec![Entered, Disabled]),
                    ],
                ),
            ),
            // Outer and Inner are certainly entered; Maybe's enableIf is an
            // expression.
            (
                "two certain beside an expression",
                Stages::of(format!(
                    "{WRAP_HEAD}jobEnvironments:\n- name: Outer\n  {WRAP}\n- name: Inner\n  \
                     enableIf: true\n  {WRAP}\n- name: Maybe\n  enableIf: \"Job.Name == 'K'\"\n  \
                     {WRAP}\n{STEP}"
                ))
                .rejects(&[&at_validation]),
            ),
            (
                "failed enableIf",
                Stages::of(format!(
                    "{WRAP_HEAD}jobEnvironments:\n- name: Outer\n  \
                     enableIf: \"None if Job.Name == 'J' else true\"\n  {WRAP}\nsteps:\n- name: S\n  \
                     stepEnvironments:\n  - name: Inner\n    {WRAP}\n  {RUN}\n"
                ))
                .fails(
                    &[],
                    &[
                        "jobEnvironments[0] -> enableIf:\n\tresolved to null, which does not fit \
                         type bool (Template Schemas §7.6). Evaluated for Step 'S'.",
                        &step_layers,
                    ],
                ),
            ),
        ],
        Stages::run,
    );
}

/// Two Steps whose Job Environments' `enableIf`s pick different wrappers
/// each have one layer, and Steps that enter the same two get one error
/// naming both.
#[test]
fn the_single_layer_rule_is_decided_per_step() {
    let src = format!(
        "{WRAP_HEAD}jobEnvironments:\n\
         - name: Outer\n  envParameterDefinitions: [{{name: On, type: BOOL, default: false}}]\n  \
         enableIf: \"Env.Param.On\"\n  {WRAP}\n\
         - name: Inner\n  envParameterDefinitions: [{{name: On, type: BOOL, default: true}}]\n  \
         enableIf: \"Env.Param.On\"\n  {WRAP}\n\
         steps:\n- name: A\n  {RUN}\n\
         - name: B\n  dependencies: [{{environment: Outer, parameters: {{On: true}}}}, \
         {{environment: Inner, parameters: {{On: false}}}}]\n  {RUN}\n\
         - name: C\n  dependencies: [{{environment: Outer, parameters: {{On: true}}}}]\n  {RUN}\n\
         - name: D\n  dependencies: [{{environment: Outer, parameters: {{On: true}}}}]\n  {RUN}\n"
    );
    let layers = wrap_layers_for_steps("steps[2]", "'C' and 'D'", &["'Outer'", "'Inner'"]);
    Stages::of(src.clone()).valid().fails(&[], &[&layers]).run();
    let fixed = src.replace(
        "- name: D\n  dependencies: [{environment: Outer, parameters: {On: true}}]\n",
        "- name: D\n",
    );
    let fixed = fixed.replace(
        "- name: C\n  dependencies: [{environment: Outer, parameters: {On: true}}]\n",
        "- name: C\n",
    );
    Stages::of(fixed)
        .creates(
            &[],
            vec![
                Expect::EnteredOwn(0, &["Inner"]),
                Expect::EnteredOwn(1, &["Outer"]),
                Expect::EnteredOwn(2, &["Inner"]),
            ],
        )
        .run();
}

// ── §4 item 4 and §3.2.2 item 6: ALWAYS cannot be disabled ───────────

/// An `ALWAYS` Environment cannot be disabled (§4 item 4, §3.2.2 item 6):
/// an `enableIf` known to be `false` is rejected at template validation,
/// and one `false` for some Steps at job creation is one error naming every
/// such Step; the Steps are checked as entering it, so their other mistakes
/// for it are reported too. Steps it is `true` for enter it.
#[test]
fn an_always_environment_is_entered_by_every_step_or_rejects_the_job() {
    let src = |enable_if: &str| {
        format!(
            "{HEAD}parameterDefinitions: [{{name: Z, type: INT, default: 0}}]\n\
             jobEnvironments:\n- name: Lic\n  activation: ALWAYS\n  \
             envParameterDefinitions: [{{name: Seats, type: INT, minValue: 1, default: 1}}]\n  \
             enableIf: \"{enable_if}\"\n  variables: {{V: x}}\n\
             steps:\n- name: A\n  {RUN}\n\
             - name: B\n  dependencies: [{{environment: Lic, parameters: {{Seats: \"{{{{Param.Z}}}}\"}}}}]\n  {RUN}\n\
             - name: C\n  dependencies: [{{environment: Lic, parameters: {{Seats: \"{{{{Param.Z}}}}\"}}}}]\n  {RUN}\n"
        )
    };
    let seats_low = |step: usize| {
        below_minimum(
            &format!("steps[{step}] -> dependencies[0] -> parameters -> Seats"),
            "Seats",
            0,
            1,
        )
    };
    Stages::of(src("false"))
        .rejects(&[&always_false("jobEnvironments[0]", "Lic", "every Step")])
        .run();
    Stages::of(src("Env.Param.Seats > 0"))
        .valid()
        .fails(
            &[],
            &[
                &always_false("jobEnvironments[0]", "Lic", "Steps 'B' and 'C'"),
                &seats_low(1),
                &seats_low(2),
            ],
        )
        .run();
    Stages::of(src("Env.Param.Seats > 0"))
        .creates(
            &[("Z", "2")],
            vec![
                Expect::Environments(0, None),
                Expect::Environments(1, None),
                Expect::Statuses(1, vec![Entered]),
            ],
        )
        .run();
}

// ── §7.4.1 step 6: decided per Step at job creation ──────────────────

#[test]
fn a_job_environment_is_decided_per_step_with_its_effective_values() {
    let job = create_ok(
        &jt(r#"jobEnvironments:
- name: First
  variables: {V: x}
- name: Conda
  envParameterDefinitions:
  - {name: Packages, type: STRING, default: none}
  enableIf: "Env.Param.Packages != 'none'"
  variables: {CONDA: "{{Env.Param.Packages}}"}
steps:
- name: A
  dependencies:
  - environment: Conda
    parameters: {Packages: colmap}
  script: {actions: {onRun: {command: x}}}
- name: B
  script: {actions: {onRun: {command: x}}}
- name: C
  script: {actions: {onRun: {command: x}}}
"#),
        &[],
    );
    // A supplies Packages and enters Conda, with its values.
    assert_eq!(entered_own(&job, 0), ["First", "Conda"]);
    assert_eq!(entered_unless_every(&job, &job.steps[0]), None);
    assert_eq!(
        rendered_values(&job.steps[0]),
        ["JobTemplate/Conda: Packages=string:colmap"]
    );
    // B and C take the default, for which enableIf is false: they enter
    // only First, and have no values for Conda.
    for s in [1, 2] {
        assert_eq!(entered_own(&job, s), ["First"]);
        assert_eq!(
            entered_unless_every(&job, &job.steps[s]),
            Some(vec![job_env_ref("First")])
        );
        assert_eq!(job.steps[s].environment_parameters, None);
    }
    assert_eq!(
        (0..3).map(|s| left_out_refs(&job, s)).collect::<Vec<_>>(),
        [
            vec![],
            vec![job_env_ref("Conda")],
            vec![job_env_ref("Conda")]
        ]
    );
    // `enters_same_job_environments` compares the final sets.
    assert!(job.steps[1].enters_same_job_environments(&job.steps[2]));
    assert!(!job.steps[0].enters_same_job_environments(&job.steps[1]));
    // Job.EnvNames still lists Conda (§7.3.1).
    let names: Vec<&str> = job
        .job_environments
        .iter()
        .flatten()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(names, ["First", "Conda"]);
}

#[test]
fn a_step_environment_is_decided_with_the_steps_let() {
    let src = jt(
        r#"parameterDefinitions: [{name: Use, type: STRING, default: 'no'}]
steps:
- name: S
  let: [wanted = Param.Use == 'yes']
  stepEnvironments:
  - {name: Scratch, enableIf: "wanted", variables: {V: x}}
  - {name: Always, variables: {V: x}}
  script: {actions: {onRun: {command: x}}}
"#,
    );
    let job = create_ok(&src, &[]);
    let envs: Vec<&str> = job.steps[0]
        .step_environments
        .iter()
        .flatten()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(envs, ["Always"]);
    assert_eq!(left_out_step_environments(&job, 0), ["Scratch".to_string()]);
    let job = create_ok(&src, &[("Use", "yes")]);
    assert_eq!(job.steps[0].step_environments.as_ref().unwrap().len(), 2);
    assert!(left_out_refs(&job, 0).is_empty());
    assert!(left_out_step_environments(&job, 0).is_empty());
    // Every Step Environment disabled: the Step has none.
    let only = src.replace("  - {name: Always, variables: {V: x}}\n", "");
    let job = create_ok(&only, &[]);
    assert_eq!(job.steps[0].step_environments, None);
    // A null result is an error for the Job Template, at the field, and the
    // Step Environment is kept.
    create_err(
        &src.replace("\"wanted\"", "\"None if not wanted else true\""),
        &[],
        &[
            "steps[0] -> stepEnvironments[0] -> enableIf:\n\tresolved to null, which does not fit \
           type bool (Template Schemas §7.6).",
        ],
    );
}

/// A Job Environment's `enableIf` is evaluated under the caller's
/// expression budgets (§7.4.1 step 6), and with the default budgets it
/// evaluates.
#[test]
fn a_job_environments_enable_if_runs_under_the_caller_limits() {
    table(
        &[
            (
                "operations",
                (
                    CallerLimits {
                        max_eval_operations: Some(50),
                        ..Default::default()
                    },
                    "sum([1] * Param.N) > 0",
                    "could not be evaluated: Expression operation count (1004) exceeded limit \
                     (50). Evaluated for Step 'S'.",
                ),
            ),
            (
                "memory",
                (
                    CallerLimits {
                        max_eval_memory_bytes: Some(2000),
                        ..Default::default()
                    },
                    "len([1] * Param.N) > 0",
                    "could not be evaluated: Expression memory usage (64384 bytes) exceeded \
                     limit (2000 bytes). Evaluated for Step 'S'.",
                ),
            ),
        ],
        |(limits, enable_if, message)| {
            let s = submission(
                &jt(&format!(
                    "parameterDefinitions: [{{name: N, type: INT, default: 1000}}]\n\
                     jobEnvironments:\n- {{name: E, enableIf: \"{enable_if}\", variables: \
                     {{V: x}}}}\n{STEP}"
                )),
                &[],
            );
            let ctx = template_ctx(&s.jt).with_caller_limits(limits.clone());
            let err = s.create_with(&ctx).unwrap_err();
            assert_errors(
                &err.to_string(),
                "JobTemplate",
                &[&at("jobEnvironments[0] -> enableIf", message)],
            );
            let job = s.create().unwrap();
            assert_eq!(entered_unless_every(&job, &job.steps[0]), None);
        },
    );
}

/// `p` is read by an entry value and by two Step Environments' and the
/// entry's enableIfs. All are TEMPLATE-scope fields, so each reads the one
/// POSIX value of the Step's `let` binding, and the Step Environment whose
/// enableIf is false for it is dropped.
#[test]
fn enable_ifs_and_entry_values_read_the_same_let_value() {
    let job = create_ok(
        &jt(&format!(
            "jobEnvironments:\n- {{name: E, activation: ON_REQUEST, \
             envParameterDefinitions: [{{name: N, type: STRING}}], variables: {{V: x}}}}\n\
             steps:\n- name: S\n  let: [\"p = string(path('/a') / 'b')\"]\n  \
             dependencies: [{{environment: E, enableIf: \"p == '/a/b'\", parameters: {{N: \"{{{{ p }}}}\"}}}}]\n  \
             stepEnvironments:\n  - {{name: Posix, enableIf: \"p == '/a/b'\", variables: {{V: x}}}}\n  \
             - {{name: Windows, enableIf: \"p != '/a/b'\", variables: {{V: x}}}}\n  \
             {RUN}\n"
        )),
        &[],
    );
    let names: Vec<&str> = job.steps[0]
        .step_environments
        .iter()
        .flatten()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(names, ["Posix"]);
    assert_eq!(
        rendered_values(&job.steps[0]),
        ["JobTemplate/E: N=string:/a/b"]
    );
}

/// A Step's `let` binding that fails leaves the Step uninstantiable, so the
/// Step Environment's failing enableIf (§7.4.1 step 6) is not reported; it
/// is once the binding is fixed.
#[test]
fn a_step_environments_enable_if_error_is_not_reported_when_the_steps_let_fails() {
    let src = jt(&format!(
        "parameterDefinitions: [{{name: S, type: STRING, default: x}}, \
         {{name: Root, type: STRING, default: /a/b}}, {{name: Base, type: STRING, default: /c}}]\n\
         jobEnvironments:\n- {{name: R, activation: ON_REQUEST, \
         envParameterDefinitions: [{{name: P, type: STRING}}], variables: {{V: x}}}}\n\
         steps:\n- name: S\n  let: [\"r = string(path(Param.Root).relative_to(Param.Base))\"]\n  \
         dependencies: [{{environment: R, parameters: {{P: \"{{{{r}}}}\"}}}}]\n  \
         stepEnvironments:\n  - {{name: SE, enableIf: \"int(Param.S) > 0\", variables: {{V: x}}}}\n  \
         {RUN}\n"
    ));
    create_err(
        &src,
        &[],
        &["steps[0] -> let[0]:\n\tInvalid expression in let binding 'r': relative_to failed: \
           '/a/b' is not relative to '/c'\n  r = string(path(Param.Root).relative_to(Param.Base))\n             \
           ~~~~~~~~~~~~~~~~~^~~~~~~~~~~~~~~~~~~~~~~"],
    );
    create_err(
        &src,
        &[("Root", "/a/b"), ("Base", "/a")],
        &[
            "steps[0] -> stepEnvironments[0] -> enableIf:\n\tcould not be evaluated: Cannot \
           convert 'x' to int\n  int(Param.S) > 0\n  ^~~~~~~~~~~~",
        ],
    );
}

// ── §3.2.2: Steps with equal values share one evaluation ─────────────

/// §7.4.1 step 6: an Environment whose `enableIf` fails is checked as if
/// it is not disabled, so each Step's other mistakes are reported beside
/// the `enableIf` error. The `enableIf` is evaluated once per set of the
/// values it reads, and its error names the Steps with those values. A
/// PATH parameter is in its scope as its Env.RawParam (§7.3.2), so Steps
/// that differ in a PATH value it reads are decided, and reported,
/// separately; a value it does not read is not bound, so Steps that differ
/// only in it are decided, and reported, once.
#[test]
fn a_failed_enable_if_is_reported_once_and_the_environment_is_still_checked() {
    let once_jt = |p: &str| {
        format!(
            "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}]\n\
             jobEnvironments:\n- name: E\n  enableIf: \"Param.L[5] == 1 or Env.Param.P != ''\"\n  \
             envParameterDefinitions: [{{name: P, type: STRING}}, {{name: Q, type: INT, \
             minValue: 5, default: 5}}]\n  variables: {{V: x}}\n\
             steps:\n- name: A\n  dependencies: [{{environment: E, parameters: {{Q: 1{p}}}}}]\n  \
             {RUN}\n\
             - name: B\n  dependencies: [{{environment: E, parameters: {{Q: 1{p}}}}}]\n  \
             {RUN}\n"
        )
    };
    let once_missing = |step: usize| {
        at(
            &format!("steps[{step}]"),
            &missing_parameters_message(["A", "B"][step], "'P' of Environment 'E'"),
        )
    };
    let q_low = |step: usize| {
        below_minimum(
            &format!("steps[{step}] -> dependencies[0] -> parameters -> Q"),
            "Q",
            1,
            5,
        )
    };
    let out_of_bounds = |steps: &str| {
        format!(
            "jobEnvironments[0] -> enableIf:\n\tcould not be evaluated: Index 5 out of bounds for \
             list of length 1. Evaluated for {steps}."
        )
    };
    let path_jt = |enable_if: &str| {
        format!(
            "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}]\n\
             jobEnvironments:\n- name: E\n  envParameterDefinitions: [{{name: D, type: PATH}}]\n  \
             enableIf: \"{enable_if}\"\n  variables: {{V: x}}\n\
             steps:\n- name: A\n  dependencies: [{{environment: E, parameters: {{D: /a}}}}]\n  \
             {RUN}\n\
             - name: B\n  dependencies: [{{environment: E, parameters: {{D: /b}}}}]\n  \
             {RUN}\n"
        )
    };
    table(
        &[
            // Without P the enableIf, which reads it, is never evaluated,
            // so E is certainly not disabled and Q is checked too.
            (
                "Job Environment without a value",
                ValidationThenCreation::of(once_jt("")).rejects(&[
                    &q_low(0),
                    &q_low(1),
                    &once_missing(0),
                    &once_missing(1),
                ]),
            ),
            (
                "Job Environment, the Steps' own mistakes",
                ValidationThenCreation::of(once_jt(", P: p"))
                    .valid()
                    .creates(
                        &[],
                        Created::Err(&[
                            &format!(
                                "{}\n  Param.L[5] == 1 or Env.Param.P != ''\n  ~~~~~~~^~~",
                                out_of_bounds("Steps 'A' and 'B'")
                            ),
                            &q_low(0),
                            &q_low(1),
                        ]),
                    ),
            ),
            (
                "Steps that differ in a PATH value it reads",
                ValidationThenCreation::of(path_jt("Param.L[5] == 1 or Env.RawParam.D == '/a'"))
                    .creates(
                        &[],
                        Created::Err(&[&out_of_bounds("Step 'A'"), &out_of_bounds("Step 'B'")]),
                    ),
            ),
            (
                "Steps that differ in a PATH value it does not read",
                ValidationThenCreation::of(path_jt("Param.L[5] == 1")).creates(
                    &[],
                    Created::Err(&[&format!(
                        "{}\n  Param.L[5] == 1\n  ~~~~~~~^~~",
                        out_of_bounds("Steps 'A' and 'B'")
                    )]),
                ),
            ),
        ],
        ValidationThenCreation::run,
    );
}

/// Two Steps whose values the `enableIf` reads are written differently
/// but are equal (§3.2.2: a RANGE_EXPR by its canonical form) share one
/// evaluation, so a failure names both.
#[test]
fn equal_values_written_differently_share_one_enable_if_evaluation() {
    let src = format!(
        "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}]\n\
         jobEnvironments:\n- name: E\n  envParameterDefinitions: [{{name: R, type: RANGE_EXPR}}]\n  \
         enableIf: \"len(Env.Param.R) == Param.L[5]\"\n  variables: {{V: x}}\n\
         steps:\n- name: A\n  dependencies: [{{environment: E, parameters: {{R: '1-3'}}}}]\n  {RUN}\n\
         - name: B\n  dependencies: [{{environment: E, parameters: {{R: '1,2,3'}}}}]\n  {RUN}\n\
         - name: C\n  dependencies: [{{environment: E, parameters: {{R: '1-4'}}}}]\n  {RUN}\n"
    );
    let failed = |steps: &str| {
        format!(
            "jobEnvironments[0] -> enableIf:\n\tcould not be evaluated: Index 5 out of bounds for \
             list of length 1. Evaluated for {steps}.\n  len(Env.Param.R) == Param.L[5]\n                      \
             ~~~~~~~^~~"
        )
    };
    create_err(
        &src,
        &[],
        &[&failed("Steps 'A' and 'B'"), &failed("Step 'C'")],
    );
}

/// §7.4.1 step 6's errors in one Step: a Job Environment's failed
/// `enableIf`, then a Step Environment's, which comes after every Job
/// Environment in the Job's Environment order, whichever is evaluated
/// first.
#[test]
fn a_step_environments_enable_if_error_follows_the_job_environments() {
    let src = jt(&format!(
        "parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}]\n\
         jobEnvironments:\n- {{name: J, enableIf: \"Param.L[4] == 1\", variables: {{V: x}}}}\n\
         steps:\n- name: S\n  stepEnvironments:\n  \
         - {{name: SE, enableIf: \"Param.L[5] == 1\", variables: {{V: x}}}}\n  {RUN}\n"
    ));
    create_err(
        &src,
        &[],
        &[
            "jobEnvironments[0] -> enableIf:\n\tcould not be evaluated: Index 4 out of bounds for \
             list of length 1. Evaluated for Step 'S'.\n  Param.L[4] == 1\n  ~~~~~~~^~~",
            "steps[0] -> stepEnvironments[0] -> enableIf:\n\tcould not be evaluated: Index 5 out \
             of bounds for list of length 1\n  Param.L[5] == 1\n  ~~~~~~~^~~",
        ],
    );
}

/// Template validation and job creation agree on an Environment whose own
/// `enableIf` is known to be `false` but reads a literal of the Step's that
/// does not convert: job creation does not evaluate it (§3.2.2 item 2), so
/// the Environment is entered and counts as a wrap layer, and template
/// validation, which knows that, reports the value and the second layer.
#[test]
fn an_enable_if_that_is_not_evaluated_counts_its_environment_as_a_layer() {
    let src = format!(
        "{WRAP_HEAD}jobEnvironments:\n\
         - name: A\n  envParameterDefinitions: [{{name: N, type: INT, default: 1}}]\n  \
         enableIf: \"Env.Param.N > 0 and false\"\n  {WRAP}\n\
         - name: B\n  {WRAP}\n\
         steps:\n- name: S\n  dependencies: [{{environment: A, parameters: {{N: NVALUE}}}}]\n  \
         {RUN}\n"
    );
    Stages::of(src.replace("NVALUE", "many"))
        .rejects(&[
            &two_wrap_layers("steps[0]", &["'A'", "'B'"]),
            "steps[0] -> dependencies[0] -> parameters -> N:\n\tis not a valid INT value: \
             Cannot parse 'many' as integer",
        ])
        .run();
    // With a value that converts, the enableIf is evaluated and is false.
    Stages::of(src.replace("NVALUE", "2"))
        .valid()
        .creates(&[], vec![Expect::EnteredOwn(0, &["B"])])
        .run();
    // A missing value it reads is not evaluated either, so A is a layer.
    Stages::of(
        src.replace("{name: N, type: INT, default: 1}", "{name: N, type: INT}")
            .replace(", parameters: {N: NVALUE}", ""),
    )
    .rejects(&[
        &two_wrap_layers("steps[0]", &["'A'", "'B'"]),
        &at(
            "steps[0]",
            &missing_parameters_message("S", "'N' of Environment 'A'"),
        ),
    ])
    .run();
    // A format string it reads may fail to resolve, so whether A is a
    // layer is left to job creation: entered when it fails, and disabled
    // when it resolves.
    let fs = src
        .replacen(
            WRAP_HEAD,
            &format!(
                "{WRAP_HEAD}parameterDefinitions: [{{name: N, type: STRING, default: '2'}}]\n"
            ),
            1,
        )
        .replace("NVALUE", "\"{{Param.N}}\"");
    Stages::of(fs)
        .valid()
        .creates(&[], vec![Expect::EnteredOwn(0, &["B"])])
        .fails(
            &[("N", "many")],
            &[
                "steps[0] -> dependencies[0] -> parameters -> N:\n\tcould not be resolved as a \
                 value of type INT: Cannot convert 'many' to int: invalid digit found in string\n  \
                 Param.N\n  ~~~~~~^",
                &two_wrap_layers("steps[0]", &["'A'", "'B'"]),
            ],
        )
        .run();
}

/// In a Job Template that does not list `ENV_PARAMS`, neither a Job
/// Environment's nor a Step Environment's own `enableIf` is read (§4 item
/// 4): one a template edited in code carries keeps the Environment, and
/// one that would fail is no error.
#[test]
fn without_env_params_an_environments_enable_if_is_not_read() {
    use openjd_model::template::ExprField;
    let src = "specificationVersion: jobtemplate-2023-09\nextensions: [EXPR]\nname: J\n\
               jobEnvironments:\n- {name: E, variables: {V: x}}\n\
               steps:\n- name: S\n  stepEnvironments:\n  - {name: L, variables: {V: x}}\n  \
               script: {actions: {onRun: {command: x}}}\n";
    for field in [
        ExprField::Bool(false),
        ExprField::Expression("1 / 0 == 1".to_string()),
    ] {
        let mut s = submission(src, &[]);
        s.jt.job_environments.as_mut().unwrap()[0].enable_if = Some(field.clone());
        s.jt.steps[0].step_environments.as_mut().unwrap()[0].enable_if = Some(field.clone());
        let job = s.create().unwrap_or_else(|e| panic!("{field:?}: {e}"));
        assert_eq!(job.steps[0].environment_statuses, None, "{field:?}");
        assert_eq!(
            job.steps[0].step_environments.as_ref().map(Vec::len),
            Some(1),
            "{field:?}"
        );
        assert_eq!(entered_unless_every(&job, &job.steps[0]), None, "{field:?}");
    }
}

/// An Environment's own `enableIf` may read `Job.EnvNames` (§7.3.2), which
/// job creation binds for it only then, and an `enableIf` known to be `true`
/// stays known when it reads a format-string value that may fail to
/// resolve, since a failed one leaves the Environment entered too.
#[test]
fn an_enable_if_reads_job_env_names_and_stays_known_true() {
    let names = format!(
        "{HEAD}jobEnvironments:\n- {{name: E, enableIf: \"len(Job.EnvNames) == 2\", variables: \
         {{V: x}}}}\n- {{name: F, enableIf: \"'G' in Job.EnvNames\", variables: {{V: x}}}}\n{STEP}"
    );
    Stages::of(names)
        .valid()
        .creates(
            &[],
            vec![
                Expect::EnteredOwn(0, &["E"]),
                Expect::Statuses(0, vec![Entered, Disabled]),
            ],
        )
        .run();
    let known_true = format!(
        "{WRAP_HEAD}parameterDefinitions: [{{name: N, type: STRING, default: '2'}}]\n\
         jobEnvironments:\n\
         - name: A\n  envParameterDefinitions: [{{name: N, type: INT, default: 1}}]\n  \
         enableIf: \"Env.Param.N > 0 or true\"\n  {WRAP}\n\
         - name: B\n  {WRAP}\n\
         steps:\n- name: S\n  dependencies: [{{environment: A, parameters: {{N: \"{{{{Param.N}}}}\"}}}}]\n  \
         {RUN}\n"
    );
    Stages::of(known_true)
        .rejects(&[&two_wrap_layers("steps[0]", &["'A'", "'B'"])])
        .run();
}

/// The `WRAP_ACTIONS` gate applies to an Environment whatever its
/// `enableIf`: a Job Environment and a Step Environment whose `enableIf` is
/// `false` are still rejected for defining wrap hooks without it.
#[test]
fn a_disabled_environments_wrap_hooks_still_need_the_extension() {
    let src = jt(&format!(
        "jobEnvironments:\n- name: W\n  enableIf: false\n  {WRAP}\n\
         steps:\n- name: S\n  stepEnvironments:\n  - name: L\n    enableIf: false\n    {WRAP}\n  \
         {RUN}\n"
    ));
    let mut expected = Vec::new();
    for path in ["jobEnvironments[0]", "steps[0] -> stepEnvironments[0]"] {
        for hook in ["onWrapEnvEnter", "onWrapTaskRun", "onWrapEnvExit"] {
            expected.push(at(
                &format!("{path} -> script -> actions -> {hook}"),
                &format!("{hook} requires the WRAP_ACTIONS extension."),
            ));
        }
    }
    job_err(
        &src,
        &expected.iter().map(String::as_str).collect::<Vec<_>>(),
    );
}
