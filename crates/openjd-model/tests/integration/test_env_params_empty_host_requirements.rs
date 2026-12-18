// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` empty and discarded host requirements (Template Schemas
//! §3.3, RFC 0010): an empty `hostRequirements` is valid, a requirement
//! that resolves to nothing at job creation is discarded, the duplicate-name
//! rule applies to the requirements left, and an attribute's `anyOf` or
//! `allOf` may be one expression of type `list[string]?` (§3.3.2). Literal
//! empties stay errors, and without `ENV_PARAMS` the base rules hold.

use openjd_model::job::{
    AmountRequirement, AttributeRequirement, DiscardedHostRequirement, HostRequirementKind,
    HostRequirements,
};
use openjd_model::template::AttributeValues;

use crate::env_params_common::{
    all_of, amount, any_of, assert_message, at, create, create_err, create_ok, decode_table,
    decoding, decoding_with, discarded, env_ok, job_ok, jt, jt_with, reqs, table, yaml, ALLOW,
    ENV_HEAD, RUN, VARS,
};

// ── Helpers ─────────────────────────────────────────────────────────

/// A Job Template with `ENV_PARAMS`, `EXPR`, and `FEATURE_BUNDLE_1`, a
/// STRING Job Parameter `G` (default `""`), and one Step `S` with
/// `hostRequirements: {hr}` (YAML flow style).
fn step_hr(hr: &str) -> String {
    jt_with(
        "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
        &format!(
            "parameterDefinitions:\n- {{name: G, type: STRING, default: \"\"}}\n\
             steps:\n- name: S\n  hostRequirements: {hr}\n  {RUN}\n"
        ),
    )
}

/// As [`step_hr`], with the requirements on a Job Environment `E` that
/// declares STRING parameter `P` (default `""`) and every Step enters.
fn env_hr(hr: &str) -> String {
    jt_with(
        "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
        &format!(
            "jobEnvironments:\n- name: E\n  activation: ALWAYS\n  {VARS}\n  \
             envParameterDefinitions:\n  - {{name: P, type: STRING, default: \"\"}}\n  \
             hostRequirements: {hr}\nsteps:\n- name: S\n  {RUN}\n"
        ),
    )
}

// ── Template validation: empty objects and lists (§3.3 constraint 1) ──

#[test]
fn an_empty_host_requirements_is_valid_with_env_params() {
    // A Step (JT-173, JT-174), a Job Environment (JT-117), and an
    // Environment Template (ET-46).
    for hr in [
        "{}",
        "{amounts: [], attributes: []}",
        "{amounts: []}",
        "{attributes: []}",
    ] {
        job_ok(&step_hr(hr));
        job_ok(&env_hr(hr));
        env_ok(&format!(
            "{ENV_HEAD}environment:\n  name: E\n  {VARS}\n  hostRequirements: {hr}\n"
        ));
    }
}

// ── Template validation: `anyOf` / `allOf` as one expression (§3.3.2) ──

#[test]
fn any_of_and_all_of_may_be_one_expression() {
    // JT-177.
    let t = job_ok(&env_hr(
        "{attributes: [{name: custom:attr.m, anyOf: \"{{ [Env.Param.P] if Env.Param.P != '' \
         else None }}\", allOf: \"{{ ['a', 'b'] }}\"}]}",
    ));
    let a = &t.job_environments.as_ref().unwrap()[0]
        .host_requirements
        .as_ref()
        .unwrap()
        .attributes
        .as_ref()
        .unwrap()[0];
    assert!(matches!(a.any_of, Some(AttributeValues::Expression(_))));
}

