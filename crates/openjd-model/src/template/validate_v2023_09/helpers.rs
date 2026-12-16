// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Shared validation helpers.

use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

use crate::error::{PathElement, ValidationErrors};

pub static AMOUNT_CAP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^([A-Za-z_][A-Za-z0-9_]*:)?amount\.[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)*$").unwrap()
});
pub static ATTR_CAP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^([A-Za-z_][A-Za-z0-9_]*:)?attr\.[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)*$",
    )
    .unwrap()
});
pub static ATTR_VALUE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_\-]*$").unwrap());

pub const RESERVED_SCOPES: &[&str] = &["worker", "job", "step", "task"];

/// Whether `name` passes the embedded file `name` check, which
/// `validate_embedded_files` reports on: a letter or `_`, then letters,
/// digits and `_`. It accepts any Unicode letter or digit, where the
/// `<Identifier>` the spec requires (Template Schemas §7.1, and
/// `Identifier` in `constrained_strings.rs`) allows only ASCII ones.
/// Format string validation binds `Task.File.<name>` and `Env.File.<name>`
/// for the names that pass before the others.
pub(crate) fn is_embedded_file_name(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Which kind of `hostRequirements` entry a capability name belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilityKind {
    Amount,
    Attribute,
}

impl CapabilityKind {
    /// The `hostRequirements` field the entry lives in.
    pub fn field(self) -> &'static str {
        match self {
            Self::Amount => "amounts",
            Self::Attribute => "attributes",
        }
    }

    /// The noun the duplicate-name message uses.
    pub fn noun(self) -> &'static str {
        match self {
            Self::Amount => "amount",
            Self::Attribute => "attribute",
        }
    }

    /// The §3.3.1.1 / §3.3.2.1 name pattern.
    pub fn pattern(self) -> &'static Regex {
        match self {
            Self::Amount => &AMOUNT_CAP_RE,
            Self::Attribute => &ATTR_CAP_RE,
        }
    }
}

/// Check the §3.3.1.1 / §3.3.2.1 constraints on a capability name whose
/// value is known: its length, its pattern, and its reserved scope.
///
/// A capability name is `@fmtstring`, and its constraints apply to the
/// resolved name. Template validation calls this for a literal name and for
/// a name that is fully static, and job creation calls it for the resolved
/// name, so a violation reads the same way whichever stage caught it.
/// `standard` holds the standard capability names for `kind`.
pub fn check_capability_name(
    name: &str,
    kind: CapabilityKind,
    standard: &[&str],
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    if name.chars().count() > 100 {
        errors.add(path, format!("name '{name}' exceeds 100 characters."));
    }
    if !kind.pattern().is_match(name) {
        errors.add(
            path,
            format!("name '{name}' does not match capability name pattern."),
        );
    }
    check_capability_reserved_scope(name, standard, path, errors);
}

/// Whether a host has exactly one value of attribute `name` (§3.3.2.1,
/// §3.3.3 item 2.1): `attr.worker.os.family` and `attr.worker.cpu.arch`,
/// compared ignoring case. Their `allOf` may hold at most one value.
pub fn is_single_valued_attribute(name: &str) -> bool {
    let name = name.to_lowercase();
    name == "attr.worker.os.family" || name == "attr.worker.cpu.arch"
}

/// Check the rule that `allOf` on the single-valued standard attributes
/// (`attr.worker.os.family`, `attr.worker.cpu.arch`) has at most one
/// element (§3.3.2.1), for an attribute whose name is known.
///
/// Counted on the elements that certainly contribute exactly one resolved
/// element: literals, and multi-segment format strings, which always
/// concatenate to a single string (Expression Language §1.3.2). Only a
/// whole-field single-expression element can null-skip or list-flatten, so
/// its contribution is unknowable here and job creation re-checks the
/// resolved count. Two or more certain elements violate the rule under
/// every possible resolution. `attr_path` is the attribute's path.
pub fn check_single_valued_all_of(
    capability_name: &str,
    all_of: Option<&[openjd_expr::FormatString]>,
    attr_path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    if !is_single_valued_attribute(capability_name) {
        return;
    }
    let Some(vals) = all_of else {
        return;
    };
    if single_value_element_count(vals) > 1 {
        errors.add(
            &crate::error::path_field(attr_path, "allOf"),
            "single-valued attribute cannot have more than 1 element.",
        );
    }
}

