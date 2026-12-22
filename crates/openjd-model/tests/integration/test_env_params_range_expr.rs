// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: RANGE_EXPR Environment parameters (Template Schemas §4.5).
//! A value meets its length constraints both as written and in canonical
//! form, is the canonical form wherever it is read, and two values are equal
//! when they denote the same integers (§3.2.2).

use crate::env_params_common::{
    create_err, create_ok, entered_own, job_err, job_ok, jt, rendered_values, HEAD,
};

/// The text after [`HEAD`] of a Job Template whose Job Environment `Cache`
/// has the RANGE_EXPR parameter `Frames`, supplied by Steps A, B and C.
const RANGES: &str = "jobEnvironments:\n- name: Cache\n  envParameterDefinitions: \
                      [{name: Frames, type: RANGE_EXPR, default: '1-10'}]\n  \
                      variables: {F: \"{{Env.Param.Frames}}\"}\n\
                      steps:\n\
                      - name: A\n  dependencies: [{environment: Cache, parameters: {Frames: '1-3'}}]\n  \
                      script: {actions: {onRun: {command: x}}}\n\
                      - name: B\n  dependencies: [{environment: Cache, parameters: {Frames: '1,3,5,7,9'}}]\n  \
                      script: {actions: {onRun: {command: x}}}\n\
                      - name: C\n  dependencies: [{environment: Cache, parameters: {Frames: \"{{ '1-10:2' }}\"}}]\n  \
                      script: {actions: {onRun: {command: x}}}\n\
                      - name: D\n  script: {actions: {onRun: {command: x}}}\n";

// ── §4.5: a RANGE_EXPR value's length and form ───────────────────────

#[test]
fn a_computed_range_expr_value_meets_its_length_constraints_as_written_and_canonically() {
    // §4.5 item 4 and §2.10: a format string's RANGE_EXPR value, or a single
    // expression's string result, is checked as written and in canonical
    // form; a single expression whose result is a range_expr has only its
    // canonical form. A result that does not parse, such as the empty
    // range_expr of a slice, is rejected.
    let jt = |r: &str, constraint: &str| {
        format!(
            "{HEAD}parameterDefinitions:\n- {{name: S, type: STRING, default: '1,3,5,7,9'}}\n\
             - {{name: P, type: RANGE_EXPR, default: '1,3,5,7,9'}}\n\
             - {{name: One, type: RANGE_EXPR, default: '5'}}\n- {{name: N, type: INT, default: 1}}\n\
             jobEnvironments:\n- name: E\n  envParameterDefinitions: [{{name: R, type: RANGE_EXPR, \
             {constraint}}}]\n  variables: {{V: x}}\n\
             steps:\n- name: A\n  dependencies: [{{environment: E, parameters: {{R: \"{r}\"}}}}]\n  \
             script: {{actions: {{onRun: {{command: x}}}}}}\n"
        )
    };
    let at = "steps[0] -> dependencies[0] -> parameters -> R:\n\t";
    // A literal is checked as written at template validation: `1,2,3` is 5
    // characters, although its canonical form `1-3` fits maxLength 3.
    job_err(
        &jt("1,2,3", "maxLength: 3"),
        &[&format!(
            "{at}Parameter 'R': value '1,2,3' length 5 exceeds maximum 3"
        )],
    );
    job_ok(&jt("1-3", "maxLength: 3"));
    // And in canonical form, as an Environment parameter's always is
    // (§4.5 item 4): `1-3:2` is 5 characters, but its canonical form `1,3`
    // is below minLength 4.
    job_err(
        &jt("1-3:2", "minLength: 4"),
        &[&format!(
            "{at}Parameter 'R': canonical form '1,3' length 3 is less than minimum 4"
        )],
    );
    // A string result, from a single expression or a format string, is
    // checked as written: `1,3,5,7,9` is 9 characters.
    for (r, written) in [
        ("{{ Param.S }}", "1,3,5,7,9"),
        ("{{ Param.S }} ", "1,3,5,7,9 "),
    ] {
        let len = written.len();
        create_err(
            &jt(r, "maxLength: 8"),
            &[],
            &[&format!(
                "{at}Parameter 'R': value '{written}' length {len} exceeds maximum 8"
            )],
        );
    }
    // A string result is checked in canonical form too: `1,3,5,7,9` fits
    // minLength 6 as written, but its canonical form `1-9:2` does not.
    create_err(
        &jt("{{ Param.S }}", "minLength: 6"),
        &[],
        &[&format!(
            "{at}Parameter 'R': canonical form '1-9:2' length 5 is less than minimum 6"
        )],
    );
    // A range_expr result has only its canonical form, `1-9:2`, 5
    // characters: within maxLength 8, below minLength 6.
    create_ok(&jt("{{ Param.P }}", "maxLength: 8"), &[]);
    create_err(
        &jt("{{ Param.P }}", "minLength: 6"),
        &[],
        &[&format!(
            "{at}Parameter 'R': canonical form '1-9:2' length 5 is less than minimum 6"
        )],
    );
    // A format string written `1,2,3` (5 characters) breaks maxLength 3,
    // although its canonical form `1-3` fits.
    create_err(
        &jt("{{ Param.N }},2,3", "maxLength: 3"),
        &[],
        &[&format!(
            "{at}Parameter 'R': value '1,2,3' length 5 exceeds maximum 3"
        )],
    );
    let created = create_ok(&jt("{{ Param.N }},2,3", "maxLength: 5"), &[]);
    assert_eq!(
        rendered_values(&created.steps[0]),
        ["JobTemplate/E: R=range_expr:1-3"]
    );
    create_err(
        &jt("{{ Param.One[1:] }}", "minLength: 1"),
        &[],
        &[&format!(
            "{at}could not be resolved as a value of type RANGE_EXPR: Value '' is not a valid \
             range expression: Empty expression"
        )],
    );
}