/// §3.3.2: at template validation, a string `anyOf` or `allOf` must be
/// exactly one expression (and needs `ENV_PARAMS`), a rejected string gets
/// no expression checks, and an expression's static type and static result
/// are checked as the list form is.
#[test]
fn the_one_expression_form_at_template_validation() {
    let needs = "must be a list of values, not a string. A string holding one {{ }} expression \
                 is accepted in place of the list only with the ENV_PARAMS extension (Template \
                 Schemas §3.3.2).";
    let not_one = "must be a list of values, or a string that is exactly one {{ }} expression \
                   with no other text. A list has no string form, so the expression cannot be \
                   joined with other text (Template Schemas §3.3.2).";
    let attribute = |i: usize, field: &str| {
        format!("steps[0] -> hostRequirements -> attributes[{i}] -> {field}")
    };
    // An openjd-rs choice (specs/model/validation.md): no `int` or `float`
    // string form is an `<AttributeCapabilityValue>`, and an empty list is
    // an error too, so such an expression can never resolve to a valid
    // value. One that may resolve to `null` can, so it is accepted, as is a
    // list of `bool`, whose string forms are `true` and `false`.
    let numbers = |i: usize, field: &str, t: &str| {
        at(
            &attribute(i, field),
            &format!(
                "resolves to a {t}, whose elements can never be attribute values: a value must \
                 start with a letter or an underscore, and the string form of a number starts \
                 with a digit or a sign (Template Schemas §3.3.2.2)."
            ),
        )
    };
    let fifty_one: Vec<String> = (0..51).map(|i| format!("'v{i}'")).collect();
    let fifty: Vec<String> = (0..50).map(|i| format!("'v{i}'")).collect();
    decode_table(&[
        (
            // Structure rejects the string; pass 8, which runs after
            // structure errors too, must not then check it as an ENV_PARAMS
            // expression (an empty list, a list of numbers, the duplicate
            // rule).
            "a string without ENV_PARAMS gets no expression checks",
            decoding_with(
                &jt_with(
                    "EXPR",
                    &format!(
                        "parameterDefinitions:\n- {{name: LI, type: \"LIST[INT]\", default: [1]}}\n\
                         steps:\n- name: S\n  hostRequirements:\n    attributes:\n    \
                         - {{name: custom:attr.a, anyOf: \"{{{{ Param.LI }}}}\"}}\n    \
                         - {{name: custom:attr.b, allOf: \"{{{{ [] }}}}\"}}\n  {RUN}\n"
                    ),
                ),
                &["EXPR"],
                &[
                    &at(&attribute(0, "anyOf"), needs),
                    &at(&attribute(1, "allOf"), needs),
                ],
            ),
        ),
        (
            "a string that is not one expression gets no expression checks",
            decoding(
                &step_hr(
                    "{attributes: [{name: custom:attr.a, anyOf: \"{{ [1] }} {{ [2] }}\"}, {name: \
                     custom:attr.b, allOf: \" {{ [] }}\"}]}",
                ),
                &[
                    &at(&attribute(0, "anyOf"), not_one),
                    &at(&attribute(1, "allOf"), not_one),
                ],
            ),
        ),
        (
            // JT-178: a list has no string form.
            "a string must be exactly one expression",
            decoding(
                &step_hr(
                    "{attributes: [{name: custom:attr.a, anyOf: \"x{{Param.G}}\"}, {name: custom:attr.b, \
                     allOf: \"linux\"}, {name: custom:attr.c, anyOf: \"{{ ['a'] }} \"}, {name: \
                     custom:attr.d, anyOf: \"\"}]}",
                ),
                &[
                    &at(&attribute(0, "anyOf"), not_one),
                    &at(&attribute(1, "allOf"), not_one),
                    &at(&attribute(2, "anyOf"), not_one),
                    &at(&attribute(3, "anyOf"), not_one),
                ],
            ),
        ),
        (
            // JT-179: an INT does not coerce to `list[string]?`.
            "the static type must fit a list of strings",
            decoding(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  \
                     - {{name: N, type: INT, default: 1}}\n  hostRequirements:\n    attributes: \
                     [{{name: custom:attr.a, anyOf: \"{{{{ Env.Param.N }}}}\"}}]\nsteps:\n- name: S\n  {RUN}\n"
                )),
                &["jobEnvironments[0] -> hostRequirements -> attributes[0] -> anyOf:\n\tFailed \
                   to parse interpolation expression at [0, 17]. Cannot coerce int to \
                   list[string]?"],
            ),
        ),
        (
            "a list of numbers",
            decoding(
                &jt(&format!(
                    "parameterDefinitions:\n- {{name: L, type: \"LIST[INT]\", default: [1]}}\n\
                     - {{name: F, type: FLOAT, default: 1.5}}\n\
                     steps:\n- name: S\n  hostRequirements:\n    attributes:\n    \
                     - {{name: custom:attr.a, anyOf: \"{{{{ Param.L }}}}\"}}\n    \
                     - {{name: custom:attr.b, allOf: \"{{{{ [Param.F] }}}}\"}}\n    \
                     - {{name: custom:attr.c, anyOf: \"{{{{ [Param.F] if Param.F > 2 else None }}}}\"}}\n    \
                     - {{name: custom:attr.d, anyOf: \"{{{{ [Param.F > 2] }}}}\"}}\n  {RUN}\n"
                )),
                &[
                    &numbers(0, "anyOf", "list[int]"),
                    &numbers(1, "allOf", "list[float]"),
                ],
            ),
        ),
        (
            // A static list gets that one error, not one per element as
            // well; a choice of lists of numbers is a list of numbers too,
            // and so is one that may be empty, since `[]` is an error as
            // well.
            "a static, chosen or maybe-empty list of numbers",
            decoding(
                &jt(&format!(
                    "parameterDefinitions:\n- {{name: G, type: STRING, default: \"\"}}\n\
                     - {{name: LI, type: \"LIST[INT]\", default: [1]}}\n\
                     steps:\n- name: S\n  hostRequirements:\n    attributes:\n    \
                     - {{name: custom:attr.a, anyOf: \"{{{{ [1, 2.5] }}}}\"}}\n    \
                     - {{name: custom:attr.b, anyOf: \"{{{{ [1] if Param.G != '' else [2.5] }}}}\"}}\n    \
                     - {{name: custom:attr.c, anyOf: \"{{{{ Param.LI if Param.G != '' else [] }}}}\"}}\n    \
                     - {{name: custom:attr.d, anyOf: \"{{{{ [x * 2 for x in Param.LI] }}}}\"}}\n    \
                     - {{name: custom:attr.e, anyOf: \"{{{{ Param.LI if Param.G != '' else ['a'] }}}}\"}}\n  {RUN}\n"
                )),
                &[
                    &numbers(0, "anyOf", "list[float]"),
                    &numbers(1, "anyOf", "list[float] | list[int]"),
                    &numbers(2, "anyOf", "list[int] | list[nulltype]"),
                    &numbers(3, "anyOf", "list[int?]"),
                ],
            ),
        ),
        (
            "a static list result is checked",
            decoding(
                &step_hr(&format!(
                    "{{attributes: [{{name: custom:attr.a, anyOf: \"{{{{ [] }}}}\"}}, {{name: \
                     attr.worker.os.family, allOf: \"{{{{ ['linux', 'windows'] }}}}\"}}, {{name: \
                     custom:attr.c, anyOf: \"{{{{ ['ok', '9x'] }}}}\"}}, {{name: custom:attr.d, anyOf: \
                     \"{{{{ [{}] }}}}\"}}, {{name: attr.worker.cpu.arch, anyOf: \"{{{{ ['sparc'] }}}}\"}}]}}",
                    fifty_one.join(", ")
                )),
                &[
                    "steps[0] -> hostRequirements -> attributes[0] -> anyOf:\n\tresolves to an empty \
                     list. An empty list is not allowed; an expression that resolves to null omits the \
                     field instead (Template Schemas §3.3.2).",
                    "steps[0] -> hostRequirements -> attributes[1] -> allOf:\n\tsingle-valued attribute \
                     cannot have more than 1 element after resolution.",
                    "steps[0] -> hostRequirements -> attributes[2] -> anyOf:\n\tlist element 1: value \
                     '9x' contains invalid characters.",
                    "steps[0] -> hostRequirements -> attributes[3] -> anyOf:\n\tresolves to a list of 51 \
                     elements, exceeding the maximum of 50.",
                    "steps[0] -> hostRequirements -> attributes[4] -> anyOf:\n\tlist element 0: value \
                     'sparc' is not valid for attr.worker.cpu.arch.",
                ],
            ),
        ),
        (
            // A static `None` omits the field, and one value for the allOf
            // of a single-valued attribute and exactly 50 values are
            // allowed.
            "a static None, one single-valued value and 50 values",
            decoding(
                &step_hr(&format!(
                    "{{attributes: [{{name: custom:attr.a, anyOf: \"{{{{ None }}}}\"}}, {{name: \
                     attr.worker.os.family, allOf: \"{{{{ ['linux'] }}}}\"}}, {{name: custom:attr.d, anyOf: \
                     \"{{{{ [{}] }}}}\"}}]}}",
                    fifty.join(", ")
                )),
                &[],
            ),
        ),
    ]);
}

// ── Template validation: duplicates after discarding (§3.3, §7.6 rule 6) ──

/// §3.3 and §7.6 rule 6: at template validation, a duplicate name is an
/// error only when both requirements are kept whatever the values, and is
/// reported once; without `ENV_PARAMS` every duplicate is an error.
#[test]
fn duplicates_at_template_validation() {
    decode_table(&[
        (
            // JB-138's template: the second amount's bounds may both
            // resolve to `null`. Likewise an attribute written as one
            // expression.
            "one may be discarded",
            decoding(
                &env_hr(
                    "{amounts: [{name: amount.custom, min: 1}, {name: amount.custom, min: \"{{ 2 if \
                     Env.Param.P != '' else None }}\", max: \"{{ 4 if Env.Param.P != '' else None }}\"}], \
                     attributes: [{name: custom:attr.a, anyOf: [x]}, {name: custom:attr.a, anyOf: \"{{ \
                     [Env.Param.P] if Env.Param.P != '' else None }}\"}]}",
                ),
                &[],
            ),
        ),
        (
            "both kept whatever the values",
            decoding(
                &step_hr(
                    "{amounts: [{name: amount.custom, min: 1}, {name: amount.custom, max: \"{{ 2 }}\"}, \
                     {name: amount.other, min: \"{{ 1 if Param.G != '' else None }}\"}, {name: amount.other, \
                     max: 3}, {name: amount.other, max: \"{{ None }}\"}], attributes: [{name: \
                     custom:attr.a, anyOf: [x]}, {name: custom:attr.a, allOf: \"{{ ['y'] }}\"}, {name: \
                     custom:attr.b, anyOf: [x]}, {name: custom:attr.b, anyOf: [y]}]}",
                ),
                &[
                    // Structure reports the duplicates it can see from the
                    // text (attr.b); pass 8 reports the ones whose entries
                    // may be discarded until it resolves them. A static
                    // non-null bound keeps the amount.
                    "steps[0] -> hostRequirements -> attributes[3]:\n\tduplicate attribute name \
                     'custom:attr.b'.",
                    "steps[0] -> hostRequirements -> amounts[1]:\n\tduplicate amount name 'amount.custom'.",
                    "steps[0] -> hostRequirements -> attributes[1]:\n\tduplicate attribute name \
                     'custom:attr.a'.",
                ],
            ),
        ),
        (
            // §7.6 rule 6: a bound or expression whose static type has no
            // `null` keeps its requirement whatever the values are, so the
            // duplicate holds for every value and is reported at once.
            "bounds that cannot be null",
            decoding(
                &jt_with(
                    "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
                    &format!(
                        "parameterDefinitions:\n- {{name: F, type: FLOAT, default: 1}}\n\
                         - {{name: L, type: \"LIST[STRING]\", default: [a]}}\n\
                         steps:\n- name: S\n  hostRequirements:\n    amounts:\n    \
                         - {{name: amount.worker.vcpu, min: \"{{{{Param.F}}}}\"}}\n    \
                         - {{name: amount.worker.vcpu, max: \"{{{{Param.F}}}}\"}}\n    attributes:\n    \
                         - {{name: custom:attr.a, anyOf: \"{{{{Param.L}}}}\"}}\n    \
                         - {{name: custom:attr.a, anyOf: \"{{{{Param.L}}}}\"}}\n  {RUN}\n"
                    ),
                ),
                &[
                    "steps[0] -> hostRequirements -> amounts[1]:\n\tduplicate amount name \
                     'amount.worker.vcpu'.",
                    "steps[0] -> hostRequirements -> attributes[1]:\n\tduplicate attribute name \
                     'custom:attr.a'.",
                ],
            ),
        ),
        (
            // The middle entry may be discarded by its text, so structure
            // compares only the outer two; pass 8 sees that it is kept and
            // reports it, and must not report the third entry again.
            "reported once",
            decoding(
                &step_hr(
                    "{amounts: [{name: amount.x, min: 1}, {name: amount.x, min: \"{{ 2 }}\"}, {name: \
                     amount.x, min: 3}], attributes: [{name: custom:attr.a, anyOf: [x]}, {name: \
                     custom:attr.a, anyOf: \"{{ ['y'] }}\"}, {name: custom:attr.a, anyOf: [z]}]}",
                ),
                &[
                    "steps[0] -> hostRequirements -> amounts[2]:\n\tduplicate amount name 'amount.x'.",
                    "steps[0] -> hostRequirements -> attributes[2]:\n\tduplicate attribute name \
                     'custom:attr.a'.",
                    "steps[0] -> hostRequirements -> amounts[1]:\n\tduplicate amount name 'amount.x'.",
                    "steps[0] -> hostRequirements -> attributes[1]:\n\tduplicate attribute name \
                     'custom:attr.a'.",
                ],
            ),
        ),
        (
            "without ENV_PARAMS, whatever the bounds",
            decoding_with(
                &jt_with(
                    "EXPR, FEATURE_BUNDLE_1",
                    &format!(
                        "steps:\n- name: S\n  hostRequirements:\n    amounts:\n    - {{name: amount.custom, \
                         min: \"{{{{ None }}}}\"}}\n    - {{name: amount.custom, min: \"{{{{ None }}}}\"}}\n  {RUN}\n"
                    ),
                ),
                &["EXPR", "FEATURE_BUNDLE_1"],
                &["steps[0] -> hostRequirements -> amounts[1]:\n\tduplicate amount name 'amount.custom'."],
            ),
        ),
    ]);
}

// ── Job creation: discarding (§3.3) ─────────────────────────────────

/// What a Step's combined host requirements are, whole or one list of them.
enum Hr {
    /// `host_requirements`.
    Whole(Option<HostRequirements>),
    /// `host_requirements`' `amounts`.
    Amounts(Option<Vec<AmountRequirement>>),
    /// `host_requirements`' `attributes`.
    Attributes(Option<Vec<AttributeRequirement>>),
}

/// A [`discard_table`] row: a Job Template, its Job Parameter values, what
/// each Step's requirements are from the first, and the requirements
/// discarded for each Step, when checked.
type Discards = (
    String,
    &'static [(&'static str, &'static str)],
    Vec<Hr>,
    Option<Vec<Vec<DiscardedHostRequirement>>>,
);

/// [`table`] of [`Discards`] rows, each Job created by [`create_ok`].
fn discard_table(rows: &[(&str, Discards)]) {
    table(rows, |(src, params, steps, discarded)| {
        let c = create_ok(src, params);
        for (i, expected) in steps.iter().enumerate() {
            let hr = &c.steps[i].host_requirements;
            match expected {
                Hr::Whole(e) => assert_eq!(*hr, *e, "step {i}"),
                Hr::Amounts(e) => assert_eq!(hr.as_ref().unwrap().amounts, *e, "step {i}"),
                Hr::Attributes(e) => assert_eq!(hr.as_ref().unwrap().attributes, *e, "step {i}"),
            }
        }
        if let Some(discarded) = discarded {
            let per_step: Vec<_> = c
                .steps
                .iter()
                .map(|s| s.discarded_host_requirements.clone())
                .collect();
            assert_eq!(per_step, *discarded);
        }
    });
}

/// §3.3: an empty `hostRequirements` means no requirements, and an
/// Environment's adds nothing to the Step's own. A requirement whose
/// expressions all resolve to `null` is discarded (JB-132, JB-135), and
/// kept with a value; an attribute with one field left keeps only that
/// field. A discarded requirement is not a duplicate (JB-138), and takes no
/// part in combining: the Step keeps its own max alone, and a Step whose
/// own requirements are all discarded takes the Environment's. Discarded
/// requirements are listed per Step, the Step's own first, then the
/// Environment's.
#[test]
fn requirements_that_resolve_to_nothing_are_discarded() {
    let none = || Hr::Whole(None);
    let amount_src = step_hr(
        "{amounts: [{name: amount.custom, min: \"{{ 1 if Param.G != '' else None }}\"}, {name: \
         amount.kept, max: 2}]}",
    );
    let attribute_hr = "{attributes: [{name: custom:attr.a, anyOf: \"{{ [Param.G] if Param.G != \
                        '' else None }}\"}, {name: custom:attr.b, anyOf: \"{{ None }}\", allOf: \
                        \"{{ ['v'] if Param.G != '' else None }}\"}]}";
    let duplicate_src = step_hr(
        "{amounts: [{name: amount.custom, min: 1}, {name: amount.custom, min: \"{{ 2 if \
         Param.G != '' else None }}\"}], attributes: [{name: custom:attr.a, anyOf: [x]}, {name: \
         custom:attr.a, anyOf: \"{{ [Param.G] if Param.G != '' else None }}\"}]}",
    );
    let combining_src = jt_with(
        "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
        &format!(
            "parameterDefinitions:\n- {{name: G, type: STRING, default: \"\"}}\n\
             jobEnvironments:\n- name: E\n  activation: ALWAYS\n  {VARS}\n  hostRequirements:\n    \
             amounts: [{{name: amount.worker.gpu, min: \"{{{{ 9 if Param.G != '' else None }}}}\"}}]\n    \
             attributes: [{{name: attr.worker.os.family, anyOf: [linux]}}]\n\
             steps:\n- name: S\n  hostRequirements:\n    amounts: [{{name: amount.worker.gpu, max: 4}}, \
             {{name: amount.custom, max: \"{{{{ 1 if Param.G != '' else None }}}}\"}}]\n  {RUN}\n\
             - name: T\n  hostRequirements:\n    amounts: [{{name: amount.custom, max: \"{{{{ 1 if \
             Param.G != '' else None }}}}\"}}]\n  {RUN}\n"
        ),
    );
    let own_then_e = vec![
        discarded(None, HostRequirementKind::Amount, "amount.custom"),
        discarded(Some("E"), HostRequirementKind::Amount, "amount.worker.gpu"),
    ];
    discard_table(&[
        (
            "an empty object on a Step",
            (step_hr("{}"), &[], vec![none()], Some(vec![Vec::new()])),
        ),
        (
            "an empty object on an Environment",
            (env_hr("{}"), &[], vec![none()], None),
        ),
        (
            "empty lists on a Step",
            (
                step_hr("{amounts: [], attributes: []}"),
                &[],
                vec![none()],
                Some(vec![Vec::new()]),
            ),
        ),
        (
            "empty lists on an Environment",
            (
                env_hr("{amounts: [], attributes: []}"),
                &[],
                vec![none()],
                None,
            ),
        ),
        (
            "an amount whose bounds resolve to null",
            (
                amount_src.clone(),
                &[],
                vec![Hr::Whole(reqs(
                    vec![amount("amount.kept", None, Some(2.0))],
                    vec![],
                ))],
                Some(vec![vec![discarded(
                    None,
                    HostRequirementKind::Amount,
                    "amount.custom",
                )]]),
            ),
        ),
        (
            "an amount with a value is kept",
            (
                amount_src,
                &[("G", "x")],
                vec![Hr::Amounts(Some(vec![
                    amount("amount.custom", Some(1.0), None),
                    amount("amount.kept", None, Some(2.0)),
                ]))],
                Some(vec![Vec::new()]),
            ),
        ),
        (
            "attributes whose expressions resolve to null, on a Step",
            (
                step_hr(attribute_hr),
                &[],
                vec![none()],
                Some(vec![vec![
                    discarded(None, HostRequirementKind::Attribute, "custom:attr.a"),
                    discarded(None, HostRequirementKind::Attribute, "custom:attr.b"),
                ]]),
            ),
        ),
        (
            "an attribute with one field left keeps only that field",
            (
                step_hr(attribute_hr),
                &[("G", "g")],
                vec![Hr::Attributes(Some(vec![
                    any_of("custom:attr.a", &["g"]),
                    all_of("custom:attr.b", &["v"]),
                ]))],
                None,
            ),
        ),
        (
            "attributes whose expressions resolve to null, on a Job Environment",
            (
                env_hr(&attribute_hr.replace("Param.G", "Env.Param.P")),
                &[],
                vec![none()],
                Some(vec![vec![
                    discarded(Some("E"), HostRequirementKind::Attribute, "custom:attr.a"),
                    discarded(Some("E"), HostRequirementKind::Attribute, "custom:attr.b"),
                ]]),
            ),
        ),
        (
            "a discarded requirement is not a duplicate",
            (
                duplicate_src,
                &[],
                vec![Hr::Whole(reqs(
                    vec![amount("amount.custom", Some(1.0), None)],
                    vec![any_of("custom:attr.a", &["x"])],
                ))],
                None,
            ),
        ),
        (
            "discarded requirements take no part in combining",
            (
                combining_src,
                &[],
                vec![
                    Hr::Whole(reqs(
                        vec![amount("amount.worker.gpu", None, Some(4.0))],
                        vec![any_of("attr.worker.os.family", &["linux"])],
                    )),
                    Hr::Whole(reqs(
                        vec![],
                        vec![any_of("attr.worker.os.family", &["linux"])],
                    )),
                ],
                Some(vec![own_then_e.clone(), own_then_e]),
            ),
        ),
    ]);
}

/// How job creation fails: with this whole message, or with exactly these
/// errors for `JobTemplate`.
enum Fails {
    Message(String),
    Errors(Vec<String>),
}

/// A row of [`a_resolved_requirement_the_list_form_rejects_is_an_error`]: a
/// Job Template, its Job Parameter values, and how job creation fails.
type Failing = (String, &'static [(&'static str, &'static str)], Fails);

/// §3.3 and §3.3.2 at job creation: a requirement that resolves to a value
/// the list form does not allow is an error, naming its field. A string
/// result does not fit `list[string]?`; a list whose items all resolve to
/// `null` is not discarded (JB-133); an expression that resolves to an empty
/// list is an error (JB-136); and the duplicate a discarded requirement
/// would have left is still an error once it is kept (JB-138).
#[test]
fn a_resolved_requirement_the_list_form_rejects_is_an_error() {
    // The static type `string | list[string]` passes template validation.
    let src = |field: &str| {
        step_hr(&format!(
            "{{attributes: [{{name: custom:attr.a, {field}: \"{{{{ Param.G if Param.G == 'z' else \
             [Param.G] }}}}\"}}]}}"
        ))
    };
    let coerce = |field: &str| {
        Fails::Message(format!(
            "Format string error: steps[0] -> hostRequirements -> attributes[0] -> {field}: \
             Cannot coerce string to list[string]?\n  Param.G if Param.G == 'z' else \
             [Param.G]\n  ~~~~~~^"
        ))
    };
    let errors = |e: &[&str]| Fails::Errors(e.iter().map(|s| s.to_string()).collect());
    let rows: Vec<(&str, Failing)> = vec![
        (
            "an anyOf that resolves to a string",
            (src("anyOf"), &[("G", "z")], coerce("anyOf")),
        ),
        (
            "an allOf that resolves to a string",
            (src("allOf"), &[("G", "z")], coerce("allOf")),
        ),
        (
            "a list-form item that fails to resolve",
            (
                step_hr(
                    "{attributes: [{name: custom:attr.a, anyOf: [\"{{ Param.G if Param.G == 'z' else \
                     [[Param.G]] }}\"]}]}",
                ),
                &[("G", "y")],
                Fails::Message(
                    "Format string error: Cannot coerce list[list[string]] to list[string] | string | \
                     nulltype\n  Param.G if Param.G == \
                     'z' else [[Param.G]]\n                                 ^~~~~~~~~~~"
                        .to_string(),
                ),
            ),
        ),
        (
            "an Environment's names the field through its path",
            (
                env_hr(
                    "{attributes: [{name: custom:attr.a, anyOf: \"{{ Env.Param.P if Env.Param.P == '' \
                     else [Env.Param.P] }}\"}]}",
                ),
                &[],
                errors(&[
                    "jobEnvironments[0] -> hostRequirements -> attributes[0] -> anyOf:\n\t\
                   Format string error: Cannot coerce string to list[string]?. Resolved for Step 'S'.",
                ]),
            ),
        ),
        (
            "a list whose items all resolve to null",
            (
                step_hr(
                    "{attributes: [{name: custom:attr.flavor, anyOf: [\"{{ Param.G if Param.G != '' \
                     else None }}\"]}]}",
                ),
                &[],
                Fails::Message(
                    "Validation error: steps[0] -> hostRequirements -> attributes[0] -> anyOf: attribute \
                     'custom:attr.flavor' of Step 'S' has no anyOf values after resolution. An empty list \
                     is not allowed (Template Schemas §3.3.2); to have no requirement, write the field as \
                     one expression that resolves to null"
                        .to_string(),
                ),
            ),
        ),
        (
            "an expression that resolves to an empty list, on a Step",
            (
                step_hr(
                    "{attributes: [{name: custom:attr.flavor, anyOf: \"{{ [f for f in [Param.G] if f \
                     != ''] }}\"}]}",
                ),
                &[],
                Fails::Message(
                    "Validation error: steps[0] -> hostRequirements -> attributes[0] -> anyOf: attribute \
                     'custom:attr.flavor' of Step 'S' has no anyOf values after resolution. An empty list \
                     is not allowed (Template Schemas §3.3.2); an expression that resolves to null omits \
                     the field instead"
                        .to_string(),
                ),
            ),
        ),
        (
            "an expression that resolves to an empty list, on an Environment",
            (
                env_hr(
                    "{attributes: [{name: custom:attr.flavor, allOf: \"{{ [f for f in [Env.Param.P] if f \
                     != ''] }}\"}]}",
                ),
                &[],
                errors(&[
                    "jobEnvironments[0] -> hostRequirements -> attributes[0] -> allOf:\n\t\
                   attribute 'custom:attr.flavor' of Environment 'E' has no allOf values after \
                   resolution. An empty list is not allowed (Template Schemas §3.3.2); an expression \
                   that resolves to null omits the field instead. Resolved for Step 'S'.",
                ]),
            ),
        ),
        (
            "a kept duplicate is an error",
            (
                step_hr(
                    "{amounts: [{name: amount.custom, min: 1}, {name: amount.custom, min: \"{{ 2 if \
                     Param.G != '' else None }}\"}], attributes: [{name: custom:attr.a, anyOf: [x]}, {name: \
                     custom:attr.a, anyOf: \"{{ [Param.G] if Param.G != '' else None }}\"}]}",
                ),
                &[("G", "g")],
                errors(&[
                    "steps[0] -> hostRequirements -> amounts[1]:\n\tduplicate amount name 'amount.custom'.",
                ]),
            ),
        ),
    ];
    table(&rows, |(src, params, fails)| match fails {
        Fails::Message(m) => assert_message(create(src, params), m),
        Fails::Errors(e) => {
            let e: Vec<&str> = e.iter().map(String::as_str).collect();
            create_err(src, params, &e)
        }
    });
}

#[test]
fn an_expressions_list_result_is_checked_as_the_list_form_is() {
    let src = |field: &str, name: &str| {
        step_hr(&format!(
            "{{attributes: [{{name: {name}, {field}: \"{{{{ Param.G.split(',') if Param.G != '' \
             else None }}}}\"}}]}}"
        ))
    };
    let c = create_ok(&src("allOf", "custom:attr.a"), &[("G", "a,x")]);
    assert_eq!(
        c.steps[0].host_requirements.as_ref().unwrap().attributes,
        Some(vec![all_of("custom:attr.a", &["a", "x"])])
    );
    // Exactly 50 values are allowed.
    let fifty: Vec<String> = (0..50).map(|i| format!("v{i}")).collect();
    let c = create_ok(&src("anyOf", "custom:attr.a"), &[("G", &fifty.join(","))]);
    assert_eq!(
        c.steps[0]
            .host_requirements
            .as_ref()
            .unwrap()
            .attributes
            .as_ref()
            .unwrap()[0]
            .any_of
            .as_ref()
            .map(Vec::len),
        Some(50)
    );
    let fifty_one: Vec<String> = (0..51).map(|i| format!("v{i}")).collect();
    for (field, name, value, expected) in [
        (
            // The field has no elements in the template, so the error is
            // at the field, naming the element, as template validation does.
            "anyOf",
            "custom:attr.a",
            "ok,9x",
            "Model validation error: 1 validation error for JobTemplate\n\
             steps[0] -> hostRequirements -> attributes[0] -> anyOf:\n\tlist element 1: value \
             '9x' contains invalid characters.",
        ),
        (
            "anyOf",
            "attr.worker.os.family",
            "linux,beos",
            "Model validation error: 1 validation error for JobTemplate\n\
             steps[0] -> hostRequirements -> attributes[0] -> anyOf:\n\tlist element 1: value \
             'beos' is not valid for attr.worker.os.family.",
        ),
        (
            "allOf",
            "attr.worker.os.family",
            "linux,windows",
            "Validation error: steps[0] -> hostRequirements -> attributes[0] -> allOf: \
             single-valued attribute cannot have more than 1 element after resolution",
        ),
        (
            "anyOf",
            "custom:attr.a",
            &fifty_one.join(","),
            "Validation error: steps[0] -> hostRequirements -> attributes[0] -> anyOf: attribute \
             'custom:attr.a' of Step 'S' has 51 anyOf values after resolution, exceeding the \
             maximum of 50 (Template Schemas §3.3.2)",
        ),
    ] {
        assert_message(create(&src(field, name), &[("G", value)]), expected);
    }
}

// ── Decode errors ─────────────────────────────────────────────────────

fn list_param_hr(extensions: &str, hr: &str) -> String {
    jt_with(
        extensions,
        &format!(
            "parameterDefinitions:\n- {{name: L, type: 'LIST[STRING]', default: [a, b]}}\n\
             - {{name: LI, type: 'LIST[INT]', default: [1]}}\n\
             steps:\n- name: S\n  hostRequirements: {hr}\n  {RUN}\n"
        ),
    )
}

/// The error at `path` for the format string `{{ expr }}`, a list of lists
/// that cannot be coerced to `target`: job creation's message, with its
/// expression and caret lines, in the form of a failed format string.
fn list_of_lists(path: &str, expr: &str, own: &str, target: &str) -> String {
    format!(
        "{path}:\n\tFailed to parse interpolation expression at [0, {}]. Cannot coerce {own} to \
         {target}\n  {expr}\n  ^{}",
        expr.len() + 6,
        "~".repeat(expr.len() - 1)
    )
}

/// An attribute's `anyOf` or `allOf` written as one expression whose
/// static type is a list of lists of scalars, or a choice of such lists and
/// the empty list, cannot be coerced to `list[string]?`, so job creation
/// fails on it whenever it resolves the field: with the coercion error, or,
/// for an empty list, as an empty `anyOf` or `allOf`. Job creation resolves
/// a Step's `hostRequirements` for every Job, and an Environment's too: for
/// the Steps that enter it and those for which it is superseded, or else
/// once for the Job (§4 `<Environment>` items 5 and 7, §7.4.1 step 8). So
/// with `ENV_PARAMS`, template validation reports such a requirement of a
/// Step, a Job Environment or an Environment Template with job creation's
/// coercion message (§7.6 rule 6). The
/// type-level coercion lets any list convert to any list type, since the
/// empty list does, so the check with the target alone passes it. A list
/// item is not checked this way: one that resolves to an empty list
/// flattens to no values, which job creation accepts beside other items.
#[test]
fn a_list_of_lists_is_rejected_with_job_creations_coercion_error() {
    let ep = "ENV_PARAMS, EXPR";
    let attr = |field: &str| format!("steps[0] -> hostRequirements -> attributes[0] -> {field}");
    let flat = "list[string]?";
    let nested = "list[list[string]]";
    let job_env_attr =
        |field: &str| format!("jobEnvironments[0] -> hostRequirements -> attributes[0] -> {field}");
    let env_template_attr =
        |field: &str| format!("environment -> hostRequirements -> attributes[0] -> {field}");
    // A Job Environment and an Environment Template with a LIST[STRING]
    // parameter `P` and the `hostRequirements` `hr` (YAML flow style).
    let job_env_hr = |extensions: &str, hr: &str| {
        jt_with(
            extensions,
            &format!(
                "jobEnvironments:\n- name: E\n  activation: ALWAYS\n  variables: {{V: x}}\n  \
                 envParameterDefinitions: [{{name: P, type: 'LIST[STRING]', default: [a]}}]\n  \
                 hostRequirements: {hr}\n\
                 steps:\n- name: S\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
            ),
        )
    };
    let env_template_hr = |hr: &str| {
        format!(
            "{ENV_HEAD}environment:\n  name: E\n  {VARS}\n  envParameterDefinitions: \
             [{{name: P, type: 'LIST[STRING]', default: [a]}}]\n  hostRequirements: {hr}\n"
        )
    };
    decode_table(&[
        (
            "an anyOf expression",
            decoding(
                &list_param_hr(ep, "{attributes: [{name: attr.a, anyOf: \"{{ [Param.L] }}\"}]}"),
                &[&list_of_lists(&attr("anyOf"), "[Param.L]", nested, flat)],
            ),
        ),
        (
            "an allOf expression",
            decoding(
                &list_param_hr(ep, "{attributes: [{name: attr.a, allOf: \"{{ [Param.L] }}\"}]}"),
                &[&list_of_lists(&attr("allOf"), "[Param.L]", nested, flat)],
            ),
        ),
        (
            "an empty list of lists",
            decoding(
                &list_param_hr(
                    ep,
                    "{attributes: [{name: attr.a, anyOf: \"{{ [Param.L][0:0] }}\"}]}",
                ),
                &[&list_of_lists(&attr("anyOf"), "[Param.L][0:0]", nested, flat)],
            ),
        ),
        (
            "every branch a list of lists",
            decoding(
                &list_param_hr(
                    ep,
                    "{attributes: [{name: attr.a, anyOf: \"{{ [Param.L] if Param.L == [] else \
                     [Param.L, Param.L] }}\"}]}",
                ),
                &[&list_of_lists(
                    &attr("anyOf"),
                    "[Param.L] if Param.L == [] else [Param.L, Param.L]",
                    nested,
                    flat,
                )],
            ),
        ),
        (
            "a choice of lists of lists",
            decoding(
                &list_param_hr(
                    ep,
                    "{attributes: [{name: attr.a, anyOf: \"{{ [Param.L] if Param.L == [] else \
                     [Param.LI] }}\"}]}",
                ),
                &[&list_of_lists(
                    &attr("anyOf"),
                    "[Param.L] if Param.L == [] else [Param.LI]",
                    "list[list[int]] | list[list[string]]",
                    flat,
                )],
            ),
        ),
        (
            "a list of lists that may be empty",
            decoding(
                &list_param_hr(
                    ep,
                    "{attributes: [{name: attr.a, anyOf: \"{{ [Param.L] if Param.L == [] else [] \
                     }}\"}]}",
                ),
                &[&list_of_lists(
                    &attr("anyOf"),
                    "[Param.L] if Param.L == [] else []",
                    "list[list[string]] | list[nulltype]",
                    flat,
                )],
            ),
        ),
        (
            "a static list of lists, with one error",
            decoding(
                &list_param_hr(ep, "{attributes: [{name: attr.a, anyOf: \"{{ [['a']] }}\"}]}"),
                &[&list_of_lists(&attr("anyOf"), "[['a']]", nested, flat)],
            ),
        ),
        // An Environment's requirement is rejected the same way, since job
        // creation resolves it for every Job (§4 `<Environment>` item 5).
        (
            "a Job Environment's requirement",
            decoding(
                &job_env_hr(ep, "{attributes: [{name: attr.a, allOf: \"{{ [Env.Param.P] }}\"}]}"),
                &[&list_of_lists(&job_env_attr("allOf"), "[Env.Param.P]", nested, flat)],
            ),
        ),
        (
            "a Job Environment's static list of lists",
            decoding(
                &job_env_hr(ep, "{attributes: [{name: attr.a, anyOf: \"{{ [['a']] }}\"}]}"),
                &[&list_of_lists(&job_env_attr("anyOf"), "[['a']]", nested, flat)],
            ),
        ),
        (
            "a Job Environment's list of lists that may be empty",
            decoding(
                &job_env_hr(
                    ep,
                    "{attributes: [{name: attr.a, anyOf: \"{{ [Env.Param.P] if Env.Param.P == [] \
                     else [] }}\"}]}",
                ),
                &[&list_of_lists(
                    &job_env_attr("anyOf"),
                    "[Env.Param.P] if Env.Param.P == [] else []",
                    "list[list[string]] | list[nulltype]",
                    flat,
                )],
            ),
        ),
        (
            "an Environment Template's requirement",
            decoding(
                &env_template_hr("{attributes: [{name: attr.a, anyOf: \"{{ [Env.Param.P] }}\"}]}"),
                &[&list_of_lists(&env_template_attr("anyOf"), "[Env.Param.P]", nested, flat)],
            ),
        ),
        (
            "an Environment Template's static list of lists",
            decoding(
                &env_template_hr("{attributes: [{name: attr.a, allOf: \"{{ [['a']] }}\"}]}"),
                &[&list_of_lists(&env_template_attr("allOf"), "[['a']]", nested, flat)],
            ),
        ),
        (
            "an Environment Template's list of lists that may be empty",
            decoding(
                &env_template_hr(
                    "{attributes: [{name: attr.a, anyOf: \"{{ [Env.Param.P] if Env.Param.P == [] \
                     else [] }}\"}]}",
                ),
                &[&list_of_lists(
                    &env_template_attr("anyOf"),
                    "[Env.Param.P] if Env.Param.P == [] else []",
                    "list[list[string]] | list[nulltype]",
                    flat,
                )],
            ),
        ),
        // Valid: a flat list, a list that may be null, and list items.
        (
            "a flat list",
            decoding(
                &list_param_hr(ep, "{attributes: [{name: attr.a, anyOf: \"{{ Param.L }}\"}]}"),
                &[],
            ),
        ),
        (
            "a list of lists or null",
            decoding(
                &list_param_hr(
                    ep,
                    "{attributes: [{name: attr.a, anyOf: \"{{ [Param.L] if Param.L == [] else None \
                     }}\"}]}",
                ),
                &[],
            ),
        ),
        (
            "a choice of a list of lists and a list of strings",
            decoding(
                &list_param_hr(
                    ep,
                    "{attributes: [{name: attr.a, anyOf: \"{{ [Param.L] if Param.L == [] else \
                     Param.L }}\"}]}",
                ),
                &[],
            ),
        ),
        (
            "a list item that is a list of lists",
            decoding(
                &list_param_hr(ep, "{attributes: [{name: attr.a, anyOf: [x, \"{{ [Param.L][0:0] }}\"]}]}"),
                &[],
            ),
        ),
        (
            "an element of a list of lists",
            decoding(
                &list_param_hr(ep, "{attributes: [{name: attr.a, anyOf: [\"{{ [Param.L][0] }}\"]}]}"),
                &[],
            ),
        ),
        // A deeper list is left to job creation, which stops on its depth.
        (
            "a list nested three deep",
            decoding(
                &list_param_hr(ep, "{attributes: [{name: attr.a, anyOf: \"{{ [[Param.L]] }}\"}]}"),
                &[],
            ),
        ),
    ]);
}

/// Job creation's check of an Environment's `hostRequirements` resolved
/// once for the Job, with every `Env.Param.*` unresolved (§4
/// `<Environment>` item 5), rejects the same list of lists as template
/// validation does, so the two agree for an Environment that no Step
/// enters. The Job Template is edited after template validation, which
/// would reject it first.
#[test]
fn a_list_of_lists_resolved_once_for_the_job_is_rejected() {
    let path = "jobEnvironments[0] -> hostRequirements -> attributes[0] -> anyOf";
    let note = "Resolved once for the Job, since no Step resolved them, with every Env.Param.* \
                and Env.RawParam.* unresolved.";
    for (expr, own) in [
        ("[Env.Param.P]", "list[list[string]]"),
        (
            "[Env.Param.P] if Env.Param.P == [] else []",
            "list[list[string]] | list[nulltype]",
        ),
    ] {
        let mut jt = job_ok(&env_hr("{attributes: [{name: attr.a, anyOf: [x]}]}"));
        let env = &mut jt.job_environments.as_mut().unwrap()[0];
        env.activation = Some(openjd_model::template::EnvironmentActivation::OnRequest);
        env.env_parameter_definitions = Some(
            serde_json::from_value(
                yaml("d: [{name: P, type: 'LIST[STRING]', default: [a]}]")["d"].clone(),
            )
            .unwrap(),
        );
        env.host_requirements
            .as_mut()
            .unwrap()
            .attributes
            .as_mut()
            .unwrap()[0]
            .any_of = Some(AttributeValues::Expression(
            openjd_model::FormatString::new(&format!("{{{{ {expr} }}}}")).unwrap(),
        ));
        let err = crate::env_params_common::Submission::of(jt, &[])
            .create()
            .expect_err("expected job creation to fail");
        assert_eq!(
            err.to_string(),
            format!(
                "Model validation error: 1 validation error for JobTemplate\n{path}:\n\tFormat \
                 string error: Cannot coerce {own} to list[string]?. {note}\n  {expr}\n  ^{}",
                "~".repeat(expr.len() - 1)
            )
        );
    }
}

// ── Decode errors ─────────────────────────────────────────────────────

#[test]
fn an_any_of_that_is_neither_a_list_nor_a_string_is_a_decode_error() {
    for (value, kind) in [
        ("5", "integer `5`"),
        ("1.5", "floating point `1.5`"),
        ("true", "boolean `true`"),
        ("{a: 1}", "map"),
    ] {
        let err = openjd_model::decode_job_template(
            yaml(&step_hr(&format!(
                "{{attributes: [{{name: custom:attr.a, anyOf: {value}}}]}}"
            ))),
            Some(ALLOW),
            &openjd_model::CallerLimits::default(),
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "Validation error: 'jobtemplate-2023-09' failed checks: steps[0] -> hostRequirements \
                 -> attributes[0] -> anyOf: invalid type: {kind}, expected a list of values, or (with ENV_PARAMS) a string holding one {{{{ }}}} \
                 expression"
            )
        );
    }
}

// ── Job creation of the expression form (§3.3.2) ─────────────────────

/// The path options these tests create Jobs with. `PathParameterOptions::new`
/// reads paths in the host path format, so the job template directory must
/// be absolute on the host: `C:\tmp` on Windows and `/tmp` elsewhere, as in
/// `test_caller_limits.rs`.
fn path_options() -> openjd_model::PathParameterOptions<'static> {
    let dir = if cfg!(windows) { r"C:\tmp" } else { "/tmp" };
    openjd_model::PathParameterOptions::new(dir, dir)
}