/// How many of an attribute's `anyOf` or `allOf` elements `vals` certainly
/// contribute exactly one resolved element ([`is_single_value_element`]).
/// [`check_single_valued_all_of`] counts with it.
pub fn single_value_element_count(vals: &[openjd_expr::FormatString]) -> usize {
    vals.iter().filter(|v| is_single_value_element(v)).count()
}

/// Whether an `anyOf`/`allOf` list element certainly contributes exactly
/// one resolved element: a literal, or a multi-segment format string,
/// which always concatenates to a single string (Expression Language
/// §1.3.2).
pub fn is_single_value_element(v: &openjd_expr::FormatString) -> bool {
    v.is_literal() || v.segment_count() > 1
}

/// How many values one list item of an attribute's `anyOf` or `allOf` that
/// is not a literal adds once resolved (§3.3.2), from its static resolution
/// `sr` under the list-item target
/// ([`string_list_item_target`](crate::types::string_list_item_target)): a
/// `null` none, a list its length, and any other value one; a value not
/// known one when its type after the target's coercion is `string`, which a
/// multi-segment item's always is. `None` when the count is not known: a
/// value not known that may be `null` or a list (one with a member not
/// known included). Template validation's pass 8 and job creation's check
/// with values unresolved both count with it.
pub(crate) fn list_item_value_count(sr: &openjd_expr::StaticResolution) -> Option<usize> {
    match &sr.resolved_value {
        Some(openjd_expr::ExprValue::Null) => Some(0),
        Some(v) => Some(v.list_len().unwrap_or(1)),
        None if sr.resolved_type == openjd_expr::ExprType::STRING => Some(1),
        None => None,
    }
}

/// Check if a capability name uses a reserved scope without being a standard capability.
pub fn check_capability_reserved_scope(
    name: &str,
    standard: &[&str],
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let lower = name.to_lowercase();
    let capability = if lower.contains(':') {
        lower.split(':').nth(1).unwrap_or(&lower)
    } else {
        &lower
    };
    if standard.contains(&capability) {
        return;
    }
    let parts: Vec<&str> = capability.split('.').collect();
    if parts.len() >= 2 {
        let scope = parts[1];
        if RESERVED_SCOPES.contains(&scope) {
            errors.add(path, format!("capability '{name}' uses reserved scope '{scope}'. Only spec-defined capabilities may use this scope."));
        }
    }
}

/// Validate an environment variable name.
pub fn validate_env_var_name(name: &str, path: &[PathElement], errors: &mut ValidationErrors) {
    if name.is_empty() {
        errors.add(path, "variable name must not be empty.");
        return;
    }
    if name.chars().count() > 256 {
        errors.add(
            path,
            format!("variable name '{name}' exceeds 256 characters."),
        );
    }
    let first = name.chars().next().unwrap();
    if first.is_ascii_digit() {
        errors.add(
            path,
            format!("variable name '{name}' cannot start with a digit."),
        );
    }
    for ch in name.chars() {
        if !ch.is_ascii_alphanumeric() && ch != '_' {
            errors.add(
                path,
                format!("variable name '{name}' contains invalid character '{ch}'."),
            );
            return;
        }
    }
}

/// Where an Environment sits, which decides whether it may declare
/// parameters and `hostRequirements` (ENV_PARAMS, Template Schemas §4,
/// after item 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnvPlacement {
    /// A `jobEnvironments` entry or an Environment Template's
    /// `environment`.
    Declaring,
    /// A `stepEnvironments` entry.
    Step,
}

/// §4.1 `<EnvironmentName>` at `path`: 1 to `limits.max_env_name_len`
/// characters, no Cc characters. Checks an `<Environment>`'s own `name` and
/// the name an `environment:` dependency entry (ENV_PARAMS) gives.
pub(crate) fn validate_environment_name(
    name: &str,
    path: &[PathElement],
    limits: &super::EffectiveLimits,
    errors: &mut ValidationErrors,
) {
    if name.is_empty() {
        errors.add(path, "must not be empty.");
    }
    if name.chars().count() > limits.max_env_name_len {
        errors.add(
            path,
            format!("exceeds {} characters.", limits.max_env_name_len),
        );
    }
    if name.chars().any(char::is_control) {
        errors.add(path, "contains control characters.");
    }
}