#[test]
fn a_range_expr_value_that_does_not_parse_is_rejected() {
    let bad = "is not a valid RANGE_EXPR value: Value '1-' is not a valid range expression: \
               Unexpected end of expression: '1-'";
    let at = format!("steps[1] -> dependencies[0] -> parameters -> Frames:\n\t{bad}");
    // Template validation rejects the literal (§4.5 item 2).
    let src = jt(RANGES).replace("'1,3,5,7,9'", "'1-'");
    job_err(&src, &[&at]);
    // A constant format string is checked in full at template validation,
    // in job creation's wording.
    job_err(
        &jt(RANGES).replace("'1,3,5,7,9'", "\"{{ '1-' }}\""),
        &[
            "steps[1] -> dependencies[0] -> parameters -> Frames:\n\tcould not be resolved as a \
             value of type RANGE_EXPR: Cannot convert '1-' to range_expr: Unexpected end of \
             expression: '1-'",
        ],
    );
    // One that depends on a value known only then is rejected then.
    create_err(
        &jt(RANGES).replace("'1,3,5,7,9'", "\"{{ Job.Name[0:0] + '1-' }}\""),
        &[],
        &[
            "steps[1] -> dependencies[0] -> parameters -> Frames:\n\tcould not be resolved as a \
           value of type RANGE_EXPR: Cannot convert '1-' to range_expr: Unexpected end of \
           expression: '1-'",
        ],
    );
}

// ── §3.2.2: a RANGE_EXPR value is its canonical form and compares by value ───

#[test]
fn a_range_expr_value_is_its_canonical_form_and_compared_by_value() {
    // §3.2.2: two RANGE_EXPR values are equal when they have the same
    // canonical form (§3.4.1.1.1), however they were written: a literal, a
    // format string's resolved string, or a single expression, with or
    // without white space.
    let src = jt(RANGES)
        .replace(
        "- name: D\n",
        "- name: E\n  dependencies: [{environment: Cache, parameters: {Frames: '9,7,5,3,1'}}]\n  \
         script: {actions: {onRun: {command: x}}}\n\
         - name: F\n  dependencies: [{environment: Cache, parameters: {Frames: ' 1,3,5,7,9 '}}]\n  \
         script: {actions: {onRun: {command: x}}}\n\
         - name: G\n  dependencies: [{environment: Cache, parameters: {Frames: \"{{ Param.R }}\"}}]\n  \
         script: {actions: {onRun: {command: x}}}\n\
         - name: H\n  dependencies: [{environment: Cache, parameters: {Frames: \"{{ 1 }},3,5,7,9\"}}]\n  \
         script: {actions: {onRun: {command: x}}}\n\
         - name: I\n  dependencies: [{environment: Cache, parameters: {Frames: \"{{ Param.N }},2,3,4\"}}]\n  \
         script: {actions: {onRun: {command: x}}}\n\
         - name: K\n  dependencies: [{environment: Cache, parameters: {Frames: \"{{ Param.S }}\"}}]\n  \
         script: {actions: {onRun: {command: x}}}\n\
         - name: L\n  dependencies: [{environment: Cache, parameters: {Frames: '1-4'}}]\n  \
         script: {actions: {onRun: {command: x}}}\n\
         - name: D\n",
    )
    .replace(
        "name: J\n",
        "name: J\nparameterDefinitions:\n- {name: R, type: RANGE_EXPR, default: '9,7,5,3,1'}\n\
         - {name: N, type: INT, default: 1}\n- {name: S, type: STRING, default: '1,2,3,4'}\n",
    );
    let created = create_ok(&src, &[]);
    let job = &created;
    let [a, b, c, e, f, g, h, i, k, l, d] =
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map(|n| &job.steps[n]);
    // A's three frames.
    assert_eq!(
        rendered_values(a),
        ["JobTemplate/Cache: Frames=range_expr:1-3"]
    );
    // B, C, E, F, G, and H all denote 1, 3, 5, 7, 9.
    for step in [b, c, e, f, g, h] {
        assert_eq!(
            rendered_values(step),
            ["JobTemplate/Cache: Frames=range_expr:1-9:2"],
            "{}",
            step.name
        );
        assert!(b.environment_parameters_equal(step), "{}", step.name);
    }
    // I, K, and L denote 1 to 4.
    for step in [i, k, l] {
        assert_eq!(
            rendered_values(step),
            ["JobTemplate/Cache: Frames=range_expr:1-4"],
            "{}",
            step.name
        );
        assert!(i.environment_parameters_equal(step), "{}", step.name);
    }
    assert!(!b.environment_parameters_equal(i));
    // D takes the default.
    assert_eq!(
        rendered_values(d),
        ["JobTemplate/Cache: Frames=range_expr:1-10"]
    );
    assert!(!b.environment_parameters_equal(d));
    assert!(b.enters_same_job_environments(c));
}