/// Create the Job from `src`, with its defaults, and return its first
/// Step's attribute requirements or the error's text.
fn created_attributes(src: &str) -> Result<String, String> {
    let jt = job_ok(src);
    let opts = path_options();
    let params =
        openjd_model::preprocess_job_parameters(&jt, &Default::default(), &[], &opts).unwrap();
    let ctx = jt
        .default_validation_context()
        .with_caller_limits(openjd_model::CallerLimits::default());
    openjd_model::create_job(&jt, &[], &params, &ctx)
        .map(|job| format!("{:?}", job.steps[0].host_requirements))
        .map_err(|e| e.to_string())
}

/// A Job Template whose Step has the attribute `attr` (YAML flow style),
/// a LIST[STRING] Job Parameter `L` of 51 values, and a STRING `N`.
fn expression_job(attr: &str) -> String {
    let many: Vec<String> = (0..51).map(|i| format!("v{i}")).collect();
    jt_with(
        "ENV_PARAMS, EXPR",
        &format!(
            "parameterDefinitions:\n- {{name: L, type: 'LIST[STRING]', default: [{}]}}\n\
             - {{name: N, type: STRING, default: x}}\n\
             steps:\n- name: S\n  hostRequirements:\n    attributes: [{attr}]\n  {RUN}\n",
            many.join(", ")
        ),
    )
}