/// The §7.1 `<Identifier>` length limit on a parameter definition's
/// `name`, reported at the definition's path `p_path`: at most
/// `limits.max_identifier_len` characters. Checks a Job Template's and an
/// Environment Template's `parameterDefinitions` and an Environment's
/// `envParameterDefinitions` (ENV_PARAMS).
pub(crate) fn validate_parameter_name_length(
    name: &str,
    p_path: &[PathElement],
    limits: &super::EffectiveLimits,
    errors: &mut ValidationErrors,
) {
    if name.chars().count() > limits.max_identifier_len {
        errors.add(
            p_path,
            format!("name exceeds {} characters.", limits.max_identifier_len),
        );
    }
}

/// §7.1 `<Identifier>` at `path`, of at most `limits.max_identifier_len`
/// characters, for a field whose value `value` is checked by hand rather
/// than decoded as an `Identifier` (whose length limit is fixed). `what`
/// names the field in the message: "'1x' is not a valid exclusiveGroup: it
/// must match [A-Za-z_][A-Za-z0-9_]* and be at most 64 characters (Template
/// Schemas §7.1).". Returns `false` when it reported an error. Checks an
/// Environment's `exclusiveGroup` and the keys of an `environment:` entry's
/// `parameters` (ENV_PARAMS).
pub(crate) fn validate_identifier(
    value: &str,
    what: &str,
    path: &[PathElement],
    limits: &super::EffectiveLimits,
    errors: &mut ValidationErrors,
) -> bool {
    if crate::template::is_identifier(value) && value.chars().count() <= limits.max_identifier_len {
        return true;
    }
    errors.add(
        path,
        format!(
            "'{value}' is not a valid {what}: it must match [A-Za-z_][A-Za-z0-9_]* and be at \
             most {} characters (Template Schemas §7.1).",
            limits.max_identifier_len
        ),
    );
    false
}

/// A list of parameter definitions at `path`: at least one element, at most
/// `max`, and unique names, then `check` on each definition at its own path.
/// A duplicate name is reported at the definition's path, before `check`
/// runs on it. Checks a Job Template's and an Environment Template's
/// `parameterDefinitions` and an Environment's `envParameterDefinitions`
/// (ENV_PARAMS).
pub(crate) fn validate_parameter_definitions<D>(
    defs: &[D],
    path: &[PathElement],
    max: usize,
    name: impl Fn(&D) -> &str,
    mut check: impl FnMut(&D, &[PathElement], &mut ValidationErrors),
    errors: &mut ValidationErrors,
) {
    if defs.is_empty() {
        errors.add(path, "if provided, must contain at least one element.");
    }
    if defs.len() > max {
        errors.add(path, format!("must not contain more than {max} elements."));
    }
    let mut names = std::collections::HashSet::new();
    for (i, def) in defs.iter().enumerate() {
        let def_path = crate::error::path_index(path, i);
        let def_name = name(def);
        if !names.insert(def_name) {
            // For a `jobEnvironments` entry's `envParameterDefinitions`, job creation
            // reports a duplicate in an edited template with the same message
            // (`DeclaringEnvironment::check_definitions`).
            errors.add(&def_path, format!("duplicate parameter name: '{def_name}'"));
        }
        check(def, &def_path, errors);
    }
}

/// Most names a message's name list shows.
const MAX_LISTED_NAMES: usize = 50;

/// Most bytes a message's name list takes; the first name is listed even
/// when it alone is longer.
const MAX_LISTED_BYTES: usize = 512;

/// A comma-separated list of `names` for a message: at most
/// [`MAX_LISTED_NAMES`] names and [`MAX_LISTED_BYTES`] bytes of UTF-8 (the
/// first name is always listed), then "and N more" for the rest of `total`,
/// so many or long names cannot make a message arbitrarily long. Consumes
/// `names` only as far as it lists.
pub(crate) fn capped_name_list<'n>(names: impl Iterator<Item = &'n str>, total: usize) -> String {
    let mut text = String::new();
    let mut shown = 0usize;
    for name in names {
        if shown == MAX_LISTED_NAMES
            || (shown > 0 && text.len() + 2 + name.len() > MAX_LISTED_BYTES)
        {
            break;
        }
        if shown > 0 {
            text.push_str(", ");
        }
        text.push_str(name);
        shown += 1;
    }
    if total > shown {
        text.push_str(&format!(", and {} more", total - shown));
    }
    text
}

/// Values computed once per distinct key, with the members that share each,
/// in the order they were added. The `WRAP_ACTIONS` single-layer rule
/// groups Steps by their layer list with it. Job creation groups with it
/// too: Steps by their values for an Environment, to evaluate its own
/// `enableIf` and resolve its `hostRequirements` once per distinct set of
/// values and report once naming the Steps (`ENV_PARAMS`, §3.2.2), keyed
/// by [`job::equality_key`](crate::job::equality_key)s, and a Step's
/// requirements by capability in `create_job::host_requirements`.
pub(crate) struct ByValues<T, M> {
    by_key: HashMap<String, usize>,
    groups: Vec<(T, Vec<M>)>,
}

