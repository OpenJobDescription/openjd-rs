// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

use openjd_expr::types::ExprType;
use openjd_expr::value::ExprValue;
use openjd_expr::FormatString;

use crate::error::{PathElement, ValidationErrors};
use crate::types::fixed_type;

use super::helpers;

/// Soft cap, in characters, on the resolved length of a numeric
/// (`<posintstring>` / `<intstring>` / float-string) format-string field,
/// not counting white space.
///
/// White space around a numeric string is ignored (Template Schemas §7.5),
/// so it is not counted: see [`min_numeric_len`]. A format string padded
/// with white space therefore passes exactly when the same padded literal
/// does. There is no exact maximum on the rest either, because leading
/// zeros are permitted. Any value longer than this is unreasonable for a
/// numeric field, though (an i64 needs at most 20 characters), so a lower
/// bound past it is reported at template validation time rather than
/// failing later at job creation or on the worker.
const MAX_RESOLVED_NUMERIC_LEN: usize = 100;

/// Lower bound, in characters, on the length of what `fs` resolves to,
/// not counting white space (Template Schemas §7.5), for the cap
/// [`MAX_RESOLVED_NUMERIC_LEN`].
///
/// When the resolved value is known this is exact: the resolved text with
/// the white space around it removed. Otherwise (a segment is unresolved,
/// or the concatenation passed `MAX_STATIC_RESOLVED_VALUE_LEN` so no value
/// was kept) it is
/// `min_resolved_string_len` less the white space in the literal segments,
/// which always appears in the resolution. White space that a concrete
/// expression segment evaluates to (`{{ ' ' * 200 }}` before an
/// unresolved segment, or in a value too long to keep) still counts, since the static resolution only
/// reports the total length. White space is the Unicode `White_Space`
/// property, what `str::trim` removes, as in job creation's parse.
fn min_numeric_len(sr: &openjd_expr::StaticResolution, fs: &FormatString) -> usize {
    match &sr.resolved_value {
        Some(ExprValue::Null) => 0,
        Some(v) => v.to_display_string().trim().chars().count(),
        None => {
            let literal_ws: usize = fs
                .literal_segments()
                .map(|text| text.chars().filter(|c| c.is_whitespace()).count())
                .sum();
            sr.min_resolved_string_len.saturating_sub(literal_ws)
        }
    }
}

/// Longest valid resolved cancelation `mode` value.
const MODE_MAX_LEN: usize = "NOTIFY_THEN_TERMINATE".len();

/// §5 action `timeout` (`<posintstring>` with FEATURE_BUNDLE_1): the
/// resolved value must be a positive integer; whole-field `null` is unset.
pub(super) const TIMEOUT_CONSTRAINT: ResolvedConstraint<'static> = ResolvedConstraint::Int {
    min: 1,
    min_msg: "timeout must be > 0.",
    max: None,
    parse_msg: "timeout must be a positive integer.",
    nullable: true,
};

/// §5.3.2 `notifyPeriodInSeconds`: positive integer with a spec-mandated
/// maximum of 600; whole-field `null` is unset.
pub(super) const NOTIFY_PERIOD_CONSTRAINT: ResolvedConstraint<'static> = ResolvedConstraint::Int {
    min: 1,
    min_msg: "notifyPeriodInSeconds must be > 0.",
    max: Some((600, "notifyPeriodInSeconds must not exceed 600.")),
    parse_msg: "notifyPeriodInSeconds must be a positive integer.",
    nullable: true,
};