#[test]
fn a_range_expr_default_is_its_canonical_form() {
    // A `default`, literal or format string, is stored in canonical form too
    // (§3.2.2), so `1,2,3` equals `1-3` and `07` equals `7`. Other types
    // keep their transport form.
    let src = jt("parameterDefinitions: [{name: N, type: INT, default: 1}]\n\
              jobEnvironments:\n- name: E\n  envParameterDefinitions:\n  \
              - {name: R, type: RANGE_EXPR, default: '1,2,3'}\n  \
              - {name: S, type: RANGE_EXPR, default: \"{{ Param.N }},2,3,4\"}\n  \
              - {name: I, type: INT, default: 5}\n  \
              variables: {V: \"{{Env.Param.R}}\"}\n\
              steps:\n\
              - name: A\n  script: {actions: {onRun: {command: x}}}\n\
              - name: B\n  dependencies: [{environment: E, parameters: {R: '1-3', S: '1-4'}}]\n  \
              script: {actions: {onRun: {command: x}}}\n\
              - name: C\n  dependencies: [{environment: E, parameters: {R: '7'}}]\n  \
              script: {actions: {onRun: {command: x}}}\n\
              - name: D\n  dependencies: [{environment: E, parameters: {R: '07'}}]\n  \
              script: {actions: {onRun: {command: x}}}\n");
    let created = create_ok(&src, &[]);
    let [a, b, c, d] = [0, 1, 2, 3].map(|n| &created.steps[n]);
    for step in [a, b] {
        assert_eq!(
            rendered_values(step),
            ["JobTemplate/E: I=int:5, R=range_expr:1-3, S=range_expr:1-4"],
            "{}",
            step.name
        );
    }
    assert!(a.environment_parameters_equal(b));
    assert_eq!(
        rendered_values(d),
        ["JobTemplate/E: I=int:5, R=range_expr:7, S=range_expr:1-4"]
    );
    assert!(c.environment_parameters_equal(d));
}

#[test]
fn an_expression_valued_range_expr_is_its_canonical_form() {
    // A single expression whose result is a string converts to its target
    // type, range_expr, and the value every reader sees is that range_expr:
    // its canonical form, `13-19`, as for a literal that denotes the same
    // integers.
    let src = jt("parameterDefinitions: [{name: S, type: STRING, default: '19-18:-5,13-18'}]\n\
              jobEnvironments:\n- name: E\n  envParameterDefinitions: [{name: R, type: RANGE_EXPR}]\n  \
              variables: {V: x}\n\
              steps:\n\
              - name: X\n  dependencies: [{environment: E, parameters: {R: \"{{ Param.S }}\"}}]\n  \
              script: {actions: {onRun: {command: x}}}\n\
              - name: L\n  dependencies: [{environment: E, parameters: {R: '13-18,19'}}]\n  \
              script: {actions: {onRun: {command: x}}}\n");
    let created = create_ok(&src, &[]);
    let [x, l] = [0, 1].map(|n| &created.steps[n]);
    assert_eq!(rendered_values(x), ["JobTemplate/E: R=range_expr:13-19"]);
    assert!(x.environment_parameters_equal(l));
    for n in [0, 1] {
        assert_eq!(entered_own(&created, n), ["E"], "Step {n}");
    }
}

#[test]
fn range_expr_values_compare_by_value() {
    // `values_equal` compares RANGE_EXPR values by the integers they denote
    // (§3.2.2), as stored or as found in a deserialized Job.
    let created = create_ok(&jt(RANGES), &[]);
    let stored = created.steps[1].environment_parameters.as_ref().unwrap()[0].clone();
    let with_value = |value: &str| {
        let mut json = serde_json::to_value(&stored).unwrap();
        json["values"][0]["value"] = serde_json::Value::String(value.to_string());
        serde_json::from_value::<openjd_model::job::EnvironmentParameterValues>(json).unwrap()
    };
    for same in ["1-9:2", "1,3,5,7,9", "9,7,5,3,1", "1-10:2"] {
        assert!(stored.values_equal(&with_value(same)), "{same}");
    }
    for other in ["1-9", "1,3,5,7"] {
        assert!(!stored.values_equal(&with_value(other)), "{other}");
    }
    // A value that does not parse (not one `create_job` makes) compares by
    // its text.
    assert!(with_value("x").values_equal(&with_value("x")));
    assert!(!with_value("x").values_equal(&with_value("y")));
    assert!(!with_value("x").values_equal(&with_value("1-9:2")));
}
