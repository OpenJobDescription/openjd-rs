// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: a Step must supply the parameters without a `default` of
//! every Environment that applies to it, whatever that Environment's own
//! `enableIf` (Template Schemas §3.2 constraint 7); the `enableIf` sees only
//! concrete values when the Job is created (§3.2.2 item 2); and before then
//! an `enableIf` is known when the Expression Language's rules for unknown
//! operands give it a value (§7.6 rule 5, Expression Language §2.1.6).

use crate::env_params_common::{
    always_disabled, always_false, env, job_environment_without_default_and_plain_step,
    missing_parameters_message, table, Stages, DISABLED_NOTE, HEAD, RUN,
};

/// The constraint 7 error for Step 0, `A`, missing `names` of Job Environment `env`.
fn missing_job(names: &str, env: &str) -> String {
    format!(
        "steps[0]:\n\t{}",
        missing_parameters_message("A", &format!("{names} of Environment '{env}'"))
    )
}

/// A Job Template with one `ALWAYS` Job Environment `Audit` whose
/// `enableIf` is `enable_if`, over the BOOL Job Parameter `F`.
fn always(enable_if: &str) -> String {
    format!(
        "{HEAD}parameterDefinitions: [{{name: F, type: BOOL, default: true}}]\n\
         jobEnvironments:\n- name: Audit\n  activation: ALWAYS\n  enableIf: \"{enable_if}\"\n  \
         variables: {{V: x}}\n\
         steps:\n- name: A\n  {RUN}\n"
    )
}

/// A Job Template whose Step A has an entry with `enable_if` for the
/// `activation` Job Environment `Lic`, which has `Product` without a
/// default; the entry supplies nothing.
fn entry(activation: &str, enable_if: &str) -> String {
    format!(
        "{HEAD}parameterDefinitions: [{{name: F, type: BOOL, default: true}}]\n\
         jobEnvironments:\n- name: Lic\n  activation: {activation}\n  \
         envParameterDefinitions: [{{name: Product, type: STRING}}]\n  variables: {{V: x}}\n\
         steps:\n- name: A\n  dependencies: [{{environment: Lic, enableIf: \"{enable_if}\"}}]\n  \
         {RUN}\n"
    )
}

/// §3.2 constraint 7: a parameter without a `default` that a Step does not
/// supply is an error in the Step's definition whatever the Environment's
/// or the entry's `enableIf`, so template validation reports it even where
/// the `enableIf` is not known (§7.6 rule 5).
#[test]
fn a_missing_parameter_is_an_error_whatever_the_enable_if() {
    let missing_x = missing_job("'X'", "E");
    let missing_product = missing_job("'Product'", "Lic");
    // An entry that supplies Product leaves nothing certain: enabled it is
    // valid, and the disabled case is the entry's own error at job
    // creation.
    let supplied = entry("ALWAYS", "Param.F").replace(
        "enableIf: \"Param.F\"}",
        "enableIf: \"Param.F\", parameters: {Product: p}}",
    );
    let disabled = always_disabled("steps[0] -> dependencies[0] -> enableIf", "A", "'Lic'");
    table(
        &[
            // JT-190, JT-191: the enableIf would be false or true whatever
            // X is, but A does not supply X.
            (
                "Param.F and X",
                Stages::of(job_environment_without_default_and_plain_step(
                    "not Param.F and Env.Param.X == 'a'",
                ))
                .rejects(&[&missing_x]),
            ),
            (
                "X and false",
                Stages::of(job_environment_without_default_and_plain_step(
                    "Env.Param.X == 'a' and false",
                ))
                .rejects(&[&missing_x]),
            ),
            (
                "X or true",
                Stages::of(job_environment_without_default_and_plain_step(
                    "Env.Param.X == 'a' or true",
                ))
                .rejects(&[&missing_x]),
            ),
            (
                "false",
                Stages::of(job_environment_without_default_and_plain_step("false"))
                    .rejects(&[&missing_x]),
            ),
            (
                "Param.F",
                Stages::of(job_environment_without_default_and_plain_step("Param.F"))
                    .rejects(&[&missing_x]),
            ),
            // A's entry for the ALWAYS Lic has an enableIf that is not
            // known. If it is enabled, it leaves Product missing; if it is
            // disabled, it is an error of its own and supplies nothing.
            (
                "ALWAYS, entry not known",
                Stages::of(entry("ALWAYS", "Param.F")).rejects(&[&missing_product]),
            ),
            (
                "ALWAYS, entry not known, supplying Product",
                Stages::of(supplied)
                    .creates(&[], vec![])
                    .fails(&[("F", "false")], &[&disabled]),
            ),
        ],
        Stages::run,
    );
}