/// A spec-mandated constraint on the value a format string resolves to
/// — a constraint the spec applies to the value the format string
/// resolves to, "after the format string has been resolved" in the
/// spec's wording. Enforcing it here makes template validation the
/// earliest of the spec's three processing stages (Template Schemas
/// §7.4: template validation, job creation, task execution on the
/// worker host) to catch a violation that is already knowable.
///
/// Applied to the [`openjd_expr::StaticResolution`] that
/// `validate_expressions` returns, in two stages:
///
/// 1. **Lower bound** — if `min_resolved_string_len` already exceeds the
///    field's limit, no run-time resolution can conform, so validation
///    fails without knowing the unresolved parts. Numeric fields use the
///    soft [`MAX_RESOLVED_NUMERIC_LEN`] on the length without white space
///    ([`min_numeric_len`]; no exact maximum exists — leading zeros); the
///    cancelation mode uses the longest valid enum literal.
/// 2. **Full value check** — when `resolved_value` is present the field is
///    fully static, and the same check job creation or the worker would
///    run on the resolved value runs here.
///
/// Target types match resolution: every constrained field resolves its
/// single whole-field expressions with the schema-derived target type
/// from Expression Language §1.3.2 ([`Self::target_type`]), and job
/// creation and the session runtime resolve with the same targets.
/// Multi-segment strings concatenate
/// to a string regardless, and the stage-2 checks mirror the downstream
/// `display → trim → parse` handling for that case exactly.
///
/// Literal (non-interpolated) fields are excluded for the spec-mandated
/// constraints: the raw-text passes (structure/limits) already check
/// those, and for literals raw text and resolved value coincide. The
/// opt-in caps ([`Self::ResolvedString`] / [`Self::ArgListItem`]) have no
/// raw-text pass, so `validate_fs_with` checks a literal field's exact
/// raw length against them instead.
pub(super) enum ResolvedConstraint<'a> {
    /// A string field with a maximum resolved length in characters.
    /// `forbid_control_chars` and `forbid_empty` add the §1.1.1 checks
    /// for the job name when the value is fully static (environment
    /// variable values set neither: §4.4.2's minimum length is 0 and any
    /// character is allowed).
    Text {
        max_len: usize,
        forbid_control_chars: bool,
        forbid_empty: bool,
    },
    /// A list-item string field (STRING and PATH task-parameter range
    /// elements, Template Schemas §3.4.2; INT, CHUNK[INT] and FLOAT
    /// elements of a template with EXPR use [`Self::NumericListItem`]). Per Expression Language §1.3.2 a
    /// whole-field expression targets `string? | list[string]`: `null`
    /// skips the element, a list flattens inline, and `max_len` applies
    /// to each resulting element. `forbid_empty` applies §3.4.2's
    /// minimum length of 1 — set for PATH elements only, matching the
    /// reference implementation, which accepts empty STRING elements
    /// (see `resolve_string_range` in create_job/ranges.rs).
    TextListItem { max_len: usize, forbid_empty: bool },
    /// A format string element of an INT, CHUNK[INT] or FLOAT range list
    /// (Template Schemas §3.4.1.1, §3.4.1.2) with the EXPR extension, with
    /// the list-item `target` from
    /// [`TaskParameterType::range_list_item_target`]: `null` skips the
    /// element and a list flattens. Static typing against the target is
    /// the whole check here. A value that only fails once known, such as a
    /// string that does not parse as a number, fails at job creation.
    /// Without EXPR these elements resolve to strings and have no
    /// constraint.
    ///
    /// [`TaskParameterType::range_list_item_target`]: crate::types::TaskParameterType::range_list_item_target
    NumericListItem { target: ExprType },
    /// A `hostRequirements` attribute value (§3.3.2.2): 100-char
    /// identifier-like values, or membership in the allowed set for a
    /// standard capability. Also a list item, with the same
    /// `string? | list[string]` skip/flatten semantics as
    /// [`Self::TextListItem`]; the §3.3.2.2 checks apply to each
    /// resulting element.
    AttributeValue {
        capability_name: &'a str,
        standard: &'static [(&'static str, &'static [&'static str])],
    },
    /// A `hostRequirements` attribute's `anyOf` or `allOf` written as one
    /// expression (`ENV_PARAMS`, §3.3.2), resolved with the target type
    /// `list[string]?`. When the value is fully static, `null` omits the
    /// field and a list is checked as the list form is after resolution:
    /// 1 to 50 elements, each an `<AttributeCapabilityValue>` for
    /// `capability_name` (`""` when the name is not known), and at most
    /// one for `allOf` of a single-valued attribute when `single_valued`.
    AttributeValueList {
        capability_name: &'a str,
        standard: &'static [(&'static str, &'static [&'static str])],
        single_valued: bool,
    },
    /// A `hostRequirements` amount or attribute `name` (§3.3.1.1 /
    /// §3.3.2.1): at most 100 characters, and when fully static, the
    /// capability name pattern for `kind` and the reserved scopes, checked
    /// by [`helpers::check_capability_name`] exactly as for a literal name
    /// and the resolved name at job creation. `standard` holds the
    /// standard capability names for `kind`.
    CapabilityName {
        kind: helpers::CapabilityKind,
        standard: &'a [&'a str],
    },
    /// An integer field (`<posintstring>` / `<intstring>`), resolved
    /// with target `int` — or `int?` when `nullable`, where a
    /// whole-field `null` resolution means the field is unset (schema
    /// defaults apply) — so a static `{{ 120.0 }}` coerces to the int it
    /// denotes. The messages match the raw-text checks for the literal
    /// forms of the same fields.
    Int {
        min: i64,
        min_msg: &'static str,
        max: Option<(i64, &'static str)>,
        parse_msg: &'static str,
        nullable: bool,
    },
    /// An amount capability bound (`min`/`max`): non-negative or
    /// strictly-positive finite float.
    Float { positive: bool, msg: &'static str },
    /// The cancelation `mode` enum (FEATURE_BUNDLE_1 deferred form):
    /// resolves to `TERMINATE`, `NOTIFY_THEN_TERMINATE`, or `null`.
    CancelationMode,
    /// A field consumed as one whole string with an opt-in caller cap:
    /// an action `command` (§5.1, `CallerLimits::max_resolved_arg_len`)
    /// or an embedded-file `data` value (§6.1.2,
    /// `CallerLimits::max_resolved_data_len`). The spec sets no maximum
    /// of its own. Resolution is `resolve_string_with` with **no**
    /// target type — every value renders inline into a single string —
    /// so the length bound applies unconditionally and there are no
    /// skip/flatten semantics.
    ResolvedString { max_len: usize },
    /// An action `args` element (§5.2) under the opt-in
    /// `CallerLimits::max_resolved_arg_len` cap. The session runtime
    /// (`resolve_action_args`) resolves each element with `resolve_with`
    /// and **no** target type: `null` skips the element, a list flattens
    /// into one argv entry per element, and anything else becomes one
    /// argv entry via its display form — so the cap applies to each
    /// resulting entry, with the same certainly-a-string gating as
    /// [`Self::TextListItem`].
    ArgListItem { max_len: usize },
}

impl ResolvedConstraint<'_> {
    /// The target type the field's resolution uses, per Expression
    /// Language §1.3.2 (single whole-field expressions only —
    /// multi-segment strings concatenate regardless, exactly as in
    /// resolution): `string` for the required scalar string fields,
    /// `string? | list[string]` for list items (range elements,
    /// attribute values — `null` skips, a list flattens), `float?`
    /// for the optional amount bounds, `int?` for `timeout` and
    /// `notifyPeriodInSeconds` (§5/§5.3.2 — `null` means "not
    /// provided"), plain `int` for the required `defaultTaskCount`, and
    /// `string?` for the deferred cancelation `mode`. Job creation and
    /// the session runtime resolve with the same targets — a field's
    /// validation-time target must always equal its resolution-time
    /// target. `None` for the fields whose resolution passes no target
    /// type at all (action `command`/`args`, embedded-file `data` —
    /// see `resolve_action_args` and embedded-file materialization in
    /// `openjd-sessions`).
    pub(super) fn target_type(&self) -> Option<ExprType> {
        match self {
            Self::Text { .. } | Self::CapabilityName { .. } => Some(ExprType::STRING),
            Self::TextListItem { .. } | Self::AttributeValue { .. } => {
                Some(crate::types::string_list_item_target())
            }
            Self::NumericListItem { target } => Some(target.clone()),
            Self::AttributeValueList { .. } => Some(fixed_type(ExprType::union(vec![
                fixed_type(ExprType::list(ExprType::STRING)),
                ExprType::NULLTYPE,
            ]))),
            Self::Float { .. } => Some(fixed_type(ExprType::union(vec![
                ExprType::FLOAT,
                ExprType::NULLTYPE,
            ]))),
            Self::Int { nullable, .. } => {
                if *nullable {
                    Some(fixed_type(ExprType::union(vec![
                        ExprType::INT,
                        ExprType::NULLTYPE,
                    ])))
                } else {
                    Some(ExprType::INT)
                }
            }
            Self::CancelationMode => Some(fixed_type(ExprType::union(vec![
                ExprType::STRING,
                ExprType::NULLTYPE,
            ]))),
            Self::ResolvedString { .. } | Self::ArgListItem { .. } => None,
        }
    }
}