/// A Job Template and what creating its Job gives: text in the first
/// Step's requirements, or the whole error.
type Creation<'a> = (String, Result<&'a str, String>);

/// The expression form at job creation: the 50-value maximum, a `null`
/// that omits its field (and an attribute left with neither field is
/// discarded, §3.3 item 2), an element reported at the field, an evaluation
/// error at its path, and the single-valued rule on a name in any case.
#[test]
fn the_expression_form_at_job_creation() {
    let path = "steps[0] -> hostRequirements -> attributes[0]";
    let rows: Vec<(&str, Creation)> = vec![
        (
            "more than 50 values",
            (
                expression_job("{name: attr.custom, anyOf: \"{{ Param.L }}\"}"),
                Err(format!(
                    "Validation error: {path} -> anyOf: attribute 'attr.custom' of Step 'S' has 51 \
                     anyOf values after resolution, exceeding the maximum of 50 (Template Schemas \
                     §3.3.2)"
                )),
            ),
        ),
        (
            "50 values",
            (
                expression_job("{name: attr.custom, anyOf: \"{{ Param.L[0:50] }}\"}"),
                Ok("\"v49\"]), all_of: None"),
            ),
        ),
        (
            "an empty list",
            (
                expression_job("{name: attr.custom, anyOf: \"{{ [] if Param.N == 'x' else ['a'] }}\"}"),
                Err(format!(
                    "Validation error: {path} -> anyOf: attribute 'attr.custom' of Step 'S' has no \
                     anyOf values after resolution. An empty list is not allowed (Template Schemas \
                     §3.3.2); an expression that resolves to null omits the field instead"
                )),
            ),
        ),
        (
            "null omits its field",
            (
                expression_job(
                    "{name: attr.custom, anyOf: \"{{ None if Param.N == 'x' else ['a'] }}\", allOf: [b]}",
                ),
                Ok("Some(HostRequirements { amounts: None, attributes: Some([AttributeRequirement { name: \"attr.custom\", any_of: None, all_of: Some([\"b\"]) }]) })"),
            ),
        ),
        (
            "null leaves no field, so the attribute is discarded",
            (
                expression_job("{name: attr.custom, anyOf: \"{{ None if Param.N == 'x' else ['a'] }}\"}"),
                Ok("None"),
            ),
        ),
        (
            "a bad element",
            (
                expression_job("{name: attr.custom, anyOf: \"{{ [Param.N + '!'] }}\"}"),
                Err(format!(
                    "Model validation error: 1 validation error for JobTemplate\n{path} -> anyOf:\n\tlist element 0: value 'x!' contains invalid characters."
                )),
            ),
        ),
        (
            "an evaluation error",
            (
                expression_job(
                    "{name: attr.custom, anyOf: \"{{ [Param.L] if Param.N == 'x' else ['a'] }}\"}",
                ),
                Err(format!(
                    "Format string error: {path} -> anyOf: Cannot coerce list[list[string]] to list[string]?\n  [Param.L] if Param.N == 'x' else ['a']\n  ^~~~~~~~~"
                )),
            ),
        ),
        (
            "a single-valued name in another case",
            (
                expression_job(
                    "{name: \"{{ 'Attr.Worker.OS.Family' if Param.N == 'x' else 'attr.worker.os.family' }}\", allOf: [linux, windows]}",
                ),
                Err(format!(
                    "Validation error: {path} -> allOf: single-valued attribute cannot have more than 1 element after resolution"
                )),
            ),
        ),
    ];
    crate::env_params_common::table(&rows, |(doc, want)| {
        let got = created_attributes(doc);
        match (want, &got) {
            (Ok(w), Ok(g)) => assert!(g.contains(w), "{g}"),
            (Err(w), Err(g)) => assert_eq!(g, w),
            _ => panic!("{got:?}"),
        }
    });
}

/// The expression form's evaluation error at job creation carries the
/// expression as written and no position, since the caret in its message
/// marks the failing part.
#[test]
fn the_expression_forms_evaluation_error_carries_the_expression() {
    let raw = "{{ [Param.L] if Param.N == 'x' else ['a'] }}";
    let jt = job_ok(&expression_job(&format!(
        "{{name: attr.custom, anyOf: \"{raw}\"}}"
    )));
    let opts = path_options();
    let params =
        openjd_model::preprocess_job_parameters(&jt, &Default::default(), &[], &opts).unwrap();
    let ctx = jt
        .default_validation_context()
        .with_caller_limits(openjd_model::CallerLimits::default());
    match openjd_model::create_job(&jt, &[], &params, &ctx) {
        Err(openjd_model::ModelError::FormatStringError {
            input, start, end, ..
        }) => assert_eq!((input.as_deref(), start, end), (Some(raw), None, None)),
        other => panic!("{other:?}"),
    }
}