/// §7.6 rule 5 and Expression Language §2.1.6: template validation knows an
/// `enableIf` when the rules for unknown operands give it a value, and
/// decides by it: an `ALWAYS` Environment's known `false` is an error, an
/// entry known `true` requests its Environment, one known `false` requests
/// nothing and declines a `BY_DEFAULT` one, and a `let` binding computed
/// only from literals is known too. An Environment's own `enableIf` is
/// known in its `hostRequirements` scope (§7.3.2), in a Job and an
/// Environment Template. One not known is not checked here (§7.6 rule 6),
/// but when the Job is created.
#[test]
fn an_enable_if_is_known_at_template_validation_by_the_rules_for_unknown_operands() {
    let audit_false = always_false("jobEnvironments[0]", "Audit", "every Step");
    let known_false = |e: &str| Stages::of(always(e)).rejects(&[&audit_false]);
    let not_known = |e: &str| Stages::of(always(e)).valid();
    let missing_product = missing_job("'Product'", "Lic");
    // §3.2 constraint 5: `w` makes the entry known to be enabled, so its
    // undeclared key is an error at template validation.
    let let_bound = job_environment_without_default_and_plain_step("true").replace(
        "  - name: A\n",
        "  - name: A\n    let: [\"w = 1 > 0\"]\n    \
         dependencies: [{environment: E, enableIf: w, parameters: {X: a, Nope: b}}]\n",
    );
    let env_fields = "activation: ALWAYS, envParameterDefinitions: [{name: X, type: STRING, \
                      default: a}], enableIf: \"Env.Param.X == 'a' and false\"";
    let lic_disabled = always_disabled("steps[0] -> dependencies[0] -> enableIf", "A", "'Lic'");
    let lic_c7 = format!(
        "steps[0]:\n\t{}",
        missing_parameters_message(
            "A",
            &format!("'Product' of Environment 'Lic'{DISABLED_NOTE}")
        )
    );
    table(
        &[
            (
                "let from literals",
                Stages::of(let_bound).rejects(&[
                    "steps[0] -> dependencies[0] -> parameters -> Nope:\n\tStep 'A' supplies \
                     parameter 'Nope' to Environment 'E', which declares no such parameter. \
                     Declared: X.",
                ]),
            ),
            // JT-194, JT-198, JT-200: known to be false, so rejected.
            ("Param.F and false", known_false("Param.F and false")),
            ("false and Param.F", known_false("false and Param.F")),
            (
                "not (Param.F or true)",
                known_false("not (Param.F or true)"),
            ),
            (
                "not (true or Param.F)",
                known_false("not (true or Param.F)"),
            ),
            (
                "false if Param.F else false",
                known_false("false if Param.F else false"),
            ),
            (
                "(Param.F and false) or (Param.F and false)",
                known_false("(Param.F and false) or (Param.F and false)"),
            ),
            ("false", known_false("false")),
            // JT-195, JT-199, JT-201: not known, so valid; and known true.
            ("Param.F and true", not_known("Param.F and true")),
            ("Param.F or false", not_known("Param.F or false")),
            ("not Param.F", not_known("not Param.F")),
            (
                "true if Param.F else false",
                not_known("true if Param.F else false"),
            ),
            ("Param.F and Param.F", not_known("Param.F and Param.F")),
            ("Param.F or true", not_known("Param.F or true")),
            (
                "true if Param.F else true",
                not_known("true if Param.F else true"),
            ),
            ("true", not_known("true")),
            // Not known at template validation, false at job creation.
            (
                "Param.F and true, false at job creation",
                Stages::of(always("Param.F and true")).fails(
                    &[("F", "false")],
                    &[&always_false("jobEnvironments[0]", "Audit", "Step 'A'")],
                ),
            ),
            (
                "own enableIf in the hostRequirements scope",
                Stages::of(format!(
                    "{HEAD}jobEnvironments:\n- {{name: J, {env_fields}, variables: {{V: v}}}}\n\
                     steps:\n- name: A\n  {RUN}\n"
                ))
                .rejects(&[&always_false(
                    "jobEnvironments[0]",
                    "J",
                    "every Step",
                )]),
            ),
            (
                "own enableIf in the hostRequirements scope, ET",
                Stages::of(env(&format!("name: J, {env_fields}"))).rejects(&[&always_false(
                    "environment",
                    "J",
                    "every Step",
                )]),
            ),
            // JT-196, JT-152: known to be true, so the entry requests Lic,
            // and constraint 7 rejects it.
            (
                "entry Param.F or true",
                Stages::of(entry("ON_REQUEST", "Param.F or true")).rejects(&[&missing_product]),
            ),
            (
                "entry true",
                Stages::of(entry("ON_REQUEST", "true")).rejects(&[&missing_product]),
            ),
            (
                "entry true if Param.F else true",
                Stages::of(entry("ON_REQUEST", "true if Param.F else true"))
                    .rejects(&[&missing_product]),
            ),
            // JT-197: not known; disabled, it would request nothing.
            (
                "entry Param.F or false",
                Stages::of(entry("ON_REQUEST", "Param.F or false")).valid(),
            ),
            (
                "entry Param.F",
                Stages::of(entry("ON_REQUEST", "Param.F")).valid(),
            ),
            (
                "entry not Param.F",
                Stages::of(entry("ON_REQUEST", "not Param.F")).valid(),
            ),
            // Known to be false: it requests nothing, and declines a
            // BY_DEFAULT one, so Lic does not apply to A.
            (
                "entry known false, ON_REQUEST",
                Stages::of(entry("ON_REQUEST", "Param.F and false")).valid(),
            ),
            (
                "entry known false, BY_DEFAULT",
                Stages::of(entry("BY_DEFAULT", "Param.F and false")).valid(),
            ),
            // JT-202: known to be false for an ALWAYS one, an error.
            (
                "entry known false, ALWAYS",
                Stages::of(entry("ALWAYS", "Param.F and false")).rejects(&[&lic_disabled, &lic_c7]),
            ),
        ],
        Stages::run,
    );
}