impl ResolvedConstraint<'_> {
    /// Apply this constraint to what static evaluation determined, `sr`, of
    /// the format string `fs` at `path`. One method per variant.
    pub(super) fn check(
        &self,
        sr: &openjd_expr::StaticResolution,
        fs: &FormatString,
        path: &[PathElement],
        errors: &mut ValidationErrors,
    ) {
        match self {
            Self::Text {
                max_len,
                forbid_control_chars,
                forbid_empty,
            } => check_text(
                sr,
                *max_len,
                *forbid_control_chars,
                *forbid_empty,
                path,
                errors,
            ),
            Self::TextListItem {
                max_len,
                forbid_empty,
            } => check_list_item_len(sr, *max_len, *forbid_empty, path, errors),
            // Static typing already ran with the target. See the variant doc.
            Self::NumericListItem { .. } => {}
            // `resolve_string_with` renders every value inline into one
            // string, so the display-form bound is a true lower bound on the
            // final string whatever the segment types. Exact when fully
            // static.
            Self::ResolvedString { max_len } => {
                check_min_len(sr, *max_len, path, errors);
            }
            // An argv entry has no minimum length.
            Self::ArgListItem { max_len } => check_list_item_len(sr, *max_len, false, path, errors),
            Self::AttributeValue {
                capability_name,
                standard,
            } => check_attribute_value(sr, capability_name, standard, path, errors),
            Self::AttributeValueList {
                capability_name,
                standard,
                single_valued,
            } => check_attribute_value_list(
                sr,
                capability_name,
                standard,
                *single_valued,
                path,
                errors,
            ),
            Self::CapabilityName { kind, standard } => {
                check_capability_name(sr, *kind, standard, path, errors)
            }
            Self::Int {
                min,
                min_msg,
                max,
                parse_msg,
                nullable,
            } => check_int(
                sr, fs, *min, min_msg, *max, parse_msg, *nullable, path, errors,
            ),
            Self::Float { positive, msg } => check_float(sr, fs, *positive, msg, path, errors),
            Self::CancelationMode => check_cancelation_mode(sr, path, errors),
        }
    }
}

