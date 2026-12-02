// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: a Step must supply the parameters without a `default` of
//! every Environment that applies to it, whatever that Environment's own
//! `enableIf` (Template Schemas §3.2 constraint 7); the `enableIf` sees only
//! concrete values when the Job is created (§3.2.2 item 2); and before then
//! an `enableIf` is known when the Expression Language's rules for unknown
//! operands give it a value (§7.6 rule 5, Expression Language §2.1.6).

use crate::env_params_common::{always_false, env, table, Stages, HEAD, RUN};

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

/// §7.6 rule 5 and Expression Language §2.1.6: template validation knows an
/// `enableIf` when the rules for unknown operands give it a value, and
/// decides by it: an `ALWAYS` Environment's known `false` is an error, an
/// entry known `true` requests its Environment, one known `false` requests
/// nothing and declines a `BY_DEFAULT` one, and a `let` binding computed
/// only from literals is known too. An Environment's own `enableIf` is
/// known in its `hostRequirements` scope (§7.3.2), in a Job and an
/// Environment Template. One not known is left to job creation.
#[test]
fn an_enable_if_is_known_at_template_validation_by_the_rules_for_unknown_operands() {
    let audit_false = always_false("jobEnvironments[0]", "Audit", "every Step");
    let known_false = |e: &str| Stages::of(always(e)).rejects(&[&audit_false]);
    let not_known = |e: &str| Stages::of(always(e)).valid();
    // §3.2 constraint 5: `w` makes the entry known to be enabled, so its
    // undeclared key is an error at template validation.
    let env_fields = "activation: ALWAYS, envParameterDefinitions: [{name: X, type: STRING, \
                      default: a}], enableIf: \"Env.Param.X == 'a' and false\"";
    table(
        &[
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
        ],
        Stages::run,
    );
}