impl<T, M> Default for ByValues<T, M> {
    fn default() -> Self {
        Self {
            by_key: HashMap::new(),
            groups: Vec::new(),
        }
    }
}

impl<T, M> ByValues<T, M> {
    /// Add `member` to the group of `key`, computing its value with `value`
    /// when the key is new; the group's value.
    pub(crate) fn add(&mut self, key: String, member: M, value: impl FnOnce() -> T) -> &T {
        let index = *self.by_key.entry(key).or_insert_with(|| {
            self.groups.push((value(), Vec::new()));
            self.groups.len() - 1
        });
        let (value, members) = &mut self.groups[index];
        members.push(member);
        value
    }

    /// Each group's value and members, in the order the keys were first
    /// added.
    pub(crate) fn groups(&self) -> &[(T, Vec<M>)] {
        &self.groups
    }
}

/// `Step 'A'`, or `Steps 'A' and 'B'`, for the Step names `names` (one or
/// more), quoted and listed as [`name_list`] lists them.
pub(crate) fn steps_phrase<S: AsRef<str>>(names: &[S]) -> String {
    let noun = if names.len() == 1 { "Step" } else { "Steps" };
    let quoted: Vec<String> = names.iter().map(|s| format!("'{}'", s.as_ref())).collect();
    format!(
        "{noun} {}",
        name_list(&quoted.iter().map(String::as_str).collect::<Vec<_>>())
    )
}

/// `labels` for a message: `a and b` for two, else a capped
/// comma-separated list.
pub(crate) fn name_list(labels: &[&str]) -> String {
    match labels {
        [a, b] => format!("{a} and {b}"),
        _ => capped_name_list(labels.iter().copied(), labels.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::{capped_name_list, steps_phrase, ByValues};

    fn names(n: usize, len: usize) -> Vec<String> {
        (0..n).map(|i| format!("{i:0>len$}")).collect()
    }

    #[test]
    fn capped_name_list_stops_at_512_bytes_or_50_names() {
        // 255 + ", " + 255 = 512 bytes: both fit.
        let a = "a".repeat(255);
        let b = "b".repeat(255);
        assert_eq!(
            capped_name_list([a.as_str(), b.as_str()].into_iter(), 2),
            format!("{a}, {b}")
        );
        // One more byte does not fit.
        let b = "b".repeat(256);
        assert_eq!(
            capped_name_list([a.as_str(), b.as_str()].into_iter(), 2),
            format!("{a}, and 1 more")
        );
        // The first name is listed however long it is.
        let long = "x".repeat(600);
        assert_eq!(
            capped_name_list([long.as_str()].into_iter(), 3),
            format!("{long}, and 2 more")
        );
        // At most 50 names.
        let short = names(51, 2);
        let list = capped_name_list(short.iter().map(String::as_str), 51);
        assert_eq!(list, format!("{}, and 1 more", short[..50].join(", ")));
        assert_eq!(
            capped_name_list(short[..50].iter().map(String::as_str), 50),
            short[..50].join(", ")
        );
    }

    /// Each value is computed once per key, and each group lists its
    /// members in the order they were added, the groups in first-key order.
    #[test]
    fn by_values_computes_once_per_key_and_keeps_order() {
        let mut computed = 0;
        let mut by: ByValues<usize, &str> = ByValues::default();
        for (key, member) in [("x", "A"), ("y", "B"), ("x", "C"), ("y", "D"), ("z", "E")] {
            let value = *by.add(key.to_string(), member, || {
                computed += 1;
                computed
            });
            assert_eq!(value, (key.as_bytes()[0] - b'w') as usize);
        }
        assert_eq!(computed, 3);
        assert_eq!(
            by.groups(),
            [(1, vec!["A", "C"]), (2, vec!["B", "D"]), (3, vec!["E"])]
        );
    }

    #[test]
    fn steps_phrase_names_one_two_or_many_steps() {
        assert_eq!(steps_phrase(&["A"]), "Step 'A'");
        assert_eq!(steps_phrase(&["A", "B"]), "Steps 'A' and 'B'");
        assert_eq!(steps_phrase(&["A", "B", "C"]), "Steps 'A', 'B', 'C'");
    }
}