/// The fully static resolved text, exactly as job creation's
/// `resolve_string_with` would produce it: the display form, with a
/// whole-field `null` interpolating as unset (`None` here).
pub(super) fn static_text(sr: &openjd_expr::StaticResolution) -> Option<String> {
    match &sr.resolved_value {
        None | Some(ExprValue::Null) => None,
        Some(v) => Some(v.to_display_string()),
    }
}

/// Report a resolution whose lower bound on its length exceeds `max_len`.
/// Returns whether it did.
fn check_min_len(
    sr: &openjd_expr::StaticResolution,
    max_len: usize,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) -> bool {
    let exceeds = sr.min_resolved_string_len > max_len;
    if exceeds {
        errors.add(
            path,
            format!(
                "resolves to at least {} characters, exceeding the maximum of {max_len}.",
                sr.min_resolved_string_len
            ),
        );
    }
    exceeds
}

/// [`ResolvedConstraint::Text`]. The bound is exact when the value is fully
/// static, so one check covers both the bound-only and static cases.
fn check_text(
    sr: &openjd_expr::StaticResolution,
    max_len: usize,
    forbid_control_chars: bool,
    forbid_empty: bool,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    check_min_len(sr, max_len, path, errors);
    if let Some(s) = static_text(sr) {
        // §1.1.1 minimum length 1: a fully static empty resolution can
        // never conform. (A partially unresolved string may still resolve
        // empty; job creation re-checks the resolved value.)
        if forbid_empty && s.is_empty() {
            errors.add(path, "must not resolve to an empty string.");
        }
        if forbid_control_chars && s.chars().any(char::is_control) {
            errors.add(path, "contains control characters.");
        }
    }
}

/// [`ResolvedConstraint::TextListItem`] and
/// [`ResolvedConstraint::ArgListItem`]: a list item that `null` skips and a
/// list flattens (Expression Language §1.3.2), at most `max_len` characters
/// per resulting element and, with `forbid_empty`, at least 1 (§3.4.2).
fn check_list_item_len(
    sr: &openjd_expr::StaticResolution,
    max_len: usize,
    forbid_empty: bool,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    // The length bound is only sound when the resolution is certainly a
    // string: a list-valued resolution distributes its characters across
    // elements, so the display-form length says nothing about any single
    // element. Multi-segment strings are always strings, and a fully static
    // string is exact, so return rather than report the same violation
    // again per element.
    if sr.resolved_type == ExprType::STRING && check_min_len(sr, max_len, path, errors) {
        return;
    }
    // A fully static list flattens into one element per member: the limits
    // apply to each. A static `null` skips the element, which is valid here;
    // job creation re-checks that a range is non-empty after the skips.
    let Some(v) = &sr.resolved_value else { return };
    let elements = v.list_elements().unwrap_or_else(|| vec![v.clone()]);
    for (i, elem) in elements.iter().enumerate() {
        if matches!(elem, ExprValue::Null) {
            continue;
        }
        let n = elem.to_display_string().chars().count();
        let element_label = if v.is_list() {
            format!("list element {i} ")
        } else {
            String::new()
        };
        if n > max_len {
            errors.add(
                path,
                format!("{element_label}resolves to {n} characters, exceeding the maximum of {max_len}."),
            );
        } else if n == 0 && forbid_empty {
            errors.add(
                path,
                format!("{element_label}must not resolve to an empty string."),
            );
        }
    }
}

/// [`ResolvedConstraint::AttributeValue`].
fn check_attribute_value(
    sr: &openjd_expr::StaticResolution,
    capability_name: &str,
    standard: &[(&str, &[&str])],
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let lower = capability_name.to_lowercase();
    let allowed = standard
        .iter()
        .find(|(n, _)| *n == lower)
        .map(|(_, vals)| *vals);
    // Length bounds gated on a certainly-string resolution, as for a list
    // item: a list-valued resolution is checked per element below.
    if sr.resolved_type == ExprType::STRING {
        match allowed {
            // Standard capability: values come from a fixed set, so no
            // resolution longer than the longest member can conform.
            Some(vals) => {
                let longest = vals.iter().map(|v| v.chars().count()).max().unwrap_or(0);
                if sr.min_resolved_string_len > longest {
                    errors.add(
                        path,
                        format!(
                            "resolves to at least {} characters; no valid value for {} is longer than {} characters.",
                            sr.min_resolved_string_len, lower, longest
                        ),
                    );
                    return;
                }
            }
            // Identifier-like capability: §3.3.2.2 max of 100.
            None => {
                if check_min_len(sr, 100, path, errors) {
                    return;
                }
            }
        }
    }
    // Fully static: the §3.3.2.2 check runs on the value, or on each
    // element when the item flattens (Expression Language §1.3.2). A static
    // `null` skips the element; job creation re-checks non-emptiness after
    // skips.
    let Some(v) = sr
        .resolved_value
        .as_ref()
        .filter(|v| !matches!(v, ExprValue::Null))
    else {
        return;
    };
    for elem in v.list_elements().unwrap_or_else(|| vec![v.clone()]) {
        if let Err(message) = crate::capabilities::validate_attribute_capability_value(
            capability_name,
            &elem.to_display_string(),
            standard,
        ) {
            errors.add(path, message);
        }
    }
}

/// [`ResolvedConstraint::AttributeValueList`]. Only a fully static list can
/// be checked; `null` omits the field (§3.3.2), and an unknown value is
/// checked at job creation. A list of more than 50 elements gets the one
/// count error. Job creation's checks with values unresolved
/// reword the two count messages here into a full resolution's
/// (`create_job::host_requirements::count_wording`, which parses them), so
/// a change to their text must change it there too.
fn check_attribute_value_list(
    sr: &openjd_expr::StaticResolution,
    capability_name: &str,
    standard: &[(&str, &[&str])],
    single_valued: bool,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let Some(elements) = sr
        .resolved_value
        .as_ref()
        .and_then(ExprValue::list_elements)
    else {
        return;
    };
    if elements.is_empty() {
        errors.add(
            path,
            "resolves to an empty list. An empty list is not allowed; an expression \
             that resolves to null omits the field instead (Template Schemas §3.3.2).",
        );
        return;
    }
    if elements.len() > 50 {
        // As a full resolution does at job creation, the elements of a list
        // past the maximum are not checked, so the errors stay bounded
        // however long the list is.
        errors.add(
            path,
            format!(
                "resolves to a list of {} elements, exceeding the maximum of 50.",
                elements.len()
            ),
        );
        return;
    }
    if single_valued && elements.len() > 1 {
        errors.add(
            path,
            "single-valued attribute cannot have more than 1 element after resolution.",
        );
    }
    for (i, elem) in elements.iter().enumerate() {
        if let Err(message) = crate::capabilities::validate_attribute_capability_value(
            capability_name,
            &elem.to_display_string(),
            standard,
        ) {
            errors.add(path, format!("list element {i}: {message}"));
        }
    }
}

/// [`ResolvedConstraint::CapabilityName`].
fn check_capability_name(
    sr: &openjd_expr::StaticResolution,
    kind: helpers::CapabilityKind,
    standard: &[&str],
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    // Fully static: run the check job creation runs on the resolved name. It
    // includes the length, so the bound below would only report the same
    // violation twice.
    if let Some(name) = static_text(sr) {
        helpers::check_capability_name(&name, kind, standard, path, errors);
        return;
    }
    // The target type is `string`, so the resolution is certainly a string
    // and the bound applies. The pattern and reserved-scope checks need the
    // whole name, so job creation applies them.
    check_min_len(sr, 100, path, errors);
}

/// [`ResolvedConstraint::Int`].
#[allow(clippy::too_many_arguments)]
fn check_int(
    sr: &openjd_expr::StaticResolution,
    fs: &FormatString,
    min: i64,
    min_msg: &str,
    max: Option<(i64, &str)>,
    parse_msg: &str,
    nullable: bool,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    // Stage 1: soft character bound, not counting white space (§7.5). No
    // exact maximum exists (leading zeros), but a resolution this long
    // cannot be a reasonable integer.
    let len = min_numeric_len(sr, fs);
    if len > MAX_RESOLVED_NUMERIC_LEN {
        errors.add(
            path,
            format!(
                "resolves to at least {len} characters, which cannot be a reasonable integer value."
            ),
        );
        return;
    }
    // Stage 2: exact value check when fully static, mirroring the downstream
    // handling: a whole-field expression is already the coerced int (or
    // null); a multi-segment string resolves to text and parses with
    // surrounding white space tolerated, like Python's `int()`, as job
    // creation and the session runtime do.
    let value = match &sr.resolved_value {
        None => return,
        Some(ExprValue::Null) => {
            if !nullable {
                errors.add(path, parse_msg);
            }
            return;
        }
        Some(ExprValue::Int(v)) => *v,
        Some(other) => match crate::numeric::parse_intstring(&other.to_display_string()) {
            Ok(v) => v,
            Err(_) => {
                errors.add(path, parse_msg);
                return;
            }
        },
    };
    if value < min {
        errors.add(path, min_msg);
    } else if let Some((max_v, max_msg)) = max {
        if value > max_v {
            errors.add(path, max_msg);
        }
    }
}

/// [`ResolvedConstraint::Float`].
fn check_float(
    sr: &openjd_expr::StaticResolution,
    fs: &FormatString,
    positive: bool,
    msg: &str,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    // Soft character bound, not counting white space (§7.5).
    let len = min_numeric_len(sr, fs);
    if len > MAX_RESOLVED_NUMERIC_LEN {
        errors.add(
            path,
            format!("resolves to at least {len} characters, which cannot be a reasonable number."),
        );
        return;
    }
    if let Some(s) = static_text(sr) {
        match s.trim().parse::<f64>() {
            Ok(v) if !v.is_finite() => errors.add(path, "must be a finite number."),
            Ok(v) if (positive && v <= 0.0) || (!positive && v < 0.0) => errors.add(path, msg),
            Ok(_) => {}
            Err(_) => errors.add(path, "must be a finite number."),
        }
    }
}

/// [`ResolvedConstraint::CancelationMode`]. A whole-field `null` means the
/// cancelation is not provided.
fn check_cancelation_mode(
    sr: &openjd_expr::StaticResolution,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    if sr.min_resolved_string_len > MODE_MAX_LEN {
        errors.add(
            path,
            format!(
                "mode resolves to at least {} characters; valid values are TERMINATE and NOTIFY_THEN_TERMINATE.",
                sr.min_resolved_string_len
            ),
        );
        return;
    }
    if let Some(s) = static_text(sr) {
        if s != "TERMINATE" && s != "NOTIFY_THEN_TERMINATE" {
            errors.add(
                path,
                format!("mode must resolve to TERMINATE or NOTIFY_THEN_TERMINATE, got '{s}'."),
            );
        }
    }
}
